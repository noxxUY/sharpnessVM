//! Virtio 1.x over PCI ("modern" transport only), see `docs/platform.md`.
//!
//! BAR4 (64-bit, 32 KiB) layout:
//! `0x0000` common cfg · `0x1000` ISR · `0x2000` device cfg · `0x3000` notify · `0x4000` MSI-X table · `0x5000` PBA

pub mod blk;
pub mod queue;

use std::sync::Arc;

use crate::bus::{from_u64, to_u64};
use crate::irq::{DoorbellProvider, InterruptSink};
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
    fn reset(&mut self) {}
}

#[derive(Clone, Copy, Default)]
struct MsixEntry {
    addr: u64,
    data: u32,
    masked: bool,
}

pub struct VirtioPci<D: VirtioDevice> {
    dev: D,
    mem: Arc<dyn GuestMemoryAccess>,
    irq: Arc<dyn InterruptSink>,
    caps: [u8; 0xC0], // config space 0x40..0x100
    queues: Vec<Queue>,
    device_feature_select: u32,
    driver_feature_select: u32,
    driver_features: u64,
    status: u8,
    config_generation: u8,
    queue_select: u16,
    msix_config: u16,
    msix: Vec<MsixEntry>,
    msix_enabled: bool,
    msix_function_mask: bool,
    isr: u8,
    doorbells: Option<Arc<dyn DoorbellProvider>>,
    /// Weak self-reference so doorbell threads can reach the device (set by VirtioHandle).
    this: Option<std::sync::Weak<std::sync::Mutex<VirtioPci<D>>>>,
    armed: Vec<Box<dyn Send>>,
}

impl<D: VirtioDevice> VirtioPci<D> {
    /// Uses hypervisor doorbells for queue notifications (needs [`VirtioHandle`]).
    pub fn with_doorbells(mut self, provider: Arc<dyn DoorbellProvider>) -> Self {
        self.doorbells = Some(provider);
        self
    }

    pub fn new(dev: D, mem: Arc<dyn GuestMemoryAccess>, irq: Arc<dyn InterruptSink>) -> Self {
        let queues: Vec<Queue> = (0..dev.queue_count()).map(|_| Queue::new(dev.queue_max_size())).collect();
        let vectors = queues.len() + 1;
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
        Self {
            dev,
            mem,
            irq,
            caps,
            queues,
            device_feature_select: 0,
            driver_feature_select: 0,
            driver_features: 0,
            status: 0,
            config_generation: 0,
            queue_select: 0,
            msix_config: 0xFFFF,
            msix: vec![MsixEntry { masked: true, ..Default::default() }; vectors],
            msix_enabled: false,
            msix_function_mask: false,
            isr: 0,
            doorbells: None,
            this: None,
            armed: Vec::new(),
        }
    }

    fn reset(&mut self) {
        self.dev.reset();
        self.queues.iter_mut().for_each(Queue::reset);
        self.driver_features = 0;
        self.status = 0;
        self.isr = 0;
        self.msix_config = 0xFFFF;
    }

    fn signal(&mut self, vector: u16) {
        self.isr |= 1;
        if !self.msix_enabled || self.msix_function_mask || vector == 0xFFFF {
            // INTx is not wired on this machine; drivers without MSI-X poll the used ring.
            return;
        }
        if let Some(e) = self.msix.get(vector as usize).copied() {
            if !e.masked {
                self.irq.msi(e.addr, e.data);
            }
        }
    }

    /// Processes queue `index` as if the guest had notified it, and interrupts the guest
    /// if the used ring changed. Host threads use this (via [`VirtioHandle`]) to deliver
    /// asynchronous completions such as received network frames.
    pub fn notify(&mut self, index: usize) {
        if self.status & STATUS_DRIVER_OK == 0 || index >= self.queues.len() {
            return;
        }
        let mem = self.mem.clone();
        let q = &mut self.queues[index];
        let old_used = q.used_index();
        self.dev.process_queue(index, q, mem.as_ref());
        q.publish_avail_event(mem.as_ref());
        // Buffers may have arrived between the last pop and publishing avail_event; the
        // driver won't notify for those, so drain them now.
        if q.event_idx {
            self.dev.process_queue(index, q, mem.as_ref());
            q.publish_avail_event(mem.as_ref());
        }
        if q.needs_interrupt(mem.as_ref(), old_used) {
            let v = q.msix_vector;
            self.signal(v);
        }
    }

    fn offered_features(&self) -> u64 {
        self.dev.features() | VIRTIO_F_RING_EVENT_IDX
    }

    pub fn device(&mut self) -> &mut D {
        &mut self.dev
    }

    /// True once the driver has set DRIVER_OK (and not reset the device since).
    pub fn driver_ok(&self) -> bool {
        self.status & STATUS_DRIVER_OK != 0
    }

    fn selected(&mut self) -> Option<&mut Queue> {
        self.queues.get_mut(self.queue_select as usize)
    }

