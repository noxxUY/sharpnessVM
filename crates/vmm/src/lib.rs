//! SharpnessVM virtual machine monitor: builds the machine described in
//! `docs/platform.md` on top of a [`hv::Hypervisor`] and runs its vCPUs.

mod guestdbg;
pub mod lab;
mod rtc;
pub mod memory;
pub mod output;
mod placement;

pub use lab::Profile;
pub use net::{EventReader, HostFwd, NetEvent, PcapOptions, RecordOptions, Recorder, UserNetConfig};
pub use sound::SoundTarget;

use std::io::Write;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, Weak};
use std::thread;

use anyhow::{Context, Result, anyhow, bail};
use devices::bus::{Bus, SharedDevice};
use devices::ioapic::{ApicMessage, IoApic};
use devices::irq::InterruptSink;
use devices::pci::{PciConfigIo, PciEcam, PciMmioWindow, PciRoot};
use devices::serial::{Serial, SerialInput};
use devices::virtio::{VirtioHandle, VirtioPci};
use devices::virtio::blk::{BlockBackend, VirtioBlk};
use devices::{StopReason, VmControl};
use hv::{Exit, Hypervisor, Interrupt, MemFlags, Vcpu, Vm, VmConfig};
use memory::{GuestMemory, HostRegion};

pub const LOW_RAM_LIMIT: u64 = 0xB000_0000;
pub const HIGH_RAM_BASE: u64 = 0x1_0000_0000;
pub const ECAM_BASE: u64 = 0xB000_0000;
pub const MMIO32_BASE: u64 = 0xC000_0000;
pub const MMIO32_END: u64 = 0xFEC0_0000;
pub const MMIO64_BASE: u64 = 0x80_0000_0000;
pub const MMIO64_SIZE: u64 = 0x80_0000_0000;
pub const IOAPIC_BASE: u64 = 0xFEC0_0000;
pub const LAPIC_BASE: u64 = 0xFEE0_0000;
pub const PM_BASE: u16 = 0x600;
const ROM_ALIGN: usize = 64 * 1024;
const ROM_MAX: usize = 16 * 1024 * 1024;

pub struct MachineConfig {
    pub mem_bytes: u64,
    pub cpus: u32,
    /// Flat firmware image; its last 16 bytes hold the reset vector.
    pub firmware: Vec<u8>,
    pub serial_out: Box<dyn Write + Send>,
    pub debugcon_out: Option<Box<dyn Write + Send>>,
    pub boot_timeout_ms: Option<u32>,
    pub disks: Vec<DiskConfig>,
    /// Use hypervisor doorbells for virtio queue notifications (fewer vCPU exits).
    pub doorbells: bool,
    /// Paravirtual clock/timer interfaces for the guest (see `hv::VmConfig`).
    pub enlightenments: bool,
    /// NIC with user-mode NAT networking; `None` leaves the VM without one. It is virtio-net, or an Intel
    /// 82574L (e1000e) when the VM has SATA drives: such guests (Windows) come without virtio drivers.
    pub net: Option<net::UserNetConfig>,
    /// Bochs/QEMU std-VGA display (PCI `1234:1111`); `false` leaves the VM without a screen.
    pub display: bool,
    /// Screen size the firmware's GOP starts in and the guest's DRM driver prefers (EDID).
    /// `None` = 1024x768. Only meaningful with `display`.
    pub resolution: Option<(u32, u32)>,
    /// virtio-gpu (3D on the host's OpenGL when it can) instead of the plain std-VGA. The guest needs the
    /// `virtio-gpu` driver. Only meaningful with `display`.
    pub gpu: bool,
    /// Intel HD Audio sound card and where its sound goes; `None` leaves the VM without one.
    pub sound: Option<SoundTarget>,
    pub setup: SetupConfig,
}

/// What the setup utility of the firmware can change beyond the basics.
pub struct SetupConfig {
    /// Nested virtualization (see `hv::VmConfig`).
    pub nested: bool,
    /// COM1.
    pub serial: bool,
    /// Seconds the clock is ahead of UTC.
    pub clock_offset: i64,
    /// The settings offered to the firmware, and who stores them when it changes them. `None` = no setup utility.
    pub channel: Option<(String, devices::fw_cfg::OnWrite)>,
}

impl Default for SetupConfig {
    fn default() -> Self {
        Self { nested: false, serial: true, clock_offset: 0, channel: None }
    }
}

/// Backs a device's host memory with a guest-physical mapping (video memory behind a PCI BAR).
///
/// Weak, like every reference to the VM outside [`Machine`]: whoever keeps a screen, an input or the control of a VM
/// that ended must not keep its partition, because WHP refuses to build the next one (a guest reset) while it exists.
struct VmMapper<V: Vm>(Weak<V>);

impl<V: Vm> devices::display::MemoryMapper for VmMapper<V> {
    fn map(&self, gpa: u64, host: *mut u8, size: u64) -> Result<(), String> {
        let flags = MemFlags { read: true, write: true, exec: false };
        let vm = self.0.upgrade().ok_or("the VM has ended")?;
        unsafe { vm.map_memory(gpa, host, size, flags) }.map_err(|e| e.to_string())
    }
    fn unmap(&self, gpa: u64, size: u64) -> Result<(), String> {
        self.0.upgrade().map_or(Ok(()), |vm| vm.unmap_memory(gpa, size)).map_err(|e| e.to_string())
    }
}

/// Doorbells backed by the hypervisor: one waiting host thread per armed address.
struct HvDoorbells<V: Vm>(Weak<V>);

struct DoorbellGuard {
    doorbell: Arc<dyn hv::Doorbell>,
    stop: Arc<std::sync::atomic::AtomicBool>,
}

impl Drop for DoorbellGuard {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        self.doorbell.unregister();
        self.doorbell.wake();
    }
}

