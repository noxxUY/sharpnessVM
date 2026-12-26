//! Gallium state objects as the guest creates them, and the GL objects behind them.
//!
//! Ported from virglrenderer (src/vrend/vrend_renderer.c, vrend_decode.c), Copyright (C) 2014-2015 Red Hat Inc.,
//! MIT licence.

use crate::formats::{self, Kind, Layout, NO, desc, fmt};
use crate::resource::{self, BUFFER, Resource, TEX_1D, TEX_1D_ARRAY, TEX_2D_ARRAY, TEX_3D, TEX_CUBE, TEX_CUBE_ARRAY, TEX_RECT};
use crate::{Error, Host, gl};
use gl::types::{GLenum, GLint, GLuint};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

pub fn bad<T>(what: &str) -> Result<T, Error> {
    Err(Error::Command(what.into()))
}

fn table(t: &[GLenum], i: u32, what: &str) -> Result<GLenum, Error> {
    t.get(i as usize).copied().filter(|&v| v != INVALID).ok_or_else(|| Error::Command(format!("{what} {i}")))
}

const INVALID: GLenum = u32::MAX;

pub const FUNCS: [GLenum; 8] =
    [gl::NEVER, gl::LESS, gl::EQUAL, gl::LEQUAL, gl::GREATER, gl::NOTEQUAL, gl::GEQUAL, gl::ALWAYS];

const BLEND_FUNCS: [GLenum; 5] =
    [gl::FUNC_ADD, gl::FUNC_SUBTRACT, gl::FUNC_REVERSE_SUBTRACT, gl::MIN, gl::MAX];

/// Indexed by `PIPE_BLENDFACTOR_*`; 0 is what the guest sends for unused factors.
const BLEND_FACTORS: [GLenum; 0x1b] = [
    gl::ZERO,
    gl::ONE,
    gl::SRC_COLOR,
    gl::SRC_ALPHA,
    gl::DST_ALPHA,
    gl::DST_COLOR,
    gl::SRC_ALPHA_SATURATE,
    gl::CONSTANT_COLOR,
    gl::CONSTANT_ALPHA,
    gl::SRC1_COLOR,
    gl::SRC1_ALPHA,
    INVALID,
    INVALID,
    INVALID,
    INVALID,
    INVALID,
    INVALID,
    gl::ZERO,
    gl::ONE_MINUS_SRC_COLOR,
    gl::ONE_MINUS_SRC_ALPHA,
    gl::ONE_MINUS_DST_ALPHA,
    gl::ONE_MINUS_DST_COLOR,
    INVALID,
    gl::ONE_MINUS_CONSTANT_COLOR,
    gl::ONE_MINUS_CONSTANT_ALPHA,
    gl::ONE_MINUS_SRC1_COLOR,
    gl::ONE_MINUS_SRC1_ALPHA,
];

const LOGIC_OPS: [GLenum; 16] = [
    gl::CLEAR,
    gl::NOR,
    gl::AND_INVERTED,
    gl::COPY_INVERTED,
    gl::AND_REVERSE,
    gl::INVERT,
    gl::XOR,
    gl::NAND,
    gl::AND,
    gl::EQUIV,
    gl::NOOP,
    gl::OR_INVERTED,
    gl::COPY,
    gl::OR_REVERSE,
    gl::OR,
    gl::SET,
];

const STENCIL_OPS: [GLenum; 8] =
    [gl::KEEP, gl::ZERO, gl::REPLACE, gl::INCR, gl::DECR, gl::INCR_WRAP, gl::DECR_WRAP, gl::INVERT];

fn bits(v: u32, at: u32, n: u32) -> u32 {
    v >> at & ((1 << n) - 1)
}

fn bit(v: u32, at: u32) -> bool {
    v >> at & 1 != 0
}

#[derive(Clone, Copy, Default, PartialEq)]
pub struct RtBlend {
    pub enable: bool,
    /// rgb src, rgb dst, alpha src, alpha dst
    pub factors: [GLenum; 4],
    pub rgb_func: GLenum,
    pub alpha_func: GLenum,
    pub colormask: u8,
}

#[derive(Clone, Default)]
pub struct Blend {
    pub independent: bool,
    pub logicop: Option<GLenum>,
    pub dither: bool,
    pub alpha_to_coverage: bool,
    pub alpha_to_one: bool,
    pub rt: [RtBlend; 8],
}

