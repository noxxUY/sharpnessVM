//! virtio-blk (device type 2).

use std::sync::Arc;
use std::{cell::RefCell, thread_local};

use super::queue::{DescChain, Queue};
use super::{QueueProcessor, VIRTIO_F_RING_INDIRECT_DESC, VIRTIO_F_VERSION_1, VirtioDevice};
use crate::bus::from_u64;
use crate::mem::{GuestMemoryAccess, GuestMemoryExt};

pub const SECTOR: u64 = 512;

const F_SEG_MAX: u64 = 1 << 2;
const F_RO: u64 = 1 << 5;
const F_BLK_SIZE: u64 = 1 << 6;
const F_FLUSH: u64 = 1 << 9;
const F_MQ: u64 = 1 << 12;

const T_IN: u32 = 0;
const T_OUT: u32 = 1;
const T_FLUSH: u32 = 4;
const T_GET_ID: u32 = 8;

const S_OK: u8 = 0;
const S_IOERR: u8 = 1;
const S_UNSUPP: u8 = 2;

const SEG_MAX: u32 = 254;
const DIRECT_MIN: usize = 64 * 1024;
const BOUNCE_MAX: usize = 1024 * 1024;
/// Data of one request. Drivers ask for a few megabytes at most; without a limit one chain is terabytes of I/O that
/// a stop has to wait for.
const MAX_REQUEST: u64 = 64 << 20;

thread_local! { static BOUNCE: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) }; }

/// Storage behind a virtio-blk device. Positioned I/O so it can be shared across threads.
pub trait BlockBackend: Send + Sync {
    fn len(&self) -> u64;
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<()>;
    fn write_at(&self, offset: u64, buf: &[u8]) -> std::io::Result<()>;
    fn flush(&self) -> std::io::Result<()>;
    /// The guest no longer needs this range: it reads as zeros afterwards and may stop using space on the host.
    fn discard(&self, _offset: u64, _len: u64) -> std::io::Result<()> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

impl BlockBackend for std::fs::File {
    fn len(&self) -> u64 {
        self.metadata().map(|m| m.len()).unwrap_or(0)
    }
    fn read_at(&self, mut offset: u64, mut buf: &mut [u8]) -> std::io::Result<()> {
        while !buf.is_empty() {
            let n = match read_some(self, buf, offset) {
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                r => r?,
            };
            if n == 0 {
                // Past EOF of a sparse/short image: reads as zeros.
                buf.fill(0);
                break;
            }
            offset += n as u64;
            buf = &mut buf[n..];
        }
        Ok(())
    }
    fn write_at(&self, mut offset: u64, mut buf: &[u8]) -> std::io::Result<()> {
        while !buf.is_empty() {
            let n = match write_some(self, buf, offset) {
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                r => r?,
            };
            if n == 0 {
                return Err(std::io::ErrorKind::WriteZero.into());
            }
            offset += n as u64;
            buf = &buf[n..];
        }
        Ok(())
    }
    fn flush(&self) -> std::io::Result<()> {
        self.sync_data()
    }
    fn discard(&self, offset: u64, len: u64) -> std::io::Result<()> {
        punch(self, offset, len)
    }
}

#[cfg(windows)]
use std::os::windows::fs::FileExt as _;

#[cfg(windows)]
fn read_some(file: &std::fs::File, buf: &mut [u8], offset: u64) -> std::io::Result<usize> {
    file.seek_read(buf, offset)
}

#[cfg(windows)]
fn write_some(file: &std::fs::File, buf: &[u8], offset: u64) -> std::io::Result<usize> {
    file.seek_write(buf, offset)
}

#[cfg(unix)]
fn read_some(file: &std::fs::File, buf: &mut [u8], offset: u64) -> std::io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, buf, offset)
}

#[cfg(unix)]
fn write_some(file: &std::fs::File, buf: &[u8], offset: u64) -> std::io::Result<usize> {
    std::os::unix::fs::FileExt::write_at(file, buf, offset)
}

