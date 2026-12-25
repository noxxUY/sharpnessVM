//! Texture instructions.
//!
//! Ported from virglrenderer (src/vrend/vrend_shader.c), Copyright (C) 2014, 2015 Red Hat Inc., MIT licence.

use super::*;
use crate::ops::Op;
use crate::parse::{Inst, Reg, Src, TexOffset};

impl Tex {
    pub(super) fn is_shadow(self) -> bool {
        matches!(
            self,
            Tex::Shadow1D
                | Tex::Shadow2D
                | Tex::ShadowRect
                | Tex::Shadow1DArray
                | Tex::Shadow2DArray
                | Tex::ShadowCube
                | Tex::ShadowCubeArray
        )
    }

    pub(super) fn is_msaa(self) -> bool {
        matches!(self, Tex::T2DMsaa | Tex::T2DArrayMsaa)
    }

    fn is_rect(self) -> bool {
        matches!(self, Tex::Rect | Tex::ShadowRect)
    }

    fn is_array(self) -> bool {
        matches!(
            self,
            Tex::T1DArray
                | Tex::T2DArray
                | Tex::Shadow1DArray
                | Tex::Shadow2DArray
                | Tex::T2DArrayMsaa
                | Tex::CubeArray
                | Tex::ShadowCubeArray
        )
    }

    /// Components of a coordinate without the layer. `None` for `Unknown`.
    fn dims(self) -> Option<usize> {
        Some(match self {
            Tex::Buffer | Tex::T1D | Tex::Shadow1D | Tex::T1DArray | Tex::Shadow1DArray => 1,
            Tex::T2D
            | Tex::Rect
            | Tex::Shadow2D
            | Tex::ShadowRect
            | Tex::T2DArray
            | Tex::Shadow2DArray
            | Tex::T2DMsaa
            | Tex::T2DArrayMsaa => 2,
            Tex::T3D | Tex::Cube | Tex::ShadowCube | Tex::CubeArray | Tex::ShadowCubeArray => 3,
            Tex::Unknown => return None,
        })
    }

    /// Components of what `textureSize` and `imageSize` return.
    pub(super) fn size_components(self) -> Option<usize> {
        let faces = matches!(self, Tex::Cube | Tex::ShadowCube | Tex::CubeArray | Tex::ShadowCubeArray);
        Some(self.dims()? - faces as usize + self.is_array() as usize)
    }

    /// Type suffix of `sampler*` and `image*`.
    pub(super) fn glsl(self) -> Option<&'static str> {
        Some(match self {
            Tex::Buffer => "Buffer",
            Tex::T1D => "1D",
            Tex::T2D => "2D",
            Tex::T3D => "3D",
            Tex::Cube => "Cube",
            Tex::Rect => "2DRect",
            Tex::Shadow1D => "1DShadow",
            Tex::Shadow2D => "2DShadow",
            Tex::ShadowRect => "2DRectShadow",
            Tex::T1DArray => "1DArray",
            Tex::T2DArray => "2DArray",
            Tex::Shadow1DArray => "1DArrayShadow",
            Tex::Shadow2DArray => "2DArrayShadow",
            Tex::ShadowCube => "CubeShadow",
            Tex::T2DMsaa => "2DMS",
            Tex::T2DArrayMsaa => "2DMSArray",
            Tex::CubeArray => "CubeArray",
            Tex::ShadowCubeArray => "CubeArrayShadow",
            Tex::Unknown => return None,
        })
    }
}

/// Suffix that takes the first `n` components of a four-component expression.
pub(super) fn first(n: usize) -> &'static str {
    ["", ".x", ".xy", ".xyz", ""][n.min(4)]
}

/// `size` widened to four components: its own, zeros, and `last` in w.
pub(super) fn size_vector(size: &str, components: usize, last: &str) -> String {
    let zeros = "0, ".repeat(3 - components.min(3));
    format!("ivec4({size}, {zeros}{last})")
}

