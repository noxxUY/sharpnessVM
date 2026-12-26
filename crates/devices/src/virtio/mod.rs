//! Virtio 1.x over PCI ("modern" transport only), see `docs/platform.md`.
//!
//! BAR4 (64-bit, 32 KiB) layout:
//! `0x0000` common cfg · `0x1000` ISR · `0x2000` device cfg · `0x3000` notify · `0x4000` MSI-X table · `0x5000` PBA
//!
//! Locking: each queue has its own lock, and the MSI-X state another, so devices that
//! provide a [`QueueProcessor`] handle notifications for different queues in parallel
//! (one per vCPU) without taking the device lock. Lock order: device → queue → MSI-X.

pub mod blk;
pub mod input;
pub mod queue;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use crate::bus::{from_u64, to_u64};
use crate::irq::{DoorbellProvider, InterruptSink, MmioFastPath};
use crate::mem::GuestMemoryAccess;
use crate::pci::{BarSpec, PciFunction, PciIds};
use queue::Queue;

pub const VIRTIO_F_VERSION_1: u64 = 1 << 32;
pub const VIRTIO_F_RING_INDIRECT_DESC: u64 = 1 << 28;
/// Offered by the transport for every device.
pub const VIRTIO_F_RING_EVENT_IDX: u64 = 1 << 29;

const BAR: u8 = 4;
const BAR_SIZE: u64 = 0x8000;
const COMMON: u64 = 0x0000;
const ISR: u64 = 0x1000;
const DEVICE_CFG: u64 = 0x2000;
const NOTIFY: u64 = 0x3000;
const MSIX_TABLE: u64 = 0x4000;
const MSIX_PBA: u64 = 0x5000;
const NOTIFY_MULTIPLIER: u32 = 4;

const STATUS_DRIVER_OK: u8 = 4;
const STATUS_FEATURES_OK: u8 = 8;

const CAP_MSIX: u16 = 0x40;

/// Longest time one notification works on a queue. The caller holds the queue's lock and often is a vCPU with the
/// PCI bus locked too; a guest that keeps the ring full would never let go of them.
const TURN: Duration = Duration::from_millis(50);
/// Between turns, so that a reset or a stop gets the locks.
const REST: Duration = Duration::from_millis(1);

/// A virtio device model (block, net...). The transport handles everything else.
pub trait VirtioDevice: Send + 'static {
    fn device_type(&self) -> u16;
    fn features(&self) -> u64;
    fn queue_count(&self) -> usize;
    fn queue_max_size(&self) -> u16 {
        256
    }
    fn read_config(&self, offset: u64, data: &mut [u8]);
    fn write_config(&mut self, _offset: u64, _data: &[u8]) {}
    /// Processes available buffers on queue `index`. Returns true if the used ring changed.
    fn process_queue(&mut self, index: usize, queue: &mut Queue, mem: &dyn GuestMemoryAccess) -> bool;
    /// Optional thread-safe processor for queue `index`. When present, guest notifications
    /// for that queue run without the device lock (called once, at construction).
    fn queue_processor(&self, _index: usize) -> Option<Arc<dyn QueueProcessor>> {
        None
    }
    fn reset(&mut self) {}
}

/// Processes one queue's available buffers from any thread. Returns true if the used ring changed.
pub trait QueueProcessor: Send + Sync {
    fn process(&self, queue: &mut Queue, mem: &dyn GuestMemoryAccess) -> bool;
}

#[derive(Clone, Copy, Default)]
struct MsixEntry {
    addr: u64,
    data: u32,
    masked: bool,
    /// Raised while masked; sent when the guest unmasks it.
    pending: bool,
}

struct Msix {
    entries: Vec<MsixEntry>,
    enabled: bool,
    function_mask: bool,
    isr: u8,
}

/// State reachable without the device lock (fast notify path).
struct Shared {
    mem: Arc<dyn GuestMemoryAccess>,
    irq: Arc<dyn InterruptSink>,
    queues: Vec<Mutex<Queue>>,
    processors: Vec<Option<Arc<dyn QueueProcessor>>>,
    msix: Mutex<Msix>,
    driver_ok: AtomicBool,
    /// Queues whose work left over from a turn a thread is going to continue.
    continuing: Vec<AtomicBool>,
}

