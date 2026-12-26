//! virtio-gpu device (2D, and virgl 3D on the host's OpenGL) with a VGA-compatible boot display,
//! presented as a single PCI function like QEMU's `virtio-vga` (`1af4:1050`, class 03/00/00).
//! See `docs/gpu.md`.
//!
//! vCPUs only move descriptor chains to the GPU thread, which owns the GL context, executes the
//! commands, and completes them (fenced ones when the host GPU is done).

mod proto;
mod screen;
mod soft;
mod worker;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use devices::bochs::BochsDisplay;
use devices::display::{Display, MemoryMapper};
use devices::irq::{InterruptSink, MmioFastPath};
use devices::mem::GuestMemoryAccess;
use devices::pci::{BarSpec, PciFunction, PciIds};
use devices::virtio::queue::Queue;
use devices::virtio::{QueueProcessor, VIRTIO_F_RING_INDIRECT_DESC, VIRTIO_F_VERSION_1, VirtioDevice, VirtioHandle, VirtioPci};

use screen::Screen;
use worker::{Msg, WorkerInfo};

const QUEUES: usize = 2;

/// Finished chains waiting to be put in the used ring: (head, bytes written).
type Completions = Arc<[Mutex<Vec<(u16, u32)>>; QUEUES]>;

struct GpuQueue {
    index: usize,
    tx: Mutex<Sender<Msg>>,
    done: Completions,
    epoch: Arc<AtomicU64>,
    /// Chains handed to the GPU thread and not returned yet, and the epoch they belong to.
    in_flight: Mutex<(u64, usize)>,
}

impl QueueProcessor for GpuQueue {
    fn process(&self, queue: &mut Queue, mem: &dyn GuestMemoryAccess) -> bool {
        let epoch = self.epoch.load(Ordering::Acquire);
        let mut in_flight = self.in_flight.lock().unwrap();
        if in_flight.0 != epoch {
            *in_flight = (epoch, 0);
        }
        // A driver cannot have more requests pending than descriptors; one that reuses them would fill our memory.
        while in_flight.1 < queue.size as usize {
            match queue.pop(mem) {
                Ok(Some(chain)) => {
                    in_flight.1 += 1;
                    if self.tx.lock().unwrap().send(Msg::Chain { queue: self.index, chain, epoch }).is_err() {
                        break;
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    log::warn!("virtio-gpu: queue {}: {e}", self.index);
                    break;
                }
            }
        }
        let done = std::mem::take(&mut *self.done[self.index].lock().unwrap());
        in_flight.1 = in_flight.1.saturating_sub(done.len());
        for (head, len) in &done {
            if let Err(e) = queue.push_used(mem, *head, *len) {
                log::warn!("virtio-gpu: queue {}: {e}", self.index);
            }
        }
        !done.is_empty()
    }
}

pub struct VirtioGpu {
    tx: Sender<Msg>,
    done: Completions,
    epoch: Arc<AtomicU64>,
    screen: Arc<Screen>,
    info: WorkerInfo,
    thread: Option<JoinHandle<()>>,
}

impl VirtioDevice for VirtioGpu {
    fn device_type(&self) -> u16 {
        16
    }

    fn features(&self) -> u64 {
        let virgl = if self.info.accelerator.is_some() { proto::F_VIRGL } else { 0 };
        VIRTIO_F_VERSION_1 | VIRTIO_F_RING_INDIRECT_DESC | proto::F_EDID | virgl
    }

    fn queue_count(&self) -> usize {
        QUEUES
    }

    fn read_config(&self, offset: u64, data: &mut [u8]) {
        let words = [0u32, 0, 1, self.info.capsets.len() as u32, 0]; // events_read, events_clear, num_scanouts, num_capsets, blob_alignment
        for (i, b) in data.iter_mut().enumerate() {
            let o = offset as usize + i;
            *b = words.get(o / 4).map_or(0, |w| w.to_le_bytes()[o % 4]);
        }
    }

    fn process_queue(&mut self, _index: usize, _queue: &mut Queue, _mem: &dyn GuestMemoryAccess) -> bool {
        false // every queue has a processor
    }