impl<V: Vm> devices::irq::DoorbellProvider for HvDoorbells<V> {
    fn arm(&self, gpa: u64, len: u32, on_ring: Box<dyn Fn() + Send + Sync>) -> Option<Box<dyn Send>> {
        let doorbell = match self.0.upgrade()?.register_doorbell(gpa, len) {
            Ok(d) => d,
            Err(e) => {
                log::warn!("doorbell at {gpa:#x} unavailable: {e}");
                return None;
            }
        };
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (d, s) = (doorbell.clone(), stop.clone());
        thread::Builder::new()
            .name(format!("doorbell-{gpa:x}"))
            .spawn(move || {
                while !s.load(std::sync::atomic::Ordering::SeqCst) {
                    if d.wait(u32::MAX) && !s.load(std::sync::atomic::Ordering::SeqCst) {
                        on_ring();
                    }
                }
            })
            .ok()?;
        Some(Box::new(DoorbellGuard { doorbell, stop }))
    }
}

/// MMIO write fast path: ranges checked before the bus, handled without the bus/PCI locks.
#[derive(Default)]
struct FastMmio {
    entries: std::sync::RwLock<Vec<(u64, u64, u64, devices::irq::FastWriteHandler)>>,
    next_id: std::sync::atomic::AtomicU64,
}

impl FastMmio {
    /// Handles a write if a fast range covers it. The handler runs outside the table lock
    /// (it may take device locks that are held while ranges are (un)registered).
    fn write(&self, gpa: u64, data: &[u8]) -> bool {
        let hit = {
            let entries = self.entries.read().unwrap();
            entries.iter().find(|e| gpa >= e.0 && gpa < e.0 + e.1).map(|e| (gpa - e.0, e.3.clone()))
        };
        match hit {
            Some((offset, handler)) => {
                handler(offset, data);
                true
            }
            None => false,
        }
    }
}

struct FastMmioProvider(Arc<FastMmio>);

struct FastMmioGuard(Arc<FastMmio>, u64);

impl Drop for FastMmioGuard {
    fn drop(&mut self) {
        self.0.entries.write().unwrap().retain(|e| e.2 != self.1);
    }
}

impl devices::irq::MmioFastPath for FastMmioProvider {
    fn register_write(&self, gpa: u64, len: u64, handler: devices::irq::FastWriteHandler) -> Box<dyn Send> {
        let id = self.0.next_id.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.0.entries.write().unwrap().push((gpa, len, id, handler));
        Box::new(FastMmioGuard(self.0.clone(), id))
    }
}

pub struct DiskConfig {
    pub backend: Arc<dyn BlockBackend>,
    pub read_only: bool,
    pub bus: DiskBus,
}

/// How the guest sees a disk image.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DiskBus {
    /// virtio-blk: the fastest, for guests with the driver (Linux).
    #[default]
    Virtio,
    /// SATA disk on an AHCI controller: works everywhere, Windows included.
    Sata,
    /// DVD drive on the same controller; the backend is an ISO image.
    Cdrom,
}

/// Routes device interrupts: GSIs through the IOAPIC model, MSIs straight to the hypervisor.
struct IrqRouter {
    ioapic: Arc<Mutex<IoApic>>,
    deliver: devices::ioapic::Deliver,
}

impl InterruptSink for IrqRouter {
    fn msi(&self, address: u64, data: u32) {
        if let Some(m) = ApicMessage::from_msi(address, data) {
            (self.deliver)(m);
        }
    }
    fn set_gsi(&self, gsi: u32, level: bool) {
        self.ioapic.lock().unwrap().set_irq(gsi as usize, level);
    }
}

impl devices::mem::GuestMemoryAccess for GuestMemory {
    fn host_ptr(&self, gpa: u64, len: usize) -> Option<*mut u8> {
        GuestMemory::host_ptr(self, gpa, len)
    }
}

pub struct Machine<H: Hypervisor> {
    vm: Arc<H::Vm>,
    vcpus: Vec<<H::Vm as Vm>::Vcpu>,
    pio: Arc<Bus>,
    mmio: Arc<Bus>,
    fast_mmio: Arc<FastMmio>,
    control: Arc<VmControl>,
    serial_input: SerialInput,
    ps2: devices::i8042::Ps2Input,
    power_button: devices::pm::PowerButton,
    display: Option<Arc<dyn devices::display::Display>>,
    pointer: Option<devices::virtio::input::PointerInput>,
    pit: Arc<Mutex<devices::pit::Pit>>,
    /// Only in analysis machines.
    rtc: Option<Arc<Mutex<rtc::Rtc>>>,
    irq: Arc<dyn InterruptSink>,
    ioapic: Arc<Mutex<IoApic>>,
    _memory: Arc<GuestMemory>,
    /// Stops and joins the network worker when the machine is dropped.
    _net: Option<net::NetHandle>,
}

fn shared(d: impl devices::Device + 'static) -> SharedDevice {
    Arc::new(Mutex::new(d))
}

impl<H: Hypervisor> Machine<H> {
    pub fn new(hv: &H, cfg: MachineConfig) -> Result<Self> {
        Self::with_profile(hv, cfg, Profile::Standard)
    }

