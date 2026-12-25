//! Modern (virtio 1.x) PCI transport and a polling virtio-blk driver.
use crate::mmio::*;
use crate::pci::{self, Device};
use alloc::alloc::{Layout, alloc_zeroed};
use core::sync::atomic::{Ordering, compiler_fence};
use fwcore::block::{BlockRead, IoError, SECTOR};

pub const VIRTIO_VENDOR: u16 = 0x1AF4;
pub const VIRTIO_BLK_DEVICE: u16 = 0x1042;

const ST_ACK: u8 = 1;
const ST_DRIVER: u8 = 2;
const ST_DRIVER_OK: u8 = 4;
const ST_FEATURES_OK: u8 = 8;
const ST_FAILED: u8 = 0x80;

const F_VERSION_1: u64 = 1 << 32;
const QSIZE: u16 = 16;
const CHUNK: usize = 128 * 1024;

// Common configuration structure offsets.
const C_DFSEL: u64 = 0;
const C_DF: u64 = 4;
const C_GFSEL: u64 = 8;
const C_GF: u64 = 12;
const C_MSIX: u64 = 16;
const C_STATUS: u64 = 20;
const C_QSEL: u64 = 22;
const C_QSIZE: u64 = 24;
const C_QMSIX: u64 = 26;
const C_QENABLE: u64 = 28;
const C_QNOTIFY_OFF: u64 = 30;
const C_QDESC: u64 = 32;
const C_QDRIVER: u64 = 40;
const C_QDEVICE: u64 = 48;

pub struct VirtioBlk {
    common: u64,
    notify: u64,
    desc: *mut u8,
    avail: *mut u8,
    used: *mut u8,
    next_avail: u16,
    last_used: u16,
    capacity: u64,
    pub bdf: pci::Bdf,
}

struct Cap {
    bar: u8,
    offset: u32,
}

fn find_caps(d: &Device) -> Option<(Cap, Cap, Cap, u32)> {
    let b = d.bdf;
    if pci::cfg_read16(b, 6) & 0x10 == 0 {
        return None;
    }
    let (mut common, mut notify, mut device, mut mult) = (None, None, None, 0);
    let mut p = pci::cfg_read8(b, 0x34) as u16 & !3;
    let mut guard = 0;
    while p != 0 && guard < 48 {
        guard += 1;
        if pci::cfg_read8(b, p) == 0x09 {
            let cfg_type = pci::cfg_read8(b, p + 3);
            let cap = Cap { bar: pci::cfg_read8(b, p + 4), offset: pci::cfg_read32(b, p + 8) };
            match cfg_type {
                1 => common = Some(cap),
                2 => {
                    mult = pci::cfg_read32(b, p + 16);
                    notify = Some(cap)
                }
                4 => device = Some(cap),
                _ => {}
            }
        }
        p = pci::cfg_read8(b, p + 1) as u16 & !3;
    }
    Some((common?, notify?, device?, mult))
}

