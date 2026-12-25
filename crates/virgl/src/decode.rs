//! The guest's command stream.
//!
//! Ported from virglrenderer (src/vrend/vrend_decode.c), Copyright (C) 2014-2015 Red Hat Inc., MIT licence.

use crate::blit::{self, Blit, Side};
use crate::objects::*;
use crate::queries::Queries;
use crate::resource::{Backing, Resource};
use crate::shader::Selector;
use crate::state::{BufferRange, DrawInfo, Indirect, MAX_VIEWS, Sub, VertexBuffer, Viewport};
use crate::transfer::{self, Scratch};
use crate::{Box3, Error, Host, IoVec, Transfer, gl};
use gl::types::GLenum;
use std::collections::HashMap;
use std::rc::Rc;
use tgsi::{StreamOutput, StreamOutputInfo};

/// Guests use one sub-context per GL context of an application.
const MAX_SUBS: usize = 256;
/// Longest shader text; Mesa's largest are a few hundred kilobytes.
const MAX_SHADER: usize = 16 << 20;

pub struct Shared<'a> {
    pub scratch: &'a mut Scratch,
    pub queries: &'a mut Queries,
}

/// A shader whose text arrives in several packets.
struct LongShader {
    handle: u32,
    total: usize,
    text: Vec<u8>,
    so: StreamOutputInfo,
    local_mem: u32,
}

struct Entry {
    sub: Sub,
    long: [Option<LongShader>; 6],
}

pub struct Ctx {
    host: Rc<Host>,
    pub resources: HashMap<u32, Rc<Resource>>,
    subs: HashMap<u32, Entry>,
    current: u32,
    pub lost: bool,
}

fn f(v: u32) -> f32 {
    f32::from_bits(v)
}

fn exact<const N: usize>(p: &[u32]) -> Result<[u32; N], Error> {
    p.try_into().map_err(|_| Error::Command(format!("size {} instead of {N}", p.len())))
}

fn stage(v: u32) -> Result<usize, Error> {
    if v < 6 { Ok(v as usize) } else { bad("shader stage") }
}

/// Checks `start + n` against the number of slots.
fn slots(start: u32, n: usize, max: usize) -> Result<usize, Error> {
    let start = start as usize;
    if start <= max && n <= max - start { Ok(start) } else { bad("slot range") }
}

fn barrier_bits(b: u32) -> GLenum {
    if b & 0x3fff == 0x3fff {
        return gl::ALL_BARRIER_BITS;
    }
    [
        (0x1, gl::CLIENT_MAPPED_BUFFER_BARRIER_BIT),
        (0x2, gl::ATOMIC_COUNTER_BARRIER_BIT | gl::SHADER_STORAGE_BARRIER_BIT),
        (0x4, gl::QUERY_BUFFER_BARRIER_BIT),
        (0x8, gl::VERTEX_ATTRIB_ARRAY_BARRIER_BIT),
        (0x10, gl::ELEMENT_ARRAY_BARRIER_BIT),
        (0x20, gl::UNIFORM_BARRIER_BIT),
        (0x40, gl::COMMAND_BARRIER_BIT),
        (0x80, gl::TEXTURE_FETCH_BARRIER_BIT | gl::PIXEL_BUFFER_BARRIER_BIT),
        (0x100, gl::SHADER_IMAGE_ACCESS_BARRIER_BIT),
        (0x200, gl::FRAMEBUFFER_BARRIER_BIT),
        (0x400, gl::TRANSFORM_FEEDBACK_BARRIER_BIT),
        (0x1000, gl::BUFFER_UPDATE_BARRIER_BIT),
        (0x2000, gl::TEXTURE_UPDATE_BARRIER_BIT),
    ]
    .iter()
    .filter(|(p, _)| b & p != 0)
    .fold(0, |a, (_, g)| a | g)
}

