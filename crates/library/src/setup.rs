//! The settings of a VM as its firmware's setup utility shows and changes them.
//!
//! What comes back is written by the guest, so only known options in their valid ranges are taken; paths never travel.

use i18n::app::tr;
use i18n::Lang;
use anyhow::{Context, Result, anyhow, ensure};
use fwcore::settings::{self, Bus, Disk, Settings, hex, unhex};
use fwcore::{password, setup::MEMORY_MIN};

pub use fwcore::settings::{ENTER_SETUP, FILE, Host, SAVE_FILE};

use crate::{AgentAccess, DiskBus, Vm};

/// Longest wait for the logo and longest list of boot entries or trusted programs.
const MAX_LOGO_MS: u32 = 60_000;
const MAX_LIST: usize = 64;
const MAX_CLOCK_OFFSET: i64 = 100 * 366 * 86_400;

fn settings_of(vm: &Vm) -> Result<Settings> {
    let c = &vm.config;
    let disk = |d: &crate::DiskEntry| Disk {
        bus: match d.bus {
            DiskBus::Virtio => Bus::Virtio,
            DiskBus::Sata => Bus::Sata,
            DiskBus::Cdrom => Bus::Dvd,
        },
        read_only: d.read_only,
        connected: d.connected,
        size: std::fs::metadata(vm.resolve_disk(d)).map_or(0, |m| m.len()),
        name: d.path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
    };
    Ok(Settings {
        language: c.language.as_deref().and_then(Lang::from_code),
        memory_mib: c.memory_mib,
        cpus: c.cpus,
        virtualization: c.virtualization,
        hyperv: c.enlightenments,
        resolution: c.resolution()?,
        gpu: c.gpu,
        net: c.net.enabled,
        sound: c.sound,
        serial: c.serial,
        clock_local: c.clock.local,
        clock_offset: c.clock.offset_s,
        logo_ms: c.boot.logo_ms,
        menu_ms: c.boot_timeout_ms,
        boot_order: c.boot.order.clone(),
        boot_disabled: c.boot.disabled.clone(),
        secure_boot: c.secure_boot.enabled,
        third_party_ca: c.secure_boot.third_party,
        trusted: c.secure_boot.trusted.iter().filter_map(|t| unhex(t)).collect(),
        password: c.boot.password.clone(),
        password_on_boot: c.boot.password_on_boot,
        disks: c.disks.iter().map(disk).collect(),
    })
}

/// The contents of [`FILE`].
pub fn encode(vm: &Vm, host: &Host) -> Result<String> {
    Ok(settings::encode(&settings_of(vm)?, host))
}

