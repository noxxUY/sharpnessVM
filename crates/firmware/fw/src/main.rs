#![no_std]
#![no_main]
#![allow(dead_code)]
extern crate alloc;

mod acpi_setup;
mod ahci;
mod boot;
mod console;
mod cpu;
mod disk;
mod efi;
mod fwcfg;
mod heap;
mod memory;
mod mmio;
mod paging;
mod pci;
mod port;
mod ps2;
mod time;
mod ui;
mod virtio;

use alloc::string::String;
use alloc::vec::Vec;
use core::panic::PanicInfo;
use fwcore::bootcfg::Entry;
use fwcore::menukeys::Key;
use fwcore::settings::{Bus, Host, Settings};
use fwcore::setup;
use i18n::{firmware::tr, trf};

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
    paging::map_high_ram(&ram);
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
    let disks = disk::probe(&devs);
    let mut volumes = disk::volumes(&disks);
    let rsdp = acpi_setup::install(&plat);
    println!("ACPI: RSDP at {rsdp:#x}");
    let smbios = acpi_setup::install_smbios(plat.cpu_count, total);

    let machine = fwcfg::settings();
    if let Some((s, h)) = &machine {
        i18n::set(s.language.unwrap_or(h.language));
    }
    let numbers = disk_numbers(machine.as_ref().map(|(s, _)| s), disks.len());
    let mut cfg = boot_choices(&mut volumes, &disks, &numbers);
    // The display comes up before the menu so the menu can be drawn (and driven by the PS/2 keyboard).
    let resolution = fwcfg::find("opt/sharpnessvm/resolution").and_then(|f| {
        let d = fwcfg::read_file(&f);
        (d.len() >= 8).then(|| (u32::from_le_bytes(d[0..4].try_into().unwrap()), u32::from_le_bytes(d[4..8].try_into().unwrap())))
    });
    efi::gop::init(&devs, resolution);
    let choice = match &machine {
        Some((settings, host)) => power_on(settings, host, &cfg, &mut volumes),
        None => {
            if cfg.items.is_empty() {
                panic!("nothing to boot: no disk with an EFI System Partition and no bootable DVD");
            }
            if let Some(f) = fwcfg::find("opt/sharpnessvm/boot-timeout") {
                let d = fwcfg::read_file(&f);
                if d.len() >= 4 {
                    cfg.timeout_ms = u32::from_le_bytes(d[..4].try_into().unwrap());
                }
            }
            if cfg.items.len() == 1 || cfg.timeout_ms == 0 {
                cfg.default.min(cfg.items.len() - 1)
            } else {
                ui::menu(&cfg.items, cfg.default, Some(cfg.timeout_ms), false).unwrap_or(0)
            }
        }
    };
    ui::finish();
    let (volume, entry) = cfg.entries[choice].clone();
    println!("boot: {} kernel={} initrd={:?}", entry.title, entry.kernel, entry.initrd);

    // ECAM is a platform resource: keep it out of the OS-usable memory map.
    memory::map().set(plat.ecam_base, (256u64 << 20) / fwcore::memmap::PAGE, fwcore::memmap::T_RESERVED, 0);

    let trace = entry.cmdline.contains("sharpnessvm.efi_trace") || option_env!("FW_TRACE").is_some();
    let from_dvd = volumes[volume].disk.borrow().cdrom;
    efi::init(volumes, trace, rsdp);
    efi::block::install_volumes();
    efi::install_config_table(efi::guids::SMBIOS3_TABLE, smbios as *mut core::ffi::c_void);
    let secure = machine.as_ref().map(|(s, _)| s).filter(|s| s.secure_boot);
    define_variables(volume, &entry, secure, machine.is_some());
    *efi::image::SECURITY.get() = secure.cloned();
    efi::gop::install_protocol();
    if let Some(initrd) = &entry.initrd {
        match efi::files::volume_fs(volume).lookup(initrd) {
            Ok(f) => {
                println!("initrd: {initrd} ({} bytes)", f.size);
                efi::files::install_initrd(volume, f);
            }
            Err(e) => println!("warning: initrd {initrd} not found ({e:?}); booting without it"),
        }
    }
    let options = efi::string_to_ucs2(&entry.cmdline);
    println!("loading {} ...", entry.kernel);
    let image = match efi::image::load_from_volume(volume, &entry.kernel, core::ptr::null_mut(), &options) {
        Ok(h) => h,
        Err(_) if machine.is_some() => boot_failed(&entry.title, tr("Su programa de arranque está dañado o no es para esta máquina.")),
        Err(s) => panic!("LoadImage({}) failed: {:#x}", entry.kernel, s.as_usize()),
    };
    if from_dvd && asks_for_a_key(volume, &entry.kernel) {
        efi::console::press_enter_soon();
    }
    let status = efi::image::start(image);
    println!("boot image returned {:#x}; the firmware has nothing else to run", status.as_usize());
    if machine.is_some() {
        boot_failed(&entry.title, tr("Su programa de arranque terminó sin arrancar nada."));
    }
    port::outb(0x501, 1);
    port::halt_forever()
}

