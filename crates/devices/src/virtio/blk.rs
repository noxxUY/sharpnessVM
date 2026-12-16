//! virtio-blk (device type 2).

use std::sync::Arc;

use super::queue::{DescChain, Queue};
use super::{VIRTIO_F_RING_INDIRECT_DESC, VIRTIO_F_VERSION_1, VirtioDevice};
use crate::bus::from_u64;
use crate::mem::{GuestMemoryAccess, GuestMemoryExt};

pub const SECTOR: u64 = 512;

const F_SEG_MAX: u64 = 1 << 2;
const F_RO: u64 = 1 << 5;
const F_BLK_SIZE: u64 = 1 << 6;
const F_FLUSH: u64 = 1 << 9;

const T_IN: u32 = 0;
const T_OUT: u32 = 1;
const T_FLUSH: u32 = 4;
const T_GET_ID: u32 = 8;

const S_OK: u8 = 0;
const S_IOERR: u8 = 1;
const S_UNSUPP: u8 = 2;

const SEG_MAX: u32 = 254;

/// Storage behind a virtio-blk device. Positioned I/O so it can be shared across threads.
pub trait BlockBackend: Send + Sync {
    fn len(&self) -> u64;
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<()>;
    fn write_at(&self, offset: u64, buf: &[u8]) -> std::io::Result<()>;
    fn flush(&self) -> std::io::Result<()>;
}

#[cfg(windows)]
impl BlockBackend for std::fs::File {
    fn len(&self) -> u64 {
        self.metadata().map(|m| m.len()).unwrap_or(0)
    }
    fn read_at(&self, mut offset: u64, mut buf: &mut [u8]) -> std::io::Result<()> {
        use std::os::windows::fs::FileExt;
        while !buf.is_empty() {
            let n = self.seek_read(buf, offset)?;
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
        use std::os::windows::fs::FileExt;
        while !buf.is_empty() {
            let n = self.seek_write(buf, offset)?;
            offset += n as u64;
            buf = &buf[n..];
        }
        Ok(())
    }
    fn flush(&self) -> std::io::Result<()> {
        self.sync_data()
    }
}

pub struct VirtioBlk {
    backend: Arc<dyn BlockBackend>,
    read_only: bool,
    id: [u8; 20],
    buf: Vec<u8>,
}

impl VirtioBlk {
    pub fn new(backend: Arc<dyn BlockBackend>, read_only: bool, serial: &str) -> Self {
        let mut id = [0u8; 20];
        let n = serial.len().min(20);
        id[..n].copy_from_slice(&serial.as_bytes()[..n]);
        Self { backend, read_only, id, buf: Vec::new() }
    }

    fn handle(&mut self, chain: &DescChain, mem: &dyn GuestMemoryAccess) -> (u8, u32) {
        let descs = &chain.descs;
        let (Some(first), Some(last)) = (descs.first(), descs.last()) else { return (S_IOERR, 0) };
        if first.write || first.len < 16 || !last.write || last.len < 1 || descs.len() < 2 {
            return (S_IOERR, 0);
        }
        let (Ok(ty), Ok(sector)) = (mem.read_u32(first.addr), mem.read_u64(first.addr + 8)) else { return (S_IOERR, 0) };
        let data = &descs[1..descs.len() - 1];
        let mut offset = sector.saturating_mul(SECTOR);
        let mut written = 0u32;
        let status = match ty {
            T_IN => {
                let mut st = S_OK;
                for d in data {
                    if !d.write || offset + d.len as u64 > self.backend.len() {
                        st = S_IOERR;
                        break;
                    }
                    match mem.host_ptr(d.addr, d.len as usize) {
                        Some(p) => {
                            let dst = unsafe { std::slice::from_raw_parts_mut(p, d.len as usize) };
                            if self.backend.read_at(offset, dst).is_err() {
                                st = S_IOERR;
                                break;
                            }
                        }
                        None => {
                            st = S_IOERR;
                            break;
                        }
                    }
                    offset += d.len as u64;
                    written += d.len;
                }
                st
            }
            T_OUT if self.read_only => S_IOERR,
            T_OUT => {
                let mut st = S_OK;
                for d in data {
                    if d.write || offset + d.len as u64 > self.backend.len() {
                        st = S_IOERR;
                        break;
                    }
                    self.buf.resize(d.len as usize, 0);
                    if mem.read_bytes(d.addr, &mut self.buf).is_err() || self.backend.write_at(offset, &self.buf).is_err() {
                        st = S_IOERR;
                        break;
                    }
                    offset += d.len as u64;
                }
                st
            }
            T_FLUSH => {
                if self.backend.flush().is_ok() {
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
        if mem.write_bytes(last.addr, &[status]).is_err() {
            return (S_IOERR, written);
        }
        (status, written + 1)
    }
}

impl VirtioDevice for VirtioBlk {
    fn device_type(&self) -> u16 {
        2
    }

    fn features(&self) -> u64 {
        let ro = if self.read_only { F_RO } else { 0 };
        VIRTIO_F_VERSION_1 | VIRTIO_F_RING_INDIRECT_DESC | F_SEG_MAX | F_BLK_SIZE | F_FLUSH | ro
    }

    fn queue_count(&self) -> usize {
        1
    }

    fn read_config(&self, offset: u64, data: &mut [u8]) {
        let mut cfg = [0u8; 64];
        cfg[0..8].copy_from_slice(&(self.backend.len() / SECTOR).to_le_bytes());
        cfg[12..16].copy_from_slice(&SEG_MAX.to_le_bytes());
        cfg[20..24].copy_from_slice(&(SECTOR as u32).to_le_bytes());
        let o = offset as usize;
        let mut v = [0u8; 8];
        for (i, b) in v.iter_mut().enumerate().take(data.len()) {
            *b = cfg.get(o + i).copied().unwrap_or(0);
        }
        from_u64(u64::from_le_bytes(v), data);
    }

    fn process_queue(&mut self, _index: usize, queue: &mut Queue, mem: &dyn GuestMemoryAccess) -> bool {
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
