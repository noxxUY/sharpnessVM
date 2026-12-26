//! Builds a SPIR-V module, in the order of its sections.

use std::collections::HashMap;

pub type Id = u32;

/// Numbers of the instructions used, from the specification.
#[allow(non_upper_case_globals)]
pub mod op {
    pub const Extension: u32 = 10;
    pub const ExtInstImport: u32 = 11;
    pub const ExtInst: u32 = 12;
    pub const MemoryModel: u32 = 14;
    pub const EntryPoint: u32 = 15;
    pub const ExecutionMode: u32 = 16;
    pub const Capability: u32 = 17;
    pub const TypeVoid: u32 = 19;
    pub const TypeBool: u32 = 20;
    pub const TypeInt: u32 = 21;
    pub const TypeFloat: u32 = 22;
    pub const TypeVector: u32 = 23;
    pub const TypeImage: u32 = 25;
    pub const TypeSampler: u32 = 26;
    pub const TypeSampledImage: u32 = 27;
    pub const TypeArray: u32 = 28;
    pub const TypeStruct: u32 = 30;
    pub const TypePointer: u32 = 32;
    pub const TypeFunction: u32 = 33;
    pub const ConstantTrue: u32 = 41;
    pub const ConstantFalse: u32 = 42;
    pub const Constant: u32 = 43;
    pub const ConstantComposite: u32 = 44;
    pub const ConstantNull: u32 = 46;
    pub const Function: u32 = 54;
    pub const FunctionEnd: u32 = 56;
    pub const Variable: u32 = 59;
    pub const Load: u32 = 61;
    pub const Store: u32 = 62;
    pub const AccessChain: u32 = 65;
    pub const Decorate: u32 = 71;
    pub const MemberDecorate: u32 = 72;
    pub const VectorExtractDynamic: u32 = 77;
    pub const VectorInsertDynamic: u32 = 78;
    pub const VectorShuffle: u32 = 79;
    pub const CompositeConstruct: u32 = 80;
    pub const CompositeExtract: u32 = 81;
    pub const CompositeInsert: u32 = 82;
    pub const SampledImage: u32 = 86;
    pub const ImageSampleImplicitLod: u32 = 87;
    pub const ImageSampleExplicitLod: u32 = 88;
    pub const ImageFetch: u32 = 95;
    pub const ImageWrite: u32 = 99;
    pub const ImageQuerySizeLod: u32 = 103;
    pub const ImageQuerySize: u32 = 104;
    pub const ConvertFToU: u32 = 109;
    pub const ConvertFToS: u32 = 110;
    pub const ConvertSToF: u32 = 111;
    pub const ConvertUToF: u32 = 112;
    pub const UConvert: u32 = 113;
    pub const SConvert: u32 = 114;
    pub const ConvertUToPtr: u32 = 120;
    pub const Bitcast: u32 = 124;
    pub const FNegate: u32 = 127;
    pub const IAdd: u32 = 128;
    pub const FAdd: u32 = 129;
    pub const ISub: u32 = 130;
    pub const FSub: u32 = 131;
    pub const IMul: u32 = 132;
    pub const FMul: u32 = 133;
    pub const UDiv: u32 = 134;
    pub const SDiv: u32 = 135;
    pub const FDiv: u32 = 136;
    pub const UMod: u32 = 137;
    pub const SRem: u32 = 138;
    pub const FRem: u32 = 140;
    pub const Dot: u32 = 148;
    pub const Any: u32 = 154;
    pub const All: u32 = 155;
    pub const IsNan: u32 = 156;
    pub const LogicalNotEqual: u32 = 165;
    pub const LogicalOr: u32 = 166;
    pub const LogicalAnd: u32 = 167;
    pub const LogicalNot: u32 = 168;
    pub const Select: u32 = 169;
    pub const INotEqual: u32 = 171;
    pub const FUnordNotEqual: u32 = 183;
    pub const ShiftRightLogical: u32 = 194;
    pub const ShiftRightArithmetic: u32 = 195;
    pub const ShiftLeftLogical: u32 = 196;
    pub const BitwiseOr: u32 = 197;
    pub const BitwiseXor: u32 = 198;
    pub const BitwiseAnd: u32 = 199;
    pub const DPdx: u32 = 207;
    pub const DPdy: u32 = 208;
    pub const Fwidth: u32 = 209;
    pub const LoopMerge: u32 = 246;
    pub const SelectionMerge: u32 = 247;
    pub const Label: u32 = 248;
    pub const Branch: u32 = 249;
    pub const BranchConditional: u32 = 250;
    pub const Switch: u32 = 251;
    pub const Return: u32 = 253;
    pub const DemoteToHelperInvocation: u32 = 5380;
}