    /// The network of `Profile::Lab` has to be simulated, or none.
    ///
    /// `profile` is not a field of [`MachineConfig`], so that no ordinary VM can come across it.
    pub fn with_profile(hv: &H, mut cfg: MachineConfig, profile: Profile) -> Result<Self> {
        let lab = match &profile {
            Profile::Standard => None,
            Profile::Lab(identity) => Some(identity.as_ref()),
        };
        if let Some(identity) = lab {
            lab::check(identity, &cfg)?;
            // Without the enlightenments WHP also hides itself: no hypervisor bit, no leaves from 0x40000000 on.
            cfg.enlightenments = false;
            cfg.net = cfg.net.map(|n| lab::network(identity, n));
        }
        let dress = |f: Box<dyn devices::pci::PciFunction>| if lab.is_some() { lab::Relabeled::wrap(f) } else { f };
        if cfg.cpus == 0 || cfg.cpus > 64 {
            bail!("cpu count must be between 1 and 64");
        }
        if cfg.mem_bytes < 64 << 20 || cfg.mem_bytes % (2 << 20) != 0 {
            bail!("memory must be at least 64 MiB and a multiple of 2 MiB");
        }
        if cfg.firmware.is_empty() || cfg.firmware.len() > ROM_MAX {
            bail!("firmware image must be 1 byte..16 MiB, got {} bytes", cfg.firmware.len());
        }

        let resolution = cfg.resolution.unwrap_or(devices::edid::DEFAULT_RESOLUTION);
        if cfg.display {
            devices::edid::check_resolution(resolution.0, resolution.1, devices::bochs::VRAM_SIZE).map_err(anyhow::Error::msg)?;
        }

        let vm = Arc::new(hv.create_vm(&VmConfig { cpu_count: cfg.cpus, enlightenments: cfg.enlightenments, nested: cfg.setup.nested })?);
        let control = Arc::new(VmControl::new());

        // RAM: below the PCI hole, and the rest above 4 GiB.
        let mut memory = GuestMemory::default();
        let low = cfg.mem_bytes.min(LOW_RAM_LIMIT);
        let high = cfg.mem_bytes - low;
        let mut e820 = vec![(0, low, 1u32)];
        memory.add(0, HostRegion::new(low as usize)?);
        if high > 0 {
            memory.add(HIGH_RAM_BASE, HostRegion::new(high as usize)?);
            e820.push((HIGH_RAM_BASE, high, 1));
        }

        // ROM: padded at the front so the image ends exactly at 4 GiB.
        let rom_size = cfg.firmware.len().div_ceil(ROM_ALIGN) * ROM_ALIGN;
        let rom = HostRegion::new(rom_size)?;
        unsafe {
            std::ptr::copy_nonoverlapping(
                cfg.firmware.as_ptr(),
                rom.as_ptr().add(rom_size - cfg.firmware.len()),
                cfg.firmware.len(),
            );
        }
        let rom_gpa = HIGH_RAM_BASE - rom_size as u64;
        memory.add(rom_gpa, rom);

        for r in memory.regions() {
            let flags = if r.gpa == rom_gpa { MemFlags::ROM } else { MemFlags::RAM };
            unsafe { vm.map_memory(r.gpa, r.host.as_ptr(), r.host.size() as u64, flags) }
                .with_context(|| format!("mapping guest memory at {:#x}", r.gpa))?;
        }

        let memory = Arc::new(memory);

        // Interrupts.
        let vm_for_irq = Arc::downgrade(&vm);
        let deliver: devices::ioapic::Deliver = Arc::new(move |m: ApicMessage| {
            let irq = Interrupt {
                vector: m.vector,
                destination: m.destination,
                logical_destination: m.logical,
                lowest_priority: m.lowest_priority,
                level_triggered: m.level,
                asserted: true,
            };
            if let Some(Err(e)) = vm_for_irq.upgrade().map(|vm| vm.inject_interrupt(irq)) {
                log::error!("interrupt injection failed: {e}");
            }
        });
        let ioapic = Arc::new(Mutex::new(IoApic::new(deliver.clone())));
        let irq: Arc<dyn InterruptSink> = Arc::new(IrqRouter { ioapic: ioapic.clone(), deliver });

        // Devices.
        let mut pio = Bus::new();
        let mut mmio = Bus::new();
        let (mut serial, serial_input) = Serial::new(Box::new(output::AsyncWriter::new(cfg.serial_out)));
        let irq4 = irq.clone();
        serial.set_irq(Box::new(move |level| irq4.set_gsi(4, level)));
        let serial = Arc::new(Mutex::new(serial));
        // Weak: the notify closure lives inside the serial's own shared state, a strong reference would be a cycle
        // that keeps the whole VM (and its WHP partition) alive after the machine is dropped.
        let serial_for_input = Arc::downgrade(&serial);
        serial.lock().unwrap().set_input_notify(move || {
            if let Some(serial) = serial_for_input.upgrade() {
                serial.lock().unwrap().update_irq();
            }
        });
        if cfg.setup.serial {
            pio.insert(0x3F8, 8, serial);
        }
        let cmos = devices::cmos::Cmos::new(cfg.setup.clock_offset);
        let rtc = if lab.is_some() {
            let rtc = Arc::new(Mutex::new(rtc::Rtc::new(cmos)));
            pio.insert(0x70, 2, rtc.clone());
            Some(rtc)
        } else {
            pio.insert(0x70, 2, shared(cmos));
            None
        };
        if let Some(debugcon_out) = cfg.debugcon_out {
            pio.insert(0x402, 1, shared(devices::debug::DebugCon::new(Box::new(output::AsyncWriter::new(debugcon_out)))));
        }
        let sealed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let debug_exit = devices::debug::DebugExit::new(control.clone());
        pio.insert(0x501, 1, match lab {
            None => shared(debug_exit),
            Some(_) => shared(lab::FirmwareOnly { device: debug_exit, sealed: sealed.clone(), selector: false }),
        });
        let sci = irq.clone();
        let pm = devices::pm::AcpiPm::new(control.clone(), Box::new(move |level| sci.set_gsi(9, level)));
        let power_button = pm.power_button();
        pio.insert(PM_BASE as u64, 0x80, shared(pm));
        pio.insert(0xCF9, 1, shared(devices::pm::ResetPort::new(control.clone())));
        mmio.insert(IOAPIC_BASE, 0x1000, ioapic.clone());
        let pit = Arc::new(Mutex::new(devices::pit::Pit::new()));
        pio.insert(0x40, 4, pit.clone());
        pio.insert(0x61, 1, shared(devices::pit::PortB(pit.clone())));
        let (ps2, kbd_data, kbd_status) = {
            let (irq, control) = (irq.clone(), control.clone());
            devices::i8042::controller(
                Box::new(move |gsi, level| irq.set_gsi(gsi, level)),
                Box::new(move || control.request_stop(StopReason::Reset)),
            )
        };
        pio.insert(devices::i8042::DATA_PORT, 1, kbd_data);
        pio.insert(devices::i8042::STATUS_PORT, 1, kbd_status);

        let pci = Arc::new(Mutex::new(PciRoot::new()));
        let fast_mmio = Arc::new(FastMmio::default());
        let mem_access: Arc<dyn devices::mem::GuestMemoryAccess> = memory.clone();
        let (virtio, sata): (Vec<_>, Vec<_>) = cfg.disks.into_iter().enumerate().partition(|(_, d)| d.bus == DiskBus::Virtio);
        if sata.len() > devices::ahci::MAX_DRIVES {
            bail!("at most {} SATA disks and DVDs", devices::ahci::MAX_DRIVES);
        }
        // Guests that need SATA (Windows) come without virtio drivers: they get an Intel NIC and a USB pointer too.
        let no_virtio = !sata.is_empty() || lab.is_some();
        if !sata.is_empty() {
            let drives = sata
                .into_iter()
                .map(|(i, d)| devices::ahci::Drive {
                    kind: match d.bus {
                        DiskBus::Cdrom => devices::ahci::DriveKind::Cdrom,
                        _ => devices::ahci::DriveKind::Disk { read_only: d.read_only },
                    },
                    backend: d.backend,
                    serial: lab.map_or_else(|| format!("sharpnessvm-disk{i}"), |id| lab::disk_serial(id, i)),
                })
                .collect();
            pci.lock().unwrap().add(dress(Box::new(
                devices::ahci::Ahci::new(drives, mem_access.clone(), irq.clone())
                    .with_fast_mmio(Arc::new(FastMmioProvider(fast_mmio.clone()))),
            )));
        }
        for (i, d) in virtio {
            let blk = VirtioBlk::new(d.backend, d.read_only, &format!("sharpnessvm-disk{i}")).with_queues(cfg.cpus as u16);
            let mut dev = VirtioPci::new(blk, mem_access.clone(), irq.clone())
                .with_fast_mmio(Arc::new(FastMmioProvider(fast_mmio.clone())));
            if cfg.doorbells {
                dev = dev.with_doorbells(Arc::new(HvDoorbells(Arc::downgrade(&vm))));
            }
            pci.lock().unwrap().add(Box::new(VirtioHandle::new(dev)));
        }
        let net_handle = match cfg.net {
            Some(net_cfg) => {
                let mac = net_cfg.mac;
                let (function, handle): (Box<dyn devices::pci::PciFunction>, _) = if no_virtio {
                    let (f, h) = net::attach_e1000e(mac, net_cfg, mem_access.clone(), irq.clone())
                        .context("starting user-mode networking")?;
                    (Box::new(f), h)
                } else {
                    let (f, h) = net::attach(mac, net_cfg, mem_access.clone(), irq.clone())
                        .context("starting user-mode networking")?;
                    (Box::new(f), h)
                };
                pci.lock().unwrap().add(dress(function));
                Some(handle)
            }
            None => None,
        };
        let display = if cfg.display && cfg.gpu {
            let gpu_cfg = gpu::GpuConfig { resolution, accelerate: true };
            let mapper = Arc::new(VmMapper(Arc::downgrade(&vm)));
            let fast = Arc::new(FastMmioProvider(fast_mmio.clone()));
            let (function, display) = gpu::attach(gpu_cfg, mem_access.clone(), irq.clone(), mapper, fast);
            pci.lock().unwrap().add(function);
            Some(display)
        } else if cfg.display {
            let (function, display) = devices::bochs::BochsDisplay::with_preferred(Arc::new(VmMapper(Arc::downgrade(&vm))), resolution);
            pci.lock().unwrap().add(dress(Box::new(function)));
            Some(display)
        } else {
            None
        };
        if let Some(target) = &cfg.sound {
            // A PC without speakers, or a file that cannot be written, must not keep the VM from starting.
            let out = sound::open(target).or_else(|e| {
                log::warn!("the VM starts without sound: {e}");
                sound::open(&SoundTarget::Silent)
            })?;
            let mut pci = pci.lock().unwrap();
            let gsi = devices::pci::intx_gsi(pci.next_slot());
            pci.add(dress(Box::new(sound::Hda::new(mem_access.clone(), irq.clone(), gsi, out)?)));
        }
        // The absolute pointer only makes sense with a screen to point at.
        let pointer = if cfg.display {
            let (function, pointer): (Box<dyn devices::pci::PciFunction>, _) = if no_virtio {
                let (f, p) = devices::xhci::tablet(mem_access.clone(), irq.clone());
                (Box::new(f), p.into())
            } else {
                let (f, p) = devices::virtio::input::tablet(mem_access.clone(), irq.clone());
                (Box::new(f), p)
            };
            pci.lock().unwrap().add(dress(function));
            Some(pointer)
        } else {
            None
        };
        // 0xCF8 is a dword register but 0xCF9 is the reset port: claim 0xCF8 alone and 0xCFC..0xCFF.
        pio.insert(0xCF8, 1, shared(PciConfigIo(pci.clone())));
        pio.insert(0xCFC, 4, Arc::new(Mutex::new(PciConfigIoData(pci.clone()))));
        mmio.insert(ECAM_BASE, 0x1000_0000, shared(PciEcam(pci.clone())));
        mmio.insert(MMIO32_BASE, MMIO32_END - MMIO32_BASE, shared(PciMmioWindow { root: pci.clone(), base: MMIO32_BASE }));
        mmio.insert(MMIO64_BASE, MMIO64_SIZE, shared(PciMmioWindow { root: pci, base: MMIO64_BASE }));

        let mut fw_cfg = devices::fw_cfg::FwCfg::new(cfg.cpus as u16);
        fw_cfg.add_file("etc/e820", devices::fw_cfg::e820(&e820));
        fw_cfg.add_file("opt/sharpnessvm/platform", platform_blob(cfg.cpus));
        if cfg.display {
            let mut r = resolution.0.to_le_bytes().to_vec();
            r.extend(resolution.1.to_le_bytes());
            fw_cfg.add_file("opt/sharpnessvm/resolution", r);
        }
        if let Some(t) = cfg.boot_timeout_ms {
            fw_cfg.add_file("opt/sharpnessvm/boot-timeout", t.to_le_bytes().to_vec());
        }
        if let Some((text, on_write)) = cfg.setup.channel {
            fw_cfg.add_file("opt/sharpnessvm/setup", text.into_bytes());
            fw_cfg.add_inbox("opt/sharpnessvm/setup-save", 32 << 10, on_write);
        }
        if let Some(identity) = lab {
            fw_cfg.add_file(fwcore::identity::FILE, identity.encode().into_bytes());
        }
        pio.insert(0x510, 2, match lab {
            None => shared(fw_cfg),
            Some(_) => shared(lab::FirmwareOnly { device: fw_cfg, sealed, selector: true }),
        });

        let vcpus = (0..cfg.cpus).map(|i| vm.create_vcpu(i)).collect::<hv::Result<Vec<_>>>()?;
        let kickers: Vec<_> = vcpus.iter().map(|v| v.kicker()).collect();
        control.set_on_stop(move || kickers.iter().for_each(|k| k.kick()));
        {
            // A paused guest should not see the pause as lost time.
            let vm = Arc::downgrade(&vm);
            control.set_on_pause(move |paused| {
                if let Some(Err(e)) = vm.upgrade().map(|vm| vm.set_time_frozen(paused)) {
                    log::warn!("could not {} the guest clock: {e}", if paused { "freeze" } else { "restart" });
                }
            });
        }

        Ok(Self {
            vm,
            vcpus,
            pio: Arc::new(pio),
            mmio: Arc::new(mmio),
            fast_mmio,
            control,
            serial_input,
            ps2,
            power_button,
            display,
            pointer,
            pit,
            rtc,
            irq,
            ioapic,
            _memory: memory,
            _net: net_handle,
        })
    }