fn bytes_of(d: &[u32]) -> &[u8] {
    // SAFETY: any u32 is four valid bytes.
    unsafe { std::slice::from_raw_parts(d.as_ptr().cast(), d.len() * 4) }
}

impl Ctx {
    /// Leaves the context's first GL context current.
    pub fn new(host: Rc<Host>) -> Result<Self, Error> {
        let sub = Sub::new(host.clone())?;
        let subs = HashMap::from([(0, Entry { sub, long: Default::default() })]);
        Ok(Ctx { host, resources: HashMap::new(), subs, current: 0, lost: false })
    }

    pub fn make_current(&mut self) -> bool {
        self.subs.get_mut(&self.current).is_some_and(|e| e.sub.make_current())
    }

    pub fn destroy(self) {
        for (_, e) in self.subs {
            e.sub.destroy();
        }
    }

    fn res(&self, handle: u32) -> Result<Rc<Resource>, Error> {
        self.resources.get(&handle).cloned().ok_or_else(|| Error::Command(format!("unknown resource {handle}")))
    }

    fn res_or_none(&self, handle: u32) -> Result<Option<Rc<Resource>>, Error> {
        if handle == 0 { Ok(None) } else { self.res(handle).map(Some) }
    }

    fn entry(&mut self) -> Result<&mut Entry, Error> {
        self.subs.get_mut(&self.current).ok_or_else(|| Error::Command("no sub-context".into()))
    }

    fn sub(&mut self) -> Result<&mut Sub, Error> {
        Ok(&mut self.entry()?.sub)
    }

    fn range(&self, offset: u32, size: u32, handle: u32) -> Result<BufferRange, Error> {
        Ok(BufferRange { res: self.res_or_none(handle)?, offset, size })
    }

    /// Runs a command buffer. The context must be current.
    pub fn run(&mut self, cmds: &[u32], sh: &mut Shared) -> Result<(), Error> {
        let mut at = 0;
        while at < cmds.len() {
            let header = cmds[at];
            let len = (header >> 16) as usize;
            let Some(p) = cmds.get(at + 1..at + 1 + len) else { return bad("truncated command") };
            let (cmd, ty) = (header & 0xff, header >> 8 & 0xff);
            self.command(cmd, ty, p, sh).map_err(|e| Error::Command(format!("command {cmd} (object {ty}): {e}")))?;
            at += 1 + len;
        }
        Ok(())
    }