impl Shared {
    fn signal(&self, vector: u16) {
        let mut m = self.msix.lock().unwrap();
        m.isr |= 1;
        if !m.enabled || vector == 0xFFFF {
            // INTx is not wired on this machine; drivers without MSI-X poll the used ring.
            return;
        }
        if let Some(e) = m.entries.get_mut(vector as usize) {
            e.pending = true;
        }
        self.send_pending(m);
    }

    /// Sends the raised interrupts that nothing masks.
    fn send_pending(&self, mut m: MutexGuard<Msix>) {
        if !m.enabled || m.function_mask {
            return;
        }
        for i in 0..m.entries.len() {
            let e = &mut m.entries[i];
            if e.pending && !e.masked {
                e.pending = false;
                self.irq.msi(e.addr, e.data);
            }
        }
    }

    /// Runs `process` on queue `index`, publishes avail_event, and interrupts the guest if needed. Returns true if
    /// the turn ended with work left.
    fn run_queue(&self, index: usize, mut process: impl FnMut(&mut Queue, &dyn GuestMemoryAccess)) -> bool {
        let Some(q) = self.queues.get(index) else { return false };
        let mem = self.mem.as_ref();
        let mut q = q.lock().unwrap();
        let old_used = q.used_index();
        q.start_turn(Instant::now() + TURN);
        process(&mut q, mem);
        q.publish_avail_event(mem);
        // Buffers may have arrived between the last pop and publishing avail_event; the
        // driver won't notify for those, so drain them now.
        if q.event_idx {
            process(&mut q, mem);
            q.publish_avail_event(mem);
        }
        let more = q.end_turn();
        if q.needs_interrupt(mem, old_used) {
            let v = q.msix_vector;
            drop(q);
            self.signal(v);
        }
        more
    }

    /// Goes on with queue `index` in a thread, in turns, until `turn` says that nothing is left.
    fn continue_later(&self, index: usize, turn: impl Fn() -> bool + Send + 'static, this: Weak<Shared>) {
        if self.continuing[index].swap(true, Ordering::AcqRel) {
            return;
        }
        let work = move || {
            loop {
                std::thread::sleep(REST);
                // Cleared before the turn: whoever is cut short from here on starts a thread of its own.
                let Some(s) = this.upgrade() else { return };
                s.continuing[index].store(false, Ordering::Release);
                if !turn() || s.continuing[index].swap(true, Ordering::AcqRel) {
                    return;
                }
            }
        };
        if let Err(e) = std::thread::Builder::new().name("virtio-queue".into()).spawn(work) {
            log::error!("virtio: no thread for a busy queue: {e}");
            self.continuing[index].store(false, Ordering::Release);
        }
    }

    /// Lock-free (device-wise) notify. Returns false if the queue has no processor.
    fn fast_notify(self: &Arc<Self>, index: usize) -> bool {
        let Some(Some(_)) = self.processors.get(index) else { return false };
        if self.fast_turn(index) {
            let this = Arc::downgrade(self);
            let turn = {
                let this = this.clone();
                move || this.upgrade().is_some_and(|s| s.fast_turn(index))
            };
            self.continue_later(index, turn, this);
        }
        true
    }

    fn fast_turn(&self, index: usize) -> bool {
        let Some(Some(p)) = self.processors.get(index) else { return false };
        self.driver_ok.load(Ordering::Acquire)
            && self.run_queue(index, |q, m| {
                p.process(q, m);
            })
    }
}

/// Queue notification from a host thread or the MMIO fast path.
fn notify_from_host<D: VirtioDevice>(shared: &Arc<Shared>, this: &Weak<Mutex<VirtioPci<D>>>, index: usize) {
    if !shared.fast_notify(index) {
        if let Some(dev) = this.upgrade() {
            dev.lock().unwrap().notify(index);
        }
    }
}