/// Makes the range zeros that take no space.
#[cfg(windows)]
fn punch(file: &std::fs::File, offset: u64, len: u64) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Ioctl::{FILE_ZERO_DATA_INFORMATION, FSCTL_SET_ZERO_DATA};
    let range = FILE_ZERO_DATA_INFORMATION { FileOffset: offset as i64, BeyondFinalZero: (offset + len) as i64 };
    let mut returned = 0;
    // SAFETY: the handle is open for as long as `file`, and the input buffer has the size given.
    unsafe {
        DeviceIoControl(
            HANDLE(file.as_raw_handle()),
            FSCTL_SET_ZERO_DATA,
            Some((&raw const range).cast()),
            size_of_val(&range) as u32,
            None,
            0,
            Some(&mut returned),
            None,
        )
    }?;
    Ok(())
}

/// Makes the range zeros that take no space.
#[cfg(unix)]
fn punch(file: &std::fs::File, offset: u64, len: u64) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    if len == 0 {
        return Ok(());
    }
    let (Ok(offset), Ok(len)) = (offset.try_into(), len.try_into()) else { return Err(std::io::ErrorKind::InvalidInput.into()) };
    // SAFETY: plain system call.
    match unsafe { libc::fallocate64(file.as_raw_fd(), libc::FALLOC_FL_PUNCH_HOLE | libc::FALLOC_FL_KEEP_SIZE, offset, len) } {
        0 => Ok(()),
        _ => Err(std::io::Error::last_os_error()),
    }
}

/// A disk image opened through several file handles. Windows runs I/O on one synchronous
/// handle one request at a time, so parallel virtqueues need a handle each to overlap.
pub struct FileBackend {
    files: Vec<std::sync::Mutex<std::fs::File>>,
    len: u64,
}

impl FileBackend {
    pub fn open(path: impl AsRef<std::path::Path>, read_only: bool, handles: usize) -> std::io::Result<Self> {
        Self::from_files(Self::open_files(path, read_only, handles)?, read_only)
    }

    /// The first half of [`FileBackend::open`], for a program that opens the image for another one.
    pub fn open_files(path: impl AsRef<std::path::Path>, read_only: bool, handles: usize) -> std::io::Result<Vec<std::fs::File>> {
        (0..handles.max(1))
            .map(|_| {
                let mut o = std::fs::OpenOptions::new();
                o.read(true).write(!read_only);
                // Others may read and write (our own extra handles, a snapshot copy), but nobody may delete,
                // rename or replace the image while the VM uses it (snapshot restore relies on this).
                #[cfg(windows)]
                {
                    use std::os::windows::fs::OpenOptionsExt;
                    const FILE_SHARE_READ: u32 = 1;
                    const FILE_SHARE_WRITE: u32 = 2;
                    o.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
                }
                o.open(path.as_ref())
            })
            .collect()
    }

    /// Takes the image for this process. `files`, one at least, are all of the same image.
    pub fn from_files(files: Vec<std::fs::File>, read_only: bool) -> std::io::Result<Self> {
        let first = files.first().ok_or(std::io::ErrorKind::InvalidInput)?;
        claim(first, read_only)?;
        let len = first.metadata()?.len();
        Ok(Self { files: files.into_iter().map(std::sync::Mutex::new).collect(), len })
    }

    /// The last check before the host file. Without it a write past the end makes the file grow, and Windows takes
    /// offset `u64::MAX` as "append".
    fn check_range(&self, offset: u64, len: u64) -> std::io::Result<()> {
        match offset.checked_add(len) {
            Some(end) if end <= self.len => Ok(()),
            _ => Err(std::io::ErrorKind::InvalidInput.into()),
        }
    }

    /// Runs `f` on a free handle (or waits for one).
    fn with_file<R>(&self, f: impl FnOnce(&std::fs::File) -> R) -> R {
        for m in &self.files {
            if let Ok(file) = m.try_lock() {
                return f(&file);
            }
        }
        // All busy: spread waiters by thread so they don't pile onto one handle.
        let i = thread_slot() % self.files.len();
        f(&self.files[i].lock().unwrap())
    }
}

