//! The graphics card macOS has a driver for when it is a guest (PCI `106b:eeee`, AppleParavirtGPU).
//!
//! The driver sends commands through rings in guest memory: a root ring named in the registers, and child rings the
//! root one defines. Each command ends by publishing a number, its stamp, in a slot of a table shared by all rings.

mod bytes;
mod gpu;
mod info;
mod screen;
mod task;
mod work;

use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use devices::bochs::{self, BochsDisplay};
use devices::bus::{from_u64, to_u64};
use devices::display::{Display, MemoryMapper};
use devices::irq::InterruptSink;
use devices::mem::{GuestMemoryAccess, GuestMemoryExt, barrier};
use devices::pci::{BarSpec, PciFunction, PciIds};

use bytes::{u16_at, u32_at, u64_at};
use gpu::{Gpu, Guest};
use screen::Port;
use task::{PAGE, Task, Tasks};
use work::Census;

const REGISTERS: u64 = 0x4000;
/// Below the registers of the driver: the ones of a plain display, whose memory is another BAR. The firmware and the
/// start of macOS draw there.
const PLAIN: u64 = 0x1000;
const BAR_REGISTERS: u8 = 0;
const BAR_MEMORY: u8 = 2;
const CAP_MSI: u16 = 0x80;
/// The only version of the protocol spoken here, the one the driver of Intel Macs asks for.
const VERSION: u32 = 6;
const RINGS: usize = 33;
const HEADER: u32 = 12;
const MAX_ROOT: u32 = 0x20000;
const HEALTHY: u32 = u32::MAX;
const STACK: usize = 64 << 20;

#[derive(Default)]
struct Msi {
    enabled: bool,
    addr: u64,
    data: u32,
}

/// A ring of commands. Number 0 is the root one.
#[derive(Clone)]
struct Ring {
    /// Physical address of each page; the root ring is contiguous and starts inside its mapping.
    pages: Arc<Vec<u64>>,
    size: u32,
    read: u32,
    /// Where the driver counts what it wrote; the root ring has a register for it.
    node: Option<u64>,
    slot: u32,
}

#[derive(Default)]
struct State {
    msi: Msi,
    version: u32,
    root_page: u32,
    /// Mapping of the root ring: page, length, start of the ring.
    geometry: (u32, u32, u32),
    written: u32,
    rings: Vec<Option<Ring>>,
    displays: u32,
    stamps: u32,
    /// The worker is running a command.
    busy: bool,
    closed: bool,
}

struct Shared {
    state: Mutex<State>,
    /// New commands, or the worker finished one.
    changed: Condvar,
    mem: Arc<dyn GuestMemoryAccess>,
    irq: Arc<dyn InterruptSink>,
}

struct Command {
    ring: usize,
    slot: u32,
    opcode: u16,
    stamp: u32,
    payload: Vec<u8>,
}

pub struct MacGpu {
    shared: Arc<Shared>,
    plain: BochsDisplay,
    worker: Option<std::thread::JoinHandle<()>>,
    draws: bool,
}

impl MacGpu {
    /// `preferred`: size of the display's first mode. With `census`, a folder, notes there what the guest uses.
    pub fn new(
        mem: Arc<dyn GuestMemoryAccess>,
        irq: Arc<dyn InterruptSink>,
        mapper: Arc<dyn MemoryMapper>,
        preferred: (u32, u32),
        census: Option<std::path::PathBuf>,
    ) -> std::io::Result<(Self, Arc<dyn Display>)> {
        let state = State { rings: vec![None; RINGS], ..State::default() };
        let shared = Arc::new(Shared { state: Mutex::new(state), changed: Condvar::new(), mem: mem.clone(), irq });
        let (plain, start) = BochsDisplay::with_preferred(mapper, preferred);
        let port = Port::new(mem, preferred, start);
        let screen = port.screen.clone();
        let notes = census.clone();
        let census = census.map(Census::new).transpose()?;
        let mut gpu = Gpu::new().inspect_err(|e| log::warn!("macgpu: {e}")).ok();
        let draws = gpu.is_some();
        if let Some(g) = &mut gpu {
            g.notes = notes;
        }
        let mut worker = Worker { shared: shared.clone(), tasks: Tasks::default(), port, gpu, census, epoch: 0 };
        // Shaders are translated branch inside branch.
        let worker = std::thread::Builder::new().name("macgpu".into()).stack_size(STACK).spawn(move || worker.run())?;
        Ok((Self { shared, plain, worker: Some(worker), draws }, screen))
    }

    /// False: this PC has no graphics card that can do it, and macOS would show nothing.
    pub fn draws(&self) -> bool {
        self.draws
    }
}