/// Runs a queue's [`QueueProcessor`] from a host thread and interrupts the guest if needed, without the
/// device lock (so it is safe while a vCPU waits for that thread inside [`VirtioDevice::reset`]).
/// Holds the device weakly.
#[derive(Clone)]
pub struct QueueNotifier(Weak<Shared>);

impl QueueNotifier {
    pub fn notify(&self, index: usize) {
        if let Some(s) = self.0.upgrade() {
            s.fast_notify(index);
        }
    }
}

pub struct VirtioPci<D: VirtioDevice> {
    dev: D,
    shared: Arc<Shared>,
    caps: [u8; 0xC0], // config space 0x40..0x100
    device_feature_select: u32,
    driver_feature_select: u32,
    driver_features: u64,
    status: u8,
    config_generation: u8,
    queue_select: u16,
    msix_config: u16,
    doorbells: Option<Arc<dyn DoorbellProvider>>,
    fast_mmio: Option<Arc<dyn MmioFastPath>>,
    /// Weak self-reference so host threads can reach the device (set by VirtioHandle).
    this: Option<Weak<Mutex<VirtioPci<D>>>>,
    armed: Vec<Box<dyn Send>>,
}

impl<D: VirtioDevice> VirtioPci<D> {
    /// Uses hypervisor doorbells for queue notifications (needs [`VirtioHandle`]).
    pub fn with_doorbells(mut self, provider: Arc<dyn DoorbellProvider>) -> Self {
        self.doorbells = Some(provider);
        self
    }

    /// Takes queue notifications on the vCPU thread without the bus/PCI locks (needs [`VirtioHandle`]).
    pub fn with_fast_mmio(mut self, provider: Arc<dyn MmioFastPath>) -> Self {
        self.fast_mmio = Some(provider);
        self
    }

    pub fn new(dev: D, mem: Arc<dyn GuestMemoryAccess>, irq: Arc<dyn InterruptSink>) -> Self {
        let n = dev.queue_count();
        let vectors = n + 1;
        let mut caps = [0u8; 0xC0];
        let mut put = |off: u16, bytes: &[u8]| {
            let o = (off - 0x40) as usize;
            caps[o..o + bytes.len()].copy_from_slice(bytes);
        };
        // MSI-X capability at 0x40 → next 0x4C.
        put(0x40, &[0x11, 0x4C]);
        put(0x42, &((vectors - 1) as u16).to_le_bytes());
        put(0x44, &(MSIX_TABLE as u32 | BAR as u32).to_le_bytes());
        put(0x48, &(MSIX_PBA as u32 | BAR as u32).to_le_bytes());
        // Virtio vendor capabilities: (offset, next, cfg_type, bar offset).
        let vcaps = [(0x4C, 0x5C, 1u8, COMMON), (0x5C, 0x6C, 3, ISR), (0x6C, 0x7C, 4, DEVICE_CFG), (0x7C, 0x00, 2, NOTIFY)];
        for (off, next, ty, bar_off) in vcaps {
            let len = if ty == 2 { 20 } else { 16 };
            put(off, &[0x09, next, len, ty, BAR, 0, 0, 0]);
            put(off + 8, &(bar_off as u32).to_le_bytes());
            put(off + 12, &0x1000u32.to_le_bytes());
            if ty == 2 {
                put(off + 16, &NOTIFY_MULTIPLIER.to_le_bytes());
            }
        }
        let shared = Arc::new(Shared {
            mem,
            irq,
            queues: (0..n).map(|_| Mutex::new(Queue::new(dev.queue_max_size()))).collect(),
            processors: (0..n).map(|i| dev.queue_processor(i)).collect(),
            msix: Mutex::new(Msix {
                entries: vec![MsixEntry { masked: true, ..Default::default() }; vectors],
                enabled: false,
                function_mask: false,
                isr: 0,
            }),
            driver_ok: AtomicBool::new(false),
            continuing: (0..n).map(|_| AtomicBool::new(false)).collect(),
        });
        Self {
            dev,
            shared,
            caps,
            device_feature_select: 0,
            driver_feature_select: 0,
            driver_features: 0,
            status: 0,
            config_generation: 0,
            queue_select: 0,
            msix_config: 0xFFFF,
            doorbells: None,
            fast_mmio: None,
            this: None,
            armed: Vec::new(),
        }
    }