/// Storage classes.
pub mod class {
    pub const CONSTANT: u32 = 0;
    pub const INPUT: u32 = 1;
    pub const UNIFORM: u32 = 2;
    pub const OUTPUT: u32 = 3;
    pub const PRIVATE: u32 = 6;
    pub const FUNCTION: u32 = 7;
    pub const PHYSICAL: u32 = 5349;
}

#[derive(Default)]
pub struct Builder {
    last: Id,
    capabilities: Vec<u32>,
    modes: Vec<u32>,
    decorations: Vec<u32>,
    /// Types, constants and global variables.
    globals: Vec<u32>,
    known: HashMap<Vec<u32>, Id>,
    /// Variables of the function: they go in its first block.
    locals: Vec<u32>,
    pub code: Vec<u32>,
    pub interface: Vec<Id>,
}

fn write(to: &mut Vec<u32>, op: u32, operands: &[u32]) {
    to.push((operands.len() as u32 + 1) << 16 | op);
    to.extend(operands);
}

fn text(s: &str) -> Vec<u32> {
    let mut bytes = s.as_bytes().to_vec();
    bytes.resize((bytes.len() / 4 + 1) * 4, 0);
    bytes.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect()
}

impl Builder {
    pub fn id(&mut self) -> Id {
        self.last += 1;
        self.last
    }

    pub fn capability(&mut self, c: u32) {
        if !self.capabilities.contains(&c) {
            self.capabilities.push(c);
        }
    }

    pub fn mode(&mut self, operands: &[u32]) {
        write(&mut self.modes, op::ExecutionMode, operands);
    }

    pub fn decorate(&mut self, operands: &[u32]) {
        write(&mut self.decorations, op::Decorate, operands);
    }

    pub fn decorate_member(&mut self, operands: &[u32]) {
        write(&mut self.decorations, op::MemberDecorate, operands);
    }

    /// A type, always the same for the same operands.
    pub fn ty(&mut self, op: u32, operands: &[u32]) -> Id {
        let key = [&[op], operands].concat();
        if let Some(&id) = self.known.get(&key) {
            return id;
        }
        let id = self.id();
        write(&mut self.globals, op, &[&[id], operands].concat());
        self.known.insert(key, id);
        id
    }

    /// A type of its own, for a structure with decorations.
    pub fn new_type(&mut self, op: u32, operands: &[u32]) -> Id {
        let id = self.id();
        write(&mut self.globals, op, &[&[id], operands].concat());
        id
    }

    pub fn constant(&mut self, op: u32, ty: Id, operands: &[u32]) -> Id {
        let key = [&[op, ty], operands].concat();
        if let Some(&id) = self.known.get(&key) {
            return id;
        }
        let id = self.id();
        write(&mut self.globals, op, &[&[ty, id], operands].concat());
        self.known.insert(key, id);
        id
    }

    pub fn float(&mut self) -> Id {
        self.ty(op::TypeFloat, &[32])
    }
    pub fn uint(&mut self) -> Id {
        self.ty(op::TypeInt, &[32, 0])
    }
    pub fn long(&mut self) -> Id {
        self.capability(11);
        self.ty(op::TypeInt, &[64, 0])
    }
    pub fn boolean(&mut self) -> Id {
        self.ty(op::TypeBool, &[])
    }
    pub fn vector(&mut self, of: Id, n: u32) -> Id {
        if n == 1 { of } else { self.ty(op::TypeVector, &[of, n]) }
    }
    pub fn bit(&mut self, v: bool) -> Id {
        let t = self.boolean();
        self.constant(if v { 41 } else { 42 }, t, &[])
    }
    pub fn u32(&mut self, v: u32) -> Id {
        let t = self.uint();
        self.constant(op::Constant, t, &[v])
    }
    pub fn u64(&mut self, v: u64) -> Id {
        let t = self.long();
        self.constant(op::Constant, t, &[v as u32, (v >> 32) as u32])
    }
    pub fn f32(&mut self, v: f32) -> Id {
        let t = self.float();
        self.constant(op::Constant, t, &[v.to_bits()])
    }