impl Drop for MacGpu {
    fn drop(&mut self) {
        self.shared.lock().closed = true;
        self.shared.changed.notify_all();
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn interrupt(&self, s: MutexGuard<'_, State>) {
        let message = s.msi.enabled.then_some((s.msi.addr, s.msi.data));
        drop(s);
        if let Some((addr, data)) = message {
            self.irq.msi(addr, data);
        }
    }

    fn read(&self, offset: u64) -> u32 {
        let mut s = self.lock();
        match offset {
            0x1000 => u32::from(s.rings[0].is_some()),
            0x100C => s.rings[0].as_ref().map_or(0, |r| r.read),
            0x1014 | 0x1018 => {
                let v = std::mem::take(if offset == 0x1014 { &mut s.displays } else { &mut s.stamps });
                log::trace!("macgpu: read {offset:#x} = {v:#x}");
                v
            }
            0x101C => s.root_page,
            0x1034 => s.version,
            0x103C => if s.rings[0].is_some() { HEALTHY } else { 0 },
            0x1224 => 16,
            0x122C => 1,
            _ => 0,
        }
    }

    fn write(&self, offset: u64, v: u32) {
        let mut s = self.lock();
        let running = s.rings[0].is_some();
        log::trace!("macgpu: write {offset:#x} = {v:#x}");
        match offset {
            0x1000 if v == 0 => self.stop(s),
            0x1000 if !running => {
                let accepted = self.root_ring(&s);
                log::info!("macgpu: root ring {:x?}, accepted {}", s.geometry, accepted.is_some());
                s.rings[0] = accepted;
                self.changed.notify_all();
            }
            0x1004 if !running => s.geometry.1 = v,
            0x1010 if !running => s.geometry.2 = v,
            0x1030 if !running => s.geometry.0 = v,
            0x1008 => {
                s.written = v;
                self.changed.notify_all();
            }
            0x101C => {
                if s.root_page != 0 {
                    s = self.stopped(s);
                }
                s.root_page = v;
            }
            // Doorbells of a child ring and of the display.
            0x1020 | 0x1220 => self.changed.notify_all(),
            0x1034 if v & 1 << 31 == 0 => {
                log::info!("macgpu: the driver asks for version {v}");
                s.version = if v == 0 { 0 } else if v >= VERSION { VERSION } else { v | 1 << 31 };
            }
            _ => log::debug!("macgpu: register {offset:#x} = {v:#x}"),
        }
    }

    fn root_ring(&self, s: &State) -> Option<Ring> {
        let (page, length, start) = s.geometry;
        let ok = s.version == VERSION
            && s.root_page != 0
            && u64::from(length) % PAGE == 0
            && length <= MAX_ROOT
            && start != 0
            && start % 0x400 == 0
            && start < length;
        let base = u64::from(page) * PAGE;
        self.mem.host_ptr(base, length as usize).filter(|_| ok)?;
        let pages = (0..u64::from(length) / PAGE).map(|i| base + i * PAGE).collect();
        Some(Ring { pages: Arc::new(pages), size: length - start, read: 0, node: None, slot: 0 })
    }

    /// Waits for the command that is running and forgets every ring: the driver takes their memory back.
    fn stopped<'a>(&'a self, mut s: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        s.rings.iter_mut().for_each(|r| *r = None);
        s.written = 0;
        while s.busy && !s.closed {
            s = self.changed.wait(s).unwrap_or_else(|e| e.into_inner());
        }
        s
    }

    fn stop(&self, s: MutexGuard<'_, State>) {
        drop(self.stopped(s));
    }

    fn slot_address(s: &State, slot: u32) -> u64 {
        u64::from(s.geometry.0) * PAGE + u64::from(slot) * 4
    }

    /// Reads from a ring at the free-running position `at`.
    fn ring_bytes(&self, s: &State, ring: &Ring, at: u32, buf: &mut [u8]) -> Option<()> {
        let start = if ring.node.is_none() { s.geometry.2 } else { 0 };
        let mut done = 0;
        while done < buf.len() {
            let position = start + at.wrapping_add(done as u32) % ring.size;
            let (page, inside) = (position as usize / PAGE as usize, position as usize % PAGE as usize);
            let n = (buf.len() - done).min(PAGE as usize - inside).min((start + ring.size - position) as usize);
            self.mem.read_bytes(ring.pages.get(page)? + inside as u64, &mut buf[done..done + n]).ok()?;
            done += n;
        }
        Some(())
    }

