//! Linux KVM backend.
//!
//! The local APICs live in the kernel and the IOAPIC in the VMM, as with WHP (KVM calls this a split irqchip): interrupts
//! are injected as MSIs, and the end of the level-triggered ones comes back as [`Exit::Eoi`].

use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, Once};

use kvm_bindings::*;
use kvm_ioctls::{Cap, Kvm as Device, VcpuFd, VmFd};
use libc::{c_int, c_void, eventfd};

use crate::{Doorbell, Error, Exit, Hypervisor, Interrupt, MemFlags, Regs, Result, Vcpu, VcpuKicker, Vm, VmConfig};

/// Inputs of the IOAPIC, which is as many level-triggered vectors as KVM can watch for us.
const IOAPIC_PINS: usize = 24;
/// Pages KVM needs for itself on Intel, in a hole of the guest's address space below the ROM.
const IDENTITY_MAP: u64 = 0xFEFF_C000;
const TSS: usize = 0xFEFF_D000;
/// First of the CPUID leaves with which a hypervisor describes itself.
const HYPERVISOR_LEAF: u32 = 0x4000_0000;
/// Where KVM's own go when Hyper-V's take the first place, which is the only one Windows looks at.
const KVM_LEAF: u32 = 0x4000_0100;
/// Of Hyper-V's features, what Windows and Linux use here: reference counter and TSC page, synthetic interrupts and
/// timers, APIC registers, hypercalls, processor index and frequencies.
const HV_FEATURES: u32 = 1 << 1 | 1 << 2 | 1 << 3 | 1 << 4 | 1 << 5 | 1 << 6 | 1 << 9 | 1 << 11;
/// Posting messages and signaling events, which come with the synthetic interrupts.
const HV_PRIVILEGES: u32 = 1 << 4 | 1 << 5;
/// Fast hypercalls with XMM registers, frequency registers and timers that interrupt directly.
const HV_FEATURES_EDX: u32 = 1 << 4 | 1 << 8 | 1 << 19;
/// Flush of other processors' TLBs, no watchdogs, no AutoEOI, interrupts to groups and extended processor masks.
const HV_HINTS: u32 = 1 << 2 | 1 << 5 | 1 << 9 | 1 << 10 | 1 << 11;
/// "This hypercall does not exist".
const HV_STATUS_INVALID_HYPERCALL_CODE: u64 = 2;

fn api<T>(op: &'static str, r: std::result::Result<T, kvm_ioctls::Error>) -> Result<T> {
    r.map_err(|e| Error::Api { op, source: std::io::Error::from_raw_os_error(e.errno()) })
}

fn last_error(op: &'static str) -> Error {
    Error::Api { op, source: std::io::Error::last_os_error() }
}

/// Entry point of the KVM backend.
pub struct Kvm(Device);

impl Kvm {
    pub fn new() -> Result<Self> {
        let kvm = Device::new().map_err(|e| {
            Error::Unavailable(match e.errno() {
                libc::EACCES | libc::EPERM => "no permission to use /dev/kvm. Add your user to its group and log in again: sudo usermod -aG kvm $USER".into(),
                libc::ENOENT => "there is no /dev/kvm. Turn on the processor's virtualization (SVM or VT-x) in the BIOS of this PC".into(),
                n => format!("/dev/kvm: {}", std::io::Error::from_raw_os_error(n)),
            })
        })?;
        for cap in [Cap::UserMemory, Cap::SplitIrqchip, Cap::ImmediateExit, Cap::SignalMsi, Cap::ReadonlyMem] {
            if !kvm.check_extension(cap) {
                return Err(Error::Unavailable(format!("this kernel's KVM lacks {cap:?}")));
            }
        }
        Ok(Self(kvm))
    }

    /// Whether this PC lets a guest run virtual machines of its own.
    pub fn can_nest(&self) -> bool {
        ["kvm_amd", "kvm_intel"].iter().any(|m| std::fs::read_to_string(format!("/sys/module/{m}/parameters/nested")).is_ok_and(|v| matches!(v.trim(), "1" | "Y" | "y")))
    }
}