    pub fn serial_input(&self) -> SerialInput {
        self.serial_input.clone()
    }

    pub fn power_button(&self) -> devices::pm::PowerButton {
        self.power_button.clone()
    }

    /// Host side of the PS/2 keyboard and mouse.
    pub fn ps2_input(&self) -> devices::i8042::Ps2Input {
        self.ps2.clone()
    }

    /// Host side of the virtio absolute pointer (present with the display).
    pub fn pointer_input(&self) -> Option<devices::virtio::input::PointerInput> {
        self.pointer.clone()
    }

    /// The screen, unless the machine was built without a display.
    pub fn display(&self) -> Option<Arc<dyn devices::display::Display>> {
        self.display.clone()
    }

    pub fn control(&self) -> Arc<VmControl> {
        self.control.clone()
    }

    pub fn vm(&self) -> &Arc<H::Vm> {
        &self.vm
    }

    /// Runs every vCPU on its own thread until the VM stops.
    pub fn run(self) -> StopReason {
        let pit_changed = self.pit.lock().unwrap().changed();
        let timer = {
            let (pit, irq, control, changed) = (self.pit.clone(), self.irq.clone(), self.control.clone(), pit_changed.clone());
            thread::Builder::new().name("pit".into()).spawn(move || pit_loop(&pit, changed, irq.as_ref(), &control)).expect("spawn pit thread")
        };
        let rtc_changed = self.rtc.as_ref().map(|r| r.lock().unwrap().changed());
        let rtc_timer = self.rtc.clone().map(|rtc| {
            let (irq, control) = (self.irq.clone(), self.control.clone());
            thread::Builder::new().name("rtc".into()).spawn(move || rtc_loop(&rtc, irq.as_ref(), &control)).expect("spawn rtc thread")
        });
        if let Some(every) = guestdbg::interval() {
            let (kickers, control): (Vec<_>, _) = (self.vcpus.iter().map(|v| v.kicker()).collect(), self.control.clone());
            thread::spawn(move || {
                while !control.is_stopped() {
                    thread::sleep(every);
                    kickers.iter().for_each(|k| k.kick());
                }
            });
        }
        let handles: Vec<_> = self
            .vcpus
            .into_iter()
            .enumerate()
            .map(|(i, vcpu)| {
                let (pio, mmio, fast, control) = (self.pio.clone(), self.mmio.clone(), self.fast_mmio.clone(), self.control.clone());
                let ioapic = self.ioapic.clone();
                let debug_memory = guestdbg::interval().map(|_| self._memory.clone());
                // counted before the thread starts, so a pause right away waits for it too
                control.vcpu_started();
                thread::Builder::new()
                    .name(format!("vcpu{i}"))
                    .spawn(move || {
                        placement::place_vcpu_thread(i);
                        // Without the stop, a bug in a device would leave the other vCPUs and the timer running forever.
                        let run = || vcpu_loop(i, vcpu, &pio, &mmio, &fast, &ioapic, &control, debug_memory.as_deref());
                        let result = catch_unwind(AssertUnwindSafe(run)).unwrap_or_else(|p| Err(anyhow!("internal error: {}", panic_text(&*p))));
                        if let Err(e) = result {
                            control.request_stop(StopReason::Error(format!("vcpu{i}: {e:#}")));
                        }
                        control.vcpu_exited();
                    })
                    .expect("spawn vcpu thread")
            })
            .collect();
        for h in handles {
            let _ = h.join();
        }
        {
            let _pit = self.pit.lock().unwrap();
            pit_changed.notify_all();
        }
        let _ = timer.join();
        if let (Some(rtc), Some(changed), Some(timer)) = (&self.rtc, rtc_changed, rtc_timer) {
            {
                let _rtc = rtc.lock().unwrap();
                changed.notify_all();
            }
            let _ = timer.join();
        }
        self.control.stop_reason().unwrap_or(StopReason::Error("vCPUs exited without a stop reason".into()))
    }
}

