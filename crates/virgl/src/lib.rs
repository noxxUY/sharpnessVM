//! Host side of the virgl protocol: executes the guest's Gallium command stream on the host's OpenGL.
//! Behaviour follows virglrenderer (MIT); see docs/gpu.md for the contract.

mod blit;
mod caps;
mod decode;
mod formats;
mod objects;
mod queries;
mod resource;
mod shader;
mod state;
mod transfer;
#[cfg_attr(windows, path = "wgl.rs")]
#[cfg_attr(not(windows), path = "egl.rs")]
mod platform;

#[allow(clippy::all, unused, unsafe_op_in_unsafe_fn, non_camel_case_types, non_upper_case_globals)]
pub(crate) mod gl {
    include!(concat!(env!("OUT_DIR"), "/gl.rs"));
    // GL_EXT_texture_sRGB_R8/RG8: the registry crate lists them for GLES only.
    pub const SR8_EXT: types::GLenum = 0x8FBD;
    pub const SRG8_EXT: types::GLenum = 0x8FBE;
}

use gl::types::{GLsizei, GLsync, GLuint};
use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::time::Duration;

/// A piece of guest RAM. Must stay valid until the resource it backs is detached or destroyed.
#[derive(Clone, Copy, Debug)]
pub struct IoVec {
    pub ptr: *mut u8,
    pub len: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResourceCreate {
    pub target: u32,
    pub format: u32,
    pub bind: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub array_size: u32,
    pub last_level: u32,
    pub nr_samples: u32,
    pub flags: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Box3 {
    pub x: u32,
    pub y: u32,
    pub z: u32,
    pub w: u32,
    pub h: u32,
    pub d: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Transfer {
    pub level: u32,
    pub stride: u32,
    pub layer_stride: u32,
    pub offset: u64,
    pub region: Box3,
}

/// A finished readback: tightly packed BGRX, row 0 = top.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Readback {
    pub res: u32,
    pub width: u32,
    pub height: u32,
    pub tag: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("OpenGL setup failed: {0}")]
    Init(String),
    #[error("unknown context {0}")]
    NoContext(u32),
    #[error("unknown resource {0}")]
    NoResource(u32),
    #[error("invalid argument: {0}")]
    Invalid(&'static str),
    #[error("context {0} is in an error state")]
    ContextLost(u32),
    #[error("command failed: {0}")]
    Command(String),
    #[error("3 readbacks are already in flight")]
    ReadbackBusy,
}

/// What every context needs from the host.
struct Host {
    limits: caps::Limits,
    formats: formats::Formats,
    cfg: tgsi::ShaderCfg,
    unit_limits: shader::UnitLimits,
    seamless_per_sampler: bool,
    offset_clamp: bool,
    blitter: blit::Blitter,
    platform: platform::Platform,
}

thread_local! {
    static NAMES_EPOCH: Cell<u64> = const { Cell::new(0) };
}

/// Must be called when GL names that contexts cache as bound are deleted.
fn names_changed() {
    NAMES_EPOCH.set(NAMES_EPOCH.get() + 1);
}

fn names_epoch() -> u64 {
    NAMES_EPOCH.get()
}

extern "system" fn debug_message(
    _source: u32,
    ty: u32,
    _id: u32,
    severity: u32,
    len: GLsizei,
    msg: *const gl::types::GLchar,
    _user: *mut std::ffi::c_void,
) {
    if severity == gl::DEBUG_SEVERITY_NOTIFICATION || ty == gl::DEBUG_TYPE_PERFORMANCE {
        return;
    }
    // SAFETY: GL passes a string of `len` bytes.
    let text = unsafe { std::slice::from_raw_parts(msg.cast::<u8>(), len.max(0) as usize) };
    log::warn!("GL: {}", String::from_utf8_lossy(text));
}

fn enable_debug_output() {
    // SAFETY: the callback is a plain function.
    unsafe {
        gl::Enable(gl::DEBUG_OUTPUT);
        gl::Enable(gl::DEBUG_OUTPUT_SYNCHRONOUS);
        gl::DebugMessageCallback(Some(debug_message), std::ptr::null());
    }
}

struct Fence {
    id: u64,
    sync: GLsync,
    /// Query results that must reach the guest before the fence does.
    queries: u64,
}

/// A pixel buffer for asynchronous readback, mapped for its whole life.
struct Pbo {
    id: GLuint,
    size: usize,
    map: *const u8,
}

impl Pbo {
    fn new(size: usize) -> Option<Self> {
        let flags = gl::MAP_READ_BIT | gl::MAP_PERSISTENT_BIT | gl::MAP_COHERENT_BIT;
        let mut id = 0;
        // SAFETY: a new buffer.
        let map = unsafe {
            gl::CreateBuffers(1, &mut id);
            gl::NamedBufferStorage(id, size as isize, std::ptr::null(), flags | gl::CLIENT_STORAGE_BIT);
            gl::MapNamedBufferRange(id, 0, size as isize, flags)
        };
        let p = Pbo { id, size, map: map.cast() };
        (!map.is_null()).then_some(p)
    }
}

impl Drop for Pbo {
    fn drop(&mut self) {
        // SAFETY: owned; deleting unmaps.
        unsafe { gl::DeleteBuffers(1, &self.id) }
    }
}

struct Flight {
    info: Readback,
    pbo: Pbo,
    sync: GLsync,
}

const MAX_READBACKS: usize = 3;

/// Owns the host GL contexts. `!Send`: create it and call it from one thread.
pub struct Renderer {
    contexts: HashMap<u32, decode::Ctx>,
    /// Context whose GL context is current; `None` means the root one.
    current: Option<u32>,
    resources: HashMap<u32, Rc<resource::Resource>>,
    budget: resource::Budget,
    fences: VecDeque<Fence>,
    flights: VecDeque<Flight>,
    spare: Vec<Pbo>,
    queries: queries::Queries,
    scratch: transfer::Scratch,
    capsets: [Vec<u8>; 2],
    info: String,
    // Last: it destroys the GL contexts everything above lives in.
    host: Rc<Host>,
}

impl Renderer {
    pub fn new() -> Result<Self, Error> {
        let platform = platform::Platform::new()?;
        // SAFETY: global pixel store defaults for the root context, valid string names.
        let info = unsafe {
            gl::PixelStorei(gl::UNPACK_ALIGNMENT, 1);
            gl::PixelStorei(gl::PACK_ALIGNMENT, 1);
            format!("{} / {}", caps::cstr(gl::GetString(gl::RENDERER)), caps::cstr(gl::GetString(gl::VERSION)))
        };
        let limits = caps::Limits::query();
        let formats = formats::Formats::probe();
        let capsets = caps::build(&limits, &formats);
        // Only now: probing causes errors on purpose.
        if platform.debug() {
            enable_debug_output();
        }
        let layer = limits.has("GL_ARB_shader_viewport_layer_array");
        let cfg = tgsi::ShaderCfg {
            glsl_version: 450 + if limits.gl_minor >= 6 { 10 } else { 0 },
            max_draw_buffers: limits.max_draw_buffers,
            max_shader_patch_varyings: limits.max_patch_varyings,
            has_texture_shadow_lod: limits.has("GL_EXT_texture_shadow_lod"),
            has_vs_layer: layer || limits.has("GL_AMD_vertex_shader_layer"),
            has_vs_viewport_index: layer || limits.has("GL_AMD_vertex_shader_viewport_index"),
            ..tgsi::ShaderCfg::default()
        };
        let unit_limits = shader::UnitLimits {
            textures: limits.max_texture_units,
            ubos: limits.max_ubo_bindings,
            images: limits.max_image_units,
            ssbos: limits.max_ssbo_bindings,
        };
        let host = Host {
            cfg,
            unit_limits,
            seamless_per_sampler: limits.has("GL_ARB_seamless_cubemap_per_texture")
                || limits.has("GL_AMD_seamless_cubemap_per_texture"),
            offset_clamp: gl::PolygonOffsetClamp::is_loaded(),
            blitter: blit::Blitter::default(),
            limits,
            formats,
            platform,
        };
        Ok(Renderer {
            contexts: HashMap::new(),
            current: None,
            resources: HashMap::new(),
            budget: resource::Budget::default(),
            fences: VecDeque::new(),
            flights: VecDeque::new(),
            spare: Vec::new(),
            queries: queries::Queries::new(),
            scratch: transfer::Scratch::default(),
            capsets,
            info,
            host: Rc::new(host),
        })
    }

    pub fn gl_info(&self) -> &str {
        &self.info
    }

    /// `(id, max_version, size)`; VIRGL = 1, VIRGL2 = 2.
    pub fn capsets(&self) -> Vec<(u32, u32, u32)> {
        self.capsets.iter().zip([1, 2]).map(|(c, id)| (id, id, c.len() as u32)).collect()
    }

    pub fn capset(&self, id: u32, _version: u32) -> Vec<u8> {
        id.checked_sub(1).and_then(|i| self.capsets.get(i as usize)).cloned().unwrap_or_default()
    }

    pub fn ctx_create(&mut self, ctx: u32, name: &str) -> Result<(), Error> {
        if ctx == 0 || self.contexts.contains_key(&ctx) {
            return Err(Error::Invalid("context id"));
        }
        self.current = None;
        match decode::Ctx::new(self.host.clone()) {
            Ok(c) => {
                log::debug!("virgl: context {ctx} \"{name}\"");
                self.contexts.insert(ctx, c);
                self.current = Some(ctx);
                Ok(())
            }
            Err(e) => {
                self.host.platform.make_root_current();
                Err(e)
            }
        }
    }

    pub fn ctx_destroy(&mut self, ctx: u32) {
        if let Some(c) = self.contexts.remove(&ctx) {
            c.destroy();
            self.current = None;
        }
    }

    pub fn ctx_attach_resource(&mut self, ctx: u32, res: u32) {
        if let (Some(c), Some(r)) = (self.contexts.get_mut(&ctx), self.resources.get(&res)) {
            c.resources.insert(res, r.clone());
        }
    }

    pub fn ctx_detach_resource(&mut self, ctx: u32, res: u32) {
        if let Some(c) = self.contexts.get_mut(&ctx) {
            c.resources.remove(&res);
        }
    }

    pub fn resource_create(&mut self, res: u32, args: &ResourceCreate) -> Result<(), Error> {
        if res == 0 || self.resources.contains_key(&res) {
            return Err(Error::Invalid("resource id"));
        }
        let r = resource::Resource::create(args, &self.host.limits, &self.host.formats, &self.budget)?;
        self.resources.insert(res, Rc::new(r));
        Ok(())
    }

    pub fn resource_unref(&mut self, res: u32) {
        self.detach_backing(res);
        self.resources.remove(&res);
        for c in self.contexts.values_mut() {
            c.resources.remove(&res);
        }
    }

    pub fn attach_backing(&mut self, res: u32, iov: Vec<IoVec>) -> Result<(), Error> {
        let r = self.resources.get(&res).ok_or(Error::NoResource(res))?;
        *r.backing.borrow_mut() = resource::Backing::charged(iov, &self.budget)?;
        Ok(())
    }

    pub fn detach_backing(&mut self, res: u32) {
        if let Some(r) = self.resources.get(&res) {
            *r.backing.borrow_mut() = resource::Backing::default();
        }
    }

    fn resource(&self, res: u32) -> Result<Rc<resource::Resource>, Error> {
        self.resources.get(&res).cloned().ok_or(Error::NoResource(res))
    }

    pub fn transfer_to_host(&mut self, _ctx: u32, res: u32, t: &Transfer) -> Result<(), Error> {
        let r = self.resource(res)?;
        transfer::upload(&r, &r.backing.borrow(), t, &mut self.scratch)
    }

    pub fn transfer_from_host(&mut self, _ctx: u32, res: u32, t: &Transfer) -> Result<(), Error> {
        self.queries.poll();
        let r = self.resource(res)?;
        transfer::download(&r, &r.backing.borrow(), t, &mut self.scratch)
    }

    /// Transfers with memory other than the resource's backing, for the vtest server.
    #[doc(hidden)]
    pub fn transfer_slice(&mut self, res: u32, t: &Transfer, data: &mut [u8], to_host: bool) -> Result<(), Error> {
        self.queries.poll();
        let r = self.resource(res)?;
        let mem = resource::Backing::new(vec![IoVec { ptr: data.as_mut_ptr(), len: data.len() }])?;
        if to_host {
            transfer::upload(&r, &mem, t, &mut self.scratch)
        } else {
            transfer::download(&r, &mem, t, &mut self.scratch)
        }
    }

    pub fn submit(&mut self, ctx: u32, cmds: &[u32]) -> Result<(), Error> {
        self.queries.poll();
        let c = self.contexts.get_mut(&ctx).ok_or(Error::NoContext(ctx))?;
        if c.lost {
            return Err(Error::ContextLost(ctx));
        }
        if self.current != Some(ctx) {
            if !c.make_current() {
                self.current = None;
                self.host.platform.make_root_current();
                return Err(Error::Invalid("cannot switch GL contexts"));
            }
            self.current = Some(ctx);
        }
        let mut shared = decode::Shared { scratch: &mut self.scratch, queries: &mut self.queries };
        c.run(cmds, &mut shared).inspect_err(|e| {
            c.lost = true;
            log::error!("virgl: context {ctx}: {e}");
        })
    }

    pub fn create_fence(&mut self, fence: u64) {
        // SAFETY: a context is current.
        let sync = unsafe {
            let s = gl::FenceSync(gl::SYNC_GPU_COMMANDS_COMPLETE, 0);
            gl::Flush();
            s
        };
        self.fences.push_back(Fence { id: fence, sync, queries: self.queries.mark() });
    }

    /// Signalled fences, in creation order. Waits up to `wait` for the first one.
    pub fn poll_fences(&mut self, wait: Duration) -> Vec<u64> {
        let mut out = Vec::new();
        let mut timeout = u64::try_from(wait.as_nanos()).unwrap_or(u64::MAX);
        while let Some(f) = self.fences.front() {
            if !queries::signalled(f.sync, timeout) {
                break;
            }
            timeout = 0;
            self.queries.finish_until(f.queries);
            // SAFETY: owned, removed right after.
            unsafe { gl::DeleteSync(f.sync) };
            out.push(f.id);
            self.fences.pop_front();
        }
        out
    }

    /// Starts an async copy of a colour texture (level 0) to host memory. Up to 3 may be in flight.
    pub fn readback_start(&mut self, res: u32, width: u32, height: u32, tag: u64) -> Result<(), Error> {
        let r = self.resource(res)?;
        if self.flights.len() >= MAX_READBACKS {
            return Err(Error::ReadbackBusy);
        }
        let d = r.desc;
        if r.texture().is_none() || r.is_ms() || d.is_zs() || d.is_int() || d.is_compressed() {
            return Err(Error::Invalid("resource cannot be shown on the screen"));
        }
        if width == 0 || height == 0 || !r.contains(0, &Box3 { w: width, h: height, d: 1, ..Box3::default() }) {
            return Err(Error::Invalid("readback size"));
        }
        let size = u64::from(width) * u64::from(height) * 4;
        let gl_size = GLsizei::try_from(size).map_err(|_| Error::Invalid("readback size"))?;
        let size = size as usize;
        // A buffer of another size is from before a mode change.
        self.spare.retain(|p| p.size == size);
        let pbo = self.spare.pop().or_else(|| Pbo::new(size)).ok_or(Error::Invalid("out of memory for a readback"))?;
        // SAFETY: the buffer holds the whole image.
        let sync = unsafe {
            gl::BindBuffer(gl::PIXEL_PACK_BUFFER, pbo.id);
            transfer::read_bgrx_to_pbo(&r, width, height, gl_size);
            gl::BindBuffer(gl::PIXEL_PACK_BUFFER, 0);
            let s = gl::FenceSync(gl::SYNC_GPU_COMMANDS_COMPLETE, 0);
            gl::Flush();
            s
        };
        self.flights.push_back(Flight { info: Readback { res, width, height, tag }, pbo, sync });
        Ok(())
    }

    /// Hands over finished readbacks, oldest first.
    pub fn readback_poll(&mut self, f: &mut dyn FnMut(&Readback, &[u8])) {
        while self.flights.front().is_some_and(|x| queries::signalled(x.sync, 0)) {
            let Some(x) = self.flights.pop_front() else { return };
            // SAFETY: mapped for `size` bytes, and the GPU is done writing.
            let data = unsafe {
                gl::DeleteSync(x.sync);
                std::slice::from_raw_parts(x.pbo.map, x.pbo.size)
            };
            f(&x.info, data);
            self.spare.push(x.pbo);
        }
    }

    /// Guest reset: drops every context, resource and fence.
    pub fn reset(&mut self) {
        for (_, c) in self.contexts.drain() {
            c.destroy();
        }
        self.current = None;
        self.queries.clear();
        for r in self.resources.values() {
            *r.backing.borrow_mut() = resource::Backing::default();
        }
        self.resources.clear();
        for s in self.fences.drain(..).map(|f| f.sync).chain(self.flights.drain(..).map(|f| f.sync)) {
            // SAFETY: owned.
            unsafe { gl::DeleteSync(s) };
        }
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        self.reset();
    }
}
