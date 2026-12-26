//! The code of a function, instruction by instruction.
//!
//! Numbers of fewer than 32 bits are kept in 32: integers without the bits above, `half` as `float`. Pointers to buffers
//! are 64-bit addresses. Each block is written once, inside the branch that leads to it or after the ones that do (see
//! [`crate::flow`]), so what it calculates is there for the blocks it dominates; only what several paths bring together
//! goes through variables.

use std::collections::{HashMap, HashSet};

use crate::flow::Flow;
use crate::module::{End, Function, Label, Module, Op, Origin, Type, TypeId, Value};
use crate::spirv::{Builder, Id, class, op};
use crate::translate::Dimension;
use crate::{Result, error};

#[derive(Debug, Clone, Copy)]
pub struct Texture {
    pub id: Id,
    pub ty: Id,
    pub dimension: Dimension,
    pub array: bool,
    pub samples: bool,
    pub integer: bool,
    pub written: bool,
}

#[derive(Debug, Clone, Copy)]
pub enum Reg {
    Id(Id),
    Texture(Texture),
    Sampler { id: Id, pixels: bool },
    Memory(Memory),
}

/// A place in memory that belongs to the shader: a variable or a table, kept as words.
#[derive(Debug, Clone, Copy)]
pub struct Memory {
    words: Id,
    class: u32,
    count: u32,
    /// Bytes from the start: what is calculated, if something is, and what is known.
    at: Option<Id>,
    fixed: u64,
}

/// Where something is read or written.
#[derive(Debug, Clone, Copy)]
enum Place {
    /// An address of the card, and bytes after it.
    Buffer(Id, u64),
    Own(Memory),
}

impl Place {
    fn plus(self, by: u64) -> Self {
        match self {
            Self::Buffer(at, fixed) => Self::Buffer(at, fixed.wrapping_add(by)),
            Self::Own(m) => Self::Own(Memory { fixed: m.fixed.wrapping_add(by), ..m }),
        }
    }
}

/// Functions inside others; no real shader comes near.
const MAX_CALLS: usize = 16;
/// A shader that grows beyond this many words is refused.
const MAX_WORDS: usize = 4 << 20;
/// Branches inside others.
const MAX_NESTED: usize = 3000;
/// Bytes of a variable or a table.
const MAX_OWN: u64 = 64 << 10;

pub struct Emitter<'a> {
    m: &'a Module,
    pub b: Builder,
    /// Samplers written in the shader, by the number of their value.
    pub samplers: HashMap<Value, Reg>,
    /// Outside fragment functions there are no derivatives: textures are read at a given level.
    pub sampled_level: bool,
    /// Tables written in the shader, by the number of their value.
    tables: HashMap<Value, Memory>,
    depth: usize,
}

/// A function that is being written.
struct Frame<'a> {
    f: &'a Function,
    flow: Flow,
    arguments: Vec<Reg>,
    /// Variables of the values that leave their block.
    variables: HashMap<Value, Id>,
    /// Values that exist where the code is being written.
    known: HashMap<Value, Reg>,
    /// The same in the order they came, to forget them at the end of a branch.
    came: Vec<Value>,
    /// For placed blocks, whether a branch asked for them; for the heads of loops, whether they go around again.
    asked: HashMap<Label, Id>,
    /// Places in variables that are known without calculating anything: good anywhere.
    own: HashMap<Value, Memory>,
    result: Option<(Id, Id)>,
    /// Branches inside others.
    nested: usize,
}

impl Frame<'_> {
    fn know(&mut self, v: Value, r: Reg) {
        self.known.insert(v, r);
        self.came.push(v);
    }
    /// Values that came after `start` were made in a branch that is over.
    fn forget(&mut self, start: usize) {
        for v in self.came.drain(start..) {
            self.known.remove(&v);
        }
    }
}

/// How to read two halves of a word.
const GLSL_UNPACK_HALF: u32 = 62;
const GLSL_PACK_HALF: u32 = 58;

impl<'a> Emitter<'a> {
    pub fn new(m: &'a Module) -> Self {
        Self { m, b: Builder::default(), samplers: HashMap::new(), tables: HashMap::new(), sampled_level: false, depth: 0 }
    }

    // ---- types -------------------------------------------------------------------------------------------------------

    pub fn reg_type(&mut self, ty: TypeId) -> Result<Id> {
        Ok(match self.m.ty(ty).clone() {
            Type::Float(_) => self.b.float(),
            Type::Int(1) => self.b.boolean(),
            Type::Int(2..=32) => self.b.uint(),
            Type::Int(33..=64) | Type::Pointer(_) => self.b.long(),
            Type::Vector(n @ 1..=4, e) => {
                let e = self.reg_type(e)?;
                self.b.vector(e, n)
            }
            Type::Array(n @ 1..=4096, e) => {
                let (e, n) = (self.reg_type(e)?, self.b.u32(n as u32));
                self.b.ty(op::TypeArray, &[e, n])
            }
            Type::Struct { fields, .. } if !fields.is_empty() => {
                let fields = fields.iter().map(|&f| self.reg_type(f)).collect::<Result<Vec<_>>>()?;
                self.b.ty(op::TypeStruct, &fields)
            }
            t => return Err(error!("type {t:?} not supported")),
        })
    }

