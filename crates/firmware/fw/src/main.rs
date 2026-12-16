#![no_std]
#![no_main]
extern crate alloc;

mod boot;
mod console;
mod cpu;
mod fwcfg;
mod heap;
mod memory;
mod port;

use core::panic::PanicInfo;

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    println!("\n*** FIRMWARE PANIC: {info}");
    port::outb(0x501, 0x7e); // debug exit
    port::halt_forever()
}

#[unsafe(no_mangle)]
pub extern "C" fn fw_main() -> ! {
    console::init();
    cpu::init();
    unsafe { heap::init() };
    println!("SharpnessVM firmware v0.1");

    let ram = memory::detect_ram();
    let total: u64 = ram.iter().map(|r| r.len).sum();
    println!("RAM: {} MiB", total >> 20);
    for r in &ram {
        println!("  {:#012x} - {:#012x}", r.start, r.start + r.len);
    }

    memory::init_map(&ram);
    println!("memory map:");
    memory::dump_map();

    println!("firmware: nothing more to do yet, halting");
    port::outb(0x501, 0);
    port::halt_forever()
}