impl VirtioBlk {
    pub fn probe(d: &Device) -> Result<Self, &'static str> {
        let (common, notify, devcfg, mult) = find_caps(d).ok_or("missing virtio capabilities")?;
        let base = |c: &Cap| d.bar(c.bar).map(|b| b.addr + c.offset as u64);
        let (common, notify, devcfg) = (
            base(&common).ok_or("common cfg BAR missing")?,
            base(&notify).ok_or("notify BAR missing")?,
            base(&devcfg).ok_or("device cfg BAR missing")?,
        );
        unsafe {
            write8(common + C_STATUS, 0);
            while read8(common + C_STATUS) != 0 {}
            write8(common + C_STATUS, ST_ACK);
            write8(common + C_STATUS, ST_ACK | ST_DRIVER);
            write32(common + C_DFSEL, 1);
            let hi = read32(common + C_DF) as u64;
            if hi << 32 & F_VERSION_1 == 0 {
                write8(common + C_STATUS, ST_FAILED);
                return Err("device does not offer VIRTIO_F_VERSION_1");
            }
            write32(common + C_GFSEL, 0);
            write32(common + C_GF, 0);
            write32(common + C_GFSEL, 1);
            write32(common + C_GF, (F_VERSION_1 >> 32) as u32);
            write8(common + C_STATUS, ST_ACK | ST_DRIVER | ST_FEATURES_OK);
            if read8(common + C_STATUS) & ST_FEATURES_OK == 0 {
                write8(common + C_STATUS, ST_FAILED);
                return Err("FEATURES_OK rejected");
            }
            write16(common + C_MSIX, 0xFFFF);

            write16(common + C_QSEL, 0);
            let max = read16(common + C_QSIZE);
            if max == 0 {
                return Err("queue 0 unavailable");
            }
            let qsize = QSIZE.min(max);
            write16(common + C_QSIZE, qsize);
            write16(common + C_QMSIX, 0xFFFF);
            let q = qsize as usize;
            let mem = |size: usize, align: usize| alloc_zeroed(Layout::from_size_align(size, align).unwrap());
            let desc = mem(16 * q, 4096);
            let avail = mem(6 + 2 * q, 4096);
            let used = mem(6 + 8 * q, 4096);
            write64(common + C_QDESC, desc as u64);
            write64(common + C_QDRIVER, avail as u64);
            write64(common + C_QDEVICE, used as u64);
            write16(common + C_QENABLE, 1);
            let noff = read16(common + C_QNOTIFY_OFF) as u64;
            write8(common + C_STATUS, ST_ACK | ST_DRIVER | ST_FEATURES_OK | ST_DRIVER_OK);
            let capacity = read32(devcfg) as u64 | (read32(devcfg + 4) as u64) << 32;
            Ok(Self {
                common,
                notify: notify + noff * mult as u64,
                desc,
                avail,
                used,
                next_avail: 0,
                last_used: 0,
                capacity,
                bdf: d.bdf,
            })
        }
    }

    fn request(&mut self, ty: u32, sector: u64, data: *mut u8, len: usize) -> Result<(), IoError> {
        #[repr(C)]
        struct Hdr {
            ty: u32,
            reserved: u32,
            sector: u64,
        }
        let hdr = Hdr { ty, reserved: 0, sector };
        let mut status: u8 = 0xFF;
        unsafe {
            let d = self.desc as *mut u64;
            let fill = |i: usize, addr: u64, len: u32, flags: u16, next: u16| {
                let p = d.add(i * 2);
                p.write_volatile(addr);
                (p.add(1) as *mut u32).write_volatile(len);
                (p.add(1) as *mut u16).add(2).write_volatile(flags);
                (p.add(1) as *mut u16).add(3).write_volatile(next);
            };
            fill(0, &hdr as *const _ as u64, 16, 1, 1); // NEXT
            fill(1, data as u64, len as u32, if ty == 1 { 1 } else { 1 | 2 }, 2); // NEXT, and WRITE when the device writes
            fill(2, &mut status as *mut u8 as u64, 1, 2, 0); // WRITE
            let qsize = QSIZE as u16;
            let ring = self.avail.add(4) as *mut u16;
            ring.add((self.next_avail % qsize) as usize).write_volatile(0);
            compiler_fence(Ordering::SeqCst);
            self.next_avail = self.next_avail.wrapping_add(1);
            (self.avail.add(2) as *mut u16).write_volatile(self.next_avail);
            compiler_fence(Ordering::SeqCst);
            write16(self.notify, 0);
            let used_idx = self.used.add(2) as *const u16;
            let mut spins = 0u64;
            while used_idx.read_volatile() == self.last_used {
                spins += 1;
                if spins > 200_000_000 {
                    return Err(IoError);
                }
                core::hint::spin_loop();
            }
            self.last_used = self.last_used.wrapping_add(1);
            compiler_fence(Ordering::SeqCst);
            if (&status as *const u8).read_volatile() != 0 {
                return Err(IoError);
            }
        }
        let _ = self.common;
        Ok(())
    }
}

impl BlockRead for VirtioBlk {
    fn sectors(&self) -> u64 {
        self.capacity
    }
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), IoError> {
        let mut sector = lba;
        for chunk in buf.chunks_mut(CHUNK) {
            self.request(0, sector, chunk.as_mut_ptr(), chunk.len())?; // VIRTIO_BLK_T_IN
            sector += (chunk.len() / SECTOR) as u64;
        }
        Ok(())
    }
    fn write(&mut self, lba: u64, buf: &[u8]) -> Result<(), IoError> {
        let mut sector = lba;
        for chunk in buf.chunks(CHUNK) {
            self.request(1, sector, chunk.as_ptr() as *mut u8, chunk.len())?; // VIRTIO_BLK_T_OUT
            sector += (chunk.len() / SECTOR) as u64;
        }
        Ok(())
    }
}