    fn reset(&mut self) {
        self.shared.driver_ok.store(false, Ordering::Release);
        self.dev.reset();
        self.shared.queues.iter().for_each(|q| q.lock().unwrap().reset());
        self.driver_features = 0;
        self.status = 0;
        let mut m = self.shared.msix.lock().unwrap();
        m.isr = 0;
        m.entries.iter_mut().for_each(|e| e.pending = false);
        drop(m);
        self.msix_config = 0xFFFF;
    }

    /// Processes queue `index` as if the guest had notified it, and interrupts the guest
    /// if the used ring changed. Host threads use this (via [`VirtioHandle`]) to deliver
    /// asynchronous completions such as received network frames.
    pub fn notify(&mut self, index: usize) {
        if self.status & STATUS_DRIVER_OK == 0 {
            return;
        }
        let shared = self.shared.clone();
        if !shared.fast_notify(index)
            && self.slow_turn(index)
            && let Some(this) = self.this.clone()
        {
            let turn = move || this.upgrade().is_some_and(|d| d.lock().unwrap().slow_turn(index));
            shared.continue_later(index, turn, Arc::downgrade(&shared));
        }
    }

    /// A turn of a queue that needs the device lock.
    fn slow_turn(&mut self, index: usize) -> bool {
        if self.status & STATUS_DRIVER_OK == 0 {
            return false;
        }
        let (dev, shared) = (&mut self.dev, self.shared.clone());
        shared.run_queue(index, |q, m| {
            dev.process_queue(index, q, m);
        })
    }

    fn offered_features(&self) -> u64 {
        self.dev.features() | VIRTIO_F_RING_EVENT_IDX
    }

    pub fn queue_notifier(&self) -> QueueNotifier {
        QueueNotifier(Arc::downgrade(&self.shared))
    }

    pub fn device(&mut self) -> &mut D {
        &mut self.dev
    }

    /// True once the driver has set DRIVER_OK (and not reset the device since).
    pub fn driver_ok(&self) -> bool {
        self.status & STATUS_DRIVER_OK != 0
    }

    fn with_selected(&self, f: impl FnOnce(&mut Queue)) {
        if let Some(q) = self.shared.queues.get(self.queue_select as usize) {
            f(&mut q.lock().unwrap());
        }
    }

    fn common_read(&mut self, offset: u64) -> u64 {
        let q = self.shared.queues.get(self.queue_select as usize).map(|q| q.lock().unwrap().clone());
        let q = q.as_ref();
        match offset {
            0x00 => self.device_feature_select as u64,
            0x04 => match self.device_feature_select {
                0 => self.offered_features() & 0xFFFF_FFFF,
                1 => self.offered_features() >> 32,
                _ => 0,
            },
            0x08 => self.driver_feature_select as u64,
            0x0C => match self.driver_feature_select {
                0 => self.driver_features & 0xFFFF_FFFF,
                1 => self.driver_features >> 32,
                _ => 0,
            },
            0x10 => self.msix_config as u64,
            0x12 => self.shared.queues.len() as u64,
            0x14 => self.status as u64,
            0x15 => self.config_generation as u64,
            0x16 => self.queue_select as u64,
            0x18 => q.map_or(0, |q| q.size as u64),
            0x1A => q.map_or(0xFFFF, |q| q.msix_vector as u64),
            0x1C => q.map_or(0, |q| q.ready as u64),
            0x1E => self.queue_select as u64, // notify offset = queue index
            0x20 => q.map_or(0, |q| q.desc_table),
            0x24 => q.map_or(0, |q| q.desc_table >> 32),
            0x28 => q.map_or(0, |q| q.avail_ring),
            0x2C => q.map_or(0, |q| q.avail_ring >> 32),
            0x30 => q.map_or(0, |q| q.used_ring),
            0x34 => q.map_or(0, |q| q.used_ring >> 32),
            _ => 0,
        }
    }

