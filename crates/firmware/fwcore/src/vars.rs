//! UEFI variable store in one flat byte buffer.
//!
//! The runtime services use it after the OS has moved the firmware to other virtual addresses, so it holds offsets
//! only (no pointers), never allocates and never panics.
//!
//! Record: `size:u32 | attributes:u32 | data_len:u32 | name_len:u32 (bytes) | guid[16] | name | data`, size a multiple
//! of 8. A zero size ends the list.

pub const NON_VOLATILE: u32 = 1;
pub const BOOT_ACCESS: u32 = 2;
pub const RUNTIME_ACCESS: u32 = 4;
/// Time-based authenticated: only the firmware sets such a variable here.
pub const AUTHENTICATED: u32 = 0x20;
const APPEND: u32 = 0x40;
const HEADER: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VarError {
    NotFound,
    /// The caller's buffer must have this many bytes.
    TooSmall(usize),
    Full,
    Invalid,
}

pub struct VarStore<const N: usize> {
    buf: [u8; N],
    used: usize,
    /// Changes whenever a non-volatile variable does.
    pub generation: u32,
}

#[derive(Clone, Copy)]
struct Rec {
    at: usize,
    size: usize,
    attrs: u32,
    data: usize,
    name: usize,
}

impl<const N: usize> VarStore<N> {
    pub const fn new() -> Self {
        Self { buf: [0; N], used: 0, generation: 0 }
    }

    fn word(&self, at: usize) -> u32 {
        match self.buf.get(at..at.wrapping_add(4)) {
            Some(&[a, b, c, d]) => u32::from_le_bytes([a, b, c, d]),
            _ => 0,
        }
    }

    fn rec(&self, at: usize) -> Option<Rec> {
        if at >= self.used {
            return None;
        }
        let r = Rec { at, size: self.word(at) as usize, attrs: self.word(at + 4), data: self.word(at + 8) as usize, name: self.word(at + 12) as usize };
        (r.size >= HEADER && r.size <= self.used - at && r.data <= r.size && r.name <= r.size && HEADER + r.data + r.name <= r.size).then_some(r)
    }

    fn bytes(&self, at: usize, len: usize) -> &[u8] {
        self.buf.get(at..at.wrapping_add(len)).unwrap_or(&[])
    }

    fn matches(&self, r: &Rec, guid: &[u8; 16], name: &[u8]) -> bool {
        same(self.bytes(r.at + 16, 16), guid) && same(self.bytes(r.at + HEADER, r.name), name)
    }

    fn find(&self, guid: &[u8; 16], name: &[u8]) -> Option<Rec> {
        let mut at = 0;
        while let Some(r) = self.rec(at) {
            if self.matches(&r, guid, name) {
                return Some(r);
            }
            at += r.size;
        }
        None
    }

    fn visible(r: &Rec, runtime: bool) -> bool {
        !runtime || r.attrs & RUNTIME_ACCESS != 0
    }

    /// `name` is the UTF-16 name in bytes, without its terminator. Returns the attributes and the data.
    pub fn get(&self, guid: &[u8; 16], name: &[u8], runtime: bool) -> Option<(u32, &[u8])> {
        let r = self.find(guid, name).filter(|r| Self::visible(r, runtime))?;
        Some((r.attrs, self.bytes(r.at + HEADER + r.name, r.data)))
    }

    /// The variable after `(guid, name)`; the first one when `name` is empty.
    pub fn next(&self, guid: &[u8; 16], name: &[u8], runtime: bool) -> Result<(&[u8], &[u8]), VarError> {
        let mut at = if name.is_empty() {
            0
        } else {
            let r = self.find(guid, name).ok_or(VarError::Invalid)?;
            r.at + r.size
        };
        while let Some(r) = self.rec(at) {
            if Self::visible(&r, runtime) {
                return Ok((self.bytes(at + 16, 16), self.bytes(at + HEADER, r.name)));
            }
            at += r.size;
        }
        Err(VarError::NotFound)
    }

    /// Creates, replaces, appends to or (with no data or no access attributes) deletes a variable.
    pub fn set(&mut self, guid: &[u8; 16], name: &[u8], attrs: u32, data: &[u8], runtime: bool) -> Result<(), VarError> {
        let append = attrs & APPEND != 0;
        let mut attrs = attrs & !APPEND;
        if name.is_empty() || name.len() % 2 != 0 || attrs & !(7 | AUTHENTICATED) != 0 || (attrs & RUNTIME_ACCESS != 0 && attrs & BOOT_ACCESS == 0) {
            return Err(VarError::Invalid);
        }
        let old = self.find(guid, name).filter(|r| Self::visible(r, runtime));
        if append && data.is_empty() {
            return Ok(());
        }
        let delete = !append && (data.is_empty() || attrs & (BOOT_ACCESS | RUNTIME_ACCESS) == 0);
        if delete {
            let r = old.ok_or(VarError::NotFound)?;
            self.remove(r);
            return Ok(());
        }
        if runtime && attrs & (RUNTIME_ACCESS | NON_VOLATILE) != RUNTIME_ACCESS | NON_VOLATILE {
            return Err(VarError::Invalid);
        }
        let kept = match old {
            Some(r) if append => r.data,
            _ => 0,
        };
        if let Some(r) = old {
            if append && attrs == 0 {
                attrs = r.attrs;
            }
            if attrs != r.attrs {
                return Err(VarError::Invalid);
            }
        }
        // The new record goes to the end before the old one is removed, so a full store loses nothing.
        let total = kept.saturating_add(data.len());
        let size = HEADER.saturating_add(name.len()).saturating_add(total).saturating_add(7) & !7;
        let at = self.used;
        if total > N || size > N - at {
            return Err(VarError::Full);
        }
        let header = [size as u32, attrs, total as u32, name.len() as u32];
        for (i, v) in header.iter().enumerate() {
            self.put(at + i * 4, &v.to_le_bytes());
        }
        self.put(at + 16, guid);
        self.put(at + HEADER, name);
        let body = at + HEADER + name.len();
        if let Some(r) = old {
            let from = r.at + HEADER + r.name;
            for i in 0..kept {
                let b = self.buf.get(from + i).copied().unwrap_or(0);
                self.put(body + i, &[b]);
            }
        }
        self.put(body + kept, data);
        self.used = at + size;
        if attrs & NON_VOLATILE != 0 {
            self.generation = self.generation.wrapping_add(1);
        }
        if let Some(r) = old {
            self.remove(r);
        }
        Ok(())
    }