    /// Takes the next command of ring `n`, if there is one and nothing holds it back.
    fn take(&self, s: &mut State, n: usize) -> Option<Command> {
        let ring = s.rings[n].clone()?;
        let written = match ring.node {
            Some(node) => self.mem.read_u32(node).ok()?,
            None => s.written,
        };
        barrier(); // the count says the bytes are there
        let there = written.wrapping_sub(ring.read);
        if there < HEADER || there > ring.size {
            return None;
        }
        let mut header = [0; HEADER as usize];
        self.ring_bytes(s, &ring, ring.read, &mut header)?;
        let (barriers, length) = (u32::from(u16_at(&header, 2)), u32_at(&header, 4));
        let first = HEADER + 8 * barriers;
        if length < first || length > ring.size {
            log::warn!("macgpu: ring {n} holds a command of {length} bytes; skipped what is there");
            self.advance(s, n, there);
            return None;
        }
        if length > there {
            return None;
        }
        let mut data = vec![0; (length - HEADER) as usize];
        self.ring_bytes(s, &ring, ring.read.wrapping_add(HEADER), &mut data)?;
        for b in data.chunks_exact(8).take(barriers as usize) {
            let (slot, value) = (u32_at(b, 0), u32_at(b, 4));
            let now = if slot < 1024 { self.mem.read_u32(Self::slot_address(s, slot)).ok()? } else { value };
            if (now.wrapping_sub(value) as i32) < 0 {
                return None;
            }
        }
        self.advance(s, n, length);
        let payload = data.split_off((first - HEADER) as usize);
        Some(Command { ring: n, slot: ring.slot, opcode: u16_at(&header, 0), stamp: u32_at(&header, 8), payload })
    }

    fn advance(&self, s: &mut State, n: usize, by: u32) {
        if let Some(r) = &mut s.rings[n] {
            r.read = r.read.wrapping_add(by);
            if let Some(node) = r.node {
                let _ = self.mem.write_u32(node + 4, r.read);
            }
        }
    }
}

/// Runs the commands of every ring, one at a time.
struct Worker {
    shared: Arc<Shared>,
    tasks: Tasks,
    port: Port,
    /// `None` = nothing can be drawn on this PC.
    gpu: Option<Gpu>,
    census: Option<Census>,
    /// The root page the tasks belong to.
    epoch: u32,
}

impl Worker {
    fn run(&mut self) {
        let shared = self.shared.clone();
        let mut turn = 0;
        loop {
            let mut late = false;
            let mut s = shared.lock();
            let command = loop {
                if s.closed {
                    return;
                }
                if s.root_page != self.epoch {
                    self.epoch = s.root_page;
                    self.tasks.clear();
                    if let Some(g) = &mut self.gpu {
                        g.forget_all();
                    }
                    self.port.reset();
                }
                // Each time another ring goes first, or a busy one would leave the rest without a turn.
                let next = (0..RINGS).find_map(|i| shared.take(&mut s, (turn + i) % RINGS));
                if let Some(c) = next {
                    if late {
                        log::debug!("macgpu: ring {} had a command nobody told about", c.ring);
                    }
                    turn = c.ring + 1;
                    break c;
                }
                if self.port.waiting() && s.displays & 1 == 0 {
                    s.displays |= 1;
                    shared.interrupt(s);
                    s = shared.lock();
                }
                // The driver enables events without telling; the limit is for those.
                let (again, limit) = shared.changed.wait_timeout(s, std::time::Duration::from_millis(100)).unwrap_or_else(|e| e.into_inner());
                (s, late) = (again, limit.timed_out());
            };
            s.busy = true;
            drop(s);
            let display = self.command(&command);
            let mut s = shared.lock();
            // Not if the rings were taken away meanwhile: the table is not theirs any more.
            if s.rings[command.ring].is_some() {
                barrier();
                let _ = shared.mem.write_u32(Shared::slot_address(&s, command.slot), command.stamp);
                s.stamps |= 1 << (command.slot % 32);
            }
            s.displays |= u32::from(display);
            s.busy = false;
            shared.changed.notify_all();
            shared.interrupt(s);
            log::debug!("macgpu: ring {} stamp {:#x} done", command.ring, command.stamp);
        }
    }