impl Blend {
    /// `p` is the payload after the handle.
    pub fn decode(p: &[u32]) -> Result<Self, Error> {
        let [s0, s1, rts @ ..] = p else { return bad("blend state size") };
        if rts.len() != 8 {
            return bad("blend state size");
        }
        let mut b = Blend {
            independent: bit(*s0, 0),
            logicop: if bit(*s0, 1) { Some(LOGIC_OPS[(s1 & 0xf) as usize]) } else { None },
            dither: bit(*s0, 2),
            alpha_to_coverage: bit(*s0, 3),
            alpha_to_one: bit(*s0, 4),
            rt: Default::default(),
        };
        for (rt, &v) in b.rt.iter_mut().zip(rts) {
            rt.enable = bit(v, 0);
            rt.colormask = bits(v, 27, 4) as u8;
            if rt.enable {
                let factor = |at| table(&BLEND_FACTORS, bits(v, at, 5), "blend factor");
                rt.factors = [factor(4)?, factor(9)?, factor(17)?, factor(22)?];
                rt.rgb_func = table(&BLEND_FUNCS, bits(v, 1, 3), "blend function")?;
                rt.alpha_func = table(&BLEND_FUNCS, bits(v, 14, 3), "blend function")?;
            }
        }
        Ok(b)
    }

    /// Whether render target 0 reads the second colour output.
    pub fn is_dual(&self) -> bool {
        self.rt[0].enable
            && self.rt[0].factors.iter().any(|f| {
                matches!(*f, gl::SRC1_COLOR | gl::SRC1_ALPHA | gl::ONE_MINUS_SRC1_COLOR | gl::ONE_MINUS_SRC1_ALPHA)
            })
    }
}

#[derive(Clone, Copy, Default)]
pub struct Stencil {
    pub enabled: bool,
    pub func: GLenum,
    pub fail: GLenum,
    pub zfail: GLenum,
    pub zpass: GLenum,
    pub value_mask: u32,
    pub write_mask: u32,
}

#[derive(Clone, Default)]
pub struct Dsa {
    pub depth: bool,
    pub depth_write: bool,
    pub depth_func: GLenum,
    pub stencil: [Stencil; 2],
    pub alpha: bool,
    pub alpha_func: u8,
    pub alpha_ref: f32,
}

impl Dsa {
    pub fn decode(p: &[u32]) -> Result<Self, Error> {
        let &[s0, front, back, alpha_ref] = p else { return bad("depth/stencil state size") };
        let stencil = |v: u32| Stencil {
            enabled: bit(v, 0),
            func: FUNCS[bits(v, 1, 3) as usize],
            fail: STENCIL_OPS[bits(v, 4, 3) as usize],
            zpass: STENCIL_OPS[bits(v, 7, 3) as usize],
            zfail: STENCIL_OPS[bits(v, 10, 3) as usize],
            value_mask: bits(v, 13, 8),
            write_mask: bits(v, 21, 8),
        };
        Ok(Dsa {
            depth: bit(s0, 0),
            depth_write: bit(s0, 1),
            depth_func: FUNCS[bits(s0, 2, 3) as usize],
            stencil: [stencil(front), stencil(back)],
            alpha: bit(s0, 8),
            alpha_func: bits(s0, 9, 3) as u8,
            alpha_ref: f32::from_bits(alpha_ref),
        })
    }
}

#[derive(Clone, Default)]
pub struct Rasterizer {
    bits: u32,
    pub point_size: f32,
    pub sprite_coord_enable: u32,
    pub clip_planes: u32,
    pub line_width: f32,
    pub offset_units: f32,
    pub offset_scale: f32,
    pub offset_clamp: f32,
}

macro_rules! rs_bits {
    ($($name:ident $at:expr),* $(,)?) => {
        $(pub fn $name(&self) -> bool { bit(self.bits, $at) })*
    };
}

impl Rasterizer {
    pub fn decode(p: &[u32]) -> Result<Self, Error> {
        let &[bits, point_size, sprite, s3, line_width, units, scale, clamp] = p else {
            return bad("rasterizer state size");
        };
        Ok(Rasterizer {
            bits,
            point_size: f32::from_bits(point_size),
            sprite_coord_enable: sprite,
            clip_planes: s3 >> 24,
            line_width: f32::from_bits(line_width),
            offset_units: f32::from_bits(units),
            offset_scale: f32::from_bits(scale),
            offset_clamp: f32::from_bits(clamp),
        })
    }

    rs_bits! {
        flatshade 0, depth_clip 1, clip_halfz 2, discard 3, flatshade_first 4, light_twoside 5,
        sprite_coord_upper_left 6, point_quad 7, scissor 14, front_ccw 15, offset_line 18, offset_point 19,
        offset_tri 20, poly_smooth 21, poly_stipple 22, point_size_per_vertex 24, multisample 25, line_smooth 26,
        force_persample 31,
    }

