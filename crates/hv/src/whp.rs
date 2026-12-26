#![allow(non_upper_case_globals)]
//! Windows Hypervisor Platform backend.

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::Arc;

use iced_x86::Register;
use windows::Win32::System::Hypervisor::*;

use crate::mac_cpu;
use crate::mmio::{self, Alu, MmioOp, Source, Target};
use crate::{Doorbell, Error, Exit, Hypervisor, Interrupt, MemFlags, Regs, Result, Vcpu, VcpuKicker, Vm, VmConfig};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};

fn api<T>(op: &'static str, r: windows::core::Result<T>) -> Result<T> {
    r.map_err(|source| Error::Api { op, source })
}

#[repr(C, align(16))]
struct Regs16<const N: usize>([WHV_REGISTER_VALUE; N]);

/// Entry point of the WHP backend.
pub struct Whp;

impl Whp {
    /// Whether this PC lets a guest run virtual machines of its own. Setting it up is the only way to know.
    pub fn can_nest(&self) -> bool {
        self.create_vm(&VmConfig { cpu_count: 1, enlightenments: false, nested: true, mac_cpu: false }).is_ok()
    }

    /// Checks that the Windows Hypervisor Platform feature is enabled.
    pub fn new() -> Result<Self> {
        let mut cap = WHV_CAPABILITY::default();
        let mut written = 0u32;
        let r = unsafe {
            WHvGetCapability(
                WHvCapabilityCodeHypervisorPresent,
                &mut cap as *mut _ as *mut c_void,
                size_of::<WHV_CAPABILITY>() as u32,
                Some(&mut written),
            )
        };
        match r {
            Ok(()) if unsafe { cap.HypervisorPresent.as_bool() } => Ok(Whp),
            Ok(()) => Err(Error::Unavailable(
                "Windows Hypervisor Platform is not enabled. Run in an elevated PowerShell: \
                 Enable-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform"
                    .into(),
            )),
            Err(e) => Err(Error::Unavailable(format!("WHvGetCapability failed: {e}"))),
        }
    }
}

impl Hypervisor for Whp {
    type Vm = WhpVm;

    fn create_vm(&self, config: &VmConfig) -> Result<WhpVm> {
        let handle = api("WHvCreatePartition", unsafe { WHvCreatePartition() })?;
        let partition = Arc::new(Partition(handle));
        let set = |code, data: *const c_void, size: usize, op| {
            api(op, unsafe { WHvSetPartitionProperty(handle, code, data, size as u32) })
        };
        set(
            WHvPartitionPropertyCodeProcessorCount,
            &config.cpu_count as *const u32 as *const c_void,
            size_of::<u32>(),
            "set ProcessorCount",
        )?;
        let apic_mode = WHvX64LocalApicEmulationModeXApic;
        set(
            WHvPartitionPropertyCodeLocalApicEmulationMode,
            &apic_mode as *const _ as *const c_void,
            size_of::<WHV_X64_LOCAL_APIC_EMULATION_MODE>(),
            "set LocalApicEmulationMode",
        )?;
        if config.nested {
            let on = 1u32; // BOOL
            set(WHvPartitionPropertyCodeNestedVirtualization, (&raw const on).cast(), size_of_val(&on), "set NestedVirtualization")?;
        }
        if config.enlightenments {
            enable_enlightenments(handle);
        }
        let topology = if config.mac_cpu { Vec::new() } else { one_package(config.cpu_count) };
        if !topology.is_empty() {
            let size = std::mem::size_of_val(topology.as_slice());
            if let Err(e) = set(WHvPartitionPropertyCodeCpuidResultList2, topology.as_ptr().cast(), size, "set CpuidResultList2") {
                log::warn!("{e}: every vCPU is its own processor package");
            }
        }
        // Leaves whose answer depends on the vCPU, or on what the host says.
        let leaves: &[u32] = if config.mac_cpu {
            &mac_cpu::LEAVES
        } else if !topology.is_empty() {
            &[CORE_LEAF]
        } else {
            &[]
        };
        if !leaves.is_empty() {
            let exits = WHV_EXTENDED_VM_EXITS { AsUINT64: if config.mac_cpu { CPUID_EXIT | EXCEPTION_EXIT } else { CPUID_EXIT } };
            set(WHvPartitionPropertyCodeExtendedVmExits, (&raw const exits).cast(), size_of_val(&exits), "set ExtendedVmExits")?;
            set(WHvPartitionPropertyCodeCpuidExitList, leaves.as_ptr().cast(), size_of_val(leaves) as _, "set CpuidExitList")?;
        }
        if config.mac_cpu {
            let vectors = 1u64 << GENERAL_PROTECTION;
            set(WHvPartitionPropertyCodeExceptionExitBitmap, (&raw const vectors).cast(), size_of_val(&vectors), "set ExceptionExitBitmap")?;
        }
        // Model-specific MSRs the hypervisor doesn't implement (e.g. AMD HWCR/NB_CFG, which
        // Linux probes on Zen) read as zero and ignore writes instead of raising #GP. For macOS they fault, and
        // `handle_exception` answers.
        let msr_action = WHvMsrActionIgnoreWriteReadZero;
        if config.mac_cpu {
            // The default is the fault.
        } else if let Err(e) = set(
            WHvPartitionPropertyCodeUnimplementedMsrAction,
            &msr_action as *const _ as *const c_void,
            size_of::<WHV_MSR_ACTION>(),
            "set UnimplementedMsrAction",
        ) {
            log::debug!("{e} (older Windows build?), unknown MSRs will #GP");
        }
        let mac_cpu = match config.mac_cpu {
            true => Some(mac_cpu::MacCpu { cpus: config.cpu_count, tsc_khz: (tsc_frequency()? / 1000) as u32 }),
            false => None,
        };
        api("WHvSetupPartition", unsafe { WHvSetupPartition(handle) })?;
        Ok(WhpVm { partition, mac_cpu })
    }
}

