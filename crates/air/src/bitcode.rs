//! The LLVM bitstream: blocks of records, with abbreviations that say how the fields are packed.

use std::collections::HashMap;
use std::rc::Rc;

use crate::{Result, error};

#[derive(Debug, Default)]
pub struct Block {
    pub id: u32,
    pub items: Vec<Item>,
}

#[derive(Debug)]
pub enum Item {
    Block(Block),
    Record(Record),
}

#[derive(Debug, Default)]
pub struct Record {
    pub code: u32,
    pub ops: Vec<u64>,
    pub blob: Vec<u8>,
}

impl Block {
    pub fn blocks(&self, id: u32) -> impl Iterator<Item = &Block> {
        self.items.iter().filter_map(move |i| match i {
            Item::Block(b) if b.id == id => Some(b),
            _ => None,
        })
    }
    pub fn records(&self) -> impl Iterator<Item = &Record> {
        self.items.iter().filter_map(|i| match i {
            Item::Record(r) => Some(r),
            _ => None,
        })
    }
}

impl Record {
    pub fn op(&self, i: usize) -> Result<u64> {
        self.ops.get(i).copied().ok_or_else(|| error!("record {} has no field {i}", self.code))
    }
}

#[derive(Debug, Clone, Copy)]
enum Field {
    Literal(u64),
    Fixed(u32),
    Vbr(u32),
    Array,
    Char6,
    Blob,
}

type Abbreviation = Rc<Vec<Field>>;

const MAX_DEPTH: u32 = 32;
const BLOCK_INFO: u32 = 0;

struct Reader<'a> {
    data: &'a [u8],
    /// Position in bits.
    at: usize,
    /// Abbreviations BLOCKINFO gives to every block of a kind.
    shared: HashMap<u32, Vec<Abbreviation>>,
}

/// The blocks at the top of `data`: identification, module, table of names.
pub fn read(mut data: &[u8]) -> Result<Vec<Block>> {
    let word = |d: &[u8], at: usize| d.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    if word(data, 0) == Some(0x0B17_C0DE) {
        let (start, size) = (word(data, 8).unwrap_or(0) as usize, word(data, 12).unwrap_or(0) as usize);
        data = start.checked_add(size).and_then(|end| data.get(start..end)).ok_or_else(|| error!("wrapper past the end"))?;
    }
    if word(data, 0) != Some(0xDEC0_4342) {
        return Err(error!("not LLVM bitcode"));
    }
    let mut r = Reader { data, at: 32, shared: HashMap::new() };
    let mut blocks = Vec::new();
    while r.at + 32 <= data.len() * 8 {
        if r.fixed(2)? != 1 {
            break;
        }
        blocks.push(r.block(0)?);
    }
    Ok(blocks)
}

