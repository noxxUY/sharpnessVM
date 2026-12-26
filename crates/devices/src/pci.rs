//! PCI bus 0: configuration mechanism #1 (0xCF8/0xCFC), ECAM, and BAR decoding.
//!
//! The root owns every function's standard config header (including BAR registers),
//! so devices only implement [`PciFunction`]. MMIO in the PCI windows is routed by the
//! root to whichever function's BAR currently covers the address — no bus remapping needed.

use std::sync::{Arc, Mutex};

use crate::Device;
use crate::bus::{from_u64, to_u64};

/// A BAR a function wants. Sizes must be powers of two (≥ 16 for memory BARs).
#[derive(Debug, Clone, Copy)]
pub struct BarSpec {
    pub index: u8,
    pub size: u64,
    pub is_64bit: bool,
    /// Memory BAR flag "prefetchable" (bit 3 of the BAR register); e.g. a linear framebuffer.
    pub prefetchable: bool,
}

/// Function-specific behavior. The root handles the common header (0x00–0x3F) itself,
/// except vendor/device/class/subsystem which come from [`PciFunction::ids`].
pub trait PciFunction: Send {
    /// (vendor, device, class_code<<16 | subclass<<8 | prog_if, revision, subsystem vendor, subsystem id)
    fn ids(&self) -> PciIds;
    fn bars(&self) -> Vec<BarSpec>;
    /// Offset of the first capability in config space (0 = none).
    fn capabilities_pointer(&self) -> u8 {
        0
    }
    /// Reads from config space at `offset >= 0x40` (capabilities area).
    fn config_read(&mut self, offset: u16, data: &mut [u8]);
    fn config_write(&mut self, offset: u16, data: &[u8]);
    fn bar_read(&mut self, bar: u8, offset: u64, data: &mut [u8]);
    fn bar_write(&mut self, bar: u8, offset: u64, data: &[u8]);
    /// Called when a memory BAR becomes decodable at `addr`, or stops decoding (None).
    fn bar_moved(&mut self, _bar: u8, _addr: Option<u64>) {}
}

#[derive(Debug, Clone, Copy)]
pub struct PciIds {
    pub vendor: u16,
    pub device: u16,
    pub class: u32,
    pub revision: u8,
    pub subsystem_vendor: u16,
    pub subsystem: u16,
}

/// I/O APIC input wired to INTA# of slot `dev`, as the `_PRT` of the ACPI tables tells the guest.
pub fn intx_gsi(dev: u8) -> u32 {
    16 + u32::from(dev % 8)
}

const CMD_IO: u16 = 1;
const CMD_MEM: u16 = 2;

struct Slot {
    func: Box<dyn PciFunction>,
    ids: PciIds,
    bars: Vec<BarSpec>,
    /// Raw BAR register values (6 dwords).
    bar_regs: [u32; 6],
    command: u16,
    interrupt_line: u8,
    cap_ptr: u8,
}

impl Slot {
    fn bar_spec(&self, reg: usize) -> Option<(BarSpec, bool)> {
        for b in &self.bars {
            if b.index as usize == reg {
                return Some((*b, false));
            }
            if b.is_64bit && b.index as usize + 1 == reg {
                return Some((*b, true));
            }
        }
        None
    }

    fn bar_address(&self, b: &BarSpec) -> u64 {
        let lo = (self.bar_regs[b.index as usize] & !0xF) as u64;
        let hi = if b.is_64bit { self.bar_regs[b.index as usize + 1] as u64 } else { 0 };
        hi << 32 | lo
    }

    /// The BAR's address if memory decoding is on and the BAR is programmed (not mid-sizing).
    fn effective_bar(&self, b: &BarSpec) -> Option<u64> {
        let a = self.bar_address(b);
        let sizing = a & !(b.size - 1) == !(b.size - 1) & if b.is_64bit { u64::MAX } else { 0xFFFF_FFFF };
        (self.command & CMD_MEM != 0 && a != 0 && !sizing).then_some(a)
    }

