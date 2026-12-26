//! Builds and runs the `vmm::Machine` of a VM definition.

use i18n::{app::tr, trf};
use std::io::Write;
use std::sync::atomic::AtomicU32;
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use devices::virtio::blk::FileBackend;
use devices::{StopReason, VmControl};
use hv::Native;
use library::{DiskEntry, Vm, setup};
use vmm::{DiskConfig, Machine, MachineConfig, Profile, Recorder, SetupConfig, UserNetConfig};

use crate::netlog::Recording;
use crate::sandbox::Handed;

/// The host side of a machine that is about to run.
#[derive(Clone)]
pub struct Handles {
    pub control: Arc<VmControl>,
    pub input: devices::serial::SerialInput,
    pub display: Option<Arc<dyn devices::display::Display>>,
    pub ps2: devices::i8042::Ps2Input,
    pub pointer: Option<devices::virtio::input::PointerInput>,
    pub power_button: devices::pm::PowerButton,
}

/// What the process may use on top of the guest's RAM; most of it is for the graphics driver.
const HOST_MEMORY: u64 = 8 << 30;

/// The devices limit what a guest can make them allocate. This is for what they miss: such a guest ends its own VM
/// instead of leaving the whole computer without memory. Called again when a reset changes the RAM of the guest.
#[cfg(windows)]
fn limit_memory(guest: u64) {
    use std::sync::OnceLock;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::*;
    use windows::Win32::System::Threading::GetCurrentProcess;
    // The process stays in one job: in a second one the lower limit of the two would count.
    static JOB: OnceLock<Option<usize>> = OnceLock::new();
    let job = *JOB.get_or_init(|| {
        // SAFETY: plain calls with valid handles. The job is never closed, because its limit changes later.
        let job = unsafe { CreateJobObjectW(None, None).and_then(|job| AssignProcessToJobObject(job, GetCurrentProcess()).map(|()| job)) };
        job.inspect_err(|e| log::warn!("the memory of the VM process is not limited: {e}")).ok().map(|j| j.0 as usize)
    });
    let Some(job) = job else { return };
    let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_PROCESS_MEMORY;
    info.ProcessMemoryLimit = guest.saturating_add(HOST_MEMORY) as usize;
    // SAFETY: `info` is what this class of information asks for, and `job` stays open.
    let set = unsafe { SetInformationJobObject(HANDLE(job as _), JobObjectExtendedLimitInformation, (&raw const info).cast(), size_of_val(&info) as u32) };
    if let Err(e) = set {
        log::warn!("the memory limit of the VM process did not change: {e}");
    }
}

/// The same: the limit is on the memory only this process can write to.
#[cfg(unix)]
fn limit_memory(guest: u64) {
    // SAFETY: plain system calls on a local value. The hard limit stays, so that the other one can go up again.
    let set = unsafe {
        let mut limit = libc::rlimit64 { rlim_cur: 0, rlim_max: 0 };
        libc::getrlimit64(libc::RLIMIT_DATA, &mut limit) == 0 && {
            limit.rlim_cur = guest.saturating_add(HOST_MEMORY).min(limit.rlim_max);
            libc::setrlimit64(libc::RLIMIT_DATA, &limit) == 0
        }
    };
    if !set {
        log::warn!("the memory of the VM process is not limited: {}", std::io::Error::last_os_error());
    }
}

/// Seconds the local time of this PC is ahead of UTC.
fn utc_offset() -> i64 {
    chrono::Local::now().offset().local_minus_utc().into()
}

/// What this PC can give to a VM. The same limits as in the settings of the app.
pub(crate) fn host_limits(can_virtualize: bool) -> setup::Host {
    let (total, _) = crate::host::memory_mib();
    setup::Host {
        memory_max_mib: (total * 3 / 4 / 128 * 128).max(1024),
        cpus_max: std::thread::available_parallelism().map_or(1, |n| n.get() as u32).min(64),
        can_virtualize,
        utc_offset: utc_offset(),
        ..Default::default()
    }
}