    /// `PIPE_FACE_*`: 1 front, 2 back.
    pub fn cull(&self) -> u32 {
        bits(self.bits, 8, 2)
    }
    pub fn fill_front(&self) -> GLenum {
        [gl::FILL, gl::LINE, gl::POINT, gl::FILL][bits(self.bits, 10, 2) as usize]
    }
    pub fn fill_back(&self) -> GLenum {
        [gl::FILL, gl::LINE, gl::POINT, gl::FILL][bits(self.bits, 12, 2) as usize]
    }
}

/// One vertex attribute. Every attribute gets its own GL binding point, so attributes that share a buffer may
/// still differ in divisor, and large source offsets are not subject to the relative offset limit.
pub struct Element {
    pub offset: u32,
    pub vb: usize,
}

pub struct VertexElements {
    pub vao: GLuint,
    pub elements: Vec<Element>,
    pub signed_mask: u32,
    pub unsigned_mask: u32,
}

impl VertexElements {
    pub fn decode(p: &[u32], host: &Host) -> Result<Self, Error> {
        if !p.len().is_multiple_of(4) || p.len() / 4 > host.limits.max_attribs as usize {
            return bad("vertex element count");
        }
        let mut v = VertexElements { vao: 0, elements: Vec::new(), signed_mask: 0, unsigned_mask: 0 };
        // SAFETY: a new VAO owned by `v`; indices are below MAX_VERTEX_ATTRIBS.
        unsafe { gl::CreateVertexArrays(1, &mut v.vao) };
        for (i, e) in p.as_chunks::<4>().0.iter().enumerate() {
            let i = i as GLuint;
            let &[offset, divisor, vb, format] = e;
            if vb >= 32 {
                return bad("vertex buffer index");
            }
            let (size, ty, norm, int) = vertex_format(format)?;
            if int == Some(Kind::Signed) {
                v.signed_mask |= 1 << i;
            } else if int.is_some() {
                v.unsigned_mask |= 1 << i;
            }
            // SAFETY: as above.
            unsafe {
                if int.is_some() {
                    gl::VertexArrayAttribIFormat(v.vao, i, size, ty, 0);
                } else {
                    gl::VertexArrayAttribFormat(v.vao, i, size, ty, norm as u8, 0);
                }
                gl::VertexArrayAttribBinding(v.vao, i, i);
                gl::VertexArrayBindingDivisor(v.vao, i, divisor);
                gl::EnableVertexArrayAttrib(v.vao, i);
            }
            v.elements.push(Element { offset, vb: vb as usize });
        }
        Ok(v)
    }
}

impl Drop for VertexElements {
    fn drop(&mut self) {
        // SAFETY: owned; objects are only dropped while their GL context is current.
        unsafe { gl::DeleteVertexArrays(1, &self.vao) }
    }
}

/// `(components or GL_BGRA, GL type, normalized, integer kind)`
fn vertex_format(format: u32) -> Result<(GLint, GLenum, bool, Option<Kind>), Error> {
    let Some(d) = desc(format) else { return bad("vertex format") };
    let c = d.channels[0];
    let ty = match format {
        fmt::R10G10B10A2_SSCALED | fmt::R10G10B10A2_SNORM | fmt::B10G10R10A2_SNORM => gl::INT_2_10_10_10_REV,
        fmt::R10G10B10A2_USCALED | fmt::R10G10B10A2_UNORM | fmt::B10G10R10A2_UNORM => gl::UNSIGNED_INT_2_10_10_10_REV,
        fmt::R11G11B10_FLOAT => gl::UNSIGNED_INT_10F_11F_11F_REV,
        _ if d.layout != Layout::Plain => return bad("vertex format"),
        _ => match (c.kind, c.bits) {
            (Kind::Float, 16) => gl::HALF_FLOAT,
            (Kind::Float, 32) => gl::FLOAT,
            (Kind::Float, 64) => gl::DOUBLE,
            (Kind::Fixed, 32) => gl::FIXED,
            (Kind::Unsigned, 8) => gl::UNSIGNED_BYTE,
            (Kind::Unsigned, 16) => gl::UNSIGNED_SHORT,
            (Kind::Unsigned, 32) => gl::UNSIGNED_INT,
            (Kind::Signed, 8) => gl::BYTE,
            (Kind::Signed, 16) => gl::SHORT,
            (Kind::Signed, 32) => gl::INT,
            _ => return Err(Error::Command(format!("vertex format {}", d.name))),
        },
    };
    let bgra = d.nr_channels == 4 && d.swizzle[0] == 2;
    let size = match format {
        fmt::R11G11B10_FLOAT => 3,
        _ if bgra => gl::BGRA as GLint,
        _ => GLint::from(d.nr_channels),
    };
    Ok((size, ty, c.normalized, c.pure_int.then_some(c.kind)))
}

