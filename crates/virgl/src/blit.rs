//! Copies and blits between resources.
//!
//! Behaviour follows virglrenderer (src/vrend/vrend_renderer.c, vrend_blitter.c), Copyright (C) 2014 Red Hat Inc.,
//! MIT licence.

use crate::formats::{self, NO};
use crate::objects::{Surface, bad, texture_view};
use crate::resource::{Resource, TEX_1D, TEX_1D_ARRAY, TEX_3D};
use crate::state::Sub;
use crate::{Box3, Error, gl, transfer};
use gl::types::{GLenum, GLint, GLsizei, GLuint};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::CString;
use std::rc::Rc;

pub const MASK_RGBA: u32 = 0xf;
pub const MASK_Z: u32 = 0x10;
pub const MASK_S: u32 = 0x20;

/// One side of a blit. Width and height may be negative, which mirrors.
#[derive(Clone)]
pub struct Side {
    pub res: Rc<Resource>,
    pub level: u32,
    pub format: u32,
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub w: i32,
    pub h: i32,
    pub d: i32,
}

impl Side {
    /// Far edges, or an error when the coordinates are nonsense.
    fn check(&self) -> Result<(), Error> {
        let sane = |at: i32, n: i32| at.checked_add(n).is_some() && n != i32::MIN;
        if !sane(self.x, self.w) || !sane(self.y, self.h) {
            return bad("blit box");
        }
        let last = self.z.checked_add(self.d);
        if self.level > self.res.args.last_level
            || self.z < 0
            || self.d < 1
            || last.is_none_or(|l| l as u32 > self.res.layers(self.level))
        {
            return bad("blit level or layers");
        }
        Ok(())
    }
}

pub struct Blit {
    pub dst: Side,
    pub src: Side,
    pub mask: u32,
    pub linear: bool,
    /// Minimum and maximum corner.
    pub scissor: Option<[u32; 4]>,
    pub render_condition: bool,
}