/// Hz of the time stamp counter, the same for the host and its guests.
fn tsc_frequency() -> Result<u64> {
    let mut cap = WHV_CAPABILITY::default();
    api("read the processor frequency", unsafe {
        WHvGetCapability(WHvCapabilityCodeProcessorClockFrequency, (&raw mut cap).cast(), size_of::<WHV_CAPABILITY>() as u32, None)
    })?;
    Ok(unsafe { cap.ProcessorClockFrequency })
}

/// CPUID overrides that make the vCPUs the cores of one processor with a common L3 cache. By default WHP describes
/// each as a package of its own, and Windows 11 Pro uses only two packages.
/// AMD hosts only: Intel describes the topology in other leaves (4 and 0xB), untested here.
fn one_package(cpus: u32) -> Vec<WHV_X64_CPUID_RESULT2> {
    let vendor = std::arch::x86_64::__cpuid(0);
    if cpus < 2 || vendor.ebx.to_le_bytes() != *b"Auth" {
        return Vec::new();
    }
    let all = WHV_X64_CPUID_RESULT2_FLAGS(0);
    let entry = |leaf, index, flags, output, mask| WHV_X64_CPUID_RESULT2 {
        Function: leaf,
        Index: index,
        VpIndex: 0,
        Flags: flags,
        Output: output,
        Mask: mask,
    };
    let regs = |eax, ebx, ecx, edx| WHV_CPUID_OUTPUT { Eax: eax, Ebx: ebx, Ecx: ecx, Edx: edx };
    let id_bits = cpus.next_power_of_two().trailing_zeros();
    vec![
        // Logical processors in the package, and the flag that says the field counts.
        entry(1, 0, all, regs(0, cpus << 16, 0, 1 << 28), regs(0, 0xFF << 16, 0, 1 << 28)),
        // Cores in the package, bits of the APIC ID that number them.
        entry(0x8000_0008, 0, all, regs(0, 0, id_bits << 12 | (cpus - 1), 0), regs(0, 0, 0xF0FF, 0)),
        // Logical processors that share the L3 cache.
        entry(0x8000_001D, 3, WHvX64CpuidResult2FlagSubleafSpecific, regs((cpus - 1) << 14, 0, 0, 0), regs(0xFFF << 14, 0, 0, 0)),
    ]
}

/// AMD: APIC ID, core number and threads per core. Answered by [`WhpVcpu::handle_cpuid`].
const CORE_LEAF: u32 = 0x8000_001E;

/// Bits of WHV_EXTENDED_VM_EXITS.
const CPUID_EXIT: u64 = 1;
const EXCEPTION_EXIT: u64 = 1 << 2;
const GENERAL_PROTECTION: u8 = 13;

struct Partition(WHV_PARTITION_HANDLE);

// WHP partition handles may be used from any thread; per-VP calls are serialized by
// giving each `WhpVcpu` to exactly one thread.
unsafe impl Send for Partition {}
unsafe impl Sync for Partition {}

impl Drop for Partition {
    fn drop(&mut self) {
        unsafe {
            let _ = WHvDeletePartition(self.0);
        }
    }
}

pub struct WhpVm {
    partition: Arc<Partition>,
    /// What its processors look like, if they are the ones for macOS.
    mac_cpu: Option<mac_cpu::MacCpu>,
}

impl Vm for WhpVm {
    type Vcpu = WhpVcpu;

    unsafe fn map_memory(&self, gpa: u64, host: *mut u8, size: u64, flags: MemFlags) -> Result<()> {
        let mut f = WHvMapGpaRangeFlagNone.0;
        if flags.read {
            f |= WHvMapGpaRangeFlagRead.0;
        }
        if flags.write {
            f |= WHvMapGpaRangeFlagWrite.0;
        }
        if flags.exec {
            f |= WHvMapGpaRangeFlagExecute.0;
        }
        api("WHvMapGpaRange", unsafe {
            WHvMapGpaRange(self.partition.0, host as *const c_void, gpa, size, WHV_MAP_GPA_RANGE_FLAGS(f))
        })
    }

    fn unmap_memory(&self, gpa: u64, size: u64) -> Result<()> {
        api("WHvUnmapGpaRange", unsafe { WHvUnmapGpaRange(self.partition.0, gpa, size) })
    }