impl Hypervisor for Kvm {
    type Vm = KvmVm;

    fn create_vm(&self, config: &VmConfig) -> Result<KvmVm> {
        if config.nested && !self.can_nest() {
            return Err(Error::Unsupported("nested virtualization is off in the kvm module of this PC".into()));
        }
        let fd = api("KVM_CREATE_VM", self.0.create_vm())?;
        api("KVM_SET_IDENTITY_MAP_ADDR", fd.set_identity_map_address(IDENTITY_MAP))?;
        api("KVM_SET_TSS_ADDR", fd.set_tss_address(TSS))?;
        let enable = |cap, args| fd.enable_cap(&kvm_enable_cap { cap, args, ..Default::default() });
        api("enable KVM_CAP_SPLIT_IRQCHIP", enable(KVM_CAP_SPLIT_IRQCHIP, [IOAPIC_PINS as u64, 0, 0, 0]))?;
        // Unknown MSRs read as zero and ignore writes instead of raising #GP, see [`KvmVcpu::run`].
        if let Err(e) = enable(KVM_CAP_X86_USER_SPACE_MSR, [u64::from(KVM_MSR_EXIT_REASON_UNKNOWN), 0, 0, 0]) {
            log::debug!("unknown MSRs will #GP: {e}");
        }
        let cpuid = cpuid(&self.0, config)?;
        Ok(KvmVm { shared: Arc::new(Shared { fd, frozen: Mutex::default(), vcpus: Mutex::default() }), slots: Mutex::default(), watched: Mutex::default(), cpuid, cpus: config.cpu_count })
    }
}

/// CPUID of the first vCPU.
fn cpuid(kvm: &Device, config: &VmConfig) -> Result<CpuId> {
    let mut all = api("KVM_GET_SUPPORTED_CPUID", kvm.get_supported_cpuid(KVM_MAX_CPUID_ENTRIES))?.as_slice().to_vec();
    if !config.enlightenments {
        all.retain(|e| e.function & 0xF000_0000 != HYPERVISOR_LEAF);
    } else {
        match hyperv_leaves(kvm) {
            Ok(leaves) => {
                for e in all.iter_mut().filter(|e| e.function & 0xF000_0000 == HYPERVISOR_LEAF) {
                    e.function += KVM_LEAF - HYPERVISOR_LEAF;
                    if e.function == KVM_LEAF {
                        e.eax = KVM_LEAF + 1;
                    }
                }
                all.extend(leaves);
            }
            Err(e) => log::info!("no Hyper-V enlightenments: {e}"),
        }
    }
    let deadline_timer = kvm.check_extension(Cap::TscDeadlineTimer);
    let cpus = config.cpu_count;
    let id_bits = cpus.next_power_of_two().trailing_zeros();
    let amd = all.iter().any(|e| e.function == 0 && e.ebx.to_le_bytes() == *b"Auth");
    // One package whose cores are the vCPUs, without SMT and with one L3 cache.
    if amd {
        // Newer leaves that describe this PC's own layout would contradict the ones below.
        all.retain(|e| !matches!(e.function, 0xB | 0x8000_0026));
    }
    for e in &mut all {
        match e.function {
            1 => {
                e.ebx = e.ebx & 0xFFFF | cpus << 16;
                e.edx = e.edx & !(1 << 28) | u32::from(cpus > 1) << 28;
                e.ecx = e.ecx & !(1 << 24) | u32::from(deadline_timer) << 24;
                // As with WHP, a guest without the enlightenments is not told that there is a hypervisor.
                e.ecx = e.ecx & !(1 << 31) | u32::from(config.enlightenments) << 31;
                if !config.nested {
                    e.ecx &= !(1 << 5); // VMX
                }
            }
            // Intel: caches and cores.
            4 if e.eax & 0x1F != 0 => {
                let level = e.eax >> 5 & 7;
                let sharing = if level >= 3 { (1 << id_bits) - 1 } else { 0 };
                e.eax = e.eax & 0x3FFF | sharing << 14 | ((1 << id_bits) - 1) << 26;
            }
            // Intel: threads, then cores.
            0xB | 0x1F => {
                let (shift, count, kind) = match e.index {
                    0 => (0, 1, 1),
                    1 => (id_bits, cpus, 2),
                    _ => (0, 0, 0),
                };
                (e.eax, e.ebx, e.ecx) = (shift, count, kind << 8 | e.index);
            }
            0x8000_0001 if !config.nested => e.ecx &= !(1 << 2), // SVM
            0x8000_0008 if amd => e.ecx = e.ecx & !0xF0FF | id_bits << 12 | (cpus - 1),
            0x8000_001D if amd => {
                let sharing = if e.eax >> 5 & 7 >= 3 { cpus - 1 } else { 0 };
                e.eax = e.eax & !(0xFFF << 14) | sharing << 14;
            }
            _ => {}
        }
    }
    CpuId::from_entries(&all).map_err(|e| Error::Unsupported(format!("CPUID table: {e:?}")))
}