impl Reader<'_> {
    fn fixed(&mut self, bits: u32) -> Result<u64> {
        let mut v = 0;
        for i in 0..bits.min(64) as usize {
            // Whole bytes at once when possible; most fields are a few bits.
            let bit = self.at + i;
            let byte = self.data.get(bit / 8).ok_or_else(|| error!("bitcode ends early"))?;
            v |= u64::from(byte >> (bit % 8) & 1) << i;
        }
        self.at += bits as usize;
        Ok(v)
    }

    fn vbr(&mut self, bits: u32) -> Result<u64> {
        if !(2..=32).contains(&bits) {
            return Err(error!("field of {bits} bits"));
        }
        let more = 1 << (bits - 1);
        let (mut v, mut shift) = (0, 0);
        loop {
            let part = self.fixed(bits)?;
            if shift < 64 {
                v |= (part & (more - 1)) << shift;
            }
            shift += bits - 1;
            if part & more == 0 {
                return Ok(v);
            }
        }
    }

    fn align(&mut self) {
        self.at = self.at.next_multiple_of(32);
    }

    /// Reads a block whose ENTER_SUBBLOCK code was just read.
    fn block(&mut self, depth: u32) -> Result<Block> {
        if depth > MAX_DEPTH {
            return Err(error!("too many blocks inside others"));
        }
        let id = self.vbr(8)? as u32;
        let width = self.vbr(4)? as u32;
        self.align();
        self.fixed(32)?;
        let mut abbreviations = self.shared.get(&id).cloned().unwrap_or_default();
        let mut block = Block { id, items: Vec::new() };
        // The kind of block BLOCKINFO is talking about.
        let mut about = None;
        loop {
            match self.fixed(width)? {
                0 => {
                    self.align();
                    return Ok(block);
                }
                1 => block.items.push(Item::Block(self.block(depth + 1)?)),
                2 => {
                    let a = Rc::new(self.definition()?);
                    match about {
                        Some(kind) if id == BLOCK_INFO => self.shared.entry(kind).or_default().push(a),
                        _ => abbreviations.push(a),
                    }
                }
                3 => {
                    let code = self.vbr(6)? as u32;
                    let count = self.vbr(6)?;
                    let ops = (0..count).map(|_| self.vbr(6)).collect::<Result<Vec<_>>>()?;
                    if id == BLOCK_INFO && code == 1 {
                        about = ops.first().map(|&k| k as u32);
                    }
                    block.items.push(Item::Record(Record { code, ops, blob: Vec::new() }));
                }
                n => {
                    let a = abbreviations.get(n as usize - 4).cloned().ok_or_else(|| error!("abbreviation {n} not defined"))?;
                    block.items.push(Item::Record(self.abbreviated(&a)?));
                }
            }
        }
    }

    fn definition(&mut self) -> Result<Vec<Field>> {
        let count = self.vbr(5)?;
        (0..count)
            .map(|_| {
                if self.fixed(1)? != 0 {
                    return Ok(Field::Literal(self.vbr(8)?));
                }
                Ok(match self.fixed(3)? {
                    1 => Field::Fixed(self.vbr(5)? as u32),
                    2 => Field::Vbr(self.vbr(5)? as u32),
                    3 => Field::Array,
                    4 => Field::Char6,
                    5 => Field::Blob,
                    e => return Err(error!("encoding {e}")),
                })
            })
            .collect()
    }

    fn scalar(&mut self, f: Field) -> Result<u64> {
        const CHARS: &[u8; 64] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789._";
        match f {
            Field::Literal(v) => Ok(v),
            Field::Fixed(0) | Field::Vbr(0) => Ok(0),
            Field::Fixed(n) => self.fixed(n),
            Field::Vbr(n) => self.vbr(n),
            Field::Char6 => Ok(u64::from(CHARS[self.fixed(6)? as usize])),
            Field::Array | Field::Blob => Err(error!("list inside a list")),
        }
    }

    fn abbreviated(&mut self, fields: &[Field]) -> Result<Record> {
        let (mut ops, mut blob) = (Vec::new(), Vec::new());
        let mut i = 0;
        while i < fields.len() {
            match fields[i] {
                Field::Array => {
                    let element = *fields.get(i + 1).ok_or_else(|| error!("list of nothing"))?;
                    for _ in 0..self.vbr(6)? {
                        ops.push(self.scalar(element)?);
                    }
                    i += 1;
                }
                Field::Blob => {
                    let size = self.vbr(6)? as usize;
                    self.align();
                    let start = self.at / 8;
                    let end = start.checked_add(size).filter(|&e| e <= self.data.len());
                    blob = self.data[start..end.ok_or_else(|| error!("bytes past the end"))?].to_vec();
                    self.at += size * 8;
                    self.align();
                }
                f => ops.push(self.scalar(f)?),
            }
            i += 1;
        }
        if ops.is_empty() {
            return Err(error!("record without a code"));
        }
        Ok(Record { code: ops.remove(0) as u32, ops, blob })
    }
}

/// The lengths at the start of the strings of the metadata.
pub fn lengths(blob: &[u8], count: usize) -> Result<Vec<usize>> {
    let mut r = Reader { data: blob, at: 0, shared: HashMap::new() };
    (0..count).map(|_| Ok(r.vbr(6)? as usize)).collect()
}