    fn common_write(&mut self, offset: u64, v: u64) {
        let set_lo = |old: u64| (old & !0xFFFF_FFFF) | (v & 0xFFFF_FFFF);
        let set_hi = |old: u64| (old & 0xFFFF_FFFF) | (v << 32);
        match offset {
            0x00 => self.device_feature_select = v as u32,
            0x08 => self.driver_feature_select = v as u32,
            0x0C => {
                let offered = self.offered_features();
                match self.driver_feature_select {
                    0 => self.driver_features = set_lo(self.driver_features) & offered,
                    1 => self.driver_features = set_hi(self.driver_features) & offered,
                    _ => {}
                }
            }
            0x10 => self.msix_config = v as u16,
            0x14 => {
                let s = v as u8;
                if s == 0 {
                    self.reset();
                } else {
                    // FEATURES_OK only sticks if VERSION_1 was negotiated.
                    let s = if s & STATUS_FEATURES_OK != 0 && self.driver_features & VIRTIO_F_VERSION_1 == 0 {
                        s & !STATUS_FEATURES_OK
                    } else {
                        s
                    };
                    if s & STATUS_DRIVER_OK != 0 && self.status & STATUS_DRIVER_OK == 0 {
                        let event_idx = self.driver_features & VIRTIO_F_RING_EVENT_IDX != 0;
                        self.shared.queues.iter().for_each(|q| q.lock().unwrap().event_idx = event_idx);
                    }
                    self.status = s;
                    self.shared.driver_ok.store(s & STATUS_DRIVER_OK != 0, Ordering::Release);
                }
            }
            0x16 => self.queue_select = v as u16,
            0x18 => self.with_selected(|q| {
                let n = (v as u16).min(q.max_size);
                q.size = if n.is_power_of_two() { n } else { q.max_size };
            }),
            0x1A => self.with_selected(|q| q.msix_vector = v as u16),
            0x1C => self.with_selected(|q| q.ready = v & 1 != 0),
            0x20 => self.with_selected(|q| q.desc_table = set_lo(q.desc_table)),
            0x24 => self.with_selected(|q| q.desc_table = set_hi(q.desc_table)),
            0x28 => self.with_selected(|q| q.avail_ring = set_lo(q.avail_ring)),
            0x2C => self.with_selected(|q| q.avail_ring = set_hi(q.avail_ring)),
            0x30 => self.with_selected(|q| q.used_ring = set_lo(q.used_ring)),
            0x34 => self.with_selected(|q| q.used_ring = set_hi(q.used_ring)),
            _ => {}
        }
    }
}

impl<D: VirtioDevice> Drop for VirtioPci<D> {
    fn drop(&mut self) {
        self.shared.driver_ok.store(false, Ordering::Release);
    }
}

impl<D: VirtioDevice> PciFunction for VirtioPci<D> {
    fn ids(&self) -> PciIds {
        let ty = self.dev.device_type();
        let class = match ty {
            1 => 0x02_00_00, // network
            2 => 0x01_80_00, // mass storage (other)
            16 => 0x03_80_00, // display controller (other)
            18 => 0x09_80_00, // input device (other)
            _ => 0xFF_00_00,
        };
        PciIds { vendor: 0x1AF4, device: 0x1040 + ty, class, revision: 1, subsystem_vendor: 0x1AF4, subsystem: 0x1100 }
    }

    fn bars(&self) -> Vec<BarSpec> {
        vec![BarSpec { index: BAR, size: BAR_SIZE, is_64bit: true, prefetchable: false }]
    }

    fn capabilities_pointer(&self) -> u8 {
        CAP_MSIX as u8
    }

    fn config_read(&mut self, offset: u16, data: &mut [u8]) {
        for (i, b) in data.iter_mut().enumerate() {
            let o = offset as usize + i;
            *b = if (0x40..0x100).contains(&o) { self.caps[o - 0x40] } else { 0 };
        }
    }

