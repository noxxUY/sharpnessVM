//! A guest that means harm: random registers, rings and commands for every device model.
//!
//! Tests are built with overflow checks, so arithmetic that would wrap in a release shows up as a panic. The seeds are
//! fixed. `HOSTILE_ROUNDS=50 cargo test -p devices hostile` runs fifty times as long, with other numbers.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::time::{Duration, Instant};

use crate::Device;
use crate::ahci::{Ahci, Drive, DriveKind};
use crate::irq::InterruptSink;
use crate::mem::{GuestMemoryExt, TestMemory};
use crate::pci::{PciConfigIo, PciEcam, PciFunction, PciMmioWindow, PciRoot};
use crate::virtio::VirtioPci;
use crate::virtio::blk::{BlockBackend, VirtioBlk};

const MEMORY: usize = 1 << 20;

/// Far more than any single access takes, even on a busy PC; a loop that never ends is what it looks for.
const PATIENCE: Duration = Duration::from_secs(20);

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        (self.next() >> 8) % n
    }
    fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len() as u64) as usize]
    }
    /// Numbers that get past the first check, and those that break the second.
    fn value(&mut self) -> u64 {
        match self.below(12) {
            0..=2 => self.below(8),
            3 => 1 << self.below(64),
            4 | 5 => self.page(),
            6 => self.page() | self.below(4096),
            7 => MEMORY as u64 - self.below(32),
            8 => u64::MAX - self.below(0x2000),
            9 => u64::from(u32::MAX) - self.below(32),
            10 => self.below(0x10000),
            _ => self.next(),
        }
    }
    fn page(&mut self) -> u64 {
        self.below(16) * 0x1000
    }
    fn bytes(&mut self) -> Vec<u8> {
        let n = self.pick(&[1, 2, 4, 4, 4, 8]);
        self.value().to_le_bytes()[..n].to_vec()
    }
}

/// Panics in the devices' own threads, which no test would notice.
static WORKER_PANICS: AtomicUsize = AtomicUsize::new(0);

fn fuzz(seed: u64, rounds: u64, mut round: impl FnMut(&mut Rng)) {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let before = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            // The threads of the tests are named after them.
            if !std::thread::current().name().is_some_and(|n| n.contains("::")) {
                WORKER_PANICS.fetch_add(1, Ordering::SeqCst);
            }
            before(info);
        }));
    });
    let times = std::env::var("HOSTILE_ROUNDS").ok().and_then(|v| v.parse().ok()).unwrap_or(1u64);
    let mut rng = Rng(seed);
    for i in 0..rounds * times {
        let start = Instant::now();
        round(&mut rng);
        assert!(start.elapsed() < PATIENCE, "round {i} took {:?}", start.elapsed());
    }
    assert_eq!(WORKER_PANICS.load(Ordering::SeqCst), 0, "a device thread panicked");
}

struct NoIrq;
impl InterruptSink for NoIrq {
    fn msi(&self, _: u64, _: u32) {}
    fn set_gsi(&self, _: u32, _: bool) {}
}

/// A disk that checks what reaches it.
struct Ram(Mutex<Vec<u8>>);
impl Ram {
    fn range(&self, offset: u64, len: usize) -> std::ops::Range<usize> {
        let end = offset.checked_add(len as u64).expect("offset");
        assert!(end <= self.len(), "access past the end of the disk: {offset:#x}+{len:#x}");
        offset as usize..end as usize
    }
}
impl BlockBackend for Ram {
    fn len(&self) -> u64 {
        1 << 19
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
        let r = self.range(offset, buf.len());
        buf.copy_from_slice(&self.0.lock().unwrap()[r]);
        Ok(())
    }
    fn write_at(&self, offset: u64, buf: &[u8]) -> std::io::Result<()> {
        let r = self.range(offset, buf.len());
        self.0.lock().unwrap()[r].copy_from_slice(buf);
        Ok(())
    }
    fn flush(&self) -> std::io::Result<()> {
        Ok(())
    }
    fn discard(&self, offset: u64, len: u64) -> std::io::Result<()> {
        self.range(offset, len as usize);
        Ok(())
    }
}

