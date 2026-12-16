//! Smallest possible WHP check: a 64 KiB ROM whose reset vector prints "H" to COM1 and halts.
use hv::{Exit, Hypervisor, MemFlags, Vcpu, Vm, VmConfig, whp::Whp};
use windows::Win32::System::Memory::*;

fn main() {
    let whp = match Whp::new() {
        Ok(w) => w,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let vm = whp.create_vm(&VmConfig { cpu_count: 1 }).expect("create vm");
    let size = 64 * 1024;
    let rom = unsafe { VirtualAlloc(None, size, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) } as *mut u8;
    let code = [0xBA, 0xF8, 0x03, 0xB0, b'H', 0xEE, 0xF4]; // mov dx,0x3f8; mov al,'H'; out dx,al; hlt
    unsafe {
        std::ptr::copy_nonoverlapping(code.as_ptr(), rom.add(size - 16), code.len());
        vm.map_memory(0x1_0000_0000 - size as u64, rom, size as u64, MemFlags::ROM).expect("map rom");
    }
    let mut vcpu = vm.create_vcpu(0).expect("vcpu");
    loop {
        match vcpu.run().expect("run") {
            Exit::IoOut { port, data, .. } => println!("out port {port:#x} <- {:?}", data as u8 as char),
            Exit::Halt => { println!("halt, regs: {:x?}", vcpu.regs().unwrap()); break; }
            other => { println!("exit {other:?}"); break; }
        }
    }
}
