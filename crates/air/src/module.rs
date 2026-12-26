//! What a bitcode module says: types, values, metadata and the instructions of its functions.

use std::collections::HashMap;

use crate::bitcode::{self, Block, Item, Record};
use crate::{Result, error};

/// Index in [`Module::types`].
pub type TypeId = usize;
/// Number of a value: those of the module first, then those of the function.
pub type Value = usize;
/// Index in [`Function::blocks`].
pub type Label = usize;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Type {
    Void,
    Float(u32),
    Int(u32),
    /// With its address space.
    Pointer(u32),
    Array(u64, TypeId),
    Vector(u32, TypeId),
    Struct { fields: Vec<TypeId>, packed: bool },
    Function { result: TypeId, arguments: Vec<TypeId> },
    Other,
}

#[derive(Debug, Clone)]
pub enum Origin {
    Undefined,
    Zero,
    /// Integers, and the bits of floats.
    Bits(u64),
    Parts(Vec<Value>),
    /// Elements of an array or a vector, as [`Origin::Bits`].
    Data(Vec<u64>),
    Global { start: Option<Value> },
    Function(usize),
    /// Another value, with another type of pointer.
    Same(Value),
    /// Arguments and results of instructions.
    Run,
    Unsupported,
}

#[derive(Debug, Clone)]
pub struct ValueInfo {
    pub ty: TypeId,
    pub origin: Origin,
}

#[derive(Debug, Clone)]
pub enum Metadata {
    Text(String),
    Value(Value),
    Node(Vec<Option<usize>>),
    Other,
}

#[derive(Debug, Clone)]
pub enum Op {
    Binary(u32, Value, Value),
    Cast(u32, Value),
    Negate(Value),
    Freeze(Value),
    Extract(Value, Value),
    Insert(Value, Value, Value),
    /// Mask as a constant.
    Shuffle(Value, Value, Value),
    Select(Value, Value, Value),
    Compare(u32, Value, Value),
    /// Type the first index steps over, start, indices.
    Address(TypeId, Value, Vec<Value>),
    Load(Value),
    Store(Value, Value),
    Field(Value, Vec<u32>),
    SetField(Value, Value, Vec<u32>),
    Phi(Vec<(Value, Label)>),
    Call(Value, Vec<Value>),
    /// A variable of this type.
    Local(TypeId),
}

#[derive(Debug, Clone)]
pub struct Instruction {
    pub op: Op,
    /// Its number, if it has a result.
    pub result: Option<Value>,
}

#[derive(Debug, Clone)]
pub enum End {
    Return(Option<Value>),
    Jump(Label),
    Branch(Value, Label, Label),
    /// Value, the rest, and each case.
    Switch(Value, Label, Vec<(u64, Label)>),
    Unreachable,
}

#[derive(Debug, Clone)]
pub struct CodeBlock {
    pub code: Vec<Instruction>,
    pub end: End,
}

#[derive(Debug, Clone, Default)]
pub struct Function {
    pub name: String,
    pub ty: TypeId,
    /// Values of this function; the first ones are its arguments.
    pub values: Vec<ValueInfo>,
    /// Empty: the function is only declared.
    pub blocks: Vec<CodeBlock>,
}

#[derive(Debug, Default)]
pub struct Module {
    pub types: Vec<Type>,
    pub values: Vec<ValueInfo>,
    pub functions: Vec<Function>,
    pub metadata: Vec<Metadata>,
    /// Lists of nodes by name, as `air.fragment`.
    pub named: HashMap<String, Vec<usize>>,
}

const MODULE: u32 = 8;
const CONSTANTS: u32 = 11;
const FUNCTION: u32 = 12;
const METADATA: u32 = 15;
const TYPES: u32 = 17;
const NAMES: u32 = 23;

/// Signed numbers keep the sign in the lowest bit.
fn signed(v: u64) -> i64 {
    if v & 1 == 0 { (v >> 1) as i64 } else if v == 1 { i64::MIN } else { -((v >> 1) as i64) }
}