fn panic_text(payload: &(dyn std::any::Any + Send)) -> &str {
    let text = payload.downcast_ref::<String>().map(String::as_str);
    text.or_else(|| payload.downcast_ref::<&str>().copied()).unwrap_or("panic")
}

/// Per-vCPU exit counters, printed at the end when `SHARPNESSVM_STATS` is set.
#[derive(Default)]
struct ExitStats {
    by_kind: std::collections::BTreeMap<String, (u64, std::time::Duration)>,
}

impl ExitStats {
    fn key(exit: &Exit) -> String {
        match exit {
            Exit::IoOut { port, .. } => format!("out {port:#06x}"),
            Exit::IoIn { port, .. } => format!("in  {port:#06x}"),
            Exit::MmioWrite { gpa, .. } => format!("mmio-w {:#x}", gpa & !0xFFF),
            Exit::MmioRead { gpa, .. } => format!("mmio-r {:#x}", gpa & !0xFFF),
            Exit::Eoi { .. } => "eoi".into(),
            Exit::Halt => "halt".into(),
            Exit::Canceled => "canceled".into(),
            Exit::Shutdown(_) => "shutdown".into(),
        }
    }

    fn print(&self, index: usize, total: std::time::Duration) {
        let mut v: Vec<_> = self.by_kind.iter().collect();
        v.sort_by_key(|a| std::cmp::Reverse(a.1.0));
        let n: u64 = v.iter().map(|x| x.1.0).sum();
        eprintln!("[stats] vcpu{index}: {n} exits in {:.2?} ({:.0}/s)", total, n as f64 / total.as_secs_f64());
        for (k, (c, t)) in v.iter().take(15) {
            eprintln!("[stats]   {k:<24} {c:>10}  avg handling {:>8.2?}", *t / (*c).max(1) as u32);
        }
    }
}