    fn scalar(&self, ty: TypeId) -> &'a Type {
        match self.m.ty(ty) {
            Type::Vector(_, e) => self.m.ty(*e),
            t => t,
        }
    }

    pub fn is_integer(&self, ty: TypeId) -> bool {
        matches!(self.scalar(ty), Type::Int(_))
    }

    /// Elements of a vector; 1 for the rest.
    pub fn width(&self, ty: TypeId) -> u32 {
        match self.m.ty(ty) {
            Type::Vector(n, _) => *n,
            _ => 1,
        }
    }

    fn like(&mut self, of: Id, ty: TypeId) -> Id {
        let n = self.width(ty);
        self.b.vector(of, n)
    }

    /// Size and alignment in memory.
    fn layout(&self, ty: TypeId) -> Result<(u64, u64)> {
        Ok(match self.m.ty(ty) {
            Type::Float(bits) | Type::Int(bits @ (8 | 16 | 32 | 64)) => (u64::from(*bits) / 8, u64::from(*bits) / 8),
            Type::Int(1) => (1, 1),
            Type::Pointer(_) => (8, 8),
            Type::Vector(n, e) => {
                let size = (self.layout(*e)?.0 * u64::from(*n)).next_power_of_two();
                (size, size)
            }
            Type::Array(n, e) => {
                let (size, align) = self.layout(*e)?;
                (size.checked_mul(*n).ok_or_else(|| error!("array too large"))?, align)
            }
            Type::Struct { fields, packed } => {
                let (mut at, mut align) = (0u64, 1);
                for &f in fields {
                    let (size, a) = self.layout(f)?;
                    let a = if *packed { 1 } else { a };
                    at = at.next_multiple_of(a).checked_add(size).ok_or_else(|| error!("structure too large"))?;
                    align = align.max(a);
                }
                (at.next_multiple_of(align), align)
            }
            t => return Err(error!("type {t:?} in memory")),
        })
    }

    fn field_offset(&self, fields: &[TypeId], packed: bool, index: usize) -> Result<u64> {
        let mut at = 0u64;
        for (i, &f) in fields.iter().enumerate().take(index + 1) {
            let (size, align) = self.layout(f)?;
            at = if packed { at } else { at.next_multiple_of(align) };
            if i == index {
                return Ok(at);
            }
            at = at.checked_add(size).ok_or_else(|| error!("structure too large"))?;
        }
        Err(error!("no field {index}"))
    }

    pub fn image_type(&mut self, dimension: Dimension, array: bool, samples: bool, integer: bool, written: bool) -> Id {
        let of = if integer { self.b.uint() } else { self.b.float() };
        let dim = match dimension {
            Dimension::D1 => {
                self.b.capability(if written { 44 } else { 43 });
                0
            }
            Dimension::D2 => 1,
            Dimension::D3 => 2,
            Dimension::Cube => {
                if array {
                    self.b.capability(45);
                }
                3
            }
        };
        if written {
            self.b.capability(56); // written without saying the format
        }
        self.b.ty(op::TypeImage, &[of, dim, 0, u32::from(array), u32::from(samples), if written { 2 } else { 1 }, 0])
    }

    // ---- constants ---------------------------------------------------------------------------------------------------

    pub fn zero(&mut self, ty: TypeId) -> Result<Id> {
        let t = self.reg_type(ty)?;
        Ok(self.b.constant(op::ConstantNull, t, &[]))
    }

    fn bits(&mut self, ty: TypeId, v: u64) -> Result<Id> {
        Ok(match self.m.ty(ty) {
            Type::Float(16) => self.b.f32(half(v as u16)),
            Type::Float(32) => self.b.f32(f32::from_bits(v as u32)),
            Type::Float(_) => self.b.f32(f64::from_bits(v) as f32),
            Type::Int(1) => {
                let t = self.b.boolean();
                self.b.constant(if v & 1 != 0 { op::ConstantTrue } else { op::ConstantFalse }, t, &[])
            }
            Type::Int(2..=32) => self.b.u32(v as u32),
            Type::Int(_) | Type::Pointer(_) => self.b.u64(v),
            t => return Err(error!("constant of type {t:?}")),
        })
    }

    fn constant(&mut self, f: &Function, ty: TypeId, origin: &Origin, depth: u32) -> Result<Id> {
        let element = |i: usize| match self.m.ty(ty) {
            Type::Vector(_, e) | Type::Array(_, e) => Ok(*e),
            Type::Struct { fields, .. } => fields.get(i).copied().ok_or_else(|| error!("constant with too many parts")),
            _ => Err(error!("constant with parts")),
        };
        let parts = match origin {
            Origin::Undefined | Origin::Zero => return self.zero(ty),
            Origin::Bits(v) => return self.bits(ty, *v),
            Origin::Data(d) => {
                let e = element(0)?;
                d.iter().map(|&v| self.bits(e, v)).collect::<Result<Vec<_>>>()?
            }
            Origin::Parts(parts) if depth < 8 => {
                let mut ids = Vec::new();
                for (i, &p) in parts.iter().enumerate() {
                    let of = element(i)?;
                    let info = self.m.value(f, p)?;
                    ids.push(self.constant(f, of, &info.origin, depth + 1)?);
                }
                ids
            }
            o => return Err(error!("constant {o:?} not supported")),
        };
        let t = self.reg_type(ty)?;
        if matches!(self.m.ty(ty), Type::Vector(1, _)) {
            return parts.first().copied().ok_or_else(|| error!("empty vector"));
        }
        Ok(self.b.constant(op::ConstantComposite, t, &parts))
    }

    /// The samplers written in the shader, and their bits.
    pub fn fixed_samplers(&self) -> Vec<(Value, u64)> {
        let globals = self.m.values.iter().enumerate();
        globals
            .filter_map(|(v, info)| {
                let Origin::Global { start: Some(start) } = info.origin else { return None };
                let start = self.m.values.get(start)?;
                match (self.m.ty(start.ty), &start.origin) {
                    (Type::Int(64), Origin::Bits(b)) => Some((v, *b)),
                    _ => None,
                }
            })
            .collect()
    }

    // ---- functions ---------------------------------------------------------------------------------------------------

    /// Writes function `index` in place. Returns its result and the type of it.
    pub fn function(&mut self, index: usize, arguments: Vec<Reg>) -> Result<Option<(Id, TypeId)>> {
        let m = self.m;
        let f = m.functions.get(index).ok_or_else(|| error!("no function {index}"))?;
        if f.blocks.is_empty() {
            return Err(error!("function {} not supported", f.name));
        }
        if self.depth == MAX_CALLS {
            return Err(error!("function that calls itself"));
        }
        self.depth += 1;
        let Type::Function { result, .. } = *m.ty(f.ty) else { return Err(error!("function without a type")) };
        let flow = Flow::new(&f.blocks);
        let mut frame = Frame {
            f,
            arguments,
            variables: HashMap::new(),
            known: HashMap::new(),
            result: None,
            came: Vec::new(),
            asked: HashMap::new(),
            own: HashMap::new(),
            nested: 0,
            flow,
        };
        if *m.ty(result) != Type::Void {
            let t = self.reg_type(result)?;
            frame.result = Some((self.b.local(t), t));
        }
        self.make_variables(&mut frame)?;
        if frame.flow.tangled {
            self.machine(&mut frame)?;
        } else {
            self.region(&mut frame, 0)?;
        }
        self.depth -= 1;
        Ok(frame.result.map(|(variable, t)| (self.b.run(op::Load, t, &[variable]), result)))
    }

    /// Finds the values used outside the block that makes them.
    fn make_variables(&mut self, frame: &mut Frame) -> Result<()> {
        let f = frame.f;
        let base = self.m.values.len() + self.arity(f);
        let mut home = HashMap::new();
        for (l, b) in f.blocks.iter().enumerate() {
            for i in &b.code {
                if let Some(r) = i.result {
                    home.insert(r, l);
                }
            }
        }
        let mut shared = HashSet::new();
        for (l, b) in f.blocks.iter().enumerate() {
            for i in &b.code {
                if let Op::Phi(_) = i.op {
                    shared.extend(i.result);
                } else {
                    shared.extend(operands(&i.op).into_iter().filter(|v| *v >= base && home.get(v).is_some_and(|h| *h != l)));
                }
            }
            let end = match &b.end {
                End::Return(v) => *v,
                End::Branch(v, ..) | End::Switch(v, ..) => Some(*v),
                _ => None,
            };
            shared.extend(end.filter(|v| home.get(v).is_some_and(|h| *h != l)));
        }
        // What an edge brings to a phi is read at the end of another block.
        for b in &f.blocks {
            for i in &b.code {
                if let Op::Phi(from) = &i.op {
                    shared.extend(from.iter().filter(|(v, l)| home.get(v).is_some_and(|h| h != l)).map(|x| x.0));
                }
            }
        }
        let brought = |v: &Value| home.get(v).is_some_and(|&l| f.blocks[l].code.iter().any(|i| i.result == Some(*v) && matches!(i.op, Op::Phi(_))));
        let mut shared: Vec<_> = shared.into_iter().filter(|v| frame.flow.tangled || brought(v)).collect();
        shared.sort_unstable();
        for v in shared {
            let t = self.reg_type(self.m.value(f, v)?.ty)?;
            frame.variables.insert(v, self.b.local(t));
        }
        Ok(())
    }

    fn arity(&self, f: &Function) -> usize {
        match self.m.ty(f.ty) {
            Type::Function { arguments, .. } => arguments.len(),
            _ => 0,
        }
    }

    /// Writes block `at` and all it dominates.
    fn region(&mut self, frame: &mut Frame, at: Label) -> Result<()> {
        frame.nested += 1;
        if frame.nested > MAX_NESTED {
            return Err(error!("too many branches inside others"));
        }
        let f = frame.f;
        let boolean = self.b.boolean();
        let no = self.b.bit(false);
        let (inner, after) = (std::mem::take(&mut frame.flow.placed[at]), std::mem::take(&mut frame.flow.after[at]));
        let again = if frame.flow.heads[at] {
            let [head, body, turn, end] = [0; 4].map(|_| self.b.id());
            self.b.act(op::Branch, &[head]);
            self.b.act(op::Label, &[head]);
            self.b.act(op::LoopMerge, &[end, turn, 0]);
            self.b.act(op::Branch, &[body]);
            self.b.act(op::Label, &[body]);
            let more = self.b.local(boolean);
            self.b.act(op::Store, &[more, no]);
            frame.asked.insert(at, more);
            Some((head, turn, end, more))
        } else {
            None
        };
        for &p in inner.iter().chain(&after) {
            if frame.flow.guarded[p] {
                let asked = self.b.local(boolean);
                self.b.act(op::Store, &[asked, no]);
                frame.asked.insert(p, asked);
            }
        }
        // A head that is placed too has two meanings of `asked`; its own came last, and nothing before asks any more.
        self.block(frame, at)?;
        match &f.blocks[at].end {
            End::Return(_) | End::Unreachable => self.leave(frame, at)?,
            End::Jump(to) => self.go(frame, at, *to)?,
            End::Branch(_, yes, no) if yes == no => self.go(frame, at, *yes)?,
            End::Branch(on, yes, no) => {
                let on = self.id(frame, *on)?;
                let (a, b, end) = (self.b.id(), self.b.id(), self.b.id());
                self.b.act(op::SelectionMerge, &[end, 0]);
                self.b.act(op::BranchConditional, &[on, a, b]);
                for (label, to) in [(a, *yes), (b, *no)] {
                    self.side(frame, at, label, to, end)?;
                }
                self.b.act(op::Label, &[end]);
            }
            End::Switch(on, rest, cases) => {
                let on = self.id(frame, *on)?;
                let end = self.b.id();
                let targets: std::collections::BTreeSet<Label> = f.blocks[at].end.targets().into_iter().collect();
                let labels: HashMap<Label, Id> = targets.iter().map(|&t| (t, self.b.id())).collect();
                let mut words = vec![on, labels[rest]];
                words.extend(cases.iter().flat_map(|(v, l)| [*v as u32, labels[l]]));
                self.b.act(op::SelectionMerge, &[end, 0]);
                self.b.act(op::Switch, &words);
                for to in targets {
                    self.side(frame, at, labels[&to], to, end)?;
                }
                self.b.act(op::Label, &[end]);
            }
        }
        self.place(frame, &inner)?;
        if let Some((head, turn, end, more)) = again {
            self.b.act(op::Branch, &[turn]);
            self.b.act(op::Label, &[turn]);
            let more = self.b.run(op::Load, boolean, &[more]);
            self.b.act(op::BranchConditional, &[more, head, end]);
            self.b.act(op::Label, &[end]);
        }
        self.place(frame, &after)?;
        frame.nested -= 1;
        Ok(())
    }

    /// Writes the placed blocks of one that was just written.
    fn place(&mut self, frame: &mut Frame, all: &[Label]) -> Result<()> {
        for &p in all {
            let start = frame.came.len();
            if frame.flow.guarded[p] {
                let boolean = self.b.boolean();
                let (yes, end) = (self.b.id(), self.b.id());
                let asked = self.b.run(op::Load, boolean, &[frame.asked[&p]]);
                self.b.act(op::SelectionMerge, &[end, 0]);
                self.b.act(op::BranchConditional, &[asked, yes, end]);
                self.b.act(op::Label, &[yes]);
                self.region(frame, p)?;
                self.b.act(op::Branch, &[end]);
                self.b.act(op::Label, &[end]);
            } else {
                self.region(frame, p)?;
            }
            frame.forget(start);
        }
        Ok(())
    }

    /// Follows the edge between two blocks: writes the second one, or asks for it.
    fn go(&mut self, frame: &mut Frame, from: Label, to: Label) -> Result<()> {
        self.edge(frame, from, to)?;
        if frame.flow.inside[to] && !frame.flow.goes_back(from, to) {
            return self.region(frame, to);
        }
        if frame.flow.guarded[to] || frame.flow.goes_back(from, to) {
            let yes = self.b.bit(true);
            self.b.act(op::Store, &[frame.asked[&to], yes]);
        }
        Ok(())
    }

    /// One side of a branch.
    fn side(&mut self, frame: &mut Frame, from: Label, label: Id, to: Label, end: Id) -> Result<()> {
        let start = frame.came.len();
        self.b.act(op::Label, &[label]);
        self.go(frame, from, to)?;
        self.b.act(op::Branch, &[end]);
        frame.forget(start);
        Ok(())
    }

    /// A loop that runs one block each time, the one a variable names.
    fn machine(&mut self, frame: &mut Frame) -> Result<()> {
        let f = frame.f;
        let uint = self.b.uint();
        let state = self.b.local(uint);
        let exit = f.blocks.len();
        let [head, body, done, again, end] = [0; 5].map(|_| self.b.id());
        let zero = self.b.u32(0);
        self.b.act(op::Store, &[state, zero]);
        self.b.act(op::Branch, &[head]);
        self.b.act(op::Label, &[head]);
        self.b.act(op::LoopMerge, &[end, again, 0]);
        self.b.act(op::Branch, &[body]);
        self.b.act(op::Label, &[body]);
        let now = self.b.run(op::Load, uint, &[state]);
        let labels: Vec<Id> = f.blocks.iter().map(|_| self.b.id()).collect();
        self.b.act(op::SelectionMerge, &[done, 0]);
        let cases = labels.iter().enumerate().flat_map(|(i, &l)| [i as u32, l]);
        let words: Vec<u32> = [now, done].into_iter().chain(cases).collect();
        self.b.act(op::Switch, &words);
        for (at, block) in f.blocks.iter().enumerate() {
            self.b.act(op::Label, &[labels[at]]);
            frame.known.clear();
            self.block(frame, at)?;
            let next = match &block.end {
                End::Return(_) | End::Unreachable => {
                    self.leave(frame, at)?;
                    self.b.u32(exit as u32)
                }
                End::Jump(to) => {
                    self.edge(frame, at, *to)?;
                    self.b.u32(*to as u32)
                }
                End::Branch(on, yes, no) => {
                    let on = self.id(frame, *on)?;
                    self.choice(frame, at, &[(on, *yes)], *no)?
                }
                End::Switch(on, rest, cases) => {
                    let on = self.id(frame, *on)?;
                    let boolean = self.b.boolean();
                    let mut tests = Vec::new();
                    for (v, to) in cases {
                        let v = self.b.u32(*v as u32);
                        tests.push((self.b.run(170, boolean, &[on, v]), *to));
                    }
                    self.choice(frame, at, &tests, *rest)?
                }
            };
            self.b.act(op::Store, &[state, next]);
            self.b.act(op::Branch, &[done]);
        }
        self.b.act(op::Label, &[done]);
        self.b.act(op::Branch, &[again]);
        self.b.act(op::Label, &[again]);
        let boolean = self.b.boolean();
        let now = self.b.run(op::Load, uint, &[state]);
        let last = self.b.u32(exit as u32);
        let over = self.b.run(170, boolean, &[now, last]);
        self.b.act(op::BranchConditional, &[over, end, head]);
        self.b.act(op::Label, &[end]);
        frame.known.clear();
        Ok(())
    }

    /// The next state: the target of the first test that holds, or `rest`. Brings what each edge brings.
    fn choice(&mut self, frame: &mut Frame, at: Label, tests: &[(Id, Label)], rest: Label) -> Result<Id> {
        let uint = self.b.uint();
        let mut next = self.b.u32(rest as u32);
        for &(test, to) in tests.iter().rev() {
            let to = self.b.u32(to as u32);
            next = self.b.run(op::Select, uint, &[test, to, next]);
        }
        let targets = frame.f.blocks[at].end.targets();
        for to in targets {
            if !self.has_phi(frame, to) {
                continue;
            }
            let (yes, end) = (self.b.id(), self.b.id());
            let (boolean, to_id) = (self.b.boolean(), self.b.u32(to as u32));
            let test = self.b.run(170, boolean, &[next, to_id]);
            self.b.act(op::SelectionMerge, &[end, 0]);
            self.b.act(op::BranchConditional, &[test, yes, end]);
            self.b.act(op::Label, &[yes]);
            // Values read inside are not known outside.
            let known = frame.known.clone();
            self.edge(frame, at, to)?;
            frame.known = known;
            self.b.act(op::Branch, &[end]);
            self.b.act(op::Label, &[end]);
        }
        Ok(next)
    }

    fn has_phi(&self, frame: &Frame, to: Label) -> bool {
        frame.f.blocks.get(to).and_then(|b| b.code.first()).is_some_and(|i| matches!(i.op, Op::Phi(_)))
    }

    /// Gives the phis of `to` their values when it is reached from `from`.
    fn edge(&mut self, frame: &mut Frame, from: Label, to: Label) -> Result<()> {
        let Some(block) = frame.f.blocks.get(to) else { return Ok(()) };
        // All are read before any is written: they may exchange values.
        let mut moves = Vec::new();
        for i in &block.code {
            let (Op::Phi(sources), Some(r)) = (&i.op, i.result) else { break };
            if let Some((v, _)) = sources.iter().find(|s| s.1 == from) {
                moves.push((frame.variables[&r], self.id(frame, *v)?));
            }
        }
        for (variable, v) in moves {
            self.b.act(op::Store, &[variable, v]);
        }
        Ok(())
    }

    fn leave(&mut self, frame: &mut Frame, at: Label) -> Result<()> {
        if let (End::Return(Some(v)), Some((variable, _))) = (&frame.f.blocks[at].end, frame.result) {
            let v = self.id(frame, *v)?;
            self.b.act(op::Store, &[variable, v]);
        }
        Ok(())
    }

    fn block(&mut self, frame: &mut Frame, at: Label) -> Result<()> {
        let f = frame.f;
        for i in &f.blocks[at].code {
            if self.b.code.len() > MAX_WORDS {
                return Err(error!("shader too large"));
            }
            if let (Op::Phi(_), Some(r)) = (&i.op, i.result) {
                // The variable changes later, so what it has now is read here.
                self.reg(frame, r)?;
                continue;
            }
            let reg = self.instruction(frame, &i.op, i.result)?;
            if let (Some(r), Some(reg)) = (i.result, reg) {
                if let Reg::Memory(m) = reg {
                    if m.at.is_none() {
                        frame.own.insert(r, m);
                    } else if frame.variables.contains_key(&r) {
                        return Err(error!("place in a variable that several paths use"));
                    }
                }
                frame.know(r, reg);
                if let (Some(&variable), Reg::Id(id)) = (frame.variables.get(&r), reg) {
                    self.b.act(op::Store, &[variable, id]);
                }
            }
        }
        Ok(())
    }

    // ---- values ------------------------------------------------------------------------------------------------------

    fn reg(&mut self, frame: &mut Frame, v: Value) -> Result<Reg> {
        if let Some(r) = frame.known.get(&v).or_else(|| self.samplers.get(&v)) {
            return Ok(*r);
        }
        if let Some(m) = frame.own.get(&v).or_else(|| self.tables.get(&v)) {
            return Ok(Reg::Memory(*m));
        }
        if let Origin::Same(other) = self.m.value(frame.f, v)?.origin {
            // Constants are numbered before what they are made of, so this could go around for ever.
            let end = |o: &Origin| !matches!(o, Origin::Same(_));
            return if end(&self.m.value(frame.f, other)?.origin) { self.reg(frame, other) } else { Err(error!("constant of itself")) };
        }
        if let Some(r) = v.checked_sub(self.m.values.len()).and_then(|i| frame.arguments.get(i)) {
            return Ok(*r);
        }
        let (m, f) = (self.m, frame.f);
        let info = m.value(f, v)?;
        let id = if let Some(&variable) = frame.variables.get(&v) {
            let t = self.reg_type(info.ty)?;
            self.b.run(op::Load, t, &[variable])
        } else {
            match &info.origin {
                Origin::Global { start: Some(start) } => return self.table(v, *start).map(Reg::Memory),
                Origin::Run => return Err(error!("value {v} used before it exists")),
                o => return Ok(Reg::Id(self.constant(f, info.ty, o, 0)?)),
            }
        };
        frame.know(v, Reg::Id(id));
        Ok(Reg::Id(id))
    }

    fn id(&mut self, frame: &mut Frame, v: Value) -> Result<Id> {
        match self.reg(frame, v)? {
            Reg::Id(id) => Ok(id),
            _ => Err(error!("a texture or a sampler used as a number")),
        }
    }

    fn type_of(&self, frame: &Frame, v: Value) -> Result<TypeId> {
        Ok(self.m.value(frame.f, v)?.ty)
    }

    /// A constant the size of `ty`, the same in every element.
    fn splat(&mut self, ty: TypeId, one: Id) -> Id {
        let n = self.width(ty);
        if n == 1 {
            return one;
        }
        let of = if self.is_integer(ty) { self.b.uint() } else { self.b.float() };
        let t = self.b.vector(of, n);
        self.b.constant(op::ConstantComposite, t, &vec![one; n as usize])
    }

    /// Takes away the bits that an integer of fewer than 32 does not have.
    fn cut(&mut self, ty: TypeId, v: Id) -> Result<Id> {
        let Type::Int(bits @ 2..=31) = *self.scalar(ty) else { return Ok(v) };
        let mask = self.b.u32((1 << bits) - 1);
        let (mask, t) = (self.splat(ty, mask), self.reg_type(ty)?);
        Ok(self.b.run(op::BitwiseAnd, t, &[v, mask]))
    }

    /// The same integer with its sign in all 32 bits.
    fn signed(&mut self, ty: TypeId, v: Id) -> Result<Id> {
        let Type::Int(bits @ 2..=31) = *self.scalar(ty) else { return Ok(v) };
        let by = self.b.u32(32 - bits);
        let (by, t) = (self.splat(ty, by), self.reg_type(ty)?);
        let up = self.b.run(op::ShiftLeftLogical, t, &[v, by]);
        Ok(self.b.run(op::ShiftRightArithmetic, t, &[up, by]))
    }

    fn glsl(&mut self, n: u32, t: Id, operands: &[Id]) -> Id {
        self.b.run(op::ExtInst, t, &[&[0, n], operands].concat())
    }

    // ---- instructions ------------------------------------------------------------------------------------------------

    fn instruction(&mut self, frame: &mut Frame, op: &Op, result: Option<Value>) -> Result<Option<Reg>> {
        let ty = match result {
            Some(r) => self.type_of(frame, r)?,
            None => usize::MAX,
        };
        let id = match op {
            Op::Phi(_) => return Ok(None),
            Op::Binary(code, a, b) => {
                let (x, y) = (self.id(frame, *a)?, self.id(frame, *b)?);
                self.binary(*code, ty, x, y)?
            }
            Op::Cast(code, a) => {
                let from = self.type_of(frame, *a)?;
                if *code == 12 || matches!((self.m.ty(from), self.m.ty(ty)), (Type::Pointer(_), Type::Pointer(_))) {
                    return self.reg(frame, *a).map(Some);
                }
                let a = self.id(frame, *a)?;
                self.cast(*code, from, ty, a)?
            }
            Op::Negate(a) => {
                let (a, t) = (self.id(frame, *a)?, self.reg_type(ty)?);
                self.b.run(op::FNegate, t, &[a])
            }
            Op::Freeze(a) => return self.reg(frame, *a).map(Some),
            Op::Extract(a, i) => {
                let (v, t) = (self.id(frame, *a)?, self.reg_type(ty)?);
                let from = self.type_of(frame, *a)?;
                match self.m.integer(frame.f, *i) {
                    _ if self.width(from) == 1 => v,
                    Some(i) if i < u64::from(self.width(from)) => self.b.run(op::CompositeExtract, t, &[v, i as u32]),
                    Some(_) => self.zero(ty)?,
                    None => {
                        let i = self.id(frame, *i)?;
                        self.b.run(op::VectorExtractDynamic, t, &[v, i])
                    }
                }
            }
            Op::Insert(a, part, i) => {
                let (v, part, t) = (self.id(frame, *a)?, self.id(frame, *part)?, self.reg_type(ty)?);
                match self.m.integer(frame.f, *i) {
                    _ if self.width(ty) == 1 => part,
                    Some(i) if i < u64::from(self.width(ty)) => self.b.run(op::CompositeInsert, t, &[part, v, i as u32]),
                    Some(_) => v,
                    None => {
                        let i = self.id(frame, *i)?;
                        self.b.run(op::VectorInsertDynamic, t, &[v, part, i])
                    }
                }
            }
            Op::Shuffle(a, b, mask) => self.shuffle(frame, ty, *a, *b, *mask)?,
            Op::Select(c, a, b) => {
                let truth = self.type_of(frame, *c)?;
                let (mut c, a, b, t) = (self.id(frame, *c)?, self.id(frame, *a)?, self.id(frame, *b)?, self.reg_type(ty)?);
                let n = self.width(ty);
                if n > 1 && self.width(truth) == 1 {
                    let boolean = self.b.boolean();
                    let many = self.b.vector(boolean, n);
                    c = self.b.run(op::CompositeConstruct, many, &vec![c; n as usize]);
                }
                self.b.run(op::Select, t, &[c, a, b])
            }
            Op::Compare(code, a, b) => {
                let of = self.type_of(frame, *a)?;
                let (x, y, t) = (self.id(frame, *a)?, self.id(frame, *b)?, self.reg_type(ty)?);
                self.compare(*code, of, t, x, y)?
            }
            Op::Address(step, start, indices) => return self.address(frame, *step, *start, indices).map(Some),
            Op::Load(from) => {
                let at = self.memory(frame, *from)?;
                self.load(ty, at)?
            }
            Op::Store(to, v) => {
                let of = self.type_of(frame, *v)?;
                let (to, v) = (self.memory(frame, *to)?, self.id(frame, *v)?);
                self.store(of, to, v)?;
                return Ok(None);
            }
            Op::Field(a, path) => {
                let (v, t) = (self.id(frame, *a)?, self.reg_type(ty)?);
                self.b.run(op::CompositeExtract, t, &[&[v][..], path].concat())
            }
            Op::SetField(a, part, path) => {
                let (v, part, t) = (self.id(frame, *a)?, self.id(frame, *part)?, self.reg_type(ty)?);
                self.b.run(op::CompositeInsert, t, &[&[part, v][..], path].concat())
            }
            Op::Local(of) => {
                let size = self.layout(*of)?.0;
                if size > MAX_OWN {
                    return Err(error!("variable of {size} bytes"));
                }
                let count = (size.div_ceil(4) as u32).max(1);
                let (uint, n) = (self.b.uint(), self.b.u32(count));
                let ty = self.b.ty(op::TypeArray, &[uint, n]);
                let words = self.b.local(ty);
                return Ok(Some(Reg::Memory(Memory { words, class: class::FUNCTION, count, at: None, fixed: 0 })));
            }
            Op::Call(callee, arguments) => return self.call(frame, *callee, arguments, result.map(|_| ty)),
        };
        Ok(Some(Reg::Id(id)))
    }

    fn binary(&mut self, code: u32, ty: TypeId, a: Id, b: Id) -> Result<Id> {
        let t = self.reg_type(ty)?;
        let which = |list: &[u32]| list.get(code as usize).copied().filter(|&o| o != 0).ok_or_else(|| error!("operation {code}"));
        match self.scalar(ty) {
            Type::Float(_) => {
                let o = which(&[op::FAdd, op::FSub, op::FMul, 0, op::FDiv, 0, op::FRem])?;
                Ok(self.b.run(o, t, &[a, b]))
            }
            Type::Int(1) => {
                let xor = op::LogicalNotEqual;
                let o = which(&[xor, xor, op::LogicalAnd, 0, 0, 0, 0, 0, 0, 0, op::LogicalAnd, op::LogicalOr, xor])?;
                Ok(self.b.run(o, t, &[a, b]))
            }
            Type::Int(_) => {
                let o = which(&[
                    op::IAdd, op::ISub, op::IMul, op::UDiv, op::SDiv, op::UMod, op::SRem, op::ShiftLeftLogical,
                    op::ShiftRightLogical, op::ShiftRightArithmetic, op::BitwiseAnd, op::BitwiseOr, op::BitwiseXor,
                ])?;
                let (a, b) = match code {
                    4 | 6 => (self.signed(ty, a)?, self.signed(ty, b)?),
                    9 => (self.signed(ty, a)?, b),
                    _ => (a, b),
                };
                let r = self.b.run(o, t, &[a, b]);
                if matches!(code, 0..=2 | 4 | 6 | 7 | 9) { self.cut(ty, r) } else { Ok(r) }
            }
            t => Err(error!("operation {code} with {t:?}")),
        }
    }

    fn cast(&mut self, code: u32, from: TypeId, to: TypeId, a: Id) -> Result<Id> {
        let t = self.reg_type(to)?;
        let (source, target) = (self.scalar(from).clone(), self.scalar(to).clone());
        let bits = |t: &Type| match t {
            Type::Int(n) | Type::Float(n) => *n,
            _ => 64,
        };
        let long = |n: u32| n > 32;
        Ok(match code {
            // Less bits, more bits, more bits with the sign.
            0..=2 => {
                let (had, wants) = (bits(&source), bits(&target));
                if had == 1 {
                    let (yes, no) = match (code, wants > 32) {
                        (2, false) => (self.b.u32(u32::MAX), self.b.u32(0)),
                        (_, false) => (self.b.u32(1), self.b.u32(0)),
                        (2, true) => (self.b.u64(u64::MAX), self.b.u64(0)),
                        _ => (self.b.u64(1), self.b.u64(0)),
                    };
                    let (yes, no) = (self.repeat(to, yes, t), self.repeat(to, no, t));
                    let r = self.b.run(op::Select, t, &[a, yes, no]);
                    return self.cut(to, r);
                }
                let a = if code == 2 { self.signed(from, a)? } else { a };
                let same = if long(had) == long(wants) {
                    a
                } else {
                    let uint = self.b.uint();
                    let wide = if wants == 1 { self.like(uint, to) } else { t };
                    self.b.run(if code == 2 { op::SConvert } else { op::UConvert }, wide, &[a])
                };
                if wants == 1 {
                    let uint = self.b.uint();
                    let (one, zero) = (self.b.u32(1), self.b.u32(0));
                    let whole = self.like(uint, to);
                    let (one, zero) = (self.repeat(to, one, whole), self.repeat(to, zero, whole));
                    let low = self.b.run(op::BitwiseAnd, whole, &[same, one]);
                    return Ok(self.b.run(op::INotEqual, t, &[low, zero]));
                }
                self.cut(to, same)?
            }
            3 => {
                let r = self.b.run(op::ConvertFToU, t, &[a]);
                self.cut(to, r)?
            }
            4 => {
                let r = self.b.run(op::ConvertFToS, t, &[a]);
                self.cut(to, r)?
            }
            5 | 6 if bits(&source) == 1 => {
                let (one, zero) = (self.b.f32(if code == 6 { -1.0 } else { 1.0 }), self.b.f32(0.0));
                let (one, zero) = (self.repeat(to, one, t), self.repeat(to, zero, t));
                self.b.run(op::Select, t, &[a, one, zero])
            }
            5 => self.b.run(op::ConvertUToF, t, &[a]),
            6 => {
                let a = self.signed(from, a)?;
                self.b.run(op::ConvertSToF, t, &[a])
            }
            7..=10 => a,
            11 => match (&source, &target) {
                _ if self.m.ty(from) == self.m.ty(to) => a,
                (Type::Float(32), Type::Int(32)) | (Type::Int(32), Type::Float(32)) if self.width(from) == self.width(to) => {
                    self.b.run(op::Bitcast, t, &[a])
                }
                _ => {
                    let words = self.words_of(from, a)?;
                    self.from_words(to, &words)?
                }
            },
            _ => return Err(error!("conversion {code}")),
        })
    }

    /// Bits of each element, and how many there are.
    fn elements(&self, ty: TypeId) -> Result<(TypeId, u32, u32)> {
        let e = match self.m.ty(ty) {
            Type::Vector(_, e) => *e,
            _ => ty,
        };
        match self.m.ty(e) {
            Type::Float(bits @ (16 | 32)) | Type::Int(bits @ (8 | 16 | 32 | 64)) => Ok((e, *bits, self.width(ty))),
            t => Err(error!("the bits of {t:?}")),
        }
    }

    /// A number or a vector as it would be in memory.
    fn words_of(&mut self, ty: TypeId, v: Id) -> Result<Vec<Id>> {
        let (e, bits, n) = self.elements(ty)?;
        let (t, uint) = (self.reg_type(e)?, self.b.uint());
        let mut words: Vec<Id> = Vec::new();
        for i in 0..n {
            let one = if n == 1 { v } else { self.b.run(op::CompositeExtract, t, &[v, i]) };
            let raw = match self.m.ty(e) {
                Type::Float(32) => self.b.run(op::Bitcast, uint, &[one]),
                Type::Float(_) => self.pack_half(one),
                Type::Int(64) => {
                    let two = self.b.vector(uint, 2);
                    let pair = self.b.run(op::Bitcast, two, &[one]);
                    words.extend([0, 1].map(|k| self.b.run(op::CompositeExtract, uint, &[pair, k])));
                    continue;
                }
                _ => one,
            };
            let shift = i * bits % 32;
            if shift == 0 {
                words.push(raw);
            } else if let Some(&low) = words.last() {
                let by = self.b.u32(shift);
                let high = self.b.run(op::ShiftLeftLogical, uint, &[raw, by]);
                let last = words.len() - 1;
                words[last] = self.b.run(op::BitwiseOr, uint, &[low, high]);
            }
        }
        Ok(words)
    }

    fn from_words(&mut self, ty: TypeId, words: &[Id]) -> Result<Id> {
        let (e, bits, n) = self.elements(ty)?;
        let (t, uint) = (self.reg_type(e)?, self.b.uint());
        let mut parts = Vec::new();
        for i in 0..n {
            let word = |k: u32| words.get(k as usize).copied().ok_or_else(|| error!("bits of two sizes"));
            let low = word(i * bits / 32)?;
            if bits == 64 {
                let two = self.b.vector(uint, 2);
                let pair = self.b.run(op::CompositeConstruct, two, &[low, word(2 * i + 1)?]);
                parts.push(self.b.run(op::Bitcast, t, &[pair]));
                continue;
            }
            let by = self.b.u32(i * bits % 32);
            let raw = if i * bits % 32 == 0 { low } else { self.b.run(op::ShiftRightLogical, uint, &[low, by]) };
            parts.push(match self.m.ty(e) {
                Type::Float(32) => self.b.run(op::Bitcast, t, &[raw]),
                Type::Float(_) => self.unpack_half(raw),
                _ => self.cut(e, raw)?,
            });
        }
        let t = self.reg_type(ty)?;
        Ok(if n == 1 { parts[0] } else { self.b.run(op::CompositeConstruct, t, &parts) })
    }

    /// The 16 bits of a `half`.
    fn pack_half(&mut self, v: Id) -> Id {
        let (float, uint, zero) = (self.b.float(), self.b.uint(), self.b.f32(0.0));
        let two = self.b.vector(float, 2);
        let pair = self.b.run(op::CompositeConstruct, two, &[v, zero]);
        self.glsl(GLSL_PACK_HALF, uint, &[pair])
    }

    /// `one` in every element of a value of type `t`, whose shape is that of `ty`.
    fn repeat(&mut self, ty: TypeId, one: Id, t: Id) -> Id {
        match self.width(ty) {
            1 => one,
            n => self.b.constant(op::ConstantComposite, t, &vec![one; n as usize]),
        }
    }

    fn unpack_half(&mut self, bits: Id) -> Id {
        let float = self.b.float();
        let two = self.b.vector(float, 2);
        let pair = self.glsl(GLSL_UNPACK_HALF, two, &[bits]);
        self.b.run(op::CompositeExtract, float, &[pair, 0])
    }

    fn compare(&mut self, code: u32, of: TypeId, t: Id, a: Id, b: Id) -> Result<Id> {
        let constant = |e: &mut Self, yes: bool| {
            let boolean = e.b.boolean();
            let one = e.b.constant(if yes { op::ConstantTrue } else { op::ConstantFalse }, boolean, &[]);
            e.repeat(of, one, t)
        };
        // In the order of LLVM: equal, greater, greater or equal, less, less or equal, not equal.
        Ok(match (code, self.scalar(of)) {
            (0, _) => constant(self, false),
            (15, _) => constant(self, true),
            (n @ 1..=6, _) => self.b.run([180, 186, 190, 184, 188, 182][n as usize - 1], t, &[a, b]),
            (n @ 9..=14, _) => self.b.run([181, 187, 191, 185, 189, 183][n as usize - 9], t, &[a, b]),
            (7 | 8, _) => {
                let (x, y) = (self.b.run(op::IsNan, t, &[a]), self.b.run(op::IsNan, t, &[b]));
                let any = self.b.run(op::LogicalOr, t, &[x, y]);
                if code == 8 { any } else { self.b.run(op::LogicalNot, t, &[any]) }
            }
            (32 | 33, Type::Int(1)) => self.b.run(if code == 32 { 164 } else { 165 }, t, &[a, b]),
            (n @ 32..=37, _) => self.b.run([170, 171, 172, 174, 176, 178][n as usize - 32], t, &[a, b]),
            (n @ 38..=41, _) => {
                let (a, b) = (self.signed(of, a)?, self.signed(of, b)?);
                self.b.run([173, 175, 177, 179][n as usize - 38], t, &[a, b])
            }
            _ => return Err(error!("comparison {code}")),
        })
    }

    fn shuffle(&mut self, frame: &mut Frame, ty: TypeId, a: Value, b: Value, mask: Value) -> Result<Id> {
        let (m, f) = (self.m, frame.f);
        let n = self.width(ty) as usize;
        let order: Vec<Option<u32>> = match &m.value(f, mask)?.origin {
            Origin::Zero => vec![Some(0); n],
            Origin::Undefined => vec![None; n],
            Origin::Data(d) => d.iter().map(|&i| Some(i as u32)).collect(),
            Origin::Parts(p) => p.iter().map(|&p| m.integer(f, p).map(|i| i as u32)).collect(),
            _ => return Err(error!("order that is not a constant")),
        };
        let from = self.type_of(frame, a)?;
        let (width, t) = (self.width(from), self.reg_type(ty)?);
        let (a, b) = (self.id(frame, a)?, self.id(frame, b)?);
        if width == 1 || n == 1 {
            // There are no vectors of one element.
            let one = self.element_type(ty)?;
            let e = self.reg_type(one)?;
            let mut parts = Vec::new();
            for i in order {
                let i = i.unwrap_or(0);
                let (v, i) = if i < width { (a, i) } else { (b, i - width) };
                parts.push(if width == 1 { v } else { self.b.run(op::CompositeExtract, e, &[v, i]) });
            }
            return Ok(if n == 1 { parts[0] } else { self.b.run(op::CompositeConstruct, t, &parts) });
        }
        let order = order.into_iter().map(|i| i.filter(|&i| i < 2 * width).unwrap_or(u32::MAX));
        let words: Vec<u32> = [a, b].into_iter().chain(order).collect();
        Ok(self.b.run(op::VectorShuffle, t, &words))
    }

    fn element_type(&self, ty: TypeId) -> Result<TypeId> {
        match self.m.ty(ty) {
            Type::Vector(_, e) | Type::Array(_, e) => Ok(*e),
            t => Err(error!("{t:?} has no elements")),
        }
    }

    // ---- memory ------------------------------------------------------------------------------------------------------

    fn address(&mut self, frame: &mut Frame, step: TypeId, start: Value, indices: &[Value]) -> Result<Reg> {
        let start = self.memory(frame, start)?;
        let index = if matches!(start, Place::Own(_)) { self.b.uint() } else { self.b.long() };
        let (mut moved, mut fixed, mut ty) = (None, 0u64, step);
        for (n, &i) in indices.iter().enumerate() {
            if let (Type::Struct { fields, packed }, true) = (self.m.ty(ty), n > 0) {
                let index = self.m.integer(frame.f, i).ok_or_else(|| error!("field that is not a constant"))? as usize;
                fixed = fixed.wrapping_add(self.field_offset(fields, *packed, index)?);
                ty = fields[index];
                continue;
            }
            if n > 0 {
                ty = self.element_type(ty)?;
            }
            // Elements of a vector are next to each other.
            let size = self.layout(ty)?.0;
            let of = self.type_of(frame, i)?;
            if let Some(v) = self.m.integer(frame.f, i) {
                let v = if matches!(self.m.ty(of), Type::Int(32)) { v as u32 as i32 as i64 as u64 } else { v };
                fixed = fixed.wrapping_add(v.wrapping_mul(size));
                continue;
            }
            let mut v = self.id(frame, i)?;
            let long = matches!(self.m.ty(of), Type::Int(64));
            if !long {
                v = self.signed(of, v)?;
            }
            // Only the low half matters inside a variable.
            let own = matches!(start, Place::Own(_));
            if long == own {
                v = self.b.run(if own { op::UConvert } else { op::SConvert }, index, &[v]);
            }
            let size = if own { self.b.u32(size as u32) } else { self.b.u64(size) };
            let by = self.b.run(op::IMul, index, &[v, size]);
            moved = Some(moved.map_or(by, |m| self.b.run(op::IAdd, index, &[m, by])));
        }
        Ok(match start.plus(fixed) {
            Place::Buffer(at, fixed) => {
                let at = moved.map_or(at, |m| self.b.run(op::IAdd, index, &[at, m]));
                Reg::Id(self.plus(at, fixed))
            }
            Place::Own(m) => {
                let at = match (m.at, moved) {
                    (Some(a), Some(b)) => Some(self.b.run(op::IAdd, index, &[a, b])),
                    (a, b) => a.or(b),
                };
                Reg::Memory(Memory { at, ..m })
            }
        })
    }

    fn memory(&mut self, frame: &mut Frame, v: Value) -> Result<Place> {
        Ok(match self.reg(frame, v)? {
            Reg::Id(at) => Place::Buffer(at, 0),
            Reg::Memory(m) => Place::Own(m),
            _ => return Err(error!("a texture or a sampler used as memory")),
        })
    }

    /// A table written in the shader: the global `v`, which starts as the constant `start`.
    fn table(&mut self, v: Value, start: Value) -> Result<Memory> {
        let info = self.m.values.get(start).ok_or_else(|| error!("table without a start"))?;
        let size = self.layout(info.ty)?.0;
        if size > MAX_OWN {
            return Err(error!("table of {size} bytes"));
        }
        let mut bytes = vec![0; (size as usize).next_multiple_of(4).max(4)];
        self.lay(info.ty, &info.origin, &mut bytes, 0, 0)?;
        let words: Vec<u32> = bytes.chunks_exact(4).map(|w| u32::from_le_bytes(w.try_into().unwrap())).collect();
        let made = Memory { words: self.b.table(&words), class: class::PRIVATE, count: words.len() as u32, at: None, fixed: 0 };
        self.tables.insert(v, made);
        Ok(made)
    }

    /// Writes a constant as it is in memory.
    fn lay(&self, ty: TypeId, origin: &Origin, out: &mut [u8], at: u64, depth: u32) -> Result<()> {
        let element = |i: usize| -> Result<(TypeId, u64)> {
            Ok(match self.m.ty(ty) {
                Type::Vector(_, e) | Type::Array(_, e) => (*e, at + self.layout(*e)?.0 * i as u64),
                Type::Struct { fields, packed } => (*fields.get(i).ok_or_else(|| error!("constant with too many parts"))?, at + self.field_offset(fields, *packed, i)?),
                _ => return Err(error!("constant with parts")),
            })
        };
        match origin {
            Origin::Undefined | Origin::Zero => {}
            Origin::Bits(v) => {
                let size = self.layout(ty)?.0 as usize;
                let to = out.get_mut(at as usize..at as usize + size).ok_or_else(|| error!("constant larger than its type"))?;
                to.copy_from_slice(&v.to_le_bytes()[..size]);
            }
            Origin::Data(d) => {
                for (i, v) in d.iter().enumerate() {
                    let (of, to) = element(i)?;
                    self.lay(of, &Origin::Bits(*v), out, to, depth)?;
                }
            }
            Origin::Parts(parts) if depth < 8 => {
                for (i, &p) in parts.iter().enumerate() {
                    let (of, to) = element(i)?;
                    let part = self.m.values.get(p).ok_or_else(|| error!("constant without a part"))?;
                    self.lay(of, &part.origin, out, to, depth + 1)?;
                }
            }
            o => return Err(error!("constant {o:?} in a table")),
        }
        Ok(())
    }

    fn plus(&mut self, at: Id, by: u64) -> Id {
        if by == 0 {
            return at;
        }
        let (long, by) = (self.b.long(), self.b.u64(by));
        self.b.run(op::IAdd, long, &[at, by])
    }

    /// A pointer to the word at a place that is a multiple of four, and what its reads and writes must say.
    fn word_pointer(&mut self, at: Place) -> Result<(Id, &'static [u32])> {
        let uint = self.b.uint();
        Ok(match at {
            Place::Buffer(at, fixed) => {
                let at = self.plus(at, fixed);
                self.b.capability(5347);
                let pointer = self.b.ty(op::TypePointer, &[class::PHYSICAL, uint]);
                (self.b.run(op::ConvertUToPtr, pointer, &[at]), &[2, 4])
            }
            Place::Own(m) => {
                let index = match m.at {
                    None if m.fixed / 4 < u64::from(m.count) => self.b.u32((m.fixed / 4) as u32),
                    None => return Err(error!("place outside its variable")),
                    Some(at) => {
                        let (fixed, two, last) = (self.b.u32(m.fixed as u32), self.b.u32(2), self.b.u32(m.count - 1));
                        let at = self.b.run(op::IAdd, uint, &[at, fixed]);
                        let word = self.b.run(op::ShiftRightLogical, uint, &[at, two]);
                        // Outside the variable is the memory of somebody else.
                        self.glsl(38, uint, &[word, last])
                    }
                };
                let pointer = self.b.ty(op::TypePointer, &[m.class, uint]);
                (self.b.run(op::AccessChain, pointer, &[m.words, index]), &[])
            }
        })
    }

    fn word(&mut self, at: Place) -> Result<Id> {
        let ((pointer, how), uint) = (self.word_pointer(at)?, self.b.uint());
        Ok(self.b.run(op::Load, uint, &[&[pointer], how].concat()))
    }

    /// The word that holds a place, and how many bits come before it there.
    fn inside_word(&mut self, at: Place) -> (Place, Id) {
        let uint = self.b.uint();
        match at {
            Place::Buffer(at, fixed) => {
                let (at, long) = (self.plus(at, fixed), self.b.long());
                let (three, mask) = (self.b.u64(3), self.b.u64(!3));
                let start = self.b.run(op::BitwiseAnd, long, &[at, mask]);
                let byte = self.b.run(op::BitwiseAnd, long, &[at, three]);
                let byte = self.b.run(op::UConvert, uint, &[byte]);
                let three = self.b.u32(3);
                (Place::Buffer(start, 0), self.b.run(op::ShiftLeftLogical, uint, &[byte, three]))
            }
            // The word is found by dividing, so what is left over does not matter.
            Place::Own(m) => {
                let shift = match m.at {
                    None => self.b.u32((m.fixed % 4 * 8) as u32),
                    Some(at) => {
                        let (fixed, three) = (self.b.u32(m.fixed as u32), self.b.u32(3));
                        let at = self.b.run(op::IAdd, uint, &[at, fixed]);
                        let byte = self.b.run(op::BitwiseAnd, uint, &[at, three]);
                        self.b.run(op::ShiftLeftLogical, uint, &[byte, three])
                    }
                };
                (at, shift)
            }
        }
    }

    fn load(&mut self, ty: TypeId, at: Place) -> Result<Id> {
        let t = self.reg_type(ty)?;
        let m = self.m;
        Ok(match m.ty(ty) {
            Type::Float(32) => {
                let w = self.word(at)?;
                self.b.run(op::Bitcast, t, &[w])
            }
            Type::Int(32) => self.word(at)?,
            Type::Int(64) | Type::Pointer(_) => {
                let (low, high) = (self.word(at)?, self.word(at.plus(4))?);
                let uint = self.b.uint();
                let two = self.b.vector(uint, 2);
                let pair = self.b.run(op::CompositeConstruct, two, &[low, high]);
                self.b.run(op::Bitcast, t, &[pair])
            }
            Type::Float(16) | Type::Int(1 | 8 | 16) => {
                let (start, shift) = self.inside_word(at);
                let (word, uint) = (self.word(start)?, self.b.uint());
                let v = self.b.run(op::ShiftRightLogical, uint, &[word, shift]);
                match m.ty(ty) {
                    Type::Float(_) => self.unpack_half(v),
                    Type::Int(1) => {
                        let (one, zero) = (self.b.u32(1), self.b.u32(0));
                        let bit = self.b.run(op::BitwiseAnd, uint, &[v, one]);
                        self.b.run(op::INotEqual, t, &[bit, zero])
                    }
                    _ => self.cut(ty, v)?,
                }
            }
            Type::Vector(n, e) => {
                let size = self.layout(*e)?.0;
                let parts = (0..u64::from(*n)).map(|i| self.load(*e, at.plus(i * size))).collect::<Result<Vec<_>>>()?;
                if *n == 1 { parts[0] } else { self.b.run(op::CompositeConstruct, t, &parts) }
            }
            Type::Array(n, e) => {
                let size = self.layout(*e)?.0;
                let parts = (0..*n).map(|i| self.load(*e, at.plus(i * size))).collect::<Result<Vec<_>>>()?;
                self.b.run(op::CompositeConstruct, t, &parts)
            }
            Type::Struct { fields, packed } => {
                let mut parts = Vec::new();
                for (i, &f) in fields.iter().enumerate() {
                    let offset = self.field_offset(fields, *packed, i)?;
                    parts.push(self.load(f, at.plus(offset))?);
                }
                self.b.run(op::CompositeConstruct, t, &parts)
            }
            t => return Err(error!("reading {t:?} from memory")),
        })
    }

    fn store(&mut self, ty: TypeId, at: Place, v: Id) -> Result<()> {
        let (m, uint) = (self.m, self.b.uint());
        match m.ty(ty) {
            Type::Float(32) | Type::Int(32) => {
                let v = if *m.ty(ty) == Type::Int(32) { v } else { self.b.run(op::Bitcast, uint, &[v]) };
                let (pointer, how) = self.word_pointer(at)?;
                self.b.act(op::Store, &[&[pointer, v], how].concat());
            }
            Type::Int(64) | Type::Pointer(_) => {
                let two = self.b.vector(uint, 2);
                let pair = self.b.run(op::Bitcast, two, &[v]);
                for i in 0..2 {
                    let half = self.b.run(op::CompositeExtract, uint, &[pair, i]);
                    let (pointer, how) = self.word_pointer(at.plus(4 * u64::from(i)))?;
                    self.b.act(op::Store, &[&[pointer, half], how].concat());
                }
            }
            // In a buffer, others may be writing the rest of the word at the same time.
            Type::Float(16) | Type::Int(1 | 8 | 16) if matches!(at, Place::Own(_)) => {
                let (one, zero) = (self.b.u32(1), self.b.u32(0));
                let (bits, v) = match m.ty(ty) {
                    Type::Float(_) => (16, self.pack_half(v)),
                    Type::Int(1) => (8, self.b.run(op::Select, uint, &[v, one, zero])),
                    Type::Int(bits) => (*bits, v),
                    _ => unreachable!(),
                };
                let (start, shift) = self.inside_word(at);
                let (old, mask, all) = (self.word(start)?, self.b.u32((1 << bits) - 1), self.b.u32(u32::MAX));
                let mask = self.b.run(op::ShiftLeftLogical, uint, &[mask, shift]);
                let others = self.b.run(op::BitwiseXor, uint, &[mask, all]);
                let old = self.b.run(op::BitwiseAnd, uint, &[old, others]);
                let v = self.b.run(op::ShiftLeftLogical, uint, &[v, shift]);
                let v = self.b.run(op::BitwiseOr, uint, &[old, v]);
                let (pointer, how) = self.word_pointer(start)?;
                self.b.act(op::Store, &[&[pointer, v], how].concat());
            }
            Type::Vector(1, e) => self.store(*e, at, v)?,
            Type::Vector(..) | Type::Array(..) | Type::Struct { .. } => {
                let parts: Vec<(TypeId, u64)> = match m.ty(ty) {
                    Type::Vector(n, e) => (0..u64::from(*n)).map(|i| Ok((*e, i * self.layout(*e)?.0))).collect::<Result<_>>()?,
                    Type::Array(n @ ..=4096, e) => (0..*n).map(|i| Ok((*e, i * self.layout(*e)?.0))).collect::<Result<_>>()?,
                    Type::Struct { fields, packed } => (0..fields.len()).map(|i| Ok((fields[i], self.field_offset(fields, *packed, i)?))).collect::<Result<_>>()?,
                    _ => return Err(error!("array too large")),
                };
                for (i, (of, offset)) in parts.into_iter().enumerate() {
                    let t = self.reg_type(of)?;
                    let part = self.b.run(op::CompositeExtract, t, &[v, i as u32]);
                    self.store(of, at.plus(offset), part)?;
                }
            }
            t => return Err(error!("writing {t:?} to memory")),
        }
        Ok(())
    }

    /// `llvm.memcpy` and `llvm.memset`, for lengths and places that are multiples of four.
    fn copy(&mut self, frame: &mut Frame, set: bool, arguments: &[Value]) -> Result<()> {
        let argument = |i: usize| arguments.get(i).copied().ok_or_else(|| error!("copy without its arguments"));
        let (to, from) = (self.memory(frame, argument(0)?)?, argument(1)?);
        let length = self.m.integer(frame.f, argument(2)?).filter(|n| n % 4 == 0 && *n <= MAX_OWN);
        let length = length.ok_or_else(|| error!("copy of an odd length"))?;
        let whole = |p: Place| !matches!(p, Place::Own(m) if m.fixed % 4 != 0);
        let from = if set {
            let byte = self.m.integer(frame.f, from).ok_or_else(|| error!("memory filled with a value that is not a constant"))?;
            Err(self.b.u32((byte as u32 & 255) * 0x0101_0101))
        } else {
            Ok(self.memory(frame, from)?)
        };
        if !whole(to) || from.is_ok_and(|f| !whole(f)) {
            return Err(error!("copy between odd places"));
        }
        for at in (0..length).step_by(4) {
            let v = match from {
                Ok(f) => self.word(f.plus(at))?,
                Err(v) => v,
            };
            let (pointer, how) = self.word_pointer(to.plus(at))?;
            self.b.act(op::Store, &[&[pointer, v], how].concat());
        }
        Ok(())
    }

    // ---- calls -------------------------------------------------------------------------------------------------------

    fn call(&mut self, frame: &mut Frame, callee: Value, arguments: &[Value], ty: Option<TypeId>) -> Result<Option<Reg>> {
        let Origin::Function(index) = self.m.value(frame.f, callee)?.origin else {
            return Err(error!("call to an address"));
        };
        let m = self.m;
        let f = &m.functions[index];
        if !f.blocks.is_empty() {
            let regs = arguments.iter().map(|&a| self.reg(frame, a)).collect::<Result<Vec<_>>>()?;
            return Ok(self.function(index, regs)?.map(|r| Reg::Id(r.0)));
        }
        if f.name.starts_with("llvm.") {
            let what = f.name[5..].split('.').next().unwrap_or_default();
            return match what {
                "memcpy" | "memmove" | "memset" => self.copy(frame, what == "memset", arguments).map(|()| None),
                // Notes for the compiler: how long a variable lives, what can be assumed.
                "lifetime" | "assume" | "dbg" | "invariant" | "experimental" | "donothing" if ty.is_none() => Ok(None),
                _ => Err(error!("function {} not supported", f.name)),
            };
        }
        let name = f.name.strip_prefix("air.").ok_or_else(|| error!("function {} not supported", f.name))?;
        if name.starts_with("sample_texture") || name.starts_with("read_texture") || name.starts_with("write_texture") {
            return self.texture(frame, name, arguments, ty);
        }
        if name.starts_with("get_width") || name.starts_with("get_height") {
            let Reg::Texture(t) = self.reg(frame, arguments[0])? else { return Err(error!("size of something else")) };
            let size = self.texture_size(t);
            let uint = self.b.uint();
            return Ok(Some(Reg::Id(self.b.run(op::CompositeExtract, uint, &[size, u32::from(name.starts_with("get_height"))]))));
        }
        if name.starts_with("discard_fragment") {
            self.b.capability(5379);
            self.b.act(op::DemoteToHelperInvocation, &[]);
            return Ok(None);
        }
        let ty = ty.ok_or_else(|| error!("function {} not supported", f.name))?;
        let ids = arguments.iter().map(|&a| self.id(frame, a)).collect::<Result<Vec<_>>>()?;
        let t = self.reg_type(ty)?;
        if let Some(rest) = name.strip_prefix("convert.") {
            // convert.<to>.<type>.<from>.<type>
            let kinds: Vec<&str> = rest.split('.').collect();
            let from = self.type_of(frame, arguments[0])?;
            return Ok(Some(Reg::Id(self.convert(&kinds, from, ty, ids[0])?)));
        }
        let plain = name.strip_prefix("fast_").unwrap_or(name);
        let plain = plain.split('.').next().unwrap_or_default();
        let signed = name.contains(".s.");
        let float = matches!(self.scalar(ty), Type::Float(_));
        // Numbers of the extended instructions of GLSL.
        let code = match plain {
            "fabs" => 4,
            "sign" => 6,
            "floor" => 8,
            "ceil" => 9,
            "trunc" => 3,
            "rint" => 2,
            "round" => 1,
            "fract" => 10,
            "sin" => 13,
            "cos" => 14,
            "tan" => 15,
            "asin" => 16,
            "acos" => 17,
            "atan" => 18,
            "sinh" => 19,
            "cosh" => 20,
            "tanh" => 21,
            "atan2" => 25,
            "pow" | "powr" => 26,
            "exp" => 27,
            "log" => 28,
            "exp2" => 29,
            "log2" => 30,
            "sqrt" => 31,
            "rsqrt" => 32,
            "fmin" => 37,
            "fmax" => 40,
            "min" => if signed { 39 } else { 38 },
            "max" => if signed { 42 } else { 41 },
            "fclamp" | "clamp" if float => 43,
            "clamp" => if signed { 45 } else { 44 },
            "mix" => 46,
            "fma" => 50,
            _ => 0,
        };
        let id = if code != 0 {
            self.glsl(code, t, &ids)
        } else {
            match plain {
                "saturate" => {
                    let (zero, one) = (self.b.f32(0.0), self.b.f32(1.0));
                    let (zero, one) = (self.splat(ty, zero), self.splat(ty, one));
                    self.glsl(43, t, &[ids[0], zero, one])
                }
                "exp10" => {
                    let k = self.b.f32(std::f32::consts::LOG2_10);
                    let k = self.splat(ty, k);
                    let x = self.b.run(op::FMul, t, &[ids[0], k]);
                    self.glsl(29, t, &[x])
                }
                "dot" => self.b.run(op::Dot, t, &ids),
                "fmod" => self.b.run(op::FRem, t, &ids),
                "dfdx" => self.b.run(op::DPdx, t, &ids),
                "dfdy" => self.b.run(op::DPdy, t, &ids),
                "fwidth" => self.b.run(op::Fwidth, t, &ids),
                "any" => self.b.run(op::Any, t, &ids),
                "all" => self.b.run(op::All, t, &ids),
                "isnan" => self.b.run(op::IsNan, t, &ids),
                "unpack" if name.starts_with("unpack.unorm4x8") => self.glsl(64, t, &ids),
                "unpack" if name.starts_with("unpack.snorm4x8") => self.glsl(63, t, &ids),
                "pack" if name.starts_with("pack.unorm4x8") => self.glsl(55, t, &ids),
                _ => return Err(error!("function {} not supported", f.name)),
            }
        };
        Ok(Some(Reg::Id(id)))
    }

    fn convert(&mut self, kinds: &[&str], from: TypeId, to: TypeId, a: Id) -> Result<Id> {
        let (Some(&target), Some(&source)) = (kinds.first(), kinds.get(2)) else { return Err(error!("conversion {kinds:?}")) };
        if *self.scalar(to) == Type::Int(1) && source == "f" {
            let (t, zero) = (self.reg_type(to)?, self.zero(from)?);
            return Ok(self.b.run(op::FUnordNotEqual, t, &[a, zero]));
        }
        let code = match (target, source) {
            ("f", "f") => 7,
            ("f", "u") => 5,
            ("f", "s") => 6,
            ("s", "f") => 4,
            ("u", "f") => {
                // What does not fit is zero in Metal and anything in SPIR-V.
                let (t, zero) = (self.reg_type(from)?, self.zero(from)?);
                let a = self.glsl(40, t, &[a, zero]);
                return self.cast(3, from, to, a);
            }
            (_, "s") => 2,
            (_, "u") => 1,
            _ => return Err(error!("conversion {kinds:?}")),
        };
        let shorter = matches!((self.scalar(from), self.scalar(to)), (Type::Int(a), Type::Int(b)) if a >= b);
        self.cast(if shorter { 0 } else { code }, from, to, a)
    }

    /// Width, height and depth or layers, as many as the texture has.
    fn texture_size(&mut self, t: Texture) -> Id {
        self.b.capability(50);
        let n = coordinates(t.dimension) - u32::from(t.dimension == Dimension::Cube) + u32::from(t.array);
        let (uint, zero) = (self.b.uint(), self.b.u32(0));
        let size = self.b.vector(uint, n);
        let image = self.b.run(op::Load, t.ty, &[t.id]);
        if t.written || t.samples {
            self.b.run(op::ImageQuerySize, size, &[image])
        } else {
            self.b.run(op::ImageQuerySizeLod, size, &[image, zero])
        }
    }

    fn texture(&mut self, frame: &mut Frame, name: &str, arguments: &[Value], ty: Option<TypeId>) -> Result<Option<Reg>> {
        let argument = |i: usize| arguments.get(i).copied().ok_or_else(|| error!("{name} without argument {i}"));
        let Reg::Texture(t) = self.reg(frame, argument(0)?)? else { return Err(error!("{name} of something else")) };
        let (float, uint) = (self.b.float(), self.b.uint());
        let n = coordinates(t.dimension);
        let texel = if t.integer { uint } else { float };
        let four = self.b.vector(texel, 4);
        let sample = name.starts_with("sample");
        let mut at = if sample { 2 } else { 1 };
        let mut place = self.id(frame, argument(at)?)?;
        at += 1;
        if !sample {
            if t.array {
                let layer = self.id(frame, argument(at)?)?;
                at += 1;
                let more = self.b.vector(uint, n + 1);
                place = self.b.run(op::CompositeConstruct, more, &[place, layer]);
            }
            if name.starts_with("write") {
                let v = self.id(frame, argument(at)?)?;
                let image = self.b.run(op::Load, t.ty, &[t.id]);
                self.b.act(op::ImageWrite, &[image, place, v]);
                return Ok(None);
            }
            let image = self.b.run(op::Load, t.ty, &[t.id]);
            let v = if t.samples {
                let which = self.id(frame, argument(at)?)?;
                self.b.run(op::ImageFetch, four, &[image, place, 0x40, which])
            } else {
                let level = self.id(frame, argument(at)?)?;
                self.b.run(op::ImageFetch, four, &[image, place, 2, level])
            };
            return self.texel(ty, v).map(Some);
        }
        let Reg::Sampler { id: sampler, pixels } = self.reg(frame, argument(1)?)? else { return Err(error!("{name} without a sampler")) };
        if pixels {
            let size = self.texture_size(t);
            let whole = self.b.vector(uint, n);
            let size = match (t.array, n) {
                (false, _) => size,
                (true, 1) => self.b.run(op::CompositeExtract, uint, &[size, 0]),
                _ => self.b.run(op::VectorShuffle, whole, &[&[size, size][..], &(0..n).collect::<Vec<_>>()].concat()),
            };
            let real = self.b.vector(float, n);
            let size = self.b.run(op::ConvertUToF, real, &[size]);
            place = self.b.run(op::FDiv, real, &[place, size]);
        }
        if t.array {
            let layer = self.id(frame, argument(at)?)?;
            at += 1;
            let layer = self.b.run(op::ConvertUToF, float, &[layer]);
            let more = self.b.vector(float, n + 1);
            place = self.b.run(op::CompositeConstruct, more, &[place, layer]);
        }
        // Then: whether there is an offset and which, whether the level is given or a bias, which, the lowest level.
        let offset = argument(at + 1)?;
        let shifted = !matches!(self.m.value(frame.f, offset)?.origin, Origin::Zero);
        let given = self.m.integer(frame.f, argument(at + 2)?).ok_or_else(|| error!("{name}: level or bias?"))? != 0;
        let level = argument(at + 3)?;
        let no_bias = self.m.integer(frame.f, level) == Some(0);
        let level = self.id(frame, level)?;
        let image = self.b.run(op::Load, t.ty, &[t.id]);
        let sampler_ty = self.b.ty(op::TypeSampler, &[]);
        let sampler = self.b.run(op::Load, sampler_ty, &[sampler]);
        let both = self.b.ty(op::TypeSampledImage, &[t.ty]);
        let both = self.b.run(op::SampledImage, both, &[image, sampler]);
        let mut words = vec![both, place];
        let explicit = given || self.sampled_level;
        let mut extra = (0, Vec::new());
        if explicit {
            let zero = self.b.f32(0.0);
            extra = (2, vec![if given { level } else { zero }]);
        } else if !no_bias {
            extra = (1, vec![level]);
        }
        if shifted {
            if !matches!(self.m.value(frame.f, offset)?.origin, Origin::Bits(_) | Origin::Data(_) | Origin::Parts(_)) {
                return Err(error!("{name}: offset that is not a constant"));
            }
            extra.0 |= 8;
            extra.1.push(self.id(frame, offset)?);
        }
        if extra.0 != 0 {
            words.push(extra.0);
            words.extend(extra.1);
        }
        let v = self.b.run(if explicit { op::ImageSampleExplicitLod } else { op::ImageSampleImplicitLod }, four, &words);
        self.texel(ty, v).map(Some)
    }

    /// Functions of textures answer with the texel and whether it was in memory.
    fn texel(&mut self, ty: Option<TypeId>, v: Id) -> Result<Reg> {
        let ty = ty.ok_or_else(|| error!("texel without a type"))?;
        let Type::Struct { fields, .. } = self.m.ty(ty) else { return Ok(Reg::Id(v)) };
        let present = self.bits(*fields.get(1).ok_or_else(|| error!("texel of another type"))?, 1)?;
        let t = self.reg_type(ty)?;
        Ok(Reg::Id(self.b.run(op::CompositeConstruct, t, &[v, present])))
    }
}

