//! What this PC has left.

use std::path::Path;

use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::core::HSTRING;

/// Total and free memory in MiB.
pub fn memory_mib() -> (u64, u64) {
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: `m` is a valid MEMORYSTATUSEX with its length set.
    if unsafe { GlobalMemoryStatusEx(&mut m) }.is_ok() { (m.ullTotalPhys >> 20, m.ullAvailPhys >> 20) } else { (8192, 4096) }
}

/// Free bytes on the drive of the directory `dir`.
pub fn free_disk(dir: &Path) -> Option<u64> {
    let mut free = 0;
    // SAFETY: `free` outlives the call.
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(dir), Some(&mut free), None, None) }.ok()?;
    Some(free)
}