    fn set_time_frozen(&self, frozen: bool) -> Result<()> {
        if frozen {
            api("WHvSuspendPartitionTime", unsafe { WHvSuspendPartitionTime(self.partition.0) })
        } else {
            api("WHvResumePartitionTime", unsafe { WHvResumePartitionTime(self.partition.0) })
        }
    }

    fn register_doorbell(&self, gpa: u64, len: u32) -> Result<Arc<dyn Doorbell>> {
        let event = api("CreateEventW", unsafe { CreateEventW(None, false, false, None) })?;
        // MatchOnValue = 0, MatchOnLength = 1: any value of exactly `len` bytes.
        let data = WHV_DOORBELL_MATCH_DATA { GuestAddress: gpa, Value: 0, Length: len, _bitfield: 0b10 };
        if let Err(e) = api("WHvRegisterPartitionDoorbellEvent", unsafe {
            WHvRegisterPartitionDoorbellEvent(self.partition.0, &data, event)
        }) {
            unsafe {
                let _ = CloseHandle(event);
            }
            return Err(e);
        }
        Ok(Arc::new(WhpDoorbell { partition: self.partition.clone(), data, event, registered: std::sync::atomic::AtomicBool::new(true) }))
    }

    fn create_vcpu(&self, index: u32) -> Result<WhpVcpu> {
        api("WHvCreateVirtualProcessor", unsafe { WHvCreateVirtualProcessor(self.partition.0, index, 0) })?;
        let vcpu = WhpVcpu { partition: self.partition.clone(), index, pending: None, write_back: None, mac_cpu: self.mac_cpu };
        if index == 0 {
            // WHP's initial state uses the legacy alias CS.base = 0xF0000. Use the real
            // architectural reset state so the first fetch is at 0xFFFF_FFF0 (top of the ROM).
            let mut cs = Regs16([vcpu.get(&[WHvX64RegisterCs])?[0]]);
            cs.0[0].Segment.Base = 0xFFFF_0000;
            cs.0[0].Segment.Selector = 0xF000;
            api("WHvSetVirtualProcessorRegisters", unsafe {
                WHvSetVirtualProcessorRegisters(self.partition.0, index, &WHvX64RegisterCs, 1, cs.0.as_ptr())
            })?;
        }
        Ok(vcpu)
    }

    fn inject_interrupt(&self, irq: Interrupt) -> Result<()> {
        if irq.level_triggered && !irq.asserted {
            // WHP has no deassert; the line state lives in our IOAPIC model.
            return Ok(());
        }
        // Bitfield: Type:8 (0 = fixed), DestinationMode:4, TriggerMode:4.
        let bitfield = (irq.logical_destination as u64) << 8 | (irq.level_triggered as u64) << 12;
        let ctl = WHV_INTERRUPT_CONTROL { _bitfield: bitfield, Destination: irq.destination, Vector: irq.vector as u32 };
        api("WHvRequestInterrupt", unsafe {
            WHvRequestInterrupt(self.partition.0, &ctl, size_of::<WHV_INTERRUPT_CONTROL>() as u32)
        })
    }
}

/// What the VMM still has to supply after a read exit.
#[derive(Debug, Clone, Copy)]
enum PendingRead {
    Io { size: u8, rax: u64, next_rip: u64 },
    Mmio { dst: Register, size: u8, sign_extend: bool, next_rip: u64 },
    Copy { size: u8, rep: bool, next_rip: u64 },
    IoString { size: u8, rep: bool, next_rip: u64 },
    Compute { alu: Alu, other: u64, size: u8, to: Target, gpa: u64, next_rip: u64 },
}

pub struct WhpVcpu {
    partition: Arc<Partition>,
    index: u32,
    pending: Option<PendingRead>,
    /// Second half of an instruction that reads and writes the device: address, size and data.
    write_back: Option<(u64, u8, u64)>,
    mac_cpu: Option<mac_cpu::MacCpu>,
}

const GPR_NAMES: [WHV_REGISTER_NAME; 16] = [
    WHvX64RegisterRax,
    WHvX64RegisterRcx,
    WHvX64RegisterRdx,
    WHvX64RegisterRbx,
    WHvX64RegisterRsp,
    WHvX64RegisterRbp,
    WHvX64RegisterRsi,
    WHvX64RegisterRdi,
    WHvX64RegisterR8,
    WHvX64RegisterR9,
    WHvX64RegisterR10,
    WHvX64RegisterR11,
    WHvX64RegisterR12,
    WHvX64RegisterR13,
    WHvX64RegisterR14,
    WHvX64RegisterR15,
];

fn gpr_name(reg: Register) -> Result<WHV_REGISTER_NAME> {
    let full = reg.full_register();
    let idx = (full as u32).wrapping_sub(Register::RAX as u32) as usize;
    GPR_NAMES.get(idx).copied().ok_or_else(|| Error::Unsupported(format!("MMIO with register {reg:?}")))
}

