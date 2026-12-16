//! PCI bus 0 enumeration and BAR assignment through config mechanism #1 (ports 0xCF8/0xCFC).
use crate::port::*;
use alloc::vec::Vec;
use fwcore::platform::Platform;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bdf {
    pub bus: u8,
    pub dev: u8,
    pub func: u8,
}

impl Bdf {
    fn addr(self, off: u16) -> u32 {
        0x8000_0000 | (self.bus as u32) << 16 | (self.dev as u32) << 11 | (self.func as u32) << 8 | (off as u32 & 0xFC)
    }
}

pub fn cfg_read32(b: Bdf, off: u16) -> u32 {
    outl(0xCF8, b.addr(off));
    inl(0xCFC)
}
pub fn cfg_write32(b: Bdf, off: u16, v: u32) {
    outl(0xCF8, b.addr(off));
    outl(0xCFC, v);
}
pub fn cfg_read16(b: Bdf, off: u16) -> u16 {
    (cfg_read32(b, off) >> ((off & 2) * 8)) as u16
}
pub fn cfg_read8(b: Bdf, off: u16) -> u8 {
    (cfg_read32(b, off) >> ((off & 3) * 8)) as u8
}
pub fn cfg_write16(b: Bdf, off: u16, v: u16) {
    let sh = (off & 2) * 8;
    let old = cfg_read32(b, off) & !(0xFFFFu32 << sh);
    cfg_write32(b, off, old | (v as u32) << sh);
}

#[derive(Clone, Debug)]
pub struct Bar {
    pub index: u8,
    pub addr: u64,
    pub size: u64,
    pub is_64: bool,
    pub prefetchable: bool,
}

#[derive(Clone, Debug)]
pub struct Device {
    pub bdf: Bdf,
    pub vendor: u16,
    pub device: u16,
    pub class: u32, // class << 16 | subclass << 8 | prog_if
    pub header_type: u8,
    pub bars: Vec<Bar>,
}

impl Device {
    pub fn bar(&self, idx: u8) -> Option<&Bar> {
        self.bars.iter().find(|b| b.index == idx)
    }
}

struct Bump {
    next: u64,
    end: u64,
}
impl Bump {
    fn alloc(&mut self, size: u64) -> Option<u64> {
        let a = self.next.div_ceil(size) * size;
        if a + size > self.end {
            return None;
        }
        self.next = a + size;
        Some(a)
    }
}

/// Scans bus 0, sizes and assigns all memory BARs, enables memory decoding + bus mastering.
pub fn enumerate_and_assign(plat: &Platform) -> Vec<Device> {
    let mut win32 = Bump { next: plat.mmio32_base, end: plat.mmio32_base + plat.mmio32_size };
    let mut win64 = Bump { next: plat.mmio64_base, end: plat.mmio64_base + plat.mmio64_size };
    let mut out = Vec::new();
    for dev in 0..32u8 {
        let f0 = Bdf { bus: 0, dev, func: 0 };
        if cfg_read16(f0, 0) == 0xFFFF {
            continue;
        }
        let multi = cfg_read8(f0, 0x0E) & 0x80 != 0;
        for func in 0..if multi { 8 } else { 1 } {
            let bdf = Bdf { bus: 0, dev, func };
            let vendor = cfg_read16(bdf, 0);
            if vendor == 0xFFFF {
                continue;
            }
            let class = cfg_read32(bdf, 8) >> 8;
            let header_type = cfg_read8(bdf, 0x0E) & 0x7F;
            let mut d = Device { bdf, vendor, device: cfg_read16(bdf, 2), class, header_type, bars: Vec::new() };
            if header_type == 0 {
                assign_bars(&mut d, &mut win32, &mut win64);
                let cmd = cfg_read16(bdf, 4);
                cfg_write16(bdf, 4, cmd | 0x6); // memory space + bus master
            }
            out.push(d);
        }
    }
    out
}

fn assign_bars(d: &mut Device, win32: &mut Bump, win64: &mut Bump) {
    let b = d.bdf;
    let cmd = cfg_read16(b, 4);
    cfg_write16(b, 4, cmd & !0x7); // decoding off while sizing
    let mut i = 0u16;
    while i < 6 {
        let off = 0x10 + i * 4;
        let orig = cfg_read32(b, off);
        if orig & 1 != 0 {
            i += 1; // I/O BAR: not used by modern virtio
            continue;
        }
        let is_64 = (orig >> 1) & 3 == 2;
        let prefetchable = orig & 8 != 0;
        cfg_write32(b, off, 0xFFFF_FFFF);
        let lo = cfg_read32(b, off) & !0xF;
        let mut mask = lo as u64;
        if is_64 {
            let orig_hi = cfg_read32(b, off + 4);
            cfg_write32(b, off + 4, 0xFFFF_FFFF);
            mask |= (cfg_read32(b, off + 4) as u64) << 32;
            cfg_write32(b, off + 4, orig_hi);
        } else {
            mask |= 0xFFFF_FFFF_0000_0000; // treat as 32-bit
        }
        cfg_write32(b, off, orig);
        if mask == 0 || mask == 0xFFFF_FFFF_0000_0000 {
            i += if is_64 { 2 } else { 1 };
            continue; // unimplemented BAR
        }
        let size = (!mask).wrapping_add(1);
        let addr = if is_64 { win64.alloc(size) } else { win32.alloc(size) };
        match addr {
            Some(a) => {
                cfg_write32(b, off, a as u32 | (orig & 0xF));
                if is_64 {
                    cfg_write32(b, off + 4, (a >> 32) as u32);
                }
                d.bars.push(Bar { index: i as u8, addr: a, size, is_64, prefetchable });
            }
            None => crate::println!("pci: no window space for {:02x}:{:02x}.{} BAR{}", b.bus, b.dev, b.func, i),
        }
        i += if is_64 { 2 } else { 1 };
    }
    cfg_write16(b, 4, cmd);
}
