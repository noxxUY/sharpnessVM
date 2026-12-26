//! Hypervisor abstraction for SharpnessVM.
//!
//! The VMM only talks to the [`Hypervisor`], [`Vm`] and [`Vcpu`] traits. [`Native`] is the backend of the system
//! this was built for: Windows Hypervisor Platform (`whp`) or Linux KVM (`kvm`).
//!
//! Exits follow a KVM-like protocol: [`Vcpu::run`] returns an [`Exit`]; for exits that
//! need a value back (port reads, MMIO reads) the VMM calls [`Vcpu::complete_read`]
//! before the next `run`. Instruction decoding and RIP advancement are the backend's job.

#[cfg(target_os = "linux")]
pub mod kvm;
#[cfg(windows)]
pub mod whp;

#[cfg(windows)]
mod mmio;

#[cfg(target_os = "linux")]
pub use kvm::Kvm as Native;
#[cfg(windows)]
pub use whp::Whp as Native;

#[cfg(windows)]
type OsError = windows::core::Error;
#[cfg(not(windows))]
type OsError = std::io::Error;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("hypervisor not available: {0}")]
    Unavailable(String),
    #[error("{op} failed: {source}")]
    Api {
        op: &'static str,
        #[source]
        source: OsError,
    },
    #[error("unsupported guest operation: {0}")]
    Unsupported(String),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Permissions for a guest-physical mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemFlags {
    pub read: bool,
    pub write: bool,
    pub exec: bool,
}

impl MemFlags {
    pub const RAM: MemFlags = MemFlags { read: true, write: true, exec: true };
    pub const ROM: MemFlags = MemFlags { read: true, write: false, exec: true };
}

/// Partition-wide configuration.
#[derive(Debug, Clone)]
pub struct VmConfig {
    pub cpu_count: u32,
    /// Expose paravirtual timekeeping/interrupt interfaces to the guest (the
    /// Hyper-V enlightenments: reference TSC page, synthetic timers, APIC MSRs). Without them the guest is not told that
    /// it is virtual.
    pub enlightenments: bool,
    /// Let the guest run virtual machines of its own (WSL2, Docker), with the processor's SVM or VT-x. An error if this PC cannot.
    pub nested: bool,
}

/// An interrupt to inject into the guest's local APIC(s), as produced by the IOAPIC or an MSI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interrupt {
    pub vector: u8,
    /// APIC ID (physical mode) or logical destination mask (logical mode).
    pub destination: u32,
    pub logical_destination: bool,
    /// Delivered to one of the destinations, instead of all.
    pub lowest_priority: bool,
    pub level_triggered: bool,
    /// Only meaningful for level-triggered interrupts: assert (true) or deassert.
    pub asserted: bool,
}

/// Why `Vcpu::run` returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Exit {
    /// `out` to an I/O port. RIP has already been advanced.
    IoOut { port: u16, size: u8, data: u32 },
    /// `in` from an I/O port. Call [`Vcpu::complete_read`] with the value.
    IoIn { port: u16, size: u8 },
    /// Write to an unmapped guest-physical address (device MMIO). RIP already advanced.
    MmioWrite { gpa: u64, size: u8, data: u64 },
    /// Read from an unmapped guest-physical address. Call [`Vcpu::complete_read`].
    MmioRead { gpa: u64, size: u8 },
    /// The guest finished handling the level-triggered interrupt with this vector.
    Eoi { vector: u8 },
    /// The guest executed HLT with interrupts disabled or nothing pending.
    Halt,
    /// Run was cancelled from another thread ([`VcpuKicker::kick`]).
    Canceled,
    /// The guest is dead (triple fault, invalid state...).
    Shutdown(String),
}

/// General-purpose register snapshot, mostly for diagnostics.
#[derive(Debug, Clone, Copy, Default)]
pub struct Regs {
    pub rax: u64,
    pub rbx: u64,
    pub rcx: u64,
    pub rdx: u64,
    pub rsi: u64,
    pub rdi: u64,
    pub rsp: u64,
    pub rbp: u64,
    pub r8: u64,
    pub r9: u64,
    pub r10: u64,
    pub r11: u64,
    pub r12: u64,
    pub r13: u64,
    pub r14: u64,
    pub r15: u64,
    pub rip: u64,
    pub rflags: u64,
    pub cr0: u64,
    pub cr3: u64,
    pub cr4: u64,
    pub efer: u64,
    pub cs_selector: u16,
    pub cs_base: u64,
}

pub trait Hypervisor {
    type Vm: Vm;
    /// Fails with [`Error::Unavailable`] if the platform cannot run VMs.
    fn create_vm(&self, config: &VmConfig) -> Result<Self::Vm>;
}

pub trait Vm: Send + Sync + 'static {
    type Vcpu: Vcpu;

    /// Maps `size` bytes of host memory at `host` into the guest at `gpa`.
    ///
    /// # Safety
    /// `host..host+size` must stay valid and page-aligned for the life of the VM.
    unsafe fn map_memory(&self, gpa: u64, host: *mut u8, size: u64, flags: MemFlags) -> Result<()>;

    /// Removes a mapping created by [`Vm::map_memory`] (the same `gpa`/`size`). Guest accesses
    /// to the range become MMIO exits again. Used when the OS moves or disables a PCI BAR.
    fn unmap_memory(&self, gpa: u64, size: u64) -> Result<()>;

    /// Stops (`true`) or restarts the guest's clocks (TSC, timers) while the vCPUs are paused, so the
    /// guest does not see the pause as a jump in time. Backends without this keep the clock running.
    fn set_time_frozen(&self, _frozen: bool) -> Result<()> {
        Ok(())
    }

    fn create_vcpu(&self, index: u32) -> Result<Self::Vcpu>;

    fn inject_interrupt(&self, irq: Interrupt) -> Result<()>;

    /// Arms a doorbell: guest writes of `len` bytes to `gpa` no longer cause an MMIO exit;
    /// instead the returned [`Doorbell`] is signaled and a host thread can react.
    fn register_doorbell(&self, gpa: u64, len: u32) -> Result<std::sync::Arc<dyn Doorbell>>;
}

/// A host-waitable signal fired by guest writes to a registered address.
/// Unregistered by [`Doorbell::unregister`] or when the last reference is dropped.
pub trait Doorbell: Send + Sync {
    /// Stops intercepting writes (idempotent); guest writes become MMIO exits again.
    fn unregister(&self);
    /// Waits up to `timeout_ms` (u32::MAX = forever); true if the doorbell rang.
    fn wait(&self, timeout_ms: u32) -> bool;
    /// Wakes a waiter without a guest write (used to shut worker threads down).
    fn wake(&self);
}

pub trait Vcpu: Send {
    fn run(&mut self) -> Result<Exit>;
    /// Supplies the value for the last `IoIn` / `MmioRead` exit.
    fn complete_read(&mut self, value: u64) -> Result<()>;
    fn regs(&self) -> Result<Regs>;
    /// A handle another thread can use to interrupt `run`.
    fn kicker(&self) -> VcpuKicker;
}

/// Cross-thread handle that makes a running vCPU return [`Exit::Canceled`].
#[derive(Clone)]
pub struct VcpuKicker(std::sync::Arc<dyn Fn() + Send + Sync>);

impl VcpuKicker {
    pub fn new(f: impl Fn() + Send + Sync + 'static) -> Self {
        Self(std::sync::Arc::new(f))
    }
    pub fn kick(&self) {
        (self.0)()
    }
}
