//! Development aid: with `SHARPNESSVM_DUMP=<seconds>` set, prints where each vCPU is and a rough stack trace
//! (`module+offset`) of a 64-bit guest every so often. Module names come from the PE images in guest memory.

use std::collections::BTreeMap;

use hv::Regs;

use crate::memory::GuestMemory;

pub fn enabled() -> bool {
    interval().is_some() || std::env::var_os("SHARPNESSVM_CRASH").is_some()
}

/// Saves the memory (see [`save`]) as soon as `<file>.now` appears, for guests that stop without telling.
pub fn save_on_request(mem: std::sync::Arc<GuestMemory>) {
    let Some(path) = std::env::var_os("SHARPNESSVM_CRASH") else { return };
    let request = std::path::Path::new(&path).with_added_extension("now");
    std::thread::spawn(move || {
        while !request.exists() {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        save(&mem);
        let _ = std::fs::remove_file(request);
    });
}

/// With `SHARPNESSVM_CRASH=<file>`: writes the first GiB of the guest's memory there when a processor gives up.
pub fn save(mem: &GuestMemory) {
    let Some(path) = std::env::var_os("SHARPNESSVM_CRASH") else { return };
    let mut data = vec![0u8; 1 << 30];
    let r = mem.read(0, &mut data).map_err(|e| e.to_string()).and_then(|_| std::fs::write(&path, &data).map_err(|e| e.to_string()));
    if let Err(e) = r {
        log::warn!("no crash dump: {e}");
    }
}

pub fn interval() -> Option<std::time::Duration> {
    std::env::var("SHARPNESSVM_DUMP").ok()?.parse().ok().map(std::time::Duration::from_secs)
}

struct Space<'a> {
    mem: &'a GuestMemory,
    cr3: u64,
}

impl Space<'_> {
    /// Physical address and "may execute", through the 4-level page tables.
    fn translate(&self, va: u64) -> Option<(u64, bool)> {
        let mut table = self.cr3 & 0xF_FFFF_FFFF_F000;
        let mut exec = true;
        for shift in [39u32, 30, 21, 12] {
            let mut e = [0u8; 8];
            self.mem.read(table + (va >> shift & 511) * 8, &mut e).ok()?;
            let e = u64::from_le_bytes(e);
            if e & 1 == 0 {
                return None;
            }
            exec &= e >> 63 == 0;
            let base = e & 0xF_FFFF_FFFF_F000;
            if shift == 12 || (shift < 39 && e & 0x80 != 0) {
                let mask = (1u64 << shift) - 1;
                return Some((base & !mask | va & mask, exec));
            }
            table = base;
        }
        None
    }

    fn read(&self, va: u64, buf: &mut [u8]) -> Option<()> {
        for (i, b) in buf.iter_mut().enumerate() {
            let at = va.wrapping_add(i as u64);
            self.mem.read(self.translate(at)?.0, std::slice::from_mut(b)).ok()?;
        }
        Some(())
    }
    fn u32(&self, va: u64) -> Option<u32> {
        let mut b = [0; 4];
        self.read(va, &mut b).map(|()| u32::from_le_bytes(b))
    }
    fn u64(&self, va: u64) -> Option<u64> {
        let mut b = [0; 8];
        self.read(va, &mut b).map(|()| u64::from_le_bytes(b))
    }

    /// The PE image around `va`: base and name of its PDB file.
    fn module(&self, va: u64) -> Option<(u64, String)> {
        let mut base = va & !0xFFF;
        for _ in 0..0x3000 {
            if self.u32(base).is_some_and(|v| v as u16 == 0x5A4D) {
                let pe = base + self.u32(base + 0x3C)? as u64;
                if self.u32(pe) == Some(0x4550) && va - base < self.u32(pe + 0x50)? as u64 {
                    return Some((base, self.pdb_name(base, pe).unwrap_or_else(|| "?".into())));
                }
            }
            base = base.checked_sub(0x1000)?;
        }
        None
    }

    fn pdb_name(&self, base: u64, pe: u64) -> Option<String> {
        let (dir, size) = (self.u32(pe + 0xB8)? as u64, self.u32(pe + 0xBC)?);
        for i in 0..u64::from(size / 28) {
            let e = base + dir + i * 28;
            if self.u32(e + 12)? == 2 {
                let mut name = [0u8; 40];
                self.read(base + self.u32(e + 20)? as u64 + 24, &mut name)?;
                return Some(name.iter().take_while(|&&b| b != 0).map(|&b| b as char).collect());
            }
        }
        None
    }
}

pub fn dump(index: usize, r: &Regs, mem: &GuestMemory) {
    let s = Space { mem, cr3: r.cr3 };
    let mut modules: BTreeMap<u64, String> = BTreeMap::new();
    let mut name = |va: u64| {
        let (base, n) = s.module(va)?;
        modules.insert(base, n.clone());
        Some(format!("{n}+{:#x}", va - base))
    };
    let mut out = format!("[dump] vcpu{index} rip {:#x} {} rflags {:#x} cr3 {:#x}\n", r.rip, name(r.rip).unwrap_or_default(), r.rflags, r.cr3);
    out += &format!("[dump]   rax {:x} rcx {:x} rdx {:x} rbx {:x} rsi {:x} rdi {:x} r8 {:x} r9 {:x}\n", r.rax, r.rcx, r.rdx, r.rbx, r.rsi, r.rdi, r.r8, r.r9);
    // `SHARPNESSVM_PEEK=<hex offset>`: eight values at that offset of the module RIP is in.
    if let (Ok(p), Some((base, _))) = (std::env::var("SHARPNESSVM_PEEK"), s.module(r.rip)) {
        for off in p.split(',').filter_map(|p| u64::from_str_radix(p, 16).ok()) {
            let v: Vec<_> = (0..8).filter_map(|i| s.u64(base + off + i * 8)).map(|v| format!("{v:x}")).collect();
            out += &format!("[dump]   peek {off:x}: {}\n", v.join(" "));
        }
    }
    let mut found = 0;
    // `SHARPNESSVM_STACK=<hex address>` shows another stack than the current one.
    let stack = std::env::var("SHARPNESSVM_STACK").ok().and_then(|v| u64::from_str_radix(&v, 16).ok());
    let rsp = stack.map_or(r.rsp, |low| r.rsp & !0xFFFFF | low);
    for i in 0..3000 {
        let Some(v) = s.u64(rsp + i * 8) else { break };
        let kernel = v >> 47 == 0x1FFFF;
        if (kernel || v > 0x10000 && v < 1 << 47) && s.translate(v).is_some_and(|t| t.1) {
            if let Some(n) = name(v) {
                // The five values after a return address: the callee's saved arguments, when it saved them.
                let args: Vec<_> = (1..6).filter_map(|k| s.u64(rsp + (i + k) * 8)).map(|v| format!("{v:x}")).collect();
                out += &format!("[dump]   +{:#x} {n}  ({})\n", i * 8, args.join(" "));
                found += 1;
                if found == 200 {
                    break;
                }
            }
        }
    }
    eprint!("{}", out.replace('\n', "\r\n"));
}