/// The leaves with which this looks like Hyper-V to the guest, as far as this kernel goes.
fn hyperv_leaves(kvm: &Device) -> Result<Vec<kvm_cpuid_entry2>> {
    // _IOWR(KVMIO, 0xc1, struct kvm_cpuid2)
    const KVM_GET_SUPPORTED_HV_CPUID: u64 = 0xC008_AEC1;
    if kvm.check_extension_raw(u64::from(KVM_CAP_SYS_HYPERV_CPUID)) <= 0 || !kvm.check_extension(Cap::HypervSynic2) {
        return Err(Error::Unsupported("this kernel does not have them".into()));
    }
    let mut table = CpuId::new(32).map_err(|e| Error::Unsupported(format!("CPUID table: {e:?}")))?;
    // SAFETY: the table has room for the number of entries it says.
    if unsafe { libc::ioctl(kvm.as_raw_fd(), KVM_GET_SUPPORTED_HV_CPUID, table.as_mut_fam_struct_ptr()) } < 0 {
        return Err(last_error("KVM_GET_SUPPORTED_HV_CPUID"));
    }
    let text = |t: &[u8; 4]| u32::from_le_bytes(*t);
    let mut leaves = table.as_slice().to_vec();
    leaves.retain(|e| (HYPERVISOR_LEAF..=HYPERVISOR_LEAF + 5).contains(&e.function));
    for e in &mut leaves {
        match e.function - HYPERVISOR_LEAF {
            0 => (e.eax, e.ebx, e.ecx, e.edx) = (HYPERVISOR_LEAF + 5, text(b"Micr"), text(b"osof"), text(b"t Hv")),
            3 => (e.eax, e.ebx, e.ecx, e.edx) = (e.eax & HV_FEATURES, e.ebx & HV_PRIVILEGES, 0, e.edx & HV_FEATURES_EDX),
            // Never report long waits for a lock.
            4 => (e.eax, e.ebx) = (e.eax & HV_HINTS, u32::MAX),
            _ => {}
        }
    }
    Ok(leaves)
}

/// What differs from one vCPU to the next.
fn cpuid_of(table: &CpuId, index: u32) -> CpuId {
    let mut table = table.clone();
    for e in table.as_mut_slice() {
        match e.function {
            1 => e.ebx = e.ebx & 0x00FF_FFFF | index << 24,
            0xB | 0x1F => e.edx = index,
            // AMD: APIC ID; core number, one thread per core; one node.
            0x8000_001E => (e.eax, e.ebx, e.ecx) = (index, index & 0xFF, 0),
            _ => {}
        }
    }
    table
}

struct Shared {
    fd: VmFd,
    /// The kernel's clock and this PC's TSC when the guest was paused.
    frozen: Mutex<Option<(kvm_clock_data, u64)>>,
    /// File descriptors of the vCPUs, valid while they are in this list.
    vcpus: Mutex<Vec<c_int>>,
}

pub struct KvmVm {
    shared: Arc<Shared>,
    /// Address and size of the mapping in each memory slot; `None` = free.
    slots: Mutex<Vec<Option<(u64, u64)>>>,
    watched: Mutex<Watched>,
    cpuid: CpuId,
    cpus: u32,
}