/// Programs for blits that glBlitFramebuffer cannot do, shared by all contexts.
#[derive(Default)]
pub struct Blitter {
    programs: RefCell<HashMap<ShaderKind, GLuint>>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct ShaderKind {
    target: GLenum,
    /// Sampler and output type prefix: "", "i" or "u".
    ty: &'static str,
    depth: bool,
    /// 1 for single-sampled sources.
    samples: u32,
    /// Copy sample by sample instead of averaging.
    per_sample: bool,
    /// Texture component of the source for each component of the destination texture; 4 is zero, 5 is one.
    swizzle: [u8; 4],
}

impl Blitter {
    fn program(&self, k: ShaderKind) -> Option<GLuint> {
        let mut p = self.programs.borrow_mut();
        let id = *p.entry(k).or_insert_with(|| build(&k).unwrap_or(0));
        (id != 0).then_some(id)
    }
}

impl Drop for Blitter {
    fn drop(&mut self) {
        for &p in self.programs.get_mut().values() {
            // SAFETY: owned; zero is ignored.
            unsafe { gl::DeleteProgram(p) }
        }
    }
}

const VERTEX: &str = "#version 450 core
layout(location = 0) uniform vec4 src;
layout(location = 0) out vec2 pos;
void main() {
    vec2 p = vec2(gl_VertexID & 1, gl_VertexID >> 1);
    pos = mix(src.xy, src.zw, p);
    gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}
";

fn fragment(k: &ShaderKind) -> String {
    let ty = k.ty;
    let (sampler, coord) = match k.target {
        gl::TEXTURE_1D_ARRAY => ("sampler1DArray", "vec2(pos.x / textureSize(tex, 0).x, layer)"),
        gl::TEXTURE_3D => ("sampler3D", "vec3(pos / textureSize(tex, 0).xy, (layer + 0.5) / textureSize(tex, 0).z)"),
        gl::TEXTURE_RECTANGLE => ("sampler2DRect", "pos"),
        gl::TEXTURE_2D_MULTISAMPLE_ARRAY => ("sampler2DMSArray", ""),
        _ => ("sampler2DArray", "vec3(pos / textureSize(tex, 0).xy, layer)"),
    };
    let read = if k.target != gl::TEXTURE_2D_MULTISAMPLE_ARRAY {
        format!("{ty}vec4 c = texture(tex, {coord});")
    } else if k.per_sample {
        format!("{ty}vec4 c = texelFetch(tex, ivec3(ivec2(floor(pos)), int(layer)), gl_SampleID);")
    } else if k.depth || !ty.is_empty() {
        format!("{ty}vec4 c = texelFetch(tex, ivec3(ivec2(floor(pos)), int(layer)), 0);")
    } else {
        let n = k.samples;
        format!(
            "vec4 c = vec4(0.0);
    for (int i = 0; i < {n}; i++) c += texelFetch(tex, ivec3(ivec2(floor(pos)), int(layer)), i);
    c /= float({n});"
        )
    };
    let (out, write) = if k.depth {
        (String::new(), "gl_FragDepth = c.x;".to_string())
    } else {
        let part = |s: u8| ["c.x", "c.y", "c.z", "c.w", "0", "1"][usize::from(s.min(5))];
        let [r, g, b, a] = k.swizzle.map(part);
        (format!("layout(location = 0) out {ty}vec4 color;"), format!("color = {ty}vec4({r}, {g}, {b}, {a});"))
    };
    format!(
        "#version 450 core
layout(location = 0) in vec2 pos;
layout(location = 1) uniform float layer;
layout(binding = 0) uniform {ty}{sampler} tex;
{out}
void main() {{
    {read}
    {write}
}}
"
    )
}

fn build(k: &ShaderKind) -> Option<GLuint> {
    // SAFETY: objects of our own and NUL-terminated sources.
    unsafe {
        let p = gl::CreateProgram();
        for (stage, src) in [(gl::VERTEX_SHADER, VERTEX.to_string()), (gl::FRAGMENT_SHADER, fragment(k))] {
            let text = CString::new(src.as_str()).ok()?;
            let s = gl::CreateShader(stage);
            gl::ShaderSource(s, 1, &text.as_ptr(), std::ptr::null());
            gl::CompileShader(s);
            gl::AttachShader(p, s);
            let mut ok = 0;
            gl::GetShaderiv(s, gl::COMPILE_STATUS, &mut ok);
            if ok == 0 {
                log::error!("virgl: blit shader: {}\n{src}", crate::shader::info_log(s, false));
            }
            gl::DeleteShader(s);
        }
        gl::LinkProgram(p);
        let mut ok = 0;
        gl::GetProgramiv(p, gl::LINK_STATUS, &mut ok);
        if ok == 0 {
            gl::DeleteProgram(p);
            return None;
        }
        Some(p)
    }
}

/// For each component of the destination texture, the source texture component (or constant) that belongs there.
/// Components the destination's own swizzle never reads are left as they are.
fn compose(src: [u8; 4], dst: [u8; 4]) -> [u8; 4] {
    let mut out = NO;
    for (j, o) in out.iter_mut().enumerate() {
        if let Some(i) = dst.iter().position(|&s| usize::from(s) == j) {
            *o = src[i];
        }
    }
    out
}

impl Sub {
    pub fn blit(&mut self, b: &Blit) -> Result<(), Error> {
        b.src.check()?;
        b.dst.check()?;
        if b.src.res.texture().is_none() || b.dst.res.texture().is_none() {
            return bad("blit between buffers");
        }
        if b.src.w == 0 || b.src.h == 0 || b.dst.w == 0 || b.dst.h == 0 {
            return Ok(());
        }
        if !b.render_condition {
            self.pause_condition();
        }
        let done = self.blit_inner(b);
        if !b.render_condition {
            self.resume_condition();
        }
        self.invalidate();
        done
    }