impl WhpVcpu {
    /// EAX, EBX, ECX, EDX of a CPUID leaf as this vCPU sees it.
    pub fn cpuid(&self, leaf: u32, subleaf: u32) -> Result<[u32; 4]> {
        let out = api("WHvGetVirtualProcessorCpuidOutput", unsafe {
            WHvGetVirtualProcessorCpuidOutput(self.partition.0, self.index, leaf, subleaf)
        })?;
        Ok([out.Eax, out.Ebx, out.Ecx, out.Edx])
    }

    fn get<const N: usize>(&self, names: &[WHV_REGISTER_NAME; N]) -> Result<[WHV_REGISTER_VALUE; N]> {
        let mut values = Regs16([WHV_REGISTER_VALUE::default(); N]);
        api("WHvGetVirtualProcessorRegisters", unsafe {
            WHvGetVirtualProcessorRegisters(
                self.partition.0,
                self.index,
                names.as_ptr(),
                names.len() as u32,
                values.0.as_mut_ptr(),
            )
        })?;
        Ok(values.0)
    }

    fn set(&self, regs: &[(WHV_REGISTER_NAME, u64)]) -> Result<()> {
        assert!(regs.len() <= 8, "WHP register batch exceeds fixed buffer");
        let mut names = [WHvX64RegisterRax; 8];
        let mut values = Regs16([WHV_REGISTER_VALUE::default(); 8]);
        for (i, &(name, value)) in regs.iter().enumerate() {
            names[i] = name;
            values.0[i] = WHV_REGISTER_VALUE { Reg64: value };
        }
        api("WHvSetVirtualProcessorRegisters", unsafe {
            WHvSetVirtualProcessorRegisters(
                self.partition.0,
                self.index,
                names.as_ptr(),
                regs.len() as u32,
                values.0.as_ptr(),
            )
        })
    }

    fn get64(&self, name: WHV_REGISTER_NAME) -> Result<u64> {
        Ok(unsafe { self.get(&[name])?[0].Reg64 })
    }

    fn handle_cpuid(&self, ctx: &WHV_RUN_VP_EXIT_CONTEXT) -> Result<Exit> {
        let c = unsafe { &ctx.Anonymous.CpuidAccess };
        let leaf = c.Rax as u32;
        let mut out = [c.DefaultResultRax, c.DefaultResultRbx, c.DefaultResultRcx, c.DefaultResultRdx].map(|r| r as u32);
        if let Some(cpu) = &self.mac_cpu {
            out = cpu.cpuid(leaf, c.Rcx as u32, out, self.index);
        } else if leaf == CORE_LEAF {
            // Core number in the low byte, then "threads per core - 1".
            out[1] = self.index & 0xFF;
        }
        self.set(&[
            (WHvX64RegisterRax, out[0].into()),
            (WHvX64RegisterRbx, out[1].into()),
            (WHvX64RegisterRcx, out[2].into()),
            (WHvX64RegisterRdx, out[3].into()),
            (WHvX64RegisterRip, ctx.VpContext.Rip + (ctx.VpContext._bitfield & 0xF) as u64),
        ])?;
        Ok(Exit::Canceled)
    }

    /// macOS expects the model-specific registers of an Intel processor; Hyper-V answers some of them with a fault,
    /// and which ones depends on the host's processor. Such an access reads a fixed value, or writes nothing.
    /// Every other fault goes to the guest.
    fn handle_exception(&self, ctx: &WHV_RUN_VP_EXIT_CONTEXT) -> Result<Exit> {
        const WRMSR: [u8; 2] = [0x0F, 0x30];
        const RDMSR: [u8; 2] = [0x0F, 0x32];
        let e = unsafe { &ctx.Anonymous.VpException };
        let rip = ctx.VpContext.Rip;
        if let (GENERAL_PROTECTION, Some(cpu), true) = (e.ExceptionType, &self.mac_cpu, unsafe { ctx.VpContext.Cs.Anonymous.Attributes } & (1 << 13) != 0) {
            let mut code = [0u8; 2];
            let in_kernel = unsafe { ctx.VpContext.Cs.Anonymous.Attributes } & 0x60 == 0;
            if in_kernel && self.guest_memory(rip, &mut code, false).is_ok() && (code == WRMSR || code == RDMSR) {
                let msr = self.get64(WHvX64RegisterRcx)? as u32;
                if std::env::var_os("SHARPNESSVM_MSR_LOG").is_some() {
                    eprintln!("msr {msr:#x} {} at {rip:#x}", if code == RDMSR { "read" } else { "written" });
                }
                if code == RDMSR {
                    let value = cpu.msr(msr);
                    self.set(&[(WHvX64RegisterRax, value & 0xFFFF_FFFF), (WHvX64RegisterRdx, value >> 32)])?;
                }
                self.set(&[(WHvX64RegisterRip, rip + code.len() as u64)])?;
                return Ok(Exit::Canceled);
            }
        }
        // WHV_X64_PENDING_EXCEPTION_EVENT: pending, type 0 (exception), "deliver the error code", vector, error code.
        let has_code = unsafe { e.ExceptionInfo.AsUINT32 } & 1;
        let low = 1 | u64::from(has_code) << 8 | u64::from(e.ExceptionType) << 16 | u64::from(e.ErrorCode) << 32;
        let event = Regs16([WHV_REGISTER_VALUE { Reg128: WHV_UINT128 { Anonymous: WHV_UINT128_0 { Low64: low, High64: e.ExceptionParameter } } }]);
        api("WHvSetVirtualProcessorRegisters", unsafe {
            WHvSetVirtualProcessorRegisters(self.partition.0, self.index, &WHvRegisterPendingEvent, 1, event.0.as_ptr())
        })?;
        Ok(Exit::Canceled)
    }