    fn command(&mut self, cmd: u32, ty: u32, p: &[u32], sh: &mut Shared) -> Result<(), Error> {
        match cmd {
            // NOP, SET_DEBUG_FLAGS, END_TRANSFERS, SET_TWEAKS, SEND_STRING_MARKER, LINK_SHADER
            0 | 41 | 44 | 46 | 51 | 52 => {}
            1 => self.create_object(ty, p)?,
            2 => self.bind_object(ty, p)?,
            3 => {
                let [handle] = exact(p)?;
                self.sub()?.destroy_object(handle);
            }
            4 => {
                let [start, rest @ ..] = p else { return bad("size") };
                if rest.len() % 6 != 0 {
                    return bad("size");
                }
                let start = slots(*start, rest.len() / 6, 16)?;
                let sub = self.sub()?;
                for (i, v) in rest.as_chunks::<6>().0.iter().enumerate() {
                    let v = Viewport { scale: [f(v[0]), f(v[1]), f(v[2])], translate: [f(v[3]), f(v[4]), f(v[5])] };
                    sub.set_viewport(start + i, v);
                }
            }
            5 => {
                let [n, zs, surfaces @ ..] = p else { return bad("size") };
                if *n as usize != surfaces.len() || *n > self.host.limits.max_draw_buffers {
                    return bad("colour buffer count");
                }
                let sub = self.sub()?;
                let get = |h: &u32| match sub.objects.get(h) {
                    _ if *h == 0 => Ok(None),
                    Some(Object::Surface(s)) => Ok(Some(s.clone())),
                    _ => bad("surface handle"),
                };
                let zs = get(zs)?;
                if zs.as_ref().is_some_and(|z| !z.res.desc.is_zs()) {
                    return bad("depth buffer format");
                }
                let cbufs = surfaces.iter().map(get).collect::<Result<Vec<_>, _>>()?;
                if cbufs.iter().flatten().any(|c| c.res.desc.is_zs()) {
                    return bad("colour buffer format");
                }
                sub.set_framebuffer(cbufs, zs);
            }
            6 => {
                if !p.len().is_multiple_of(3) || p.len() / 3 > 32 {
                    return bad("size");
                }
                let mut v = Vec::with_capacity(p.len() / 3);
                for b in p.as_chunks::<3>().0 {
                    v.push(VertexBuffer { stride: b[0], offset: b[1], res: self.res_or_none(b[2])? });
                }
                self.sub()?.set_vertex_buffers(v);
            }
            7 => {
                let [buffers, r, g, b, a, d0, d1, stencil] = exact(p)?;
                let depth = f64::from_bits(u64::from(d0) | u64::from(d1) << 32);
                self.sub()?.clear(buffers, [r, g, b, a], depth, stencil);
            }
            8 => self.draw(p)?,
            9 => {
                let Some((head, data)) = p.split_first_chunk::<11>() else { return bad("size") };
                let (res, mut t) = self.transfer(head)?;
                t.offset = 0;
                let bytes = bytes_of(data);
                let iov = IoVec { ptr: bytes.as_ptr().cast_mut(), len: bytes.len() };
                // Uploading only reads from the backing.
                transfer::upload(&res, &Backing::new(vec![iov])?, &t, sh.scratch)?;
            }
            10 => {
                let [st, start, handles @ ..] = p else { return bad("size") };
                let (st, start) = (stage(*st)?, slots(*start, handles.len(), MAX_VIEWS)?);
                let sub = self.sub()?;
                let get = |h: &u32| match sub.objects.get(h) {
                    _ if *h == 0 => Ok(None),
                    Some(Object::SamplerView(v)) => Ok(Some(v.clone())),
                    _ => bad("sampler view handle"),
                };
                let views = handles.iter().map(get).collect::<Result<_, _>>()?;
                sub.set_views(st, start, views);
            }
            11 => match *p {
                [0] | [0, _, _] => self.sub()?.set_index_buffer(None, 0, 0),
                [handle, size, offset] => {
                    if !matches!(size, 1 | 2 | 4) {
                        return bad("index size");
                    }
                    let res = self.res(handle)?;
                    self.sub()?.set_index_buffer(Some(res), size, offset);
                }
                _ => return bad("size"),
            },
            12 => {
                let [st, index, data @ ..] = p else { return bad("size") };
                let st = stage(*st)?;
                if *index == 0 {
                    self.sub()?.set_constants(st, data);
                }
            }
            13 => {
                let [r] = exact(p)?;
                self.sub()?.set_stencil_ref([r as u8, (r >> 8) as u8]);
            }
            14 => {
                let c: [u32; 4] = exact(p)?;
                self.sub()?.set_blend_color(c.map(f));
            }
            15 => {
                let [start, rest @ ..] = p else { return bad("size") };
                let start = slots(*start, rest.len() / 2, 16)?;
                let sub = self.sub()?;
                for (i, s) in rest.as_chunks::<2>().0.iter().enumerate() {
                    sub.set_scissor(start + i, [s[0], s[1]]);
                }
            }
            16 => self.blit(p)?,
            17 => {
                let [dst, dst_level, dx, dy, dz, src, src_level, x, y, z, w, h, d] = exact(p)?;
                let (dst, src) = (self.res(dst)?, self.res(src)?);
                let b = Box3 { x, y, z, w, h, d };
                blit::copy_region(&dst, dst_level, [dx, dy, dz], &src, src_level, &b)?;
            }
            18 => {
                let [st, start, handles @ ..] = p else { return bad("size") };
                let (st, start) = (stage(*st)?, slots(*start, handles.len(), MAX_VIEWS)?);
                let sub = self.sub()?;
                for (i, h) in handles.iter().enumerate() {
                    let s = match sub.objects.get(h) {
                        _ if *h == 0 => None,
                        Some(Object::Sampler(s)) => Some(s.clone()),
                        _ => return bad("sampler handle"),
                    };
                    sub.set_sampler(st, start + i, s);
                }
            }
            19 | 20 => {
                let [handle] = exact(p)?;
                let q = self.query(handle)?;
                // SAFETY: a query of this context; misuse is a GL error without effect.
                unsafe {
                    match (cmd, q.target) {
                        (19, gl::TIMESTAMP) => {}
                        (_, gl::TIMESTAMP) => gl::QueryCounter(q.id, gl::TIMESTAMP),
                        (19, t) => gl::BeginQueryIndexed(t, q.index, q.id),
                        (_, t) => gl::EndQueryIndexed(t, q.index),
                    }
                }
            }
            21 => {
                let [handle, _wait] = exact(p)?;
                sh.queries.request(&*self.query(handle)?);
            }
            22 => {
                let rows: [u32; 32] = exact(p)?;
                self.sub()?.set_stipple(&rows);
            }
            23 => {
                let planes: [u32; 32] = exact(p)?;
                self.sub()?.set_clip_planes(&planes);
            }
            24 => {
                let [mask] = exact(p)?;
                self.sub()?.set_sample_mask(mask);
            }
            25 => {
                let [_append, handles @ ..] = p else { return bad("size") };
                if handles.len() > 4 {
                    return bad("stream output target count");
                }
                self.sub()?.set_so_targets(handles)?;
            }
            26 => {
                let [handle, inverted, mode] = exact(p)?;
                let condition = if handle == 0 {
                    None
                } else {
                    let modes = if inverted != 0 {
                        [
                            gl::QUERY_WAIT_INVERTED,
                            gl::QUERY_NO_WAIT_INVERTED,
                            gl::QUERY_BY_REGION_WAIT_INVERTED,
                            gl::QUERY_BY_REGION_NO_WAIT_INVERTED,
                        ]
                    } else {
                        [gl::QUERY_WAIT, gl::QUERY_NO_WAIT, gl::QUERY_BY_REGION_WAIT, gl::QUERY_BY_REGION_NO_WAIT]
                    };
                    let Some(&mode) = modes.get(mode as usize) else { return bad("render condition mode") };
                    Some((self.query(handle)?.id, mode))
                };
                self.sub()?.set_render_condition(condition);
            }
            27 => {
                let [st, index, offset, size, handle] = exact(p)?;
                let (st, index) = (stage(st)?, slots(index, 1, 32)?);
                let r = self.range(offset, size, handle)?;
                self.sub()?.set_ubo(st, index, r);
            }
            28 => {
                let [id] = exact(p)?;
                if id != self.current && self.subs.contains_key(&id) {
                    self.current = id;
                    if !self.make_current() {
                        return bad("cannot switch GL contexts");
                    }
                }
            }
            29 => {
                let [id] = exact(p)?;
                if self.subs.contains_key(&id) {
                    return Ok(());
                }
                if self.subs.len() >= MAX_SUBS {
                    return bad("too many sub-contexts");
                }
                let sub = Sub::new(self.host.clone())?;
                self.subs.insert(id, Entry { sub, long: Default::default() });
                self.make_current();
            }
            30 => {
                let [id] = exact(p)?;
                if id == 0 {
                    return Ok(());
                }
                if let Some(e) = self.subs.remove(&id) {
                    e.sub.destroy();
                    if id == self.current {
                        self.current = 0;
                    }
                    self.make_current();
                }
            }
            31 => {
                let [handle, st] = exact(p)?;
                let st = stage(st)?;
                let sub = self.sub()?;
                let s = match sub.objects.get(&handle) {
                    _ if handle == 0 => None,
                    Some(Object::Shader(s)) if s.stage == st => Some(s.clone()),
                    _ => return bad("shader handle"),
                };
                sub.bind_shader(st, s);
            }
            32 => {
                let t: [u32; 6] = exact(p)?;
                self.sub()?.set_tess_levels(t.map(f));
            }
            33 => {
                let [n] = exact(p)?;
                self.sub()?.set_min_samples(n);
            }
            34 => {
                let [st, start, rest @ ..] = p else { return bad("size") };
                let (st, start) = (stage(*st)?, slots(*start, rest.len() / 3, 32)?);
                for (i, b) in rest.as_chunks::<3>().0.iter().enumerate() {
                    let r = self.range(b[0], b[1], b[2])?;
                    self.sub()?.set_ssbo(st, start + i, r);
                }
            }
            35 => {
                let [st, start, rest @ ..] = p else { return bad("size") };
                let (st, start) = (stage(*st)?, slots(*start, rest.len() / 5, 32)?);
                for (i, v) in rest.as_chunks::<5>().0.iter().enumerate() {
                    let view = match self.res_or_none(v[4])? {
                        Some(res) => Some(ImageView::new(res, v[0], v[1], v[2], v[3], &self.host)?),
                        None => None,
                    };
                    self.sub()?.set_image(st, start + i, view);
                }
            }
            36 => {
                let [bits] = exact(p)?;
                // SAFETY: valid bits only.
                unsafe { gl::MemoryBarrier(barrier_bits(bits)) };
            }
            37 => {
                let [_, _, _, x, y, z, handle, offset] = exact(p)?;
                let indirect = self.res_or_none(handle)?.map(|r| (r, offset));
                self.sub()?.launch_grid([x, y, z], indirect);
            }
            38 => {
                let [size, layers] = exact(p)?;
                self.sub()?.set_framebuffer_defaults(size & 0xffff, size >> 16, layers & 0xffff, layers >> 16);
            }
            39 => {
                // SAFETY: no arguments.
                unsafe { gl::TextureBarrier() };
            }
            40 => {
                let [start, rest @ ..] = p else { return bad("size") };
                let start = slots(*start, rest.len() / 3, 32)?;
                for (i, b) in rest.as_chunks::<3>().0.iter().enumerate() {
                    let r = self.range(b[0], b[1], b[2])?;
                    self.sub()?.set_atomic(start + i, r);
                }
            }
            42 => self.query_to_buffer(p)?,
            43 => {
                let Some((head, &[offset, direction])) = p.split_first_chunk::<11>() else { return bad("size") };
                let (res, mut t) = self.transfer(head)?;
                t.offset = u64::from(offset);
                let mem = res.backing.borrow();
                match direction {
                    1 => transfer::upload(&res, &mem, &t, sh.scratch)?,
                    2 => transfer::download(&res, &mem, &t, sh.scratch)?,
                    _ => return bad("transfer direction"),
                }
            }
            45 => {
                let Some((head, &[staging, offset, flags])) = p.split_first_chunk::<11>() else {
                    return bad("size");
                };
                let (res, mut t) = self.transfer(head)?;
                t.offset = u64::from(offset);
                let staging = self.res(staging)?;
                let mem = staging.backing.borrow();
                if flags & 2 != 0 {
                    transfer::download(&res, &mem, &t, sh.scratch)?;
                } else {
                    transfer::upload(&res, &mem, &t, sh.scratch)?;
                }
            }
            47 => {
                let [res, level, x, y, z, w, h, d, d0, d1, d2, d3] = exact(p)?;
                let res = self.res(res)?;
                blit::clear_texture(&res, level, &Box3 { x, y, z, w, h, d }, [d0, d1, d2, d3])?;
            }
            50 => {
                let [res] = exact(p)?;
                self.memory_info(&*self.res(res)?);
            }
            62 => {
                let [flags, surface, c0, c1, c2, c3, x, y, w, h] = exact(p)?;
                let sub = self.sub()?;
                let s = match sub.objects.get(&surface) {
                    Some(Object::Surface(s)) => s.clone(),
                    _ => return bad("surface handle"),
                };
                let conditional = flags & 1 != 0;
                if !conditional {
                    sub.pause_condition();
                }
                sub.clear_surface(&s, flags >> 1 & 7, [c0, c1, c2, c3], [x, y, w, h]);
                if !conditional {
                    sub.resume_condition();
                }
            }
            _ => return bad("not supported"),
        }
        Ok(())
    }

