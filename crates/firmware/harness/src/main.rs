//! Minimal WHP runner for firmware development: 1 vCPU, RAM, ROM, COM1, debugcon, CMOS,
//! fw_cfg (signature, directory, etc/e820) and the debug-exit port. Not part of the product.
use std::collections::VecDeque;
use std::ffi::c_void;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use windows::Win32::System::Hypervisor::*;
use windows::Win32::System::Memory::*;

const ROM_SIZE: u64 = 2 << 20;

struct Mem(*mut c_void);
fn alloc(size: u64) -> Mem {
    let p = unsafe { VirtualAlloc(None, size as usize, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) };
    assert!(!p.is_null());
    Mem(p)
}

const BAR_SIZE: u64 = 0x4000;

struct VBlk {
    disk: Option<std::fs::File>,
    ram: *mut u8,
    ram_size: u64,
    bar: u64,
    sizing: bool,
    cmd: u16,
    cfg_addr: u32,
    status: u8,
    dfsel: u32,
    gfsel: u32,
    qsel: u16,
    qsize: u16,
    qenable: u16,
    desc: u64,
    avail: u64,
    used: u64,
    last_avail: u16,
    isr: u8,
}

impl VBlk {
    fn gm(&self, gpa: u64, len: usize) -> &mut [u8] {
        assert!(gpa + len as u64 <= self.ram_size, "virtio DMA outside RAM: {gpa:#x}");
        unsafe { std::slice::from_raw_parts_mut(self.ram.add(gpa as usize), len) }
    }
    fn capacity(&self) -> u64 {
        self.disk.as_ref().map(|f| f.metadata().unwrap().len() / 512).unwrap_or(0)
    }
    fn cap(&self, dst: &mut [u8; 256], at: usize, next: u8, ty: u8, off: u32, len: u32, caplen: u8) {
        dst[at] = 9;
        dst[at + 1] = next;
        dst[at + 2] = caplen;
        dst[at + 3] = ty;
        dst[at + 4] = 4;
        dst[at + 8..at + 12].copy_from_slice(&off.to_le_bytes());
        dst[at + 12..at + 16].copy_from_slice(&len.to_le_bytes());
        if ty == 2 {
            dst[at + 16..at + 20].copy_from_slice(&4u32.to_le_bytes());
        }
    }
    fn cfg_space(&self) -> [u8; 256] {
        let mut c = [0u8; 256];
        c[0..2].copy_from_slice(&0x1AF4u16.to_le_bytes());
        c[2..4].copy_from_slice(&0x1042u16.to_le_bytes());
        c[4..6].copy_from_slice(&self.cmd.to_le_bytes());
        c[6..8].copy_from_slice(&0x0010u16.to_le_bytes());
        c[8] = 1; // revision
        c[9..12].copy_from_slice(&[0x00, 0x00, 0x01]); // prog_if, subclass (SCSI), class (storage)
        c[0x2C..0x2E].copy_from_slice(&0x1AF4u16.to_le_bytes());
        c[0x2E..0x30].copy_from_slice(&2u16.to_le_bytes());
        c[0x34] = 0x40;
        self.cap(&mut c, 0x40, 0x50, 1, 0x0000, 0x38, 16);
        self.cap(&mut c, 0x50, 0x70, 2, 0x1000, 4, 20);
        self.cap(&mut c, 0x70, 0x80, 3, 0x2000, 4, 16);
        self.cap(&mut c, 0x80, 0x00, 4, 0x3000, 16, 16);
        let flags = 0x0Cu32; // 64-bit, prefetchable
        let (lo, hi) = if self.sizing {
            (((!(BAR_SIZE - 1)) as u32 & !0xF) | flags, 0xFFFF_FFFFu32)
        } else {
            ((self.bar as u32 & !0xF) | flags, (self.bar >> 32) as u32)
        };
        c[0x20..0x24].copy_from_slice(&lo.to_le_bytes());
        c[0x24..0x28].copy_from_slice(&hi.to_le_bytes());
        c
    }
    fn cfg_read(&self, off: usize) -> u32 {
        let c = self.cfg_space();
        u32::from_le_bytes(c[off & 0xFC..(off & 0xFC) + 4].try_into().unwrap())
    }
    fn cfg_write(&mut self, off: usize, v: u32) {
        match off & 0xFC {
            0x04 => self.cmd = v as u16,
            0x20 => {
                if v == 0xFFFF_FFFF { self.sizing = true } else { self.sizing = false; self.bar = (self.bar & !0xFFFF_FFFF) | (v as u64 & !0xF) }
            }
            0x24 => {
                if v == 0xFFFF_FFFF { self.sizing = true } else { self.sizing = false; self.bar = (self.bar & 0xFFFF_FFFF) | (v as u64) << 32 }
            }
            _ => {}
        }
    }