    fn config_write(&mut self, offset: u16, data: &[u8]) {
        // Only the MSI-X message control's upper byte is writable (enable / function mask).
        for (i, &b) in data.iter().enumerate() {
            if offset as usize + i == CAP_MSIX as usize + 3 {
                let b = b & 0xC0;
                self.caps[(CAP_MSIX - 0x40) as usize + 3] = (self.caps[(CAP_MSIX - 0x40) as usize + 3] & 0x3F) | b;
                let mut m = self.shared.msix.lock().unwrap();
                m.enabled = b & 0x80 != 0;
                m.function_mask = b & 0x40 != 0;
                self.shared.send_pending(m);
            }
        }
    }

    fn bar_read(&mut self, _bar: u8, offset: u64, data: &mut [u8]) {
        let v = match offset {
            o if o < ISR => self.common_read(o - COMMON),
            o if o < DEVICE_CFG => {
                let mut m = self.shared.msix.lock().unwrap();
                let v = m.isr as u64;
                m.isr = 0; // read-to-clear
                if o == ISR { v } else { 0 }
            }
            o if o < NOTIFY => {
                self.dev.read_config(o - DEVICE_CFG, data);
                return;
            }
            o if o < MSIX_TABLE => 0,
            o if o < MSIX_PBA => {
                let (i, field) = (((o - MSIX_TABLE) / 16) as usize, (o - MSIX_TABLE) % 16);
                self.shared.msix.lock().unwrap().entries.get(i).map_or(0, |e| match field {
                    0 => e.addr & 0xFFFF_FFFF,
                    4 => e.addr >> 32,
                    8 => e.data as u64,
                    12 => e.masked as u64,
                    _ => 0,
                })
            }
            o => {
                let m = self.shared.msix.lock().unwrap();
                let first = (o - MSIX_PBA) as usize * 8;
                m.entries.iter().skip(first).take(64).enumerate().fold(0, |v, (i, e)| v | u64::from(e.pending) << i)
            }
        };
        from_u64(v, data);
    }

    fn bar_moved(&mut self, _bar: u8, addr: Option<u64>) {
        self.armed.clear();
        let (Some(addr), Some(this)) = (addr, self.this.clone()) else { return };
        let queues = self.shared.queues.len();
        if let Some(provider) = self.doorbells.clone() {
            for q in 0..queues {
                let gpa = addr + NOTIFY + q as u64 * NOTIFY_MULTIPLIER as u64;
                let (shared, this) = (self.shared.clone(), this.clone());
                let ring = Box::new(move || notify_from_host(&shared, &this, q));
                match provider.arm(gpa, 2, ring) {
                    Some(guard) => self.armed.push(guard),
                    None => {
                        self.armed.clear();
                        break;
                    }
                }
            }
            if !self.armed.is_empty() {
                log::debug!("virtio: {} queue doorbell(s) armed at {addr:#x}", self.armed.len());
                return;
            }
        }
        if let Some(provider) = self.fast_mmio.clone() {
            let shared = self.shared.clone();
            let handler = Arc::new(move |offset: u64, _data: &[u8]| {
                notify_from_host(&shared, &this, (offset / NOTIFY_MULTIPLIER as u64) as usize);
            });
            let len = queues as u64 * NOTIFY_MULTIPLIER as u64;
            self.armed.push(provider.register_write(addr + NOTIFY, len, handler));
        }
    }

    fn bar_write(&mut self, _bar: u8, offset: u64, data: &[u8]) {
        let v = to_u64(data);
        match offset {
            o if o < ISR => self.common_write(o - COMMON, v),
            o if o < DEVICE_CFG => {}
            o if o < NOTIFY => self.dev.write_config(o - DEVICE_CFG, data),
            o if o < MSIX_TABLE => self.notify(((o - NOTIFY) / NOTIFY_MULTIPLIER as u64) as usize),
            o if o < MSIX_PBA => {
                let (i, field) = (((o - MSIX_TABLE) / 16) as usize, (o - MSIX_TABLE) % 16);
                let mut m = self.shared.msix.lock().unwrap();
                if let Some(e) = m.entries.get_mut(i) {
                    match (field, data.len()) {
                        (0, 8) => e.addr = v,
                        (0, _) => e.addr = (e.addr & !0xFFFF_FFFF) | (v & 0xFFFF_FFFF),
                        (4, _) => e.addr = (e.addr & 0xFFFF_FFFF) | (v << 32),
                        (8, _) => e.data = v as u32,
                        (12, _) => e.masked = v & 1 != 0,
                        _ => {}
                    }
                }
                self.shared.send_pending(m);
            }
            _ => {}
        }
    }
}