    /// Fields shared by the transfer commands. The caller sets the offset.
    fn transfer(&self, p: &[u32; 11]) -> Result<(Rc<Resource>, Transfer), Error> {
        let &[res, level, _usage, stride, layer_stride, x, y, z, w, h, d] = p;
        let t = Transfer { level, stride, layer_stride, offset: 0, region: Box3 { x, y, z, w, h, d } };
        Ok((self.res(res)?, t))
    }

    fn query(&mut self, handle: u32) -> Result<Rc<Query>, Error> {
        match self.sub()?.objects.get(&handle) {
            Some(Object::Query(q)) => Ok(q.clone()),
            _ => bad("query handle"),
        }
    }

    fn query_to_buffer(&mut self, p: &[u32]) -> Result<(), Error> {
        let [handle, qbo, wait, result_type, offset, index] = exact(p)?;
        let q = self.query(handle)?;
        let res = self.res(qbo)?;
        let size = if result_type < 2 { 4 } else { 8 };
        let fits = offset.checked_add(size).is_some_and(|e| e <= res.args.width) && offset % size == 0;
        let (Some(buf), true) = (res.buffer(), fits) else { return bad("query buffer range") };
        let what = match (index, wait) {
            (u32::MAX, _) => gl::QUERY_RESULT_AVAILABLE,
            (_, 0) => gl::QUERY_RESULT_NO_WAIT,
            _ => gl::QUERY_RESULT,
        };
        let at = offset as isize;
        // SAFETY: the range was checked.
        unsafe {
            match result_type {
                0 => gl::GetQueryBufferObjectiv(q.id, buf, what, at),
                1 => gl::GetQueryBufferObjectuiv(q.id, buf, what, at),
                2 => gl::GetQueryBufferObjecti64v(q.id, buf, what, at),
                3 => gl::GetQueryBufferObjectui64v(q.id, buf, what, at),
                _ => return bad("query result type"),
            }
        }
        Ok(())
    }

