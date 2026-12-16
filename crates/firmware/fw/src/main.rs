#![no_std]
#![no_main]
extern crate alloc;

mod boot;
mod console;
mod cpu;
mod fwcfg;
mod heap;
mod memory;
mod mmio;
mod paging;
mod pci;
mod port;
mod virtio;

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

    paging::init();
    let plat = fwcfg::find("opt/sharpnessvm/platform")
        .and_then(|f| fwcore::platform::Platform::parse(&fwcfg::read_file(&f)))
        .unwrap_or(fwcore::platform::Platform::q35_defaults());
    println!("platform: {plat:x?}");
    paging::map_high_mmio(plat.mmio64_base, 1 << 30);
    let devs = pci::enumerate_and_assign(&plat);
    for d in &devs {
        println!("pci {:02x}:{:02x}.{} {:04x}:{:04x} class {:06x}", d.bdf.bus, d.bdf.dev, d.bdf.func, d.vendor, d.device, d.class);
        for b in &d.bars {
            println!("    BAR{} {:#x} size {:#x} 64bit={}", b.index, b.addr, b.size, b.is_64);
        }
    }
    let mut disks = alloc::vec::Vec::new();
    for d in devs.iter().filter(|d| d.vendor == virtio::VIRTIO_VENDOR && d.device == virtio::VIRTIO_BLK_DEVICE) {
        match virtio::VirtioBlk::probe(d) {
            Ok(b) => {
                println!("virtio-blk at {:02x}:{:02x}.{}: {} sectors", d.bdf.bus, d.bdf.dev, d.bdf.func, fwcore::block::BlockRead::sectors(&b));
                disks.push(b);
            }
            Err(e) => println!("virtio-blk probe failed: {e}"),
        }
    }
    if let Some(d) = disks.first_mut() {
        let mut s = [0u8; 512];
        fwcore::block::BlockRead::read(d, 0, &mut s).expect("read sector 0");
        println!("sector 0: {:02x?}... sig {:02x}{:02x}", &s[..16], s[510], s[511]);
    }

    println!("firmware: nothing more to do yet, halting");
    port::outb(0x501, 0);
    port::halt_forever()
}