/// The level-triggered interrupts whose end KVM reports, by vector.
#[derive(Default)]
struct Watched {
    routes: Vec<kvm_irq_routing_msi>,
    /// The one replaced when all places are taken.
    next: usize,
}

fn msi(irq: &Interrupt) -> (u32, u32) {
    let address = 0xFEE0_0000 | (irq.destination & 0xFF) << 12 | u32::from(irq.logical_destination) << 2;
    let data = u32::from(irq.vector) | u32::from(irq.lowest_priority) << 8 | if irq.level_triggered { 0b11 << 14 } else { 0 };
    (address, data)
}

impl KvmVm {
    /// KVM only tells about the end of interrupts it finds in the routes of the IOAPIC's pins. Our IOAPIC is not there, so
    /// they are added as they come.
    fn watch(&self, address: u32, data: u32) -> Result<()> {
        let mut w = self.watched.lock().unwrap();
        if w.routes.iter().any(|r| (r.address_lo, r.data) == (address, data)) {
            return Ok(());
        }
        let route = kvm_irq_routing_msi { address_lo: address, data, ..Default::default() };
        let same_vector = w.routes.iter().position(|r| r.data & 0xFF == data & 0xFF);
        match same_vector {
            Some(i) => w.routes[i] = route,
            None if w.routes.len() < IOAPIC_PINS => w.routes.push(route),
            None => {
                let i = w.next;
                w.next = (i + 1) % IOAPIC_PINS;
                w.routes[i] = route;
            }
        }
        let entries: Vec<_> = w
            .routes
            .iter()
            .enumerate()
            .map(|(gsi, r)| kvm_irq_routing_entry { gsi: gsi as u32, type_: KVM_IRQ_ROUTING_MSI, u: kvm_irq_routing_entry__bindgen_ty_1 { msi: *r }, ..Default::default() })
            .collect();
        let table = KvmIrqRouting::from_entries(&entries).map_err(|e| Error::Unsupported(format!("interrupt routes: {e:?}")))?;
        api("KVM_SET_GSI_ROUTING", self.shared.fd.set_gsi_routing(&table))
    }

    fn set_region(&self, slot: usize, gpa: u64, host: *mut u8, size: u64, flags: u32) -> Result<()> {
        let region = kvm_userspace_memory_region { slot: slot as u32, flags, guest_phys_addr: gpa, memory_size: size, userspace_addr: host as u64 };
        // SAFETY: `map_memory` has the caller promise that the memory outlives the VM, and removing a mapping needs none.
        api("KVM_SET_USER_MEMORY_REGION", unsafe { self.shared.fd.set_user_memory_region(region) })
    }
}

impl Vm for KvmVm {
    type Vcpu = KvmVcpu;

    unsafe fn map_memory(&self, gpa: u64, host: *mut u8, size: u64, flags: MemFlags) -> Result<()> {
        let mut slots = self.slots.lock().unwrap();
        let slot = slots.iter().position(Option::is_none).unwrap_or_else(|| {
            slots.push(None);
            slots.len() - 1
        });
        self.set_region(slot, gpa, host, size, if flags.write { 0 } else { KVM_MEM_READONLY })?;
        slots[slot] = Some((gpa, size));
        Ok(())
    }

    fn unmap_memory(&self, gpa: u64, size: u64) -> Result<()> {
        let mut slots = self.slots.lock().unwrap();
        let slot = slots.iter().position(|s| *s == Some((gpa, size))).ok_or_else(|| Error::Unsupported(format!("nothing is mapped at {gpa:#x}+{size:#x}")))?;
        self.set_region(slot, gpa, std::ptr::null_mut(), 0, 0)?;
        slots[slot] = None;
        Ok(())
    }

    /// The vCPUs must be out of [`Vcpu::run`].
    fn set_time_frozen(&self, frozen: bool) -> Result<()> {
        let mut since = self.shared.frozen.lock().unwrap();
        if frozen {
            if since.is_none() {
                *since = Some((api("KVM_GET_CLOCK", self.shared.fd.get_clock())?, tsc()));
            }
            return Ok(());
        }
        let Some((clock, then)) = since.take() else { return Ok(()) };
        let lost = tsc().wrapping_sub(then);
        for &fd in self.shared.vcpus.lock().unwrap().iter() {
            shift_tsc(fd, lost)?;
        }
        api("KVM_SET_CLOCK", self.shared.fd.set_clock(&kvm_clock_data { clock: clock.clock, ..Default::default() }))
    }