    fn memory_info(&self, res: &Resource) {
        if !self.host.limits.has("GL_NVX_gpu_memory_info") {
            return;
        }
        let v = [
            gl::GPU_MEMORY_INFO_DEDICATED_VIDMEM_NVX,
            gl::GPU_MEMORY_INFO_CURRENT_AVAILABLE_VIDMEM_NVX,
            gl::GPU_MEMORY_INFO_TOTAL_AVAILABLE_MEMORY_NVX,
            gl::GPU_MEMORY_INFO_CURRENT_AVAILABLE_VIDMEM_NVX,
            gl::GPU_MEMORY_INFO_EVICTED_MEMORY_NVX,
            gl::GPU_MEMORY_INFO_EVICTION_COUNT_NVX,
        ]
        .map(|p| crate::caps::get_int(p).max(0) as u32);
        let v = [v[0], v[1], v[2].saturating_sub(v[0]), v[2].saturating_sub(v[0]), v[4], v[5]];
        res.write_guest(0, bytes_of(&v));
    }

    fn draw(&mut self, p: &[u32]) -> Result<(), Error> {
        if !matches!(p.len(), 12 | 14 | 20) {
            return bad("size");
        }
        if p[2] > 14 || (7..=9).contains(&p[2]) {
            return bad("primitive type");
        }
        let mut d = DrawInfo {
            start: p[0],
            count: p[1],
            mode: p[2],
            indexed: p[3] != 0,
            instance_count: p[4],
            index_bias: p[5] as i32,
            start_instance: p[6],
            primitive_restart: p[7] != 0,
            restart_index: p[8],
            min_index: p[9],
            max_index: p[10],
            so_count: p[11],
            ..DrawInfo::default()
        };
        if p.len() >= 14 {
            d.vertices_per_patch = p[12];
            d.drawid = p[13];
        }
        if p.len() == 20 && p[14] != 0 {
            d.indirect = Some(Indirect {
                res: self.res(p[14])?,
                offset: p[15],
                stride: p[16],
                draw_count: p[17],
                count: self.res_or_none(p[19])?.map(|r| (r, p[18])),
            });
        }
        self.sub()?.draw(&d);
        Ok(())
    }

