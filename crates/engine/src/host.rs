//! What this PC has left.

use std::path::Path;

/// Total and free memory in MiB.
#[cfg(windows)]
pub fn memory_mib() -> (u64, u64) {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: `m` is a valid MEMORYSTATUSEX with its length set.
    if unsafe { GlobalMemoryStatusEx(&mut m) }.is_ok() { (m.ullTotalPhys >> 20, m.ullAvailPhys >> 20) } else { (8192, 4096) }
}

/// Free bytes on the drive of the directory `dir`.
#[cfg(windows)]
pub fn free_disk(dir: &Path) -> Option<u64> {
    use windows::{Win32::Storage::FileSystem::GetDiskFreeSpaceExW, core::HSTRING};
    let mut free = 0;
    // SAFETY: `free` outlives the call.
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(dir), Some(&mut free), None, None) }.ok()?;
    Some(free)
}

/// Total and free memory in MiB.
#[cfg(unix)]
pub fn memory_mib() -> (u64, u64) {
    let text = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let mib = |name: &str| {
        let line = text.lines().find_map(|l| l.strip_prefix(name))?;
        line.split_whitespace().next()?.parse::<u64>().ok().map(|kib| kib >> 10)
    };
    mib("MemTotal:").zip(mib("MemAvailable:")).unwrap_or((8192, 4096))
}

/// Free bytes on the drive of the directory `dir`.
#[cfg(unix)]
pub fn free_disk(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let dir = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    // SAFETY: `statvfs64` is plain data that the call fills in, and `dir` ends in a zero.
    unsafe {
        let mut s: libc::statvfs64 = std::mem::zeroed();
        (libc::statvfs64(dir.as_ptr(), &mut s) == 0).then(|| s.f_bavail.saturating_mul(s.f_frsize))
    }
}
