//! Block device abstraction shared by GPT/FAT code.
use alloc::vec::Vec;

pub const SECTOR: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IoError;

pub trait BlockRead {
    /// Number of 512-byte sectors.
    fn sectors(&self) -> u64;
    /// Reads `buf.len() / 512` sectors starting at `lba`. `buf.len()` is a multiple of 512.
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), IoError>;
    /// Writes `buf.len() / 512` sectors starting at `lba`.
    fn write(&mut self, _lba: u64, _buf: &[u8]) -> Result<(), IoError> {
        Err(IoError)
    }
    /// Makes finished writes durable.
    fn flush(&mut self) -> Result<(), IoError> {
        Ok(())
    }
}

/// In-memory device (tests, or a sub-range wrapper).
pub struct MemDisk(pub Vec<u8>);

impl BlockRead for MemDisk {
    fn sectors(&self) -> u64 {
        (self.0.len() / SECTOR) as u64
    }
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), IoError> {
        let s = (lba as usize).checked_mul(SECTOR).ok_or(IoError)?;
        let e = s.checked_add(buf.len()).ok_or(IoError)?;
        buf.copy_from_slice(self.0.get(s..e).ok_or(IoError)?);
        Ok(())
    }
}

/// A window `[start, start+len)` of another device (a partition).
pub struct Partition<'a, D: BlockRead + ?Sized> {
    pub dev: &'a mut D,
    pub start: u64,
    pub len: u64,
}

impl<D: BlockRead + ?Sized> BlockRead for Partition<'_, D> {
    fn sectors(&self) -> u64 {
        self.len
    }
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), IoError> {
        let n = (buf.len() / SECTOR) as u64;
        if lba.checked_add(n).ok_or(IoError)? > self.len {
            return Err(IoError);
        }
        self.dev.read(self.start + lba, buf)
    }
}

/// Owning partition window.
pub struct SubDevice<D: BlockRead> {
    pub dev: D,
    pub start: u64,
    pub len: u64,
}

impl<D: BlockRead> BlockRead for SubDevice<D> {
    fn sectors(&self) -> u64 {
        self.len
    }
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), IoError> {
        let n = (buf.len() / SECTOR) as u64;
        if lba.checked_add(n).ok_or(IoError)? > self.len {
            return Err(IoError);
        }
        self.dev.read(self.start + lba, buf)
    }
}

/// Shared handle so several partitions/filesystems can use one disk.
impl<D: BlockRead> BlockRead for alloc::rc::Rc<core::cell::RefCell<D>> {
    fn sectors(&self) -> u64 {
        self.borrow().sectors()
    }
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), IoError> {
        self.borrow_mut().read(lba, buf)
    }
    fn write(&mut self, lba: u64, buf: &[u8]) -> Result<(), IoError> {
        self.borrow_mut().write(lba, buf)
    }
    fn flush(&mut self) -> Result<(), IoError> {
        self.borrow_mut().flush()
    }
}