type Disks = Vec<(DiskEntry, Arc<FileBackend>)>;

pub(crate) type DiskFiles = Vec<std::fs::File>;

/// Opens the disks that are connected, in order.
pub(crate) fn open_disk_files(vm: &Vm) -> Result<Vec<DiskFiles>> {
    let connected = vm.config.disks.iter().filter(|d| d.connected);
    connected
        .map(|d| {
            let path = vm.resolve_disk(d);
            FileBackend::open_files(&path, is_read_only(d), vm.config.cpus as usize).with_context(|| trf!("No se pudo abrir el disco {}", path.display()))
        })
        .collect()
}

fn is_read_only(d: &DiskEntry) -> bool {
    d.read_only || d.bus == library::DiskBus::Cdrom
}

/// `files` are what [`open_disk_files`] gave for `vm`.
fn take_disks(vm: &Vm, files: Vec<DiskFiles>) -> Result<Disks> {
    let connected = vm.config.disks.iter().filter(|d| d.connected);
    connected
        .zip(files)
        .map(|(d, files)| {
            let f = FileBackend::from_files(files, is_read_only(d)).with_context(|| trf!("No se pudo abrir el disco {}", vm.resolve_disk(d).display()))?;
            Ok((d.clone(), Arc::new(f)))
        })
        .collect()
}

/// The firmware, and what it is told in [`setup::FILE`].
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Firmware {
    pub image: Vec<u8>,
    pub settings: String,
}

impl Firmware {
    pub fn load(vm: &Vm, host: &setup::Host) -> Result<Self> {
        let path = vm.firmware_path();
        let image = std::fs::read(&path).with_context(|| trf!("No se pudo leer el firmware ({}). Compilalo o configurá la ruta en vm.toml", path.display()))?;
        Ok(Self { image, settings: setup::encode(vm, host)? })
    }
}

/// The network card of a VM. That of the lab never reaches a real network, whatever the settings say.
fn network(cfg: &library::VmConfig, record: Option<Recorder>) -> Option<UserNetConfig> {
    if let Some(lab) = &cfg.lab {
        return lab.network.then(|| UserNetConfig { simulated: true, host_access: false, lan_access: false, record, ..Default::default() });
    }
    let local = |port| std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let hostfwd = cfg.net.forwards.iter().map(|f| vmm::HostFwd { host: local(f.host), guest_port: f.guest }).collect();
    cfg.net.enabled.then(|| UserNetConfig { hostfwd, host_access: cfg.net.host_access, lan_access: cfg.net.lan_access, ..Default::default() })
}

/// Leaves a VM of the lab without what an analysis does not need: each is a way for the guest to attack this PC (`docs/security.md`).
#[cfg_attr(not(windows), allow(dead_code))] // no lab there yet
pub(crate) fn harden(cfg: &mut library::VmConfig) {
    if cfg.lab.is_some() {
        (cfg.gpu, cfg.sound, cfg.virtualization) = (false, false, false);
        // The helper talks through it.
        cfg.serial = true;
    }
}

/// What a machine is built on, besides the definition of its VM.
struct Parts<'a> {
    firmware: Firmware,
    disks: &'a Disks,
    listeners: &'a Arc<AtomicU32>,
    serial: Box<dyn Write + Send>,
    record: Option<Recorder>,
}