/// The place in the settings of every disk found: virtio ones first, as `disk::probe` finds them.
fn disk_numbers(settings: Option<&Settings>, found: usize) -> Vec<usize> {
    let Some(s) = settings else { return (0..found).collect() };
    let with = |virtio: bool| s.disks.iter().enumerate().filter(move |(_, d)| d.connected && (d.bus == Bus::Virtio) == virtio).map(|(i, _)| i);
    with(true).chain(with(false)).chain(s.disks.len()..).take(found).collect()
}

/// From the logo to an entry that may boot: logo, password, setup, menu and Secure Boot, as the settings say.
fn power_on(s: &Settings, host: &Host, cfg: &Choices, volumes: &mut [disk::Volume]) -> usize {
    let mut start = if host.enter_setup || !host.notice.is_empty() {
        ui::Start::Setup
    } else if s.logo_ms > 0 {
        ui::logo(s.logo_ms)
    } else {
        ui::Start::Normal
    };
    let mut unlocked = s.password.is_empty();
    if s.password_on_boot && !unlocked {
        ui::ask_password(&s.password);
        unlocked = true;
    }
    let order = setup::arrange(&cfg.items, cfg.default, s);
    let mut chosen = None;
    loop {
        let read = |volumes: &mut [disk::Volume], i: usize| {
            let (v, e) = &cfg.entries[i];
            let fs = volumes[*v].fs.as_mut()?;
            fs.lookup(&e.kernel).ok().and_then(|f| fs.read_file(&f).ok())
        };
        if start == ui::Start::Setup {
            if !unlocked {
                ui::ask_password(&s.password);
                unlocked = true;
            }
            chosen = ui::setup(s, host, &cfg.items, cfg.default, |i| fwcore::secureboot::image_hash(&read(volumes, i)?).map(|(h, _)| h));
        }
        if order.is_empty() && chosen.is_none() {
            let keys = [("F2", tr("Configuración")), (tr("Enter"), tr("Reiniciar"))];
            match ui::notice(tr("No hay nada para arrancar"), tr("Ningún disco conectado tiene un sistema UEFI. Conectá un disco o un DVD desde la aplicación."), &keys, &[Key::F2, Key::Enter]) {
                Key::F2 => start = ui::Start::Setup,
                _ => ui::reset(),
            }
            continue;
        }
        // An order of the owner changes the menu too; otherwise it is the one of the disk.
        let own = !s.boot_order.is_empty() || !s.boot_disabled.is_empty();
        let list: Vec<usize> = if own { order.clone() } else { (0..cfg.items.len()).collect() };
        let default = list.iter().position(|i| Some(i) == order.first()).unwrap_or(0);
        let wait = match s.menu_ms {
            _ if start == ui::Start::Menu => None,
            Some(u32::MAX) => None,
            ms => Some(ms.unwrap_or(cfg.timeout_ms)),
        };
        let pick = match chosen.take() {
            Some(i) => i,
            None if wait == Some(0) || (list.len() == 1 && start != ui::Start::Menu) => list[default],
            None => {
                let items: Vec<_> = list.iter().map(|&i| cfg.items[i].clone()).collect();
                match ui::menu(&items, default, wait, true) {
                    Some(n) => list[n],
                    None => {
                        start = ui::Start::Setup;
                        continue;
                    }
                }
            }
        };
        if !s.secure_boot {
            return pick;
        }
        let title = &cfg.items[pick].title;
        let why = match read(volumes, pick).map(|image| fwcore::secureboot::check(&image, s)) {
            Some(Ok(_)) => {
                println!("Secure Boot: {title} is trusted");
                return pick;
            }
            Some(Err(why)) => {
                println!("Secure Boot: {title} refused ({why:?})");
                why.text()
            }
            None => tr("No se pudo leer su programa de arranque."),
        };
        let text = alloc::format!("{why}\n\n{}", tr("Si confiás en este sistema, podés permitirlo en Configuración, Seguridad, «Confiar en un sistema», o desactivar el arranque seguro."));
        let keys = [("F2", tr("Configuración")), (tr("Enter"), tr("Menú de arranque"))];
        start = match ui::notice(&trf!("El arranque seguro bloqueó «{}»", title), &text, &keys, &[Key::F2, Key::Enter]) {
            Key::F2 => ui::Start::Setup,
            _ => ui::Start::Menu,
        };
    }
}

