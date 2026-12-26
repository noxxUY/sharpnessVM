//! QEMU-compatible fw_cfg (legacy I/O interface): selector at port 0x510 (offset 0),
//! data at 0x511 (offset 1). See `docs/platform.md`.

use std::collections::BTreeMap;

use crate::Device;

pub const SIGNATURE: u16 = 0x0000;
pub const ID: u16 = 0x0001;
pub const NB_CPUS: u16 = 0x0005;
pub const FILE_DIR: u16 = 0x0019;
const FIRST_FILE: u16 = 0x0020;

/// Takes what the guest wrote and returns the answer, empty if all went well.
pub type OnWrite = Box<dyn FnMut(&[u8]) -> String + Send>;

/// An item the guest writes to. Selecting it starts over; the first read after writing hands the text over, and reads
/// give the answer: its length (u32, little endian) and its bytes.
struct Inbox {
    select: u16,
    text: Vec<u8>,
    limit: usize,
    answered: bool,
    on_write: OnWrite,
}

#[derive(Default)]
pub struct FwCfg {
    items: BTreeMap<u16, Vec<u8>>,
    files: Vec<(String, u16)>,
    selected: u16,
    offset: usize,
    inboxes: Vec<Inbox>,
}

impl FwCfg {
    pub fn new(cpu_count: u16) -> Self {
        let mut c = Self::default();
        c.items.insert(SIGNATURE, b"QEMU".to_vec());
        c.items.insert(ID, 1u32.to_le_bytes().to_vec());
        c.items.insert(NB_CPUS, cpu_count.to_le_bytes().to_vec());
        c.rebuild_dir();
        c
    }

    pub fn add_file(&mut self, name: &str, data: Vec<u8>) {
        assert!(name.len() < 56, "fw_cfg file name too long: {name}");
        let select = FIRST_FILE + self.files.len() as u16;
        self.files.push((name.to_string(), select));
        self.items.insert(select, data);
        self.rebuild_dir();
    }

    /// A file the guest can write up to `limit` bytes to.
    pub fn add_inbox(&mut self, name: &str, limit: usize, on_write: OnWrite) {
        let select = FIRST_FILE + self.files.len() as u16;
        self.add_file(name, vec![]);
        self.inboxes.push(Inbox { select, text: vec![], limit, answered: false, on_write });
    }

    fn rebuild_dir(&mut self) {
        let mut dir = (self.files.len() as u32).to_be_bytes().to_vec();
        for (name, select) in &self.files {
            dir.extend((self.items[select].len() as u32).to_be_bytes());
            dir.extend(select.to_be_bytes());
            dir.extend([0u8; 2]);
            let mut n = [0u8; 56];
            n[..name.len()].copy_from_slice(name.as_bytes());
            dir.extend(n);
        }
        self.items.insert(FILE_DIR, dir);
    }
}

impl Device for FwCfg {
    fn read(&mut self, offset: u64, data: &mut [u8]) {
        if offset != 1 {
            data.fill(0);
            return;
        }
        if let Some(i) = self.inboxes.iter_mut().find(|i| i.select == self.selected && !i.answered) {
            i.answered = true;
            let answer = if i.text.len() > i.limit { "too long".into() } else { (i.on_write)(&i.text) };
            self.offset = 0;
            self.items.insert(i.select, [&(answer.len() as u32).to_le_bytes(), answer.as_bytes()].concat());
        }
        for b in data.iter_mut() {
            *b = self.items.get(&self.selected).and_then(|v| v.get(self.offset)).copied().unwrap_or(0);
            self.offset += 1;
        }
    }

    fn write(&mut self, offset: u64, data: &[u8]) {
        if offset == 0 && data.len() >= 2 {
            self.selected = u16::from_le_bytes([data[0], data[1]]);
            self.offset = 0;
            if let Some(i) = self.inboxes.iter_mut().find(|i| i.select == self.selected) {
                i.text.clear();
                i.answered = false;
            }
        } else if offset == 1 {
            if let Some(i) = self.inboxes.iter_mut().find(|i| i.select == self.selected && !i.answered && i.text.len() <= i.limit) {
                i.text.extend(data);
            }
        }
    }
}

/// `etc/e820` payload: `{ u64 addr, u64 len, u32 type }` per entry.
pub fn e820(entries: &[(u64, u64, u32)]) -> Vec<u8> {
    let mut v = Vec::new();
    for &(addr, len, ty) in entries {
        v.extend(addr.to_le_bytes());
        v.extend(len.to_le_bytes());
        v.extend(ty.to_le_bytes());
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_item(c: &mut FwCfg, sel: u16, n: usize) -> Vec<u8> {
        c.write(0, &sel.to_le_bytes());
        let mut out = vec![0u8; n];
        for b in out.iter_mut() {
            let mut x = [0u8];
            c.read(1, &mut x);
            *b = x[0];
        }
        out
    }

    #[test]
    fn inbox() {
        let mut c = FwCfg::new(1);
        c.add_file("a", vec![1]);
        c.add_inbox("in", 8, Box::new(|t| if t == b"hola" { String::new() } else { format!("no {}", t.len()) }));
        c.add_inbox("other", 8, Box::new(|_| "wrong one".into()));
        let mut send = |text: &[u8]| {
            c.write(0, &0x21u16.to_le_bytes());
            text.iter().for_each(|b| c.write(1, &[*b]));
            let mut out = [0; 8];
            out.iter_mut().for_each(|b| c.read(1, std::slice::from_mut(b)));
            c.write(1, b"x"); // after the answer: ignored
            out
        };
        assert_eq!(send(b"hola"), [0; 8]);
        assert_eq!(&send(b"abc"), b"\x04\0\0\0no 3");
        assert_eq!(&send(&[7; 5000])[..6], b"\x08\0\0\0to");
        assert_eq!(read_item(&mut c, 0x20, 2), [1, 0]);
    }

    #[test]
    fn signature_and_dir() {
        let mut c = FwCfg::new(4);
        c.add_file("etc/e820", e820(&[(0, 0x1000, 1)]));
        assert_eq!(read_item(&mut c, SIGNATURE, 4), b"QEMU");
        let dir = read_item(&mut c, FILE_DIR, 4 + 64);
        assert_eq!(u32::from_be_bytes(dir[0..4].try_into().unwrap()), 1);
        assert_eq!(u32::from_be_bytes(dir[4..8].try_into().unwrap()), 20);
        assert_eq!(u16::from_be_bytes(dir[8..10].try_into().unwrap()), 0x20);
        assert_eq!(&dir[12..20], b"etc/e820");
    }
}
