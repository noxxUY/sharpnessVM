#![no_std]
#![no_main]
extern crate alloc;

mod acpi_setup;
mod boot;
mod console;
mod cpu;
mod disk;
mod fwcfg;
mod heap;
mod memory;
mod menu;
mod mmio;
mod paging;
mod pci;
mod port;
mod time;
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
    let disks = disk::probe_virtio(&devs);
    let Some(mut esp) = disk::find_esp(&disks) else {
        panic!("no bootable disk: no virtio-blk with a FAT32 EFI System Partition found");
    };
    println!("ESP: disk {} LBA {}+{}", esp.disk_index, esp.first_lba, esp.sectors);

    // Boot configuration.
    let cfg = esp
        .fs
        .lookup("\\sharpnessvm\\boot.toml")
        .ok()
        .and_then(|f| esp.fs.read_file(&f).ok())
        .map(|raw| fwcore::bootcfg::parse(&alloc::string::String::from_utf8_lossy(&raw)));
    let mut cfg = match cfg {
        Some(Ok(c)) if !c.entries.is_empty() => c,
        other => {
            match other {
                Some(Err(e)) => println!("boot.toml:{}: {}", e.line, e.msg),
                Some(Ok(_)) => println!("boot.toml has no entries"),
                None => println!("no boot.toml"),
            }
            fwcore::bootcfg::BootConfig {
                timeout_ms: Some(0),
                default: None,
                entries: alloc::vec![fwcore::bootcfg::Entry {
                    name: "fallback".into(),
                    title: "EFI default boot (\\EFI\\BOOT\\BOOTX64.EFI)".into(),
                    kernel: "\\EFI\\BOOT\\BOOTX64.EFI".into(),
                    initrd: None,
                    cmdline: alloc::string::String::new(),
                }],
            }
        }
    };
    if let Some(f) = fwcfg::find("opt/sharpnessvm/boot-timeout") {
        let d = fwcfg::read_file(&f);
        if d.len() >= 4 {
            cfg.timeout_ms = Some(u32::from_le_bytes(d[..4].try_into().unwrap()));
        }
    }
    let items: alloc::vec::Vec<_> = cfg.entries.iter().map(|e| menu::Item { title: e.title.clone() }).collect();
    let choice = menu::choose(&items, cfg.default_index(), cfg.timeout_ms.unwrap_or(3000));
    let entry = cfg.entries[choice].clone();
    println!("boot: {} kernel={} initrd={:?}", entry.title, entry.kernel, entry.initrd);
    let k = esp.fs.lookup(&entry.kernel).unwrap_or_else(|e| panic!("kernel {} not found: {e:?}", entry.kernel));
    let mut head = [0u8; 4];
    esp.fs.read_at(&k, 0, &mut head).expect("read kernel");
    println!("kernel size {} bytes, header {:02x?}", k.size, head);

    let rsdp = acpi_setup::install(&plat);
    println!("ACPI: RSDP at {rsdp:#x}");

    println!("firmware: nothing more to do yet, halting");
    port::outb(0x501, 0);
    port::halt_forever()
}