/// Keeps two VMs from writing to the same image, which destroys its file system: a writer wants it alone, readers can
/// share it. Windows drops the lock with the handle, also if the process dies. The locked byte is far past the end of
/// any image, so ordinary reads and writes (a snapshot copy) never meet it.
#[cfg(windows)]
fn claim(file: &std::fs::File, read_only: bool) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{ERROR_LOCK_VIOLATION, HANDLE};
    use windows::Win32::Storage::FileSystem::{LOCK_FILE_FLAGS, LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx};
    use windows::Win32::System::IO::{OVERLAPPED, OVERLAPPED_0, OVERLAPPED_0_0};
    let mode = if read_only { LOCK_FILE_FLAGS(0) } else { LOCKFILE_EXCLUSIVE_LOCK };
    let at = OVERLAPPED_0 { Anonymous: OVERLAPPED_0_0 { Offset: 0, OffsetHigh: 0x7FFF_FFFF } };
    let mut ov = OVERLAPPED { Anonymous: at, ..Default::default() };
    // SAFETY: the handle is open for as long as `file`, and `ov` outlives the call, which does not wait.
    unsafe { LockFileEx(HANDLE(file.as_raw_handle()), mode | LOCKFILE_FAIL_IMMEDIATELY, None, 1, 0, &mut ov) }.map_err(|e| {
        if e.code() == ERROR_LOCK_VIOLATION.to_hresult() {
            std::io::Error::new(std::io::ErrorKind::ResourceBusy, "another running VM uses this disk")
        } else {
            e.into()
        }
    })
}