    fn create_vcpu(&self, index: u32) -> Result<KvmVcpu> {
        let fd = api("KVM_CREATE_VCPU", self.shared.fd.create_vcpu(u64::from(index)))?;
        api("KVM_SET_CPUID2", fd.set_cpuid2(&cpuid_of(&self.cpuid, index)))?;
        if self.cpuid.as_slice().iter().any(|e| e.function == HYPERVISOR_LEAF + 3) {
            api("enable KVM_CAP_HYPERV_SYNIC2", fd.enable_cap(&kvm_enable_cap { cap: KVM_CAP_HYPERV_SYNIC2, ..Default::default() }))?;
        }
        self.shared.vcpus.lock().unwrap().push(fd.as_raw_fd());
        log::debug!("vcpu{index} of {} created", self.cpus);
        let mut fd = fd;
        let immediate_exit = &raw mut fd.get_kvm_run().immediate_exit as usize;
        let kick = Arc::new(Mutex::new(Some(Kick { immediate_exit, thread: None })));
        Ok(KvmVcpu { fd, shared: self.shared.clone(), kick, started: false, io: None, mmio_read: None })
    }

    fn inject_interrupt(&self, irq: Interrupt) -> Result<()> {
        if irq.level_triggered && !irq.asserted {
            // The state of the line lives in our IOAPIC model.
            return Ok(());
        }
        let (address, data) = msi(&irq);
        if irq.level_triggered {
            self.watch(address, data)?;
        }
        match self.shared.fd.signal_msi(kvm_msi { address_lo: address, data, ..Default::default() }) {
            Ok(_) => Ok(()),
            // No local APIC takes it: the guest turned it off or has not turned it on yet, and hardware drops it too.
            Err(e) if e.errno() == libc::EPERM => Ok(()),
            Err(e) => api("KVM_SIGNAL_MSI", Err(e)),
        }
    }

    fn register_doorbell(&self, gpa: u64, len: u32) -> Result<Arc<dyn Doorbell>> {
        // SAFETY: plain system call.
        let raw = unsafe { eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        if raw < 0 {
            return Err(last_error("eventfd"));
        }
        // SAFETY: `raw` was just opened and nobody else has it.
        let event = unsafe { <vmm_sys_util::eventfd::EventFd as std::os::fd::FromRawFd>::from_raw_fd(raw) };
        let bell = KvmDoorbell { shared: self.shared.clone(), event, gpa, len, registered: AtomicBool::new(true) };
        api("KVM_IOEVENTFD", bell.change(true))?;
        Ok(Arc::new(bell))
    }
}

fn tsc() -> u64 {
    // SAFETY: every x86-64 processor has it.
    unsafe { std::arch::x86_64::_rdtsc() }
}

/// Sets the guest's TSC back by `lost` ticks.
fn shift_tsc(vcpu: c_int, lost: u64) -> Result<()> {
    let offset = std::cell::UnsafeCell::new(0u64);
    let attr = kvm_device_attr { group: KVM_VCPU_TSC_CTRL, attr: u64::from(KVM_VCPU_TSC_OFFSET), addr: offset.get() as u64, flags: 0 };
    // SAFETY: `attr` points at `offset`, which outlives both calls and has the size of this attribute.
    unsafe {
        if libc::ioctl(vcpu, KVM_GET_DEVICE_ATTR, &attr) < 0 {
            return Err(last_error("read the TSC offset"));
        }
        *offset.get() = (*offset.get()).wrapping_sub(lost);
        if libc::ioctl(vcpu, KVM_SET_DEVICE_ATTR, &attr) < 0 {
            return Err(last_error("set the TSC offset"));
        }
    }
    Ok(())
}

/// `_IOW(KVMIO, 0xe1, struct kvm_device_attr)` and the next one.
const KVM_SET_DEVICE_ATTR: libc::Ioctl = (1 << 30 | 24 << 16 | 0xAE << 8 | 0xE1) as libc::Ioctl;
const KVM_GET_DEVICE_ATTR: libc::Ioctl = KVM_SET_DEVICE_ATTR + 1;

/// Gets a vCPU out of the guest from another thread.
struct Kick {
    /// Address of the byte of `kvm_run` that makes the next `KVM_RUN` return at once.
    immediate_exit: usize,
    /// The thread that runs the vCPU, once it does.
    thread: Option<libc::pthread_t>,
}

impl Kick {
    fn set(&self, on: bool) {
        // SAFETY: a `Kick` is only reachable while its vCPU, and with it the mapping of `kvm_run`, exists.
        unsafe { AtomicU8::from_ptr(self.immediate_exit as *mut u8) }.store(on.into(), Ordering::SeqCst);
    }
}

fn kick_signal() -> c_int {
    libc::SIGRTMIN()
}

/// The signal only has to interrupt `KVM_RUN`.
fn catch_kicks() {
    static ONCE: Once = Once::new();
    extern "C" fn nothing(_: c_int, _: *mut libc::siginfo_t, _: *mut c_void) {}
    ONCE.call_once(|| {
        // SAFETY: a zeroed `sigaction` is valid, and the handler does nothing.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = nothing as *const () as usize;
            action.sa_flags = libc::SA_SIGINFO;
            libc::sigaction(kick_signal(), &action, std::ptr::null_mut());
        }
    });
}