    fn handle_io(&mut self, ctx: &WHV_RUN_VP_EXIT_CONTEXT) -> Result<Exit> {
        let io = unsafe { &ctx.Anonymous.IoPortAccess };
        let info = unsafe { io.AccessInfo.AsUINT32 };
        let is_write = info & 1 != 0;
        let size = ((info >> 1) & 0x7) as u8;
        let string_op = info & (1 << 4) != 0;
        let next_rip = ctx.VpContext.Rip + (ctx.VpContext._bitfield & 0xF) as u64;
        if string_op {
            // `ins`/`outs`, one element at a time.
            let rep = info & (1 << 5) != 0;
            if unsafe { ctx.VpContext.Cs.Anonymous.Attributes } & (1 << 13) == 0 {
                let e = format!("string I/O on port {:#x} outside 64-bit code at rip {:#x}", io.PortNumber, ctx.VpContext.Rip);
                return Err(Error::Unsupported(e));
            }
            // AMD processors exit before they look at the count.
            if rep && self.get64(WHvX64RegisterRcx)? == 0 {
                self.set(&[(WHvX64RegisterRip, next_rip)])?;
                return Ok(Exit::Canceled);
            }
            if !is_write {
                self.pending = Some(PendingRead::IoString { size, rep, next_rip });
                return Ok(Exit::IoIn { port: io.PortNumber, size });
            }
            let mut data = [0u8; 4];
            self.guest_memory(self.get64(WHvX64RegisterRsi)?, &mut data[..size as usize], false)?;
            self.next_element(size, rep, true, false, next_rip)?;
            return Ok(Exit::IoOut { port: io.PortNumber, size, data: u32::from_le_bytes(data) });
        }
        if is_write {
            self.set(&[(WHvX64RegisterRip, next_rip)])?;
            let mask = if size >= 4 { 0xFFFF_FFFF } else { (1u64 << (size * 8)) - 1 };
            Ok(Exit::IoOut { port: io.PortNumber, size, data: (io.Rax & mask) as u32 })
        } else {
            self.pending = Some(PendingRead::Io { size, rax: io.Rax, next_rip });
            Ok(Exit::IoIn { port: io.PortNumber, size })
        }
    }

    /// Completes the instruction bytes at `rip` when they end exactly at a page boundary.
    /// Returns false if they do not (so there is nothing to add).
    fn fetch_next_page(&self, cs_base: u64, rip: u64, bitness: u32, bytes: &mut Vec<u8>) -> Result<bool> {
        const MAX_INSTRUCTION: usize = 15;
        let linear = if bitness == 64 { rip } else { cs_base.wrapping_add(rip) & 0xFFFF_FFFF };
        let next = linear.wrapping_add(bytes.len() as u64);
        if next & 0xFFF != 0 || bytes.len() >= MAX_INSTRUCTION {
            return Ok(false);
        }
        let have = bytes.len();
        bytes.resize(MAX_INSTRUCTION, 0);
        self.guest_memory(next, &mut bytes[have..], false)?;
        Ok(true)
    }

    /// Reads (or writes, with `write`) guest memory at a linear address, like the guest's kernel would.
    fn guest_memory(&self, mut gva: u64, mut data: &mut [u8], write: bool) -> Result<()> {
        while !data.is_empty() {
            let (chunk, rest) = data.split_at_mut(data.len().min(0x1000 - (gva & 0xFFF) as usize));
            let mut result = WHV_TRANSLATE_GVA_RESULT::default();
            let mut gpa = 0u64;
            let access = if write { WHvTranslateGvaFlagValidateWrite } else { WHvTranslateGvaFlagValidateRead };
            api("WHvTranslateGva", unsafe {
                WHvTranslateGva(self.partition.0, self.index, gva, access | WHvTranslateGvaFlagPrivilegeExempt, &mut result, &mut gpa)
            })?;
            if result.ResultCode != WHvTranslateGvaResultSuccess {
                return Err(Error::Unsupported(format!("MMIO instruction needs the unmapped page {gva:#x}")));
            }
            let (ptr, len, controls) = (chunk.as_mut_ptr() as *mut c_void, chunk.len() as u32, WHV_ACCESS_GPA_CONTROLS::default());
            if write {
                api("WHvWriteGpaRange", unsafe { WHvWriteGpaRange(self.partition.0, self.index, gpa, controls, ptr, len) })?;
            } else {
                api("WHvReadGpaRange", unsafe { WHvReadGpaRange(self.partition.0, self.index, gpa, controls, ptr, len) })?;
            }
            gva += u64::from(len);
            data = rest;
        }
        Ok(())
    }