fn disk() -> Arc<Ram> {
    Arc::new(Ram(Mutex::new(vec![0; 1 << 19])))
}

fn scribble(rng: &mut Rng, mem: &TestMemory, words: u64) {
    for _ in 0..words {
        let at = rng.below(0x10000 / 8) * 8;
        mem.write_bytes(at, &rng.value().to_le_bytes()).unwrap();
    }
}

fn poke(rng: &mut Rng, f: &mut dyn PciFunction, bar: u8, offset: u64) {
    if rng.below(4) == 0 {
        f.bar_read(bar, offset, &mut [0; 8][..rng.pick(&[1, 2, 4, 8])]);
    } else {
        f.bar_write(bar, offset, &rng.bytes());
    }
}

fn poke_anywhere(rng: &mut Rng, f: &mut dyn PciFunction) {
    let bars = f.bars();
    let bar = &bars[rng.below(bars.len() as u64) as usize];
    let offset = rng.below(bar.size);
    poke(rng, f, bar.index, offset);
    if rng.below(8) == 0 {
        let offset = 0x40 + rng.below(0xC0) as u16;
        f.config_read(offset, &mut [0; 4]);
        f.config_write(offset, &rng.bytes()[..1]);
    }
}

/// Rings of a virtio queue at fixed places with random contents: descriptors at 0x1000, avail 0x2000, used 0x3000.
fn virtio_rings(rng: &mut Rng, mem: &TestMemory, idx: &mut u16) {
    for i in 0..16u64 {
        let at = 0x1000 + i * 16;
        mem.write_bytes(at, &rng.value().to_le_bytes()).unwrap();
        let len = rng.pick(&[1, 16, 16, 32, 512, 512, 4096, 0x20000, u32::MAX]);
        mem.write_u32(at + 8, len).unwrap();
        let flags = rng.pick(&[0, 1, 1, 1, 2, 2, 3, 3, 4, 5, 0xFFFF]);
        mem.write_u16(at + 12, flags).unwrap();
        let next = if rng.below(8) == 0 { rng.next() as u16 } else { i as u16 + 1 };
        mem.write_u16(at + 14, next).unwrap();
        mem.write_u16(0x2004 + i * 2, rng.below(17) as u16).unwrap();
    }
    // Request headers, so that some commands make sense.
    for page in 0..16 {
        mem.write_u32(page * 0x1000 + 0x800, rng.pick(&[0, 1, 4, 8, 11])).unwrap();
        mem.write_bytes(page * 0x1000 + 0x808, &rng.below(1200).to_le_bytes()).unwrap();
        if rng.below(2) == 0 {
            mem.write_bytes(0x1000 + page * 16, &(page * 0x1000 + 0x800).to_le_bytes()).unwrap();
        }
    }
    *idx = if rng.below(16) == 0 { rng.next() as u16 } else { idx.wrapping_add(rng.below(16) as u16) };
    mem.write_u16(0x2002, *idx).unwrap();
}

fn virtio(rng: &mut Rng, mem: &TestMemory, f: &mut dyn PciFunction, idx: &mut u16) {
    let mut w = |offset: u64, v: u32| f.bar_write(4, offset, &v.to_le_bytes());
    if rng.below(4) == 0 {
        w(0x14, 0);
        *idx = 0;
        let queue = rng.below(3) as u32;
        let sizes = [16, 16, 16, 1, 0, 3, 0xFFFF];
        for (o, v) in [(0x08, 1), (0x0C, 1), (0x08, 0), (0x0C, u32::MAX), (0x16, queue), (0x18, rng.pick(&sizes))] {
            w(o, v);
        }
        for (o, v) in [(0x20, 0x1000), (0x28, 0x2000), (0x30, 0x3000), (0x1C, 1), (0x14, 0xF)] {
            w(o, v);
        }
    }
    virtio_rings(rng, mem, idx);
    for _ in 0..4 {
        w(0x3000 + rng.below(3) * 4, 0);
    }
    if rng.below(4) == 0 {
        let offset = rng.pick(&[0, 0x1000, 0x2000, 0x3000, 0x4000, 0x5000]) + rng.below(0x48);
        poke(rng, f, 4, offset);
    }
    poke_anywhere(rng, f);
}

