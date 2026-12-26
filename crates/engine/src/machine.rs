//! Builds and runs the `vmm::Machine` of a VM definition.

use std::io::Write;
use std::sync::Arc;

use anyhow::{Context, Result};
use devices::{StopReason, VmControl};
use hv::whp::Whp;
use library::Vm;
use vmm::{DiskConfig, Machine, MachineConfig};

/// The host side of a machine that is about to run.
#[derive(Clone)]
pub struct Handles {
    pub control: Arc<VmControl>,
    pub input: devices::serial::SerialInput,
    pub display: Option<Arc<dyn devices::display::Display>>,
    pub ps2: devices::i8042::Ps2Input,
    pub pointer: Option<devices::virtio::input::PointerInput>,
}

/// Runs `vm` until it stops for good. `serial` makes the sink for COM1, and `ready` gets the handles of every machine
/// that is built (a guest reset builds a new one).
pub fn run(vm: &Vm, serial: impl Fn() -> Box<dyn Write + Send>, ready: impl Fn(Handles)) -> Result<StopReason> {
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
                net: cfg.net.enabled.then(|| vmm::UserNetConfig { hostfwd: hostfwd.clone(), ..Default::default() }),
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
