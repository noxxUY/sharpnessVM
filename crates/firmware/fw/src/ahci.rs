//! Polled AHCI driver: SATA disks (ATA) and CD/DVD drives (ATAPI). One command at a time, in slot 0.
use crate::mmio::{read32, write32};
use crate::pci::{self, Bdf, Device};
use crate::time::now_us;
use alloc::alloc::{Layout, alloc_zeroed};
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{Ordering, compiler_fence};
use fwcore::block::{BlockRead, IoError, SECTOR};

const CLASS_AHCI: u32 = 0x01_06_01;
const CHUNK: usize = 1 << 20;

const P_CLB: u64 = 0x00;
const P_FB: u64 = 0x08;
const P_IS: u64 = 0x10;
const P_IE: u64 = 0x14;
const P_CMD: u64 = 0x18;
const P_TFD: u64 = 0x20;
const P_SIG: u64 = 0x24;
const P_SSTS: u64 = 0x28;
const P_SERR: u64 = 0x30;
const P_CI: u64 = 0x38;

const CMD_ST: u32 = 1;
const CMD_FRE: u32 = 1 << 4;
const CMD_FR: u32 = 1 << 14;
const CMD_CR: u32 = 1 << 15;
const IS_TFES: u32 = 1 << 30;

pub struct Drive {
    regs: u64,
    /// Command list (1 KiB), received FIS (256 bytes) and command table, in one 4 KiB page.
    page: *mut u8,
    pub bdf: Bdf,
    pub port: u8,
    pub cdrom: bool,
    /// In 512-byte sectors.
    sectors: u64,
}

enum Io<'a> {
    None,
    Read(&'a mut [u8]),
    Write(&'a [u8]),
}

/// Every drive behind every AHCI controller.
pub fn probe(devs: &[Device]) -> Vec<Drive> {
    let mut out = Vec::new();
    for d in devs.iter().filter(|d| d.class == CLASS_AHCI) {
        let Some(bar) = d.bar(5) else { continue };
        let hba = bar.addr;
        let implemented = unsafe {
            write32(hba + 4, 1 << 31); // AHCI mode, interrupts off
            read32(hba + 0x0C)
        };
        for port in (0..32u8).filter(|p| implemented >> p & 1 != 0) {
            match Drive::probe(hba + 0x100 + port as u64 * 0x80, d.bdf, port) {
                Ok(Some(drive)) => {
                    let kind = if drive.cdrom { "DVD" } else { "disk" };
                    crate::println!("sata{port}: {kind}, {} MiB", drive.sectors >> 11);
                    out.push(drive);
                }
                Ok(None) => {}
                Err(e) => crate::println!("sata{port}: {e}"),
            }
        }
        let _ = pci::cfg_read16(d.bdf, 0);
    }
    out
}

impl Drive {
    fn probe(regs: u64, bdf: Bdf, port: u8) -> Result<Option<Self>, &'static str> {
        if unsafe { read32(regs + P_SSTS) } & 0xF != 3 {
            return Ok(None);
        }
        let page = unsafe { alloc_zeroed(Layout::from_size_align(4096, 4096).unwrap()) };
        let mut d = Self { regs, page, bdf, port, cdrom: false, sectors: 0 };
        if !d.stop() {
            return Err("the port does not stop");
        }
        unsafe {
            write32(regs + P_CLB, page as u32);
            write32(regs + P_CLB + 4, 0);
            write32(regs + P_FB, page as u32 + 0x400);
            write32(regs + P_FB + 4, 0);
            write32(regs + P_IE, 0);
        }
        d.start();
        let end = now_us() + 1_000_000;
        while unsafe { read32(regs + P_TFD) } & 0x88 != 0 && now_us() < end {}
        d.cdrom = match unsafe { read32(regs + P_SIG) } {
            0x0000_0101 => false,
            0xEB14_0101 => true,
            _ => return Ok(None),
        };
        if d.cdrom {
            let mut cap = [0u8; 8];
            // The first commands after a reset report "unit attention".
            let ok = (0..5).any(|_| d.packet(&[0x25], Io::Read(&mut cap)).is_ok() || d.packet(&[3, 0, 0, 0, 18], Io::Read(&mut [0; 18])).is_err());
            let last = u32::from_be_bytes([cap[0], cap[1], cap[2], cap[3]]) as u64;
            if !ok || last == 0 {
                return Err("DVD drive without a disc");
            }
            d.sectors = (last + 1) * 4;
        } else {
            let mut id = [0u8; 512];
            d.command(0xEC, 0, 0, None, Io::Read(&mut id)).map_err(|_| "IDENTIFY failed")?;
            d.sectors = u64::from_le_bytes(id[200..208].try_into().unwrap());
        }
        Ok(Some(d))
    }

    fn stop(&self) -> bool {
        unsafe {
            let cmd = read32(self.regs + P_CMD);
            write32(self.regs + P_CMD, cmd & !CMD_ST);
            let end = now_us() + 1_000_000;
            while read32(self.regs + P_CMD) & CMD_CR != 0 {
                if now_us() > end {
                    return false;
                }
            }
            write32(self.regs + P_CMD, cmd & !(CMD_ST | CMD_FRE));
            while read32(self.regs + P_CMD) & CMD_FR != 0 {
                if now_us() > end {
                    return false;
                }
            }
        }
        true
    }

    fn start(&self) {
        unsafe {
            write32(self.regs + P_SERR, u32::MAX);
            write32(self.regs + P_IS, u32::MAX);
            let cmd = read32(self.regs + P_CMD);
            write32(self.regs + P_CMD, cmd | CMD_FRE | 6); // power and spin-up too
            write32(self.regs + P_CMD, cmd | CMD_FRE | 6 | CMD_ST);
        }
    }

    /// Leaves the port idle before the OS takes the memory back.
    pub fn shut_down(&self) {
        self.stop();
    }

    fn packet(&mut self, cdb: &[u8], io: Io) -> Result<(), IoError> {
        let mut p = [0u8; 16];
        p[..cdb.len()].copy_from_slice(cdb);
        self.command(0xA0, 0, 0, Some(p), io)
    }

    fn command(&mut self, op: u8, lba: u64, count: u16, packet: Option<[u8; 16]>, io: Io) -> Result<(), IoError> {
        let (addr, len, write) = match &io {
            Io::None => (0, 0, false),
            Io::Read(b) => (b.as_ptr() as u64, b.len(), false),
            Io::Write(b) => (b.as_ptr() as u64, b.len(), true),
        };
        let l = lba.to_le_bytes();
        let c = count.to_le_bytes();
        // DMA bit of the features register for packets with data.
        let feature = (packet.is_some() && len > 0) as u8;
        let fis = [0x27, 0x80, op, feature, l[0], l[1], l[2], 0x40, l[3], l[4], l[5], 0, c[0], c[1], 0, 0, 0, 0, 0, 0];
        let flags = 5 | (write as u32) << 6 | (packet.is_some() as u32) << 5 | ((len > 0) as u32) << 16;
        unsafe {
            let table = self.page.add(0x800);
            core::ptr::copy_nonoverlapping(fis.as_ptr(), table, 20);
            core::ptr::copy_nonoverlapping(packet.unwrap_or([0; 16]).as_ptr(), table.add(0x40), 16);
            let prd = table.add(0x80) as *mut u32;
            prd.write_volatile(addr as u32);
            prd.add(1).write_volatile((addr >> 32) as u32);
            prd.add(2).write_volatile(0);
            prd.add(3).write_volatile((len as u32).wrapping_sub(1) & 0x3F_FFFF);
            let head = self.page as *mut u32;
            head.write_volatile(flags);
            head.add(1).write_volatile(0);
            head.add(2).write_volatile(table as u32);
            head.add(3).write_volatile(0);
            write32(self.regs + P_IS, u32::MAX);
            compiler_fence(Ordering::SeqCst);
            write32(self.regs + P_CI, 1);
            let end = now_us() + 30_000_000;
            loop {
                let is = read32(self.regs + P_IS);
                if is & IS_TFES != 0 || now_us() > end {
                    self.stop();
                    self.start();
                    return Err(IoError);
                }
                if read32(self.regs + P_CI) & 1 == 0 {
                    break;
                }
            }
            compiler_fence(Ordering::SeqCst);
        }
        Ok(())
    }

    /// Reads whole device blocks into a buffer the controller can address.
    fn read_blocks(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), IoError> {
        if self.cdrom {
            let (l, n) = (((lba / 4) as u32).to_be_bytes(), ((buf.len() / 2048) as u16).to_be_bytes());
            self.packet(&[0x28, 0, l[0], l[1], l[2], l[3], 0, n[0], n[1]], Io::Read(buf))
        } else {
            self.command(0x25, lba, (buf.len() / SECTOR) as u16, None, Io::Read(buf))
        }
    }
}