    fn mmio_read(&mut self, off: u64, size: u8) -> u64 {
        match off {
            0..=0x37 => match off {
                0 => self.dfsel as u64,
                4 => if self.dfsel == 1 { 1 } else { 0 }, // VERSION_1 (bit 32)
                8 => self.gfsel as u64,
                16 => 0xFFFF,
                18 => 1,
                20 => self.status as u64,
                22 => self.qsel as u64,
                24 => 16,
                28 => self.qenable as u64,
                30 => 0,
                _ => 0,
            },
            0x2000 => { let v = self.isr; self.isr = 0; v as u64 }
            0x3000..=0x300F => (self.capacity() >> ((off - 0x3000) * 8)) & if size >= 8 { u64::MAX } else { (1u64 << (size as u32 * 8)) - 1 },
            _ => 0,
        }
    }

    fn mmio_write(&mut self, off: u64, size: u8, v: u64) {
        match off {
            0 => self.dfsel = v as u32,
            8 => self.gfsel = v as u32,
            20 => { self.status = v as u8; if v == 0 { self.qenable = 0; self.last_avail = 0 } }
            22 => self.qsel = v as u16,
            24 => self.qsize = v as u16,
            28 => self.qenable = v as u16,
            32 => self.desc = if size == 8 { v } else { (self.desc & !0xFFFF_FFFF) | v },
            36 => self.desc = (self.desc & 0xFFFF_FFFF) | v << 32,
            40 => self.avail = if size == 8 { v } else { (self.avail & !0xFFFF_FFFF) | v },
            44 => self.avail = (self.avail & 0xFFFF_FFFF) | v << 32,
            48 => self.used = if size == 8 { v } else { (self.used & !0xFFFF_FFFF) | v },
            52 => self.used = (self.used & 0xFFFF_FFFF) | v << 32,
            0x1000 => self.process(),
            _ => {}
        }
    }

    fn process(&mut self) {
        use std::io::{Read, Seek, SeekFrom, Write};
        let qs = self.qsize.max(1);
        loop {
            let avail_idx = u16::from_le_bytes(self.gm(self.avail + 2, 2).try_into().unwrap());
            if avail_idx == self.last_avail {
                break;
            }
            let head = u16::from_le_bytes(self.gm(self.avail + 4 + 2 * (self.last_avail % qs) as u64, 2).try_into().unwrap());
            // Walk the chain.
            let mut chain = vec![];
            let mut i = head;
            loop {
                let d = self.gm(self.desc + 16 * i as u64, 16).to_vec();
                let addr = u64::from_le_bytes(d[0..8].try_into().unwrap());
                let len = u32::from_le_bytes(d[8..12].try_into().unwrap());
                let flags = u16::from_le_bytes(d[12..14].try_into().unwrap());
                let next = u16::from_le_bytes(d[14..16].try_into().unwrap());
                chain.push((addr, len, flags));
                if flags & 1 == 0 { break }
                i = next;
            }
            let hdr = self.gm(chain[0].0, 16).to_vec();
            let ty = u32::from_le_bytes(hdr[0..4].try_into().unwrap());
            let sector = u64::from_le_bytes(hdr[8..16].try_into().unwrap());
            let mut status = 0u8;
            let mut written = 0u32;
            if ty == 0 {
                let mut off = sector * 512;
                for &(addr, len, _) in &chain[1..chain.len() - 1] {
                    let mut buf = vec![0u8; len as usize];
                    let f = self.disk.as_mut().unwrap();
                    f.seek(SeekFrom::Start(off)).unwrap();
                    if f.read_exact(&mut buf).is_err() { status = 1 }
                    self.gm(addr, len as usize).copy_from_slice(&buf);
                    off += len as u64;
                    written += len;
                }
            } else if ty == 1 {
                status = 1;
                let _ = std::io::stdout().flush();
            } else { status = 2 }
            let (saddr, _, _) = *chain.last().unwrap();
            self.gm(saddr, 1)[0] = status;
            let used_idx = u16::from_le_bytes(self.gm(self.used + 2, 2).try_into().unwrap());
            let e = self.used + 4 + 8 * (used_idx % qs) as u64;
            self.gm(e, 4).copy_from_slice(&(head as u32).to_le_bytes());
            self.gm(e + 4, 4).copy_from_slice(&(written + 1).to_le_bytes());
            self.gm(self.used + 2, 2).copy_from_slice(&used_idx.wrapping_add(1).to_le_bytes());
            self.last_avail = self.last_avail.wrapping_add(1);
        }
    }
}