    /// True = the display needs an interrupt.
    fn command(&mut self, c: &Command) -> bool {
        let p = &c.payload;
        let (a, b) = (u32_at(p, 0), u32_at(p, 4));
        if let Some(census) = &mut self.census {
            census.count(format!("ring {} opcode {}", c.ring, c.opcode));
        }
        log::debug!("macgpu: ring {} opcode {} stamp {:#x} {:02x?}", c.ring, c.opcode, c.stamp, &p[..p.len().min(48)]);
        match c.opcode {
            0 | 30 | 61 => {}
            1 if a == 0 => {
                let display = self.port.share(u64::from(b) * PAGE);
                let _ = self.shared.mem.write_u32(u64::from(self.epoch) * PAGE + 0x900, b);
                return display;
            }
            2 => self.port.acknowledge(b),
            6 | 7 => {
                let reference = u32_at(p, if c.opcode == 6 { 4 } else { 8 });
                if let Some(kernel) = self.tasks.get(0) {
                    return self.port.present(kernel, reference, kernel.record(reference).as_ref());
                }
            }
            48 | 49 => self.child(a, c.opcode == 48),
            51 => {
                if self.tasks.set_objects(a, u64::from(b) * PAGE, u32_at(p, 8)).is_none() {
                    log::warn!("macgpu: objects for task {a}, which does not exist");
                }
            }
            56 => {
                let (id, page) = (a >> 1, u32_at(p, 12));
                let task = Task::new(self.shared.mem.clone(), u64::from(page) * PAGE, u64_at(p, 4));
                if task.is_some_and(|t| self.tasks.define(id, t)) {
                    self.task_page(id, page);
                } else {
                    log::warn!("macgpu: task {id} refused");
                }
            }
            32 => {
                self.tasks.delete(a);
                if let Some(g) = &mut self.gpu {
                    g.forget_task(a);
                }
                self.task_page(a, 0);
            }
            // The tables are read each time they are needed: only the texels are looked at again.
            60 => {
                log::info!("macgpu: object {b} of task {a} moved");
                if let Some(g) = &mut self.gpu {
                    g.changed(a, b);
                }
            }
            57 | 34 | 54 => {}
            37 | 40 | 52 | 53 => {
                let Some(gpu) = &mut self.gpu else { return false };
                let list = |at: usize, n: u32, each: usize| p.get(at..at + n as usize * each).unwrap_or_default();
                match c.opcode {
                    37 => gpu.forget(a, b),
                    40 => {
                        let resource = matches!(b, 1000 | 1001 | 1012);
                        for r in list(12, u32_at(p, 8) / 4, 4).chunks_exact(4).map(|r| u32_at(r, 0)) {
                            if resource { gpu.forget(a, r) } else { gpu.forget_state(a, r) }
                        }
                    }
                    52 => gpu.invalidate(a, list(8, b, 8)),
                    _ => {
                        if let (Some(task), Some(kernel)) = (self.tasks.get(a), self.tasks.get(0)) {
                            gpu.synchronize(Guest { number: a, task, kernel }, list(8, b, 4));
                        }
                    }
                }
            }
            58 => {
                let pairs = info::device(a, b.min(PAGE as u32 / 8 - 1));
                if self.shared.mem.write_bytes(u64::from(u32_at(p, 8)) * PAGE, &pairs).is_err() {
                    log::warn!("macgpu: no place for the description of the GPU");
                }
            }
            59 => {
                let pairs = info::compute(u32_at(p, 8), u32_at(p, 12).min(64), 0);
                if self.tasks.get(a).and_then(|t| t.write(u64_at(p, 16), &pairs)).is_none() {
                    log::warn!("macgpu: no place for the description of pipeline {b}");
                }
            }
            55 => {
                let guest = self.tasks.get(a).zip(self.tasks.get(0)).map(|(task, kernel)| Guest { number: a, task, kernel });
                if guest.and_then(|g| work::run(g, p, self.gpu.as_mut(), self.census.as_mut())).is_none() {
                    log::warn!("macgpu: work of task {a} that cannot be read");
                }
            }
            other => log::warn!("macgpu: ring {} opcode {other} not supported: {p:02x?}", c.ring),
        }
        false
    }

    fn task_page(&self, id: u32, page: u32) {
        if id < 256 {
            let _ = self.shared.mem.write_u32(u64::from(self.epoch) * PAGE + 4 * u64::from(id), page);
        }
    }

    /// Defines or deletes child ring `id`; the root page describes it.
    fn child(&mut self, id: u32, define: bool) {
        if !(1..RINGS as u32).contains(&id) {
            return log::warn!("macgpu: ring {id} does not exist");
        }
        let node = u64::from(self.epoch) * PAGE + 0x400 + 0x14 * u64::from(id - 1);
        let ring = define.then(|| self.child_ring(node)).flatten();
        log::info!("macgpu: ring {id}: {} bytes, slot {}", ring.as_ref().map_or(0, |r| r.size), ring.as_ref().map_or(0, |r| r.slot));
        let mut s = self.shared.lock();
        // Stopped while this command ran?
        if s.rings[0].is_some() {
            s.rings[id as usize] = ring;
        }
    }

