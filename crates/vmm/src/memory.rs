//! Guest physical memory backed by host memory that takes no space until it is used.

use std::ptr::NonNull;

use anyhow::{Context, Result, bail};

/// One page-aligned host allocation, freed on drop.
pub struct HostRegion {
    ptr: NonNull<u8>,
    size: usize,
}

// The region is plain memory shared with the guest; synchronization is the guest's
// and the device models' business (same as real DMA).
unsafe impl Send for HostRegion {}
unsafe impl Sync for HostRegion {}

impl HostRegion {
    pub fn new(size: usize) -> Result<Self> {
        let ptr = NonNull::new(allocate(size)).with_context(|| format!("allocating {size} bytes failed: {}", std::io::Error::last_os_error()))?;
        Ok(Self { ptr, size })
    }

    pub fn as_ptr(&self) -> *mut u8 {
        self.ptr.as_ptr()
    }

    pub fn size(&self) -> usize {
        self.size
    }
}

impl Drop for HostRegion {
    fn drop(&mut self) {
        // SAFETY: from `allocate`, with this size.
        unsafe { free(self.ptr.as_ptr(), self.size) }
    }
}

/// Zeroed pages, or null.
#[cfg(windows)]
fn allocate(size: usize) -> *mut u8 {
    use windows::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
    // SAFETY: a new allocation touches nothing that exists.
    unsafe { VirtualAlloc(None, size, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) }.cast()
}

#[cfg(windows)]
unsafe fn free(p: *mut u8, _size: usize) {
    use windows::Win32::System::Memory::{MEM_RELEASE, VirtualFree};
    // SAFETY: the caller's promise.
    let _ = unsafe { VirtualFree(p.cast(), 0, MEM_RELEASE) };
}

/// Zeroed pages, or null.
#[cfg(unix)]
fn allocate(size: usize) -> *mut u8 {
    // SAFETY: a new mapping touches nothing that exists.
    let p = unsafe { libc::mmap(std::ptr::null_mut(), size, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE, -1, 0) };
    if p == libc::MAP_FAILED { std::ptr::null_mut() } else { p.cast() }
}

#[cfg(unix)]
unsafe fn free(p: *mut u8, size: usize) {
    // SAFETY: the caller's promise.
    unsafe { libc::munmap(p.cast(), size) };
}

pub struct GuestRegion {
    pub gpa: u64,
    pub host: HostRegion,
}

/// Guest RAM (and ROM) as seen by device models doing DMA.
#[derive(Default)]
pub struct GuestMemory {
    regions: Vec<GuestRegion>,
}

impl GuestMemory {
    pub fn add(&mut self, gpa: u64, host: HostRegion) {
        self.regions.push(GuestRegion { gpa, host });
        self.regions.sort_by_key(|r| r.gpa);
    }

    pub fn regions(&self) -> &[GuestRegion] {
        &self.regions
    }

    /// Host pointer for `[gpa, gpa+len)` if it lies entirely inside one region.
    pub fn host_ptr(&self, gpa: u64, len: usize) -> Option<*mut u8> {
        let r = self.regions.iter().find(|r| gpa >= r.gpa && gpa - r.gpa < r.host.size() as u64)?;
        let off = (gpa - r.gpa) as usize;
        (off.checked_add(len)? <= r.host.size()).then(|| unsafe { r.host.as_ptr().add(off) })
    }

    pub fn read(&self, gpa: u64, buf: &mut [u8]) -> Result<()> {
        let Some(p) = self.host_ptr(gpa, buf.len()) else { bail!("guest read outside RAM: {gpa:#x}+{}", buf.len()) };
        unsafe { std::ptr::copy_nonoverlapping(p, buf.as_mut_ptr(), buf.len()) };
        Ok(())
    }

    pub fn write(&self, gpa: u64, buf: &[u8]) -> Result<()> {
        let Some(p) = self.host_ptr(gpa, buf.len()) else { bail!("guest write outside RAM: {gpa:#x}+{}", buf.len()) };
        unsafe { std::ptr::copy_nonoverlapping(buf.as_ptr(), p, buf.len()) };
        Ok(())
    }
}