/// A port access that is not finished: KVM gives all the elements of a string instruction at once.
#[derive(Clone, Copy)]
struct PortAccess {
    port: u16,
    size: u8,
    write: bool,
    /// Where the current element is in `kvm_run`, and how many are left with it.
    at: usize,
    left: u32,
}

pub struct KvmVcpu {
    fd: VcpuFd,
    shared: Arc<Shared>,
    /// `None` when the vCPU is gone.
    kick: Arc<Mutex<Option<Kick>>>,
    started: bool,
    io: Option<PortAccess>,
    /// Size of the memory read the VMM has to answer.
    mmio_read: Option<u8>,
}

impl KvmVcpu {
    fn run_page(&mut self) -> *mut u8 {
        (self.fd.get_kvm_run() as *mut kvm_run).cast()
    }

    /// The exit for the current element of a port access.
    fn port_exit(&mut self, io: PortAccess) -> Exit {
        if !io.write {
            return Exit::IoIn { port: io.port, size: io.size };
        }
        let mut data = [0u8; 4];
        // SAFETY: KVM put `left` elements of `size` bytes there, inside the mapping of `kvm_run`.
        unsafe { std::ptr::copy_nonoverlapping(self.run_page().add(io.at), data.as_mut_ptr(), io.size as usize) };
        self.advance(io);
        Exit::IoOut { port: io.port, size: io.size, data: u32::from_le_bytes(data) }
    }

    /// EAX, EBX, ECX, EDX of a CPUID leaf as this vCPU sees it.
    pub fn cpuid(&self, leaf: u32, subleaf: u32) -> Result<[u32; 4]> {
        let table = api("KVM_GET_CPUID2", self.fd.get_cpuid2(KVM_MAX_CPUID_ENTRIES))?;
        let entry = table.as_slice().iter().find(|e| e.function == leaf && (e.index == subleaf || e.flags & KVM_CPUID_FLAG_SIGNIFCANT_INDEX == 0));
        Ok(entry.map_or([0; 4], |e| [e.eax, e.ebx, e.ecx, e.edx]))
    }

    fn advance(&mut self, io: PortAccess) {
        self.io = (io.left > 1).then(|| PortAccess { at: io.at + io.size as usize, left: io.left - 1, ..io });
    }
}