#[test]
fn hostile_virtio_blk() {
    let (mem, disk) = (Arc::new(TestMemory::new(MEMORY)), disk());
    let mut slow = VirtioPci::new(VirtioBlk::new(disk.clone(), false, "x").with_queues(3), mem.clone(), Arc::new(NoIrq));
    let mut idx = 0;
    fuzz(1, 6000, |rng| virtio(rng, &mem, &mut slow, &mut idx));
    // Something must have got through, or the test looks at nothing.
    assert!(disk.0.lock().unwrap().iter().any(|&b| b != 0));
}

#[test]
fn hostile_virtio_tablet() {
    let mem = Arc::new(TestMemory::new(MEMORY));
    let (mut f, pointer) = crate::virtio::input::tablet(mem.clone(), Arc::new(NoIrq));
    let mut idx = 0;
    fuzz(2, 6000, |rng| {
        pointer.abs(rng.next() as u32, rng.next() as u32);
        pointer.buttons(rng.next() as u8);
        pointer.wheel(rng.next() as i32);
        virtio(rng, &mem, &mut f, &mut idx);
    });
}

#[test]
fn hostile_ahci() {
    let (mem, disk) = (Arc::new(TestMemory::new(MEMORY)), disk());
    let drives = vec![
        Drive { kind: DriveKind::Disk { read_only: false }, backend: disk.clone(), serial: "a".into() },
        Drive { kind: DriveKind::Cdrom, backend: disk.clone(), serial: "b".into() },
        Drive { kind: DriveKind::Disk { read_only: true }, backend: disk.clone(), serial: "c".into() },
    ];
    let mut f = Ahci::new(drives, mem.clone(), Arc::new(NoIrq));
    let commands = [
        0x25, 0x35, 0x60, 0x61, 0xEC, 0xA0, 0xA1, 0x06, 0xEA, 0xEF, 0x24, 0x29, 0x30, 0x34, 0x39, 0x3D, 0x2F, 0x40, 0x42, 0xB0,
        0xC4, 0xC5, 0xC6, 0xC8, 0xCA, 0xE7, 0xF8, 0x27, 0x47, 0x63, 0x64, 0x65,
    ];
    let packets = [0x00, 0x03, 0x12, 0x1A, 0x1B, 0x1E, 0x25, 0x28, 0x2B, 0x42, 0x43, 0x46, 0x4A, 0x51, 0x52, 0x5A, 0xA8, 0xAD, 0xBE];
    mem.write_bytes(0x10000, &[0x5A; 0x90000]).unwrap();
    fuzz(3, 6000, |rng| {
        let port = 0x100 + rng.below(3) * 0x80;
        let mut w = |offset: u64, v: u32| f.bar_write(5, offset, &v.to_le_bytes());
        if rng.below(4) == 0 {
            w(port + 0x18, 0);
            w(port, 0x1000);
            w(port + 4, 0);
            w(port + 8, 0x2000);
            w(port + 0xC, 0);
            w(port + 0x18, 0x11);
        }
        for slot in 0..4u64 {
            let (header, table) = (0x1000 + slot * 32, 0x4000 + slot * 0x1000);
            let entries = rng.pick(&[0, 1, 2, 8, 0xFFFF]);
            mem.write_u32(header, entries << 16 | rng.pick(&[5, 5, 5, 0x25, 0x45, 0x1F])).unwrap();
            mem.write_bytes(header + 8, &table.to_le_bytes()).unwrap();
            let mut fis = [0u8; 20];
            fis.iter_mut().for_each(|b| *b = rng.value() as u8);
            (fis[0], fis[1], fis[2]) = (0x27, 0x80, rng.pick(&commands));
            if rng.below(2) == 0 {
                // An address and a count inside the disk.
                (fis[5], fis[13]) = (rng.below(3) as u8, 0);
                fis[6..11].fill(0);
                fis[7] = 0x40;
            }
            mem.write_bytes(table, &fis).unwrap();
            let mut packet = [0u8; 12];
            packet.iter_mut().for_each(|b| *b = rng.value() as u8);
            packet[0] = rng.pick(&packets);
            mem.write_bytes(table + 0x40, &packet).unwrap();
            for i in 0..8 {
                let at = if rng.below(8) == 0 { rng.value() } else { 0x10000 + rng.below(0x80000) };
                mem.write_bytes(table + 0x80 + i * 16, &at.to_le_bytes()).unwrap();
                mem.write_u32(table + 0x8C + i * 16, rng.pick(&[0, 1, 511, 4095, 0x3FFF, 0x3F_FFFF, u32::MAX])).unwrap();
            }
        }
        w(port + 0x34, rng.next() as u32 & 0xF);
        w(port + 0x38, rng.next() as u32 & 0xF);
        if rng.below(4) == 0 {
            let offset = port + rng.below(0x80);
            poke(rng, &mut f, 5, offset);
        }
        if rng.below(64) == 0 {
            poke_anywhere(rng, &mut f);
        }
        if rng.below(2) == 0 {
            // The ports have threads of their own: without some time for them, the next round stops every command before it starts.
            let until = std::time::Instant::now() + std::time::Duration::from_micros(500);
            let mut issued = [0xFF; 4];
            while issued != [0; 4] && std::time::Instant::now() < until {
                std::thread::yield_now();
                f.bar_read(5, port + 0x38, &mut issued);
            }
        }
    });
    drop(f); // waits for them
    assert_eq!(WORKER_PANICS.load(Ordering::SeqCst), 0);
    assert!(disk.0.lock().unwrap().iter().any(|&b| b != 0), "no command got through");
}