    fn read_header(&mut self, offset: u16) -> u32 {
        match offset & !3 {
            0x00 => (self.ids.device as u32) << 16 | self.ids.vendor as u32,
            // Status: capabilities list bit (4) when there are capabilities.
            0x04 => {
                let status: u32 = if self.cap_ptr != 0 { 1 << 4 } else { 0 };
                status << 16 | self.command as u32
            }
            0x08 => self.ids.class << 8 | self.ids.revision as u32,
            0x0C => 0, // header type 0, single function
            0x10..=0x24 => self.bar_regs[((offset & !3) - 0x10) as usize / 4],
            0x2C => (self.ids.subsystem as u32) << 16 | self.ids.subsystem_vendor as u32,
            0x34 => self.cap_ptr as u32,
            0x3C => 0x0100 | self.interrupt_line as u32, // INTA#
            _ => 0,
        }
    }

    fn write_header(&mut self, offset: u16, value: u32, size: usize) {
        let aligned = offset & !3;
        let shift = (offset & 3) * 8;
        let mask: u32 = if size >= 4 { u32::MAX } else { ((1u32 << (size * 8)) - 1) << shift };
        let merged = |old: u32| (old & !mask) | ((value << shift) & mask);
        match aligned {
            0x04 => self.command = merged(self.command as u32) as u16 & (CMD_IO | CMD_MEM | 0x4 | 0x400),
            0x10..=0x24 => {
                let reg = (aligned - 0x10) as usize / 4;
                let new = merged(self.bar_regs[reg]);
                self.bar_regs[reg] = match self.bar_spec(reg) {
                    Some((b, false)) => {
                        let type_bits = (if b.is_64bit { 0b100 } else { 0 }) | (if b.prefetchable { 0b1000 } else { 0 });
                        (new & !(b.size as u32).wrapping_sub(1) & !0xF) | type_bits
                    }
                    Some((b, true)) => new & !((b.size.wrapping_sub(1) >> 32) as u32),
                    None => 0,
                };
            }
            0x3C => self.interrupt_line = merged(self.interrupt_line as u32) as u8,
            _ => {}
        }
    }
}

#[derive(Default)]
pub struct PciRoot {
    slots: Vec<Option<Slot>>,
    /// Last value written to 0xCF8.
    address: u32,
}

/// The host bridge at 00:00.0.
struct HostBridge;

impl PciFunction for HostBridge {
    fn ids(&self) -> PciIds {
        PciIds { vendor: 0x1B36, device: 0x0008, class: 0x06_00_00, revision: 0, subsystem_vendor: 0x1AF4, subsystem: 0x1100 }
    }
    fn bars(&self) -> Vec<BarSpec> {
        Vec::new()
    }
    fn config_read(&mut self, _offset: u16, data: &mut [u8]) {
        data.fill(0);
    }
    fn config_write(&mut self, _offset: u16, _data: &[u8]) {}
    fn bar_read(&mut self, _bar: u8, _offset: u64, data: &mut [u8]) {
        data.fill(0xFF);
    }
    fn bar_write(&mut self, _bar: u8, _offset: u64, _data: &[u8]) {}
}

impl PciRoot {
    pub fn new() -> Self {
        let mut r = Self { slots: (0..32).map(|_| None).collect(), address: 0 };
        r.add_at(0, Box::new(HostBridge));
        r
    }

    /// Device number the next [`PciRoot::add`] uses.
    pub fn next_slot(&self) -> u8 {
        self.slots.iter().position(|s| s.is_none()).expect("PCI bus 0 full") as u8
    }

    /// Adds a function at the next free device number on bus 0; returns that number.
    pub fn add(&mut self, func: Box<dyn PciFunction>) -> u8 {
        let dev = self.next_slot();
        self.add_at(dev, func);
        dev
    }

    fn add_at(&mut self, dev: u8, func: Box<dyn PciFunction>) {
        let bars = func.bars();
        for b in &bars {
            assert!(b.size.is_power_of_two() && b.size >= 16, "BAR size must be a power of two >= 16");
        }
        let mut bar_regs = [0u32; 6];
        for b in &bars {
            bar_regs[b.index as usize] = (if b.is_64bit { 0b100 } else { 0 }) | (if b.prefetchable { 0b1000 } else { 0 });
        }
        let cap_ptr = func.capabilities_pointer();
        self.slots[dev as usize] =
            Some(Slot { ids: func.ids(), bars, func, bar_regs, command: 0, interrupt_line: 0xFF, cap_ptr });
    }