    /// Moves the pointers and the count of a string instruction past one element. The guest runs the instruction again
    /// while a `rep` count is left.
    fn next_element(&self, size: u8, rep: bool, source: bool, destination: bool, next_rip: u64) -> Result<()> {
        let names = [WHvX64RegisterRcx, WHvX64RegisterRsi, WHvX64RegisterRdi, WHvX64RegisterRflags];
        let v = self.get(&names)?;
        let [rcx, rsi, rdi, rflags] = std::array::from_fn(|i| unsafe { v[i].Reg64 });
        let step = if rflags & 1 << 10 != 0 { -i64::from(size) } else { i64::from(size) };
        let mut regs = [(WHvX64RegisterRip, 0u64); 4];
        let mut n = 0;
        if destination {
            regs[n] = (WHvX64RegisterRdi, rdi.wrapping_add_signed(step));
            n += 1;
        }
        if source {
            regs[n] = (WHvX64RegisterRsi, rsi.wrapping_add_signed(step));
            n += 1;
        }
        if rep {
            regs[n] = (WHvX64RegisterRcx, rcx.wrapping_sub(1));
            n += 1;
        }
        if !rep || rcx == 1 {
            regs[n] = (WHvX64RegisterRip, next_rip);
            n += 1;
        }
        self.set(&regs[..n])
    }

    fn handle_mmio(&mut self, ctx: &WHV_RUN_VP_EXIT_CONTEXT) -> Result<Exit> {
        let mem = unsafe { &ctx.Anonymous.MemoryAccess };
        let access_type = unsafe { mem.AccessInfo.AsUINT32 } & 0x3;
        let rip = ctx.VpContext.Rip;
        if access_type == 2 {
            return Ok(Exit::Shutdown(format!("guest executed unmapped memory at gpa {:#x} (rip {rip:#x})", mem.Gpa)));
        }
        let attrs = unsafe { ctx.VpContext.Cs.Anonymous.Attributes };
        let bitness = if attrs & (1 << 13) != 0 {
            64
        } else if attrs & (1 << 14) != 0 {
            32
        } else {
            16
        };
        // The processor does not always report the instruction (seen on AMD under load): read it from memory then.
        let mut fetched = [0u8; 16];
        let bytes = if mem.InstructionByteCount > 0 {
            &mem.InstructionBytes[..mem.InstructionByteCount as usize]
        } else {
            let start = if bitness == 64 { rip } else { ctx.VpContext.Cs.Base.wrapping_add(rip) & 0xFFFF_FFFF };
            let len = (0x1000 - (start & 0xFFF)).min(16) as usize;
            self.guest_memory(start, &mut fetched[..len], false)?;
            &fetched[..len]
        };
        let decoded = mmio::decode(bytes, bitness, rip)
            .or_else(|e| {
                // WHP stops at the end of the page the instruction starts in; fetch the rest from the next one.
                let mut whole = bytes.to_vec();
                match self.fetch_next_page(ctx.VpContext.Cs.Base, rip, bitness, &mut whole) {
                    Ok(true) => mmio::decode(&whole, bitness, rip),
                    Ok(false) => Err(e),
                    Err(fetch) => Err(format!("{e} ({fetch})")),
                }
            })
            .map_err(|e| Error::Unsupported(format!("{e} at rip {rip:#x}")))?;
        let next_rip = rip + decoded.len as u64;
        match decoded.op {
            MmioOp::Store { src, size } => {
                let value = match src {
                    Source::Imm(v) => v,
                    Source::Reg(r) => mmio::read_register(r, self.get64(gpr_name(r)?)?),
                };
                self.set(&[(WHvX64RegisterRip, next_rip)])?;
                let data = mmio::extend(value, size, false);
                Ok(Exit::MmioWrite { gpa: mem.Gpa, size, data })
            }
            MmioOp::Load { dst, size, sign_extend } => {
                self.pending = Some(PendingRead::Mmio { dst, size, sign_extend, next_rip });
                Ok(Exit::MmioRead { gpa: mem.Gpa, size })
            }
            MmioOp::Compute { alu, other, size, to } => {
                let other = match other {
                    Source::Imm(v) => v,
                    Source::Reg(r) => mmio::read_register(r, self.get64(gpr_name(r)?)?),
                };
                self.pending = Some(PendingRead::Compute { alu, other, size, to, gpa: mem.Gpa, next_rip });
                Ok(Exit::MmioRead { gpa: mem.Gpa, size })
            }
            MmioOp::Copy { size, rep } if access_type == 0 => {
                self.pending = Some(PendingRead::Copy { size, rep, next_rip });
                Ok(Exit::MmioRead { gpa: mem.Gpa, size })
            }
            MmioOp::Copy { size, rep } => {
                let mut data = [0u8; 8];
                self.guest_memory(self.get64(WHvX64RegisterRsi)?, &mut data[..size as usize], false)?;
                self.next_element(size, rep, true, true, next_rip)?;
                Ok(Exit::MmioWrite { gpa: mem.Gpa, size, data: u64::from_le_bytes(data) })
            }
            MmioOp::Fill { size, rep } => {
                let data = mmio::extend(self.get64(WHvX64RegisterRax)?, size, false);
                self.next_element(size, rep, false, true, next_rip)?;
                Ok(Exit::MmioWrite { gpa: mem.Gpa, size, data })
            }
        }
    }
}