pub struct Sampler {
    pub id: GLuint,
    border: [u32; 4],
    /// Same state with the border's alpha moved to red, for alpha formats stored in red textures.
    alpha: OnceCell<GLuint>,
    setup: Box<dyn Fn(GLuint, [u32; 4])>,
}

fn wrap_mode(host: &Host, w: u32) -> GLenum {
    match w {
        0 => gl::REPEAT,
        3 => gl::CLAMP_TO_BORDER,
        4 => gl::MIRRORED_REPEAT,
        5 | 7 if host.limits.has("GL_EXT_texture_mirror_clamp") => {
            if w == 5 { gl::MIRROR_CLAMP_EXT } else { gl::MIRROR_CLAMP_TO_BORDER_EXT }
        }
        5..=7 => gl::MIRROR_CLAMP_TO_EDGE,
        _ => gl::CLAMP_TO_EDGE,
    }
}

impl Sampler {
    pub fn decode(p: &[u32], host: &Host) -> Result<Self, Error> {
        let &[s0, lod_bias, min_lod, max_lod, b0, b1, b2, b3] = p else { return bad("sampler state size") };
        let wraps = [0, 3, 6].map(|at| wrap_mode(host, bits(s0, at, 3)));
        let linear = bits(s0, 9, 2) != 0;
        let min = match (bits(s0, 11, 2), linear) {
            (0, false) => gl::NEAREST_MIPMAP_NEAREST,
            (0, true) => gl::LINEAR_MIPMAP_NEAREST,
            (1, false) => gl::NEAREST_MIPMAP_LINEAR,
            (1, true) => gl::LINEAR_MIPMAP_LINEAR,
            (_, false) => gl::NEAREST,
            (_, true) => gl::LINEAR,
        };
        let mag = if bits(s0, 13, 2) != 0 { gl::LINEAR } else { gl::NEAREST };
        let compare = if bit(s0, 15) { gl::COMPARE_REF_TO_TEXTURE } else { gl::NONE };
        let func = FUNCS[bits(s0, 16, 3) as usize];
        let seamless = host.seamless_per_sampler.then(|| bit(s0, 19));
        let aniso = (bits(s0, 20, 6) as f32).min(host.limits.max_aniso);
        let [lod_bias, min_lod, max_lod] = [lod_bias, min_lod, max_lod].map(f32::from_bits);
        // SAFETY: sets parameters of a sampler made by `make`.
        let setup = move |id: GLuint, border: [u32; 4]| unsafe {
            gl::SamplerParameteri(id, gl::TEXTURE_WRAP_S, wraps[0] as GLint);
            gl::SamplerParameteri(id, gl::TEXTURE_WRAP_T, wraps[1] as GLint);
            gl::SamplerParameteri(id, gl::TEXTURE_WRAP_R, wraps[2] as GLint);
            gl::SamplerParameteri(id, gl::TEXTURE_MIN_FILTER, min as GLint);
            gl::SamplerParameteri(id, gl::TEXTURE_MAG_FILTER, mag as GLint);
            gl::SamplerParameterf(id, gl::TEXTURE_MIN_LOD, min_lod);
            gl::SamplerParameterf(id, gl::TEXTURE_MAX_LOD, max_lod);
            gl::SamplerParameterf(id, gl::TEXTURE_LOD_BIAS, lod_bias);
            gl::SamplerParameteri(id, gl::TEXTURE_COMPARE_MODE, compare as GLint);
            gl::SamplerParameteri(id, gl::TEXTURE_COMPARE_FUNC, func as GLint);
            gl::SamplerParameterIuiv(id, gl::TEXTURE_BORDER_COLOR, border.as_ptr());
            if aniso > 1.0 {
                gl::SamplerParameterf(id, gl::TEXTURE_MAX_ANISOTROPY, aniso);
            }
            if let Some(s) = seamless {
                gl::SamplerParameteri(id, gl::TEXTURE_CUBE_MAP_SEAMLESS, GLint::from(s));
            }
        };
        let border = [b0, b1, b2, b3];
        let id = make_sampler();
        setup(id, border);
        Ok(Sampler { id, border, alpha: OnceCell::new(), setup: Box::new(setup) })
    }

    pub fn alpha_in_red(&self) -> GLuint {
        *self.alpha.get_or_init(|| {
            let id = make_sampler();
            (self.setup)(id, [self.border[3], 0, 0, 0]);
            id
        })
    }
}

fn make_sampler() -> GLuint {
    let mut id = 0;
    // SAFETY: a new object.
    unsafe { gl::CreateSamplers(1, &mut id) };
    id
}

