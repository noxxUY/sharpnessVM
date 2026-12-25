//! Images, storage buffers, shared memory and atomic counters.
//!
//! Ported from virglrenderer (src/vrend/vrend_shader.c), Copyright (C) 2014, 2015 Red Hat Inc., MIT licence.

use super::operand::cast;
use super::tex::{first, size_vector};
use super::*;
use crate::ops::Op;
use crate::parse::{Inst, Reg};

impl Ctx<'_> {
    /// Buffers around `index` that the shader can reach by indexing: `(first, count)`.
    pub(super) fn ssbo_range(&self, index: u32) -> (u32, u32) {
        let class = if self.ssbo_atomic & bit32(index) != 0 { self.ssbo_atomic } else { !self.ssbo_atomic };
        let mask = self.ssbo_used & class;
        let first = (0..=index).rev().take_while(|&i| mask & bit32(i) != 0).last().unwrap_or(index);
        let count = (first..32).take_while(|&i| mask & bit32(i) != 0).count() as u32;
        (first, count.max(1))
    }

    /// Buffers that `r` may refer to, as a mask.
    fn ssbo_reach(&self, r: &Reg, index: u32) -> u32 {
        if r.indirect.is_none() {
            return bit32(index);
        }
        let (first, count) = self.ssbo_range(index);
        (first..first + count).fold(0, |m, i| m | bit32(i))
    }

    /// Element type of a buffer: `int` only if it is the target of a signed atomic operation.
    pub(super) fn ssbo_base(&self, index: u32) -> Base {
        let mask = if self.is_indirect(File::Buffer) {
            let (first, count) = self.ssbo_range(index);
            (first..first + count).fold(0, |m, i| m | bit32(i))
        } else {
            bit32(index)
        };
        if self.ssbo_integer & mask != 0 {
            Base::I
        } else {
            Base::U
        }
    }

    /// The array of words behind a buffer or shared memory register.
    fn words(&mut self, r: &Reg, coherent: bool) -> Res<(String, Base)> {
        if r.file == File::Memory {
            if self.stage != Stage::Compute {
                return fail("shared memory outside of a compute shader");
            }
            return Ok(("values".into(), if self.integer_memory { Base::I } else { Base::U }));
        }
        let index = u32::try_from(r.index).unwrap_or(u32::MAX);
        if self.ssbo_used & bit32(index) == 0 {
            return fail(format!("undeclared buffer {}", r.index));
        }
        if coherent {
            self.ssbo_coherent |= self.ssbo_reach(r, index);
        }
        let p = self.stage.prefix();
        let base = self.ssbo_base(index);
        if !self.is_indirect(File::Buffer) {
            return Ok((format!("{p}ssbocontents{index}"), base));
        }
        let (first, _) = self.ssbo_range(index);
        let sub = self.subscript(r.index, r.indirect.as_ref(), first as i32)?;
        Ok((format!("{p}ssboarr{first}{sub}.{p}ssbocontents{first}"), base))
    }

    /// Image expression, its declaration and its component type.
    fn image(&mut self, r: &Reg, coherent: bool) -> Res<(String, ImageDecl, Base)> {
        let index = u32::try_from(r.index).unwrap_or(u32::MAX);
        if self.images_used & bit32(index) == 0 {
            return fail(format!("undeclared image {}", r.index));
        }
        let p = self.stage.prefix();
        let array = find_array(&self.image_arrays, r.index);
        let (first, expr) = match array {
            Some(a) => {
                let sub = self.subscript(r.index, r.indirect.as_ref(), a.first as i32)?;
                (a.first, format!("{p}img{}{sub}", a.first))
            }
            None if r.indirect.is_some() => return fail("indexed image that is not an array"),
            None => (index, format!("{p}img{index}")),
        };
        for i in first..first + array.map_or(1, |a| a.size) {
            self.images[i as usize].coherent |= coherent;
        }
        let decl = self.images[index as usize].decl;
        Ok((expr, decl, decl.format.ret.into()))
    }

    /// Coordinate argument of the `image*` functions, with the sample if there is one.
    fn image_coord(&mut self, i: &Inst, operand: usize, tex: Tex) -> Res<String> {
        let n = match tex {
            Tex::Buffer | Tex::T1D => 1,
            Tex::T1DArray | Tex::T2D | Tex::Rect | Tex::T2DMsaa => 2,
            Tex::T3D | Tex::Cube | Tex::T2DArray | Tex::CubeArray | Tex::T2DArrayMsaa => 3,
            _ => return fail(format!("image of type {tex:?}")),
        };
        let c = self.src(i, operand, Base::I)?;
        let sample = if tex.is_msaa() { format!(", {c}.w") } else { String::new() };
        Ok(format!("{c}{}{sample}", first(n)))
    }

    /// Declared counter that `r` refers to.
    fn counter(&self, r: &Reg) -> Res<String> {
        let buffer = r.dim.map_or(0, |d| d.index);
        let hit = self.atomics.iter().find(|a| {
            a.buffer as i32 == buffer && r.index >= a.offset as i32 && i64::from(r.index) < i64::from(a.offset) + i64::from(a.size)
        });
        let Some(a) = hit else { return fail(format!("undeclared atomic counter {}", r.index)) };
        let name = format!("ac{}_{}", a.buffer, 4 * a.offset);
        if a.size > 1 {
            Ok(name + &self.subscript(r.index, r.indirect.as_ref(), a.offset as i32)?)
        } else {
            Ok(name)
        }
    }

    /// `translate_load`
    pub(super) fn load(&mut self, i: &Inst) -> Res<()> {
        let r = i.src[0].reg;
        match r.file {
            File::Image => {
                let (name, decl, base) = self.image(&r, i.mem.coherent)?;
                let coord = self.image_coord(i, 1, decl.tex)?;
                self.set(i, base, &format!("imageLoad({name}, {coord})"))
            }
            File::Buffer | File::Memory => {
                let (words, base) = self.words(&r, i.mem.coherent)?;
                let addr = self.src(i, 1, Base::U)?;
                body!(self, "ssbo_addr_temp = {addr}.x >> 2;");
                // Counters that the guest keeps in a buffer have to be read atomically.
                let atomic = r.file == File::Buffer && self.ssbo_atomic & bit32(r.index as u32) != 0;
                let zero = if base == Base::I { "0" } else { "0u" };
                let c: Vec<String> = (0..4)
                    .map(|k| match i.dst[0].mask >> k & 1 {
                        0 => zero.into(),
                        _ if atomic => format!("atomicOr({words}[ssbo_addr_temp + {k}u], {zero})"),
                        _ => format!("{words}[ssbo_addr_temp + {k}u]"),
                    })
                    .collect();
                self.set(i, base, &format!("{}({})", base.vec(4), c.join(", ")))
            }
            File::HwAtomic => {
                let c = self.counter(&r)?;
                self.set(i, Base::U, &format!("uvec4(atomicCounter({c}))"))
            }
            f => fail(format!("LOAD from {f:?}")),
        }
    }

    /// `translate_store`
    pub(super) fn store(&mut self, i: &Inst) -> Res<()> {
        let r = i.dst[0].reg;
        match r.file {
            File::Image => {
                let (name, decl, base) = self.image(&r, i.mem.coherent)?;
                let coord = self.image_coord(i, 0, decl.tex)?;
                let value = self.src(i, 1, base)?;
                body!(self, "imageStore({name}, {coord}, {value});");
                Ok(())
            }
            File::Buffer | File::Memory => {
                let (words, base) = self.words(&r, i.mem.coherent)?;
                let addr = self.src(i, 0, Base::U)?;
                let value = self.src(i, 1, base)?;
                body!(self, "ssbo_addr_temp = {addr}.x >> 2;");
                for (k, c) in ["x", "y", "z", "w"].into_iter().enumerate() {
                    if i.dst[0].mask >> k & 1 != 0 {
                        body!(self, "{words}[ssbo_addr_temp + {k}u] = {value}.{c};");
                    }
                }
                Ok(())
            }
            f => fail(format!("STORE to {f:?}")),
        }
    }

    /// `translate_resq`
    pub(super) fn resq(&mut self, i: &Inst) -> Res<()> {
        let r = i.src[0].reg;
        match r.file {
            File::Image => {
                let (name, decl, _) = self.image(&r, false)?;
                let Some(n) = decl.tex.size_components() else { return fail("size of an image without a type") };
                let samples = if decl.tex.is_msaa() && i.dst[0].mask & 8 != 0 {
                    format!("imageSamples({name})")
                } else {
                    "0".into()
                };
                self.set(i, Base::I, &size_vector(&format!("imageSize({name})"), n, &samples))
            }
            File::Buffer => {
                let (words, _) = self.words(&r, false)?;
                self.set(i, Base::I, &format!("ivec4({words}.length() << 2)"))
            }
            f => fail(format!("RESQ of {f:?}")),
        }
    }

    /// `translate_atomic`
    pub(super) fn atomic(&mut self, i: &Inst) -> Res<()> {
        let name = match i.op {
            Op::Atomuadd => "Add",
            Op::Atomxchg => "Exchange",
            Op::Atomcas => "CompSwap",
            Op::Atomand => "And",
            Op::Atomor => "Or",
            Op::Atomxor => "Xor",
            Op::Atomumin | Op::Atomimin => "Min",
            Op::Atomumax | Op::Atomimax => "Max",
            _ => return fail(format!("unsupported atomic operation {:?}", i.op)),
        };
        let r = i.src[0].reg;
        let (target, base) = match r.file {
            File::Image => {
                let (image, decl, base) = self.image(&r, i.mem.coherent)?;
                let coord = self.image_coord(i, 1, decl.tex)?;
                (format!("imageAtomic{name}({image}, {coord}"), base)
            }
            File::Buffer | File::Memory => {
                let (words, base) = self.words(&r, i.mem.coherent)?;
                let addr = self.src(i, 1, Base::U)?;
                (format!("atomic{name}({words}[{addr}.x >> 2]"), base)
            }
            File::HwAtomic => {
                let c = self.counter(&r)?;
                match self.immediate_value(i, 2) {
                    Ok(1) if i.op == Op::Atomuadd => {
                        return self.set(i, Base::U, &format!("uvec4(atomicCounterIncrement({c}))"));
                    }
                    // Returns the new value, TGSI wants the old one.
                    Ok(u32::MAX) if i.op == Op::Atomuadd => {
                        return self.set(i, Base::U, &format!("uvec4(atomicCounterDecrement({c}) + 1u)"));
                    }
                    _ => {}
                }
                self.req |= req::ATOMIC_COUNTER_OPS;
                (format!("atomicCounter{name}ARB({c}"), Base::U)
            }
            f => return fail(format!("atomic operation on {f:?}")),
        };
        let mut call = target;
        for n in 2..i.src.len() {
            let v = self.src(i, n, base)?;
            let _ = write!(call, ", {v}.x");
        }
        self.set(i, base, &format!("{}({call}))", base.vec(4)))
    }

    /// Reads a built-in output, whatever its type, as a `vec4`.
    pub(super) fn builtin_as_vec4(io: &Io) -> String {
        if io.scalar {
            cast(&format!("{}({})", io.ty.vec(4), io.glsl), io.ty, Base::F)
        } else {
            io.glsl.clone()
        }
    }
}