impl Module {
    pub fn read(top: &[Block]) -> Result<Self> {
        let names = top.iter().find(|b| b.id == NAMES).and_then(|b| b.records().next()).map_or(&[][..], |r| &r.blob);
        let root = top.iter().find(|b| b.id == MODULE).ok_or_else(|| error!("no module"))?;
        let mut m = Module::default();
        for types in root.blocks(TYPES) {
            m.read_types(types)?;
        }
        let mut bodies = Vec::new();
        for item in &root.items {
            match item {
                Item::Record(r) if r.code == 7 => {
                    let explicit = r.op(3)? & 2 != 0;
                    let ty = if explicit { m.pointer((r.op(3)? >> 2) as u32) } else { r.op(2)? as usize };
                    let start = (r.op(4)? as usize).checked_sub(1);
                    m.values.push(ValueInfo { ty, origin: Origin::Global { start } });
                }
                Item::Record(r) if r.code == 8 => {
                    let (at, size) = (r.op(0)? as usize, r.op(1)? as usize);
                    let name = at.checked_add(size).and_then(|e| names.get(at..e)).unwrap_or_default();
                    let ty = r.op(2)? as usize;
                    if r.op(4)? == 0 {
                        bodies.push(m.functions.len());
                    }
                    let pointer = m.pointer(0);
                    m.values.push(ValueInfo { ty: pointer, origin: Origin::Function(m.functions.len()) });
                    m.functions.push(Function { name: String::from_utf8_lossy(name).into(), ty, ..Function::default() });
                }
                Item::Block(b) if b.id == CONSTANTS => {
                    let own = std::mem::take(&mut m.values);
                    m.values = m.constants(b, own)?;
                }
                Item::Block(b) if b.id == METADATA => m.read_metadata(b)?,
                _ => {}
            }
        }
        for (block, &index) in root.blocks(FUNCTION).zip(&bodies) {
            m.read_function(index, block)?;
        }
        Ok(m)
    }

    pub fn ty(&self, id: TypeId) -> &Type {
        self.types.get(id).unwrap_or(&Type::Other)
    }

    /// Number of a type, new if the module does not have it.
    pub fn find(&mut self, t: Type) -> TypeId {
        self.types.iter().position(|x| *x == t).unwrap_or_else(|| {
            self.types.push(t);
            self.types.len() - 1
        })
    }

    fn pointer(&mut self, space: u32) -> TypeId {
        self.find(Type::Pointer(space))
    }

    pub fn value<'a>(&'a self, f: &'a Function, v: Value) -> Result<&'a ValueInfo> {
        let found = self.values.get(v).or_else(|| f.values.get(v.checked_sub(self.values.len())?));
        found.ok_or_else(|| error!("value {v} does not exist"))
    }

    /// A constant integer.
    pub fn integer(&self, f: &Function, v: Value) -> Option<u64> {
        match self.value(f, v).ok()?.origin {
            Origin::Bits(b) => Some(b),
            Origin::Zero => Some(0),
            _ => None,
        }
    }

    fn read_types(&mut self, block: &Block) -> Result<()> {
        for r in block.records() {
            let id = |i: usize| r.op(i).map(|v| v as TypeId);
            let t = match r.code {
                1 | 19 => continue, // how many there are; the name of the next one
                2 => Type::Void,
                3 => Type::Float(32),
                4 => Type::Float(64),
                10 => Type::Float(16),
                7 => Type::Int(r.op(0)? as u32),
                8 => Type::Pointer(r.op(1)? as u32),
                25 => Type::Pointer(r.op(0)? as u32),
                11 => Type::Array(r.op(0)?, id(1)?),
                12 => Type::Vector(r.op(0)? as u32, id(1)?),
                18 | 20 => Type::Struct {
                    packed: r.op(0)? != 0,
                    fields: r.ops[1..].iter().map(|&f| f as TypeId).collect(),
                },
                21 => Type::Function { result: id(1)?, arguments: r.ops[2..].iter().map(|&f| f as TypeId).collect() },
                _ => Type::Other,
            };
            self.types.push(t);
        }
        // Everything that walks types counts on this: a type only holds earlier ones, except behind pointers.
        for (i, t) in self.types.iter().enumerate() {
            let inside: &[TypeId] = match t {
                Type::Array(_, e) | Type::Vector(_, e) => &[*e],
                Type::Struct { fields, .. } => fields,
                _ => &[],
            };
            if inside.iter().any(|&e| e >= i) {
                return Err(error!("type {i} holds itself"));
            }
        }
        Ok(())
    }