fn build(hv: &Native, vm: &Vm, host: &setup::Host, parts: Parts) -> Result<Machine<Native>> {
    let Parts { firmware, disks, listeners, serial, record } = parts;
    let cfg = &vm.config;
    let resolution = cfg.resolution().map_err(|e| anyhow::anyhow!("{}", trf!("Resolución inválida en vm.toml: {}", format!("{:#}", e))))?;
    let on_save = {
        let (vm, host) = (vm.clone(), host.clone());
        move |text: &[u8]| {
            // Whatever runs before the operating system can write here, also something the sample left on the disk.
            if vm.config.lab.is_some() {
                return tr("La configuración de una máquina del laboratorio no se cambia desde acá.").into();
            }
            match setup::save(&vm, &host, text) {
                Ok(()) => {
                    log::info!("the firmware changed the settings");
                    String::new()
                }
                Err(e) => format!("{e:#}"),
            }
        }
    };
    // An engine of the lab was born with its limit.
    if cfg.lab.is_none() {
        limit_memory(cfg.memory_mib << 20);
    }
    let profile = cfg.lab.map_or(Profile::Standard, |lab| Profile::Lab(Box::new(vmm::lab::identity(lab.seed.into()))));
    Machine::with_profile(
        hv,
        MachineConfig {
            mem_bytes: cfg.memory_mib << 20,
            cpus: cfg.cpus,
            firmware: firmware.image,
            serial_out: serial,
            debugcon_out: None,
            boot_timeout_ms: cfg.boot_timeout_ms,
            disks: disks
                .iter()
                .map(|(d, backend)| {
                    let (bus, read_only) = match d.bus {
                        library::DiskBus::Virtio => (vmm::DiskBus::Virtio, d.read_only),
                        library::DiskBus::Sata => (vmm::DiskBus::Sata, d.read_only),
                        library::DiskBus::Cdrom => (vmm::DiskBus::Cdrom, true),
                    };
                    DiskConfig { backend: backend.clone(), read_only, bus }
                })
                .collect(),
            doorbells: false,
            enlightenments: cfg.enlightenments,
            net: network(cfg, record),
            display: true,
            resolution: Some(resolution),
            gpu: cfg.gpu,
            sound: cfg.sound.then(|| vmm::SoundTarget::SpeakersFor(listeners.clone())),
            setup: SetupConfig {
                nested: cfg.virtualization && host.can_virtualize,
                serial: cfg.serial,
                clock_offset: cfg.clock.offset_s + if cfg.clock.local { host.utc_offset } else { 0 },
                channel: Some((firmware.settings, Box::new(on_save))),
            },
        },
        profile,
    )
}

fn hypervisor() -> Result<Native> {
    Native::new().context(if cfg!(windows) { tr("Windows Hypervisor Platform no está disponible") } else { tr("KVM no está disponible") })
}

fn handles(machine: &Machine<Native>) -> Handles {
    Handles {
        control: machine.control(),
        input: machine.serial_input(),
        display: machine.display(),
        ps2: machine.ps2_input(),
        pointer: machine.pointer_input(),
        power_button: machine.power_button(),
    }
}

/// Runs a VM of the lab until it stops for good, with what the launcher opened for it: this process can open nothing. So the
/// settings are the same after a reset of the guest.
pub fn run_lab(vm: &Vm, handed: Handed, serial: impl Fn() -> Box<dyn Write + Send>, ready: impl Fn(Handles)) -> Result<StopReason> {
    ensure!(vm.config.lab.is_some());
    let recording = handed.events.map(|events| Recording::start(&vm.dir, events)).transpose();
    let recording = recording.context(tr("No se pudo grabar la red del análisis"))?;
    let hv = hypervisor()?;
    let disks = take_disks(vm, handed.disks)?;
    let (mut firmware, mut settings) = (handed.firmware, handed.settings_after_reset);
    loop {
        let parts = Parts { firmware: firmware.clone(), disks: &disks, listeners: &Arc::default(), serial: serial(), record: recording.as_ref().map(Recording::recorder) };
        let machine = build(&hv, vm, &setup::Host::default(), parts)?;
        ready(handles(&machine));
        match machine.run() {
            StopReason::Reset => {}
            other => return Ok(other),
        }
        if let Some(s) = settings.take() {
            firmware.settings = s;
        }
    }
}