/// The lock lasts as long as the file is open. Only the programs that ask for it notice it; ours do.
#[cfg(unix)]
fn claim(file: &std::fs::File, read_only: bool) -> std::io::Result<()> {
    use std::fs::TryLockError;
    match if read_only { file.try_lock_shared() } else { file.try_lock() } {
        Ok(()) => Ok(()),
        Err(TryLockError::WouldBlock) => Err(std::io::Error::new(std::io::ErrorKind::ResourceBusy, "another running VM uses this disk")),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

fn thread_slot() -> usize {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::thread::current().id().hash(&mut h);
    h.finish() as usize
}

impl BlockBackend for FileBackend {
    fn len(&self) -> u64 {
        self.len
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
        self.check_range(offset, buf.len() as u64)?;
        self.with_file(|f| f.read_at(offset, buf))
    }
    fn write_at(&self, offset: u64, buf: &[u8]) -> std::io::Result<()> {
        self.check_range(offset, buf.len() as u64)?;
        self.with_file(|f| f.write_at(offset, buf))
    }
    fn flush(&self) -> std::io::Result<()> {
        self.with_file(|f| f.sync_data())
    }
    fn discard(&self, offset: u64, len: u64) -> std::io::Result<()> {
        self.check_range(offset, len)?;
        self.with_file(|f| f.discard(offset, len))
    }
}

pub struct VirtioBlk {
    core: Arc<BlkCore>,
    queues: u16,
}

/// Request handling, shared by every queue (and thread) of one disk.
struct BlkCore {
    backend: Arc<dyn BlockBackend>,
    read_only: bool,
    id: [u8; 20],
}

impl VirtioBlk {
    pub fn new(backend: Arc<dyn BlockBackend>, read_only: bool, serial: &str) -> Self {
        let mut id = [0u8; 20];
        let n = serial.len().min(20);
        id[..n].copy_from_slice(&serial.as_bytes()[..n]);
        Self { core: Arc::new(BlkCore { backend, read_only, id }), queues: 1 }
    }

    /// Request queues (VIRTIO_BLK_F_MQ). One per vCPU lets requests run in parallel.
    pub fn with_queues(mut self, queues: u16) -> Self {
        self.queues = queues.clamp(1, 64);
        self
    }
}

impl BlkCore {
    fn handle(&self, chain: &DescChain, mem: &dyn GuestMemoryAccess) -> (u8, u32) {
        let descs = &chain.descs;
        let (Some(first), Some(last)) = (descs.first(), descs.last()) else {
            return (S_IOERR, 0);
        };
        if first.write || first.len < 16 || !last.write || last.len < 1 || descs.len() < 2 {
            return (S_IOERR, 0);
        }
        let (Ok(ty), Ok(sector)) = (mem.read_u32(first.addr), mem.read_u64(first.addr.saturating_add(8))) else {
            return (S_IOERR, 0);
        };
        let data = &descs[1..descs.len() - 1];
        let Some(offset) = sector.checked_mul(SECTOR) else {
            return finish_status(mem, last, S_IOERR, 0);
        };
        if data.iter().map(|d| u64::from(d.len)).sum::<u64>() > MAX_REQUEST {
            return finish_status(mem, last, S_IOERR, 0);
        }
        let mut written = 0u32;
        let status = match ty {
            T_IN => transfer(self.backend.as_ref(), mem, data, true, offset, &mut written),
            T_OUT if self.read_only => S_IOERR,
            T_OUT => transfer(self.backend.as_ref(), mem, data, false, offset, &mut written),
            T_FLUSH => {
                // Windows refuses to flush a file that is not open for writing.
                if self.read_only || self.backend.flush().is_ok() {
                    S_OK
                } else {
                    S_IOERR
                }
            }
            T_GET_ID => match data.first() {
                Some(d) if d.write => {
                    let n = (d.len as usize).min(20);
                    if mem.write_bytes(d.addr, &self.id[..n]).is_ok() {
                        written = n as u32;
                        S_OK
                    } else {
                        S_IOERR
                    }
                }
                _ => S_IOERR,
            },
            _ => S_UNSUPP,
        };
        finish_status(mem, last, status, written)
    }
}

fn finish_status(mem: &dyn GuestMemoryAccess, last: &super::queue::Descriptor, status: u8, written: u32) -> (u8, u32) {
    if mem.write_bytes(last.addr, &[status]).is_err() {
        return (S_IOERR, written);
    }
    (status, written.saturating_add(1))
}

fn transfer(
    backend: &dyn BlockBackend,
    mem: &dyn GuestMemoryAccess,
    descs: &[super::queue::Descriptor],
    input: bool,
    mut offset: u64,
    written: &mut u32,
) -> u8 {
    BOUNCE.with(|slot| {
        let mut bounce = slot.borrow_mut();
        // A request that failed leaves its data behind.
        bounce.clear();
        if bounce.capacity() < BOUNCE_MAX {
            bounce.reserve_exact(BOUNCE_MAX);
        }
        let mut parts: Vec<(u64, usize)> = Vec::new();
        let mut status = S_OK;
        let mut i = 0;
        let flush = |bounce: &mut Vec<u8>, parts: &mut Vec<(u64, usize)>, offset: u64, written: &mut u32| -> bool {
            if bounce.is_empty() {
                return true;
            }
            let result = if input { backend.read_at(offset, &mut bounce[..]) } else { backend.write_at(offset, &bounce[..]) };
            if result.is_err() {
                return false;
            }
            if input {
                let mut start = 0;
                for &(addr, size) in parts.iter() {
                    let Some(p) = mem.host_ptr(addr, size) else {
                        return false;
                    };
                    unsafe { std::ptr::copy_nonoverlapping(bounce.as_ptr().add(start), p, size) };
                    *written = written.saturating_add(size as u32);
                    start += size;
                }
            }
            bounce.clear();
            parts.clear();
            true
        };
        while i < descs.len() {
            let d = descs[i];
            let good_dir = d.write == input;
            let end = offset.checked_add(d.len as u64);
            if !good_dir || end.is_none_or(|end| end > backend.len()) || mem.host_ptr(d.addr, d.len as usize).is_none() {
                let run_offset = offset - bounce.len() as u64;
                if !flush(&mut bounce, &mut parts, run_offset, written) {
                    status = S_IOERR;
                    break;
                }
                status = S_IOERR;
                break;
            }
            let mut count = 1usize;
            let mut total = d.len as usize;
            while i + count < descs.len() {
                let next = descs[i + count];
                let Some(prev_end) = descs[i + count - 1].addr.checked_add(descs[i + count - 1].len as u64) else {
                    break;
                };
                let Some(next_end) = offset.checked_add(total as u64).and_then(|x| x.checked_add(next.len as u64)) else {
                    break;
                };
                if next.write != input || next.addr != prev_end || next_end > backend.len() {
                    break;
                }
                let Some(new_total) = total.checked_add(next.len as usize) else {
                    break;
                };
                if mem.host_ptr(d.addr, new_total).is_none() {
                    break;
                }
                total = new_total;
                count += 1;
            }
            let is_only_segment = i == 0 && count == descs.len();
            if total >= DIRECT_MIN || (is_only_segment && bounce.is_empty()) {
                let run_offset = offset - bounce.len() as u64;
                if !flush(&mut bounce, &mut parts, run_offset, written) {
                    status = S_IOERR;
                    break;
                }
                let Some(p) = mem.host_ptr(d.addr, total) else {
                    status = S_IOERR;
                    break;
                };
                let result = if input {
                    backend.read_at(offset, unsafe { std::slice::from_raw_parts_mut(p, total) })
                } else {
                    backend.write_at(offset, unsafe { std::slice::from_raw_parts(p, total) })
                };
                if result.is_err() {
                    status = S_IOERR;
                    break;
                }
                if input {
                    *written = written.saturating_add(total as u32);
                }
                offset += total as u64;
            } else {
                if bounce.len() + total > BOUNCE_MAX {
                    let run_offset = offset - bounce.len() as u64;
                    if !flush(&mut bounce, &mut parts, run_offset, written) {
                        status = S_IOERR;
                        break;
                    }
                }
                let start = bounce.len();
                bounce.resize(start + total, 0);
                if input {
                    parts.push((d.addr, total));
                } else {
                    let Some(p) = mem.host_ptr(d.addr, total) else {
                        status = S_IOERR;
                        break;
                    };
                    unsafe { std::ptr::copy_nonoverlapping(p as *const u8, bounce.as_mut_ptr().add(start), total) };
                }
                offset += total as u64;
            }
            i += count;
        }
        let run_offset = offset - bounce.len() as u64;
        if status == S_OK && !flush(&mut bounce, &mut parts, run_offset, written) {
            status = S_IOERR;
        }
        status
    })
}

impl QueueProcessor for BlkCore {
    fn process(&self, queue: &mut Queue, mem: &dyn GuestMemoryAccess) -> bool {
        let mut any = false;
        loop {
            match queue.pop(mem) {
                Ok(Some(chain)) => {
                    let (_status, len) = self.handle(&chain, mem);
                    if let Err(e) = queue.push_used(mem, chain.head, len) {
                        log::error!("virtio-blk: {e}");
                        break;
                    }
                    any = true;
                }
                Ok(None) => break,
                Err(e) => {
                    log::error!("virtio-blk: {e}");
                    break;
                }
            }
        }
        any
    }
}

impl VirtioDevice for VirtioBlk {
    fn device_type(&self) -> u16 {
        2
    }

    fn features(&self) -> u64 {
        let ro = if self.core.read_only { F_RO } else { 0 };
        let mq = if self.queues > 1 { F_MQ } else { 0 };
        VIRTIO_F_VERSION_1 | VIRTIO_F_RING_INDIRECT_DESC | F_SEG_MAX | F_BLK_SIZE | F_FLUSH | ro | mq
    }

    fn queue_count(&self) -> usize {
        self.queues as usize
    }

    fn read_config(&self, offset: u64, data: &mut [u8]) {
        let mut cfg = [0u8; 64];
        cfg[0..8].copy_from_slice(&(self.core.backend.len() / SECTOR).to_le_bytes());
        cfg[12..16].copy_from_slice(&SEG_MAX.to_le_bytes());
        cfg[20..24].copy_from_slice(&(SECTOR as u32).to_le_bytes());
        cfg[34..36].copy_from_slice(&self.queues.to_le_bytes());
        let o = offset as usize;
        let mut v = [0u8; 8];
        for (i, b) in v.iter_mut().enumerate().take(data.len()) {
            *b = cfg.get(o + i).copied().unwrap_or(0);
        }
        from_u64(u64::from_le_bytes(v), data);
    }

    fn process_queue(&mut self, _index: usize, queue: &mut Queue, mem: &dyn GuestMemoryAccess) -> bool {
        self.core.process(queue, mem)
    }

    fn queue_processor(&self, _index: usize) -> Option<Arc<dyn QueueProcessor>> {
        Some(self.core.clone())
    }
}

#[cfg(test)]
mod file_tests {
    use super::*;

    fn image(name: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("sharpnessvm-blk-{name}-{}.img", std::process::id()));
        std::fs::write(&path, [7u8; 4096]).unwrap();
        path
    }

    #[test]
    fn the_guest_cannot_grow_the_image() {
        let path = image("grow");
        let disk = FileBackend::open(&path, false, 2).unwrap();
        for offset in [4096, 4000, i64::MAX as u64, u64::MAX - 511, u64::MAX] {
            assert!(disk.write_at(offset, &[1; 512]).is_err(), "write at {offset:#x}");
            assert!(disk.read_at(offset, &mut [0; 512]).is_err(), "read at {offset:#x}");
            assert!(disk.discard(offset, 512).is_err(), "discard at {offset:#x}");
        }
        disk.write_at(3584, &[1; 512]).unwrap();
        drop(disk);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 4096);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn one_writer_or_many_readers() {
        let path = image("share");
        let writer = FileBackend::open(&path, false, 4).unwrap();
        assert_eq!(FileBackend::open(&path, false, 1).err().unwrap().kind(), std::io::ErrorKind::ResourceBusy);
        assert!(FileBackend::open(&path, true, 1).is_err());
        // What a snapshot of a running VM does.
        assert_eq!(std::fs::read(&path).unwrap().len(), 4096);
        drop(writer);
        let readers = [FileBackend::open(&path, true, 2).unwrap(), FileBackend::open(&path, true, 2).unwrap()];
        assert!(FileBackend::open(&path, false, 1).is_err());
        drop(readers);
        FileBackend::open(&path, false, 1).unwrap();
        std::fs::remove_file(&path).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mem::TestMemory;
    use std::sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    };

    struct Backend {
        bytes: Mutex<Vec<u8>>,
        calls: AtomicUsize,
    }
    impl BlockBackend for Backend {
        fn len(&self) -> u64 {
            self.bytes.lock().unwrap().len() as u64
        }
        fn read_at(&self, off: u64, buf: &mut [u8]) -> std::io::Result<()> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            buf.copy_from_slice(&self.bytes.lock().unwrap()[off as usize..off as usize + buf.len()]);
            Ok(())
        }
        fn write_at(&self, off: u64, buf: &[u8]) -> std::io::Result<()> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.bytes.lock().unwrap()[off as usize..off as usize + buf.len()].copy_from_slice(buf);
            Ok(())
        }
        fn flush(&self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn scattered_pages_are_batched_in_both_directions() {
        let mem = TestMemory::new(3 * 1024 * 1024);
        let backend = Arc::new(Backend { bytes: Mutex::new(vec![0; 2 * 1024 * 1024]), calls: AtomicUsize::new(0) });
        for i in 0..256usize {
            mem.write_bytes(0x1000 + i as u64 * 8192, &vec![i as u8; 4096]).unwrap();
        }
        let descs: Vec<_> =
            (0..256usize).map(|i| super::super::queue::Descriptor { addr: 0x1000 + i as u64 * 8192, len: 4096, write: false }).collect();
        let mut written = 0;
        assert_eq!(transfer(backend.as_ref(), &mem, &descs, false, 0, &mut written), S_OK);
        assert_eq!(backend.calls.load(Ordering::Relaxed), 1);
        assert_eq!(&backend.bytes.lock().unwrap()[255 * 4096..256 * 4096], &vec![255; 4096]);

        backend.calls.store(0, Ordering::Relaxed);
        backend.bytes.lock().unwrap().fill(7);
        let mut read = 0;
        assert_eq!(
            transfer(
                backend.as_ref(),
                &mem,
                &descs.iter().map(|d| super::super::queue::Descriptor { write: true, ..*d }).collect::<Vec<_>>(),
                true,
                0,
                &mut read
            ),
            S_OK
        );
        assert_eq!(backend.calls.load(Ordering::Relaxed), 1);
        assert_eq!(read, 256 * 4096);
        assert!(descs.iter().all(|d| {
            let mut b = [0];
            mem.read_bytes(d.addr, &mut b).unwrap();
            b[0] == 7
        }));
    }

    #[test]
    fn scattered_segments_larger_than_bounce_buffer_report_full_used_length() {
        let mem = TestMemory::new(3 * 1024 * 1024);
        let segments = 257usize;
        let bytes = segments * 4096;
        let backend = Arc::new(Backend { bytes: Mutex::new(vec![0; bytes]), calls: AtomicUsize::new(0) });
        let core = BlkCore { backend: backend.clone(), read_only: false, id: [0; 20] };
        mem.write_u32(0, T_OUT).unwrap();
        mem.write_bytes(8, &0u64.to_le_bytes()).unwrap();
        let mut descs = vec![super::super::queue::Descriptor { addr: 0, len: 16, write: false }];
        for i in 0..segments {
            let addr = 0x1000 + i as u64 * 8192;
            mem.write_bytes(addr, &vec![i as u8; 4096]).unwrap();
            descs.push(super::super::queue::Descriptor { addr, len: 4096, write: false });
        }
        descs.push(super::super::queue::Descriptor { addr: 0x200, len: 1, write: true });
        let chain = DescChain { head: 0, descs };
        assert_eq!(core.handle(&chain, &mem), (S_OK, 1));
        let stored = backend.bytes.lock().unwrap();
        for i in 0..segments {
            assert!(stored[i * 4096..(i + 1) * 4096].iter().all(|&b| b == i as u8));
        }
        drop(stored);

        backend.bytes.lock().unwrap().iter_mut().enumerate().for_each(|(i, b)| *b = (i / 4096) as u8);
        mem.write_u32(0, T_IN).unwrap();
        let read_chain = DescChain {
            head: 0,
            descs: chain.descs.iter().map(|d| super::super::queue::Descriptor { write: d.addr != 0, ..*d }).collect(),
        };
        assert_eq!(core.handle(&read_chain, &mem), (S_OK, bytes as u32 + 1));
        for i in 0..segments {
            let mut page = vec![0; 4096];
            mem.read_bytes(0x1000 + i as u64 * 8192, &mut page).unwrap();
            assert!(page.iter().all(|&b| b == i as u8));
        }
    }

    #[test]
    fn overflowing_sector_is_rejected_before_backend_access() {
        let mem = TestMemory::new(0x4000);
        let backend = Arc::new(Backend { bytes: Mutex::new(vec![0; 4096]), calls: AtomicUsize::new(0) });
        mem.write_u32(0, T_OUT).unwrap();
        let chain = DescChain {
            head: 0,
            descs: vec![
                super::super::queue::Descriptor { addr: 0, len: 16, write: false },
                super::super::queue::Descriptor { addr: 0x100, len: 512, write: false },
                super::super::queue::Descriptor { addr: 0x200, len: 1, write: true },
            ],
        };
        let core = BlkCore { backend: backend.clone(), read_only: false, id: [0; 20] };
        for sector in [u64::MAX, u64::MAX / SECTOR] {
            mem.write_bytes(8, &sector.to_le_bytes()).unwrap();
            assert_eq!(core.handle(&chain, &mem).0, S_IOERR);
            assert_eq!(backend.calls.load(Ordering::Relaxed), 0);
            assert_eq!(backend.len(), 4096);
        }
    }

    #[test]
    fn a_failed_request_leaves_nothing_for_the_next() {
        struct Broken;
        impl BlockBackend for Broken {
            fn len(&self) -> u64 {
                1 << 20
            }
            fn read_at(&self, _: u64, _: &mut [u8]) -> std::io::Result<()> {
                Err(std::io::ErrorKind::Other.into())
            }
            fn write_at(&self, _: u64, _: &[u8]) -> std::io::Result<()> {
                Err(std::io::ErrorKind::Other.into())
            }
            fn flush(&self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mem = TestMemory::new(0x10000);
        mem.write_bytes(0x1000, &[0xEE; 0x1000]).unwrap();
        mem.write_bytes(0x4000, &[0x11; 0x1000]).unwrap();
        let two = |addr: u64| [0, 0x800].map(|o| super::super::queue::Descriptor { addr: addr + o, len: 512, write: false });
        let mut written = 0;
        assert_eq!(transfer(&Broken, &mem, &two(0x1000), false, 0, &mut written), S_IOERR);
        let backend = Backend { bytes: Mutex::new(vec![0; 8192]), calls: AtomicUsize::new(0) };
        assert_eq!(transfer(&backend, &mem, &two(0x4000), false, 0, &mut written), S_OK);
        let bytes = backend.bytes.lock().unwrap();
        assert!(bytes[..1024].iter().all(|&b| b == 0x11) && bytes[1024..].iter().all(|&b| b == 0));
    }

    #[test]
    fn huge_requests_are_refused() {
        let mem = TestMemory::new(0x20000);
        let backend = Arc::new(Backend { bytes: Mutex::new(vec![0; 0x10000]), calls: AtomicUsize::new(0) });
        let core = BlkCore { backend: backend.clone(), read_only: false, id: [0; 20] };
        let mut descs = vec![super::super::queue::Descriptor { addr: 0, len: 16, write: false }];
        descs.extend(vec![super::super::queue::Descriptor { addr: 0x1000, len: 0x10000, write: true }; 1025]);
        descs.push(super::super::queue::Descriptor { addr: 0x200, len: 1, write: true });
        assert_eq!(core.handle(&DescChain { head: 0, descs }, &mem), (S_IOERR, 1));
        assert_eq!(backend.calls.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn small_run_is_issued_before_a_bad_descriptor() {
        let mem = TestMemory::new(0x10000);
        let backend = Arc::new(Backend { bytes: Mutex::new(vec![0; 4096]), calls: AtomicUsize::new(0) });
        let descs = [
            super::super::queue::Descriptor { addr: 0x100, len: 512, write: false },
            super::super::queue::Descriptor { addr: 0x20000, len: 512, write: false },
        ];
        let mut written = 0;
        assert_eq!(transfer(backend.as_ref(), &mem, &descs, false, 0, &mut written), S_IOERR);
        assert_eq!(backend.calls.load(Ordering::Relaxed), 1);
        assert!(backend.bytes.lock().unwrap()[..512].iter().all(|&b| b == 0));
    }

    #[test]
    fn small_and_large_segments_keep_request_order() {
        let mem = TestMemory::new(0x30000);
        let backend = Arc::new(Backend { bytes: Mutex::new(vec![0; 128 * 1024]), calls: AtomicUsize::new(0) });
        let small = vec![3; 512];
        mem.write_bytes(0x100, &small).unwrap();
        mem.write_bytes(0x1000, &vec![9; 64 * 1024]).unwrap();
        let descs = [
            super::super::queue::Descriptor { addr: 0x100, len: 512, write: false },
            super::super::queue::Descriptor { addr: 0x1000, len: 64 * 1024, write: false },
        ];
        let mut written = 0;
        assert_eq!(transfer(backend.as_ref(), &mem, &descs, false, 0, &mut written), S_OK);
        assert_eq!(backend.calls.load(Ordering::Relaxed), 2);
        let bytes = backend.bytes.lock().unwrap();
        assert_eq!(&bytes[..512], &small);
        assert!(bytes[512..512 + 64 * 1024].iter().all(|&b| b == 9));
    }
}