fn vcpu_loop<V: Vcpu>(index: usize, mut vcpu: V, pio: &Bus, mmio: &Bus, fast: &FastMmio, ioapic: &Mutex<IoApic>, control: &VmControl, debug_memory: Option<&GuestMemory>) -> Result<()> {
    let mut buf = [0u8; 8];
    let stats_on = std::env::var_os("SHARPNESSVM_STATS").is_some();
    let mut stats = ExitStats::default();
    let started = std::time::Instant::now();
    let result = (|| -> Result<()> {
    loop {
        if control.attention() {
            if control.is_stopped() {
                break;
            }
            control.park_if_paused();
            if control.is_stopped() {
                break;
            }
        }
        let exit = vcpu.run().with_context(|| format!("vcpu{index} run"))?;
        let t0 = stats_on.then(std::time::Instant::now);
        let key = stats_on.then(|| ExitStats::key(&exit));
        match exit {
            Exit::IoOut { port, size, data } => {
                let n = size as usize;
                if !pio.write(port as u64, &(data as u64).to_le_bytes()[..n]) {
                    log::trace!("unclaimed out {port:#x} <- {data:#x}");
                }
            }
            Exit::IoIn { port, size } => {
                let n = size as usize;
                if !pio.read(port as u64, &mut buf[..n]) {
                    log::trace!("unclaimed in {port:#x}");
                }
                vcpu.complete_read(devices::bus::to_u64(&buf[..n]))?;
            }
            Exit::MmioWrite { gpa, size, data } => {
                let bytes = &data.to_le_bytes()[..size as usize];
                if !fast.write(gpa, bytes) && !mmio.write(gpa, bytes) {
                    log::debug!("unclaimed MMIO write {gpa:#x} <- {data:#x}");
                }
            }
            Exit::MmioRead { gpa, size } => {
                let n = size as usize;
                if !mmio.read(gpa, &mut buf[..n]) {
                    log::debug!("unclaimed MMIO read {gpa:#x}");
                }
                vcpu.complete_read(devices::bus::to_u64(&buf[..n]))?;
            }
            Exit::Eoi { vector } => ioapic.lock().unwrap().eoi(vector),
            Exit::Halt => thread::yield_now(),
            Exit::Canceled => {
                if let (Some(mem), Ok(regs)) = (debug_memory, vcpu.regs()) {
                    guestdbg::dump(index, &regs, mem);
                }
            }
            Exit::Shutdown(msg) => {
                let regs = vcpu.regs().map(|r| format!("{r:#x?}")).unwrap_or_default();
                control.request_stop(StopReason::Error(format!("vcpu{index}: {msg}\n{regs}")));
            }
        }
        if let (Some(t0), Some(key)) = (t0, key) {
            let e = stats.by_kind.entry(key).or_default();
            e.0 += 1;
            e.1 += t0.elapsed();
        }
    }
    Ok(())
    })();
    if stats_on {
        stats.print(index, started.elapsed());
    }
    result
}

/// Raises IRQ 0 (GSI 2, per the MADT override) whenever PIT channel 0 expires.
fn pit_loop(
    pit: &Mutex<devices::pit::Pit>,
    changed: Arc<std::sync::Condvar>,
    irq: &dyn InterruptSink,
    control: &VmControl,
) {
    use std::time::{Duration, Instant};
    // 1 ms scheduler granularity so periodic PIT interrupts are not 15.6 ms apart.
    #[cfg(windows)]
    unsafe {
        windows::Win32::Media::timeBeginPeriod(1)
    };
    loop {
        if control.wait_while_paused(Duration::from_millis(100)) {
            continue;
        }
        let mut p = pit.lock().unwrap();
        if control.is_stopped() {
            break;
        }
        let fire = p.tick(Instant::now());
        if fire {
            drop(p);
            irq.set_gsi(2, true);
            irq.set_gsi(2, false);
            continue;
        }
        match p.next_irq_deadline() {
            Some(deadline) => {
                let wait = deadline.saturating_duration_since(Instant::now());
                drop(changed.wait_timeout(p, wait).unwrap());
            }
            None => {
                drop(changed.wait(p).unwrap());
            }
        }
    }
    #[cfg(windows)]
    unsafe {
        windows::Win32::Media::timeEndPeriod(1)
    };
}