#[test]
fn hostile_xhci() {
    let mem = Arc::new(TestMemory::new(MEMORY));
    let (mut f, tablet) = crate::xhci::tablet(mem.clone(), Arc::new(NoIrq));
    fuzz(4, 6000, |rng| {
        let mut w = |offset: u64, v: u32| f.bar_write(0, offset, &v.to_le_bytes());
        if rng.below(16) == 0 {
            let start = [
                (0x40, 2),
                (0x58, 0x1000 | 1),
                (0x5C, 0),
                (0x70, 0x800),
                (0x74, 0),
                (0x1028, 1),
                (0x1038, 0x2000),
                (0x103C, 0),
                (0x1030, 0x900),
                (0x1034, 0),
                (0x1020, 2),
                (0x40, 5),
            ];
            start.into_iter().for_each(|(o, v)| w(o, v));
        }
        for slot in 0..9u64 {
            mem.write_bytes(0x800 + slot * 8, &(0x4000 + slot * 0x400).to_le_bytes()).unwrap();
        }
        mem.write_bytes(0x900, &0x2000u64.to_le_bytes()).unwrap();
        mem.write_u32(0x908, rng.pick(&[1, 16, 64, 256, 0xFFFF])).unwrap();
        // Rings of commands and transfers, and the input context that puts the endpoints on them.
        for (ring, kinds) in [(0x1000u64, &[9, 9, 10, 11, 11, 12, 12, 13, 14, 15, 16, 17, 23, 6][..]), (0x6000, &[1, 1, 2, 3, 4, 7, 6]), (0x7000, &[1, 1, 1, 7, 6])] {
            for i in 0..32 {
                let kind = rng.pick(kinds);
                let param = match kind {
                    6 => rng.pick(&[ring, ring, ring + 0x100, 0x6000]),
                    2 => u64::from_le_bytes([rng.pick(&[0x80, 0x81, 0, 0x21, 0xA1]), rng.pick(&[6, 6, 0, 5, 9, 10]), rng.below(4) as u8, rng.pick(&[1, 2, 3, 0x22]), 0, 0, rng.next() as u8, 0]),
                    9..=17 => 0x3000 | rng.below(2),
                    _ => rng.value(),
                };
                mem.write_bytes(ring + i * 16, &param.to_le_bytes()).unwrap();
                mem.write_u32(ring + i * 16 + 8, rng.value() as u32).unwrap();
                let extra = (rng.next() as u32 & 0x3FF | 1) & !(rng.below(16) as u32 / 15);
                let slot = (1 + rng.below(3) as u32) << 24 | rng.pick(&[1, 3, 3, 31]) << 16;
                mem.write_u32(ring + i * 16 + 12, kind << 10 | extra | if ring == 0x1000 { slot } else { 0 }).unwrap();
            }
        }
        mem.write_u32(0x3004, rng.pick(&[0b11, 0b1001, 0b1011, u32::MAX])).unwrap();
        mem.write_u32(0x3024, 1 << 16).unwrap();
        mem.write_bytes(0x3048, &(0x6000 | rng.below(2)).to_le_bytes()).unwrap();
        mem.write_bytes(0x3088, &(0x7000 | rng.below(2)).to_le_bytes()).unwrap();
        if rng.below(8) == 0 {
            scribble(rng, &mem, 16);
        }
        w(0x2000, 0);
        w(0x2004 + rng.below(4) * 4, rng.pick(&[1, 3]));
        tablet.abs(rng.next() as u32, rng.next() as u32);
        tablet.buttons(rng.next() as u8);
        tablet.wheel(rng.next() as i32);
        w(0x1038, 0x2000 + rng.below(64) as u32 * 16);
        if rng.below(4) == 0 {
            let offset = rng.pick(&[0, 0x40, 0x440, 0x500, 0x1020, 0x2000]) + rng.below(0x40);
            poke(rng, &mut f, 0, offset);
        }
        poke_anywhere(rng, &mut f);
    });
}

