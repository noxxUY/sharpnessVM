//! A virgl sub-context: the guest's Gallium state, applied lazily to one GL context.
//!
//! Ported from virglrenderer (src/vrend/vrend_renderer.c), Copyright (C) 2014-2015 Red Hat Inc., MIT licence.

use crate::formats;
use crate::objects::*;
use crate::resource::Resource;
use crate::shader::*;
use crate::{Error, Host, gl, platform};
use gl::types::{GLenum, GLint, GLsizei, GLuint};
use std::collections::HashMap;
use std::rc::Rc;
use tgsi::{ShaderKey, VariantInfo};

pub const MAX_VIEWS: usize = 32;
/// Contexts and sub-contexts of the whole guest; the driver keeps megabytes for each.
const MAX_CONTEXTS: usize = 1024;
const MAX_OBJECTS: usize = 1 << 17;
const MAX_XFBS: usize = 256;
/// Linked programs kept; those of shader variants that are gone are not told apart.
const MAX_PROGRAMS: usize = 4096;

const D_BLEND: u32 = 1 << 0;
const D_DEPTH: u32 = 1 << 1;
const D_STENCIL: u32 = 1 << 2;
const D_RASTER: u32 = 1 << 3;
const D_FRAMEBUFFER: u32 = 1 << 4;
const D_SAMPLE_MASK: u32 = 1 << 5;
const D_TESS: u32 = 1 << 6;
const D_SHADERS: u32 = 1 << 7;
const D_VERTEX: u32 = 1 << 8;
const D_SYSVALS: u32 = 1 << 9;
const D_SRGB: u32 = 1 << 10;
const D_CLEARED: u32 = 1 << 11;
/// Bindings another GL context may have changed the contents of.
const D_ALL: u32 = (1 << 12) - 1;

#[derive(Clone, Default)]
pub struct BufferRange {
    pub res: Option<Rc<Resource>>,
    pub offset: u32,
    pub size: u32,
}

impl BufferRange {
    /// `(buffer, offset, size)` clamped to the resource; `None` if nothing is left.
    fn resolve(&self, max: u32) -> Option<(GLuint, u32, u32)> {
        let res = self.res.as_ref()?;
        let size = self.size.min(res.args.width.checked_sub(self.offset)?).min(max);
        (size > 0).then_some((res.buffer()?, self.offset, size))
    }
}

#[derive(Clone, Default)]
pub struct VertexBuffer {
    pub res: Option<Rc<Resource>>,
    pub stride: u32,
    pub offset: u32,
}

#[derive(Default)]
struct StageState {
    shader: Option<Rc<Selector>>,
    views: Vec<Option<Rc<SamplerView>>>,
    samplers: Vec<Option<Rc<Sampler>>>,
    ubos: Vec<BufferRange>,
    ssbos: Vec<BufferRange>,
    images: Vec<Option<Rc<ImageView>>>,
    consts: Vec<u32>,
    consts_version: u64,
}

