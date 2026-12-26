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

use crate::port::Global;
use fwcore::memmap::*;

pub static MAP: Global<Option<MemMap>> = Global::new(None);

/// The global physical memory map (valid after `init_map`).
pub fn map() -> &'static mut MemMap {
    MAP.get().as_mut().expect("memory map not initialised")
}

/// Fixed firmware-owned RAM, see `boot.rs`: page tables/stack, image + bss, heap.
pub const FW_REGIONS: [(u64, u64); 3] = [
    (0x1_0000, 0x7_0000),                                   // tables + boot stack
    (0x10_0000, 0x20_0000),                                 // firmware image (.text .. .bss)
    (crate::heap::HEAP_BASE, crate::heap::HEAP_SIZE),       // heap
];

unsafe extern "C" {
    static __fw_data_start: u8;
}

pub fn init_map(ram: &[Range]) {
    let mut m = MemMap::new();
    for r in ram {
        m.add_ram(r.start, r.len);
    }
    m.set(0, 16, T_RESERVED, 0); // 0..64 KiB: real-mode leftovers
    m.set(0xA_0000, 0x60, T_RESERVED, 0); // legacy VGA/option ROM/BIOS area
    for (start, len) in FW_REGIONS {
        m.set(start, len / PAGE, T_BS_DATA, ATTR_WB);
    }
    if crate::ENABLE_RUNTIME_REGIONS {
        // The firmware image holds the runtime services. Code and data apart: macOS maps the code read-only.
        let (start, len) = FW_REGIONS[1];
        let data = &raw const __fw_data_start as u64;
        m.set(start, (data - start) / PAGE, T_RT_CODE, ATTR_WB);
        m.set(data, (start + len - data) / PAGE, T_RT_DATA, ATTR_WB);
    }
    *MAP.get() = Some(m);
}

pub fn dump_map() {
    for d in map().descs() {
        crate::println!(
            "  {:#012x}-{:#012x} {:>6} pages type={}",
            d.start,
            d.end() - 1,
            d.pages,
            d.ty
        );
    }
}