/// Nothing goes on from here: the EFI environment is already in use.
fn boot_failed(title: &str, why: &str) -> ! {
    let keys = [("F2", tr("Configuración")), (tr("Enter"), tr("Reiniciar"))];
    if ui::notice(&trf!("No se pudo arrancar «{}»", title), why, &keys, &[Key::F2, Key::Enter]) == Key::F2 {
        fwcfg::enter_setup_next();
    }
    ui::reset()
}

/// What the boot menu offers.
struct Choices {
    entries: Vec<(usize, Entry)>,
    /// The same as the setup and the menu show them.
    items: Vec<setup::Entry>,
    default: usize,
    timeout_ms: u32,
}

const WINDOWS: &str = "\\EFI\\Microsoft\\Boot\\bootmgfw.efi";
const FALLBACK: &str = "\\EFI\\BOOT\\BOOTX64.EFI";

/// Disks come first, then DVDs: an installer that has done its job must not start again.
fn boot_choices(volumes: &mut [disk::Volume], found: &[disk::Disk], numbers: &[usize]) -> Choices {
    let mut out = Choices { entries: Vec::new(), items: Vec::new(), default: 0, timeout_ms: 0 };
    let simple = |title: &str, path: &str| Entry { name: "auto".into(), title: title.into(), kernel: path.into(), initrd: None, cmdline: String::new() };
    let (mut disks, mut dvds) = (0, 0);
    // An ESP, or a disk that is one big FAT32 file system.
    for (i, v) in volumes.iter_mut().enumerate().filter(|(_, v)| v.fs.is_some() && (v.is_esp || !v.is_partition)) {
        let dvd = v.disk.borrow().cdrom;
        if dvd {
            if v.has(FALLBACK) {
                out.entries.push((i, simple("DVD", FALLBACK)));
                dvds += 1;
            }
            continue;
        }
        let fs = v.fs.as_mut().unwrap();
        let raw = fs.lookup("\\sharpnessvm\\boot.toml").ok().and_then(|f| fs.read_file(&f).ok());
        match raw.map(|r| fwcore::bootcfg::parse(&String::from_utf8_lossy(&r))) {
            Some(Ok(c)) if !c.entries.is_empty() => {
                if disks == 0 {
                    out.default = c.default_index();
                    out.timeout_ms = c.timeout_ms.unwrap_or(3000);
                }
                disks += 1;
                out.entries.extend(c.entries.into_iter().map(|e| (i, e)));
                continue;
            }
            Some(Ok(_)) => println!("boot.toml has no entries"),
            Some(Err(e)) => println!("boot.toml:{}: {}", e.line, e.msg),
            None => {}
        }
        if v.has(WINDOWS) {
            out.entries.push((i, simple("Windows", WINDOWS)));
            disks += 1;
        } else if v.has(FALLBACK) {
            out.entries.push((i, simple("Disk", FALLBACK)));
            disks += 1;
        }
    }
    if disks > 0 && dvds > 0 {
        out.timeout_ms = out.timeout_ms.max(3000); // time to choose the DVD instead
    }
    for (v, e) in &out.entries {
        let disk = &volumes[*v].disk;
        let n = found.iter().position(|d| alloc::rc::Rc::ptr_eq(d, disk)).and_then(|i| numbers.get(i)).copied().unwrap_or(0);
        let place = alloc::format!("{} {}", if disk.borrow().cdrom { "DVD" } else { tr("Disco") }, n + 1);
        out.items.push(setup::Entry { id: alloc::format!("{n}:{}", e.name), title: e.title.clone(), place });
    }
    out
}