    fn config_access(&mut self, bus: u8, dev: u8, func: u8, offset: u16, data: &mut [u8], write: bool) {
        let slot = if bus == 0 && func == 0 { self.slots.get_mut(dev as usize).and_then(|s| s.as_mut()) } else { None };
        let Some(slot) = slot else {
            if !write {
                data.fill(0xFF);
            }
            return;
        };
        if offset < 0x40 {
            if write {
                let before: Vec<_> = slot.bars.iter().map(|b| slot.effective_bar(b)).collect();
                slot.write_header(offset, to_u64(data) as u32, data.len());
                for (i, b) in slot.bars.clone().iter().enumerate() {
                    let now = slot.effective_bar(b);
                    if now != before[i] {
                        slot.func.bar_moved(b.index, now);
                    }
                }
            } else {
                let v = slot.read_header(offset) >> ((offset & 3) * 8);
                from_u64(v as u64, data);
            }
        } else if write {
            slot.func.config_write(offset, data);
        } else {
            slot.func.config_read(offset, data);
        }
    }

    /// Routes an MMIO access inside a PCI window to the function whose memory BAR covers it.
    fn bar_access(&mut self, addr: u64, data: &mut [u8], write: bool) -> bool {
        for slot in self.slots.iter_mut().flatten() {
            if slot.command & CMD_MEM == 0 {
                continue;
            }
            for b in slot.bars.clone() {
                let base = slot.bar_address(&b);
                if base != 0 && addr >= base && addr - base < b.size {
                    if write {
                        slot.func.bar_write(b.index, addr - base, data);
                    } else {
                        slot.func.bar_read(b.index, addr - base, data);
                    }
                    return true;
                }
            }
        }
        if !write {
            data.fill(0xFF);
        }
        false
    }
}

pub type SharedPci = Arc<Mutex<PciRoot>>;

/// 0xCF8–0xCFF (register with base 0xCF8, length 8).
pub struct PciConfigIo(pub SharedPci);

impl Device for PciConfigIo {
    fn read(&mut self, offset: u64, data: &mut [u8]) {
        let mut root = self.0.lock().unwrap();
        if offset < 4 {
            from_u64((root.address >> (offset * 8)) as u64, data);
            return;
        }
        let a = root.address;
        if a & 0x8000_0000 == 0 {
            data.fill(0xFF);
            return;
        }
        let reg = (a & 0xFC) as u16 + (offset - 4) as u16;
        root.config_access((a >> 16) as u8, ((a >> 11) & 0x1F) as u8, ((a >> 8) & 7) as u8, reg, data, false);
    }

    fn write(&mut self, offset: u64, data: &[u8]) {
        let mut root = self.0.lock().unwrap();
        if offset == 0 && data.len() == 4 {
            root.address = to_u64(data) as u32;
            return;
        }
        if offset < 4 {
            return;
        }
        let a = root.address;
        if a & 0x8000_0000 == 0 {
            return;
        }
        let reg = (a & 0xFC) as u16 + (offset - 4) as u16;
        let mut buf = data.to_vec();
        root.config_access((a >> 16) as u8, ((a >> 11) & 0x1F) as u8, ((a >> 8) & 7) as u8, reg, &mut buf, true);
    }
}

/// ECAM window (register with base = ECAM base).
pub struct PciEcam(pub SharedPci);

impl Device for PciEcam {
    fn read(&mut self, offset: u64, data: &mut [u8]) {
        let (bus, dev, func, reg) = ((offset >> 20) as u8, ((offset >> 15) & 0x1F) as u8, ((offset >> 12) & 7) as u8, (offset & 0xFFF) as u16);
        self.0.lock().unwrap().config_access(bus, dev, func, reg, data, false);
    }
    fn write(&mut self, offset: u64, data: &[u8]) {
        let (bus, dev, func, reg) = ((offset >> 20) as u8, ((offset >> 15) & 0x1F) as u8, ((offset >> 12) & 7) as u8, (offset & 0xFFF) as u16);
        let mut buf = data.to_vec();
        self.0.lock().unwrap().config_access(bus, dev, func, reg, &mut buf, true);
    }
}

/// A PCI MMIO window (32- or 64-bit). `base` is the GPA the window was registered at.
pub struct PciMmioWindow {
    pub root: SharedPci,
    pub base: u64,
}