    fn blit_inner(&mut self, b: &Blit) -> Result<(), Error> {
        let (s, d) = (&b.src, &b.dst);
        let whole = s.w == d.w && s.h == d.h && s.d == d.d && s.w > 0 && s.h > 0;
        let positive = s.x >= 0 && s.y >= 0 && d.x >= 0 && d.y >= 0;
        let full = b.mask & MASK_RGBA == MASK_RGBA || s.res.desc.is_zs() && b.mask & 0x30 == 0x30;
        if whole
            && positive
            && full
            && b.scissor.is_none()
            && !b.render_condition
            && s.format == d.format
            && s.format == s.res.args.format
            && d.format == d.res.args.format
            && s.res.args.nr_samples.max(1) == d.res.args.nr_samples.max(1)
        {
            let src = Box3 {
                x: s.x as u32,
                y: s.y as u32,
                z: s.z as u32,
                w: s.w as u32,
                h: s.h as u32,
                d: s.d as u32,
            };
            if copy_region(&d.res, d.level, [d.x as u32, d.y as u32, d.z as u32], &s.res, s.level, &src).is_ok() {
                return Ok(());
            }
        }

        // SAFETY: state changes only; the caller invalidates the tracker.
        unsafe {
            match b.scissor {
                Some([x0, y0, x1, y1]) => {
                    let (w, h) = (x1.saturating_sub(x0), y1.saturating_sub(y0));
                    gl::Scissor(x0 as GLint, y0 as GLint, w as GLsizei, h as GLsizei);
                    gl::Enable(gl::SCISSOR_TEST);
                }
                None => gl::Disable(gl::SCISSOR_TEST),
            }
            gl::Disable(gl::RASTERIZER_DISCARD);
        }
        let zs = s.res.desc.is_zs();
        if zs != d.res.desc.is_zs() {
            return bad("blit between colour and depth");
        }
        if zs {
            let same = s.res.gl.as_ref().map(|f| f.internal) == d.res.gl.as_ref().map(|f| f.internal);
            let resize_ms = s.res.is_ms() && (s.w != d.w || s.h != d.h);
            let mut mask = 0;
            if b.mask & MASK_Z != 0 && s.res.desc.has_depth() && d.res.desc.has_depth() {
                // glBlitFramebuffer has no filtering for depth.
                let filtered = b.linear && !s.res.is_ms() && (s.w != d.w || s.h != d.h);
                if same && !resize_ms && !filtered && s.d == d.d {
                    mask |= gl::DEPTH_BUFFER_BIT;
                } else {
                    self.blit_shader(b, true)?;
                }
            }
            if b.mask & MASK_S != 0 && s.res.desc.has_stencil() && d.res.desc.has_stencil() {
                mask |= gl::STENCIL_BUFFER_BIT;
            }
            if mask != 0 {
                self.blit_framebuffer(b, mask)?;
            }
            return Ok(());
        }
        if b.mask & MASK_RGBA == 0 {
            return Ok(());
        }
        if self.can_blit_framebuffer(b) { self.blit_framebuffer(b, gl::COLOR_BUFFER_BIT) } else { self.blit_shader(b, false) }
    }

    fn can_blit_framebuffer(&self, b: &Blit) -> bool {
        let formats = &self.host.formats;
        let (Some(s), Some(d)) = (formats.get(b.src.format), formats.get(b.dst.format)) else { return false };
        let ms = b.src.res.is_ms() || b.dst.res.is_ms();
        let can_render = |r: &Resource| r.gl.as_ref().is_some_and(|f| f.render);
        b.mask & MASK_RGBA == MASK_RGBA
            && b.src.d == b.dst.d
            && s.render
            && d.render
            && can_render(&b.src.res)
            && can_render(&b.dst.res)
            && compose(s.swizzle, d.swizzle) == NO
            && (!ms || s.internal == d.internal && b.src.w == b.dst.w && b.src.h == b.dst.h)
            && (!b.dst.res.is_ms() || b.src.res.args.nr_samples == b.dst.res.args.nr_samples)
    }