/// Raises the clock chip's IRQ 8 (GSI 8). The PIT's thread already asked for 1 ms sleeps.
fn rtc_loop(rtc: &Mutex<rtc::Rtc>, irq: &dyn InterruptSink, control: &VmControl) {
    use std::time::{Duration, Instant};
    let changed = rtc.lock().unwrap().changed();
    loop {
        if control.wait_while_paused(Duration::from_millis(100)) {
            continue;
        }
        let mut r = rtc.lock().unwrap();
        if control.is_stopped() {
            break;
        }
        if r.tick(Instant::now()) {
            drop(r);
            irq.set_gsi(8, true);
            irq.set_gsi(8, false);
            continue;
        }
        match r.next_irq_deadline() {
            Some(deadline) => drop(changed.wait_timeout(r, deadline.saturating_duration_since(Instant::now())).unwrap()),
            None => drop(changed.wait(r).unwrap()),
        }
    }
}

/// `opt/sharpnessvm/platform` v1, see `docs/platform.md`.
fn platform_blob(cpus: u32) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend(1u32.to_le_bytes());
    v.extend(cpus.to_le_bytes());
    for x in [ECAM_BASE, MMIO32_BASE, MMIO32_END - MMIO32_BASE, MMIO64_BASE, MMIO64_SIZE, IOAPIC_BASE, LAPIC_BASE] {
        v.extend(x.to_le_bytes());
    }
    v.extend(PM_BASE.to_le_bytes());
    v
}

/// The data half of config mechanism #1, registered separately because 0xCF9 sits
/// between the address register (0xCF8, a dword) and the data port.
struct PciConfigIoData(devices::pci::SharedPci);