impl Vcpu for KvmVcpu {
    fn run(&mut self) -> Result<Exit> {
        if !self.started {
            catch_kicks();
            // SAFETY: always succeeds.
            self.kick.lock().unwrap().as_mut().unwrap().thread = Some(unsafe { libc::pthread_self() });
            self.started = true;
        }
        if let Some(io) = self.io {
            return Ok(self.port_exit(io));
        }
        loop {
            match self.fd.run().map(|_| ()) {
                Ok(()) => {}
                Err(e) if e.errno() == libc::EINTR => {
                    self.kick.lock().unwrap().as_ref().unwrap().set(false);
                    return Ok(Exit::Canceled);
                }
                Err(e) if e.errno() == libc::EAGAIN => continue,
                Err(e) => return api("KVM_RUN", Err(e)),
            }
            let run = self.fd.get_kvm_run();
            // SAFETY: the reason says which member of the union KVM filled in.
            unsafe {
                match run.exit_reason {
                    KVM_EXIT_IO => {
                        let io = run.__bindgen_anon_1.io;
                        let io = PortAccess { port: io.port, size: io.size, write: u32::from(io.direction) == KVM_EXIT_IO_OUT, at: io.data_offset as usize, left: io.count };
                        self.io = Some(io);
                        return Ok(self.port_exit(io));
                    }
                    KVM_EXIT_MMIO => {
                        let m = run.__bindgen_anon_1.mmio;
                        let size = m.len as u8;
                        if m.is_write != 0 {
                            return Ok(Exit::MmioWrite { gpa: m.phys_addr, size, data: u64::from_le_bytes(m.data) });
                        }
                        self.mmio_read = Some(size);
                        return Ok(Exit::MmioRead { gpa: m.phys_addr, size });
                    }
                    KVM_EXIT_IOAPIC_EOI => return Ok(Exit::Eoi { vector: run.__bindgen_anon_1.eoi.vector }),
                    KVM_EXIT_X86_RDMSR | KVM_EXIT_X86_WRMSR => {
                        let m = &mut run.__bindgen_anon_1.msr;
                        log::debug!("unknown MSR {:#x}", m.index);
                        if run.exit_reason == KVM_EXIT_X86_RDMSR {
                            m.data = 0;
                        }
                        m.error = 0;
                    }
                    // A change of the synthetic interrupt pages, or a hypercall for devices that this machine does not have.
                    KVM_EXIT_HYPERV => {
                        let h = &mut run.__bindgen_anon_1.hyperv;
                        if h.type_ == KVM_EXIT_HYPERV_HCALL {
                            h.u.hcall.result = HV_STATUS_INVALID_HYPERCALL_CODE;
                        }
                    }
                    KVM_EXIT_HLT => return Ok(Exit::Halt),
                    KVM_EXIT_IRQ_WINDOW_OPEN | KVM_EXIT_INTR => {}
                    KVM_EXIT_SHUTDOWN => return Ok(Exit::Shutdown("triple fault / unrecoverable exception".into())),
                    KVM_EXIT_FAIL_ENTRY => {
                        let why = run.__bindgen_anon_1.fail_entry.hardware_entry_failure_reason;
                        return Ok(Exit::Shutdown(format!("the processor refused the guest's state ({why:#x})")));
                    }
                    KVM_EXIT_INTERNAL_ERROR => {
                        let e = run.__bindgen_anon_1.internal;
                        return Ok(Exit::Shutdown(format!("KVM internal error {} {:x?}", e.suberror, &e.data[..(e.ndata as usize).min(e.data.len())])));
                    }
                    other => return Ok(Exit::Shutdown(format!("unhandled KVM exit reason {other}"))),
                }
            }
        }
    }

    fn complete_read(&mut self, value: u64) -> Result<()> {
        let bytes = value.to_le_bytes();
        if let Some(io) = self.io.filter(|io| !io.write) {
            // SAFETY: as in `port_exit`.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.run_page().add(io.at), io.size as usize) };
            self.advance(io);
            return Ok(());
        }
        let size = self.mmio_read.take().ok_or_else(|| Error::Unsupported("complete_read without a pending read".into()))?;
        // SAFETY: the last exit was a memory access, so this is the member in use.
        unsafe { self.fd.get_kvm_run().__bindgen_anon_1.mmio.data[..size as usize].copy_from_slice(&bytes[..size as usize]) };
        Ok(())
    }