/// Runs `vm` until it stops for good. `serial` makes the sink for COM1, and `ready` gets the handles of every machine
/// that is built (a guest reset builds a new one, with the settings as they are then). It is heard while `listeners` is not 0.
pub fn run(vm: &Vm, listeners: &Arc<AtomicU32>, serial: impl Fn() -> Box<dyn Write + Send>, ready: impl Fn(Handles)) -> Result<StopReason> {
    // Those go through `run_lab`, in a process that is locked in.
    ensure!(vm.config.lab.is_none(), tr("el motor no está encerrado, y sin eso una máquina del laboratorio no se enciende"));
    library::snapshot::check_whole(vm)?;
    let mut vm = vm.clone();
    let hv = hypervisor()?;
    let mut host = host_limits(hv.can_nest());
    let mut disks: Option<(u32, Disks)> = None;
    // The last settings a machine could be built with.
    let mut good: Option<library::VmConfig> = None;
    loop {
        host.name = vm.config.name.clone();
        host.forwards = if vm.config.net.enabled { vm.config.net.forwards.len() as u32 } else { 0 };
        host.utc_offset = utc_offset();
        host.language = library::language::current();
        i18n::set(host.language);
        host.enter_setup = std::mem::take(&mut vm.config.boot.enter_setup);
        if host.enter_setup {
            vm.save()?;
        }
        // The same disks stay open across a reset. Changed ones are closed before they are opened another way.
        let wanted: Vec<_> = vm.config.disks.iter().filter(|d| d.connected).collect();
        if !disks.as_ref().is_some_and(|(cpus, open)| *cpus == vm.config.cpus && open.iter().map(|(d, _)| d).eq(wanted)) {
            disks = None;
        }
        let built = (|| {
            if disks.is_none() {
                disks = Some((vm.config.cpus, take_disks(&vm, open_disk_files(&vm)?)?));
            }
            let parts = Parts { firmware: Firmware::load(&vm, &host)?, disks: &disks.as_ref().unwrap().1, listeners, serial: serial(), record: None };
            build(&hv, &vm, &host, parts)
        })();
        let machine = match (built, good.take()) {
            (Ok(m), _) => m,
            (Err(e), Some(before)) if before != vm.config => {
                log::error!("the new settings do not work: {e:#}");
                host.notice = trf!("La máquina no pudo encender con los últimos cambios, así que volvió a la configuración anterior. ({})", format!("{:#}", e));
                vm.config = before;
                vm.save()?;
                continue;
            }
            (Err(e), _) => return Err(e),
        };
        host.notice.clear();
        good = Some(vm.config.clone());
        ready(handles(&machine));
        match machine.run() {
            StopReason::Reset => {}
            other => return Ok(other),
        }
        match vm.reload() {
            Ok(new) => {
                vm = new;
                // It joins the lab the next time it is turned on, in a process that is locked in.
                vm.config.lab = None;
            }
            Err(e) => log::error!("vm.toml cannot be read, going on with the settings from before: {e:#}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use library::{LabConfig, PortForward, VmConfig};

    #[test]
    fn the_lab_never_gets_a_real_network_nor_what_it_does_not_need() {
        let mut c = VmConfig::new("a");
        c.net.forwards = vec![PortForward { host: 2222, guest: 22 }];
        (c.gpu, c.sound, c.virtualization, c.serial) = (true, true, true, false);
        let net = network(&c, None).unwrap();
        assert!(!net.simulated && net.host_access && net.hostfwd.len() == 1);
        let before = c.clone();
        harden(&mut c);
        assert_eq!(c, before, "ordinary VMs stay as they are");

        c.lab = Some(LabConfig::default());
        harden(&mut c);
        assert!(!c.gpu && !c.sound && !c.virtualization && c.serial);
        for enabled in [true, false] {
            c.net.enabled = enabled;
            let net = network(&c, None).unwrap();
            assert!(net.simulated && !net.host_access && !net.lan_access && net.hostfwd.is_empty());
        }
        c.net.enabled = true;
        c.lab = Some(LabConfig { network: false, ..Default::default() });
        assert!(network(&c, None).is_none());
    }
}