impl Drop for Sampler {
    fn drop(&mut self) {
        let ids = [self.id, self.alpha.get().copied().unwrap_or(0)];
        // SAFETY: owned; zero is ignored.
        unsafe { gl::DeleteSamplers(2, ids.as_ptr()) };
        crate::names_changed();
    }
}

/// A texture name that is deleted with its owner.
pub struct OwnedTexture(pub GLuint);

impl Drop for OwnedTexture {
    fn drop(&mut self) {
        // SAFETY: owned, used nowhere else.
        unsafe { gl::DeleteTextures(1, &self.0) };
        crate::names_changed();
    }
}

fn gl_swizzle(s: u8) -> GLint {
    [gl::RED, gl::GREEN, gl::BLUE, gl::ALPHA, gl::ZERO, gl::ONE][usize::from(s.min(5))] as GLint
}

pub struct SamplerView {
    pub res: Rc<Resource>,
    pub tex: OwnedTexture,
    pub format: u32,
    /// `PIPE_SWIZZLE_*` after the format's own swizzle.
    pub swizzle: [u8; 4],
    /// Whether the GL view has `swizzle`, or none because a shadow sampler reads it.
    swizzled: Cell<bool>,
    /// Set for buffer views, where GL ignores the texture swizzle and the shader must do it.
    pub buffer: bool,
    /// The guest samples with unnormalized coordinates but the texture is not a GL rectangle.
    pub emulated_rect: bool,
}

/// Creates a GL view after draining stale errors; `None` if GL refuses.
#[allow(clippy::too_many_arguments)]
pub fn texture_view(
    target: GLenum,
    tex: GLuint,
    internal: GLenum,
    level: u32,
    levels: u32,
    layer: u32,
    layers: u32,
) -> Option<OwnedTexture> {
    let mut id = 0;
    // SAFETY: glTextureView validates everything itself.
    unsafe {
        for _ in 0..8 {
            if gl::GetError() == gl::NO_ERROR {
                break;
            }
        }
        gl::GenTextures(1, &mut id);
        gl::TextureView(id, target, tex, internal, level, levels, layer, layers);
        let view = OwnedTexture(id);
        (gl::GetError() == gl::NO_ERROR).then_some(view)
    }
}

impl SamplerView {
    pub fn decode(p: &[u32], res: Rc<Resource>, host: &Host) -> Result<Self, Error> {
        let &[_, format_target, val0, val1, packed] = p else { return bad("sampler view size") };
        let (format, target) = (format_target & 0xff_ffff, format_target >> 24);
        let Some(d) = desc(format) else { return bad("sampler view format") };
        let mut swizzle = [0, 3, 6, 9].map(|at| bits(packed, at, 3) as u8);
        if swizzle.iter().any(|&s| s > 5) {
            return bad("sampler view swizzle");
        }
        let entry = host.formats.get(format);
        let own = entry.map_or(NO, |f| f.swizzle);
        for s in &mut swizzle {
            if *s == 3 && !d.has_alpha() && !d.is_zs() {
                *s = 5;
            } else if *s < 4 {
                *s = own[usize::from(*s)];
            }
        }
        if let Some(buf) = res.buffer() {
            let Some(f) = entry else { return bad("buffer view format") };
            let bytes = u64::from(d.block_bytes);
            let (first, last) = (u64::from(val0), u64::from(val1));
            let offset = first * bytes;
            let width = u64::from(res.args.width);
            if last < first || offset >= width.max(1) {
                return bad("buffer view range");
            }
            let count = (last - first + 1).min((width - offset) / bytes).min(u64::from(host.limits.max_tbo_size));
            let tex = buffer_texture(f.internal, buf, offset as u32, (count * bytes) as u32);
            return Ok(SamplerView { res, tex, format, swizzle, swizzled: Cell::new(true), buffer: true, emulated_rect: false });
        }
        let Some(name) = res.texture() else { return bad("sampler view of a resource without storage") };
        let zs = res.desc.is_zs();
        let internal = if zs {
            res.gl.as_ref().map(|f| f.internal)
        } else {
            entry.map(|f| f.internal)
        };
        let Some(internal) = internal else { return bad("sampler view format") };
        let (first_layer, last_layer) = (val0 & 0xffff, val0 >> 16);
        let (first_level, last_level) = (val1 & 0xff, val1 >> 8 & 0xff);
        if last_level < first_level || first_level > res.args.last_level || last_layer < first_layer {
            return bad("sampler view levels or layers");
        }
        let levels = last_level.min(res.args.last_level) - first_level + 1;
        let mut args = res.args;
        args.target = target;
        let mut gl_target = resource::gl_target(&args, res.target == gl::TEXTURE_RECTANGLE);
        let (mut layer, mut layers) = (first_layer, last_layer - first_layer + 1);
        match target {
            // 3D textures have no layers as far as views are concerned.
            BUFFER | TEX_1D | resource::TEX_2D | TEX_3D | TEX_RECT => {
                if target == TEX_3D {
                    layer = 0;
                }
                layers = 1;
            }
            TEX_CUBE => layers = 6,
            TEX_CUBE_ARRAY => layers = layers.div_ceil(6) * 6,
            TEX_1D_ARRAY | TEX_2D_ARRAY => {}
            _ => return bad("sampler view target"),
        }
        if res.target == gl::TEXTURE_RECTANGLE {
            gl_target = gl::TEXTURE_RECTANGLE;
        }
        let Some(tex) = texture_view(gl_target, name, internal, first_level, levels, layer, layers) else {
            return Err(Error::Command(format!(
                "sampler view of {} as {} (target {} as {target}, layers {layer}+{layers})",
                res.desc.name, d.name, res.args.target
            )));
        };
        // SAFETY: `tex` is the new view.
        unsafe {
            if zs {
                let stencil = !d.has_depth() && (d.has_stencil() || d.is_uint());
                let mode = if stencil { gl::STENCIL_INDEX } else { gl::DEPTH_COMPONENT };
                if res.desc.has_depth() && res.desc.has_stencil() {
                    gl::TextureParameteri(tex.0, gl::DEPTH_STENCIL_TEXTURE_MODE, mode as GLint);
                }
            }
            let sw = swizzle.map(gl_swizzle);
            gl::TextureParameteriv(tex.0, gl::TEXTURE_SWIZZLE_RGBA, sw.as_ptr());
        }
        let emulated_rect = target == TEX_RECT && gl_target != gl::TEXTURE_RECTANGLE;
        Ok(SamplerView { res, tex, format, swizzle, swizzled: Cell::new(true), buffer: false, emulated_rect })
    }