struct Mapper;
impl crate::display::MemoryMapper for Mapper {
    fn map(&self, _: u64, _: *mut u8, _: u64) -> Result<(), String> {
        Ok(())
    }
    fn unmap(&self, _: u64, _: u64) -> Result<(), String> {
        Ok(())
    }
}

#[test]
fn hostile_vga() {
    let (mut f, display) = crate::bochs::BochsDisplay::new(Arc::new(Mapper));
    let mut image = Vec::new();
    fuzz(5, 4000, |rng| {
        for _ in 0..16 {
            let offset = 0x500 + rng.below(16) * 2;
            f.bar_write(2, offset, &(rng.value() as u16).to_le_bytes());
        }
        poke_anywhere(rng, &mut f);
        if rng.below(100) == 0
            && let Some(s) = display.scanout()
        {
            s.copy_packed(&mut image);
        }
    });
}

#[test]
fn hostile_pci_bus() {
    let mem = Arc::new(TestMemory::new(MEMORY));
    let root = Arc::new(Mutex::new(PciRoot::new()));
    {
        let mut r = root.lock().unwrap();
        r.add(Box::new(crate::bochs::BochsDisplay::new(Arc::new(Mapper)).0));
        r.add(Box::new(VirtioPci::new(VirtioBlk::new(disk(), false, "x"), mem.clone(), Arc::new(NoIrq))));
        let drive = Drive { kind: DriveKind::Cdrom, backend: disk(), serial: "y".into() };
        r.add(Box::new(Ahci::new(vec![drive], mem.clone(), Arc::new(NoIrq))));
        r.add(Box::new(crate::xhci::tablet(mem.clone(), Arc::new(NoIrq)).0));
        r.add(Box::new(crate::virtio::input::tablet(mem.clone(), Arc::new(NoIrq)).0));
    }
    let (mut io, mut ecam) = (PciConfigIo(root.clone()), PciEcam(root.clone()));
    let mut windows = [0u64, 0xC000_0000, !0 << 40].map(|base| PciMmioWindow { base, root: root.clone() });
    fuzz(6, 60_000, |rng| {
        let mut read = [0; 8];
        let n = rng.pick(&[1usize, 2, 4]);
        if rng.below(2) == 0 {
            let address = 0x8000_0000 | rng.below(8) << 11 | rng.below(64) << 2;
            io.write(0, &(address as u32).to_le_bytes());
            io.write(4 + rng.below(4), &rng.bytes()[..1]);
            io.write(4, &(rng.value() as u32).to_le_bytes());
            io.read(rng.below(8), &mut read[..n]);
        } else {
            let offset = rng.pick(&[rng.0 % 0x1000_0000, (rng.0 % 8) << 15 | rng.0 >> 20 & 0xFFF]);
            ecam.write(offset, &rng.bytes());
            ecam.read(offset, &mut read[..n]);
        }
        let window = &mut windows[rng.below(3) as usize];
        let offset = rng.value() % (1 << 40);
        window.write(offset, &rng.bytes());
        window.read(offset, &mut read);
    });
}