    fn constants(&self, block: &Block, mut values: Vec<ValueInfo>) -> Result<Vec<ValueInfo>> {
        let mut ty = 0;
        for r in block.records() {
            let origin = match r.code {
                1 => {
                    ty = r.op(0)? as TypeId;
                    continue;
                }
                2 => Origin::Zero,
                3 | 26 => Origin::Undefined,
                4 => Origin::Bits(self.cut(ty, signed(r.op(0)?) as u64)),
                6 => Origin::Bits(r.op(0)?),
                7 => Origin::Parts(r.ops.iter().map(|&v| v as Value).collect()),
                8 | 22 => Origin::Data(r.ops.clone()),
                9 => Origin::Data(r.ops.iter().copied().chain([0]).collect()),
                11 => Origin::Same(r.op(2)? as Value),
                _ => Origin::Unsupported,
            };
            values.push(ValueInfo { ty, origin });
        }
        Ok(values)
    }

    /// Integers are kept without the bits that do not belong to them.
    fn cut(&self, ty: TypeId, v: u64) -> u64 {
        match self.ty(ty) {
            Type::Int(bits @ 1..=63) => v & ((1 << bits) - 1),
            _ => v,
        }
    }

    fn read_metadata(&mut self, block: &Block) -> Result<()> {
        let mut name = String::new();
        for r in block.records() {
            let text = |r: &Record| -> String { r.ops.iter().map(|&c| c as u8 as char).collect() };
            match r.code {
                35 => {
                    let (count, start) = (r.op(0)? as usize, r.op(1)? as usize);
                    let mut chars = r.blob.get(start..).ok_or_else(|| error!("texts past the end"))?;
                    for size in bitcode::lengths(&r.blob, count)? {
                        let (one, rest) = chars.split_at_checked(size).ok_or_else(|| error!("text past the end"))?;
                        self.metadata.push(Metadata::Text(String::from_utf8_lossy(one).into()));
                        chars = rest;
                    }
                }
                1 => self.metadata.push(Metadata::Text(text(r))),
                2 => self.metadata.push(Metadata::Value(r.op(1)? as Value)),
                3 => self.metadata.push(Metadata::Node(r.ops.iter().map(|&v| (v as usize).checked_sub(1)).collect())),
                4 => name = text(r),
                10 => drop(self.named.insert(std::mem::take(&mut name), r.ops.iter().map(|&v| v as usize).collect())),
                6 | 36 | 38 | 39 | 46 => {}
                _ => self.metadata.push(Metadata::Other),
            }
        }
        Ok(())
    }

    fn read_function(&mut self, index: usize, block: &Block) -> Result<()> {
        let Type::Function { arguments, .. } = self.ty(self.functions[index].ty).clone() else {
            return Err(error!("function without a type"));
        };
        let run = |ty| ValueInfo { ty, origin: Origin::Run };
        let mut b = Body { base: self.values.len(), values: arguments.into_iter().map(run).collect(), m: self };
        let mut blocks = vec![CodeBlock { code: Vec::new(), end: End::Unreachable }];
        let mut count = 0;
        // Past the end of the last block.
        let mut closed = false;
        for item in &block.items {
            match item {
                Item::Block(c) if c.id == CONSTANTS => {
                    // The constants of a function number their parts like everything else, so they go in one list.
                    let own = std::mem::take(&mut b.values);
                    b.values = b.m.constants(c, own)?;
                }
                Item::Block(_) => {}
                Item::Record(r) if r.code == 1 => count = r.op(0)? as usize,
                // Places in the source.
                Item::Record(r) if matches!(r.code, 33 | 35) => {}
                Item::Record(r) => {
                    if closed {
                        blocks.push(CodeBlock { code: Vec::new(), end: End::Unreachable });
                        closed = false;
                    }
                    let last = blocks.last_mut().unwrap();
                    if let Some(end) = b.end(r)? {
                        last.end = end;
                        closed = true;
                    } else {
                        let (op, ty) = b.instruction(r)?;
                        let result = (*b.m.ty(ty) != Type::Void).then(|| b.push(ty));
                        last.code.push(Instruction { op, result });
                    }
                }
            }
        }
        let labels_exist = blocks.iter().all(|b| b.end.targets().iter().all(|&t| t < blocks.len()));
        if blocks.len() != count || !labels_exist {
            return Err(error!("function with {} blocks of {count}", blocks.len()));
        }
        let values = b.values;
        self.functions[index].values = values;
        self.functions[index].blocks = blocks;
        Ok(())
    }
}