    fn blit(&mut self, p: &[u32]) -> Result<(), Error> {
        let p: [u32; 21] = exact(p)?;
        let side = |s: &[u32]| -> Result<Side, Error> {
            let v = |i: usize| s[i] as i32;
            Ok(Side {
                res: self.res(s[0])?,
                level: s[1],
                format: s[2],
                x: v(3),
                y: v(4),
                z: v(5),
                w: v(6),
                h: v(7),
                d: v(8),
            })
        };
        let (dst, src) = (side(&p[3..12])?, side(&p[12..21])?);
        let corners = [p[1] & 0xffff, p[1] >> 16, p[2] & 0xffff, p[2] >> 16];
        let b = Blit {
            dst,
            src,
            mask: p[0] & 0xff,
            linear: p[0] >> 8 & 3 != 0,
            scissor: (p[0] >> 10 & 1 != 0).then_some(corners),
            render_condition: p[0] >> 11 & 1 != 0,
        };
        self.sub()?.blit(&b)
    }

    fn bind_object(&mut self, ty: u32, p: &[u32]) -> Result<(), Error> {
        let [handle] = exact(p)?;
        let sub = self.sub()?;
        let o = sub.objects.get(&handle).cloned();
        match (ty, o) {
            (1, None) if handle == 0 => sub.bind_blend(None),
            (2, None) if handle == 0 => sub.bind_rasterizer(None),
            (3, None) if handle == 0 => sub.bind_dsa(None),
            (5, None) if handle == 0 => sub.bind_vertex_elements(None),
            (1, Some(Object::Blend(b))) => sub.bind_blend(Some(b)),
            (2, Some(Object::Rasterizer(r))) => sub.bind_rasterizer(Some(r)),
            (3, Some(Object::Dsa(d))) => sub.bind_dsa(Some(d)),
            (5, Some(Object::VertexElements(v))) => sub.bind_vertex_elements(Some(v)),
            _ => return bad("object handle"),
        }
        Ok(())
    }

