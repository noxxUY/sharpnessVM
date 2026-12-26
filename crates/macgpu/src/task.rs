//! Tasks: the address spaces of the GPU, one per program of the guest, and the lists of objects in them.

use std::collections::HashMap;
use std::sync::Arc;

use devices::mem::{GuestMemoryAccess, GuestMemoryExt};

use crate::bytes::{u32_at, u64_at};

pub const PAGE: u64 = 4096;
const MAX_LENGTH: u64 = 32 << 30;
/// No record that is read as a whole is larger; the lengths come from the guest.
const MAX_RECORD: usize = 1 << 20;

pub struct Task {
    mem: Arc<dyn GuestMemoryAccess>,
    top: u64,
    depth: u32,
    pub length: u64,
    /// Address in the task and bytes of the object list.
    pub objects: (u64, u32),
}

/// An entry of the object list.
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub kind: u8,
    pub data: Vec<u8>,
}

impl Task {
    /// `root`: guest-physical address of the task's structure.
    pub fn new(mem: Arc<dyn GuestMemoryAccess>, root: u64, length: u64) -> Option<Self> {
        let mut b = [0; 0x14];
        mem.read_bytes(root, &mut b).ok()?;
        let depth = u32_at(&b, 4);
        if !(1..=3).contains(&depth) || length > MAX_LENGTH {
            return None;
        }
        mem.write_bytes(root + 0x14, &length.to_le_bytes()).ok()?;
        Some(Self { mem, top: u64::from(u32_at(&b, 0)) * PAGE, depth, length, objects: (u64_at(&b, 8), u32_at(&b, 0x10)) })
    }

    /// Guest-physical address of `va`; the rest of its page follows it.
    pub fn translate(&self, va: u64) -> Option<u64> {
        if va >= self.length {
            return None;
        }
        let page = va / PAGE;
        let mut table = self.top;
        for level in (0..self.depth).rev() {
            let entry = self.mem.read_u32(table + (page >> (10 * level) & 1023) * 4).ok()?;
            if entry == 0 {
                return None;
            }
            table = u64::from(entry & 0x7FFF_FFFF) * PAGE;
        }
        Some(table + va % PAGE)
    }

    /// Calls `f(guest-physical address, offset in the range, length)` for each piece of a page. `None` if one is not mapped.
    pub fn pieces(&self, va: u64, len: usize, mut f: impl FnMut(u64, usize, usize) -> Option<()>) -> Option<()> {
        let mut done = 0;
        while done < len {
            let at = va.checked_add(done as u64)?;
            let n = (len - done).min((PAGE - at % PAGE) as usize);
            f(self.translate(at)?, done, n)?;
            done += n;
        }
        Some(())
    }

    pub fn read_into(&self, va: u64, buf: &mut [u8]) -> Option<()> {
        self.pieces(va, buf.len(), |at, done, n| self.mem.read_bytes(at, &mut buf[done..done + n]).ok())
    }

    pub fn read(&self, va: u64, len: usize) -> Option<Vec<u8>> {
        // Checked before the allocation: a length of the guest must not cost host memory it does not have itself.
        if len as u64 > self.length {
            return None;
        }
        let mut v = vec![0; len];
        self.read_into(va, &mut v)?;
        Some(v)
    }

    pub fn write(&self, va: u64, data: &[u8]) -> Option<()> {
        self.pieces(va, data.len(), |at, done, n| self.mem.write_bytes(at, &data[done..done + n]).ok())
    }

    /// The record `reference` names; `None` for an empty slot or one outside the list.
    pub fn record(&self, reference: u32) -> Option<Record> {
        let (list, bytes) = self.objects;
        let at = u64::from(reference) * 12;
        if reference == 0 || at + 12 > u64::from(bytes) {
            return None;
        }
        let mut entry = [0; 12];
        self.read_into(list.checked_add(at)?, &mut entry)?;
        let (kind, length) = (entry[0], (u32_at(&entry, 0) >> 8) as usize);
        if kind == 0 || length > MAX_RECORD {
            return None;
        }
        Some(Record { kind, data: self.read(u64_at(&entry, 4), length)? })
    }
}

/// The tasks by number; 0 is the kernel's.
#[derive(Default)]
pub struct Tasks(HashMap<u32, Task>);

impl Tasks {
    pub fn get(&self, id: u32) -> Option<&Task> {
        self.0.get(&id)
    }
    pub fn define(&mut self, id: u32, task: Task) -> bool {
        id < 256 && self.0.insert(id, task).is_none()
    }
    pub fn delete(&mut self, id: u32) {
        self.0.remove(&id);
    }
    pub fn set_objects(&mut self, id: u32, va: u64, bytes: u32) -> Option<()> {
        self.0.get_mut(&id)?.objects = (va, bytes);
        Some(())
    }
    pub fn clear(&mut self) {
        self.0.clear();
    }
}
