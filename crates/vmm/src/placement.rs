//! Where vCPU threads run on the host.
//!
//! Left alone, Windows often runs two busy vCPU threads on the two hardware threads (SMT siblings) of one physical
//! core while other cores sit idle, so each gets about half a core. Measured on a Ryzen 5 7600 (6 cores / 12 threads),
//! Alpine guest with 4 vCPUs, 4 busy threads: ~7,150 primes-events/s left alone, ~9,550 with every vCPU tied to a core
//! of its own (sysbench: ~6,000 → ~7,600). An *ideal processor* hint alone changed nothing, so each vCPU thread is
//! restricted to the logical processors of one physical core (it can still use either SMT sibling of that core).
//!
//! Cores are handed out round-robin across the whole process, so several VMs in one process (the GUI) spread over
//! different cores instead of all landing on the first ones. With more vCPUs than cores, cores are shared again.
//! `SHARPNESSVM_NO_PLACEMENT=1` turns all of this off.

#[cfg(windows)]
use std::sync::atomic::{AtomicUsize, Ordering};

/// Next core to hand out (process-wide).
#[cfg(windows)]
static NEXT_CORE: AtomicUsize = AtomicUsize::new(0);

/// Every physical core: (group, mask of its logical processors).
#[cfg(windows)]
fn cores() -> Vec<(u16, usize)> {
    use windows::Win32::System::SystemInformation::{
        GetLogicalProcessorInformationEx, RelationProcessorCore, SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
    };
    let mut len = 0u32;
    // the first call only reports the size it needs
    let _ = unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, None, &mut len) };
    if len == 0 {
        return Vec::new();
    }
    // u64 storage keeps the records aligned
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    let base = buf.as_mut_ptr() as *mut u8;
    if unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, Some(base as *mut SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX), &mut len) }
        .is_err()
    {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut off = 0usize;
    while off < len as usize {
        let rec = unsafe { &*(base.add(off) as *const SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX) };
        if rec.Relationship == RelationProcessorCore {
            let ga = unsafe { rec.Anonymous.Processor.GroupMask[0] };
            if ga.Mask != 0 {
                out.push((ga.Group, ga.Mask));
            }
        }
        if rec.Size == 0 {
            break;
        }
        off += rec.Size as usize;
    }
    out
}

/// Restricts the calling thread (vCPU `index`) to one physical core. Failures are only logged: the VM runs either way.
#[cfg(windows)]
pub fn place_vcpu_thread(index: usize) {
    use windows::Win32::System::SystemInformation::GROUP_AFFINITY;
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadGroupAffinity};
    if std::env::var_os("SHARPNESSVM_NO_PLACEMENT").is_some() {
        return;
    }
    let cores = cores();
    if cores.is_empty() {
        return;
    }
    let (group, mask) = cores[NEXT_CORE.fetch_add(1, Ordering::Relaxed) % cores.len()];
    let ga = GROUP_AFFINITY { Mask: mask, Group: group, Reserved: [0; 3] };
    if unsafe { SetThreadGroupAffinity(GetCurrentThread(), &ga, None) }.as_bool() {
        log::debug!("vcpu{index}: core {group}:{mask:#x} ({} cores)", cores.len());
    } else {
        log::warn!("vcpu{index}: SetThreadGroupAffinity failed: {}", std::io::Error::last_os_error());
    }
}

/// Linux spreads busy threads over the cores by itself.
#[cfg(not(windows))]
pub fn place_vcpu_thread(_index: usize) {}

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn finds_cores() {
        let c = super::cores();
        assert!(!c.is_empty());
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
        assert!(c.len() <= threads);
        // cores never overlap
        for (i, a) in c.iter().enumerate() {
            for b in &c[i + 1..] {
                assert!(a.0 != b.0 || a.1 & b.1 == 0);
            }
        }
    }
}
