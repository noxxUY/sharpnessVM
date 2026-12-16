//! Address-range dispatch for port I/O and MMIO.

use std::sync::{Arc, Mutex};

/// A device that handles accesses to a range of ports or guest-physical addresses.
/// `offset` is relative to the start of the range the device was registered at.
pub trait Device: Send {
    fn read(&mut self, offset: u64, data: &mut [u8]);
    fn write(&mut self, offset: u64, data: &[u8]);
}

pub type SharedDevice = Arc<Mutex<dyn Device>>;

struct Entry {
    base: u64,
    len: u64,
    dev: SharedDevice,
}

/// A sorted list of non-overlapping ranges. Lookups are a binary search.
#[derive(Default)]
pub struct Bus {
    entries: Vec<Entry>,
}

impl Bus {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers `dev` at `[base, base + len)`. Panics on overlap (a machine-construction bug).
    pub fn insert(&mut self, base: u64, len: u64, dev: SharedDevice) {
        let pos = self.entries.partition_point(|e| e.base < base);
        let overlaps_prev = pos > 0 && self.entries[pos - 1].base + self.entries[pos - 1].len > base;
        let overlaps_next = pos < self.entries.len() && base + len > self.entries[pos].base;
        assert!(!overlaps_prev && !overlaps_next, "bus range {base:#x}+{len:#x} overlaps an existing device");
        self.entries.insert(pos, Entry { base, len, dev });
    }

    fn find(&self, addr: u64) -> Option<&Entry> {
        let pos = self.entries.partition_point(|e| e.base <= addr);
        let e = self.entries.get(pos.checked_sub(1)?)?;
        (addr < e.base + e.len).then_some(e)
    }

    /// Returns false if no device claims `addr` (reads then yield all-ones).
    pub fn read(&self, addr: u64, data: &mut [u8]) -> bool {
        match self.find(addr) {
            Some(e) => {
                e.dev.lock().unwrap().read(addr - e.base, data);
                true
            }
            None => {
                data.fill(0xFF);
                false
            }
        }
    }

    pub fn write(&self, addr: u64, data: &[u8]) -> bool {
        match self.find(addr) {
            Some(e) => {
                e.dev.lock().unwrap().write(addr - e.base, data);
                true
            }
            None => false,
        }
    }
}

/// Little-endian helpers for devices that work with integer registers.
pub fn to_u64(data: &[u8]) -> u64 {
    let mut b = [0u8; 8];
    b[..data.len().min(8)].copy_from_slice(&data[..data.len().min(8)]);
    u64::from_le_bytes(b)
}

pub fn from_u64(value: u64, data: &mut [u8]) {
    let n = data.len().min(8);
    data[..n].copy_from_slice(&value.to_le_bytes()[..n]);
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Echo(u8);
    impl Device for Echo {
        fn read(&mut self, offset: u64, data: &mut [u8]) {
            data.fill(self.0 + offset as u8);
        }
        fn write(&mut self, _offset: u64, data: &[u8]) {
            self.0 = data[0];
        }
    }

    #[test]
    fn dispatch_and_unclaimed() {
        let mut bus = Bus::new();
        bus.insert(0x3F8, 8, Arc::new(Mutex::new(Echo(0x10))));
        bus.insert(0x70, 2, Arc::new(Mutex::new(Echo(0x20))));
        let mut b = [0u8; 1];
        assert!(bus.read(0x3F9, &mut b));
        assert_eq!(b[0], 0x11);
        assert!(bus.read(0x71, &mut b));
        assert_eq!(b[0], 0x21);
        assert!(!bus.read(0x72, &mut b));
        assert_eq!(b[0], 0xFF);
        assert!(bus.write(0x70, &[5]));
        bus.read(0x70, &mut b);
        assert_eq!(b[0], 5);
    }
}