/// True for the loader of Windows DVDs, which waits for a key and gives up if none comes.
fn asks_for_a_key(volume: usize, path: &str) -> bool {
    let fs = efi::files::volume_fs(volume);
    let Some(raw) = fs.lookup(path).ok().and_then(|f| fs.read_file(&f).ok()) else { return false };
    let needle: Vec<u8> = "bootmgr".encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    raw.windows(needle.len()).any(|w| w == needle)
}

/// The variables operating systems expect to find.
fn define_variables(volume: usize, entry: &Entry, secure: Option<&Settings>, has_setup: bool) {
    use efi::guids::IMAGE_SECURITY;
    use efi::runtime::{define, define_in};
    use fwcore::secureboot;
    use fwcore::vars::{AUTHENTICATED, BOOT_ACCESS, NON_VOLATILE, RUNTIME_ACCESS};
    let (boot_rt, all) = (BOOT_ACCESS | RUNTIME_ACCESS, NON_VOLATILE | BOOT_ACCESS | RUNTIME_ACCESS);
    let path = [efi::st().volumes[volume].path.clone(), efi::devpath::file_path(&entry.kernel), efi::devpath::end()].concat();
    let mut option = 1u32.to_le_bytes().to_vec(); // active
    option.extend((path.len() as u16).to_le_bytes());
    option.extend(efi::string_to_ucs2(&entry.title).iter().flat_map(|u| u.to_le_bytes()));
    option.extend(path);
    define("Boot0000", all, &option);
    define("BootOrder", all, &[0, 0]);
    define("BootCurrent", boot_rt, &[0, 0]);
    define("Timeout", all, &[0, 0]);
    define("SecureBoot", boot_rt, &[secure.is_some() as u8]);
    if let Some(s) = secure {
        let keys = all | AUTHENTICATED;
        define("PK", keys, &secureboot::pk_variable());
        define("KEK", keys, &secureboot::kek_variable());
        define_in(&IMAGE_SECURITY, "db", keys, &secureboot::db_variable(s));
        define_in(&IMAGE_SECURITY, "dbx", keys, secureboot::DBX);
    }
    define("SetupMode", boot_rt, &[0]);
    define("PlatformLang", all, b"en-US\0");
    define("PlatformLangCodes", boot_rt, b"en-US\0");
    define("OsIndicationsSupported", boot_rt, &[has_setup as u8, 0, 0, 0, 0, 0, 0, 0]); // restart into the setup
}
