//! Split virtqueue (virtio 1.x §2.7).

use std::time::Instant;

use crate::mem::{BadAddress, GuestMemoryAccess, GuestMemoryExt, barrier};

pub const DESC_F_NEXT: u16 = 1;
pub const DESC_F_WRITE: u16 = 2;
pub const DESC_F_INDIRECT: u16 = 4;

/// Longest chain taken. Drivers stay far below; without it one indirect table is 65535 buffers.
const MAX_CHAIN: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Descriptor {
    pub addr: u64,
    pub len: u32,
    /// Device-writable (guest receives data here).
    pub write: bool,
}

/// One request: the head index (returned in the used ring) and its flattened buffers.
#[derive(Debug, Clone)]
pub struct DescChain {
    pub head: u16,
    pub descs: Vec<Descriptor>,
}

#[derive(Debug, thiserror::Error)]
pub enum QueueError {
    #[error(transparent)]
    Memory(#[from] BadAddress),
    #[error("malformed descriptor chain: {0}")]
    Malformed(&'static str),
}

#[derive(Debug, Clone)]
pub struct Queue {
    pub max_size: u16,
    pub size: u16,
    pub ready: bool,
    pub desc_table: u64,
    pub avail_ring: u64,
    pub used_ring: u64,
    pub msix_vector: u16,
    next_avail: u16,
    next_used: u16,
    /// VIRTIO_RING_F_EVENT_IDX negotiated: use used_event/avail_event instead of flags.
    pub event_idx: bool,
    /// Until when [`Queue::pop`] gives out work. A driver can refill the ring for as long as it is being emptied.
    deadline: Option<Instant>,
    expired: bool,
}

/// Rings are placed by the guest, so their addresses may be anything; past the end there is no memory.
fn at(base: u64, offset: u64) -> u64 {
    base.saturating_add(offset)
}

impl Queue {
    pub fn new(max_size: u16) -> Self {
        Self {
            max_size,
            size: max_size,
            ready: false,
            desc_table: 0,
            avail_ring: 0,
            used_ring: 0,
            msix_vector: 0xFFFF,
            next_avail: 0,
            next_used: 0,
            event_idx: false,
            deadline: None,
            expired: false,
        }
    }

    pub fn reset(&mut self) {
        *self = Self::new(self.max_size);
    }

    /// Starts a turn: from `deadline` on, `pop` finds nothing even if there is more.
    pub(super) fn start_turn(&mut self, deadline: Instant) {
        (self.deadline, self.expired) = (Some(deadline), false);
    }

    /// Ends the turn. True if it was cut short with work left.
    pub(super) fn end_turn(&mut self) -> bool {
        self.deadline = None;
        std::mem::take(&mut self.expired)
    }

    fn read_desc(mem: &dyn GuestMemoryAccess, table: u64, i: u16) -> Result<(u64, u32, u16, u16), BadAddress> {
        let base = table.checked_add(i as u64 * 16).ok_or(BadAddress { gpa: table, len: 16 })?;
        let mut bytes = [0; 16];
        mem.read_bytes(base, &mut bytes)?;
        Ok((
            u64::from_le_bytes(bytes[0..8].try_into().unwrap()),
            u32::from_le_bytes(bytes[8..12].try_into().unwrap()),
            u16::from_le_bytes(bytes[12..14].try_into().unwrap()),
            u16::from_le_bytes(bytes[14..16].try_into().unwrap()),
        ))
    }

    /// Takes the next available chain, if any.
    pub fn pop(&mut self, mem: &dyn GuestMemoryAccess) -> Result<Option<DescChain>, QueueError> {
        if !self.ready || self.size == 0 {
            return Ok(None);
        }
        let avail_idx = mem.read_u16(at(self.avail_ring, 2))?;
        if avail_idx == self.next_avail {
            return Ok(None);
        }
        if avail_idx.wrapping_sub(self.next_avail) > self.size {
            return Err(QueueError::Malformed("more buffers than the ring holds"));
        }
        if self.deadline.is_some_and(|d| Instant::now() >= d) {
            self.expired = true;
            return Ok(None);
        }
        barrier(); // read ring entries only after seeing the index
        let slot = self.next_avail % self.size;
        let head = mem.read_u16(at(self.avail_ring, 4 + slot as u64 * 2))?;
        self.next_avail = self.next_avail.wrapping_add(1);

        let mut descs = Vec::new();
        let (mut table, mut table_len, mut i) = (self.desc_table, self.size, head);
        let mut budget = self.size as usize + 1;
        let mut indirect = false;
        loop {
            if i >= table_len {
                return Err(QueueError::Malformed("descriptor index out of range"));
            }
            budget = budget.checked_sub(1).ok_or(QueueError::Malformed("descriptor loop"))?;
            let (addr, len, flags, next) = Self::read_desc(mem, table, i)?;
            if flags & DESC_F_INDIRECT != 0 {
                let entries = u16::try_from(len / 16).unwrap_or(0);
                if indirect || len % 16 != 0 || entries == 0 {
                    return Err(QueueError::Malformed("bad indirect descriptor"));
                }
                indirect = true;
                table = addr;
                table_len = entries;
                budget = table_len as usize + 1;
                i = 0;
                continue;
            }
            if descs.len() == MAX_CHAIN {
                return Err(QueueError::Malformed("chain too long"));
            }
            descs.push(Descriptor { addr, len, write: flags & DESC_F_WRITE != 0 });
            if flags & DESC_F_NEXT == 0 {
                break;
            }
            i = next;
        }
        Ok(Some(DescChain { head, descs }))
    }

    /// Returns a chain to the driver with `len` bytes written into its writable buffers.
    pub fn push_used(&mut self, mem: &dyn GuestMemoryAccess, head: u16, len: u32) -> Result<(), QueueError> {
        let slot = self.next_used % self.size;
        let entry = at(self.used_ring, 4 + slot as u64 * 8);
        mem.write_u32(entry, head as u32)?;
        mem.write_u32(at(entry, 4), len)?;
        self.next_used = self.next_used.wrapping_add(1);
        barrier(); // entry visible before the index
        mem.write_u16(at(self.used_ring, 2), self.next_used)?;
        Ok(())
    }

    /// Whether the driver asked not to be interrupted (VIRTQ_AVAIL_F_NO_INTERRUPT).
    pub fn interrupts_suppressed(&self, mem: &dyn GuestMemoryAccess) -> bool {
        barrier();
        mem.read_u16(self.avail_ring).map(|f| f & 1 != 0).unwrap_or(false)
    }

    /// Index of the next used entry the device will write (for interrupt decisions).
    pub fn used_index(&self) -> u16 {
        self.next_used
    }

    /// Whether the guest wants an interrupt after the used index moved from `old_used`
    /// to the current value (virtio 1.x 2.7.10, with or without EVENT_IDX).
    pub fn needs_interrupt(&self, mem: &dyn GuestMemoryAccess, old_used: u16) -> bool {
        if self.next_used == old_used {
            return false;
        }
        if !self.event_idx {
            return !self.interrupts_suppressed(mem);
        }
        barrier();
        let used_event = match mem.read_u16(at(self.avail_ring, 4 + 2 * self.size as u64)) {
            Ok(v) => v,
            Err(_) => return true,
        };
        let new = self.next_used;
        new.wrapping_sub(used_event).wrapping_sub(1) < new.wrapping_sub(old_used)
    }

    /// With EVENT_IDX, tells the driver to notify again only for buffers made available
    /// after the ones already consumed (written after processing a batch).
    pub fn publish_avail_event(&self, mem: &dyn GuestMemoryAccess) {
        if self.event_idx && self.ready && self.size > 0 {
            let _ = mem.write_u16(at(self.used_ring, 4 + 8 * self.size as u64), self.next_avail);
            barrier();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mem::TestMemory;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingMemory {
        mem: TestMemory,
        calls: AtomicUsize,
    }
    impl GuestMemoryAccess for CountingMemory {
        fn host_ptr(&self, gpa: u64, len: usize) -> Option<*mut u8> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.mem.host_ptr(gpa, len)
        }
    }

    #[test]
    fn pop_chain_and_push_used() {
        let mem = TestMemory::new(0x10000);
        let mut q = Queue::new(8);
        q.desc_table = 0x1000;
        q.avail_ring = 0x2000;
        q.used_ring = 0x3000;
        q.ready = true;
        // desc 0 -> desc 1 (writable)
        let d = |i: u64, addr: u64, len: u32, flags: u16, next: u16| {
            let b = 0x1000 + i * 16;
            mem.write_bytes(b, &addr.to_le_bytes()).unwrap();
            mem.write_u32(b + 8, len).unwrap();
            mem.write_u16(b + 12, flags).unwrap();
            mem.write_u16(b + 14, next).unwrap();
        };
        d(0, 0x4000, 16, DESC_F_NEXT, 1);
        d(1, 0x5000, 512, DESC_F_WRITE, 0);
        mem.write_u16(0x2004, 0).unwrap(); // ring[0] = head 0
        mem.write_u16(0x2002, 1).unwrap(); // idx = 1
        let c = q.pop(&mem).unwrap().unwrap();
        assert_eq!(c.head, 0);
        assert_eq!(c.descs, vec![
            Descriptor { addr: 0x4000, len: 16, write: false },
            Descriptor { addr: 0x5000, len: 512, write: true }
        ]);
        assert!(q.pop(&mem).unwrap().is_none());
        q.push_used(&mem, 0, 513).unwrap();
        assert_eq!(mem.read_u16(0x3002).unwrap(), 1);
        assert_eq!(mem.read_u32(0x3008).unwrap(), 513);
    }

    #[test]
    fn hostile_rings_end_in_an_error() {
        let mem = TestMemory::new(0x200000);
        let ring = || Queue { desc_table: 0x1000, avail_ring: 0x2000, used_ring: 0x3000, ready: true, ..Queue::new(8) };
        let first = |addr: u64, len: u32, flags: u16| {
            mem.write_bytes(0x1000, &addr.to_le_bytes()).unwrap();
            mem.write_u32(0x1008, len).unwrap();
            mem.write_u16(0x100C, flags).unwrap();
        };
        mem.write_u16(0x2002, 1).unwrap();
        // An indirect table that is the descriptor table itself: it leads back to the same descriptor for ever.
        first(0x1000, 128, DESC_F_INDIRECT);
        assert!(matches!(ring().pop(&mem), Err(QueueError::Malformed(_))));
        // 65536 entries do not fit the 16-bit index.
        first(0x10000, 65536 * 16, DESC_F_INDIRECT);
        assert!(matches!(ring().pop(&mem), Err(QueueError::Malformed(_))));
        // A descriptor that is its own successor.
        first(0x4000, 16, DESC_F_NEXT);
        assert!(matches!(ring().pop(&mem), Err(QueueError::Malformed(_))));
        // A long chain in an indirect table.
        for i in 0..5000u64 {
            mem.write_u16(0x10000 + i * 16 + 12, DESC_F_NEXT).unwrap();
            mem.write_u16(0x10000 + i * 16 + 14, i as u16 + 1).unwrap();
        }
        first(0x10000, 6000 * 16, DESC_F_INDIRECT);
        assert!(matches!(ring().pop(&mem), Err(QueueError::Malformed("chain too long"))));
        first(0x4000, 16, 0);
        assert!(ring().pop(&mem).unwrap().is_some());
        // Rings at the end of the address space.
        for top in [u64::MAX, u64::MAX - 1, u64::MAX - 3] {
            let mut q = Queue { avail_ring: top, used_ring: top, event_idx: true, ..ring() };
            assert!(q.pop(&mem).is_err());
            assert!(q.push_used(&mem, 0, 0).is_err());
            q.publish_avail_event(&mem);
            q.needs_interrupt(&mem, 5);
        }
        mem.write_u16(0x2002, 9).unwrap();
        assert!(matches!(ring().pop(&mem), Err(QueueError::Malformed(_))));
    }

    #[test]
    fn descriptor_is_read_with_one_memory_lookup() {
        let mem = CountingMemory { mem: TestMemory::new(0x2000), calls: AtomicUsize::new(0) };
        mem.mem.write_bytes(0x100, &0x1234u64.to_le_bytes()).unwrap();
        mem.mem.write_u32(0x108, 77).unwrap();
        mem.mem.write_u16(0x10c, DESC_F_WRITE).unwrap();
        mem.mem.write_u16(0x10e, 9).unwrap();
        assert_eq!(Queue::read_desc(&mem, 0x100, 0).unwrap(), (0x1234, 77, DESC_F_WRITE, 9));
        assert_eq!(mem.calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn descriptor_table_bounds_are_checked() {
        let mem = TestMemory::new(0x10000);
        assert!(Queue::read_desc(&mem, 0xfff8, 0).is_err());
        assert!(Queue::read_desc(&mem, u64::MAX - 15, 1).is_err());
    }
}
