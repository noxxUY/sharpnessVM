//! Builds and runs the `vmm::Machine` of a VM definition.

use std::io::Write;
use std::sync::Arc;

use anyhow::{Context, Result};
use devices::{StopReason, VmControl};
use hv::whp::Whp;
use library::Vm;
use vmm::{DiskConfig, Machine, MachineConfig};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::JobObjects::*;
use windows::Win32::System::Threading::GetCurrentProcess;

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
/// instead of leaving the whole computer without memory.
fn limit_memory(guest: u64) {
    let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_PROCESS_MEMORY;
    info.ProcessMemoryLimit = guest.saturating_add(HOST_MEMORY) as usize;
    let size = size_of_val(&info) as u32;
    // SAFETY: `info` is what this class of information asks for. The job lives as long as the process is in it.
    let limited = unsafe {
        CreateJobObjectW(None, None).and_then(|job| {
            let set = SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const info).cast(), size);
            let result = set.and_then(|()| AssignProcessToJobObject(job, GetCurrentProcess()));
            let _ = CloseHandle(job);
            result
        })
    };
    if let Err(e) = limited {
        log::warn!("the memory of the VM process is not limited: {e}");
    }
}

/// Runs `vm` until it stops for good. `serial` makes the sink for COM1, and `ready` gets the handles of every machine
/// that is built (a guest reset builds a new one).
pub fn run(vm: &Vm, serial: impl Fn() -> Box<dyn Write + Send>, ready: impl Fn(Handles)) -> Result<StopReason> {
    library::snapshot::check_whole(vm)?;
    let cfg = &vm.config;
    let fw_path = vm.firmware_path();
    let firmware = std::fs::read(&fw_path)
        .with_context(|| format!("No se pudo leer el firmware ({}). Compilalo o configurá la ruta en vm.toml", fw_path.display()))?;
    let disks = cfg
        .disks
        .iter()
        .map(|d| {
            let path = vm.resolve_disk(d);
            let (bus, read_only) = match d.bus {
                library::DiskBus::Virtio => (vmm::DiskBus::Virtio, d.read_only),
                library::DiskBus::Sata => (vmm::DiskBus::Sata, d.read_only),
                library::DiskBus::Cdrom => (vmm::DiskBus::Cdrom, true),
            };
            let f = devices::virtio::blk::FileBackend::open(&path, read_only, cfg.cpus as usize)
                .with_context(|| format!("No se pudo abrir el disco {}", path.display()))?;
            Ok(DiskConfig { backend: Arc::new(f), read_only, bus })
        })
        .collect::<Result<Vec<_>>>()?;
    let resolution = cfg.resolution().map_err(|e| anyhow::anyhow!("Resolución inválida en vm.toml: {e:#}"))?;
    let local = |port| std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let hostfwd: Vec<_> = cfg.net.forwards.iter().map(|f| vmm::HostFwd { host: local(f.host), guest_port: f.guest }).collect();
    let whp = Whp::new().context("Windows Hypervisor Platform no está disponible")?;
    limit_memory(cfg.memory_mib << 20);
    // A guest reset rebuilds the machine with the same disks (like pressing the reset button).
    loop {
        let machine = Machine::new(
            &whp,
            MachineConfig {
                mem_bytes: cfg.memory_mib << 20,
                cpus: cfg.cpus,
                firmware: firmware.clone(),
                serial_out: serial(),
                debugcon_out: Box::new(std::io::sink()),
                boot_timeout_ms: cfg.boot_timeout_ms,
                disks: disks.iter().map(|d| DiskConfig { backend: d.backend.clone(), read_only: d.read_only, bus: d.bus }).collect(),
                doorbells: false,
                enlightenments: cfg.enlightenments,
                nested: cfg.nested,
                net: cfg.net.enabled.then(|| vmm::UserNetConfig { hostfwd: hostfwd.clone(), host_access: cfg.net.host_access, ..Default::default() }),
                display: true,
                resolution: Some(resolution),
                gpu: cfg.gpu,
                sound: cfg.sound.then_some(vmm::SoundTarget::Speakers),
            },
        )?;
        ready(Handles {
            control: machine.control(),
            input: machine.serial_input(),
            display: machine.display(),
            ps2: machine.ps2_input(),
            pointer: machine.pointer_input(),
        });
        match machine.run() {
            StopReason::Reset => continue,
            other => return Ok(other),
        }
    }
}