impl BlockRead for Drive {
    fn sectors(&self) -> u64 {
        self.sectors
    }

    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), IoError> {
        if lba.checked_add((buf.len() / SECTOR) as u64).is_none_or(|e| e > self.sectors) {
            return Err(IoError);
        }
        let unit = if self.cdrom { 4 } else { 1 };
        if lba % unit == 0 && buf.len() % (unit as usize * SECTOR) == 0 && buf.as_ptr() as usize % 2 == 0 {
            let mut at = lba;
            for chunk in buf.chunks_mut(CHUNK) {
                self.read_blocks(at, chunk)?;
                at += (chunk.len() / SECTOR) as u64;
            }
            return Ok(());
        }
        // Unaligned: through a buffer of whole blocks.
        let mut bounce = vec![0u16; (CHUNK / 2 + 2048).min(buf.len() / 2 + 2048)];
        let (mut at, mut done) = (lba, 0);
        while done < buf.len() {
            let skip = (at % unit) as usize * SECTOR;
            let want = (buf.len() - done).min(CHUNK - skip);
            let len = (skip + want).next_multiple_of(unit as usize * SECTOR);
            let bytes = unsafe { core::slice::from_raw_parts_mut(bounce.as_mut_ptr() as *mut u8, len) };
            self.read_blocks(at - at % unit, bytes)?;
            buf[done..done + want].copy_from_slice(&bytes[skip..skip + want]);
            done += want;
            at += (want / SECTOR) as u64;
        }
        Ok(())
    }

    fn write(&mut self, lba: u64, buf: &[u8]) -> Result<(), IoError> {
        if self.cdrom || lba.checked_add((buf.len() / SECTOR) as u64).is_none_or(|e| e > self.sectors) {
            return Err(IoError);
        }
        let mut at = lba;
        for chunk in buf.chunks(CHUNK) {
            let n = (chunk.len() / SECTOR) as u16;
            if chunk.as_ptr() as usize % 2 == 0 {
                self.command(0x35, at, n, None, Io::Write(chunk))?;
            } else {
                let mut copy = vec![0u16; chunk.len() / 2];
                let bytes = unsafe { core::slice::from_raw_parts_mut(copy.as_mut_ptr() as *mut u8, chunk.len()) };
                bytes.copy_from_slice(chunk);
                self.command(0x35, at, n, None, Io::Write(bytes))?;
            }
            at += n as u64;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), IoError> {
        if self.cdrom { Ok(()) } else { self.command(0xEA, 0, 0, None, Io::None) }
    }
}
