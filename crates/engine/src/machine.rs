//! Builds and runs the `vmm::Machine` of a VM definition.

use i18n::{app::tr, trf};
use std::io::Write;
use std::sync::{Arc, OnceLock};

use anyhow::{Context, Result};
use devices::virtio::blk::FileBackend;
use devices::{StopReason, VmControl};
use hv::whp::Whp;
use library::{DiskEntry, Vm, setup};
use vmm::{DiskConfig, Machine, MachineConfig, SetupConfig};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::JobObjects::*;
use windows::Win32::System::SystemInformation::{GetLocalTime, GetSystemTimeAsFileTime, GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::System::Time::SystemTimeToFileTime;

/// The host side of a machine that is about to run.
#[derive(Clone)]
pub struct Handles {
    pub control: Arc<VmControl>,
    pub input: devices::serial::SerialInput,
    pub display: Option<Arc<dyn devices::display::Display>>,
    pub ps2: devices::i8042::Ps2Input,
    pub pointer: Option<devices::virtio::input::PointerInput>,
}

/// What the process may use on top of the guest's RAM; most of it is for the graphics driver.
const HOST_MEMORY: u64 = 8 << 30;

/// The devices limit what a guest can make them allocate. This is for what they miss: such a guest ends its own VM
/// instead of leaving the whole computer without memory. Called again when a reset changes the RAM of the guest.
fn limit_memory(guest: u64) {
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

/// Seconds the local time of this PC is ahead of UTC.
fn utc_offset() -> i64 {
    let mut local = Default::default();
    // SAFETY: both only read the clock, and `local` is a valid time.
    let (utc, local) = unsafe { (GetSystemTimeAsFileTime(), SystemTimeToFileTime(&GetLocalTime(), &mut local).map(|_| local)) };
    let secs = |t: windows::Win32::Foundation::FILETIME| ((t.dwHighDateTime as i64) << 32 | t.dwLowDateTime as i64) / 10_000_000;
    // Time zones are whole quarters of an hour; the two readings are not of the same instant.
    local.map_or(0, |l| ((secs(l) - secs(utc)) as f64 / 900.0).round() as i64 * 900)
}

/// What this PC can give to a VM. The same limits as in the settings of the app.
fn host_limits(whp: &Whp) -> setup::Host {
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: `m` is a valid MEMORYSTATUSEX with its length set.
    let total = if unsafe { GlobalMemoryStatusEx(&mut m) }.is_ok() { m.ullTotalPhys >> 20 } else { 8192 };
    setup::Host {
        memory_max_mib: (total * 3 / 4 / 128 * 128).max(1024),
        cpus_max: std::thread::available_parallelism().map_or(1, |n| n.get() as u32).min(64),
        can_virtualize: whp.can_nest(),
        utc_offset: utc_offset(),
        ..Default::default()
    }
}

type Disks = Vec<(DiskEntry, Arc<FileBackend>)>;

fn open_disks(vm: &Vm) -> Result<Disks> {
    let connected = vm.config.disks.iter().filter(|d| d.connected);
    connected
        .map(|d| {
            let path = vm.resolve_disk(d);
            let read_only = d.read_only || d.bus == library::DiskBus::Cdrom;
            let f = FileBackend::open(&path, read_only, vm.config.cpus as usize).with_context(|| trf!("No se pudo abrir el disco {}", path.display()))?;
            Ok((d.clone(), Arc::new(f)))
        })
        .collect()
}

fn build(whp: &Whp, vm: &Vm, host: &setup::Host, disks: &Disks, serial: Box<dyn Write + Send>) -> Result<Machine<Whp>> {
    let cfg = &vm.config;
    let fw_path = vm.firmware_path();
    let firmware = std::fs::read(&fw_path)
        .with_context(|| trf!("No se pudo leer el firmware ({}). Compilalo o configurá la ruta en vm.toml", fw_path.display()))?;
    let resolution = cfg.resolution().map_err(|e| anyhow::anyhow!("{}", trf!("Resolución inválida en vm.toml: {}", format!("{:#}", e))))?;
    let local = |port| std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let hostfwd: Vec<_> = cfg.net.forwards.iter().map(|f| vmm::HostFwd { host: local(f.host), guest_port: f.guest }).collect();
    let on_save = {
        let (vm, host) = (vm.clone(), host.clone());
        move |text: &[u8]| match setup::save(&vm, &host, text) {
            Ok(()) => {
                log::info!("the firmware changed the settings");
                String::new()
            }
            Err(e) => format!("{e:#}"),
        }
    };
    let nvram = if cfg.macos {
        let n = devices::nvram::Nvram::open(Some(vm.dir.join(library::NVRAM_FILE))).with_context(|| trf!("No se pudo abrir {}", library::NVRAM_FILE))?;
        Some(std::sync::Arc::new(std::sync::Mutex::new(n)))
    } else {
        None
    };
    limit_memory(cfg.memory_mib << 20);
    Machine::new(
        whp,
        MachineConfig {
            mem_bytes: cfg.memory_mib << 20,
            cpus: cfg.cpus,
            firmware,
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
            net: cfg.net.enabled.then(|| vmm::UserNetConfig { hostfwd, host_access: cfg.net.host_access, ..Default::default() }),
            display: true,
            resolution: Some(resolution),
            gpu: cfg.gpu && !cfg.macos,
            sound: cfg.sound.then_some(vmm::SoundTarget::Speakers),
            setup: SetupConfig {
                nested: cfg.virtualization && host.can_virtualize && !cfg.macos,
                mac: cfg.macos,
                nvram,
                serial: cfg.serial,
                clock_offset: cfg.clock.offset_s + if cfg.clock.local { host.utc_offset } else { 0 },
                channel: Some((setup::encode(vm, host)?, Box::new(on_save))),
            },
        },
    )
}

/// Runs `vm` until it stops for good. `serial` makes the sink for COM1, and `ready` gets the handles of every machine
/// that is built (a guest reset builds a new one, with the settings as they are then).
pub fn run(vm: &Vm, serial: impl Fn() -> Box<dyn Write + Send>, ready: impl Fn(Handles)) -> Result<StopReason> {
    library::snapshot::check_whole(vm)?;
    let mut vm = vm.clone();
    let whp = Whp::new().context(tr("Windows Hypervisor Platform no está disponible"))?;
    let mut host = host_limits(&whp);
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
                disks = Some((vm.config.cpus, open_disks(&vm)?));
            }
            build(&whp, &vm, &host, &disks.as_ref().unwrap().1, serial())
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
        ready(Handles {
            control: machine.control(),
            input: machine.serial_input(),
            display: machine.display(),
            ps2: machine.ps2_input(),
            pointer: machine.pointer_input(),
        });
        match machine.run() {
            StopReason::Reset => {}
            other => return Ok(other),
        }
        match vm.reload() {
            Ok(new) => vm = new,
            Err(e) => log::error!("vm.toml cannot be read, going on with the settings from before: {e:#}"),
        }
    }
}