    fn queue_processor(&self, index: usize) -> Option<Arc<dyn QueueProcessor>> {
        Some(Arc::new(GpuQueue { index, tx: Mutex::new(self.tx.clone()), done: self.done.clone(), epoch: self.epoch.clone(), in_flight: Default::default() }))
    }

    /// Returns once the GPU thread has let go of every guest buffer.
    fn reset(&mut self) {
        self.epoch.fetch_add(1, Ordering::AcqRel);
        let (ack, wait) = sync_channel(1);
        if self.tx.send(Msg::Reset(ack)).is_ok() {
            let _ = wait.recv();
        }
        self.done.iter().for_each(|d| d.lock().unwrap().clear());
        self.screen.clear();
    }
}

impl Drop for VirtioGpu {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Shutdown);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// The PCI function: virtio registers in BAR4, boot framebuffer in BAR0, dispi registers in BAR2.
struct VgaGpu {
    virtio: VirtioHandle<VirtioGpu>,
    vga: BochsDisplay,
}

const BAR_VIRTIO: u8 = 4;

impl PciFunction for VgaGpu {
    fn ids(&self) -> PciIds {
        PciIds { class: 0x03_00_00, ..self.virtio.ids() }
    }
    fn bars(&self) -> Vec<BarSpec> {
        let mut b = self.vga.bars();
        b.extend(self.virtio.bars());
        b
    }
    fn capabilities_pointer(&self) -> u8 {
        self.virtio.capabilities_pointer()
    }
    fn config_read(&mut self, offset: u16, data: &mut [u8]) {
        self.virtio.config_read(offset, data)
    }
    fn config_write(&mut self, offset: u16, data: &[u8]) {
        self.virtio.config_write(offset, data)
    }
    fn bar_read(&mut self, bar: u8, offset: u64, data: &mut [u8]) {
        if bar == BAR_VIRTIO { self.virtio.bar_read(bar, offset, data) } else { self.vga.bar_read(bar, offset, data) }
    }
    fn bar_write(&mut self, bar: u8, offset: u64, data: &[u8]) {
        if bar == BAR_VIRTIO { self.virtio.bar_write(bar, offset, data) } else { self.vga.bar_write(bar, offset, data) }
    }
    fn bar_moved(&mut self, bar: u8, addr: Option<u64>) {
        if bar == BAR_VIRTIO { self.virtio.bar_moved(bar, addr) } else { self.vga.bar_moved(bar, addr) }
    }
}

pub struct GpuConfig {
    /// Preferred size of the virtual monitor.
    pub resolution: (u32, u32),
    /// Try the host's OpenGL; `false` leaves a 2D-only device.
    pub accelerate: bool,
}

/// Builds the GPU: the function for the PCI bus and the screen for the viewer. Without a usable host
/// OpenGL the device still works, 2D only ([`Display::accelerator`] is then `None`).
pub fn attach(
    cfg: GpuConfig,
    mem: Arc<dyn GuestMemoryAccess>,
    irq: Arc<dyn InterruptSink>,
    mapper: Arc<dyn MemoryMapper>,
    fast_mmio: Arc<dyn MmioFastPath>,
) -> (Box<dyn PciFunction>, Arc<dyn Display>) {
    let (vga, boot) = BochsDisplay::with_preferred(mapper, cfg.resolution);
    let screen = Arc::new(Screen::new(boot));
    let done: Completions = Default::default();
    let (tx, rx) = channel();
    let (info_tx, info_rx) = sync_channel(1);
    let ctx = worker::Setup { mem: mem.clone(), screen: screen.clone(), done: done.clone(), resolution: cfg.resolution, accelerate: cfg.accelerate };
    let thread = std::thread::Builder::new().name("gpu".into()).spawn(move || worker::run(ctx, rx, info_tx)).expect("spawn GPU thread");
    let info = info_rx.recv().unwrap_or_default();
    screen.set_accelerator(info.accelerator.clone());
    let dev = VirtioGpu { tx: tx.clone(), done, epoch: Default::default(), screen: screen.clone(), info, thread: Some(thread) };
    let pci = VirtioPci::new(dev, mem, irq).with_fast_mmio(fast_mmio);
    let _ = tx.send(Msg::Notifier(pci.queue_notifier()));
    (Box::new(VgaGpu { virtio: VirtioHandle::new(pci), vga }), screen)
}

#[cfg(test)]
mod tests;