    fn child_ring(&self, node: u64) -> Option<Ring> {
        let mem = &self.shared.mem;
        let mut b = [0; 0x14];
        mem.read_bytes(node, &mut b).ok()?;
        let mut list = [0; PAGE as usize];
        mem.read_bytes(u64::from(u32_at(&b, 0x10)) * PAGE, &mut list).ok()?;
        let pages: Vec<u64> = list.chunks_exact(4).map(|p| u64::from(u32_at(p, 0)) * PAGE).take_while(|&p| p != 0).collect();
        let slot = u32::from(u16_at(&b, 0xC));
        if pages.is_empty() || slot >= 1024 {
            return None;
        }
        mem.write_u32(node + 4, 0).ok()?;
        mem.write_u32(node + 8, HEALTHY).ok()?;
        mem.write_u16(node + 0xE, 1).ok()?;
        Some(Ring { size: pages.len() as u32 * PAGE as u32, pages: Arc::new(pages), read: 0, node: Some(node), slot })
    }
}

impl PciFunction for MacGpu {
    fn ids(&self) -> PciIds {
        PciIds { vendor: 0x106B, device: 0xEEEE, class: 0x03_80_00, revision: 0, subsystem_vendor: 0x106B, subsystem: 0xEEEE }
    }
    fn bars(&self) -> Vec<BarSpec> {
        vec![
            BarSpec { index: BAR_REGISTERS, size: REGISTERS, is_64bit: false, prefetchable: false },
            BarSpec { index: BAR_MEMORY, size: bochs::VRAM_SIZE, is_64bit: false, prefetchable: true },
        ]
    }
    fn capabilities_pointer(&self) -> u8 {
        CAP_MSI as u8
    }
    /// The driver listens to the first interrupt macOS finds, and a line comes before the messages.
    fn has_line(&self) -> bool {
        false
    }

    fn config_read(&mut self, offset: u16, data: &mut [u8]) {
        let s = self.shared.lock();
        let mut cap = [0u8; 16];
        cap[0] = 0x05; // MSI, last capability
        cap[2] = 0x80 | u8::from(s.msi.enabled); // one vector, 64-bit address
        cap[4..12].copy_from_slice(&s.msi.addr.to_le_bytes());
        cap[12..16].copy_from_slice(&s.msi.data.to_le_bytes());
        for (i, b) in data.iter_mut().enumerate() {
            *b = (offset as usize + i).checked_sub(CAP_MSI as usize).and_then(|o| cap.get(o)).copied().unwrap_or(0);
        }
    }

    fn config_write(&mut self, offset: u16, data: &[u8]) {
        let mut s = self.shared.lock();
        let put = |v: u64, at: usize, b: u8| v & !(0xFF << (at * 8)) | u64::from(b) << (at * 8);
        for (i, &b) in data.iter().enumerate() {
            match (offset as usize + i).wrapping_sub(CAP_MSI as usize) {
                2 => s.msi.enabled = b & 1 != 0,
                o @ 4..=11 => s.msi.addr = put(s.msi.addr, o - 4, b),
                o @ 12..=13 => s.msi.data = put(u64::from(s.msi.data), o - 12, b) as u32,
                _ => {}
            }
        }
    }

    fn bar_moved(&mut self, bar: u8, addr: Option<u64>) {
        if bar == BAR_MEMORY {
            self.plain.bar_moved(bochs::BAR_FB, addr);
        }
    }

    fn bar_read(&mut self, bar: u8, offset: u64, data: &mut [u8]) {
        if bar != BAR_REGISTERS || offset < PLAIN {
            return self.plain.bar_read(if bar == BAR_REGISTERS { bochs::BAR_MMIO } else { bochs::BAR_FB }, offset, data);
        }
        let low = u64::from(self.shared.read(offset & !3));
        let high = if data.len() == 8 { u64::from(self.shared.read((offset & !3) + 4)) } else { 0 };
        from_u64((high << 32 | low) >> ((offset & 3) * 8), data);
    }

    fn bar_write(&mut self, bar: u8, offset: u64, data: &[u8]) {
        if bar == BAR_REGISTERS && offset < PLAIN {
            return self.plain.bar_write(bochs::BAR_MMIO, offset, data);
        }
        if bar != BAR_REGISTERS || offset & 3 != 0 || data.len() < 4 {
            return;
        }
        let v = to_u64(data);
        self.shared.write(offset, v as u32);
        if data.len() == 8 {
            self.shared.write(offset + 4, (v >> 32) as u32);
        }
    }
}

#[cfg(test)]
mod tests;