    pub fn global(&mut self, class: u32, ty: Id) -> Id {
        let pointer = self.ty(op::TypePointer, &[class, ty]);
        let id = self.id();
        write(&mut self.globals, op::Variable, &[pointer, id, class]);
        self.interface.push(id);
        id
    }

    /// A table of words that nobody changes.
    pub fn table(&mut self, words: &[u32]) -> Id {
        let (uint, n) = (self.uint(), self.u32(words.len() as u32));
        let ty = self.ty(op::TypeArray, &[uint, n]);
        let words: Vec<Id> = words.iter().map(|&w| self.u32(w)).collect();
        let start = self.constant(op::ConstantComposite, ty, &words);
        let pointer = self.ty(op::TypePointer, &[class::PRIVATE, ty]);
        let id = self.id();
        write(&mut self.globals, op::Variable, &[pointer, id, class::PRIVATE, start]);
        self.interface.push(id);
        id
    }

    pub fn local(&mut self, ty: Id) -> Id {
        let pointer = self.ty(op::TypePointer, &[class::FUNCTION, ty]);
        let id = self.id();
        write(&mut self.locals, op::Variable, &[pointer, id, class::FUNCTION]);
        id
    }

    /// An instruction with a result.
    pub fn run(&mut self, op: u32, ty: Id, operands: &[u32]) -> Id {
        let id = self.id();
        write(&mut self.code, op, &[&[ty, id], operands].concat());
        id
    }

    /// An instruction without one.
    pub fn act(&mut self, op: u32, operands: &[u32]) {
        write(&mut self.code, op, operands);
    }

    /// The whole module. `model`: 0 vertex, 4 fragment, 5 compute.
    pub fn finish(mut self, model: u32) -> Vec<u32> {
        let (void, main, first, glsl) = (self.ty(op::TypeVoid, &[]), self.id(), self.id(), self.id());
        let kind = self.ty(op::TypeFunction, &[void]);
        // Set by the callers, which do not know it.
        for w in 0..self.modes.len() {
            if self.modes[w] == MAIN {
                self.modes[w] = main;
            }
        }
        let glsl_uses = |code: &mut Vec<u32>| {
            let mut at = 0;
            while at < code.len() {
                let (size, op) = ((code[at] >> 16) as usize, code[at] & 0xFFFF);
                if op == op::ExtInst {
                    code[at + 3] = glsl;
                }
                at += size;
            }
        };
        glsl_uses(&mut self.code);
        let mut out = vec![0x0723_0203, 0x0001_0500, 0, self.last + 1, 0];
        for c in &self.capabilities {
            write(&mut out, op::Capability, &[*c]);
        }
        if self.capabilities.contains(&5347) {
            write(&mut out, op::Extension, &text("SPV_KHR_physical_storage_buffer"));
        }
        if self.capabilities.contains(&5379) {
            write(&mut out, op::Extension, &text("SPV_EXT_demote_to_helper_invocation"));
        }
        write(&mut out, op::ExtInstImport, &[&[glsl][..], &text("GLSL.std.450")].concat());
        let addressing = if self.capabilities.contains(&5347) { 5348 } else { 0 };
        write(&mut out, op::MemoryModel, &[addressing, 1]);
        write(&mut out, op::EntryPoint, &[&[model, main][..], &text("main"), &self.interface].concat());
        out.extend(&self.modes);
        out.extend(&self.decorations);
        out.extend(&self.globals);
        write(&mut out, op::Function, &[void, main, 0, kind]);
        write(&mut out, op::Label, &[first]);
        out.extend(&self.locals);
        out.extend(&self.code);
        write(&mut out, op::Return, &[]);
        write(&mut out, op::FunctionEnd, &[]);
        out
    }
}

/// Stands for the entry point in [`Builder::mode`] until its number is known.
pub const MAIN: Id = u32::MAX;