    fn put(&mut self, at: usize, data: &[u8]) {
        for (i, b) in data.iter().enumerate() {
            if let Some(d) = self.buf.get_mut(at + i) {
                *d = *b;
            }
        }
    }

    fn remove(&mut self, r: Rec) {
        let mut i = r.at;
        while i + r.size < self.used {
            let b = self.buf.get(i + r.size).copied().unwrap_or(0);
            self.put(i, &[b]);
            i += 1;
        }
        self.used -= r.size;
        if r.attrs & NON_VOLATILE != 0 {
            self.generation = self.generation.wrapping_add(1);
        }
    }

    pub fn free(&self) -> usize {
        N - self.used
    }

    pub const fn capacity(&self) -> usize {
        N
    }
}

/// A variable as the host keeps it (`devices::nvram`).
pub struct Saved<'a> {
    pub attrs: u32,
    pub guid: &'a [u8; 16],
    pub name: &'a [u8],
    pub data: &'a [u8],
}

/// The first variable of `raw` and what comes after it.
pub fn saved(raw: &[u8]) -> Option<(Saved<'_>, &[u8])> {
    let (attrs, rest) = raw.split_first_chunk()?;
    let (data, rest) = rest.split_first_chunk()?;
    let (name, rest) = rest.split_first_chunk()?;
    let (guid, rest) = rest.split_first_chunk()?;
    let (name, rest) = rest.split_at_checked(u32::from_le_bytes(*name) as usize)?;
    let (data, rest) = rest.split_at_checked(u32::from_le_bytes(*data) as usize)?;
    Some((Saved { attrs: u32::from_le_bytes(*attrs), guid, name, data }, rest))
}

fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x == y)
}

#[cfg(test)]
mod tests {
    use super::*;

    const G: [u8; 16] = [7; 16];
    const RT: u32 = NON_VOLATILE | BOOT_ACCESS | RUNTIME_ACCESS;

    fn n(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect()
    }

    #[test]
    fn set_get_replace_append_delete() {
        let mut s = VarStore::<1024>::new();
        s.set(&G, &n("A"), RT, b"one", false).unwrap();
        s.set(&G, &n("Boot"), BOOT_ACCESS, b"early", false).unwrap();
        s.set(&G, &n("A"), RT, b"three", true).unwrap();
        s.set(&G, &n("A"), RT | APPEND, b"!!", true).unwrap();
        assert_eq!(s.get(&G, &n("A"), true), Some((RT, &b"three!!"[..])));
        assert_eq!(s.get(&G, &n("Boot"), true), None);
        assert_eq!(s.get(&G, &n("Boot"), false).unwrap().1, b"early");
        assert_eq!(s.get(&[0; 16], &n("A"), false), None);
        assert_eq!(s.set(&G, &n("B"), BOOT_ACCESS, b"x", true), Err(VarError::Invalid));
        s.set(&G, &n("A"), RT, b"", true).unwrap();
        assert_eq!(s.set(&G, &n("A"), RT, b"", true), Err(VarError::NotFound));
        assert_eq!(s.get(&G, &n("A"), false), None);
    }

    #[test]
    fn reads_what_the_host_kept() {
        let raw = [&7u32.to_le_bytes()[..], &3u32.to_le_bytes(), &2u32.to_le_bytes(), &G, b"n\0", b"abc", b"rest"].concat();
        let (v, rest) = saved(&raw).unwrap();
        assert_eq!((v.attrs, v.guid, v.name, v.data, rest), (7, &G, &b"n\0"[..], &b"abc"[..], &b"rest"[..]));
        assert!(saved(&raw[..32]).is_none() && saved(rest).is_none());
    }

    #[test]
    fn enumerates_and_reports_full() {
        let mut s = VarStore::<256>::new();
        for name in ["X", "Y", "Z"] {
            s.set(&G, &n(name), if name == "Y" { BOOT_ACCESS } else { RT }, b"12345678", false).unwrap();
        }
        let list = |s: &VarStore<256>, rt| {
            let (mut out, mut cur) = (Vec::new(), Vec::new());
            while let Ok((_, name)) = s.next(&G, &cur, rt) {
                cur = name.to_vec();
                out.push(cur[0] as char);
            }
            out
        };
        assert_eq!(list(&s, false), ['X', 'Y', 'Z']);
        assert_eq!(list(&s, true), ['X', 'Z']);
        assert_eq!(s.next(&G, &n("nope"), false), Err(VarError::Invalid));
        assert_eq!(s.set(&G, &n("X"), RT, &[1; 200], false), Err(VarError::Full));
        assert_eq!(s.get(&G, &n("X"), false).unwrap().1, b"12345678");
    }
}