    fn regs(&self) -> Result<Regs> {
        let r = api("KVM_GET_REGS", self.fd.get_regs())?;
        let s = api("KVM_GET_SREGS", self.fd.get_sregs())?;
        Ok(Regs {
            rax: r.rax,
            rbx: r.rbx,
            rcx: r.rcx,
            rdx: r.rdx,
            rsi: r.rsi,
            rdi: r.rdi,
            rsp: r.rsp,
            rbp: r.rbp,
            r8: r.r8,
            r9: r.r9,
            r10: r.r10,
            r11: r.r11,
            r12: r.r12,
            r13: r.r13,
            r14: r.r14,
            r15: r.r15,
            rip: r.rip,
            rflags: r.rflags,
            cr0: s.cr0,
            cr3: s.cr3,
            cr4: s.cr4,
            efer: s.efer,
            cs_selector: s.cs.selector,
            cs_base: s.cs.base,
        })
    }

    fn kicker(&self) -> VcpuKicker {
        let kick = Arc::downgrade(&self.kick);
        VcpuKicker::new(move || {
            let Some(kick) = kick.upgrade() else { return };
            let kick = kick.lock().unwrap();
            let Some(k) = kick.as_ref() else { return };
            // Before `KVM_RUN` this makes it return right away, and during it the signal does.
            k.set(true);
            if let Some(thread) = k.thread {
                // SAFETY: the thread drops its vCPU before it ends, and that waits for the lock.
                unsafe { libc::pthread_kill(thread, kick_signal()) };
            }
        })
    }
}

impl Drop for KvmVcpu {
    fn drop(&mut self) {
        *self.kick.lock().unwrap() = None;
        let fd = self.fd.as_raw_fd();
        self.shared.vcpus.lock().unwrap().retain(|v| *v != fd);
    }
}

struct KvmDoorbell {
    shared: Arc<Shared>,
    event: vmm_sys_util::eventfd::EventFd,
    gpa: u64,
    len: u32,
    registered: AtomicBool,
}

impl KvmDoorbell {
    fn change(&self, on: bool) -> std::result::Result<(), kvm_ioctls::Error> {
        let mut io = kvm_ioeventfd { addr: self.gpa, len: self.len, fd: self.event.as_raw_fd(), flags: if on { 0 } else { 1 << kvm_ioeventfd_flag_nr_deassign }, ..Default::default() };
        // SAFETY: `io` outlives the call.
        match unsafe { libc::ioctl(self.shared.fd.as_raw_fd(), KVM_IOEVENTFD, &raw mut io) } {
            0 => Ok(()),
            _ => Err(kvm_ioctls::Error::last()),
        }
    }
}

/// `_IOW(KVMIO, 0x79, struct kvm_ioeventfd)`
const KVM_IOEVENTFD: libc::Ioctl = (1 << 30 | 64 << 16 | 0xAE << 8 | 0x79) as libc::Ioctl;

impl Doorbell for KvmDoorbell {
    fn unregister(&self) {
        if self.registered.swap(false, Ordering::SeqCst) {
            let _ = self.change(false);
        }
    }

    fn wait(&self, timeout_ms: u32) -> bool {
        let mut p = libc::pollfd { fd: self.event.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one descriptor, which outlives the call.
        unsafe { libc::poll(&mut p, 1, c_int::try_from(timeout_ms).unwrap_or(-1)) };
        self.event.read().is_ok()
    }

    fn wake(&self) {
        let _ = self.event.write(1);
    }
}

impl Drop for KvmDoorbell {
    fn drop(&mut self) {
        self.unregister();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupts_become_msi_messages() {
        let edge = Interrupt { vector: 0x41, destination: 3, logical_destination: false, lowest_priority: false, level_triggered: false, asserted: true };
        assert_eq!(msi(&edge), (0xFEE0_3000, 0x41));
        let level = Interrupt { logical_destination: true, lowest_priority: true, level_triggered: true, ..edge };
        assert_eq!(msi(&level), (0xFEE0_3004, 0xC141));
    }
}