/// Shared handle to a virtio PCI function: one clone goes on the PCI bus, others can be
/// kept by host threads to call [`VirtioPci::notify`] asynchronously.
pub struct VirtioHandle<D: VirtioDevice>(pub Arc<Mutex<VirtioPci<D>>>);

impl<D: VirtioDevice> Clone for VirtioHandle<D> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<D: VirtioDevice> VirtioHandle<D> {
    pub fn new(dev: VirtioPci<D>) -> Self {
        let h = Self(Arc::new(Mutex::new(dev)));
        h.0.lock().unwrap().this = Some(Arc::downgrade(&h.0));
        h
    }

    pub fn notify(&self, queue: usize) {
        self.0.lock().unwrap().notify(queue);
    }

    pub fn with_device<R>(&self, f: impl FnOnce(&mut D) -> R) -> R {
        f(self.0.lock().unwrap().device())
    }
}

impl<D: VirtioDevice> PciFunction for VirtioHandle<D> {
    fn ids(&self) -> PciIds {
        self.0.lock().unwrap().ids()
    }
    fn bars(&self) -> Vec<BarSpec> {
        self.0.lock().unwrap().bars()
    }
    fn capabilities_pointer(&self) -> u8 {
        self.0.lock().unwrap().capabilities_pointer()
    }
    fn config_read(&mut self, offset: u16, data: &mut [u8]) {
        self.0.lock().unwrap().config_read(offset, data)
    }
    fn config_write(&mut self, offset: u16, data: &[u8]) {
        self.0.lock().unwrap().config_write(offset, data)
    }
    fn bar_read(&mut self, bar: u8, offset: u64, data: &mut [u8]) {
        self.0.lock().unwrap().bar_read(bar, offset, data)
    }
    fn bar_write(&mut self, bar: u8, offset: u64, data: &[u8]) {
        self.0.lock().unwrap().bar_write(bar, offset, data)
    }
    fn bar_moved(&mut self, bar: u8, addr: Option<u64>) {
        self.0.lock().unwrap().bar_moved(bar, addr)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mem::{GuestMemoryExt, TestMemory};

    /// Returns every buffer as it comes.
    struct Echo;
    impl VirtioDevice for Echo {
        fn device_type(&self) -> u16 {
            1
        }
        fn features(&self) -> u64 {
            VIRTIO_F_VERSION_1
        }
        fn queue_count(&self) -> usize {
            1
        }
        fn read_config(&self, _: u64, _: &mut [u8]) {}
        fn process_queue(&mut self, _: usize, q: &mut Queue, mem: &dyn GuestMemoryAccess) -> bool {
            while let Ok(Some(c)) = q.pop(mem) {
                q.push_used(mem, c.head, 0).unwrap();
            }
            true
        }
    }

    #[derive(Default)]
    struct Msis(Mutex<Vec<(u64, u32)>>);
    impl InterruptSink for Msis {
        fn msi(&self, addr: u64, data: u32) {
            self.0.lock().unwrap().push((addr, data));
        }
        fn set_gsi(&self, _: u32, _: bool) {}
    }

    /// Guest memory whose avail index is always one ahead: a ring that never empties.
    struct Refilled(TestMemory);
    impl GuestMemoryAccess for Refilled {
        fn host_ptr(&self, gpa: u64, len: usize) -> Option<*mut u8> {
            if gpa == 0x2002 {
                let next = self.0.read_u16(0x3002).unwrap().wrapping_add(1);
                self.0.write_u16(0x2002, next).unwrap();
            }
            self.0.host_ptr(gpa, len)
        }
    }

    struct Fast;
    impl QueueProcessor for Fast {
        fn process(&self, q: &mut Queue, mem: &dyn GuestMemoryAccess) -> bool {
            Echo.process_queue(0, q, mem)
        }
    }

    struct FastEcho;
    impl VirtioDevice for FastEcho {
        fn device_type(&self) -> u16 {
            1
        }
        fn features(&self) -> u64 {
            VIRTIO_F_VERSION_1
        }
        fn queue_count(&self) -> usize {
            1
        }
        fn read_config(&self, _: u64, _: &mut [u8]) {}
        fn process_queue(&mut self, _: usize, _: &mut Queue, _: &dyn GuestMemoryAccess) -> bool {
            false
        }
        fn queue_processor(&self, _: usize) -> Option<Arc<dyn QueueProcessor>> {
            Some(Arc::new(Fast))
        }
    }

    fn a_full_ring_lets_go<D: VirtioDevice>(dev: D) {
        let mem = Arc::new(Refilled(TestMemory::new(0x10000)));
        let mut d = VirtioHandle::new(VirtioPci::new(dev, mem.clone(), Arc::new(Msis::default())));
        for (o, v) in [(0x20, 0x1000u32), (0x28, 0x2000), (0x30, 0x3000), (0x1C, 1), (0x14, 4)] {
            d.bar_write(BAR, o, &v.to_le_bytes());
        }
        let used = || mem.0.read_u16(0x3002).unwrap();
        let start = Instant::now();
        d.bar_write(BAR, NOTIFY, &[0, 0]);
        // The rest goes on by itself...
        let seen = used();
        while used() == seen {
            assert!(start.elapsed() < Duration::from_secs(20), "the queue stopped");
            std::thread::sleep(REST);
        }
        // ...and a reset ends it.
        d.bar_write(BAR, 0x14, &0u32.to_le_bytes());
        assert!(start.elapsed() < Duration::from_secs(20));
        let seen = used();
        std::thread::sleep(TURN);
        assert_eq!(used(), seen);
    }

    #[test]
    fn a_ring_that_never_empties_does_not_hold_the_device() {
        a_full_ring_lets_go(Echo);
        a_full_ring_lets_go(FastEcho);
    }

    #[test]
    fn an_interrupt_raised_while_masked_arrives_later() {
        let (mem, msis) = (Arc::new(TestMemory::new(0x10000)), Arc::new(Msis::default()));
        let mut d = VirtioPci::new(Echo, mem.clone(), msis.clone());
        let w = |d: &mut VirtioPci<Echo>, o: u64, v: u32| d.bar_write(BAR, o, &v.to_le_bytes());
        for (o, v) in [(0x1A, 0), (0x20, 0x1000), (0x28, 0x2000), (0x30, 0x3000), (0x1C, 1), (0x14, 4)] {
            w(&mut d, o, v);
        }
        w(&mut d, MSIX_TABLE, 0xFEE0_0000);
        w(&mut d, MSIX_TABLE + 8, 0x51);
        d.config_write(CAP_MSIX + 3, &[0x80]);
        let pending = |d: &mut VirtioPci<Echo>| {
            let mut b = [0; 4];
            d.bar_read(BAR, MSIX_PBA, &mut b);
            u32::from_le_bytes(b)
        };
        let mut submitted = 0;
        let mut submit = |d: &mut VirtioPci<Echo>| {
            submitted += 1;
            mem.write_u16(0x2002, submitted).unwrap();
            d.bar_write(BAR, NOTIFY, &[0, 0]);
        };
        // Masked by its table entry, as after a reset.
        submit(&mut d);
        assert_eq!((pending(&mut d), msis.0.lock().unwrap().len()), (1, 0));
        w(&mut d, MSIX_TABLE + 12, 0);
        assert_eq!(*msis.0.lock().unwrap(), [(0xFEE0_0000, 0x51)]);
        assert_eq!(pending(&mut d), 0);
        // Masked with the whole function.
        d.config_write(CAP_MSIX + 3, &[0xC0]);
        submit(&mut d);
        assert_eq!((pending(&mut d), msis.0.lock().unwrap().len()), (1, 1));
        d.config_write(CAP_MSIX + 3, &[0x80]);
        assert_eq!((pending(&mut d), msis.0.lock().unwrap().len()), (0, 2));
        submit(&mut d);
        assert_eq!(msis.0.lock().unwrap().len(), 3);
    }
}