impl Vcpu for WhpVcpu {
    fn run(&mut self) -> Result<Exit> {
        if let Some(p) = self.pending {
            return Err(Error::Unsupported(format!("run() called with an uncompleted read: {p:?}")));
        }
        if let Some((gpa, size, data)) = self.write_back.take() {
            return Ok(Exit::MmioWrite { gpa, size, data });
        }
        let mut ctx = WHV_RUN_VP_EXIT_CONTEXT::default();
        api("WHvRunVirtualProcessor", unsafe {
            WHvRunVirtualProcessor(
                self.partition.0,
                self.index,
                &mut ctx as *mut _ as *mut c_void,
                size_of::<WHV_RUN_VP_EXIT_CONTEXT>() as u32,
            )
        })?;
        match ctx.ExitReason {
            WHvRunVpExitReasonX64IoPortAccess => self.handle_io(&ctx),
            WHvRunVpExitReasonMemoryAccess => self.handle_mmio(&ctx),
            WHvRunVpExitReasonX64Cpuid => self.handle_cpuid(&ctx),
            WHvRunVpExitReasonException => self.handle_exception(&ctx),
            WHvRunVpExitReasonX64ApicEoi => Ok(Exit::Eoi { vector: unsafe { ctx.Anonymous.ApicEoi.InterruptVector } as u8 }),
            WHvRunVpExitReasonX64Halt => Ok(Exit::Halt),
            WHvRunVpExitReasonCanceled => Ok(Exit::Canceled),
            WHvRunVpExitReasonUnrecoverableException => {
                Ok(Exit::Shutdown(format!("triple fault / unrecoverable exception at rip {:#x}", ctx.VpContext.Rip)))
            }
            WHvRunVpExitReasonInvalidVpRegisterValue => Ok(Exit::Shutdown("invalid VP register state".into())),
            other => Ok(Exit::Shutdown(format!("unhandled WHP exit reason {} at rip {:#x}", other.0, ctx.VpContext.Rip))),
        }
    }

    fn complete_read(&mut self, value: u64) -> Result<()> {
        match self.pending.take() {
            Some(PendingRead::Io { size, rax, next_rip }) => {
                let new = match size {
                    1 => (rax & !0xFF) | (value & 0xFF),
                    2 => (rax & !0xFFFF) | (value & 0xFFFF),
                    _ => value & 0xFFFF_FFFF,
                };
                self.set(&[(WHvX64RegisterRax, new), (WHvX64RegisterRip, next_rip)])
            }
            Some(PendingRead::Mmio { dst, size, sign_extend, next_rip }) => {
                let name = gpr_name(dst)?;
                let old = if dst.size() < 4 { self.get64(name)? } else { 0 };
                let v = mmio::extend(value, size, sign_extend);
                self.set(&[(name, mmio::merge_register(dst, old, v)), (WHvX64RegisterRip, next_rip)])
            }
            Some(PendingRead::Copy { size, rep, next_rip }) => {
                self.guest_memory(self.get64(WHvX64RegisterRdi)?, &mut value.to_le_bytes()[..size as usize], true)?;
                self.next_element(size, rep, true, true, next_rip)
            }
            Some(PendingRead::IoString { size, rep, next_rip }) => {
                self.guest_memory(self.get64(WHvX64RegisterRdi)?, &mut value.to_le_bytes()[..size as usize], true)?;
                self.next_element(size, rep, false, true, next_rip)
            }
            Some(PendingRead::Compute { alu, other, size, to, gpa, next_rip }) => {
                let reversed = matches!(to, Target::Register(_) | Target::FlagsReversed);
                let (a, b) = if reversed { (other, value) } else { (value, other) };
                let (result, flags) = mmio::compute(alu, a, b, size, self.get64(WHvX64RegisterRflags)?);
                match to {
                    Target::Register(dst) => {
                        let name = gpr_name(dst)?;
                        self.set(&[(name, mmio::merge_register(dst, self.get64(name)?, result))])?;
                    }
                    Target::Memory => self.write_back = Some((gpa, size, result)),
                    Target::Flags | Target::FlagsReversed => {}
                }
                self.set(&[(WHvX64RegisterRflags, flags), (WHvX64RegisterRip, next_rip)])
            }
            None => Err(Error::Unsupported("complete_read without a pending read".into())),
        }
    }