impl End {
    /// Where it can go, without repeating.
    pub fn targets(&self) -> Vec<Label> {
        let mut all = match self {
            End::Return(_) | End::Unreachable => Vec::new(),
            End::Jump(l) => vec![*l],
            End::Branch(_, a, b) => vec![*a, *b],
            End::Switch(_, rest, cases) => cases.iter().map(|c| c.1).chain([*rest]).collect(),
        };
        let mut seen = Vec::new();
        all.retain(|l| !seen.contains(l) && { seen.push(*l); true });
        all
    }
}

/// The function that is being read.
struct Body<'a> {
    m: &'a mut Module,
    base: usize,
    values: Vec<ValueInfo>,
}

/// Takes the fields of a record in order.
struct Fields<'a> {
    r: &'a Record,
    at: usize,
}

impl Fields<'_> {
    fn next(&mut self) -> Result<u64> {
        self.at += 1;
        self.r.op(self.at - 1)
    }
    fn left(&self) -> usize {
        self.r.ops.len().saturating_sub(self.at)
    }
}

impl Body<'_> {
    fn push(&mut self, ty: TypeId) -> Value {
        self.values.push(ValueInfo { ty, origin: Origin::Run });
        self.now() - 1
    }

    fn now(&self) -> usize {
        self.base + self.values.len()
    }

    /// Values are named by how far back they are.
    fn plain(&self, f: &mut Fields) -> Result<Value> {
        Ok((self.now() as u32).wrapping_sub(f.next()? as u32) as Value)
    }

    /// A value, followed by its type if it comes later in the code.
    fn typed(&self, f: &mut Fields) -> Result<(Value, TypeId)> {
        let v = self.plain(f)?;
        if v >= self.now() {
            return Ok((v, f.next()? as TypeId));
        }
        let info = self.m.values.get(v).or_else(|| self.values.get(v - self.base));
        Ok((v, info.ok_or_else(|| error!("value {v} does not exist"))?.ty))
    }

    fn end(&self, r: &Record) -> Result<Option<End>> {
        let mut f = Fields { r, at: 0 };
        Ok(Some(match r.code {
            10 if r.ops.is_empty() => End::Return(None),
            10 => End::Return(Some(self.typed(&mut f)?.0)),
            11 if r.ops.len() == 1 => End::Jump(f.next()? as Label),
            11 => {
                let (yes, no) = (f.next()? as Label, f.next()? as Label);
                End::Branch(self.plain(&mut f)?, yes, no)
            }
            12 => {
                f.next()?;
                let on = self.plain(&mut f)?;
                let rest = f.next()? as Label;
                let mut cases = Vec::new();
                while f.left() >= 2 {
                    // The cases are named by their number, not by how far back they are.
                    let v = f.next()? as Value;
                    let info = self.m.values.get(v).or_else(|| self.values.get(v.checked_sub(self.base)?));
                    let case = match info.map(|i| &i.origin) {
                        Some(Origin::Bits(b)) => *b,
                        Some(Origin::Zero) => 0,
                        _ => return Err(error!("a case is not a constant")),
                    };
                    cases.push((case, f.next()? as Label));
                }
                End::Switch(on, rest, cases)
            }
            15 => End::Unreachable,
            _ => return Ok(None),
        }))
    }

    /// Type of a comparison of values of type `ty`.
    fn truth(&mut self, ty: TypeId) -> TypeId {
        let one = self.m.find(Type::Int(1));
        match *self.m.ty(ty) {
            Type::Vector(n, _) => self.m.find(Type::Vector(n, one)),
            _ => one,
        }
    }

    fn element(&self, ty: TypeId, index: u32) -> Result<TypeId> {
        match self.m.ty(ty) {
            Type::Vector(_, e) | Type::Array(_, e) => Ok(*e),
            Type::Struct { fields, .. } => fields.get(index as usize).copied().ok_or_else(|| error!("no field {index}")),
            _ => Err(error!("type {ty} has no parts")),
        }
    }

    fn instruction(&mut self, r: &Record) -> Result<(Op, TypeId)> {
        let f = &mut Fields { r, at: 0 };
        Ok(match r.code {
            2 => {
                let (a, ty) = self.typed(f)?;
                let b = self.plain(f)?;
                (Op::Binary(f.next()? as u32, a, b), ty)
            }
            3 => {
                let (a, _) = self.typed(f)?;
                let ty = f.next()? as TypeId;
                (Op::Cast(f.next()? as u32, a), ty)
            }
            56 => {
                let (a, ty) = self.typed(f)?;
                (Op::Negate(a), ty)
            }
            58 => {
                let (a, ty) = self.typed(f)?;
                (Op::Freeze(a), ty)
            }
            6 => {
                let (a, ty) = self.typed(f)?;
                (Op::Extract(a, self.typed(f)?.0), self.element(ty, 0)?)
            }
            7 => {
                let (a, ty) = self.typed(f)?;
                let v = self.plain(f)?;
                (Op::Insert(a, v, self.typed(f)?.0), ty)
            }
            8 => {
                let (a, ty) = self.typed(f)?;
                let b = self.plain(f)?;
                let (mask, mask_ty) = self.typed(f)?;
                let Type::Vector(n, _) = *self.m.ty(mask_ty) else { return Err(error!("order that is not a vector")) };
                let e = self.element(ty, 0)?;
                (Op::Shuffle(a, b, mask), self.m.find(Type::Vector(n, e)))
            }
            29 => {
                let (a, ty) = self.typed(f)?;
                let b = self.plain(f)?;
                (Op::Select(self.typed(f)?.0, a, b), ty)
            }
            9 | 28 => {
                let (a, ty) = self.typed(f)?;
                let b = self.plain(f)?;
                (Op::Compare(f.next()? as u32, a, b), self.truth(ty))
            }
            43 => {
                f.next()?;
                let step = f.next()? as TypeId;
                let (start, ty) = self.typed(f)?;
                let mut indices = Vec::new();
                while f.left() > 0 {
                    indices.push(self.typed(f)?.0);
                }
                (Op::Address(step, start, indices), ty)
            }
            20 => {
                let (a, _) = self.typed(f)?;
                (Op::Load(a), f.next()? as TypeId)
            }
            44 => {
                let (to, _) = self.typed(f)?;
                (Op::Store(to, self.typed(f)?.0), self.m.find(Type::Void))
            }
            26 | 27 => {
                let (a, ty) = self.typed(f)?;
                let part = if r.code == 27 { Some(self.typed(f)?.0) } else { None };
                let path: Vec<u32> = r.ops[f.at..].iter().map(|&i| i as u32).collect();
                match part {
                    Some(part) => (Op::SetField(a, part, path), ty),
                    None => {
                        let inner = path.iter().try_fold(ty, |t, &i| self.element(t, i))?;
                        (Op::Field(a, path), inner)
                    }
                }
            }
            16 => {
                let ty = f.next()? as TypeId;
                let mut from = Vec::new();
                while f.left() >= 2 {
                    let v = (self.now() as i64).wrapping_sub(signed(f.next()?));
                    from.push((v as Value, f.next()? as Label));
                }
                (Op::Phi(from), ty)
            }
            19 => {
                let ty = f.next()? as TypeId;
                f.next()?;
                f.next()?;
                if f.next()? >> 6 & 1 == 0 {
                    return Err(error!("variable without its type"));
                }
                (Op::Local(ty), self.m.pointer(0))
            }
            34 => {
                f.next()?;
                let flags = f.next()?;
                if flags >> 17 & 1 != 0 {
                    f.next()?;
                }
                if flags >> 15 & 1 == 0 {
                    return Err(error!("call without the type of the function"));
                }
                let ty = f.next()? as TypeId;
                let Type::Function { result, arguments } = self.m.ty(ty).clone() else {
                    return Err(error!("call to something that is not a function"));
                };
                let (callee, _) = self.typed(f)?;
                let values = arguments.iter().map(|_| self.plain(f)).collect::<Result<Vec<_>>>()?;
                (Op::Call(callee, values), result)
            }
            other => return Err(error!("instruction {other} not supported")),
        })
    }
}
