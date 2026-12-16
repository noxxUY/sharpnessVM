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

struct Dev {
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
            0xCF8 | 0xCFC..=0xCFF => 0xFFFF_FFFF,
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
    let mut dev = Dev { input, fw_sel: 0, fw_data: vec![], fw_off: 0, ram_mb, cmos_idx: 0, debugcon: vec![] };

    unsafe {
        let part = WHvCreatePartition().unwrap();
        let count = WHV_PARTITION_PROPERTY { ProcessorCount: 1 };
        WHvSetPartitionProperty(part, WHvPartitionPropertyCodeProcessorCount, &count as *const _ as *const c_void, size_of::<WHV_PARTITION_PROPERTY>() as u32).unwrap();
        WHvSetupPartition(part).unwrap();
        let ram = alloc(ram_mb << 20);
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
                    eprintln!("[harness] unhandled MMIO access gpa={:#x} rip={:#x}", m.Gpa, exit.VpContext.Rip);
                    std::process::exit(3);
                }
                r => {
                    eprintln!("[harness] unhandled exit reason {:#x} rip={:#x}", r.0, exit.VpContext.Rip);
                    std::process::exit(4);
                }
            }
        }
    }
}