impl Device for PciMmioWindow {
    fn read(&mut self, offset: u64, data: &mut [u8]) {
        self.root.lock().unwrap().bar_access(self.base + offset, data, false);
    }
    fn write(&mut self, offset: u64, data: &[u8]) {
        let mut buf = data.to_vec();
        self.root.lock().unwrap().bar_access(self.base + offset, &mut buf, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dummy(Vec<u8>);
    impl PciFunction for Dummy {
        fn ids(&self) -> PciIds {
            PciIds { vendor: 0x1AF4, device: 0x1042, class: 0x01_80_00, revision: 1, subsystem_vendor: 0x1AF4, subsystem: 2 }
        }
        fn bars(&self) -> Vec<BarSpec> {
            vec![BarSpec { index: 4, size: 0x4000, is_64bit: true, prefetchable: false }]
        }
        fn config_read(&mut self, _o: u16, d: &mut [u8]) {
            d.fill(0);
        }
        fn config_write(&mut self, _o: u16, _d: &[u8]) {}
        fn bar_read(&mut self, _b: u8, o: u64, d: &mut [u8]) {
            d[0] = self.0[o as usize];
        }
        fn bar_write(&mut self, _b: u8, o: u64, d: &[u8]) {
            self.0[o as usize] = d[0];
        }
    }

    fn cfg(io: &mut PciConfigIo, dev: u8, reg: u8) -> u32 {
        io.write(0, &(0x8000_0000u32 | (dev as u32) << 11 | reg as u32).to_le_bytes());
        let mut b = [0u8; 4];
        io.read(4, &mut b);
        u32::from_le_bytes(b)
    }

    fn cfg_w(io: &mut PciConfigIo, dev: u8, reg: u8, v: u32) {
        io.write(0, &(0x8000_0000u32 | (dev as u32) << 11 | reg as u32).to_le_bytes());
        io.write(4, &v.to_le_bytes());
    }

    #[test]
    fn a_bar_at_the_end_of_the_address_space() {
        let root = Arc::new(Mutex::new(PciRoot::new()));
        root.lock().unwrap().add(Box::new(Dummy(vec![7; 0x4000])));
        let mut io = PciConfigIo(root.clone());
        cfg_w(&mut io, 1, 0x20, 0xFFFF_C000);
        cfg_w(&mut io, 1, 0x24, 0xFFFF_FFFF);
        cfg_w(&mut io, 1, 0x04, CMD_MEM as u32);
        let mut b = [0u8; 1];
        let mut root = root.lock().unwrap();
        assert!(root.bar_access(u64::MAX, &mut b, false));
        assert_eq!(b, [7]);
        assert!(!root.bar_access(0xE000_0000, &mut b, false));
    }

    #[test]
    fn enumerate_size_and_map_bar() {
        let root = Arc::new(Mutex::new(PciRoot::new()));
        let dev = root.lock().unwrap().add(Box::new(Dummy(vec![0; 0x4000])));
        assert_eq!(dev, 1);
        let mut io = PciConfigIo(root.clone());
        assert_eq!(cfg(&mut io, 0, 0), 0x0008_1B36);
        assert_eq!(cfg(&mut io, 1, 0), 0x1042_1AF4);
        assert_eq!(cfg(&mut io, 2, 0), 0xFFFF_FFFF);
        // Size BAR4 (64-bit).
        cfg_w(&mut io, 1, 0x20, 0xFFFF_FFFF);
        cfg_w(&mut io, 1, 0x24, 0xFFFF_FFFF);
        assert_eq!(cfg(&mut io, 1, 0x20), 0xFFFF_C004);
        assert_eq!(cfg(&mut io, 1, 0x24), 0xFFFF_FFFF);
        // Program it at 0x80_0000_0000 and enable memory decoding.
        cfg_w(&mut io, 1, 0x20, 0);
        cfg_w(&mut io, 1, 0x24, 0x80);
        cfg_w(&mut io, 1, 0x04, CMD_MEM as u32);
        let mut win = PciMmioWindow { root: root.clone(), base: 0x80_0000_0000 };
        win.write(0x10, &[0xAB]);
        let mut b = [0u8];
        win.read(0x10, &mut b);
        assert_eq!(b[0], 0xAB);
        // ECAM sees the same device.
        let mut ecam = PciEcam(root);
        let mut d = [0u8; 4];
        ecam.read(1 << 15, &mut d);
        assert_eq!(u32::from_le_bytes(d), 0x1042_1AF4);
    }
}
