//! Operands: every source becomes a four-component expression of the type the instruction asks for, and every
//! destination knows how to store one.
//!
//! Follows virglrenderer (src/vrend/vrend_shader.c), Copyright (C) 2014, 2015 Red Hat Inc., MIT licence.

use super::*;
use crate::parse::{Bracket, Dst, ImmType, Indirect, Inst, Reg, Src};

const XYZW: [char; 4] = ['x', 'y', 'z', 'w'];
/// `SWIZZLES[mask]` selects the components of a write mask.
const SWIZZLES: [&str; 16] = [
    "", ".x", ".y", ".xy", ".z", ".xz", ".yz", ".xyz", ".w", ".xw", ".yw", ".xyw", ".zw", ".xzw", ".yzw", "",
];

#[derive(Clone, Copy, PartialEq)]
enum Shape {
    Vector,
    /// Takes the first written component.
    Scalar,
    /// One float per array element: the number of elements.
    Array(u8),
}

pub(super) struct Target {
    lhs: String,
    mask: u8,
    base: Base,
    shape: Shape,
}

impl Target {
    pub(super) fn base(&self) -> Base {
        self.base
    }
}

/// Reinterprets the bits of `e`.
pub(super) fn cast(e: &str, from: Base, to: Base) -> String {
    match (from, to) {
        (Base::F, Base::I) => format!("floatBitsToInt({e})"),
        (Base::F, Base::U) => format!("floatBitsToUint({e})"),
        (Base::I, Base::F) => format!("intBitsToFloat({e})"),
        (Base::U, Base::F) => format!("uintBitsToFloat({e})"),
        (Base::I, Base::U) => format!("uvec4({e})"),
        (Base::U, Base::I) => format!("ivec4({e})"),
        _ => e.into(),
    }
}

pub(super) fn swizzle(s: [u8; 4]) -> String {
    if s == [0, 1, 2, 3] {
        return String::new();
    }
    std::iter::once('.').chain(s.iter().map(|&c| XYZW[c as usize & 3])).collect()
}

fn float_literal(bits: u32) -> String {
    let f = f32::from_bits(bits);
    if f == 0.0 || f.is_normal() {
        format!("{f:?}")
    } else {
        format!("uintBitsToFloat({bits}u)")
    }
}

fn int_literal(v: u32) -> String {
    // The magnitude of the smallest int does not fit an int literal.
    if v == 0x8000_0000 {
        "0x80000000".into()
    } else {
        (v as i32).to_string()
    }
}

