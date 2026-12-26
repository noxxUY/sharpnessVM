//! The container of a compiled shader.

use crate::interface::{Interface, Stage};
use crate::module::Module;
use crate::{Result, bitcode, error, interface};

/// A shader ready to be translated.
pub struct Shader {
    pub name: String,
    stage: Stage,
    pub interface: Interface,
    pub(crate) module: Module,
}

impl Shader {
    /// Reads a library with a single function, as the guest sends them.
    pub fn read(library: &[u8]) -> Result<Self> {
        let u64_at = |at: usize| library.get(at..at.checked_add(8)?).map(|b| u64::from_le_bytes(b.try_into().unwrap()) as usize);
        if !library.starts_with(b"MTLB") {
            return Err(error!("not a library of Metal"));
        }
        let part = |at: usize| {
            let (offset, size) = (u64_at(at)?, u64_at(at + 8)?);
            library.get(offset..offset.checked_add(size)?)
        };
        let functions = part(0x18).ok_or_else(|| error!("library without functions"))?;
        let code = part(0x48).ok_or_else(|| error!("library without code"))?;
        // Tags of the first function: four letters, 16-bit size, data.
        let mut at = 8;
        let (mut name, mut stage, mut offset) = (String::new(), None, 0);
        while let Some(tag) = functions.get(at..at + 4).filter(|t| *t != b"ENDT") {
            let size = functions.get(at + 4..at + 6).map_or(0, |b| usize::from(u16::from_le_bytes([b[0], b[1]])));
            let data = functions.get(at + 6..at + 6 + size).ok_or_else(|| error!("tag past the end"))?;
            match tag {
                b"NAME" => name = String::from_utf8_lossy(data).trim_end_matches('\0').to_string(),
                b"TYPE" => stage = data.first().and_then(|&t| Stage::from_metal(t)),
                b"OFFT" if size >= 24 => offset = u64::from_le_bytes(data[16..24].try_into().unwrap()) as usize,
                _ => {}
            }
            at += 6 + size;
        }
        let stage = stage.ok_or_else(|| error!("{name} is neither a vertex, a fragment nor a kernel function"))?;
        let module = Module::read(&bitcode::read(code.get(offset..).unwrap_or_default())?)?;
        let interface = interface::read(&module, stage)?;
        Ok(Self { name, stage, interface, module })
    }

    pub fn stage(&self) -> Stage {
        self.stage
    }
}