    fn create_object(&mut self, ty: u32, p: &[u32]) -> Result<(), Error> {
        let Some((&handle, p)) = p.split_first() else { return bad("size") };
        if handle == 0 {
            return bad("object handle 0");
        }
        let host = self.host.clone();
        let res = |i: usize| self.res(p.get(i).copied().unwrap_or(0));
        let o = match ty {
            1 => Object::Blend(Rc::new(Blend::decode(p)?)),
            2 => Object::Rasterizer(Rc::new(Rasterizer::decode(p)?)),
            3 => Object::Dsa(Rc::new(Dsa::decode(p)?)),
            4 => return self.create_shader(handle, p),
            5 => Object::VertexElements(Rc::new(VertexElements::decode(p, &host)?)),
            6 => Object::SamplerView(Rc::new(SamplerView::decode(p, res(0)?, &host)?)),
            7 => Object::Sampler(Rc::new(Sampler::decode(p, &host)?)),
            8 | 11 => Object::Surface(Rc::new(Surface::decode(p, res(0)?, &host)?)),
            9 => Object::Query(Rc::new(Query::decode(p, res(2)?)?)),
            10 => {
                let [handle, offset, size] = exact(p)?;
                Object::SoTarget(Rc::new(SoTarget::new(self.res(handle)?, offset, size)?))
            }
            _ => return bad("object type"),
        };
        let sub = self.sub()?;
        sub.destroy_object(handle);
        sub.objects.insert(handle, o);
        Ok(())
    }

