//! Query results travel back through a mapped buffer, so that neither the guest nor the GPU thread waits for them.

use crate::gl;
use crate::objects::Query;
use crate::resource::{Resource, Storage};
use gl::types::{GLsync, GLuint};
use std::collections::VecDeque;
use std::rc::Rc;

const SLOTS: usize = 4096;
/// Upper bound on waiting for the GPU: a hung driver must not hang the VM.
const PATIENCE_NS: u64 = 1_000_000_000;

struct Pending {
    seq: u64,
    slot: usize,
    sync: GLsync,
    res: Rc<Resource>,
    offset: u32,
    size: u32,
}

pub struct Queries {
    buffer: GLuint,
    map: *const u64,
    pending: VecDeque<Pending>,
    next: u64,
}

pub fn signalled(sync: GLsync, timeout_ns: u64) -> bool {
    // SAFETY: `sync` is live.
    let r = unsafe { gl::ClientWaitSync(sync, gl::SYNC_FLUSH_COMMANDS_BIT, timeout_ns) };
    // A failed wait means a lost context; pretending it finished keeps the guest going.
    r != gl::TIMEOUT_EXPIRED
}

impl Queries {
    pub fn new() -> Self {
        let flags = gl::MAP_READ_BIT | gl::MAP_PERSISTENT_BIT | gl::MAP_COHERENT_BIT;
        let size = (SLOTS * 8) as isize;
        let mut buffer = 0;
        // SAFETY: a new buffer mapped for its whole life.
        let map = unsafe {
            gl::CreateBuffers(1, &mut buffer);
            gl::NamedBufferStorage(buffer, size, std::ptr::null(), flags | gl::CLIENT_STORAGE_BIT);
            gl::MapNamedBufferRange(buffer, 0, size, flags)
        };
        Queries { buffer, map: map.cast(), pending: VecDeque::new(), next: 0 }
    }

    /// Asks for the result of `q`, whose context must be current.
    pub fn request(&mut self, q: &Query) {
        if self.map.is_null() {
            return;
        }
        if self.pending.len() >= SLOTS {
            self.finish_oldest(PATIENCE_NS);
        }
        let slot = (self.next % SLOTS as u64) as usize;
        // SAFETY: the slot is inside the buffer and no longer pending.
        let sync = unsafe {
            gl::GetQueryBufferObjectui64v(q.id, self.buffer, gl::QUERY_RESULT, (slot * 8) as isize);
            gl::MemoryBarrier(gl::CLIENT_MAPPED_BUFFER_BARRIER_BIT);
            gl::FenceSync(gl::SYNC_GPU_COMMANDS_COMPLETE, 0)
        };
        let (res, offset, size) = (q.res.clone(), q.offset, q.result_size);
        self.pending.push_back(Pending { seq: self.next, slot, sync, res, offset, size });
        self.next += 1;
    }

    fn finish_oldest(&mut self, timeout_ns: u64) -> bool {
        let Some(p) = self.pending.front() else { return false };
        if !signalled(p.sync, timeout_ns) && timeout_ns < PATIENCE_NS {
            return false;
        }
        let Some(p) = self.pending.pop_front() else { return false };
        // SAFETY: the slot is mapped and the GPU is done with it.
        let value = unsafe {
            gl::DeleteSync(p.sync);
            self.map.add(p.slot).read_volatile()
        };
        write_result(&p.res, p.offset, p.size, value);
        true
    }

    /// Delivers whatever has arrived.
    pub fn poll(&mut self) {
        while self.finish_oldest(0) {}
    }

    /// Number of requests so far, to be passed to `finish_until`.
    pub fn mark(&self) -> u64 {
        self.next
    }

    /// Delivers every result requested before `mark`.
    pub fn finish_until(&mut self, mark: u64) {
        while self.pending.front().is_some_and(|p| p.seq < mark) {
            self.finish_oldest(PATIENCE_NS);
        }
    }

    pub fn clear(&mut self) {
        for p in self.pending.drain(..) {
            // SAFETY: owned.
            unsafe { gl::DeleteSync(p.sync) }
        }
    }
}

impl Drop for Queries {
    fn drop(&mut self) {
        self.clear();
        // SAFETY: owned; deleting unmaps.
        unsafe { gl::DeleteBuffers(1, &self.buffer) }
    }
}

/// Fills `struct virgl_host_query_state`: state, result size, result.
fn write_result(res: &Resource, offset: u32, size: u32, value: u64) {
    let value = if size == 4 { value.min(u64::from(u32::MAX)) } else { value };
    let mut out = [0u8; 16];
    out[..4].copy_from_slice(&1u32.to_le_bytes());
    out[4..8].copy_from_slice(&size.to_le_bytes());
    out[8..].copy_from_slice(&value.to_le_bytes());
    let at = offset as usize;
    if let Storage::Host(h) = &res.storage
        && let Some(d) = at.checked_add(16).and_then(|e| h.borrow_mut().get_mut(at..e).map(|d| d.copy_from_slice(&out)))
    {
        d
    }
    // The result goes in first: the guest looks at the state to know whether it is there.
    let backing = res.backing.borrow();
    if backing.write(at.saturating_add(8), &out[8..]) {
        let _ = backing.write(at + 4, &out[4..8]);
        let _ = backing.write(at, &out[..4]);
    }
}