struct Dev {
    start: std::time::Instant,
    blk: VBlk,
    input: Arc<Mutex<VecDeque<u8>>>,
    fw_sel: u16,
    fw_data: Vec<u8>,
    fw_off: usize,
    ram_mb: u64,
    cmos_idx: u8,
    debugcon: Vec<u8>,
}

impl Dev {
    fn fw_item(&self, sel: u16) -> Vec<u8> {
        let mut e820 = Vec::new();
        e820.extend(0u64.to_le_bytes());
        e820.extend((self.ram_mb << 20).to_le_bytes());
        e820.extend(1u32.to_le_bytes());
        match sel {
            0 => b"QEMU".to_vec(),
            1 => 1u32.to_le_bytes().to_vec(),
            5 => 1u16.to_le_bytes().to_vec(),
            0x19 => {
                let mut d = 1u32.to_be_bytes().to_vec();
                d.extend((e820.len() as u32).to_be_bytes());
                d.extend(0x20u16.to_be_bytes());
                d.extend([0, 0]);
                let mut name = b"etc/e820".to_vec();
                name.resize(56, 0);
                d.extend(name);
                d
            }
            0x20 => e820,
            _ => vec![],
        }
    }

    fn io_in(&mut self, port: u16, size: u8) -> u32 {
        match port {
            0x608 => (self.start.elapsed().as_secs_f64() * 3_579_545.0) as u64 as u32 & 0xFFFFFF,
            0x3F8 => self.input.lock().unwrap().pop_front().unwrap_or(0) as u32,
            0x3FD => 0x60 | (!self.input.lock().unwrap().is_empty() as u32),
            0x3F9..=0x3FF => 0,
            0x511 => {
                let v = self.fw_data.get(self.fw_off).copied().unwrap_or(0);
                self.fw_off += 1;
                v as u32
            }
            0x71 => match self.cmos_idx & 0x7f {
                0x34 | 0x35 => {
                    let units = (self.ram_mb.saturating_sub(16)) * 16; // 64 KiB units above 16 MiB
                    if self.cmos_idx == 0x34 { (units & 0xff) as u32 } else { (units >> 8) as u32 }
                }
                _ => 0,
            },
            0xCF8 => self.blk.cfg_addr,
            0xCFC => {
                let a = self.blk.cfg_addr;
                if a & 0x8000_0000 == 0 || (a >> 16) & 0xFF != 0 { return 0xFFFF_FFFF }
                let (dev, func, reg) = ((a >> 11) & 31, (a >> 8) & 7, (a & 0xFC) as usize);
                match (dev, func) {
                    (0, 0) => match reg { 0 => 0x0008_1B36, 4 => 0, 8 => 0x0600_0000, 0x0C => 0, _ => 0 },
                    (1, 0) if self.blk.disk.is_some() => self.blk.cfg_read(reg),
                    _ => 0xFFFF_FFFF,
                }
            }
            _ => if size == 1 { 0xFF } else { 0xFFFF_FFFF },
        }
    }

    fn io_out(&mut self, port: u16, size: u8, val: u32) {
        match port {
            0x3F8 => {
                let mut o = std::io::stdout();
                let _ = o.write_all(&[val as u8]);
                let _ = o.flush();
            }
            0x402 => {
                self.debugcon.push(val as u8);
                if val == b'\n' as u32 {
                    eprintln!("[debugcon] {}", String::from_utf8_lossy(&self.debugcon).trim_end());
                    self.debugcon.clear();
                }
            }
            0x510 if size == 2 => {
                self.fw_sel = val as u16;
                self.fw_data = self.fw_item(self.fw_sel);
                self.fw_off = 0;
            }
            0x70 => self.cmos_idx = val as u8,
            0xCF8 => self.blk.cfg_addr = val,
            0xCFC => {
                let a = self.blk.cfg_addr;
                if (a >> 11) & 31 == 1 && (a >> 8) & 7 == 0 && self.blk.disk.is_some() && size == 4 {
                    self.blk.cfg_write((a & 0xFC) as usize, val);
                } else if (a >> 11) & 31 == 1 && size == 2 && self.blk.disk.is_some() {
                    // 16-bit write to the command register
                    if a & 0xFC == 4 { self.blk.cmd = val as u16 }
                }
            }
            0x501 => {
                eprintln!("\n[harness] debug-exit value {val:#x} -> code {}", (val << 1) | 1);
                std::process::exit(((val << 1) | 1) as i32);
            }
            _ => {}
        }
    }
}

