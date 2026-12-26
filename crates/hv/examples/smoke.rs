//! Probe of the hypervisor: runs CPUID(leaf) in a real-mode guest and prints the result. Usage: smoke [leaf-hex]
use hv::{Exit, Hypervisor, MemFlags, Vcpu, Vm, Native, VmConfig};

fn main() {
    let hv = match Native::new() {
        Ok(w) => w,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let vm = hv.create_vm(&VmConfig { cpu_count: 1, enlightenments: false, nested: false }).expect("create vm");
    let size = 64 * 1024;
    // SAFETY: the layout is not empty. Never freed.
    let rom = unsafe { std::alloc::alloc_zeroed(std::alloc::Layout::from_size_align(size, 4096).unwrap()) };
    let leaf: u32 = std::env::args().nth(1).map(|a| u32::from_str_radix(a.trim_start_matches("0x"), 16).unwrap()).unwrap_or(0x4000_0000);
    let l = leaf.to_le_bytes();
    // mov eax, leaf; xor ecx,ecx; cpuid; mov dx,0x80; out dx,al
    let code = [0x66, 0xB8, l[0], l[1], l[2], l[3], 0x66, 0x31, 0xC9, 0x0F, 0xA2, 0xBA, 0x80, 0x00, 0xEE, 0xF4];
    unsafe {
        std::ptr::copy_nonoverlapping(code.as_ptr(), rom.add(size - 16), code.len());
        vm.map_memory(0x1_0000_0000 - size as u64, rom, size as u64, MemFlags::ROM).expect("map rom");
    }
    let mut vcpu = vm.create_vcpu(0).expect("vcpu");
    match vcpu.run().expect("run") {
        Exit::IoOut { .. } => { let r = vcpu.regs().unwrap(); let s = |v: u64| String::from_utf8_lossy(&(v as u32).to_le_bytes()).to_string(); println!("eax={:#x} ebx={:#x} ecx={:#x} edx={:#x} | {}{}{}", r.rax as u32, r.rbx as u32, r.rcx as u32, r.rdx as u32, s(r.rbx), s(r.rcx), s(r.rdx)); }
        Exit::Halt => { println!("halt, regs: {:x?}", vcpu.regs().unwrap()); }
        other => { println!("exit {other:?}"); }
    }
}