/// Stores what the firmware wrote to [`SAVE_FILE`] in `vm.toml`. `host` has the limits it was told.
pub fn save(vm: &Vm, host: &Host, text: &[u8]) -> Result<()> {
    // Whatever changed in the meantime stays, except for the options that travel.
    let mut vm = vm.reload()?;
    if text == ENTER_SETUP.as_bytes() {
        vm.config.boot.enter_setup = true;
        return vm.save();
    }
    let (new, _) = settings::decode(std::str::from_utf8(text)?).map_err(|_| anyhow!(tr("Los datos no son válidos.")))?;
    let old = settings_of(&vm)?;
    let same_disk = |(a, b): (&Disk, &Disk)| a.name == b.name && (a.bus == Bus::Dvd) == (b.bus == Bus::Dvd);
    ensure!(new.disks.len() == old.disks.len() && new.disks.iter().zip(&old.disks).all(same_disk), tr("Los discos cambiaron desde la aplicación. Reiniciá y probá de nuevo."));
    ensure!(new.memory_mib == old.memory_mib || (MEMORY_MIN..=host.memory_max_mib).contains(&new.memory_mib) && new.memory_mib % 2 == 0, tr("La memoria no es válida."));
    ensure!(new.cpus == old.cpus || (1..=host.cpus_max).contains(&new.cpus), tr("La cantidad de núcleos no es válida."));
    ensure!(new.logo_ms <= MAX_LOGO_MS, tr("El tiempo del logo no es válido."));
    ensure!(new.clock_offset.abs() <= MAX_CLOCK_OFFSET, tr("La fecha no es válida."));
    ensure!(new.password.is_empty() || password::is_valid(&new.password), tr("La contraseña no es válida."));
    ensure!([new.boot_order.len(), new.boot_disabled.len(), new.trusted.len()].iter().all(|n| *n <= MAX_LIST), tr("Hay demasiados sistemas en la lista."));

    // An agent can reach this utility like any person at the keyboard, and it may not give itself more than it was given.
    let agents = vm.config.agents.access != AgentAccess::No;
    ensure!(!agents || !new.net || old.net, tr("Un agente de IA puede usar esta máquina: la red se conecta desde la aplicación."));

    let c = &mut vm.config;
    c.language = new.language.map(|l| l.code().into());
    c.memory_mib = new.memory_mib;
    c.cpus = new.cpus;
    c.virtualization = new.virtualization && host.can_virtualize;
    c.enlightenments = new.hyperv;
    if new.resolution != old.resolution {
        c.resolution = Some(format!("{}x{}", new.resolution.0, new.resolution.1));
    }
    c.gpu = new.gpu;
    c.net.enabled = new.net;
    c.sound = new.sound;
    c.serial = new.serial;
    c.clock.local = new.clock_local;
    c.clock.offset_s = new.clock_offset;
    c.boot.logo_ms = new.logo_ms;
    c.boot_timeout_ms = new.menu_ms;
    c.boot.order = new.boot_order;
    c.boot.disabled = new.boot_disabled;
    c.boot.password_on_boot = new.password_on_boot && !new.password.is_empty();
    c.boot.password = new.password;
    c.secure_boot.enabled = new.secure_boot;
    c.secure_boot.third_party = new.third_party_ca;
    c.secure_boot.trusted = new.trusted.iter().map(|t| hex(t)).collect();
    for (d, n) in c.disks.iter_mut().zip(&new.disks) {
        d.connected = n.connected;
        if d.bus != DiskBus::Cdrom {
            d.read_only = n.read_only;
            d.bus = if n.bus == Bus::Sata { DiskBus::Sata } else { DiskBus::Virtio };
        }
    }
    vm.save().context(tr("No se pudo guardar la configuración"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DiskEntry, VmConfig};

    #[test]
    fn what_the_setup_changes_ends_up_in_the_file() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("x");
        std::fs::create_dir(&dir).unwrap();
        let mut vm = Vm { dir: dir.clone(), config: VmConfig::new("x") };
        std::fs::write(dir.join("a.img"), [0; 512]).unwrap();
        vm.config.disks = vec![
            DiskEntry { path: "a.img".into(), read_only: false, bus: DiskBus::Virtio, connected: true },
            DiskEntry { path: "C:/iso/w.iso".into(), read_only: true, bus: DiskBus::Cdrom, connected: true },
        ];
        vm.save().unwrap();
        let before = std::fs::read_to_string(dir.join("vm.toml")).unwrap();
        assert!(!["secure", "virtualization", "boot", "clock", "serial", "connected"].iter().any(|k| before.contains(k)), "defaults are not written:\n{before}");

        let host = Host { memory_max_mib: 8192, cpus_max: 8, can_virtualize: true, ..Default::default() };
        let text = encode(&vm, &host).unwrap();
        save(&vm, &host, text.as_bytes()).unwrap();
        assert_eq!(vm.reload().unwrap().config, vm.config, "saving without changes changes nothing");

        let edit = |pairs: &[(&str, &str)]| pairs.iter().fold(text.clone(), |t, (a, b)| {
            assert!(t.contains(a), "{a}");
            t.replace(a, b)
        });
        let good = edit(&[
            ("\nmemory=1024", "\nmemory=4096"), ("\ncpus=1\n", "\ncpus=4\n"), ("\nvirtualization=0", "\nvirtualization=1"), ("secure-boot=0", "secure-boot=1\nboot=0:auto"),
            ("clock-offset=0", "clock-offset=-60"), ("disk=virtio,0,1", "disk=sata,1,0"), ("1024x768", "1280x720"), ("serial=1", "serial=0"), ("\nsound=1", "\nsound=0"), ("\nlanguage=auto", "\nlanguage=de"),
        ]);
        save(&vm, &host, good.as_bytes()).unwrap();
        let c = vm.reload().unwrap().config;
        assert_eq!((c.memory_mib, c.cpus, c.virtualization, c.secure_boot.enabled, c.clock.offset_s, c.serial, c.sound), (4096, 4, true, true, -60, false, false));
        assert_eq!(c.language.as_deref(), Some("de"));
        assert_eq!((c.disks[0].bus, c.disks[0].read_only, c.disks[0].connected, &c.disks[1]), (DiskBus::Sata, true, false, &vm.config.disks[1]));
        assert_eq!((c.resolution.as_deref(), &c.boot.order[..]), (Some("1280x720"), &["0:auto".to_string()][..]));

        // The guest cannot take more than it was offered, nor touch anything else.
        let kept = std::fs::read(dir.join("vm.toml")).unwrap();
        for (a, b) in [("\nmemory=1024", "\nmemory=999999"), ("\ncpus=1\n", "\ncpus=9\n"), ("1024x768", "9999x9999"), ("a.img", "../../b.img"), ("disk=dvd", "disk=sata"), ("password=\n", "password=hola\n"), ("logo=1500", "logo=4000000000")] {
            assert!(save(&vm, &host, edit(&[(a, b)]).as_bytes()).is_err(), "{b}");
        }
        assert!(save(&vm, &host, b"\xff\xfe").is_err());
        assert_eq!(std::fs::read(dir.join("vm.toml")).unwrap(), kept);

        vm.config.net.enabled = false;
        vm.config.agents.access = AgentAccess::Allowed;
        vm.save().unwrap();
        let on = encode(&vm, &host).unwrap().replace("\nnet=0", "\nnet=1");
        assert!(save(&vm, &host, on.as_bytes()).is_err(), "an agent connected its VM");
        vm.config.agents.access = AgentAccess::No;
        vm.save().unwrap();
        save(&vm, &host, on.as_bytes()).unwrap();
        assert!(vm.reload().unwrap().config.net.enabled);

        save(&vm, &host, ENTER_SETUP.as_bytes()).unwrap();
        assert!(vm.reload().unwrap().config.boot.enter_setup);
    }
}