    /// Shadow samplers return the first component after the swizzle, so for them the shader applies it instead.
    pub fn set_swizzled(&self, on: bool) {
        if self.buffer || self.swizzled.replace(on) == on {
            return;
        }
        let sw = if on { self.swizzle } else { NO }.map(gl_swizzle);
        // SAFETY: four parameters of our own texture.
        unsafe { gl::TextureParameteriv(self.tex.0, gl::TEXTURE_SWIZZLE_RGBA, sw.as_ptr()) }
    }
}

/// A buffer texture over `[offset, offset + size)`.
pub fn buffer_texture(internal: GLenum, buf: GLuint, offset: u32, size: u32) -> OwnedTexture {
    let mut id = 0;
    // SAFETY: the range was clamped to the buffer; GL rejects misaligned offsets by itself.
    unsafe {
        gl::CreateTextures(gl::TEXTURE_BUFFER, 1, &mut id);
        if size > 0 {
            gl::TextureBufferRange(id, internal, buf, offset as isize, size as isize);
        }
    }
    OwnedTexture(id)
}

pub struct Surface {
    pub res: Rc<Resource>,
    view: Option<OwnedTexture>,
    pub format: u32,
    pub desc: &'static formats::Desc,
    pub level: u32,
    /// `None` attaches every layer.
    pub layer: Option<u32>,
}

impl Surface {
    pub fn decode(p: &[u32], res: Rc<Resource>, host: &Host) -> Result<Self, Error> {
        let [_, format, level, layers, ..] = *p else { return bad("surface size") };
        Self::new(res, format, level, layers & 0xffff, layers >> 16, host)
    }

    pub fn new(
        res: Rc<Resource>,
        format: u32,
        level: u32,
        first: u32,
        last: u32,
        host: &Host,
    ) -> Result<Self, Error> {
        let Some(tex) = res.texture() else { return bad("surface of a resource that is not a texture") };
        let Some(desc) = desc(format) else { return bad("surface format") };
        let count = if res.args.target == BUFFER { 1 } else { res.layers(level) };
        if level > res.args.last_level || first > last || last >= count {
            return bad("surface level or layers");
        }
        // Depth formats alias in ways GL views cannot express; only the resource's own one can be attached.
        let mut internal = res.gl.as_ref().map_or(0, |f| f.internal);
        if format != res.args.format && !res.desc.is_zs() {
            let Some(f) = host.formats.get(format) else { return bad("surface format") };
            internal = f.internal;
        }
        let same = res.gl.as_ref().is_some_and(|f| f.internal == internal);
        let is_3d = res.args.target == TEX_3D;
        let all = first == 0 && last + 1 == count;
        let layered = count > 1;
        let subset = first != last && !all && !is_3d;
        let view = if !same || subset {
            let (from, n) = if subset { (first, last - first + 1) } else { (0, if is_3d { 1 } else { count }) };
            let target = match res.target {
                gl::TEXTURE_CUBE_MAP | gl::TEXTURE_CUBE_MAP_ARRAY if subset => gl::TEXTURE_2D_ARRAY,
                t => t,
            };
            match texture_view(target, tex, internal, 0, res.args.last_level + 1, from, n) {
                Some(v) => Some(v),
                None => {
                    return Err(Error::Command(format!("surface of {} as {}", res.desc.name, desc.name)));
                }
            }
        } else {
            None
        };
        let layer = (layered && first == last).then_some(first);
        Ok(Surface { res, view, format, desc, level, layer })
    }

