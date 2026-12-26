//! The host side of the UEFI variables that outlive a restart (see "UEFI variables" in `docs/platform.md`).
//!
//! The firmware sends every change as one record and gets all of them back at the next start. Record, little endian:
//! `attributes:u32 | data_len:u32 | name_len:u32 (bytes) | guid[16] | name (UTF-16) | data`. No data = deleted.

use std::collections::BTreeMap;
use std::path::PathBuf;

/// What the firmware's store can hold.
pub const LIMIT: usize = 128 << 10;
const HEADER: usize = 28;

#[derive(Default)]
pub struct Nvram {
    /// `None` keeps them only until the program ends.
    path: Option<PathBuf>,
    vars: BTreeMap<([u8; 16], Vec<u8>), (u32, Vec<u8>)>,
}

impl Nvram {
    /// Variables in the file `path`, which appears with the first change. A damaged file counts up to the damage.
    pub fn open(path: Option<PathBuf>) -> std::io::Result<Self> {
        let raw = match path.as_ref().map(std::fs::read) {
            Some(Err(e)) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            Some(Ok(raw)) => raw,
            _ => vec![],
        };
        let mut n = Self { path, ..Default::default() };
        let mut rest = &raw[..];
        while let Some(size) = n.apply(rest) {
            rest = &rest[size..];
        }
        if !rest.is_empty() {
            log::warn!("the last {} bytes of the UEFI variables are damaged", rest.len());
        }
        Ok(n)
    }

    /// Takes the first record of `raw` and returns its size.
    fn apply(&mut self, raw: &[u8]) -> Option<usize> {
        let word = |at: usize| raw.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
        let (attrs, data, name) = (word(0)?, word(4)? as usize, word(8)? as usize);
        let guid = raw.get(12..HEADER)?.try_into().unwrap();
        if name == 0 || name > LIMIT || data > LIMIT {
            return None;
        }
        let (name, data) = raw.get(HEADER..HEADER + name + data)?.split_at(name);
        let key = (guid, name.to_vec());
        if data.is_empty() {
            self.vars.remove(&key);
        } else {
            self.vars.insert(key, (attrs, data.to_vec()));
        }
        Some(HEADER + name.len() + data.len())
    }

    /// All the records.
    pub fn bytes(&self) -> Vec<u8> {
        let mut out = vec![];
        for ((guid, name), (attrs, data)) in &self.vars {
            for v in [*attrs, data.len() as u32, name.len() as u32] {
                out.extend(v.to_le_bytes());
            }
            out.extend([&guid[..], name, data].concat());
        }
        out
    }

    /// One change from the firmware, saved before this returns.
    pub fn change(&mut self, record: &[u8]) -> Result<(), String> {
        let mut alone = Self::default();
        if alone.apply(record) != Some(record.len()) {
            return Err("bad record".into());
        }
        self.apply(record);
        let Some(path) = &self.path else { return Ok(()) };
        // Whole or not at all, also if the PC goes off in the middle.
        let new = path.with_added_extension("new");
        std::fs::write(&new, self.bytes()).and_then(|()| std::fs::rename(&new, path)).map_err(|e| {
            log::warn!("cannot save the UEFI variables: {e}");
            e.to_string()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(name: &str, data: &[u8]) -> Vec<u8> {
        let name: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
        [&7u32.to_le_bytes()[..], &(data.len() as u32).to_le_bytes(), &(name.len() as u32).to_le_bytes(), &[9; 16], &name, data].concat()
    }

    #[test]
    fn survives_a_restart() {
        let path = std::env::temp_dir().join(format!("sharpnessvm-nvram-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut n = Nvram::open(Some(path.clone())).unwrap();
        for (name, data) in [("a", &b"1"[..]), ("b", b"22"), ("a", b"333"), ("b", b"")] {
            n.change(&record(name, data)).unwrap();
        }
        assert_eq!(n.bytes(), record("a", b"333"));
        assert!(n.change(&record("c", b"4")[..20]).is_err());
        assert!(n.change(&[record("c", b"4"), vec![0]].concat()).is_err());
        assert_eq!(Nvram::open(Some(path.clone())).unwrap().bytes(), record("a", b"333"));
        std::fs::write(&path, [record("a", b"333"), record("z", b"5")[..30].to_vec()].concat()).unwrap();
        assert_eq!(Nvram::open(Some(path.clone())).unwrap().bytes(), record("a", b"333"));
        std::fs::remove_file(&path).unwrap();
    }
}
