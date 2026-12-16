//! Discovery of guest RAM through fw_cfg (with a CMOS fallback for QEMU).
use crate::fwcfg;
use crate::port::*;
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug)]
pub struct Range {
    pub start: u64,
    pub len: u64,
}

fn cmos(idx: u8) -> u8 {
    outb(0x70, idx);
    inb(0x71)
}

/// RAM ranges (type 1 entries of `etc/e820`, or CMOS-derived ranges on QEMU).
pub fn detect_ram() -> Vec<Range> {
    let mut ram = Vec::new();
    if let Some(f) = fwcfg::find("etc/e820") {
        let d = fwcfg::read_file(&f);
        for e in d.chunks_exact(20) {
            let addr = u64::from_le_bytes(e[0..8].try_into().unwrap());
            let len = u64::from_le_bytes(e[8..16].try_into().unwrap());
            let ty = u32::from_le_bytes(e[16..20].try_into().unwrap());
            if ty == 1 {
                ram.push(Range { start: addr, len });
            }
        }
    }
    if ram.is_empty() {
        // QEMU: etc/e820 only lists reserved extras; RAM sizes live in CMOS.
        let below_4g = 0x100_0000 + (((cmos(0x35) as u64) << 8) | cmos(0x34) as u64) * 0x1_0000;
        let above = (((cmos(0x5D) as u64) << 16) | ((cmos(0x5C) as u64) << 8) | cmos(0x5B) as u64) * 0x1_0000;
        ram.push(Range { start: 0, len: below_4g });
        if above != 0 {
            ram.push(Range { start: 0x1_0000_0000, len: above });
        }
    }
    ram
}