    pub fn attach(&self, fb: GLuint, point: GLenum) {
        let (tex, level, layer) = self.attachment();
        // SAFETY: level and layer were checked at creation.
        unsafe {
            match layer {
                u32::MAX => gl::NamedFramebufferTexture(fb, point, tex, level as GLint),
                l => gl::NamedFramebufferTextureLayer(fb, point, tex, level as GLint, l as GLint),
            }
        }
    }

    pub fn attachment(&self) -> (GLuint, u32, u32) {
        (self.view.as_ref().map_or_else(|| self.res.texture().unwrap_or(0), |v| v.0), self.level, self.layer.unwrap_or(u32::MAX))
    }

    pub fn is_emulated_alpha(&self) -> bool {
        formats::is_emulated_alpha(self.format)
    }
}

pub struct SoTarget {
    pub res: Rc<Resource>,
    pub offset: u32,
    pub size: u32,
}

impl SoTarget {
    pub fn new(res: Rc<Resource>, offset: u32, size: u32) -> Result<Self, Error> {
        let end = offset.checked_add(size);
        if res.buffer().is_none() || end.is_none_or(|e| e > res.args.width) || !offset.is_multiple_of(4) || size < 4 {
            return bad("stream output target");
        }
        Ok(SoTarget { res, offset, size: size & !3 })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum XfbState {
    NeedBegin,
    Paused,
}

/// A GL transform feedback object for one set of targets.
pub struct Xfb {
    pub id: GLuint,
    pub handles: Vec<u32>,
    pub targets: Vec<Option<Rc<SoTarget>>>,
    pub state: Cell<XfbState>,
}

impl Drop for Xfb {
    fn drop(&mut self) {
        // SAFETY: owned; its GL context is current. An object that is still active must be ended before deletion.
        unsafe {
            if self.state.get() == XfbState::Paused {
                gl::BindTransformFeedback(gl::TRANSFORM_FEEDBACK, self.id);
                gl::EndTransformFeedback();
            }
            gl::BindTransformFeedback(gl::TRANSFORM_FEEDBACK, 0);
            gl::DeleteTransformFeedbacks(1, &self.id);
        }
    }
}

pub struct Query {
    pub id: GLuint,
    pub target: GLenum,
    pub index: GLuint,
    pub res: Rc<Resource>,
    pub offset: u32,
    /// Bytes of the result the guest looks at.
    pub result_size: u32,
}

impl Query {
    pub fn decode(p: &[u32], res: Rc<Resource>) -> Result<Self, Error> {
        let &[type_index, offset, _] = p else { return bad("query size") };
        let (ty, index) = (type_index & 0xffff, type_index >> 16);
        let target = match ty {
            0 => gl::SAMPLES_PASSED,
            1 => gl::ANY_SAMPLES_PASSED,
            2 => gl::TIMESTAMP,
            4 => gl::TIME_ELAPSED,
            5 => gl::PRIMITIVES_GENERATED,
            6 => gl::TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN,
            8 => gl::TRANSFORM_FEEDBACK_STREAM_OVERFLOW,
            10 => *[
                gl::VERTICES_SUBMITTED,
                gl::PRIMITIVES_SUBMITTED,
                gl::VERTEX_SHADER_INVOCATIONS,
                gl::GEOMETRY_SHADER_INVOCATIONS,
                gl::GEOMETRY_SHADER_PRIMITIVES_EMITTED,
                gl::CLIPPING_INPUT_PRIMITIVES,
                gl::CLIPPING_OUTPUT_PRIMITIVES,
                gl::FRAGMENT_SHADER_INVOCATIONS,
                gl::TESS_CONTROL_SHADER_PATCHES,
                gl::TESS_EVALUATION_SHADER_INVOCATIONS,
                gl::COMPUTE_SHADER_INVOCATIONS,
            ]
            .get(index as usize)
            .ok_or_else(|| Error::Command("pipeline statistic".into()))?,
            11 => gl::ANY_SAMPLES_PASSED_CONSERVATIVE,
            12 => gl::TRANSFORM_FEEDBACK_OVERFLOW,
            _ => return Err(Error::Command(format!("query type {ty}"))),
        };
        let indexed = matches!(
            target,
            gl::PRIMITIVES_GENERATED
                | gl::TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN
                | gl::TRANSFORM_FEEDBACK_STREAM_OVERFLOW
        );
        if indexed && index >= 4 {
            return bad("query stream");
        }
        let mut id = 0;
        // SAFETY: a new query object.
        unsafe { gl::CreateQueries(target, 1, &mut id) };
        Ok(Query {
            id,
            target,
            index: if indexed { index } else { 0 },
            res,
            offset,
            result_size: if matches!(target, gl::TIMESTAMP | gl::TIME_ELAPSED) { 8 } else { 4 },
        })
    }
}

impl Drop for Query {
    fn drop(&mut self) {
        // SAFETY: owned; its GL context is current.
        unsafe { gl::DeleteQueries(1, &self.id) }
    }
}

#[derive(Clone)]
pub enum Object {
    Blend(Rc<Blend>),
    Rasterizer(Rc<Rasterizer>),
    Dsa(Rc<Dsa>),
    Shader(Rc<crate::shader::Selector>),
    VertexElements(Rc<VertexElements>),
    SamplerView(Rc<SamplerView>),
    Sampler(Rc<Sampler>),
    Surface(Rc<Surface>),
    Query(Rc<Query>),
    SoTarget(Rc<SoTarget>),
}

pub type Objects = HashMap<u32, Object>;

/// Contents of the `VirglBlock` uniform block (std140).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SysVals {
    pub clip_planes: [[f32; 4]; 8],
    pub stipple: [[u32; 4]; 32],
    pub winsys_adjust_y: f32,
    pub alpha_ref: f32,
    pub clip_plane_enabled: f32,
    pub drawid_base: i32,
}

pub struct ImageView {
    pub res: Rc<Resource>,
    pub format: GLenum,
    pub access: GLenum,
    pub level: u32,
    pub layer: u32,
    pub layered: bool,
    /// Buffer texture or partial view.
    view: RefCell<Option<OwnedTexture>>,
}

impl ImageView {
    pub fn new(res: Rc<Resource>, format: u32, access: u32, v0: u32, v1: u32, host: &Host) -> Result<Self, Error> {
        let (Some(d), Some(f)) = (desc(format), host.formats.get(format)) else { return bad("image format") };
        let access = match access & 3 {
            1 => gl::READ_ONLY,
            2 => gl::WRITE_ONLY,
            3 => gl::READ_WRITE,
            _ => return bad("image access"),
        };
        let mut v = ImageView {
            res: res.clone(),
            format: f.internal,
            access,
            level: 0,
            layer: 0,
            layered: true,
            view: RefCell::default(),
        };
        if let Some(buf) = res.buffer() {
            let internal = match d.block_bytes {
                16 => gl::RGBA32UI,
                8 => gl::RG32UI,
                4 => gl::R32UI,
                2 => gl::R16UI,
                1 => gl::R8UI,
                _ => return bad("buffer image format"),
            };
            if v0 > res.args.width {
                return bad("buffer image range");
            }
            let size = v1.min(res.args.width - v0) / d.block_bytes;
            let size = size.min(host.limits.max_tbo_size) * d.block_bytes;
            *v.view.get_mut() = Some(buffer_texture(internal, buf, v0, size));
            return Ok(v);
        }
        let (first, last) = (v0 & 0xffff, v0 >> 16);
        // Mesa sends its whole bit field: the level is the low byte.
        let v1 = v1 & 0xff;
        let Some(tex) = res.texture() else { return bad("image of a resource without storage") };
        if v1 > res.args.last_level || first > last || last >= res.layers(v1) {
            return bad("image level or layers");
        }
        let count = res.layers(v1);
        v.level = v1;
        v.layer = first;
        v.layered = first != last || count == 1;
        if v.layered && last - first + 1 != count && res.args.target != TEX_3D {
            let internal = res.gl.as_ref().map_or(0, |f| f.internal);
            let target = match res.target {
                gl::TEXTURE_CUBE_MAP | gl::TEXTURE_CUBE_MAP_ARRAY => gl::TEXTURE_2D_ARRAY,
                t => t,
            };
            let view = texture_view(target, tex, internal, v1, 1, first, last - first + 1);
            if view.is_none() {
                return bad("image view");
            }
            *v.view.get_mut() = view;
            v.level = 0;
            v.layer = 0;
        }
        Ok(v)
    }

    pub fn texture(&self) -> GLuint {
        self.view.borrow().as_ref().map_or_else(|| self.res.texture().unwrap_or(0), |v| v.0)
    }
}