impl Ctx<'_> {
    pub(super) fn addr(&self, i: &Indirect) -> Res<u32> {
        if i.file != File::Addr || i.index < 0 || i.index as u32 >= self.num_address {
            return fail(format!("bad index register {:?}[{}]", i.file, i.index));
        }
        Ok(i.index as u32)
    }

    /// `[n]` or `[addrN + n]`, with `base` subtracted from the constant.
    pub(super) fn subscript(&self, index: i32, indirect: Option<&Indirect>, base: i32) -> Res<String> {
        let n = index - base;
        match indirect {
            Some(i) => Ok(format!("[addr{} + {n}]", self.addr(i)?)),
            None if n < 0 => fail("negative array index"),
            None => Ok(format!("[{n}]")),
        }
    }

    fn bracket(&self, b: &Bracket) -> Res<String> {
        self.subscript(b.index, b.indirect.as_ref(), 0)
    }

    fn temp(&mut self, r: &Reg, precise: bool) -> Res<String> {
        let slot = usize::try_from(r.index).ok().and_then(|i| self.temp_map.get(i)).copied().unwrap_or(0);
        if slot == 0 {
            if r.indirect.is_none() {
                return fail(format!("undeclared temporary {}", r.index));
            }
            // An index that only points into an array once the address register is added.
            self.dummy_value = true;
            return Ok("dummy_value".into());
        }
        let t = &mut self.temps[slot as usize - 1];
        t.precise |= precise;
        let (first, array) = (t.first, t.array);
        if array {
            Ok(format!("temp{first}{}", self.subscript(r.index, r.indirect.as_ref(), first as i32)?))
        } else if r.indirect.is_some() {
            fail("indexed temporary that is not an array")
        } else {
            Ok(format!("temp{first}"))
        }
    }

    fn find_io(ios: &[Io], r: &Reg) -> Res<usize> {
        let index = u32::try_from(r.index).unwrap_or(u32::MAX);
        match ios.iter().position(|i| (i.first..=i.last).contains(&index)) {
            Some(i) => Ok(i),
            None => fail(format!("undeclared register {:?}[{}]", r.file, r.index)),
        }
    }

    /// Name and subscripts of a varying. `vertex` goes between the name and the element.
    pub(super) fn varying(&self, ios: &[Io], io: &Io, r: &Reg, vertex: &str) -> Res<String> {
        let root = match io.parent {
            Some(id) => ios.iter().find(|i| i.id == id).unwrap_or(io),
            None => io,
        };
        if !root.is_array() {
            return Ok(format!("{}{vertex}", root.glsl));
        }
        let element = r.index - io.first as i32 + io.offset as i32;
        Ok(format!("{}{vertex}{}", root.glsl, self.subscript(element, r.indirect.as_ref(), 0)?))
    }

    /// Register within a clip distance declaration, as an index into `clip_dist_temp`.
    fn clip_index(&self, io: &Io, r: &Reg) -> Res<String> {
        let indirect = if io.first != io.last { r.indirect.as_ref() } else { None };
        self.subscript(io.sid as i32 + r.index - io.first as i32, indirect, 0)
    }

    /// `create_swizzled_clipdist`: reads a neighbour's clip distances, which GLSL keeps in two float arrays.
    fn clip_dist_input(&self, io: &Io, r: &Reg, vertex: &str) -> Res<String> {
        let clips = match (self.key.num_in_clip as u32, self.key.num_in_cull as u32) {
            (0, 0) => self.num_in_clip_dist,
            (clip, _) => clip,
        };
        let culls = self.key.num_in_cull as u32;
        let base = 4 * (io.sid as i32 + r.index - io.first as i32);
        let block = if io.gl_block { format!("gl_in{vertex}.") } else { String::new() };
        let mut c = Vec::with_capacity(4);
        for k in 0..4 {
            c.push(match &r.indirect {
                Some(i) if io.size > 1 => {
                    let a = self.addr(i)?;
                    format!("{block}gl_ClipDistance[4 * addr{a} + {}]", base + k)
                }
                _ => {
                    let n = (base + k) as u32;
                    if n < clips {
                        format!("{block}gl_ClipDistance[{n}]")
                    } else if n < clips + culls {
                        format!("{block}gl_CullDistance[{}]", n - clips)
                    } else {
                        "0.0".into()
                    }
                }
            });
        }
        Ok(format!("vec4({})", c.join(", ")))
    }

    fn input(&mut self, r: &Reg) -> Res<(String, Base)> {
        let i = Self::find_io(&self.inputs, r)?;
        let io = &self.inputs[i];
        let per_vertex = matches!(self.stage, Stage::Geometry | Stage::TessCtrl | Stage::TessEval)
            && !matches!(io.name, Semantic::Patch | Semantic::TessOuter | Semantic::TessInner)
            && (io.gl_block || !io.builtin);
        let vertex = match (&r.dim, per_vertex) {
            (Some(d), true) => self.bracket(d)?,
            (None, true) => return fail("per-vertex input without a vertex index"),
            _ => String::new(),
        };
        let e = match io.name {
            Semantic::TessOuter | Semantic::TessInner if io.builtin => tess_levels(io.name),
            Semantic::ClipDist if self.stage == Stage::Fragment => {
                format!("clip_dist_temp{}", self.clip_index(io, r)?)
            }
            Semantic::ClipDist if io.gl_block => self.clip_dist_input(io, r, &vertex)?,
            Semantic::Color if self.color_in_mask & bit32(io.sid) != 0 => format!("realcolor{}", io.sid),
            _ if io.gl_block => format!("gl_in{vertex}.{}", io.glsl),
            _ if io.builtin => io.glsl.clone(),
            _ => self.varying(&self.inputs, io, r, &vertex)?,
        };
        let mut e = if io.scalar { format!("{}({e})", io.ty.vec(4)) } else { e };
        if self.stage == Stage::Vertex && self.key.vs.attrib_zyxw_bitmask & bit32(io.first) != 0 {
            e.push_str(".zyxw");
        }
        Ok((e, io.ty))
    }

    fn output_source(&mut self, r: &Reg, fetch: bool) -> Res<(String, Base)> {
        let i = Self::find_io(&self.outputs, r)?;
        if fetch {
            self.outputs[i].fbfetch = true;
            self.req |= req::FBFETCH;
        }
        let io = &self.outputs[i];
        let tcs = self.stage == Stage::TessCtrl && io.name != Semantic::Patch;
        let vertex = match &r.dim {
            Some(d) if tcs => self.bracket(d)?,
            _ if tcs => "[gl_InvocationID]".into(),
            _ => String::new(),
        };
        let e = match io.name {
            Semantic::ClipDist => format!("clip_dist_temp{}", self.clip_index(io, r)?),
            Semantic::TessOuter | Semantic::TessInner if io.builtin => tess_levels(io.name),
            Semantic::ClipVertex if self.is_last_vertex_stage => "clipv_tmp".into(),
            _ if io.gl_block => format!("gl_out{vertex}.{}", io.glsl),
            _ if io.builtin => io.glsl.clone(),
            _ => self.varying(&self.outputs, io, r, &vertex)?,
        };
        Ok((if io.scalar { format!("{}({e})", io.ty.vec(4)) } else { e }, io.ty))
    }

    fn system_value(&self, r: &Reg) -> Res<(String, Base)> {
        let Some(v) = self.sysvals.iter().find(|v| v.first as i32 == r.index) else {
            return fail(format!("undeclared system value {}", r.index));
        };
        let g = v.glsl;
        Ok(match v.name {
            Semantic::HelperInvocation => (format!("uvec4({g} ? 0xffffffffu : 0u)"), Base::U),
            Semantic::SamplePos => (format!("vec4({g}, 0.0, 0.0)"), Base::F),
            Semantic::TessCoord => (format!("vec4({g}, 0.0)"), Base::F),
            Semantic::TessOuter | Semantic::TessInner => (tess_levels(v.name), Base::F),
            Semantic::ThreadId | Semantic::BlockId | Semantic::GridSize => (format!("uvec4({g}, 0u)"), Base::U),
            Semantic::SampleMask => (format!("ivec4({g}, 0, 0, 0)"), Base::I),
            _ => (format!("ivec4({g})"), Base::I),
        })
    }

    fn constant(&mut self, r: &Reg) -> Res<(String, Base)> {
        let p = self.stage.prefix();
        let sub = self.subscript(r.index, r.indirect.as_ref(), 0)?;
        match &r.dim {
            Some(d) if d.index != 0 || d.indirect.is_some() => {
                if self.dim_indirect_files & File::Const.bit() != 0 {
                    // `uboarr` starts at buffer 1.
                    let buffer = self.subscript(d.index, d.indirect.as_ref(), 1)?;
                    Ok((format!("{p}uboarr{buffer}.ubocontents{sub}"), Base::F))
                } else {
                    Ok((format!("{p}ubo{}contents{sub}", d.index), Base::F))
                }
            }
            _ => Ok((format!("{p}const0{sub}"), Base::U)),
        }
    }

    fn immediate(&mut self, r: &Reg, swz: [u8; 4], want: Base) -> Res<(String, Base)> {
        let Some(imm) = usize::try_from(r.index).ok().and_then(|i| self.imms.get(i)) else {
            return fail(format!("undeclared immediate {}", r.index));
        };
        let base = match (want, imm.ty) {
            (Base::F, ImmType::F32) => Base::F,
            (Base::F, ImmType::I32) => Base::I,
            (Base::F, _) => Base::U,
            (b, _) => b,
        };
        let c: Vec<String> = swz
            .iter()
            .map(|&k| {
                let v = imm.val[k as usize & 3];
                match base {
                    Base::F => float_literal(v),
                    Base::I => int_literal(v),
                    Base::U => format!("{v}u"),
                }
            })
            .collect();
        if base == Base::F && c.iter().all(|x| *x == c[0]) {
            return Ok((format!("vec4({})", c[0]), base));
        }
        Ok((format!("{}({})", base.vec(4), c.join(", ")), base))
    }

    /// Source `i` with swizzle, but without modifiers.
    fn unmodified(&mut self, inst: &Inst, i: usize, want: Base) -> Res<String> {
        let s = inst.src[i];
        let (mut e, base) = match s.reg.file {
            File::Imm => self.immediate(&s.reg, s.swizzle, want)?,
            f => {
                let (mut e, base) = match f {
                    File::Temp => (self.temp(&s.reg, false)?, Base::F),
                    File::In => self.input(&s.reg)?,
                    File::Out => self.output_source(&s.reg, inst.op == crate::ops::Op::Fbfetch)?,
                    File::Const => self.constant(&s.reg)?,
                    File::Sv => self.system_value(&s.reg)?,
                    File::Addr => (format!("ivec4(addr{})", self.addr_source(&s)?), Base::I),
                    _ => return fail(format!("{f:?} register is not a value")),
                };
                e.push_str(&swizzle(s.swizzle));
                (e, base)
            }
        };
        if base != want {
            e = cast(&e, base, want);
        }
        Ok(e)
    }

    fn addr_source(&self, s: &Src) -> Res<u32> {
        self.addr(&Indirect { file: File::Addr, index: s.reg.index, swizzle: 0, array_id: 0 })
    }

    /// `get_source_info`: source `i` as a `vec4`, `ivec4` or `uvec4` expression.
    pub(super) fn src(&mut self, inst: &Inst, i: usize, want: Base) -> Res<String> {
        let mut e = self.unmodified(inst, i, want)?;
        if inst.src[i].absolute && want != Base::U {
            e = format!("abs({e})");
        }
        if inst.src[i].negate {
            e = format!("(-{e})");
        }
        Ok(e)
    }

    /// Loads source `i` into `fp64_src[i]`.
    pub(super) fn src_double(&mut self, inst: &Inst, i: usize) -> Res<String> {
        self.fp64 = true;
        let e = self.unmodified(inst, i, Base::U)?;
        body!(self, "fp64_src[{i}] = dvec2(packDouble2x32({e}.xy), packDouble2x32({e}.zw));");
        let mut d = format!("fp64_src[{i}]");
        if inst.src[i].absolute {
            d = format!("abs({d})");
        }
        if inst.src[i].negate {
            d = format!("(-{d})");
        }
        Ok(d)
    }

    /// The varying itself, for the `interpolateAt*` functions.
    pub(super) fn interpolant(&mut self, inst: &Inst) -> Res<String> {
        let s = inst.src[0];
        if s.reg.file != File::In || self.stage != Stage::Fragment {
            return fail("interpolation of something that is not a fragment input");
        }
        let io = &self.inputs[Self::find_io(&self.inputs, &s.reg)?];
        if io.builtin {
            return fail("interpolation of a built-in input");
        }
        self.varying(&self.inputs, io, &s.reg, "")
    }

    /// `get_destination_info`
    pub(super) fn target(&mut self, d: &Dst, precise: bool) -> Res<Target> {
        let mut t = Target { lhs: String::new(), mask: d.mask, base: Base::F, shape: Shape::Vector };
        match d.reg.file {
            File::Temp => t.lhs = self.temp(&d.reg, precise)?,
            File::Addr => {
                t.lhs = format!("addr{}", self.addr(&Indirect { file: File::Addr, index: d.reg.index, swizzle: 0, array_id: 0 })?);
                t.base = Base::I;
                t.shape = Shape::Scalar;
            }
            File::Out => {
                let i = Self::find_io(&self.outputs, &d.reg)?;
                if precise
                    && !self.outputs[i].invariant
                    && self.outputs[i].name != Semantic::ClipVertex
                {
                    self.outputs[i].precise = true;
                }
                let io = &self.outputs[i];
                let vertex = if self.stage == Stage::TessCtrl && io.name != Semantic::Patch {
                    "[gl_InvocationID]"
                } else {
                    ""
                };
                t.lhs = match io.name {
                    Semantic::ClipVertex if self.is_last_vertex_stage => "clipv_tmp".into(),
                    Semantic::ClipDist => format!("clip_dist_temp{}", self.clip_index(io, &d.reg)?),
                    _ if io.gl_block => format!("gl_out{vertex}.{}", io.glsl),
                    _ if io.builtin => io.glsl.clone(),
                    _ => self.varying(&self.outputs, io, &d.reg, vertex)?,
                };
                t.base = io.ty;
                t.shape = match io.name {
                    Semantic::TessOuter if io.builtin => Shape::Array(4),
                    Semantic::TessInner if io.builtin => Shape::Array(2),
                    _ if io.scalar => Shape::Scalar,
                    _ => Shape::Vector,
                };
            }
            f => return fail(format!("{f:?} register cannot be written")),
        }
        Ok(t)
    }

    /// Writes a four-component expression of type `base` to destination `i`.
    pub(super) fn set_dst(&mut self, inst: &Inst, i: usize, base: Base, value: &str) -> Res<()> {
        let t = self.target(&inst.dst[i], inst.precise)?;
        let mut e = if inst.saturate && base == Base::F {
            format!("clamp({value}, 0.0, 1.0)")
        } else {
            format!("({value})")
        };
        if base != t.base {
            e = cast(&e, base, t.base);
        }
        let m = t.mask as usize & 0xf;
        match t.shape {
            Shape::Vector => body!(self, "{}{} = {e}{};", t.lhs, SWIZZLES[m], SWIZZLES[m]),
            Shape::Scalar => body!(self, "{} = {e}.{};", t.lhs, XYZW[m.trailing_zeros().min(3) as usize]),
            Shape::Array(n) => {
                for k in (0..n as usize).filter(|k| m >> k & 1 != 0) {
                    body!(self, "{}[{k}] = {e}.{};", t.lhs, XYZW[k]);
                }
            }
        }
        Ok(())
    }

    pub(super) fn set(&mut self, inst: &Inst, base: Base, value: &str) -> Res<()> {
        self.set_dst(inst, 0, base, value)
    }
}

fn tess_levels(name: Semantic) -> String {
    if name == Semantic::TessOuter {
        "vec4(gl_TessLevelOuter[0], gl_TessLevelOuter[1], gl_TessLevelOuter[2], gl_TessLevelOuter[3])".into()
    } else {
        "vec4(gl_TessLevelInner[0], gl_TessLevelInner[1], 0.0, 0.0)".into()
    }
}