#[test]
fn hostile_port_devices() {
    let control = Arc::new(crate::VmControl::new());
    let (serial, input) = crate::serial::Serial::new(Box::new(std::io::sink()));
    let mut fw_cfg = crate::fw_cfg::FwCfg::new(4);
    fw_cfg.add_file("etc/test", vec![1; 100]);
    fw_cfg.add_inbox("opt/inbox", 4096, Box::new(|text| format!("{} bytes", text.len())));
    let pit = Arc::new(Mutex::new(crate::pit::Pit::new()));
    let ps2 = crate::i8042::I8042::new(Box::new(|_, _| {}), Box::new(|| {}));
    let ps2 = Mutex::new(ps2);
    let mut devices: Vec<(Box<dyn Device>, u64)> = vec![
        (Box::new(serial), 8),
        (Box::new(fw_cfg), 2),
        (Box::new(crate::cmos::Cmos::new(0)), 2),
        (Box::new(crate::pit::PortB(pit.clone())), 1),
        (Box::new(crate::debug::DebugCon::new(Box::new(std::io::sink()))), 1),
        (Box::new(crate::pm::AcpiPm::new(control.clone(), Box::new(|_| {}))), 16),
        (Box::new(crate::pm::ResetPort::new(control.clone())), 1),
        (Box::new(crate::ioapic::IoApic::new(Arc::new(|_| {}))), 0x1000),
    ];
    fuzz(7, 200_000, |rng| {
        let i = rng.below(devices.len() as u64) as usize;
        let (device, len) = &mut devices[i];
        let offset = rng.below(*len);
        if rng.below(2) == 0 {
            device.write(offset, &rng.bytes());
        } else {
            device.read(offset, &mut [0; 8][..rng.pick(&[1, 2, 4, 8])]);
        }
        let mut p = pit.lock().unwrap();
        p.write(rng.below(4), &rng.bytes());
        p.read(rng.below(4), &mut [0; 4]);
        p.tick(Instant::now());
        p.next_irq_deadline();
        let mut k = ps2.lock().unwrap();
        let port = rng.pick(&[0x60, 0x64]);
        k.write(port, rng.next() as u8);
        k.read(port);
        k.key(rng.next() as u8, rng.below(2) == 0, rng.below(2) == 0);
        k.mouse(rng.next() as i32, rng.next() as i32, rng.next() as u8);
        if rng.below(100) == 0 {
            input.push(&rng.bytes());
        }
    });
}