    fn blit_framebuffer(&mut self, b: &Blit, mask: GLenum) -> Result<(), Error> {
        let (s, d) = (&b.src, &b.dst);
        let color = mask & gl::COLOR_BUFFER_BIT != 0;
        let host = self.host.clone();
        let srgb = [s.format, d.format].iter().any(|&f| formats::desc(f).is_some_and(|d| d.is_srgb()));
        let linear = b.linear && color && !s.res.desc.is_int();
        let filter = if linear { gl::LINEAR } else { gl::NEAREST };
        let point = |side: &Side| formats::attachment(side.res.desc);
        for i in 0..s.d.min(d.d) {
            let surface = |side: &Side| {
                let format = if color { side.format } else { side.res.args.format };
                let z = (side.z + i) as u32;
                Surface::new(side.res.clone(), format, side.level, z, z, &host)
            };
            let (from, to) = (surface(s)?, surface(d)?);
            // SAFETY: own framebuffers; boxes are clipped by GL.
            unsafe {
                from.attach(self.fb_read, point(s));
                to.attach(self.fb_draw, point(d));
                gl::NamedFramebufferReadBuffer(self.fb_read, if color { point(s) } else { gl::NONE });
                gl::NamedFramebufferDrawBuffer(self.fb_draw, if color { point(d) } else { gl::NONE });
                if srgb {
                    gl::Enable(gl::FRAMEBUFFER_SRGB);
                } else {
                    gl::Disable(gl::FRAMEBUFFER_SRGB);
                }
                gl::BlitNamedFramebuffer(
                    self.fb_read,
                    self.fb_draw,
                    s.x,
                    s.y,
                    s.x + s.w,
                    s.y + s.h,
                    d.x,
                    d.y,
                    d.x + d.w,
                    d.y + d.h,
                    mask,
                    filter,
                );
                gl::NamedFramebufferTexture(self.fb_read, point(s), 0, 0);
                gl::NamedFramebufferTexture(self.fb_draw, point(d), 0, 0);
            }
        }
        Ok(())
    }

