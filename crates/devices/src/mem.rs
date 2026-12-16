//! Access to guest memory for devices that do DMA (virtio).

use std::sync::atomic::{Ordering, fence};

/// Implemented by the VMM's guest memory. Returned pointers must stay valid for the VM's life.
pub trait GuestMemoryAccess: Send + Sync {
    fn host_ptr(&self, gpa: u64, len: usize) -> Option<*mut u8>;
}

#[derive(Debug, thiserror::Error)]
#[error("guest address {gpa:#x}+{len:#x} is not RAM")]
pub struct BadAddress {
    pub gpa: u64,
    pub len: usize,
}

pub trait GuestMemoryExt: GuestMemoryAccess {
    fn read_bytes(&self, gpa: u64, buf: &mut [u8]) -> Result<(), BadAddress> {
        let p = self.host_ptr(gpa, buf.len()).ok_or(BadAddress { gpa, len: buf.len() })?;
        unsafe { std::ptr::copy_nonoverlapping(p, buf.as_mut_ptr(), buf.len()) };
        Ok(())
    }

    fn write_bytes(&self, gpa: u64, buf: &[u8]) -> Result<(), BadAddress> {
        let p = self.host_ptr(gpa, buf.len()).ok_or(BadAddress { gpa, len: buf.len() })?;
        unsafe { std::ptr::copy_nonoverlapping(buf.as_ptr(), p, buf.len()) };
        Ok(())
    }

    fn read_u16(&self, gpa: u64) -> Result<u16, BadAddress> {
        let mut b = [0u8; 2];
        self.read_bytes(gpa, &mut b)?;
        Ok(u16::from_le_bytes(b))
    }

    fn read_u32(&self, gpa: u64) -> Result<u32, BadAddress> {
        let mut b = [0u8; 4];
        self.read_bytes(gpa, &mut b)?;
        Ok(u32::from_le_bytes(b))
    }

    fn read_u64(&self, gpa: u64) -> Result<u64, BadAddress> {
        let mut b = [0u8; 8];
        self.read_bytes(gpa, &mut b)?;
        Ok(u64::from_le_bytes(b))
    }

    fn write_u16(&self, gpa: u64, v: u16) -> Result<(), BadAddress> {
        self.write_bytes(gpa, &v.to_le_bytes())
    }

    fn write_u32(&self, gpa: u64, v: u32) -> Result<(), BadAddress> {
        self.write_bytes(gpa, &v.to_le_bytes())
    }
}

impl<T: GuestMemoryAccess + ?Sized> GuestMemoryExt for T {}

/// Full barrier between guest-visible memory accesses (ring index vs. ring contents).
pub fn barrier() {
    fence(Ordering::SeqCst);
}

/// Simple Vec-backed guest memory for unit tests.
#[cfg(test)]
pub struct TestMemory(pub std::cell::UnsafeCell<Vec<u8>>);

#[cfg(test)]
unsafe impl Sync for TestMemory {}

#[cfg(test)]
impl TestMemory {
    pub fn new(size: usize) -> Self {
        Self(std::cell::UnsafeCell::new(vec![0; size]))
    }
}

#[cfg(test)]
impl GuestMemoryAccess for TestMemory {
    fn host_ptr(&self, gpa: u64, len: usize) -> Option<*mut u8> {
        let v = unsafe { &mut *self.0.get() };
        let end = (gpa as usize).checked_add(len)?;
        (end <= v.len()).then(|| unsafe { v.as_mut_ptr().add(gpa as usize) })
    }
}
