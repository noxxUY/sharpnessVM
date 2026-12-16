#![no_std]
#![no_main]
#![allow(dead_code)]
extern crate alloc;

mod acpi_setup;
mod boot;
mod console;
mod cpu;
mod disk;
mod efi;
mod fwcfg;
mod heap;
mod memory;
mod menu;
mod mmio;
mod paging;
mod pci;
mod port;
mod ps2;
mod time;
mod virtio;

use core::panic::PanicInfo;

/// Mark the firmware image as EFI runtime memory so Linux calls SetVirtualAddressMap and
/// uses our Runtime Services after boot. Off by default: untested against a real kernel.
pub const ENABLE_RUNTIME_REGIONS: bool = true;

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
    let rsdp = acpi_setup::install(&plat);
    println!("ACPI: RSDP at {rsdp:#x}");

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
    // The display comes up before the menu so the menu can be drawn (and driven by the PS/2 keyboard).
    let resolution = fwcfg::find("opt/sharpnessvm/resolution").and_then(|f| {
        let d = fwcfg::read_file(&f);
        (d.len() >= 8).then(|| (u32::from_le_bytes(d[0..4].try_into().unwrap()), u32::from_le_bytes(d[4..8].try_into().unwrap())))
    });
    efi::gop::init(&devs, resolution);
    let items: alloc::vec::Vec<_> = cfg.entries.iter().map(|e| menu::Item { title: e.title.clone() }).collect();
    let choice = menu::choose(&items, cfg.default_index(), cfg.timeout_ms.unwrap_or(3000));
    let entry = cfg.entries[choice].clone();
    println!("boot: {} kernel={} initrd={:?}", entry.title, entry.kernel, entry.initrd);

    // ECAM is a platform resource: keep it out of the OS-usable memory map.
    memory::map().set(plat.ecam_base, (256u64 << 20) / fwcore::memmap::PAGE, fwcore::memmap::T_RESERVED, 0);

    // Device path of the ESP: PciRoot(0)/Pci(dev,fn)/HD(part,GPT,...)
    let rsdp = rsdp;
    let bdf = disks[esp.disk_index].borrow().bdf;
    let mut dp = efi::devpath::pci_root();
    dp.extend(efi::devpath::pci(bdf.dev, bdf.func));
    if esp.first_lba != 0 {
        dp.extend(efi::devpath::hard_drive(esp.partition_number, esp.first_lba, esp.sectors, esp.unique_guid));
    }
    dp.extend(efi::devpath::end());

    let trace = entry.cmdline.contains("sharpnessvm.efi_trace");
    efi::init(esp.fs, trace, rsdp);
    efi::files::install_esp(dp);
    efi::gop::install_protocol();
    if let Some(initrd) = &entry.initrd {
        match efi::st().esp.as_mut().unwrap().lookup(initrd) {
            Ok(f) => {
                println!("initrd: {initrd} ({} bytes)", f.size);
                efi::files::install_initrd(f);
            }
            Err(e) => println!("warning: initrd {initrd} not found ({e:?}); booting without it"),
        }
    }
    let options = efi::string_to_ucs2(&entry.cmdline);
    println!("loading {} ...", entry.kernel);
    let image = match efi::image::load_from_esp(&entry.kernel, core::ptr::null_mut(), &options) {
        Ok(h) => h,
        Err(s) => panic!("LoadImage({}) failed: {:#x}", entry.kernel, s.as_usize()),
    };
    let status = efi::image::start(image);
    println!("boot image returned {:#x}; the firmware has nothing else to run", status.as_usize());
    port::outb(0x501, 1);
    port::halt_forever()
}