    fn blit_shader(&mut self, b: &Blit, depth: bool) -> Result<(), Error> {
        let (s, d) = (&b.src, &b.dst);
        let host = self.host.clone();
        let (sf, df) = if depth { (s.res.gl.as_ref(), d.res.gl.as_ref()) } else {
            (host.formats.get(s.format), host.formats.get(d.format))
        };
        let (Some(sf), Some(df)) = (sf, df) else { return bad("blit format") };
        let Some(src_desc) = formats::desc(sf.format) else { return bad("blit format") };
        let Some(tex) = s.res.texture() else { return bad("blit source") };

        let target = match s.res.args.target {
            TEX_1D | TEX_1D_ARRAY => gl::TEXTURE_1D_ARRAY,
            TEX_3D => gl::TEXTURE_3D,
            _ if s.res.target == gl::TEXTURE_RECTANGLE => gl::TEXTURE_RECTANGLE,
            _ if s.res.is_ms() => gl::TEXTURE_2D_MULTISAMPLE_ARRAY,
            _ => gl::TEXTURE_2D_ARRAY,
        };
        let layers = if target == gl::TEXTURE_3D { 1 } else { s.res.layers(s.level) };
        let Some(view) = texture_view(target, tex, sf.internal, s.level, 1, 0, layers) else {
            return bad("blit source view");
        };
        let ms = s.res.is_ms();
        let ty = if src_desc.is_uint() {
            "u"
        } else if src_desc.is_sint() {
            "i"
        } else {
            ""
        };
        let filter = if b.linear && ty.is_empty() { gl::LINEAR } else { gl::NEAREST } as GLint;
        // SAFETY: `view` is ours; multisample textures have no sampling parameters.
        unsafe {
            if !ms {
                gl::TextureParameteri(view.0, gl::TEXTURE_MIN_FILTER, filter);
                gl::TextureParameteri(view.0, gl::TEXTURE_MAG_FILTER, filter);
                gl::TextureParameteri(view.0, gl::TEXTURE_WRAP_S, gl::CLAMP_TO_EDGE as GLint);
                gl::TextureParameteri(view.0, gl::TEXTURE_WRAP_T, gl::CLAMP_TO_EDGE as GLint);
                gl::TextureParameteri(view.0, gl::TEXTURE_WRAP_R, gl::CLAMP_TO_EDGE as GLint);
            }
            if s.res.desc.has_stencil() && s.res.desc.has_depth() {
                gl::TextureParameteri(view.0, gl::DEPTH_STENCIL_TEXTURE_MODE, gl::DEPTH_COMPONENT as GLint);
            }
        }
        let kind = ShaderKind {
            target,
            ty,
            depth,
            samples: s.res.args.nr_samples.max(1),
            per_sample: ms && d.res.is_ms(),
            swizzle: if depth { NO } else { compose(sf.swizzle, df.swizzle) },
        };
        let Some(program) = host.blitter.program(kind) else { return Ok(()) };

        // Mirror through the source so that the viewport is positive.
        let (mut x, mut y) = ([s.x, s.x + s.w], [s.y, s.y + s.h]);
        if d.w < 0 {
            x.reverse();
        }
        if d.h < 0 {
            y.reverse();
        }
        let vx = d.x.min(d.x + d.w);
        let vy = d.y.min(d.y + d.h);
        let mut colormask = b.mask & MASK_RGBA;
        if formats::is_emulated_alpha(d.format) {
            colormask >>= 3;
        }
        let point = formats::attachment(d.res.desc);
        let scale = s.d as f32 / d.d as f32;
        // SAFETY: fixed state for a four-vertex draw into our own framebuffer; the caller invalidates the tracker.
        unsafe {
            gl::ViewportIndexedf(0, vx as f32, vy as f32, d.w.abs() as f32, d.h.abs() as f32);
            gl::DepthRangeIndexed(0, 0.0, 1.0);
            gl::ClipControl(gl::LOWER_LEFT, gl::NEGATIVE_ONE_TO_ONE);
            for cap in [
                gl::BLEND,
                gl::STENCIL_TEST,
                gl::CULL_FACE,
                gl::COLOR_LOGIC_OP,
                gl::SAMPLE_MASK,
                gl::SAMPLE_ALPHA_TO_COVERAGE,
                gl::SAMPLE_ALPHA_TO_ONE,
                gl::POLYGON_OFFSET_FILL,
                gl::DEPTH_CLAMP,
                gl::PRIMITIVE_RESTART,
            ] {
                gl::Disable(cap);
            }
            for i in 0..host.limits.max_clip_distances {
                gl::Disable(gl::CLIP_DISTANCE0 + i);
            }
            gl::PolygonMode(gl::FRONT_AND_BACK, gl::FILL);
            let on = |m: u32, i: u32| (m >> i & 1) as u8;
            gl::ColorMask(on(colormask, 0), on(colormask, 1), on(colormask, 2), on(colormask, 3));
            if depth {
                gl::Enable(gl::DEPTH_TEST);
                gl::DepthFunc(gl::ALWAYS);
                gl::DepthMask(gl::TRUE);
            } else {
                gl::Disable(gl::DEPTH_TEST);
            }
            if formats::desc(df.format).is_some_and(|d| d.is_srgb()) {
                gl::Enable(gl::FRAMEBUFFER_SRGB);
            } else {
                gl::Disable(gl::FRAMEBUFFER_SRGB);
            }
            gl::UseProgram(program);
            gl::BindTextureUnit(0, view.0);
            gl::BindSampler(0, 0);
            gl::BindVertexArray(self.empty_vao);
            gl::Uniform4f(0, x[0] as f32, y[0] as f32, x[1] as f32, y[1] as f32);
            for i in 0..d.d {
                let from = s.z as f32 + ((i as f32 + 0.5) * scale - 0.5).max(0.0);
                gl::Uniform1f(1, from);
                let z = (d.z + i) as u32;
                let format = if depth { d.res.args.format } else { d.format };
                let to = Surface::new(d.res.clone(), format, d.level, z, z, &host)?;
                to.attach(self.fb_draw, point);
                gl::NamedFramebufferDrawBuffer(self.fb_draw, if depth { gl::NONE } else { point });
                gl::BindFramebuffer(gl::FRAMEBUFFER, self.fb_draw);
                gl::DrawArrays(gl::TRIANGLE_STRIP, 0, 4);
                gl::NamedFramebufferTexture(self.fb_draw, point, 0, 0);
            }
        }
        Ok(())
    }
}

/// Copies without conversion. The box is in source texels, `at` in destination texels.
pub fn copy_region(
    dst: &Resource,
    dst_level: u32,
    at: [u32; 3],
    src: &Resource,
    src_level: u32,
    b: &Box3,
) -> Result<(), Error> {
    if !src.contains(src_level, b) {
        return bad("copy source box");
    }
    if let (Some(from), Some(to)) = (src.buffer(), dst.buffer()) {
        if !dst.contains(0, &Box3 { x: at[0], y: 0, z: 0, ..*b }) {
            return bad("copy destination box");
        }
        // SAFETY: both ranges were checked.
        unsafe { gl::CopyNamedBufferSubData(from, to, b.x as isize, at[0] as isize, b.w as isize) };
        return Ok(());
    }
    let (Some(from), Some(to), Some(sf), Some(df)) = (src.texture(), dst.texture(), &src.gl, &dst.gl) else {
        return bad("copy between a buffer and a texture");
    };
    // Compressed and uncompressed texels are matched block by block.
    let (cols, rows) = src.desc.blocks(b.w, b.h);
    let dw = if src.desc.block_w == dst.desc.block_w { b.w } else { cols.saturating_mul(dst.desc.block_w) };
    let dh = if src.desc.block_h == dst.desc.block_h { b.h } else { rows.saturating_mul(dst.desc.block_h) };
    let (lw, lh, _) = dst.level_size(dst_level);
    let (dw, dh) = if dst.desc.is_compressed() {
        (dw.min(lw.saturating_sub(at[0])), dh.min(lh.saturating_sub(at[1])))
    } else {
        (dw, dh)
    };
    if !dst.contains(dst_level, &Box3 { x: at[0], y: at[1], z: at[2], w: dw, h: dh, d: b.d }) {
        return bad("copy destination box");
    }
    if src.desc.block_bytes != dst.desc.block_bytes || src.args.nr_samples.max(1) != dst.args.nr_samples.max(1) {
        return bad("copy between incompatible formats");
    }
    if b.w == 0 || b.h == 0 || b.d == 0 {
        return Ok(());
    }
    let compatible = sf.internal == df.internal
        || sf.view_class != 0 && sf.view_class == df.view_class
        || src.desc.is_compressed() != dst.desc.is_compressed();
    if !compatible {
        return transfer::copy_through_buffer(dst, dst_level, at, src, src_level, b);
    }
    // SAFETY: both boxes were checked.
    unsafe {
        gl::CopyImageSubData(
            from,
            src.target,
            src_level as GLint,
            b.x as GLint,
            b.y as GLint,
            b.z as GLint,
            to,
            dst.target,
            dst_level as GLint,
            at[0] as GLint,
            at[1] as GLint,
            at[2] as GLint,
            b.w as GLsizei,
            b.h as GLsizei,
            b.d as GLsizei,
        );
    }
    Ok(())
}

pub fn clear_texture(res: &Resource, level: u32, b: &Box3, data: [u32; 4]) -> Result<(), Error> {
    let (Some(tex), Some(f)) = (res.texture(), &res.gl) else { return bad("clear of a buffer as a texture") };
    if res.desc.is_compressed() || !res.contains(level, b) {
        return bad("clear box");
    }
    let mut data = data;
    if res.args.format == formats::fmt::Z24X8_UNORM {
        data[0] <<= 8;
    }
    // GL sees the layers of a 1D array as rows.
    let array = res.args.target == TEX_1D_ARRAY;
    let (y, z, h, d) = if array { (b.z, 0, b.d, 1) } else { (b.y, b.z, b.h, b.d) };
    // SAFETY: the box was checked and no texel is larger than 16 bytes.
    unsafe {
        gl::ClearTexSubImage(
            tex,
            level as GLint,
            b.x as GLint,
            y as GLint,
            z as GLint,
            b.w as GLsizei,
            h as GLsizei,
            d as GLsizei,
            f.glformat,
            f.gltype,
            data.as_ptr().cast(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swizzles_compose() {
        const RGB1: [u8; 4] = [0, 1, 2, 5];
        assert_eq!(compose(NO, NO), NO);
        // An opaque source must write alpha 1; an opaque destination does not care.
        assert_eq!(compose(RGB1, NO), RGB1);
        assert_eq!(compose(NO, RGB1), NO);
        // RGBA to alpha kept in red.
        assert_eq!(compose(NO, [4, 4, 4, 0])[0], 3);
        assert_eq!(compose([4, 4, 4, 0], NO), [4, 4, 4, 0]);
    }
}