    fn create_shader(&mut self, handle: u32, p: &[u32]) -> Result<(), Error> {
        let &[ty, offlen, _tokens, num_so, ref rest @ ..] = p else { return bad("size") };
        let st = stage(ty)?;
        let e = self.entry()?;
        // Compute shaders pass the size of their shared memory in place of the output count.
        let (so_count, local_mem) = if st == crate::shader::CS { (0, num_so) } else { (num_so as usize, 0) };
        let (value, continued) = ((offlen & 0x7fff_ffff) as usize, offlen >> 31 != 0);
        if continued {
            let Some(mut l) = e.long[st].take() else { return bad("shader continuation without a start") };
            let text = bytes_of(rest);
            if l.handle != handle || value != l.text.len() || text.is_empty() {
                return bad("shader continuation");
            }
            let n = text.len().min(l.total - l.text.len());
            l.text.extend_from_slice(&text[..n]);
            if l.text.len() < l.total {
                e.long[st] = Some(l);
                return Ok(());
            }
            return finish_shader(&mut e.sub, st, l);
        }
        if so_count > 64 {
            return bad("stream output count");
        }
        let (so, text) = if so_count > 0 {
            let head = 4 + 2 * so_count;
            if rest.len() < head {
                return bad("size");
            }
            (stream_output(&rest[..head])?, &rest[head..])
        } else {
            (StreamOutputInfo::default(), rest)
        };
        let text = bytes_of(text);
        if !(4..=MAX_SHADER).contains(&value) || value.div_ceil(4) * 4 < text.len() {
            return bad("shader length");
        }
        let n = text.len().min(value);
        let l = LongShader { handle, total: value, text: text[..n].to_vec(), so, local_mem };
        if n < value {
            e.long[st] = Some(l);
            return Ok(());
        }
        finish_shader(&mut e.sub, st, l)
    }
}

fn finish_shader(sub: &mut Sub, st: usize, l: LongShader) -> Result<(), Error> {
    let end = l.text.iter().position(|&b| b == 0);
    let Some(end) = end else { return bad("shader text is not terminated") };
    let Ok(text) = std::str::from_utf8(&l.text[..end]) else { return bad("shader text") };
    let s = Rc::new(Selector::new(st, text, l.so, l.local_mem));
    sub.destroy_object(l.handle);
    sub.objects.insert(l.handle, Object::Shader(s));
    Ok(())
}

fn stream_output(p: &[u32]) -> Result<StreamOutputInfo, Error> {
    let (strides, outputs) = p.split_at(4);
    let mut so = StreamOutputInfo { stride: [strides[0], strides[1], strides[2], strides[3]], outputs: Vec::new() };
    if so.stride.iter().any(|&s| s > 512) {
        return bad("stream output stride");
    }
    let mut seen = [false; 256];
    for o in outputs.as_chunks::<2>().0 {
        let register_index = o[0] & 0xff;
        let num_components = o[0] >> 10 & 7;
        let start_component = o[0] >> 8 & 3;
        let output_buffer = o[0] >> 13 & 7;
        if num_components == 0 || start_component + num_components > 4 || output_buffer > 3 {
            return bad("stream output");
        }
        let again = std::mem::replace(&mut seen[register_index as usize], true);
        so.outputs.push(StreamOutput {
            register_index,
            start_component,
            num_components,
            output_buffer,
            dst_offset: o[0] >> 16,
            stream: o[1] & 3,
            need_temp: num_components < 4 || again,
        });
    }
    Ok(so)
}
