//! Runs a `vmm::Machine` in-process on background threads.

use std::io::Write;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;

use anyhow::{Context, Result};
use devices::serial::SerialInput;
use devices::{StopReason, VmControl};
use hv::whp::Whp;
use library::Vm;
use vmm::{DiskConfig, Machine, MachineConfig};

pub enum Event {
    /// The machine is built and about to run.
    Ready {
        control: Arc<VmControl>,
        input: SerialInput,
        /// The guest screen (None if the machine was built without a display).
        display: Option<Arc<dyn devices::display::Display>>,
        /// Keyboard and mouse of the guest.
        ps2: devices::i8042::Ps2Input,
        /// Absolute pointer of the guest (present with the display).
        pointer: Option<devices::virtio::input::PointerInput>,
    },
    /// The machine stopped (or never started).
    Exited(Result<StopReason, String>),
}

struct ChannelWriter(Sender<Vec<u8>>);

impl Write for ChannelWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let _ = self.0.send(buf.to_vec());
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Handle to a VM thread. Dropping it does not stop the VM.
pub struct Session {
    pub events: Receiver<Event>,
    /// COM1 output from the guest.
    pub serial_rx: Option<Receiver<Vec<u8>>>,
}

pub fn start(vm: &Vm) -> Session {
    let (ev_tx, ev_rx) = channel();
    let (ser_tx, ser_rx) = channel();
    let vm = vm.clone();
    thread::Builder::new()
        .name(format!("vm-{}", vm.config.name))
        .spawn(move || {
            let result = run_vm(&vm, ser_tx, &ev_tx);
            let _ = ev_tx.send(Event::Exited(result.map_err(|e| format!("{e:#}"))));
        })
        .expect("spawn VM thread");
    Session { events: ev_rx, serial_rx: Some(ser_rx) }
}

fn run_vm(vm: &Vm, serial: Sender<Vec<u8>>, ev: &Sender<Event>) -> Result<StopReason> {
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
                serial_out: Box::new(ChannelWriter(serial.clone())),
                debugcon_out: Box::new(std::io::sink()),
                boot_timeout_ms: cfg.boot_timeout_ms,
                disks: disks.iter().map(|d| DiskConfig { backend: d.backend.clone(), read_only: d.read_only, bus: d.bus }).collect(),
                doorbells: false,
                enlightenments: cfg.enlightenments,
                net: cfg.net.enabled.then(|| vmm::UserNetConfig { hostfwd: hostfwd.clone(), ..Default::default() }),
                display: true,
                resolution: Some(resolution),
                gpu: cfg.gpu,
            },
        )?;
        let _ = ev.send(Event::Ready {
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

pub fn describe(r: &Result<StopReason, String>) -> String {
    match r {
        Ok(StopReason::PowerOff) => "El invitado se apagó".into(),
        Ok(StopReason::Reset) => "El invitado se reinició".into(),
        Ok(StopReason::HostRequest) => "VM detenida".into(),
        Ok(StopReason::DebugExit(c)) => format!("El invitado terminó con código {c}"),
        Ok(StopReason::Error(e)) => format!("La VM se detuvo con un error: {e}"),
        Err(e) => format!("No se pudo iniciar la VM: {e}"),
    }
}