struct Bound {
    /// GLSL expression of the sampler.
    expr: String,
    /// The sampler, or the first of its array: what the shadow uniforms are named after.
    first: u32,
    index: u32,
    tex: Tex,
    ret: Base,
    /// A 2D texture that the shader believes to be a rectangle one.
    rect_as_2d: bool,
}

impl Ctx<'_> {
    pub(super) fn is_rect_as_2d(&self, sampler: u32) -> bool {
        self.key.sampler_views_emulated_rect_mask >> sampler & 1 != 0
    }

    /// Resolves the sampler operand and notes its type (`set_texture_reqs`).
    fn sampler(&mut self, inst: &Inst, operand: usize) -> Res<Bound> {
        let r = inst.src[operand].reg;
        let Some(index) = u32::try_from(r.index).ok().filter(|&i| r.file == File::Samp && i < 32) else {
            return fail(format!("{:?} without a sampler", inst.op));
        };
        let tex = if inst.tex == Tex::Unknown { self.samplers[index as usize].tex } else { inst.tex };
        let p = self.stage.prefix();
        let array = find_array(&self.sampler_arrays, r.index);
        let (first, expr) = match array {
            Some(a) => (
                a.first,
                format!("{p}samp{}{}", a.first, self.subscript(r.index, r.indirect.as_ref(), a.first as i32)?),
            ),
            None if r.indirect.is_some() => return fail("indexed sampler that is not an array"),
            None => (index, format!("{p}samp{index}")),
        };
        for i in first..first + array.map_or(1, |a| a.size) {
            self.samplers[i as usize].tex = tex;
        }
        let ret = self.samplers[index as usize].ret.into();
        let rect_as_2d = tex.is_rect() && self.is_rect_as_2d(first);
        Ok(Bound { expr, first, index, tex, ret, rect_as_2d })
    }

    /// `fill_offset_buffer`: a texel offset as an `int`, `ivec2` or `ivec3` expression.
    fn offset(&mut self, inst: &Inst, o: &TexOffset, dims: usize) -> Res<String> {
        let [x, y, z] = o.swizzle;
        let src = Src {
            reg: Reg { file: o.file, index: o.index, indirect: None, dim: None },
            swizzle: [x, y, z, z],
            negate: false,
            absolute: false,
        };
        let holder = Inst { src: vec![src], ..inst.clone() };
        Ok(format!("{}{}", self.src(&holder, 0, Base::I)?, first(dims)))
    }

    /// `translate_tex`, `emit_txq`, `emit_txqs`, `emit_lodq`
    pub(super) fn texture_op(&mut self, i: &Inst) -> Res<()> {
        let operand = match i.op {
            Op::Txqs => 0,
            Op::Tex2 | Op::Txb2 | Op::Txl2 | Op::Tg4 => 2,
            Op::Txd => 3,
            _ => 1,
        };
        let s = self.sampler(i, operand)?;
        let Some(dims) = s.tex.dims() else { return fail("texture instruction without a target") };
        match i.op {
            Op::Txq => self.size_query(i, &s),
            Op::Txqs => {
                if !s.tex.is_msaa() {
                    return fail("sample count of a texture without samples");
                }
                self.set(i, Base::I, &format!("ivec4(textureSamples({}))", s.expr))
            }
            Op::Lodq => {
                if s.tex.is_msaa() || s.tex.is_rect() || s.tex == Tex::Buffer {
                    return fail("level query of a texture without levels");
                }
                let c = self.src(i, 0, Base::F)?;
                self.set(i, Base::F, &format!("vec4(textureQueryLod({}, {c}{}), 0.0, 0.0)", s.expr, first(dims)))
            }
            Op::Txf => self.fetch(i, &s, dims),
            Op::Tg4 => self.gather(i, &s, dims),
            _ => self.sample(i, &s, dims),
        }
    }

    fn size_query(&mut self, i: &Inst, s: &Bound) -> Res<()> {
        let n = s.tex.size_components().unwrap_or(1);
        let levels = !(s.tex.is_msaa() || s.tex.is_rect() || s.tex == Tex::Buffer);
        let lod = if levels {
            format!(", {}.x", self.src(i, 0, Base::I)?)
        } else if s.rect_as_2d {
            ", 0".into()
        } else {
            String::new()
        };
        let count = if levels && i.dst[0].mask & 8 != 0 {
            format!("textureQueryLevels({})", s.expr)
        } else {
            "0".into()
        };
        self.set(i, Base::I, &size_vector(&format!("textureSize({}{lod})", s.expr), n, &count))
    }

    fn fetch(&mut self, i: &Inst, s: &Bound, dims: usize) -> Res<()> {
        if s.tex.is_shadow() || matches!(s.tex, Tex::Cube | Tex::CubeArray) {
            return fail(format!("texel fetch from {:?}", s.tex));
        }
        let c = self.src(i, 0, Base::I)?;
        let coord = format!("{c}{}", first(dims + s.tex.is_array() as usize));
        let lod = match s.tex {
            Tex::Rect if s.rect_as_2d => ", 0".into(),
            Tex::Rect | Tex::Buffer => String::new(),
            _ => format!(", {c}.w"),
        };
        let (name, offset) = match i.offsets.first() {
            Some(o) if !s.tex.is_msaa() && s.tex != Tex::Buffer => {
                ("texelFetchOffset", format!(", {}", self.offset(i, o, dims)?))
            }
            _ => ("texelFetch", String::new()),
        };
        let texel = format!("{name}({}, {coord}{lod}{offset})", s.expr);
        if self.key.sampler_views_lower_swizzle_mask >> s.index & 1 == 0 {
            return self.set(i, s.ret, &texel);
        }
        // Buffer textures have no swizzle state in GL.
        let packed = self.key.tex_swizzle[s.index as usize];
        let c: Vec<&str> = (0..4)
            .map(|k| ["val.x", "val.y", "val.z", "val.w", "0", "1", "0", "0"][(packed >> (3 * k) & 7) as usize])
            .collect();
        let ty = s.ret.vec(4);
        body!(self, "{{ {ty} val = {texel};");
        self.set(i, s.ret, &format!("{ty}({})", c.join(", ")))?;
        body!(self, "}}");
        Ok(())
    }

    /// Divides rectangle coordinates by the size when the texture is a normal one.
    fn normalize(&self, s: &Bound, c: &str, rest: &str) -> String {
        format!("vec4({c}.xy / vec2(textureSize({}, 0)), {c}.{rest})", s.expr)
    }

    fn gather(&mut self, i: &Inst, s: &Bound, dims: usize) -> Res<()> {
        if dims == 1 || s.tex == Tex::T3D || s.tex.is_msaa() {
            return fail(format!("gather from {:?}", s.tex));
        }
        let mut c = self.src(i, 0, Base::F)?;
        if s.rect_as_2d {
            c = self.normalize(s, &c, "zw");
        }
        let coord = format!("{c}{}", first(dims + s.tex.is_array() as usize));
        let mut args = String::new();
        if s.tex.is_shadow() {
            args = match s.tex {
                Tex::ShadowCubeArray => format!(", {}.x", self.src(i, 1, Base::F)?),
                Tex::ShadowCube | Tex::Shadow2DArray => format!(", {c}.w"),
                _ => format!(", {c}.z"),
            };
        }
        let cube = dims == 3;
        let mut name = "textureGather";
        if !cube && i.offsets.len() == 4 {
            name = "textureGatherOffsets";
            let o = i.offsets.iter().map(|o| self.offset(i, o, 2)).collect::<Res<Vec<_>>>()?;
            args += &format!(", ivec2[4]({})", o.join(", "));
        } else if !cube && !i.offsets.is_empty() {
            name = "textureGatherOffset";
            args += &format!(", {}", self.offset(i, &i.offsets[0], 2)?);
        }
        if !s.tex.is_shadow() {
            // Has to be a constant expression.
            args += &format!(", {}", self.immediate_value(i, 1)? & 3);
        }
        self.set(i, s.ret, &format!("{name}({}, {coord}{args})", s.expr))
    }

    /// Everything that filters.
    fn sample(&mut self, i: &Inst, s: &Bound, dims: usize) -> Res<()> {
        if s.tex.is_msaa() || s.tex == Tex::Buffer {
            return fail(format!("{:?} of {:?}", i.op, s.tex));
        }
        let shadow = s.tex.is_shadow();
        let mut c = self.src(i, 0, Base::F)?;
        // GLSL has no projection for these, and TGSI none for the layer.
        let project = i.op == Op::Txp && dims < 3 + (s.tex == Tex::T3D) as usize && !s.tex.is_array();
        if s.rect_as_2d {
            c = if project {
                format!("({c} / vec4(textureSize({}, 0), 1, 1))", s.expr)
            } else {
                self.normalize(s, &c, "zw")
            };
        }
        let mut coord = format!(
            "{c}{}",
            if project {
                ""
            } else if shadow {
                // The reference of the smaller ones is always in z.
                first((dims + s.tex.is_array() as usize + 1).max(3))
            } else {
                first(dims + s.tex.is_array() as usize)
            }
        );
        if s.tex == Tex::ShadowCubeArray {
            if !matches!(i.op, Op::Tex2 | Op::Txb2 | Op::Txl2) {
                return fail("shadow cube array without a reference");
            }
            coord = format!("{c}, {}.x", self.src(i, 1, Base::F)?);
        }

        // Bias or level.
        let mut lod = match i.op {
            Op::Txb | Op::Txl => Some(format!("{c}.w")),
            Op::Txb2 | Op::Txl2 => {
                let e = self.src(i, 1, Base::F)?;
                Some(format!("{e}.{}", if s.tex == Tex::ShadowCubeArray { "y" } else { "x" }))
            }
            _ => None,
        };
        if lod.is_some() && matches!(s.tex, Tex::Shadow2DArray | Tex::ShadowCube | Tex::ShadowCubeArray) {
            if self.cfg.has_texture_shadow_lod {
                self.req |= req::TEXTURE_SHADOW_LOD;
            } else {
                lod = None;
            }
        }
        if s.tex.is_rect() && !s.rect_as_2d {
            lod = None;
        }
        if i.op == Op::Txb || i.op == Op::Txb2 {
            // Only fragment shaders have derivatives to bias.
            lod = lod.filter(|_| self.stage == Stage::Fragment);
        }

        let explicit = lod.is_some() && matches!(i.op, Op::Txl | Op::Txl2);
        let mut name = String::from("texture");
        let mut args = String::new();
        if project {
            name += "Proj";
        }
        if explicit {
            name += "Lod";
        }
        if i.op == Op::Txd {
            if s.tex == Tex::ShadowCubeArray {
                return fail("gradients of a shadow cube array");
            }
            let (dx, dy) = (self.src(i, 1, Base::F)?, self.src(i, 2, Base::F)?);
            let n = first(dims);
            let scale =
                if s.rect_as_2d { format!(" / vec2(textureSize({}, 0))", s.expr) } else { String::new() };
            name += "Grad";
            args += &format!(", {dx}{n}{scale}, {dy}{n}{scale}");
        }
        let offset = match i.offsets.first() {
            Some(o) if !matches!(s.tex, Tex::Cube | Tex::ShadowCube | Tex::CubeArray | Tex::ShadowCubeArray) => {
                name += "Offset";
                Some(self.offset(i, o, dims)?)
            }
            _ => None,
        };
        // The level goes before the offset and the bias after it.
        let order = if explicit { [lod, offset] } else { [offset, lod] };
        for a in order.into_iter().flatten() {
            args += &format!(", {a}");
        }

        let call = format!("{name}({}, {coord}{args})", s.expr);
        if shadow {
            let p = self.stage.prefix();
            let n = s.first;
            self.set(i, Base::F, &format!("vec4({call}) * {p}shadmask{n} + {p}shadadd{n}"))
        } else {
            self.set(i, s.ret, &call)
        }
    }
}
