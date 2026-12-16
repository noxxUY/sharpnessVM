//! Guest physical memory backed by host `VirtualAlloc` allocations.

use std::ptr::NonNull;

use anyhow::{Context, Result, bail};
use windows::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};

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
        // MEM_COMMIT pages are demand-zero: untouched guest RAM costs no physical memory.
        let p = unsafe { VirtualAlloc(None, size, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) } as *mut u8;
        let ptr = NonNull::new(p).with_context(|| format!("VirtualAlloc of {size} bytes failed"))?;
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
        unsafe {
            let _ = VirtualFree(self.ptr.as_ptr() as _, 0, MEM_RELEASE);
        }
    }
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