    fn regs(&self) -> Result<Regs> {
        let mut names = [WHvX64RegisterRax; 23];
        names[..GPR_NAMES.len()].copy_from_slice(&GPR_NAMES);
        names[16..].copy_from_slice(&[
            WHvX64RegisterRip,
            WHvX64RegisterRflags,
            WHvX64RegisterCr0,
            WHvX64RegisterCr3,
            WHvX64RegisterCr4,
            WHvX64RegisterEfer,
            WHvX64RegisterCs,
        ]);
        let v = self.get(&names)?;
        let r = |i: usize| unsafe { v[i].Reg64 };
        let cs = unsafe { v[22].Segment };
        Ok(Regs {
            rax: r(0),
            rcx: r(1),
            rdx: r(2),
            rbx: r(3),
            rsp: r(4),
            rbp: r(5),
            rsi: r(6),
            rdi: r(7),
            r8: r(8),
            r9: r(9),
            r10: r(10),
            r11: r(11),
            r12: r(12),
            r13: r(13),
            r14: r(14),
            r15: r(15),
            rip: r(16),
            rflags: r(17),
            cr0: r(18),
            cr3: r(19),
            cr4: r(20),
            efer: r(21),
            cs_selector: cs.Selector,
            cs_base: cs.Base,
        })
    }

    fn kicker(&self) -> VcpuKicker {
        let partition = Arc::downgrade(&self.partition);
        let index = self.index;
        VcpuKicker::new(move || {
            if let Some(p) = partition.upgrade() {
                let _ = unsafe { WHvCancelRunVirtualProcessor(p.0, index, 0) };
            }
        })
    }
}

impl Drop for WhpVcpu {
    fn drop(&mut self) {
        unsafe {
            let _ = WHvDeleteVirtualProcessor(self.partition.0, self.index);
        }
    }
}

struct WhpDoorbell {
    partition: Arc<Partition>,
    data: WHV_DOORBELL_MATCH_DATA,
    event: HANDLE,
    registered: std::sync::atomic::AtomicBool,
}

// Event handles may be waited on and signaled from any thread.
unsafe impl Send for WhpDoorbell {}
unsafe impl Sync for WhpDoorbell {}

impl Doorbell for WhpDoorbell {
    fn unregister(&self) {
        if self.registered.swap(false, std::sync::atomic::Ordering::SeqCst) {
            unsafe {
                let _ = WHvUnregisterPartitionDoorbellEvent(self.partition.0, &self.data);
            }
        }
    }
    fn wait(&self, timeout_ms: u32) -> bool {
        unsafe { WaitForSingleObject(self.event, timeout_ms) == WAIT_OBJECT_0 }
    }
    fn wake(&self) {
        unsafe {
            let _ = SetEvent(self.event);
        }
    }
}

impl Drop for WhpDoorbell {
    fn drop(&mut self) {
        self.unregister();
        unsafe {
            let _ = CloseHandle(self.event);
        }
    }
}

/// Hyper-V synthetic features we want (bit numbers of WHV_SYNTHETIC_PROCESSOR_FEATURES).
/// Linux then uses the reference TSC page as clocksource (no exits to read the time),
/// direct-mode synthetic timers, the TSC/APIC frequency MSRs instead of calibrating
/// against emulated timers, and paravirtual TLB flush / IPI hypercalls.
const WANTED_SYNTHETIC_FEATURES: &[u32] = &[
    0,  // HypervisorPresent
    1,  // Hv1
    2,  // AccessVpRunTimeReg
    3,  // AccessPartitionReferenceCounter
    4,  // AccessSynicRegs
    5,  // AccessSyntheticTimerRegs
    6,  // AccessIntrCtrlRegs
    7,  // AccessHypercallRegs
    8,  // AccessVpIndex
    9,  // AccessPartitionReferenceTsc
    11, // AccessFrequencyRegs
    18, // FastHypercallOutput
    22, // DirectSyntheticTimers
    24, // ExtendedProcessorMasks
    25, // TbFlushHypercalls
    26, // SyntheticClusterIpi
    27, // NotifyLongSpinWait
];

fn enable_enlightenments(handle: WHV_PARTITION_HANDLE) {
    let mut cap = WHV_CAPABILITY::default();
    let mut written = 0u32;
    let supported = unsafe {
        WHvGetCapability(
            WHvCapabilityCodeSyntheticProcessorFeaturesBanks,
            &mut cap as *mut _ as *mut c_void,
            size_of::<WHV_CAPABILITY>() as u32,
            Some(&mut written),
        )
        .map(|_| cap.SyntheticProcessorFeaturesBanks.Anonymous.AsUINT64[0])
    };
    let supported = match supported {
        Ok(s) => s,
        Err(e) => {
            log::warn!("synthetic processor features unavailable: {e}");
            return;
        }
    };
    let wanted = WANTED_SYNTHETIC_FEATURES.iter().fold(0u64, |m, b| m | 1 << b);
    let mut banks = WHV_SYNTHETIC_PROCESSOR_FEATURES_BANKS { BanksCount: 1, ..Default::default() };
    banks.Anonymous.AsUINT64 = [wanted & supported];
    let r = unsafe {
        WHvSetPartitionProperty(
            handle,
            WHvPartitionPropertyCodeSyntheticProcessorFeaturesBanks,
            &banks as *const _ as *const c_void,
            size_of::<WHV_SYNTHETIC_PROCESSOR_FEATURES_BANKS>() as u32,
        )
    };
    match r {
        Ok(()) => log::info!("Hyper-V enlightenments enabled: {:#x} (supported {supported:#x})", wanted & supported),
        Err(e) => log::warn!("could not enable enlightenments: {e}"),
    }
}
