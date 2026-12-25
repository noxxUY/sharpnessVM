//! Instructions other than texturing and memory access.
//!
//! Ported from virglrenderer (src/vrend/vrend_shader.c), Copyright (C) 2014, 2015 Red Hat Inc., MIT licence.

use super::operand::swizzle;
use super::*;
use crate::ops::Op;
use crate::parse::Inst;

/// `TGSI_MEMBAR_*`
mod membar {
    pub const SHADER_BUFFER: u32 = 1;
    pub const ATOMIC_BUFFER: u32 = 2;
    pub const SHADER_IMAGE: u32 = 4;
    pub const SHARED: u32 = 8;
    pub const THREAD_GROUP: u32 = 16;
}

const MAX_NESTING: usize = 256;

impl Ctx<'_> {
    /// `iter_instruction`
    pub(super) fn instruction(&mut self, i: &Inst) -> Res<()> {
        use Base::{F, I, U};
        match i.op {
            // Float arithmetic.
            Op::Add => self.infix(i, F, "+"),
            Op::Sub => self.infix(i, F, "-"),
            Op::Mul => self.infix(i, F, "*"),
            Op::Div => self.infix(i, F, "/"),
            Op::Mad => self.mad(i, F),
            Op::Fma => {
                self.call(i, F, F, "fma")
            }
            Op::Min => self.call(i, F, F, "min"),
            Op::Max => self.call(i, F, F, "max"),
            Op::Abs => self.call(i, F, F, "abs"),
            Op::Flr => self.call(i, F, F, "floor"),
            Op::Ceil => self.call(i, F, F, "ceil"),
            Op::Frc => self.call(i, F, F, "fract"),
            Op::Trunc => self.call(i, F, F, "trunc"),
            Op::Round => self.call(i, F, F, "roundEven"),
            Op::Ssg => self.call(i, F, F, "sign"),
            Op::Ddx => self.call(i, F, F, "dFdx"),
            Op::Ddy => self.call(i, F, F, "dFdy"),
            Op::DdxFine | Op::DdyFine => {
                self.call(i, F, F, if i.op == Op::DdxFine { "dFdxFine" } else { "dFdyFine" })
            }
            Op::Lrp => {
                let (a, b, c) = (self.src(i, 0, F)?, self.src(i, 1, F)?, self.src(i, 2, F)?);
                self.set(i, F, &format!("mix({c}, {b}, {a})"))
            }

            // Results replicated to all components.
            Op::Rcp => {
                let a = self.src(i, 0, F)?;
                self.set(i, F, &format!("vec4(1.0 / {a}.x)"))
            }
            Op::Rsq => self.scalar(i, "inversesqrt"),
            Op::Sqrt => self.scalar(i, "sqrt"),
            Op::Ex2 => self.scalar(i, "exp2"),
            Op::Lg2 => self.scalar(i, "log2"),
            Op::Cos => self.scalar(i, "cos"),
            Op::Sin => self.scalar(i, "sin"),
            Op::Pow => {
                let (a, b) = (self.src(i, 0, F)?, self.src(i, 1, F)?);
                self.set(i, F, &format!("vec4(pow({a}.x, {b}.x))"))
            }
            Op::Dp2 => self.dot(i, ".xy"),
            Op::Dp3 => self.dot(i, ".xyz"),
            Op::Dp4 => self.dot(i, ""),
            Op::Dph => {
                let (a, b) = (self.src(i, 0, F)?, self.src(i, 1, F)?);
                self.set(i, F, &format!("vec4(dot(vec4({a}.xyz, 1.0), {b}))"))
            }

            // Results composed of different functions.
            Op::Dst => {
                let (a, b) = (self.src(i, 0, F)?, self.src(i, 1, F)?);
                self.set(i, F, &format!("vec4(1.0, {a}.y * {b}.y, {a}.z, {b}.w)"))
            }
            Op::Lit => {
                let a = self.src(i, 0, F)?;
                let spec = format!("pow(max(0.0, {a}.y), clamp({a}.w, -128.0, 128.0))");
                self.set(i, F, &format!("vec4(1.0, max({a}.x, 0.0), {a}.x > 0.0 ? {spec} : 0.0, 1.0)"))
            }
            Op::Exp => {
                let a = self.src(i, 0, F)?;
                self.set(i, F, &format!("vec4(exp2(floor({a}.x)), fract({a}.x), exp2({a}.x), 1.0)"))
            }
            Op::Log => {
                let a = self.src(i, 0, F)?;
                let l = format!("log2(abs({a}.x))");
                self.set(i, F, &format!("vec4(floor({l}), abs({a}.x) / exp2(floor({l})), {l}, 1.0)"))
            }
            Op::Scs => {
                let a = self.src(i, 0, F)?;
                self.set(i, F, &format!("vec4(cos({a}.x), sin({a}.x), 0.0, 1.0)"))
            }
            Op::Xpd => {
                let (a, b) = (self.src(i, 0, F)?, self.src(i, 1, F)?);
                self.set(i, F, &format!("vec4(cross({a}.xyz, {b}.xyz), 1.0)"))
            }

            // Integer arithmetic.
            Op::Uadd => self.infix(i, U, "+"),
            Op::Umul => self.infix(i, U, "*"),
            Op::Udiv => self.infix(i, U, "/"),
            Op::Umod => self.infix(i, U, "%"),
            Op::Idiv => self.infix(i, I, "/"),
            Op::Mod => self.infix(i, I, "%"),
            Op::And => self.infix(i, U, "&"),
            Op::Or => self.infix(i, U, "|"),
            Op::Xor => self.infix(i, U, "^"),
            Op::Shl => self.shift(i, U, "<<"),
            Op::Ushr => self.shift(i, U, ">>"),
            Op::Ishr => self.shift(i, I, ">>"),
            Op::Umad => self.mad(i, U),
            Op::Umin => self.call(i, U, U, "min"),
            Op::Umax => self.call(i, U, U, "max"),
            Op::Imin => self.call(i, I, I, "min"),
            Op::Imax => self.call(i, I, I, "max"),
            Op::Iabs => self.call(i, I, I, "abs"),
            Op::Issg => self.call(i, I, I, "sign"),
            Op::Not => self.call(i, U, U, "~"),
            Op::Ineg => self.call(i, I, I, "-"),
            Op::Brev | Op::Popc | Op::Lsb | Op::Imsb | Op::Umsb | Op::Ibfe | Op::Ubfe | Op::Bfi => self.bits_op(i),
            Op::UmulHi | Op::ImulHi => {
                let (base, f, hi, lo) = if i.op == Op::UmulHi {
                    self.mul_utemp = true;
                    (U, "umulExtended", "umul_temp", "mul_utemp")
                } else {
                    self.mul_itemp = true;
                    (I, "imulExtended", "imul_temp", "mul_itemp")
                };
                let (a, b) = (self.src(i, 0, base)?, self.src(i, 1, base)?);
                body!(self, "{f}({a}, {b}, {hi}, {lo});");
                self.set(i, base, hi)
            }

            // Conversions.
            Op::I2f => self.call(i, I, F, "vec4"),
            Op::U2f => self.call(i, U, F, "vec4"),
            Op::F2i => self.call(i, F, I, "ivec4"),
            Op::F2u => self.call(i, F, U, "uvec4"),

            // Comparisons: floats that are 0 or 1, or masks.
            Op::Seq => self.compare(i, "equal"),
            Op::Sne => self.compare(i, "notEqual"),
            Op::Slt => self.compare(i, "lessThan"),
            Op::Sle => self.compare(i, "lessThanEqual"),
            Op::Sgt => self.compare(i, "greaterThan"),
            Op::Sge => self.compare(i, "greaterThanEqual"),
            Op::Fseq => self.compare_mask(i, F, "equal"),
            Op::Fsne => self.compare_mask(i, F, "notEqual"),
            Op::Fslt => self.compare_mask(i, F, "lessThan"),
            Op::Fsge => self.compare_mask(i, F, "greaterThanEqual"),
            Op::Useq => self.compare_mask(i, U, "equal"),
            Op::Usne => self.compare_mask(i, U, "notEqual"),
            Op::Uslt => self.compare_mask(i, U, "lessThan"),
            Op::Usge => self.compare_mask(i, U, "greaterThanEqual"),
            Op::Islt => self.compare_mask(i, I, "lessThan"),
            Op::Isge => self.compare_mask(i, I, "greaterThanEqual"),
            Op::Cmp => {
                let (a, b, c) = (self.src(i, 0, F)?, self.src(i, 1, F)?, self.src(i, 2, F)?);
                self.set(i, F, &format!("mix({b}, {c}, greaterThanEqual({a}, vec4(0.0)))"))
            }
            Op::Ucmp => {
                let (a, b, c) = (self.src(i, 0, U)?, self.src(i, 1, F)?, self.src(i, 2, F)?);
                self.set(i, F, &format!("mix({c}, {b}, notEqual({a}, uvec4(0u)))"))
            }

            // Moves.
            Op::Mov | Op::Fbfetch => {
                let base = if i.src[0].negate || i.src[0].absolute || i.saturate {
                    F
                } else {
                    self.target(&i.dst[0], i.precise)?.base()
                };
                let a = self.src(i, 0, base)?;
                self.set(i, base, &a)
            }
            Op::Arl | Op::Arr => {
                let a = self.src(i, 0, F)?;
                let f = if i.op == Op::Arl { "floor" } else { "roundEven" };
                self.set(i, I, &format!("ivec4({f}({a}))"))
            }
            Op::Uarl => {
                let a = self.src(i, 0, I)?;
                self.set(i, I, &a)
            }

            Op::Dabs
            | Op::Dneg
            | Op::Dadd
            | Op::Dmul
            | Op::Ddiv
            | Op::Dmax
            | Op::Dmin
            | Op::Dmad
            | Op::Dfma
            | Op::Drcp
            | Op::Dsqrt
            | Op::Drsq
            | Op::Dfrac
            | Op::Dtrunc
            | Op::Dceil
            | Op::Dflr
            | Op::Dround
            | Op::Dssg
            | Op::Dslt
            | Op::Dsge
            | Op::Dseq
            | Op::Dsne
            | Op::F2d
            | Op::I2d
            | Op::U2d
            | Op::D2f
            | Op::D2i
            | Op::D2u => self.double_op(i),

            // Control flow.
            Op::If => {
                let a = self.src(i, 0, F)?;
                body!(self, "if ({a}.x != 0.0) {{");
                self.open(Block::If)
            }
            Op::Uif => {
                let a = self.src(i, 0, U)?;
                body!(self, "if ({a}.x != 0u) {{");
                self.open(Block::If)
            }
            Op::Else => {
                self.close(&[Block::If], "ELSE")?;
                body!(self, "}} else {{");
                self.open(Block::Else)
            }
            Op::Endif => {
                self.close(&[Block::If, Block::Else], "ENDIF")?;
                body!(self, "}}");
                Ok(())
            }
            Op::Bgnloop => {
                body!(self, "do {{");
                self.open(Block::Loop)
            }
            Op::Endloop => {
                self.close(&[Block::Loop], "ENDLOOP")?;
                body!(self, "}} while (true);");
                Ok(())
            }
            Op::Brk | Op::Cont => {
                if !self.blocks.contains(&Block::Loop) {
                    return fail("break or continue outside of a loop");
                }
                body!(self, "{}", if i.op == Op::Brk { "break;" } else { "continue;" });
                Ok(())
            }
            Op::Ret => {
                self.exit()?;
                body!(self, "return;");
                Ok(())
            }
            Op::End => {
                if !self.blocks.is_empty() {
                    return fail("END inside of a block");
                }
                self.exit()?;
                self.main.push_str("}\n");
                self.main_done = true;
                Ok(())
            }
            Op::Kill | Op::KillIf => {
                if self.stage != Stage::Fragment {
                    return fail("KILL outside of a fragment shader");
                }
                if i.op == Op::KillIf {
                    let a = self.src(i, 0, F)?;
                    body!(self, "if (any(lessThan({a}, vec4(0.0)))) discard;");
                } else {
                    body!(self, "discard;");
                }
                Ok(())
            }
            Op::Nop => Ok(()),

            Op::Emit | Op::Endprim => {
                if self.stage != Stage::Geometry {
                    return fail("EMIT outside of a geometry shader");
                }
                let stream = self.immediate_value(i, 0)?;
                if stream > 3 {
                    return fail("vertex stream out of range");
                }
                if i.op == Op::Emit {
                    self.emit_vertex()?;
                }
                let arg = if stream > 0 { stream.to_string() } else { String::new() };
                let name = match (i.op, stream) {
                    (Op::Emit, 0) => "EmitVertex",
                    (Op::Emit, _) => "EmitStreamVertex",
                    (_, 0) => "EndPrimitive",
                    _ => "EndStreamPrimitive",
                };
                body!(self, "{name}({arg});");
                Ok(())
            }

            Op::InterpCentroid | Op::InterpSample | Op::InterpOffset => {
                let v = self.interpolant(i)?;
                let mut e = match i.op {
                    Op::InterpCentroid => format!("interpolateAtCentroid({v})"),
                    Op::InterpSample => {
                        let s = self.src(i, 1, I)?;
                        format!("interpolateAtSample({v}, {s}.x)")
                    }
                    _ => {
                        let o = self.src(i, 1, F)?;
                        format!("interpolateAtOffset({v}, {o}.xy)")
                    }
                };
                e.push_str(&swizzle(i.src[0].swizzle));
                if i.src[0].absolute {
                    e = format!("abs({e})");
                }
                if i.src[0].negate {
                    e = format!("-{e}");
                }
                self.set(i, F, &e)
            }

            Op::VoteAll | Op::VoteAny | Op::VoteEq => {
                let a = self.src(i, 0, U)?;
                self.req |= req::SHADER_GROUP_VOTE;
                let f = match i.op {
                    Op::VoteAll => "allInvocationsARB",
                    Op::VoteAny => "anyInvocationARB",
                    _ => "allInvocationsEqualARB",
                };
                self.set(i, U, &format!("uvec4({f}({a}.x != 0u) ? 0xffffffffu : 0u)"))
            }
            Op::Clock => {
                self.req |= req::SHADER_CLOCK;
                self.set(i, U, "uvec4(clock2x32ARB(), 0u, 0u)")
            }
            Op::Barrier => {
                if !matches!(self.stage, Stage::TessCtrl | Stage::Compute) {
                    return fail("BARRIER outside of a tessellation control or compute shader");
                }
                body!(self, "barrier();");
                Ok(())
            }
            Op::Membar => self.membar(i),

            Op::Tex
            | Op::Tex2
            | Op::Txb
            | Op::Txb2
            | Op::Txl
            | Op::Txl2
            | Op::Txd
            | Op::Txp
            | Op::Txf
            | Op::Tg4
            | Op::Txq
            | Op::Txqs
            | Op::Lodq => self.texture_op(i),

            Op::Load => self.load(i),
            Op::Store => self.store(i),
            Op::Resq => self.resq(i),
            Op::Atomuadd
            | Op::Atomxchg
            | Op::Atomcas
            | Op::Atomand
            | Op::Atomor
            | Op::Atomxor
            | Op::Atomumin
            | Op::Atomumax
            | Op::Atomimin
            | Op::Atomimax => self.atomic(i),

            Op::Cal | Op::Bgnsub | Op::Endsub | Op::Switch | Op::Case | Op::Default | Op::Endswitch => {
                fail(format!("unsupported control flow {:?}", i.op))
            }
            op => {
                log::warn!("tgsi: no GLSL for opcode {op:?}, skipping it");
                Ok(())
            }
        }
    }

    fn open(&mut self, b: Block) -> Res<()> {
        if self.blocks.len() >= MAX_NESTING {
            return fail("blocks are nested too deeply");
        }
        self.blocks.push(b);
        Ok(())
    }

    fn close(&mut self, expected: &[Block], what: &str) -> Res<()> {
        match self.blocks.pop() {
            Some(b) if expected.contains(&b) => Ok(()),
            _ => fail(format!("unbalanced {what}")),
        }
    }

    pub(super) fn immediate_value(&self, inst: &Inst, i: usize) -> Res<u32> {
        let s = &inst.src[i];
        match usize::try_from(s.reg.index).ok().and_then(|n| self.imms.get(n)) {
            Some(imm) if s.reg.file == File::Imm => Ok(imm.val[s.swizzle[0] as usize & 3]),
            _ => fail(format!("{:?} needs an immediate", inst.op)),
        }
    }

    fn infix(&mut self, i: &Inst, ty: Base, op: &str) -> Res<()> {
        let (a, b) = (self.src(i, 0, ty)?, self.src(i, 1, ty)?);
        self.set(i, ty, &format!("{a} {op} {b}"))
    }

    fn shift(&mut self, i: &Inst, ty: Base, op: &str) -> Res<()> {
        let (a, b) = (self.src(i, 0, ty)?, self.src(i, 1, Base::U)?);
        // TGSI takes the count modulo 32, GLSL leaves larger ones undefined.
        self.set(i, ty, &format!("{a} {op} ({b} & 31u)"))
    }

    fn mad(&mut self, i: &Inst, ty: Base) -> Res<()> {
        let (a, b, c) = (self.src(i, 0, ty)?, self.src(i, 1, ty)?, self.src(i, 2, ty)?);
        self.set(i, ty, &format!("{a} * {b} + {c}"))
    }

    /// `f(sources...)`, component-wise.
    fn call(&mut self, i: &Inst, from: Base, to: Base, f: &str) -> Res<()> {
        let args = (0..i.src.len()).map(|n| self.src(i, n, from)).collect::<Res<Vec<_>>>()?;
        self.set(i, to, &format!("{f}({})", args.join(", ")))
    }

    fn scalar(&mut self, i: &Inst, f: &str) -> Res<()> {
        let a = self.src(i, 0, Base::F)?;
        self.set(i, Base::F, &format!("vec4({f}({a}.x))"))
    }

    fn dot(&mut self, i: &Inst, comps: &str) -> Res<()> {
        let (a, b) = (self.src(i, 0, Base::F)?, self.src(i, 1, Base::F)?);
        self.set(i, Base::F, &format!("vec4(dot({a}{comps}, {b}{comps}))"))
    }

    fn compare(&mut self, i: &Inst, f: &str) -> Res<()> {
        let (a, b) = (self.src(i, 0, Base::F)?, self.src(i, 1, Base::F)?);
        self.set(i, Base::F, &format!("vec4({f}({a}, {b}))"))
    }

    fn compare_mask(&mut self, i: &Inst, ty: Base, f: &str) -> Res<()> {
        let (a, b) = (self.src(i, 0, ty)?, self.src(i, 1, ty)?);
        self.set(i, Base::U, &format!("uvec4({f}({a}, {b})) * 0xffffffffu"))
    }

    fn bits_op(&mut self, i: &Inst) -> Res<()> {
        use Base::{I, U};
        match i.op {
            Op::Brev => self.call(i, U, U, "bitfieldReverse"),
            Op::Popc => self.call(i, U, I, "bitCount"),
            Op::Lsb => self.call(i, U, I, "findLSB"),
            Op::Imsb => self.call(i, I, I, "findMSB"),
            Op::Umsb => self.call(i, U, I, "findMSB"),
            Op::Ibfe | Op::Ubfe => {
                let ty = if i.op == Op::Ibfe { I } else { U };
                let (v, offset, count) = (self.src(i, 0, ty)?, self.src(i, 1, I)?, self.src(i, 2, I)?);
                self.per_component(i, ty, |c| format!("bitfieldExtract({v}.{c}, {offset}.{c}, {count}.{c})"))
            }
            _ => {
                let (v, new) = (self.src(i, 0, U)?, self.src(i, 1, U)?);
                let (offset, count) = (self.src(i, 2, I)?, self.src(i, 3, I)?);
                self.per_component(i, U, |c| {
                    format!("bitfieldInsert({v}.{c}, {new}.{c}, {offset}.{c}, {count}.{c})")
                })
            }
        }
    }

    /// For functions whose offset and count arguments are scalars.
    fn per_component(&mut self, i: &Inst, ty: Base, f: impl Fn(char) -> String) -> Res<()> {
        let mask = i.dst[0].mask;
        let zero = if ty == Base::U { "0u" } else { "0" };
        let c: Vec<String> = ['x', 'y', 'z', 'w']
            .into_iter()
            .enumerate()
            .map(|(n, c)| if mask >> n & 1 != 0 { f(c) } else { zero.into() })
            .collect();
        self.set(i, ty, &format!("{}({})", ty.vec(4), c.join(", ")))
    }

    fn double_op(&mut self, i: &Inst) -> Res<()> {
        use Base::{F, I, U};
        self.fp64 = true;
        // Sources that are not doubles.
        if let Op::F2d | Op::I2d | Op::U2d = i.op {
            let a = self.src(i, 0, if i.op == Op::F2d { F } else if i.op == Op::I2d { I } else { U })?;
            return self.set_double(i, &format!("dvec2({a}.xy)"));
        }
        let s = (0..i.src.len()).map(|n| self.src_double(i, n)).collect::<Res<Vec<_>>>()?;
        let a = &s[0];
        let one = |f: &str| format!("{f}({a})");
        let compare = |f: &str| format!("uvec4({f}({a}, {}).xxyy) * 0xffffffffu", s[1]);
        let e = match i.op {
            Op::D2f => return self.set(i, F, &format!("vec4({a}.xyxy)")),
            Op::D2i => return self.set(i, I, &format!("ivec4({a}.xyxy)")),
            Op::D2u => return self.set(i, U, &format!("uvec4({a}.xyxy)")),
            Op::Dslt => return self.set(i, U, &compare("lessThan")),
            Op::Dsge => return self.set(i, U, &compare("greaterThanEqual")),
            Op::Dseq => return self.set(i, U, &compare("equal")),
            Op::Dsne => return self.set(i, U, &compare("notEqual")),
            Op::Dabs => one("abs"),
            Op::Dneg => one("-"),
            Op::Dadd => format!("{a} + {}", s[1]),
            Op::Dmul => format!("{a} * {}", s[1]),
            Op::Ddiv => format!("{a} / {}", s[1]),
            Op::Dmax => format!("max({a}, {})", s[1]),
            Op::Dmin => format!("min({a}, {})", s[1]),
            Op::Dmad => format!("{a} * {} + {}", s[1], s[2]),
            Op::Dfma => {
                format!("fma({a}, {}, {})", s[1], s[2])
            }
            Op::Drcp => format!("1.0LF / {a}"),
            Op::Dsqrt => one("sqrt"),
            Op::Drsq => one("inversesqrt"),
            Op::Dfrac => one("fract"),
            Op::Dtrunc => one("trunc"),
            Op::Dceil => one("ceil"),
            Op::Dflr => one("floor"),
            Op::Dround => one("roundEven"),
            Op::Dssg => one("sign"),
            _ => return fail(format!("unsupported double operation {:?}", i.op)),
        };
        self.set_double(i, &e)
    }

    fn set_double(&mut self, i: &Inst, e: &str) -> Res<()> {
        if i.saturate {
            body!(self, "fp64_dst[0] = clamp({e}, 0.0LF, 1.0LF);");
        } else {
            body!(self, "fp64_dst[0] = {e};");
        }
        self.set(i, Base::U, "uvec4(unpackDouble2x32(fp64_dst[0].x), unpackDouble2x32(fp64_dst[0].y))")
    }

    fn membar(&mut self, i: &Inst) -> Res<()> {
        let v = self.immediate_value(i, 0)?;
        const ALL: u32 =
            membar::SHADER_BUFFER | membar::ATOMIC_BUFFER | membar::SHADER_IMAGE | membar::SHARED;
        if self.stage != Stage::Compute {
            // The specific barriers need GLSL 4.30 outside of compute shaders.
            body!(self, "memoryBarrier();");
        } else if v & membar::THREAD_GROUP != 0 {
            body!(self, "groupMemoryBarrier();");
        } else if v & ALL == ALL {
            body!(self, "memoryBarrier();");
        } else {
            for (bit, name) in [
                (membar::SHADER_BUFFER, "Buffer"),
                (membar::ATOMIC_BUFFER, "AtomicCounter"),
                (membar::SHADER_IMAGE, "Image"),
                (membar::SHARED, "Shared"),
            ] {
                if v & bit != 0 {
                    body!(self, "memoryBarrier{name}();");
                }
            }
        }
        Ok(())
    }
}