/// Coordinates of a texture, without the layer.
fn coordinates(d: Dimension) -> u32 {
    match d {
        Dimension::D1 => 1,
        Dimension::D2 => 2,
        Dimension::D3 | Dimension::Cube => 3,
    }
}

fn operands(op: &Op) -> Vec<Value> {
    match op {
        Op::Binary(_, a, b) | Op::Compare(_, a, b) | Op::Extract(a, b) | Op::Store(a, b) | Op::SetField(a, b, _) => vec![*a, *b],
        Op::Cast(_, a) | Op::Negate(a) | Op::Freeze(a) | Op::Load(a) | Op::Field(a, _) => vec![*a],
        Op::Insert(a, b, c) | Op::Shuffle(a, b, c) | Op::Select(a, b, c) => vec![*a, *b, *c],
        Op::Address(_, a, i) => [&[*a][..], i].concat(),
        Op::Phi(from) => from.iter().map(|f| f.0).collect(),
        Op::Call(_, a) => a.clone(),
        Op::Local(_) => vec![],
    }
}

/// A 16-bit float.
pub fn half(v: u16) -> f32 {
    let sign = if v >> 15 != 0 { -1.0 } else { 1.0 };
    let (exponent, fraction) = (i32::from(v >> 10 & 31), f32::from(v & 1023));
    sign * match exponent {
        0 => fraction * 2f32.powi(-24),
        31 if fraction == 0.0 => f32::INFINITY,
        31 => f32::NAN,
        e => (1.0 + fraction / 1024.0) * 2f32.powi(e - 15),
    }
}