/// What GL has bound, to skip redundant calls. Valid only for the current `names epoch`: a deleted name can be
/// reused by a new object while GL has silently unbound the old one.
#[derive(Default)]
struct Bound {
    epoch: u64,
    textures: Vec<GLuint>,
    samplers: Vec<GLuint>,
    ubos: Vec<(GLuint, u32, u32)>,
    program: GLuint,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
struct FbAttachment {
    texture: GLuint,
    level: u32,
    layer: u32,
}

impl From<&Surface> for FbAttachment {
    fn from(surface: &Surface) -> Self {
        let (texture, level, layer) = surface.attachment();
        Self { texture, level, layer }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct FbKey {
    colors: [FbAttachment; 8],
    depth: (GLenum, FbAttachment),
    color_count: u8,
}

#[derive(Clone, Copy, PartialEq, Default)]
pub struct Viewport {
    pub scale: [f32; 3],
    pub translate: [f32; 3],
}

#[derive(Default)]
pub struct DrawInfo {
    pub start: u32,
    pub count: u32,
    pub mode: u32,
    pub indexed: bool,
    pub instance_count: u32,
    pub index_bias: i32,
    pub start_instance: u32,
    pub primitive_restart: bool,
    pub restart_index: u32,
    pub min_index: u32,
    pub max_index: u32,
    pub so_count: u32,
    pub vertices_per_patch: u32,
    pub drawid: u32,
    pub indirect: Option<Indirect>,
}

impl DrawInfo {
    /// Number of vertices or indices, and the first. The count may come from a stream output target.
    fn vertices(&self) -> (u32, u32) {
        if self.so_count != 0 { (self.so_count, 0) } else { (self.count, self.start) }
    }
}

pub struct Indirect {
    pub res: Rc<Resource>,
    pub offset: u32,
    pub stride: u32,
    pub draw_count: u32,
    pub count: Option<(Rc<Resource>, u32)>,
}

type ProgramKey = ([u64; 5], bool);

pub struct Sub {
    pub host: Rc<Host>,
    gl: Option<platform::Context>,
    pub objects: Objects,
    dirty: u32,
    dirty_viewports: u32,
    dirty_scissors: u32,

    blend: Rc<Blend>,
    dsa: Rc<Dsa>,
    rs: Rc<Rasterizer>,
    pub blend_color: [f32; 4],
    stencil_ref: [u8; 2],
    viewports: [Viewport; 16],
    scissors: [[u32; 2]; 16],
    sample_mask: u32,
    min_samples: u32,
    tess_levels: [f32; 6],

    fb: GLuint,
    /// Scratch framebuffers for blits and surface clears.
    pub fb_read: GLuint,
    pub fb_draw: GLuint,
    pub empty_vao: GLuint,
    cbufs: Vec<Option<Rc<Surface>>>,
    zsbuf: Option<Rc<Surface>>,
    attached: [bool; 8],
    zs_attached: Option<GLenum>,
    fb_complete: bool,
    fb_status: HashMap<FbKey, bool>,
    fb_epoch: u64,

    stages: [StageState; 6],
    atomics: Vec<BufferRange>,
    vbos: Vec<VertexBuffer>,
    ve: Option<Rc<VertexElements>>,
    index_buffer: Option<Rc<Resource>>,
    index_size: u32,
    index_offset: u32,
    prim_mode: u32,

    programs: HashMap<ProgramKey, Option<Rc<Program>>>,
    program: Option<Rc<Program>>,
    cs_programs: HashMap<u64, Option<Rc<Program>>>,

    sysvals: Box<SysVals>,
    sysval_buffer: GLuint,
    zero_buffer: GLuint,

    xfbs: Vec<Rc<Xfb>>,
    xfb: Option<Rc<Xfb>>,
    render_condition: Option<(GLuint, GLenum)>,
    bound: Bound,
    next_consts_version: u64,
}

fn enable(cap: GLenum, on: bool) {
    // SAFETY: only used with valid capabilities.
    unsafe {
        if on {
            gl::Enable(cap);
        } else {
            gl::Disable(cap);
        }
    }
}

fn put<T: Default + Clone>(v: &mut Vec<T>, i: usize, x: T) {
    if v.len() <= i {
        v.resize(i + 1, T::default());
    }
    v[i] = x;
}

impl Sub {
    /// Creates the GL context and leaves it current.
    pub fn new(host: Rc<Host>) -> Result<Self, Error> {
        // Every context and sub-context holds the host once.
        if Rc::strong_count(&host) > MAX_CONTEXTS {
            return bad("too many GL contexts");
        }
        let Some(ctx) = host.platform.create_context() else { return bad("cannot create a GL context") };
        if !host.platform.make_current(&ctx) {
            host.platform.delete_context(ctx);
            return bad("cannot switch GL contexts");
        }
        let mut fbs = [0; 3];
        let (mut vao, mut ubo, mut zero_buffer) = (0, 0, 0);
        // SAFETY: new objects in the new context.
        unsafe {
            if host.platform.debug() {
                crate::enable_debug_output();
            }
            gl::CreateFramebuffers(3, fbs.as_mut_ptr());
            gl::CreateVertexArrays(1, &mut vao);
            gl::CreateBuffers(1, &mut ubo);
            gl::NamedBufferStorage(ubo, size_of::<SysVals>() as isize, std::ptr::null(), gl::DYNAMIC_STORAGE_BIT);
            gl::CreateBuffers(1, &mut zero_buffer);
            gl::NamedBufferStorage(zero_buffer, 64, [0u8; 64].as_ptr().cast(), 0);
            gl::BindFramebuffer(gl::FRAMEBUFFER, fbs[0]);
            gl::NamedFramebufferReadBuffer(fbs[0], gl::NONE);
            gl::PixelStorei(gl::UNPACK_ALIGNMENT, 1);
            gl::PixelStorei(gl::PACK_ALIGNMENT, 1);
            if !host.seamless_per_sampler {
                gl::Enable(gl::TEXTURE_CUBE_MAP_SEAMLESS);
            }
        }
        let sysvals = SysVals {
            clip_planes: [[0.0; 4]; 8],
            stipple: [[0; 4]; 32],
            winsys_adjust_y: 1.0,
            alpha_ref: 0.0,
            clip_plane_enabled: 0.0,
            drawid_base: 0,
        };
        Ok(Sub {
            host,
            gl: Some(ctx),
            objects: HashMap::new(),
            dirty: D_ALL,
            dirty_viewports: 0xffff,
            dirty_scissors: 0xffff,
            blend: Rc::default(),
            dsa: Rc::default(),
            rs: Rc::default(),
            blend_color: [0.0; 4],
            stencil_ref: [0; 2],
            viewports: Default::default(),
            scissors: Default::default(),
            sample_mask: !0,
            min_samples: 0,
            tess_levels: [1.0; 6],
            fb: fbs[0],
            fb_read: fbs[1],
            fb_draw: fbs[2],
            empty_vao: vao,
            cbufs: Vec::new(),
            zsbuf: None,
            attached: [false; 8],
            zs_attached: None,
            fb_complete: false,
            fb_status: HashMap::new(),
            fb_epoch: crate::names_epoch(),
            stages: Default::default(),
            atomics: Vec::new(),
            vbos: Vec::new(),
            ve: None,
            index_buffer: None,
            index_size: 0,
            index_offset: 0,
            prim_mode: 0,
            programs: HashMap::new(),
            program: None,
            cs_programs: HashMap::new(),
            sysvals: Box::new(sysvals),
            sysval_buffer: ubo,
            zero_buffer,
            xfbs: Vec::new(),
            xfb: None,
            render_condition: None,
            bound: Bound::default(),
            next_consts_version: 1,
        })
    }

    pub fn make_current(&mut self) -> bool {
        // Contents changed in another context are only guaranteed to be seen after binding again.
        self.bound = Bound::default();
        self.dirty |= D_VERTEX | D_FRAMEBUFFER;
        self.gl.as_ref().is_some_and(|c| self.host.platform.make_current(c))
    }

    /// A blit or similar has changed GL state behind the tracker's back.
    pub fn invalidate(&mut self) {
        self.bound.program = 0;
        self.bound.textures.clear();
        self.bound.samplers.clear();
        self.dirty |= D_BLEND | D_DEPTH | D_STENCIL | D_RASTER | D_SAMPLE_MASK | D_VERTEX | D_SRGB;
        self.dirty_viewports = 0xffff;
        self.dirty_scissors = 0xffff;
        // SAFETY: own framebuffer.
        unsafe { gl::BindFramebuffer(gl::FRAMEBUFFER, self.fb) };
    }

    // ---- state setters -------------------------------------------------------------------------------------------

    pub fn bind_blend(&mut self, b: Option<Rc<Blend>>) {
        self.blend = b.unwrap_or_default();
        self.dirty |= D_BLEND | D_SHADERS;
    }

    pub fn bind_dsa(&mut self, d: Option<Rc<Dsa>>) {
        self.dsa = d.unwrap_or_default();
        if self.sysvals.alpha_ref.to_bits() != self.dsa.alpha_ref.to_bits() {
            self.sysvals.alpha_ref = self.dsa.alpha_ref;
            self.dirty |= D_SYSVALS;
        }
        self.dirty |= D_DEPTH | D_STENCIL | D_SHADERS;
    }

    pub fn bind_rasterizer(&mut self, r: Option<Rc<Rasterizer>>) {
        let r = r.unwrap_or_default();
        if r.clip_halfz() != self.rs.clip_halfz() {
            self.dirty_viewports = 0xffff;
        }
        self.rs = r;
        let clip = if self.rs.clip_planes != 0 { 1.0 } else { 0.0 };
        if self.sysvals.clip_plane_enabled != clip {
            self.sysvals.clip_plane_enabled = clip;
            self.dirty |= D_SYSVALS;
        }
        self.dirty |= D_RASTER | D_SHADERS;
    }

    pub fn bind_vertex_elements(&mut self, ve: Option<Rc<VertexElements>>) {
        self.ve = ve;
        self.dirty |= D_VERTEX | D_SHADERS;
    }

    pub fn bind_shader(&mut self, stage: usize, s: Option<Rc<Selector>>) {
        self.stages[stage].shader = s;
        self.dirty |= D_SHADERS;
    }

    pub fn set_blend_color(&mut self, c: [f32; 4]) {
        self.blend_color = c;
        self.dirty |= D_BLEND;
    }

    pub fn set_stencil_ref(&mut self, r: [u8; 2]) {
        if self.stencil_ref != r {
            self.stencil_ref = r;
            self.dirty |= D_STENCIL;
        }
    }

    pub fn set_viewport(&mut self, i: usize, v: Viewport) {
        if i == 0 {
            let adjust = if v.scale[1] < 0.0 { -1.0 } else { 1.0 };
            if self.sysvals.winsys_adjust_y != adjust {
                self.sysvals.winsys_adjust_y = adjust;
                self.dirty |= D_SYSVALS;
            }
        }
        if self.viewports[i] != v {
            self.viewports[i] = v;
            self.dirty_viewports |= 1 << i;
        }
    }

    pub fn set_scissor(&mut self, i: usize, s: [u32; 2]) {
        self.scissors[i] = s;
        self.dirty_scissors |= 1 << i;
    }

    pub fn set_sample_mask(&mut self, m: u32) {
        self.sample_mask = m;
        self.dirty |= D_SAMPLE_MASK;
    }

    pub fn set_min_samples(&mut self, n: u32) {
        self.min_samples = n;
        self.dirty |= D_SAMPLE_MASK;
    }

    pub fn set_tess_levels(&mut self, t: [f32; 6]) {
        self.tess_levels = t;
        self.dirty |= D_TESS;
    }

    pub fn set_stipple(&mut self, rows: &[u32]) {
        for (d, s) in self.sysvals.stipple.iter_mut().zip(rows) {
            d[0] = *s;
        }
        self.dirty |= D_SYSVALS;
    }

    pub fn set_clip_planes(&mut self, v: &[u32]) {
        for (d, s) in self.sysvals.clip_planes.iter_mut().zip(v.as_chunks::<4>().0) {
            *d = s.map(f32::from_bits);
        }
        self.dirty |= D_SYSVALS;
    }

    pub fn set_constants(&mut self, stage: usize, data: &[u32]) {
        let s = &mut self.stages[stage];
        s.consts.clear();
        s.consts.extend_from_slice(data);
        s.consts_version = self.next_consts_version;
        self.next_consts_version += 1;
    }

    pub fn set_ubo(&mut self, stage: usize, i: usize, r: BufferRange) {
        put(&mut self.stages[stage].ubos, i, r);
    }

    pub fn set_ssbo(&mut self, stage: usize, i: usize, r: BufferRange) {
        put(&mut self.stages[stage].ssbos, i, r);
    }

    pub fn set_atomic(&mut self, i: usize, r: BufferRange) {
        put(&mut self.atomics, i, r);
    }

    pub fn set_image(&mut self, stage: usize, i: usize, v: Option<ImageView>) {
        put(&mut self.stages[stage].images, i, v.map(Rc::new));
    }

    pub fn set_views(&mut self, stage: usize, start: usize, views: Vec<Option<Rc<SamplerView>>>) {
        let s = &mut self.stages[stage].views;
        // Emulated rectangles and buffer swizzles are part of the shader key.
        let keyed = |v: &Option<Rc<SamplerView>>| v.as_ref().is_some_and(|v| v.buffer || v.emulated_rect);
        if s.iter().any(keyed) || views.iter().any(keyed) {
            self.dirty |= D_SHADERS;
        }
        s.resize(start, None);
        s.extend(views);
    }

    pub fn set_sampler(&mut self, stage: usize, i: usize, s: Option<Rc<Sampler>>) {
        put(&mut self.stages[stage].samplers, i, s);
    }

    pub fn set_vertex_buffers(&mut self, v: Vec<VertexBuffer>) {
        self.vbos = v;
        self.dirty |= D_VERTEX;
    }

    pub fn set_index_buffer(&mut self, res: Option<Rc<Resource>>, size: u32, offset: u32) {
        self.index_buffer = res;
        self.index_size = size;
        self.index_offset = offset;
    }

    pub fn set_framebuffer(&mut self, cbufs: Vec<Option<Rc<Surface>>>, zs: Option<Rc<Surface>>) {
        self.cbufs = cbufs;
        self.zsbuf = zs;
        self.dirty |= D_FRAMEBUFFER | D_BLEND | D_SHADERS | D_SAMPLE_MASK;
    }

    pub fn set_framebuffer_defaults(&mut self, w: u32, h: u32, layers: u32, samples: u32) {
        self.fb_status.clear();
        for (p, v) in [
            (gl::FRAMEBUFFER_DEFAULT_WIDTH, w),
            (gl::FRAMEBUFFER_DEFAULT_HEIGHT, h),
            (gl::FRAMEBUFFER_DEFAULT_LAYERS, layers),
            (gl::FRAMEBUFFER_DEFAULT_SAMPLES, samples),
        ] {
            // SAFETY: own framebuffer; GL checks the values.
            unsafe { gl::NamedFramebufferParameteri(self.fb, p, v as GLint) };
        }
        self.dirty |= D_FRAMEBUFFER;
    }

    pub fn insert_object(&mut self, handle: u32, o: Object) -> Result<(), Error> {
        self.destroy_object(handle);
        if self.objects.len() >= MAX_OBJECTS {
            return bad("too many objects");
        }
        self.objects.insert(handle, o);
        Ok(())
    }

    pub fn destroy_object(&mut self, handle: u32) {
        match self.objects.remove(&handle) {
            Some(Object::Shader(s)) => {
                self.programs.retain(|k, _| !k.0.iter().any(|&uid| uid != 0 && s.owns(uid)));
                self.cs_programs.retain(|&uid, _| !s.owns(uid));
            }
            Some(Object::SoTarget(t)) => {
                let uses = |x: &Rc<Xfb>| x.targets.iter().flatten().any(|o| Rc::ptr_eq(o, &t));
                if self.xfb.as_ref().is_some_and(uses) {
                    self.xfb = None;
                }
                self.xfbs.retain(|x| !uses(x));
            }
            Some(Object::Query(q)) if self.render_condition.is_some_and(|c| c.0 == q.id) => {
                self.set_render_condition(None);
            }
            _ => {}
        }
    }

    pub fn set_so_targets(&mut self, handles: &[u32]) -> Result<(), Error> {
        if handles.is_empty() {
            self.xfb = None;
            // SAFETY: unbinding.
            unsafe { gl::BindTransformFeedback(gl::TRANSFORM_FEEDBACK, 0) };
            return Ok(());
        }
        let x = match self.xfbs.iter().find(|x| x.handles == handles) {
            Some(x) => x.clone(),
            None => {
                let mut targets = Vec::new();
                for h in handles {
                    targets.push(match self.objects.get(h) {
                        _ if *h == 0 => None,
                        Some(Object::SoTarget(t)) => Some(t.clone()),
                        _ => return bad("stream output target handle"),
                    });
                }
                let mut id = 0;
                // SAFETY: a new object; ranges were checked when the targets were created.
                unsafe {
                    gl::CreateTransformFeedbacks(1, &mut id);
                    for (i, t) in targets.iter().enumerate() {
                        if let Some((t, b)) = t.as_ref().and_then(|t| Some((t, t.res.buffer()?))) {
                            let i = i as GLuint;
                            gl::TransformFeedbackBufferRange(id, i, b, t.offset as isize, t.size as isize);
                        }
                    }
                }
                let x = Rc::new(Xfb {
                    id,
                    handles: handles.to_vec(),
                    targets,
                    state: std::cell::Cell::new(XfbState::NeedBegin),
                });
                if self.xfbs.len() >= MAX_XFBS {
                    self.xfbs.remove(0);
                }
                self.xfbs.push(x.clone());
                x
            }
        };
        // SAFETY: own object. No transform feedback is active and unpaused between draws.
        unsafe { gl::BindTransformFeedback(gl::TRANSFORM_FEEDBACK, x.id) };
        self.xfb = Some(x);
        Ok(())
    }

    pub fn set_render_condition(&mut self, c: Option<(GLuint, GLenum)>) {
        self.pause_condition();
        self.render_condition = c;
        self.resume_condition();
    }

    pub fn pause_condition(&self) {
        if self.render_condition.is_some() {
            // SAFETY: active, because it is resumed after every pause.
            unsafe { gl::EndConditionalRender() }
        }
    }

    pub fn resume_condition(&self) {
        if let Some((id, mode)) = self.render_condition {
            // SAFETY: the condition is dropped before its query is.
            unsafe { gl::BeginConditionalRender(id, mode) }
        }
    }

    // ---- emission ------------------------------------------------------------------------------------------------

    fn emit_framebuffer(&mut self) {
        let fb = self.fb;
        let mut bufs = [gl::NONE; 8];
        let mut colors = [FbAttachment::default(); 8];
        for (i, surface) in self.cbufs.iter().take(8).enumerate() {
            if let Some(surface) = surface {
                colors[i] = surface.as_ref().into();
            }
        }
        let depth = self.zsbuf.as_ref().map_or((0, FbAttachment::default()), |z| {
            (formats::attachment(z.res.desc), z.as_ref().into())
        });
        let key = FbKey { colors, depth, color_count: self.cbufs.len().min(8) as u8 };
        let epoch = crate::names_epoch();
        if self.fb_epoch != epoch || self.fb_status.len() > 256 {
            self.fb_status.clear();
            self.fb_epoch = epoch;
        }
        // SAFETY: own framebuffer; surfaces were validated.
        unsafe {
            for i in 0..8u32 {
                let point = gl::COLOR_ATTACHMENT0 + i;
                match self.cbufs.get(i as usize).and_then(Option::as_ref) {
                    Some(s) => {
                        s.attach(fb, point);
                        bufs[i as usize] = point;
                        self.attached[i as usize] = true;
                    }
                    None if self.attached[i as usize] => {
                        gl::NamedFramebufferTexture(fb, point, 0, 0);
                        self.attached[i as usize] = false;
                    }
                    None => {}
                }
            }
            let point = self.zsbuf.as_ref().map(|z| formats::attachment(z.res.desc));
            if point != self.zs_attached {
                if let Some(old) = self.zs_attached {
                    gl::NamedFramebufferTexture(fb, old, 0, 0);
                }
                self.zs_attached = point;
            }
            if let (Some(z), Some(p)) = (&self.zsbuf, point) {
                z.attach(fb, p);
            }
            gl::NamedFramebufferDrawBuffers(fb, self.cbufs.len().min(8) as GLsizei, bufs.as_ptr());
            if self.cbufs.is_empty() {
                gl::NamedFramebufferDrawBuffer(fb, gl::NONE);
            }
            gl::BindFramebuffer(gl::FRAMEBUFFER, fb);
        }
        self.fb_complete = if let Some(&complete) = self.fb_status.get(&key) {
            complete
        } else {
            // SAFETY: own framebuffer with current attachments.
            let status = unsafe { gl::CheckNamedFramebufferStatus(fb, gl::DRAW_FRAMEBUFFER) };
            let complete = status == gl::FRAMEBUFFER_COMPLETE;
            self.fb_status.insert(key, complete);
            if !complete {
                let names: Vec<_> = self.cbufs.iter().chain([&self.zsbuf]).flatten().map(|s| s.desc.name).collect();
                log::debug!("virgl: incomplete framebuffer {status:#x}: {names:?}");
            }
            complete
        };
        self.emit_srgb();
    }

    fn emit_srgb(&self) {
        enable(gl::FRAMEBUFFER_SRGB, self.cbufs.iter().flatten().any(|s| s.desc.is_srgb()));
    }

    /// Blend state adjusted for alpha formats kept in red textures and for formats that have no alpha: their GL
    /// texture may have an alpha channel with garbage where the guest expects 1.
    fn emit_blend(&self) {
        let mut b = (*self.blend).clone();
        let mut color = self.blend_color;
        let a8 = |f| match f {
            gl::DST_ALPHA => gl::DST_COLOR,
            gl::ONE_MINUS_DST_ALPHA => gl::ONE_MINUS_DST_COLOR,
            f => f,
        };
        let opaque = |f| match f {
            gl::DST_ALPHA => gl::ONE,
            gl::ONE_MINUS_DST_ALPHA => gl::ZERO,
            f => f,
        };
        let n = if b.independent { 8 } else { 1 };
        // Formats may differ between buffers even when the blend state does not.
        let mixed = self.cbufs.iter().flatten().any(|s| s.is_emulated_alpha() || !s.desc.has_alpha());
        if mixed && !b.independent && self.cbufs.len() > 1 {
            b.rt = [b.rt[0]; 8];
            b.independent = true;
        }
        for (i, rt) in b.rt.iter_mut().enumerate().take(if b.independent { 8 } else { n }) {
            let Some(Some(s)) = self.cbufs.get(i) else { continue };
            if s.is_emulated_alpha() {
                if rt.enable {
                    let [_, _, src, dst] = rt.factors;
                    rt.factors = [a8(src), a8(dst), gl::ZERO, gl::ZERO];
                    rt.rgb_func = rt.alpha_func;
                    if rt.factors.iter().any(|f| (gl::CONSTANT_COLOR..=gl::ONE_MINUS_CONSTANT_ALPHA).contains(f)) {
                        color = [self.blend_color[3], 0.0, 0.0, 0.0];
                    }
                }
                rt.colormask = rt.colormask >> 3 & 1;
            } else if !s.desc.has_alpha() && rt.enable {
                rt.factors = rt.factors.map(opaque);
            }
        }
        // SAFETY: translated enums.
        unsafe {
            enable(gl::COLOR_LOGIC_OP, b.logicop.is_some());
            if let Some(op) = b.logicop {
                gl::LogicOp(op);
            }
            let mask = |m: u8| [0, 1, 2, 3].map(|i| m >> i & 1);
            if b.independent {
                for (i, rt) in b.rt.iter().enumerate().take(self.host.limits.max_draw_buffers as usize) {
                    let i = i as GLuint;
                    if rt.enable {
                        let [a, b, c, d] = rt.factors;
                        gl::BlendFuncSeparatei(i, a, b, c, d);
                        gl::BlendEquationSeparatei(i, rt.rgb_func, rt.alpha_func);
                        gl::Enablei(gl::BLEND, i);
                    } else {
                        gl::Disablei(gl::BLEND, i);
                    }
                    let [r, g, b, a] = mask(rt.colormask);
                    gl::ColorMaski(i, r, g, b, a);
                }
            } else {
                let rt = &b.rt[0];
                if rt.enable {
                    let [a, b, c, d] = rt.factors;
                    gl::BlendFuncSeparate(a, b, c, d);
                    gl::BlendEquationSeparate(rt.rgb_func, rt.alpha_func);
                }
                enable(gl::BLEND, rt.enable);
                let [r, g, b, a] = mask(rt.colormask);
                gl::ColorMask(r, g, b, a);
            }
            enable(gl::SAMPLE_ALPHA_TO_COVERAGE, b.alpha_to_coverage);
            enable(gl::SAMPLE_ALPHA_TO_ONE, b.alpha_to_one);
            enable(gl::DITHER, b.dither);
            gl::BlendColor(color[0], color[1], color[2], color[3]);
        }
    }

    fn emit_depth(&self) {
        let d = &self.dsa;
        enable(gl::DEPTH_TEST, d.depth);
        if d.depth {
            // SAFETY: translated enums.
            unsafe {
                gl::DepthFunc(d.depth_func);
                gl::DepthMask(d.depth_write as u8);
            }
        }
    }

    fn emit_stencil(&self) {
        let s = &self.dsa.stencil;
        enable(gl::STENCIL_TEST, s[0].enabled || s[1].enabled);
        if !s[0].enabled && !s[1].enabled {
            return;
        }
        let two = s[1].enabled;
        for (face, i) in [(gl::FRONT, 0), (gl::BACK, usize::from(two))] {
            let st = &s[i];
            // SAFETY: translated enums.
            unsafe {
                gl::StencilOpSeparate(face, st.fail, st.zfail, st.zpass);
                gl::StencilFuncSeparate(face, st.func, GLint::from(self.stencil_ref[i]), st.value_mask);
                gl::StencilMaskSeparate(face, st.write_mask);
            }
        }
    }

    fn emit_raster(&self) {
        let r = &self.rs;
        // SAFETY: translated enums and plain numbers.
        unsafe {
            enable(gl::DEPTH_CLAMP, !r.depth_clip());
            enable(gl::PROGRAM_POINT_SIZE, r.point_size_per_vertex());
            if r.point_size > 0.0 {
                gl::PointSize(r.point_size);
            }
            gl::LineWidth(if r.line_width > 0.0 { r.line_width } else { 1.0 });
            enable(gl::RASTERIZER_DISCARD, r.discard());
            // Core GL has one polygon mode for both faces; prefer the one that is not culled.
            let fill = if r.cull() == 1 { r.fill_back() } else { r.fill_front() };
            gl::PolygonMode(gl::FRONT_AND_BACK, fill);
            enable(gl::POLYGON_OFFSET_FILL, r.offset_tri());
            enable(gl::POLYGON_OFFSET_LINE, r.offset_line());
            enable(gl::POLYGON_OFFSET_POINT, r.offset_point());
            if self.host.offset_clamp {
                gl::PolygonOffsetClamp(r.offset_scale, r.offset_units, r.offset_clamp);
            } else {
                gl::PolygonOffset(r.offset_scale, r.offset_units);
            }
            gl::ClipControl(gl::LOWER_LEFT, if r.clip_halfz() { gl::ZERO_TO_ONE } else { gl::NEGATIVE_ONE_TO_ONE });
            gl::ProvokingVertex(if r.flatshade_first() {
                gl::FIRST_VERTEX_CONVENTION
            } else {
                gl::LAST_VERTEX_CONVENTION
            });
            if r.point_quad() {
                let origin = if r.sprite_coord_upper_left() { gl::UPPER_LEFT } else { gl::LOWER_LEFT };
                gl::PointParameteri(gl::POINT_SPRITE_COORD_ORIGIN, origin as GLint);
            }
            enable(gl::CULL_FACE, r.cull() != 0);
            gl::CullFace([gl::BACK, gl::FRONT, gl::BACK, gl::FRONT_AND_BACK][r.cull() as usize]);
            // Rows are stored top to bottom as the guest numbers them, which mirrors GL's idea of winding.
            gl::FrontFace(if r.front_ccw() { gl::CW } else { gl::CCW });
            enable(gl::LINE_SMOOTH, r.line_smooth());
            enable(gl::POLYGON_SMOOTH, r.poly_smooth());
            enable(gl::MULTISAMPLE, r.multisample());
            enable(gl::SAMPLE_MASK, r.multisample());
            enable(gl::SCISSOR_TEST, r.scissor());
        }
        self.emit_clip_distances();
        self.emit_sample_shading();
    }

    fn emit_clip_distances(&self) {
        // With user clip planes the shader writes every distance; otherwise the enables come from the state too.
        for i in 0..self.host.limits.max_clip_distances {
            enable(gl::CLIP_DISTANCE0 + i, self.rs.clip_planes >> i & 1 != 0);
        }
    }

    fn emit_sample_shading(&self) {
        let samples = self.cbufs.iter().chain([&self.zsbuf]).flatten().next().map_or(1, |s| s.res.args.nr_samples);
        enable(gl::SAMPLE_SHADING, self.rs.force_persample() || self.min_samples > 1);
        let min = if self.rs.force_persample() { 1.0 } else { self.min_samples as f32 / samples.max(1) as f32 };
        // SAFETY: clamped by GL.
        unsafe { gl::MinSampleShading(min) };
    }

    fn emit_viewports(&mut self) {
        let n = self.host.limits.max_viewports;
        for i in (0..n).filter(|i| self.dirty_viewports >> i & 1 != 0) {
            let v = &self.viewports[i as usize];
            let (sx, sy) = (v.scale[0].abs(), v.scale[1].abs());
            let (near, far) = if self.rs.clip_halfz() {
                (v.translate[2], v.translate[2] + v.scale[2])
            } else {
                (v.translate[2] - v.scale[2], v.translate[2] + v.scale[2])
            };
            // SAFETY: index below MAX_VIEWPORTS; GL clamps the sizes.
            unsafe {
                gl::ViewportIndexedf(i, v.translate[0] - sx, v.translate[1] - sy, sx * 2.0, sy * 2.0);
                gl::DepthRangeIndexed(i, f64::from(near), f64::from(far));
            }
        }
        self.dirty_viewports = 0;
    }

    fn emit_scissors(&mut self) {
        let n = self.host.limits.max_viewports;
        for i in (0..n).filter(|i| self.dirty_scissors >> i & 1 != 0) {
            let [min, max] = self.scissors[i as usize];
            let (x0, y0, x1, y1) = (min & 0xffff, min >> 16, max & 0xffff, max >> 16);
            let (w, h) = (x1.saturating_sub(x0), y1.saturating_sub(y0));
            // SAFETY: index below MAX_VIEWPORTS.
            unsafe { gl::ScissorIndexed(i, x0 as GLint, y0 as GLint, w as GLsizei, h as GLsizei) };
        }
        self.dirty_scissors = 0;
    }

    /// Applies the fixed-function state that both draws and clears depend on.
    fn emit_common(&mut self) {
        let d = self.dirty;
        if d & D_FRAMEBUFFER != 0 {
            self.emit_framebuffer();
        } else if d & D_SRGB != 0 {
            self.emit_srgb();
        }
        self.dirty &= !(D_FRAMEBUFFER | D_SRGB);
    }

    fn emit(&mut self) {
        self.emit_common();
        let d = self.dirty;
        if d & D_BLEND != 0 {
            self.emit_blend();
        }
        if d & D_DEPTH != 0 {
            self.emit_depth();
        }
        if d & D_STENCIL != 0 {
            self.emit_stencil();
        }
        if d & D_RASTER != 0 {
            self.emit_raster();
        } else if d & D_CLEARED != 0 {
            // clear() disables these two tests directly; restore only the state it touched.
            enable(gl::SCISSOR_TEST, self.rs.scissor());
            enable(gl::RASTERIZER_DISCARD, self.rs.discard());
        }
        if d & D_SAMPLE_MASK != 0 {
            // SAFETY: mask word 0 always exists.
            unsafe { gl::SampleMaski(0, self.sample_mask) };
            self.emit_sample_shading();
        }
        if d & D_TESS != 0 {
            // SAFETY: four and two floats.
            unsafe {
                gl::PatchParameterfv(gl::PATCH_DEFAULT_OUTER_LEVEL, self.tess_levels.as_ptr());
                gl::PatchParameterfv(gl::PATCH_DEFAULT_INNER_LEVEL, self.tess_levels[4..].as_ptr());
            }
        }
        self.dirty &= !(D_BLEND | D_DEPTH | D_STENCIL | D_RASTER | D_CLEARED | D_SAMPLE_MASK | D_TESS);
        if self.dirty_viewports != 0 {
            self.emit_viewports();
        }
        if self.dirty_scissors != 0 {
            self.emit_scissors();
        }
    }

    pub fn clear(&mut self, buffers: u32, color: [u32; 4], depth: f64, stencil: u32) {
        self.emit_common();
        if !self.fb_complete {
            return;
        }
        // SAFETY: the framebuffer is bound and each value has four components.
        unsafe {
            gl::Disable(gl::SCISSOR_TEST);
            gl::Disable(gl::RASTERIZER_DISCARD);
            if buffers >> 2 != 0 {
                gl::ColorMask(1, 1, 1, 1);
            }
            for (i, s) in self.cbufs.iter().enumerate().filter(|(i, _)| buffers >> (2 + i) & 1 != 0) {
                if let Some(s) = s {
                    clear_color(i as GLint, s, color);
                }
            }
            clear_zs(buffers, depth, stencil);
        }
        self.dirty |= D_CLEARED;
        if buffers >> 2 != 0 {
            self.dirty |= D_BLEND;
        }
        if buffers & 3 != 0 {
            self.dirty |= D_DEPTH | D_STENCIL;
        }
    }

    /// `rect` is x, y, width, height.
    pub fn clear_surface(&mut self, s: &Surface, buffers: u32, color: [u32; 4], rect: [u32; 4]) {
        let fb = self.fb_draw;
        let point = if s.res.desc.is_zs() { formats::attachment(s.res.desc) } else { gl::COLOR_ATTACHMENT0 };
        // SAFETY: own scratch framebuffer, detached again below.
        unsafe {
            s.attach(fb, point);
            gl::NamedFramebufferDrawBuffer(fb, if s.res.desc.is_zs() { gl::NONE } else { point });
            gl::BindFramebuffer(gl::FRAMEBUFFER, fb);
            if gl::CheckNamedFramebufferStatus(fb, gl::DRAW_FRAMEBUFFER) == gl::FRAMEBUFFER_COMPLETE {
                let [x, y, w, h] = rect.map(|v| v.min(i32::MAX as u32) as GLint);
                gl::Scissor(x, y, w, h);
                gl::Enable(gl::SCISSOR_TEST);
                gl::Disable(gl::RASTERIZER_DISCARD);
                gl::ColorMask(1, 1, 1, 1);
                enable(gl::FRAMEBUFFER_SRGB, s.desc.is_srgb());
                if s.res.desc.is_zs() {
                    let depth = f64::from_bits(u64::from(color[0]) | u64::from(color[1]) << 32);
                    clear_zs(buffers & 3, depth, color[3]);
                } else {
                    clear_color(0, s, color);
                }
            }
            gl::NamedFramebufferTexture(fb, point, 0, 0);
        }
        self.invalidate();
    }

    // ---- shaders -------------------------------------------------------------------------------------------------

    fn variant_info(&self, stage: usize) -> VariantInfo {
        self.stages[stage]
            .shader
            .as_ref()
            .and_then(|s| s.current.borrow().as_ref().map(|v| v.glsl.info.clone()))
            .unwrap_or_default()
    }

    fn shader_key(&self, stage: usize) -> ShaderKey {
        let has = |s: usize| self.stages[s].shader.is_some();
        let mut key = ShaderKey {
            pstipple_enabled: self.rs.poly_stipple() && self.output_prim(self.prim_mode) == gl::TRIANGLES,
            color_two_side: self.rs.light_twoside(),
            flatshade: self.rs.flatshade(),
            gs_present: has(GS),
            tcs_present: has(TCS),
            tes_present: has(TES),
            ..ShaderKey::default()
        };
        if stage == VS && let Some(ve) = &self.ve {
            key.vs.attrib_signed_int_bitmask = ve.signed_mask;
            key.vs.attrib_unsigned_int_bitmask = ve.unsigned_mask;
        }
        if stage == FS {
            let mut alpha_test = self.dsa.alpha;
            for (i, s) in self.cbufs.iter().enumerate().filter_map(|(i, s)| Some((i, s.as_ref()?))) {
                key.fs.cbufs_are_a8_bitmask |= u8::from(s.is_emulated_alpha()) << i;
                key.fs.cbufs_signed_int_bitmask |= u8::from(s.desc.is_sint()) << i;
                key.fs.cbufs_unsigned_int_bitmask |= u8::from(s.desc.is_uint()) << i;
                alpha_test &= !s.desc.is_int();
            }
            key.add_alpha_test = alpha_test;
            key.alpha_test = if alpha_test { self.dsa.alpha_func } else { 0 };
        }
        if stage == CS {
            key.gs_present = false;
            key.tcs_present = false;
            key.tes_present = false;
        } else {
            self.sync_io(stage, &mut key);
        }
        if stage == GS {
            key.gs.emit_clip_distance = self.rs.clip_planes != 0;
        }
        for (i, v) in self.stages[stage].views.iter().enumerate().filter_map(|(i, v)| Some((i, v.as_ref()?))) {
            if v.emulated_rect {
                key.sampler_views_emulated_rect_mask |= 1 << i;
            }
            if v.buffer && v.swizzle != formats::NO {
                key.sampler_views_lower_swizzle_mask |= 1 << i;
                key.tex_swizzle[i] = v.swizzle.iter().rev().fold(0, |a, &s| a << 3 | u16::from(s));
            }
        }
        key
    }

    /// Matches a stage's inputs and outputs with its neighbours'.
    fn sync_io(&self, stage: usize, key: &mut ShaderKey) {
        let tess = key.tcs_present || key.tes_present;
        let prev = match stage {
            VS => None,
            GS if tess => Some(TES),
            FS if key.gs_present => Some(GS),
            FS if tess => Some(TES),
            TES if key.tcs_present => Some(TCS),
            _ => Some(VS),
        };
        let prev = prev.filter(|&p| self.stages[p].shader.is_some());
        if let Some(p) = prev
            && let Some(sel) = &self.stages[p].shader
        {
            let info = sel.info.borrow();
            key.require_input_arrays = info.has_output_arrays;
            key.in_generic_expected_mask = info.out_generic_emitted_mask;
            key.in_texcoord_expected_mask = info.out_texcoord_emitted_mask;
            key.in_patch_expected_mask = info.out_patch_emitted_mask;
            key.in_arrays.clone_from(&info.output_arrays);
            key.force_invariant_inputs = info.invariant_outputs;
            key.ssbo_binding_offset = (info.ssbo_last_binding + 1).clamp(0, 255) as u8;
            key.image_binding_offset = (info.image_last_binding + 1).clamp(0, 255) as u8;
            let v = self.variant_info(p);
            key.num_in_clip = v.num_out_clip as u8;
            key.num_in_cull = v.num_out_cull as u8;
        }
        if stage == FS {
            key.fs.lower_left_origin = true;
            let mut prim = self.prim_mode;
            if let Some(p) = prev
                && let Some(sel) = &self.stages[p].shader
            {
                let info = sel.info.borrow();
                if p == GS {
                    prim = info.gs_out_prim;
                } else if p == TES && info.tes_point_mode {
                    prim = 0;
                }
            }
            key.fs.prim_is_points = prim == 0;
            if self.rs.point_quad() && prim == 0 {
                key.fs.coord_replace = self.rs.sprite_coord_enable;
            }
            return;
        }
        let next = match stage {
            VS if key.tcs_present => TCS,
            VS if key.tes_present => TES,
            VS | TES if key.gs_present => GS,
            TCS => TES,
            _ => FS,
        };
        let Some(sel) = &self.stages[next].shader else { return };
        let info = sel.info.borrow();
        let v = self.variant_info(next);
        key.use_pervertex_in = info.use_pervertex_in;
        key.require_output_arrays = info.has_input_arrays;
        key.out_generic_expected_mask = info.in_generic_emitted_mask;
        key.out_texcoord_expected_mask = info.in_texcoord_emitted_mask;
        if next == FS {
            key.fs_info = v.fs_info;
            if stage == VS
                && let Some(vs) = &self.stages[VS].shader
            {
                key.vs.fog_fixup_mask = info.fog_input_mask & !vs.info.borrow().fog_output_mask;
            }
        } else {
            key.num_out_clip = v.num_in_clip as u8;
            key.num_out_cull = v.num_in_cull as u8;
        }
    }

    fn select(&self, stage: usize) -> bool {
        match &self.stages[stage].shader {
            Some(s) => s.select(self.shader_key(stage), &self.host.cfg),
            None => true,
        }
    }

    fn select_program(&mut self) -> Option<Rc<Program>> {
        if self.stages[VS].shader.is_none() || self.stages[FS].shader.is_none() {
            return None;
        }
        // Each stage's key depends on its neighbours' variants; going down and back up settles them.
        if ![VS, TCS, TES, GS, FS, GS, TES, TCS, VS].into_iter().all(|s| self.select(s)) {
            return None;
        }
        let mut variants: [Option<Rc<Variant>>; 6] = Default::default();
        let mut uids = [0; 5];
        for s in [VS, FS, GS, TCS, TES] {
            if let Some(sel) = &self.stages[s].shader {
                let v = sel.current.borrow().clone()?;
                uids[s] = v.uid;
                variants[s] = Some(v);
            }
        }
        let fs_outputs = variants[FS].as_ref().map_or(0, |v| v.glsl.shader_info.num_outputs);
        let dual = self.blend.is_dual() && fs_outputs > 1;
        let limits = &self.host.unit_limits;
        if self.programs.len() >= MAX_PROGRAMS {
            self.programs.clear();
        }
        self.programs
            .entry((uids, dual))
            .or_insert_with(|| Program::link(&variants, dual, limits).map(Rc::new))
            .clone()
    }

    // ---- bindings ------------------------------------------------------------------------------------------------

    fn use_program(&mut self, p: &Program) {
        if self.bound.program != p.id {
            // SAFETY: linked program.
            unsafe { gl::UseProgram(p.id) };
            self.bound.program = p.id;
        }
    }

    fn bind_texture(&mut self, unit: u32, tex: GLuint, sampler: GLuint) {
        let i = unit as usize;
        if self.bound.textures.len() <= i {
            self.bound.textures.resize(i + 1, GLuint::MAX);
            self.bound.samplers.resize(i + 1, GLuint::MAX);
        }
        // SAFETY: units were checked at link time; names are live.
        unsafe {
            if self.bound.textures[i] != tex {
                gl::BindTextureUnit(unit, tex);
                self.bound.textures[i] = tex;
            }
            if self.bound.samplers[i] != sampler {
                gl::BindSampler(unit, sampler);
                self.bound.samplers[i] = sampler;
            }
        }
    }

    fn bind_ubo(&mut self, binding: u32, range: Option<(GLuint, u32, u32)>) {
        let i = binding as usize;
        if self.bound.ubos.len() <= i {
            self.bound.ubos.resize(i + 1, (GLuint::MAX, 0, 0));
        }
        let r = range.unwrap_or((0, 0, 0));
        if self.bound.ubos[i] == r {
            return;
        }
        self.bound.ubos[i] = r;
        // SAFETY: the range is inside the buffer; GL rejects misalignment.
        unsafe {
            if r.0 == 0 {
                gl::BindBufferBase(gl::UNIFORM_BUFFER, binding, 0);
            } else {
                gl::BindBufferRange(gl::UNIFORM_BUFFER, binding, r.0, r.1 as isize, r.2 as isize);
            }
        }
    }

    fn bind_stage(&mut self, p: &Program, stage: usize) {
        let Some(b) = &p.stages[stage] else { return };
        for slot in &b.samplers {
            let s = &self.stages[stage];
            let i = slot.index as usize;
            let view = s.views.get(i).and_then(Option::as_ref);
            let Some(view) = view else {
                self.bind_texture(slot.unit, 0, 0);
                continue;
            };
            let (tex, ms) = (view.tex.0, view.res.is_ms());
            let sampler = match s.samplers.get(i).and_then(Option::as_ref) {
                Some(sm) if !view.buffer && !ms => {
                    if formats::is_emulated_alpha(view.format) { sm.alpha_in_red() } else { sm.id }
                }
                _ => 0,
            };
            view.set_swizzled(slot.shadow.is_none());
            if let Some((mask, add)) = slot.shadow
                && slot.shadow_seen.get() != Some(view.swizzle)
            {
                let m = view.swizzle.map(|s| if s >= 4 { 0.0f32 } else { 1.0 });
                let a = view.swizzle.map(|s| if s == 5 { 1.0f32 } else { 0.0 });
                // SAFETY: vec4 uniforms of this program.
                unsafe {
                    gl::ProgramUniform4f(p.id, mask, m[0], m[1], m[2], m[3]);
                    gl::ProgramUniform4f(p.id, add, a[0], a[1], a[2], a[3]);
                }
                slot.shadow_seen.set(Some(view.swizzle));
            }
            self.bind_texture(slot.unit, tex, sampler);
        }
        let max_ubo = self.host.limits.max_ubo_size;
        for &(i, binding) in &b.ubos {
            let r = self.stages[stage].ubos.get(i as usize).and_then(|r| r.resolve(max_ubo));
            self.bind_ubo(binding, r);
        }
        let s = &mut self.stages[stage];
        if let Some(loc) = b.consts
            && b.num_consts > 0
            && b.consts_seen.get() != s.consts_version
        {
            let need = b.num_consts as usize * 4;
            if s.consts.len() < need {
                s.consts.resize(need, 0);
            }
            // SAFETY: `consts` holds at least `num_consts` vectors.
            unsafe { gl::ProgramUniform4uiv(p.id, loc, b.num_consts as GLsizei, s.consts.as_ptr()) };
            b.consts_seen.set(s.consts_version);
        }
        for &(i, binding) in &b.ssbos {
            let r = s.ssbos.get(i as usize).and_then(|r| r.resolve(u32::MAX));
            // SAFETY: the range is inside the buffer.
            unsafe {
                match r {
                    Some((buf, off, size)) => gl::BindBufferRange(
                        gl::SHADER_STORAGE_BUFFER,
                        binding,
                        buf,
                        off as isize,
                        size as isize,
                    ),
                    None => gl::BindBufferBase(gl::SHADER_STORAGE_BUFFER, binding, 0),
                }
            }
        }
        for &(i, unit) in &b.images {
            // SAFETY: levels and layers were checked when the image was set.
            unsafe {
                match s.images.get(i as usize).and_then(Option::as_ref) {
                    Some(v) => gl::BindImageTexture(
                        unit,
                        v.texture(),
                        v.level as GLint,
                        v.layered as u8,
                        v.layer as GLint,
                        v.access,
                        v.format,
                    ),
                    None => gl::BindImageTexture(unit, 0, 0, 0, 0, gl::READ_ONLY, gl::R32UI),
                }
            }
        }
    }

    fn bind_resources(&mut self, p: &Program) {
        let epoch = crate::names_epoch();
        if self.bound.epoch != epoch {
            self.bound = Bound { epoch, ..Bound::default() };
        }
        self.use_program(p);
        for stage in 0..6 {
            self.bind_stage(p, stage);
        }
        if let Some(b) = p.sysval_binding {
            if self.dirty & D_SYSVALS != 0 {
                let v: *const SysVals = &*self.sysvals;
                // SAFETY: plain old data of exactly the buffer's size.
                unsafe {
                    gl::NamedBufferSubData(self.sysval_buffer, 0, size_of::<SysVals>() as isize, v.cast());
                }
                self.dirty &= !D_SYSVALS;
            }
            self.bind_ubo(b, Some((self.sysval_buffer, 0, size_of::<SysVals>() as u32)));
        }
        for (i, r) in self.atomics.iter().enumerate().take(self.host.limits.max_abo_bindings as usize) {
            if let Some((buf, off, size)) = r.resolve(u32::MAX) {
                let i = i as GLuint;
                // SAFETY: the range is inside the buffer.
                unsafe { gl::BindBufferRange(gl::ATOMIC_COUNTER_BUFFER, i, buf, off as isize, size as isize) };
            }
        }
    }

    fn bind_vertices(&mut self) {
        let Some(ve) = &self.ve else {
            // SAFETY: own VAO.
            unsafe { gl::BindVertexArray(self.empty_vao) };
            return;
        };
        if self.dirty & D_VERTEX == 0 {
            return;
        }
        let n = ve.elements.len();
        let (mut bufs, mut offsets, mut strides) = ([self.zero_buffer; 32], [0isize; 32], [0; 32]);
        for (i, e) in ve.elements.iter().enumerate() {
            if let Some(v) = self.vbos.get(e.vb)
                && let Some(b) = v.res.as_ref().and_then(|r| r.buffer())
            {
                bufs[i] = b;
                offsets[i] = v.offset as isize + e.offset as isize;
                strides[i] = v.stride.min(self.host.limits.max_attrib_stride) as GLsizei;
            }
        }
        // SAFETY: `n` is at most 32; robust buffer access covers offsets past the end.
        unsafe {
            gl::BindVertexArray(ve.vao);
            if n > 0 {
                gl::VertexArrayVertexBuffers(
                    ve.vao,
                    0,
                    n as GLsizei,
                    bufs.as_ptr(),
                    offsets.as_ptr(),
                    strides.as_ptr(),
                );
            }
        }
        self.dirty &= !D_VERTEX;
    }

    // ---- draws ---------------------------------------------------------------------------------------------------

    pub fn draw(&mut self, info: &DrawInfo) {
        if info.mode != self.prim_mode {
            if reduced_prim(info.mode) != reduced_prim(self.prim_mode) {
                self.dirty |= D_SHADERS;
            }
            self.prim_mode = info.mode;
        }
        self.emit();
        if !self.fb_complete {
            return;
        }
        if self.dirty & D_SHADERS != 0 {
            self.program = self.select_program();
            self.dirty &= !D_SHADERS;
        }
        let Some(program) = self.program.clone() else { return };
        if program.reads_drawid && self.sysvals.drawid_base != info.drawid as i32 {
            self.sysvals.drawid_base = info.drawid as i32;
            self.dirty |= D_SYSVALS;
        }
        self.bind_resources(&program);
        self.bind_vertices();

        let mode = info.mode;
        let mut index_type = gl::UNSIGNED_INT;
        // SAFETY: every buffer offset below is either checked here or bounds-checked by a robust context.
        unsafe {
            if info.indexed {
                let Some((res, buf)) = self.index_buffer.as_ref().and_then(|r| Some((r, r.buffer()?))) else {
                    return;
                };
                index_type = match self.index_size {
                    1 => gl::UNSIGNED_BYTE,
                    2 => gl::UNSIGNED_SHORT,
                    _ => gl::UNSIGNED_INT,
                };
                let end = u64::from(self.index_offset) + u64::from(self.index_size) * u64::from(info.vertices().0);
                if info.indirect.is_none() && end > u64::from(res.args.width) {
                    return;
                }
                gl::BindBuffer(gl::ELEMENT_ARRAY_BUFFER, buf);
            }
            if mode == gl::PATCHES {
                let n = info.vertices_per_patch.clamp(1, self.host.limits.max_patch_vertices);
                gl::PatchParameteri(gl::PATCH_VERTICES, n as GLint);
            }
            enable(gl::PRIMITIVE_RESTART, info.primitive_restart);
            if info.primitive_restart {
                gl::PrimitiveRestartIndex(info.restart_index);
            }
            if let Some(x) = &self.xfb {
                match x.state.get() {
                    XfbState::NeedBegin => gl::BeginTransformFeedback(self.output_prim(mode)),
                    XfbState::Paused => gl::ResumeTransformFeedback(),
                }
            }
            if let Some(i) = &info.indirect {
                draw_indirect(info, i, index_type);
            } else {
                self.draw_direct(info, index_type);
            }
            if let Some(x) = &self.xfb {
                gl::PauseTransformFeedback();
                x.state.set(XfbState::Paused);
            }
        }
    }

    unsafe fn draw_direct(&self, info: &DrawInfo, index_type: GLenum) {
        let mode = info.mode;
        let signed = |v: u32| GLsizei::try_from(v).unwrap_or(0);
        // The guest sends 0 for draws that are not instanced.
        let instances = signed(info.instance_count.max(1));
        let (count, start) = info.vertices();
        let (count, start) = (signed(count), signed(start));
        // SAFETY: the index range was checked by the caller.
        unsafe {
            if !info.indexed {
                gl::DrawArraysInstancedBaseInstance(mode, start, count, instances, info.start_instance);
                return;
            }
            let at = self.index_offset as usize as *const std::ffi::c_void;
            if instances == 1 && info.start_instance == 0 && (info.min_index, info.max_index) != (0, u32::MAX) {
                let (lo, hi) = (info.min_index, info.max_index.max(info.min_index));
                gl::DrawRangeElementsBaseVertex(mode, lo, hi, count, index_type, at, info.index_bias);
            } else {
                gl::DrawElementsInstancedBaseVertexBaseInstance(
                    mode,
                    count,
                    index_type,
                    at,
                    instances,
                    info.index_bias,
                    info.start_instance,
                );
            }
        }
    }

    /// Primitive that reaches the rasterizer and stream output: points, lines or triangles.
    fn output_prim(&self, draw: u32) -> GLenum {
        if let Some(gs) = &self.stages[GS].shader {
            return match gs.info.borrow().gs_out_prim {
                gl::LINE_STRIP => gl::LINES,
                gl::TRIANGLE_STRIP => gl::TRIANGLES,
                _ => gl::POINTS,
            };
        }
        if let Some(tes) = &self.stages[TES].shader {
            let i = tes.info.borrow();
            return match i.tes_prim {
                _ if i.tes_point_mode => gl::POINTS,
                gl::LINES => gl::LINES,
                _ => gl::TRIANGLES,
            };
        }
        reduced_prim(draw)
    }

    pub fn launch_grid(&mut self, grid: [u32; 3], indirect: Option<(Rc<Resource>, u32)>) {
        if self.stages[CS].shader.is_none() || !self.select(CS) {
            return;
        }
        let Some(v) = self.stages[CS].shader.as_ref().and_then(|s| s.current.borrow().clone()) else { return };
        let limits = &self.host.unit_limits;
        if self.cs_programs.len() >= MAX_PROGRAMS {
            self.cs_programs.clear();
        }
        let program = self
            .cs_programs
            .entry(v.uid)
            .or_insert_with(|| {
                let mut stages: [Option<Rc<Variant>>; 6] = Default::default();
                stages[CS] = Some(v.clone());
                Program::link(&stages, false, limits).map(Rc::new)
            })
            .clone();
        let Some(program) = program else { return };
        self.bind_resources(&program);
        // SAFETY: GL checks the group counts; the indirect offset is checked here.
        unsafe {
            match indirect {
                Some((res, off)) => {
                    let fits = off.checked_add(12).is_some_and(|e| e <= res.args.width) && off % 4 == 0;
                    if let (true, Some(b)) = (fits, res.buffer()) {
                        gl::BindBuffer(gl::DISPATCH_INDIRECT_BUFFER, b);
                        gl::DispatchComputeIndirect(off as isize);
                    }
                }
                None => gl::DispatchCompute(grid[0], grid[1], grid[2]),
            }
        }
    }

    /// Drops everything that lives in the GL context, then the context itself. Leaves the root context current.
    pub fn destroy(mut self) {
        self.make_current();
        self.set_render_condition(None);
        let host = self.host.clone();
        let ctx = self.gl.take();
        // GL objects that are not shared die with the context, but their owners must not outlive it.
        drop(self);
        host.platform.make_root_current();
        if let Some(c) = ctx {
            host.platform.delete_context(c);
        }
    }
}

impl Drop for Sub {
    fn drop(&mut self) {
        // SAFETY: shared object owned by this sub-context.
        unsafe {
            gl::DeleteBuffers(1, &self.sysval_buffer);
            gl::DeleteBuffers(1, &self.zero_buffer);
        }
        crate::names_changed();
    }
}

unsafe fn draw_indirect(info: &DrawInfo, i: &Indirect, index_type: GLenum) {
    let Some(buf) = i.res.buffer() else { return };
    let n = i.draw_count.max(1);
    let record = if info.indexed { 20 } else { 16 };
    let stride = if i.stride == 0 { record } else { i.stride };
    let end = u64::from(i.offset) + u64::from(n - 1) * u64::from(stride) + record as u64;
    if end > u64::from(i.res.args.width) || !i.offset.is_multiple_of(4) || stride % 4 != 0 {
        return;
    }
    let at = i.offset as usize as *const std::ffi::c_void;
    let (n, stride) = (n as GLsizei, stride as GLsizei);
    // SAFETY: the records lie inside the buffer.
    unsafe {
        gl::BindBuffer(gl::DRAW_INDIRECT_BUFFER, buf);
        if let Some((count, off)) = &i.count {
            let Some(b) = count.buffer() else { return };
            if off.checked_add(4).is_none_or(|e| e > count.args.width) || !gl::MultiDrawArraysIndirectCount::is_loaded() {
                return;
            }
            gl::BindBuffer(gl::PARAMETER_BUFFER, b);
            let off = *off as isize;
            if info.indexed {
                gl::MultiDrawElementsIndirectCount(info.mode, index_type, at, off, n, stride);
            } else {
                gl::MultiDrawArraysIndirectCount(info.mode, at, off, n, stride);
            }
        } else if info.indexed {
            gl::MultiDrawElementsIndirect(info.mode, index_type, at, n, stride);
        } else {
            gl::MultiDrawArraysIndirect(info.mode, at, n, stride);
        }
    }
}

/// Clears draw buffer `i`, which holds `s`.
unsafe fn clear_color(i: GLint, s: &Surface, mut color: [u32; 4]) {
    if s.is_emulated_alpha() {
        color = [color[3], 0, 0, 0];
    }
    // SAFETY: four components each.
    unsafe {
        if s.desc.is_uint() {
            gl::ClearBufferuiv(gl::COLOR, i, color.as_ptr());
        } else if s.desc.is_sint() {
            gl::ClearBufferiv(gl::COLOR, i, color.as_ptr().cast());
        } else {
            gl::ClearBufferfv(gl::COLOR, i, color.as_ptr().cast());
        }
    }
}

/// `buffers` as in `PIPE_CLEAR_*`: bit 0 depth, bit 1 stencil.
unsafe fn clear_zs(buffers: u32, depth: f64, stencil: u32) {
    let (depth, stencil) = (depth as f32, (stencil & 0xff) as GLint);
    // SAFETY: plain values.
    unsafe {
        if buffers & 1 != 0 {
            gl::DepthMask(1);
        }
        if buffers & 2 != 0 {
            gl::StencilMask(!0);
        }
        match buffers & 3 {
            1 => gl::ClearBufferfv(gl::DEPTH, 0, &depth),
            2 => gl::ClearBufferiv(gl::STENCIL, 0, &stencil),
            3 => gl::ClearBufferfi(gl::DEPTH_STENCIL, 0, depth, stencil),
            _ => {}
        }
    }
}

fn reduced_prim(mode: u32) -> GLenum {
    match mode {
        gl::POINTS => gl::POINTS,
        gl::LINES | gl::LINE_LOOP | gl::LINE_STRIP | gl::LINES_ADJACENCY | gl::LINE_STRIP_ADJACENCY => gl::LINES,
        _ => gl::TRIANGLES,
    }
}