    fn common_read(&mut self, offset: u64) -> u64 {
        let q = self.queues.get(self.queue_select as usize);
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
            0x12 => self.queues.len() as u64,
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
                        self.queues.iter_mut().for_each(|q| q.event_idx = event_idx);
                    }
                    self.status = s;
                }
            }
            0x16 => self.queue_select = v as u16,
            0x18 => {
                if let Some(q) = self.selected() {
                    let n = (v as u16).min(q.max_size);
                    q.size = if n.is_power_of_two() { n } else { q.max_size };
                }
            }
            0x1A => {
                if let Some(q) = self.selected() {
                    q.msix_vector = v as u16;
                }
            }
            0x1C => {
                if let Some(q) = self.selected() {
                    q.ready = v & 1 != 0;
                }
            }
            0x20 => self.selected().into_iter().for_each(|q| q.desc_table = set_lo(q.desc_table)),
            0x24 => self.selected().into_iter().for_each(|q| q.desc_table = set_hi(q.desc_table)),
            0x28 => self.selected().into_iter().for_each(|q| q.avail_ring = set_lo(q.avail_ring)),
            0x2C => self.selected().into_iter().for_each(|q| q.avail_ring = set_hi(q.avail_ring)),
            0x30 => self.selected().into_iter().for_each(|q| q.used_ring = set_lo(q.used_ring)),
            0x34 => self.selected().into_iter().for_each(|q| q.used_ring = set_hi(q.used_ring)),
            _ => {}
        }
    }
}

impl<D: VirtioDevice> PciFunction for VirtioPci<D> {
    fn ids(&self) -> PciIds {
        let ty = self.dev.device_type();
        let class = match ty {
            1 => 0x02_00_00, // network
            2 => 0x01_80_00, // mass storage (other)
            _ => 0xFF_00_00,
        };
        PciIds { vendor: 0x1AF4, device: 0x1040 + ty, class, revision: 1, subsystem_vendor: 0x1AF4, subsystem: 0x1100 }
    }

    fn bars(&self) -> Vec<BarSpec> {
        vec![BarSpec { index: BAR, size: BAR_SIZE, is_64bit: true }]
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
                self.msix_enabled = b & 0x80 != 0;
                self.msix_function_mask = b & 0x40 != 0;
            }
        }
    }

    fn bar_read(&mut self, _bar: u8, offset: u64, data: &mut [u8]) {
        let v = match offset {
            o if o < ISR => self.common_read(o - COMMON),
            o if o < DEVICE_CFG => {
                let v = self.isr as u64;
                self.isr = 0; // read-to-clear
                if o == ISR { v } else { 0 }
            }
            o if o < NOTIFY => {
                self.dev.read_config(o - DEVICE_CFG, data);
                return;
            }
            o if o < MSIX_TABLE => 0,
            o if o < MSIX_PBA => {
                let (i, field) = (((o - MSIX_TABLE) / 16) as usize, (o - MSIX_TABLE) % 16);
                self.msix.get(i).map_or(0, |e| match field {
                    0 => e.addr & 0xFFFF_FFFF,
                    4 => e.addr >> 32,
                    8 => e.data as u64,
                    12 => e.masked as u64,
                    _ => 0,
                })
            }
            _ => 0, // PBA: nothing pending (masked interrupts are dropped)
        };
        from_u64(v, data);
    }

    fn bar_moved(&mut self, _bar: u8, addr: Option<u64>) {
        self.armed.clear();
        let (Some(addr), Some(provider), Some(this)) = (addr, self.doorbells.clone(), self.this.clone()) else { return };
        for q in 0..self.queues.len() {
            let gpa = addr + NOTIFY + q as u64 * NOTIFY_MULTIPLIER as u64;
            let this = this.clone();
            let ring = Box::new(move || {
                if let Some(dev) = this.upgrade() {
                    dev.lock().unwrap().notify(q);
                }
            });
            match provider.arm(gpa, 2, ring) {
                Some(guard) => self.armed.push(guard),
                None => {
                    self.armed.clear();
                    return;
                }
            }
        }
        log::debug!("virtio: {} queue doorbell(s) armed at {addr:#x}", self.armed.len());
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
                if let Some(e) = self.msix.get_mut(i) {
                    match (field, data.len()) {
                        (0, 8) => e.addr = v,
                        (0, _) => e.addr = (e.addr & !0xFFFF_FFFF) | (v & 0xFFFF_FFFF),
                        (4, _) => e.addr = (e.addr & 0xFFFF_FFFF) | (v << 32),
                        (8, _) => e.data = v as u32,
                        (12, _) => e.masked = v & 1 != 0,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
}

/// Shared handle to a virtio PCI function: one clone goes on the PCI bus, others can be
/// kept by host threads to call [`VirtioPci::notify`] asynchronously.
pub struct VirtioHandle<D: VirtioDevice>(pub Arc<std::sync::Mutex<VirtioPci<D>>>);

impl<D: VirtioDevice> Clone for VirtioHandle<D> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<D: VirtioDevice> VirtioHandle<D> {
    pub fn new(dev: VirtioPci<D>) -> Self {
        let h = Self(Arc::new(std::sync::Mutex::new(dev)));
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
