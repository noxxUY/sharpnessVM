//! Minimal SMBIOS 3 tables: operating systems read the maker, model and memory of the machine from them.
use alloc::vec::Vec;

pub(crate) struct Table {
    pub(crate) data: Vec<u8>,
    pub(crate) handle: u16,
}

impl Table {
    pub(crate) fn add(&mut self, ty: u8, body: &[u8], strings: &[&str]) -> u16 {
        let h = self.handle;
        self.handle += 1;
        self.data.push(ty);
        self.data.push(body.len() as u8 + 4);
        self.data.extend(h.to_le_bytes());
        self.data.extend(body);
        for s in strings {
            self.data.extend(s.as_bytes());
            self.data.push(0);
        }
        if strings.is_empty() {
            self.data.push(0);
        }
        self.data.push(0);
        h
    }
}

/// The structure table. `uuid` identifies the machine.
pub fn tables(cpus: u32, mem_bytes: u64, uuid: [u8; 16]) -> Vec<u8> {
    let mut t = Table { data: Vec::new(), handle: 0 };
    // Type 0, firmware: UEFI (bit 3 of extension byte 2), virtual machine (bit 4).
    let mut b = alloc::vec![1, 2, 0, 0, 3, 31];
    b.extend((1u64 << 3).to_le_bytes()); // characteristics not supported
    b.extend([0, 0x18, 1, 0, 0xFF, 0xFF]);
    t.add(0, &b, &["SharpnessVM", "1.0", "12/25/2026"]);
    // Type 1, system.
    let mut b = alloc::vec![1, 2, 3, 0];
    b.extend(uuid);
    b.extend([6, 0, 4]);
    t.add(1, &b, &["SharpnessVM", "SharpnessVM Virtual Machine", "1.0", "Virtual Machine"]);
    // Type 3, chassis: other.
    let chassis = t.handle;
    t.add(3, &[1, 1, 0, 0, 0, 3, 3, 3, 2, 0, 0, 0, 0, 0, 1, 0, 0, 0], &["SharpnessVM"]);
    // Type 2, board.
    let mut b = alloc::vec![1, 2, 0, 0, 0, 1, 0];
    b.extend(chassis.to_le_bytes());
    b.extend([10, 0]);
    t.add(2, &b, &["SharpnessVM", "Virtual Board"]);
    // Type 4, one socket with all the processors.
    let n = cpus.min(255) as u8;
    let mut b = alloc::vec![1, 3, 1, 2];
    b.extend([0u8; 8]); // processor id
    b.extend([0, 0x80]); // version, voltage
    b.extend([0u8; 6]); // external clock, max and current speed: unknown
    b.extend([0x41, 6]); // enabled, no upgrade
    b.extend([0xFF; 6]); // no cache handles
    b.extend([0, 0, 0, n, n, n]);
    b.extend(4u16.to_le_bytes()); // 64-bit capable
    b.extend(1u16.to_le_bytes()); // family "other"
    for _ in 0..3 {
        b.extend((cpus as u16).to_le_bytes());
    }
    t.add(4, &b, &["CPU 0", "SharpnessVM"]);
    // Type 16, memory array; type 17, one module; type 19, its address range.
    let kib = mem_bytes >> 10;
    let mut b = alloc::vec![1, 3, 3];
    b.extend(if kib < 0x8000_0000 { kib as u32 } else { 0x8000_0000 }.to_le_bytes());
    b.extend(0xFFFEu16.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(if kib < 0x8000_0000 { 0 } else { mem_bytes }.to_le_bytes());
    let array = t.add(16, &b, &[]);
    let mib = mem_bytes >> 20;
    let mut b = Vec::new();
    b.extend(array.to_le_bytes());
    b.extend(0xFFFEu16.to_le_bytes());
    b.extend([64, 0, 64, 0]);
    b.extend(if mib < 0x7FFF { mib as u16 } else { 0x7FFF }.to_le_bytes());
    b.extend([9, 0, 1, 0, 7, 0, 0, 0, 0, 2, 0, 0, 0, 0]); // DIMM, "DIMM 0", RAM, unknown speed, maker
    b.extend(if mib < 0x7FFF { 0 } else { mib as u32 }.to_le_bytes());
    b.extend([0u8; 8]);
    t.add(17, &b, &["DIMM 0", "SharpnessVM"]);
    let mut b = Vec::new();
    b.extend(u32::MAX.to_le_bytes());
    b.extend(u32::MAX.to_le_bytes());
    b.extend(array.to_le_bytes());
    b.push(1);
    b.extend(0u64.to_le_bytes());
    b.extend((mem_bytes - 1).to_le_bytes());
    t.add(19, &b, &[]);
    t.add(32, &[0, 0, 0, 0, 0, 0, 0], &[]);
    t.add(127, &[], &[]);
    t.data
}

/// The `_SM3_` entry point for a structure table at `address`.
pub fn entry_point(address: u64, len: usize) -> [u8; 24] {
    let mut e = [0u8; 24];
    e[..5].copy_from_slice(b"_SM3_");
    (e[6], e[7], e[8], e[10]) = (24, 3, 0, 1);
    e[12..16].copy_from_slice(&(len as u32).to_le_bytes());
    e[16..24].copy_from_slice(&address.to_le_bytes());
    e[5] = 0u8.wrapping_sub(e.iter().fold(0, |a, b| a.wrapping_add(*b)));
    e
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structures_walk_to_the_end_marker() {
        for mem in [2u64 << 30, 64 << 30] {
            let t = tables(4, mem, [1; 16]);
            let (mut at, mut seen) = (0, Vec::new());
            while at < t.len() {
                let (ty, len) = (t[at], t[at + 1] as usize);
                seen.push((ty, len));
                at += len;
                while t[at..at + 2] != [0, 0] {
                    at += 1;
                }
                at += 2;
            }
            // Lengths from the SMBIOS 3.0 specification.
            assert_eq!(seen, [(0, 0x18), (1, 0x1B), (3, 0x16), (2, 0x0F), (4, 0x30), (16, 0x17), (17, 0x28), (19, 0x1F), (32, 0x0B), (127, 4)]);
        }
        let e = entry_point(0x1000, 10);
        assert_eq!(e.iter().fold(0u8, |a, b| a.wrapping_add(*b)), 0);
    }

    /// FNV-1a, to notice any change in the tables ordinary VMs get.
    #[test]
    fn ordinary_tables_stay_as_they_are() {
        let t = tables(4, 4 << 30, *b"SharpnessVM\0\x40\0\x80\0");
        let hash = t.iter().fold(0xCBF2_9CE4_8422_2325u64, |h, &x| (h ^ x as u64).wrapping_mul(0x100_0000_01B3));
        assert_eq!((t.len(), hash), (421, 2011561386740206069));
    }
}