impl devices::Device for PciConfigIoData {
    fn read(&mut self, offset: u64, data: &mut [u8]) {
        PciConfigIo(self.0.clone()).read(4 + offset, data)
    }
    fn write(&mut self, offset: u64, data: &[u8]) {
        PciConfigIo(self.0.clone()).write(4 + offset, data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct BrokenHv;
    struct BrokenVm;
    struct BrokenVcpu(u32);

    impl Hypervisor for BrokenHv {
        type Vm = BrokenVm;
        fn create_vm(&self, _: &VmConfig) -> hv::Result<BrokenVm> {
            Ok(BrokenVm)
        }
    }

    impl Vm for BrokenVm {
        type Vcpu = BrokenVcpu;
        unsafe fn map_memory(&self, _: u64, _: *mut u8, _: u64, _: MemFlags) -> hv::Result<()> {
            Ok(())
        }
        fn unmap_memory(&self, _: u64, _: u64) -> hv::Result<()> {
            Ok(())
        }
        fn create_vcpu(&self, index: u32) -> hv::Result<BrokenVcpu> {
            Ok(BrokenVcpu(index))
        }
        fn inject_interrupt(&self, _: Interrupt) -> hv::Result<()> {
            Ok(())
        }
        fn register_doorbell(&self, _: u64, _: u32) -> hv::Result<Arc<dyn hv::Doorbell>> {
            Err(hv::Error::Unsupported("doorbell".into()))
        }
    }

    impl Vcpu for BrokenVcpu {
        fn run(&mut self) -> hv::Result<Exit> {
            assert!(self.0 != 1, "broken on purpose");
            Ok(Exit::Halt)
        }
        fn complete_read(&mut self, _: u64) -> hv::Result<()> {
            Ok(())
        }
        fn regs(&self) -> hv::Result<hv::Regs> {
            Ok(hv::Regs::default())
        }
        fn kicker(&self) -> hv::VcpuKicker {
            hv::VcpuKicker::new(|| {})
        }
    }

    fn config() -> MachineConfig {
        MachineConfig {
            mem_bytes: 64 << 20,
            cpus: 2,
            firmware: vec![0; 16],
            serial_out: Box::new(std::io::sink()),
            debugcon_out: None,
            boot_timeout_ms: None,
            disks: Vec::new(),
            doorbells: false,
            enlightenments: false,
            net: None,
            display: false,
            resolution: None,
            gpu: false,
            sound: None,
            setup: Default::default(),
        }
    }

    /// Remembers what the machine asked of the hypervisor.
    #[derive(Default)]
    struct Spy(Mutex<Option<VmConfig>>);

    impl Hypervisor for Spy {
        type Vm = BrokenVm;
        fn create_vm(&self, c: &VmConfig) -> hv::Result<BrokenVm> {
            *self.0.lock().unwrap() = Some(c.clone());
            Ok(BrokenVm)
        }
    }

    /// The files of fw_cfg: name and contents.
    fn firmware_files(pio: &Bus) -> Vec<(String, Vec<u8>)> {
        let read = |select: u16, n: usize| -> Vec<u8> {
            pio.write(0x510, &select.to_le_bytes());
            (0..n).map(|_| { let mut b = [0]; pio.read(0x511, &mut b); b[0] }).collect()
        };
        let count = u32::from_be_bytes(read(0x19, 4).try_into().unwrap()) as usize;
        let dir = read(0x19, 4 + 64 * count);
        dir[4..]
            .chunks(64)
            .map(|e| {
                let size = u32::from_be_bytes(e[..4].try_into().unwrap()) as usize;
                let name = String::from_utf8(e[8..].iter().copied().take_while(|b| *b != 0).collect()).unwrap();
                (name, read(u16::from_be_bytes([e[4], e[5]]), size))
            })
            .collect()
    }

    /// Vendor and device, and those of the subsystem, of every function.
    fn pci_ids(pio: &Bus) -> Vec<[u32; 2]> {
        let read = |slot: u32, reg: u32| {
            pio.write(0xCF8, &(0x8000_0000 | slot << 11 | reg).to_le_bytes());
            let mut b = [0; 4];
            pio.read(0xCFC, &mut b);
            u32::from_le_bytes(b)
        };
        (0..32).map(|s| [read(s, 0), read(s, 0x2C)]).filter(|i| i[0] != u32::MAX).collect()
    }

    struct NoDisk;
    impl BlockBackend for NoDisk {
        fn len(&self) -> u64 {
            128 << 30
        }
        fn read_at(&self, _: u64, buf: &mut [u8]) -> std::io::Result<()> {
            buf.fill(0);
            Ok(())
        }
        fn write_at(&self, _: u64, _: &[u8]) -> std::io::Result<()> {
            Ok(())
        }
        fn flush(&self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn windows() -> MachineConfig {
        let disk = DiskConfig { backend: Arc::new(NoDisk), read_only: false, bus: DiskBus::Sata };
        MachineConfig { disks: vec![disk], enlightenments: true, display: true, sound: Some(SoundTarget::Silent), ..config() }
    }

    /// Everything the profile touches, as an ordinary VM has always had it.
    #[test]
    fn ordinary_machines_stay_as_they_are() {
        assert!(matches!(Profile::default(), Profile::Standard));
        let hv = Spy::default();
        let machine = Machine::new(&hv, windows()).unwrap();
        let asked = hv.0.lock().unwrap().take().unwrap();
        assert_eq!((asked.cpu_count, asked.enlightenments, asked.nested), (2, true, false));
        let before = firmware_files(&machine.pio);
        let e820 = devices::fw_cfg::e820(&[(0, 64 << 20, 1)]);
        let screen = [1024u32.to_le_bytes(), 768u32.to_le_bytes()].concat();
        let expected = [("etc/e820", e820), ("opt/sharpnessvm/platform", platform_blob(2)), ("opt/sharpnessvm/resolution", screen)];
        assert_eq!(before, expected.map(|(n, d)| (n.to_string(), d)));
        let ids = [[0x0008_1B36, 0x1100_1AF4], [0x2922_8086, 0x1100_1AF4], [0x1111_1234, 0x1100_1AF4], [0x2668_8086, 0x1100_1AF4], [0x000D_1B36, 0x1100_1AF4]];
        assert_eq!(pci_ids(&machine.pio), ids);
        // The selector that seals the analysis machines means nothing here.
        machine.pio.write(0x510, &fwcore::identity::SEAL.to_le_bytes());
        assert_eq!(firmware_files(&machine.pio), before);
    }

    #[test]
    fn analysis_machines_look_like_a_pc() {
        let hv = Spy::default();
        let id = lab::identity(1);
        let machine = Machine::with_profile(&hv, windows(), Profile::Lab(Box::new(id.clone()))).unwrap();
        assert!(!hv.0.lock().unwrap().take().unwrap().enlightenments);
        let files = firmware_files(&machine.pio);
        assert_eq!(files.last().unwrap(), &(fwcore::identity::FILE.to_string(), id.encode().into_bytes()));
        // The host bridge belongs to `devices`.
        let ids = pci_ids(&machine.pio);
        assert_eq!(ids[1..], [[0x2922_8086; 2], [0x1C82_10DE; 2], [0x2668_8086; 2], [0x1242_1B21; 2]]);
        // Once the firmware is done, its ports are as empty as in a PC.
        machine.pio.write(0x510, &fwcore::identity::SEAL.to_le_bytes());
        machine.pio.write(0x510, &0u16.to_le_bytes());
        machine.pio.write(0x501, &[1]);
        for port in [0x501, 0x510, 0x511] {
            let mut b = [0];
            machine.pio.read(port, &mut b);
            assert_eq!(b, [0xFF], "{port:#x}");
        }
        assert!(!machine.control.is_stopped());
    }

    #[test]
    fn analysis_machines_never_reach_the_internet() {
        let refused = |cfg| {
            let hv = Spy::default();
            let e = Machine::with_profile(&hv, cfg, Profile::Lab(Box::new(lab::identity(1)))).err().expect("must be refused");
            assert!(hv.0.lock().unwrap().is_none(), "refused before there is a VM");
            e.to_string()
        };
        for (host_access, lan_access) in [(true, true), (false, false)] {
            let net = UserNetConfig { host_access, lan_access, ..Default::default() };
            assert!(refused(MachineConfig { net: Some(net), ..windows() }).contains("internet"));
        }
        // With a simulated one it starts, and has the card.
        let net = UserNetConfig { simulated: true, ..Default::default() };
        let cfg = MachineConfig { net: Some(net), ..windows() };
        let machine = Machine::with_profile(&Spy::default(), cfg, Profile::Lab(Box::new(lab::identity(1)))).unwrap();
        assert!(pci_ids(&machine.pio).contains(&[0x10D3_8086; 2]));
        assert!(refused(MachineConfig { gpu: true, ..windows() }).contains("virtio"));
        let mut cfg = windows();
        cfg.disks[0].bus = DiskBus::Virtio;
        assert!(refused(cfg).contains("SATA"));
        assert_eq!(lab::weak_points(&windows()).len(), 3, "processors, memory and screen; the disk is fine");
    }

    #[test]
    fn a_panic_on_one_vcpu_stops_the_machine() {
        let machine = Machine::new(&BrokenHv, config()).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        thread::spawn(move || tx.send(machine.run()));
        let reason = rx.recv_timeout(std::time::Duration::from_secs(10)).expect("the machine hangs");
        assert_eq!(reason, StopReason::Error("vcpu1: internal error: broken on purpose".into()));
    }
}