fn set_regs(p: WHV_PARTITION_HANDLE, names: &[WHV_REGISTER_NAME], vals: &[WHV_REGISTER_VALUE]) {
    unsafe { WHvSetVirtualProcessorRegisters(p, 0, names.as_ptr(), names.len() as u32, vals.as_ptr()).unwrap() }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let rom_path = args.get(1).expect("usage: fw-harness <rom.bin> [ram_mb]");
    let ram_mb: u64 = args.get(2).map(|s| s.parse().unwrap()).unwrap_or(256);
    let rom = std::fs::read(rom_path).unwrap();
    assert_eq!(rom.len() as u64, ROM_SIZE, "harness expects a 2 MiB ROM");

    let input = Arc::new(Mutex::new(VecDeque::new()));
    {
        let input = input.clone();
        std::thread::spawn(move || {
            let mut b = [0u8; 1];
            while std::io::stdin().read(&mut b).unwrap_or(0) == 1 {
                input.lock().unwrap().push_back(if b[0] == b'\n' { b'\r' } else { b[0] });
            }
        });
    }
    let disk = args.get(3).map(|p| std::fs::OpenOptions::new().read(true).open(p).unwrap());
    let ram = alloc(ram_mb << 20);
    let blk = VBlk {
        disk, ram: ram.0 as *mut u8, ram_size: ram_mb << 20, bar: 0, sizing: false, cmd: 0, cfg_addr: 0, status: 0,
        dfsel: 0, gfsel: 0, qsel: 0, qsize: 16, qenable: 0, desc: 0, avail: 0, used: 0, last_avail: 0, isr: 0,
    };
    let mut dev = Dev { start: std::time::Instant::now(), blk, input, fw_sel: 0, fw_data: vec![], fw_off: 0, ram_mb, cmos_idx: 0, debugcon: vec![] };

    unsafe {
        let part = WHvCreatePartition().unwrap();
        let count = WHV_PARTITION_PROPERTY { ProcessorCount: 1 };
        WHvSetPartitionProperty(part, WHvPartitionPropertyCodeProcessorCount, &count as *const _ as *const c_void, size_of::<WHV_PARTITION_PROPERTY>() as u32).unwrap();
        WHvSetupPartition(part).unwrap();
        let rom_mem = alloc(ROM_SIZE);
        std::ptr::copy_nonoverlapping(rom.as_ptr(), rom_mem.0 as *mut u8, rom.len());
        WHvMapGpaRange(part, ram.0, 0, ram_mb << 20, WHvMapGpaRangeFlagRead | WHvMapGpaRangeFlagWrite | WHvMapGpaRangeFlagExecute).unwrap();
        WHvMapGpaRange(part, rom_mem.0, 0x1_0000_0000 - ROM_SIZE, ROM_SIZE, WHvMapGpaRangeFlagRead | WHvMapGpaRangeFlagExecute).unwrap();
        WHvCreateVirtualProcessor(part, 0, 0).unwrap();

        {
            // WHP's reset state has CS.base = 0xF0000; the architectural value is 0xFFFF0000.
            let names = [WHvX64RegisterCs];
            let mut vals = [WHV_REGISTER_VALUE::default(); 1];
            WHvGetVirtualProcessorRegisters(part, 0, names.as_ptr(), 1, vals.as_mut_ptr()).unwrap();
            vals[0].Segment.Base = 0xFFFF_0000;
            set_regs(part, &names, &vals);
        }
        {
            let names = [WHvX64RegisterRip, WHvX64RegisterCs, WHvX64RegisterRsp];
            let mut vals = [WHV_REGISTER_VALUE::default(); 3];
            WHvGetVirtualProcessorRegisters(part, 0, names.as_ptr(), 3, vals.as_mut_ptr()).unwrap();
            eprintln!("[harness] reset state: rip={:#x} cs.base={:#x} cs.sel={:#x} rsp={:#x}", vals[0].Reg64, vals[1].Segment.Base, vals[1].Segment.Selector, vals[2].Reg64);
        }
        loop {
            let mut exit: WHV_RUN_VP_EXIT_CONTEXT = std::mem::zeroed();
            WHvRunVirtualProcessor(part, 0, &mut exit as *mut _ as *mut c_void, size_of::<WHV_RUN_VP_EXIT_CONTEXT>() as u32).unwrap();
            match exit.ExitReason {
                WHvRunVpExitReasonX64IoPortAccess => {
                    let io = exit.Anonymous.IoPortAccess;
                    let is_write = io.AccessInfo.Anonymous._bitfield & 1 != 0;
                    let size = ((io.AccessInfo.Anonymous._bitfield >> 1) & 7) as u8;
                    let len = (exit.VpContext._bitfield & 0xF) as u64;
                    let mut rax = io.Rax;
                    if is_write {
                        dev.io_out(io.PortNumber, size, rax as u32);
                    } else {
                        let v = dev.io_in(io.PortNumber, size) as u64;
                        let mask = if size >= 4 { u32::MAX as u64 } else { (1u64 << (size * 8)) - 1 };
                        rax = if size >= 4 { v & mask } else { (rax & !mask) | (v & mask) };
                    }
                    let mut v = [WHV_REGISTER_VALUE::default(); 2];
                    v[0].Reg64 = rax;
                    v[1].Reg64 = exit.VpContext.Rip + len;
                    set_regs(part, &[WHvX64RegisterRax, WHvX64RegisterRip], &v);
                }
                WHvRunVpExitReasonX64Halt => {
                    let names = [WHvX64RegisterRip, WHvX64RegisterCr0, WHvX64RegisterCr3, WHvX64RegisterEfer, WHvX64RegisterRsp, WHvX64RegisterRax];
                    let mut vals = [WHV_REGISTER_VALUE::default(); 6];
                    WHvGetVirtualProcessorRegisters(part, 0, names.as_ptr(), 6, vals.as_mut_ptr()).unwrap();
                    eprintln!("[harness] guest halted: rip={:#x} cr0={:#x} cr3={:#x} efer={:#x} rsp={:#x} rax={:#x}", vals[0].Reg64, vals[1].Reg64, vals[2].Reg64, vals[3].Reg64, vals[4].Reg64, vals[5].Reg64);
                    std::process::exit(2);
                }
                WHvRunVpExitReasonMemoryAccess => {
                    let m = exit.Anonymous.MemoryAccess;
                    let b = m.InstructionBytes;
                    let mut i = 0;
                    let (mut size, mut rex_w) = (4u8, false);
                    while b[i] == 0x66 || (b[i] & 0xF0) == 0x40 {
                        if b[i] == 0x66 { size = 2 } else { rex_w = b[i] & 8 != 0 }
                        i += 1;
                    }
                    if rex_w { size = 8 }
                    let op = b[i];
                    assert!(matches!(op, 0x88 | 0x89 | 0x8A | 0x8B) && b[i + 1] == 0x07, "harness cannot decode MMIO insn {:02x?} at rip {:#x}", &b[..8], exit.VpContext.Rip);
                    if op == 0x88 || op == 0x8A { size = 1 }
                    let len = (i + 2) as u64;
                    let is_write = op == 0x88 || op == 0x89;
                    let bar = dev.blk.bar;
                    let in_bar = dev.blk.disk.is_some() && bar != 0 && m.Gpa >= bar && m.Gpa < bar + BAR_SIZE;
                    let mut names = [WHvX64RegisterRax, WHvX64RegisterRip];
                    let mut v = [WHV_REGISTER_VALUE::default(); 2];
                    WHvGetVirtualProcessorRegisters(part, 0, names.as_ptr(), 1, v.as_mut_ptr()).unwrap();
                    let rax = v[0].Reg64;
                    if !in_bar {
                        eprintln!("[harness] unhandled MMIO {} gpa={:#x} rip={:#x}", if is_write { "write" } else { "read" }, m.Gpa, exit.VpContext.Rip);
                        std::process::exit(3);
                    }
                    let mask = if size == 8 { u64::MAX } else { (1u64 << (size as u32 * 8)) - 1 };
                    if is_write {
                        dev.blk.mmio_write(m.Gpa - bar, size, rax & mask);
                    } else {
                        let r = dev.blk.mmio_read(m.Gpa - bar, size) & mask;
                        v[0].Reg64 = if size >= 4 { r } else { (rax & !mask) | r };
                    }
                    v[1].Reg64 = exit.VpContext.Rip + len;
                    names[0] = WHvX64RegisterRax;
                    set_regs(part, &names, &v);
                }
                r => {
                    eprintln!("[harness] unhandled exit reason {:#x} rip={:#x}", r.0, exit.VpContext.Rip);
                    std::process::exit(4);
                }
            }
        }
    }
}
