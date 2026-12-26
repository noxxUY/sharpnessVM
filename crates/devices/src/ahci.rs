//! AHCI 1.3 SATA controller (Intel ICH9, `8086:2922`) with ATA disks and ATAPI DVD drives.
//!
//! Every mainstream OS has a driver for it, Windows and its installer included. Registers live in BAR5; interrupts
//! are MSI only. Each port has a worker thread for commands that cannot safely run on a vCPU thread.

use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;

use crate::bus::{from_u64, to_u64};
use crate::irq::{FastWriteHandler, InterruptSink, MmioFastPath};
use crate::mem::{GuestMemoryAccess, GuestMemoryExt};
use crate::pci::{BarSpec, PciFunction, PciIds};
use crate::virtio::blk::BlockBackend;

pub const MAX_DRIVES: usize = 6;
const SECTOR: u64 = 512;
const CD_SECTOR: u64 = 2048;
/// Largest transfer of one command: 65536 sectors.
const MAX_TRANSFER: usize = 32 << 20;

pub enum DriveKind {
    Disk { read_only: bool },
    Cdrom,
}

pub struct Drive {
    pub kind: DriveKind,
    pub backend: Arc<dyn BlockBackend>,
    pub serial: String,
}

// ---- registers -------------------------------------------------------------------------------------------------------

const GHC_HR: u32 = 1;
const GHC_IE: u32 = 1 << 1;
const GHC_AE: u32 = 1 << 31;

const CMD_ST: u32 = 1;
const CMD_CLO: u32 = 1 << 3;
const CMD_FRE: u32 = 1 << 4;
const CMD_FR: u32 = 1 << 14;
const CMD_CR: u32 = 1 << 15;
/// Bits software may set: ST, SUD, POD, FRE, ATAPI, DLAE, ICC.
const CMD_RW: u32 = CMD_ST | 1 << 1 | 1 << 2 | CMD_FRE | 1 << 24 | 1 << 25;

const IS_DHRS: u32 = 1;
const IS_PSS: u32 = 1 << 1;
const IS_SDBS: u32 = 1 << 3;
const IS_TFES: u32 = 1 << 30;

const ST_ERR: u8 = 0x01;
const ST_READY: u8 = 0x50; // DRDY | DSC
const ERR_ABRT: u8 = 0x04;

const CAP_MSI: u16 = 0x80;

#[derive(Default)]
struct Port {
    clb: u64,
    fb: u64,
    is: u32,
    ie: u32,
    cmd: u32,
    tfd: u32,
    sig: u32,
    sctl: u32,
    serr: u32,
    sact: u32,
    ci: u32,
    /// The slot the worker looks at first, so commands run in the order they were issued.
    next_slot: u32,
    /// A command failed: nothing runs until software restarts the port (clears ST).
    halted: bool,
    /// The worker is running a command (and may be touching guest memory).
    busy: bool,
    /// Changes when outstanding commands are cancelled; the worker drops results of an older epoch.
    epoch: u64,
}

#[derive(Default)]
struct Msi {
    enabled: bool,
    addr: u64,
    data: u32,
}

struct Regs {
    ghc: u32,
    is: u32,
    msi: Msi,
    ports: Vec<Port>,
    stop: bool,
}

struct Hba {
    regs: Mutex<Regs>,
    work: Vec<Condvar>,
    signatures: Vec<u32>,
    mem: Arc<dyn GuestMemoryAccess>,
    irq: Arc<dyn InterruptSink>,
    /// The guest did not enable message interrupts: the controller drives its INTA# line (macOS uses only that).
    legacy: AtomicBool,
    line: Mutex<bool>,
    gsi: u32,
}

impl Hba {
    /// Sets the interrupt line to what the registers say. Not with the registers locked.
    fn update_line(&self) {
        if !self.legacy.load(Ordering::Acquire) {
            return;
        }
        // Held to the end, so that two threads cannot leave the line at the older of their two levels.
        let mut line = self.line.lock().unwrap_or_else(|e| e.into_inner());
        let r = self.lock();
        let level = r.ghc & GHC_IE != 0 && r.is != 0 && !r.msi.enabled;
        drop(r);
        if level != std::mem::replace(&mut *line, level) {
            self.irq.set_gsi(self.gsi, level);
        }
    }

    fn lock(&self) -> MutexGuard<'_, Regs> {
        self.regs.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Records port interrupt causes and returns the message for delivery after unlocking.
    fn raise(&self, r: &mut Regs, port: usize, causes: u32) -> Option<(u64, u32)> {
        r.ports[port].is |= causes;
        if r.ports[port].is & r.ports[port].ie != 0 {
            r.is |= 1 << port;
            self.message(r)
        } else {
            None
        }
    }

    fn message(&self, r: &Regs) -> Option<(u64, u32)> {
        (r.ghc & GHC_IE != 0 && r.msi.enabled && r.is != 0).then_some((r.msi.addr, r.msi.data))
    }

    fn reset_port(&self, r: &mut Regs, port: usize) {
        let p = &mut r.ports[port];
        p.ci = 0;
        p.sact = 0;
        p.epoch += 1;
        p.halted = false;
        p.next_slot = 0;
        p.sig = self.signatures[port];
        p.tfd = u32::from(ST_READY);
    }

    fn read(&self, offset: u64) -> u32 {
        let r = self.lock();
        let ports = r.ports.len() as u32;
        match offset {
            // 64-bit, NCQ, command list override, gen 3, AHCI only, 32 slots
            0x00 => 1 << 31 | 1 << 30 | 1 << 24 | 3 << 20 | 1 << 18 | 31 << 8 | (ports - 1),
            0x04 => {
                let busy = r.ghc & GHC_HR != 0 && r.ports.iter().any(|p| p.busy);
                r.ghc & !GHC_HR | GHC_AE | if busy { GHC_HR } else { 0 }
            }
            0x08 => r.is,
            0x0C => (1 << ports) - 1,
            0x10 => 0x0001_0300,
            0x100.. => {
                let Some(p) = r.ports.get(((offset - 0x100) / 0x80) as usize) else {
                    return 0;
                };
                match (offset - 0x100) % 0x80 {
                    0x00 => p.clb as u32,
                    0x04 => (p.clb >> 32) as u32,
                    0x08 => p.fb as u32,
                    0x0C => (p.fb >> 32) as u32,
                    0x10 => p.is,
                    0x14 => p.ie,
                    0x18 => {
                        let running = if p.cmd & CMD_ST != 0 || p.busy { CMD_CR } else { 0 };
                        let fis = if p.cmd & CMD_FRE != 0 { CMD_FR } else { 0 };
                        p.cmd | running | fis | p.next_slot << 8
                    }
                    0x20 => p.tfd,
                    0x24 => p.sig,
                    0x28 => {
                        if p.sctl & 0xF == 0 { 0x133 } else { 0 } // link up, gen 3, active
                    }
                    0x2C => p.sctl,
                    0x30 => p.serr,
                    0x34 => p.sact,
                    0x38 => p.ci,
                    _ => 0,
                }
            }
            _ => 0,
        }
    }

    fn write(&self, offset: u64, v: u32) {
        let mut guard = self.lock();
        let r = &mut *guard;
        let mut wake = Vec::new();
        let mut msi = None;
        match offset {
            0x04 => {
                r.ghc = v & (GHC_IE | GHC_HR);
                if v & GHC_HR != 0 {
                    r.is = 0;
                    for i in 0..r.ports.len() {
                        let old = std::mem::take(&mut r.ports[i]);
                        r.ports[i] = Port { epoch: old.epoch, busy: old.busy, ..Port::default() };
                        self.reset_port(r, i);
                        wake.push(i);
                    }
                }
                msi = self.message(r);
            }
            0x08 => {
                r.is &= !v;
                let again = r.ports.iter().enumerate().filter(|(_, p)| p.is & p.ie != 0).fold(0, |m, (i, _)| m | 1 << i);
                if again != 0 {
                    r.is |= again;
                    msi = self.message(r);
                }
            }
            0x100.. => {
                let i = ((offset - 0x100) / 0x80) as usize;
                if i >= r.ports.len() {
                    return;
                }
                let p = &mut r.ports[i];
                match (offset - 0x100) % 0x80 {
                    0x00 => p.clb = p.clb >> 32 << 32 | u64::from(v & !0x3FF),
                    0x04 => p.clb = p.clb & 0xFFFF_FFFF | u64::from(v) << 32,
                    0x08 => p.fb = p.fb >> 32 << 32 | u64::from(v & !0xFF),
                    0x0C => p.fb = p.fb & 0xFFFF_FFFF | u64::from(v) << 32,
                    0x10 => p.is &= !v,
                    0x14 => {
                        p.ie = v;
                        msi = self.raise(r, i, 0);
                    }
                    0x18 => {
                        let was = p.cmd;
                        p.cmd = v & CMD_RW;
                        if v & CMD_CLO != 0 {
                            p.tfd &= !0x88;
                        }
                        if was & CMD_ST != 0 && v & CMD_ST == 0 {
                            p.ci = 0;
                            p.sact = 0;
                            p.epoch += 1;
                            p.halted = false;
                            p.next_slot = 0;
                        }
                        wake.push(i);
                    }
                    0x2C => {
                        let was = p.sctl & 0xF;
                        p.sctl = v & 0xFFF;
                        if was == 1 && v & 0xF == 0 {
                            self.reset_port(r, i); // COMRESET done
                            wake.push(i);
                        }
                    }
                    0x30 => p.serr &= !v,
                    0x34 => p.sact |= v,
                    0x38 => {
                        if p.cmd & CMD_ST != 0 {
                            p.ci |= v;
                            wake.push(i);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        drop(guard);
        wake.sort_unstable();
        wake.dedup();
        for port in wake {
            self.work[port].notify_one();
        }
        if let Some((addr, data)) = msi {
            self.irq.msi(addr, data);
        }
        self.update_line();
    }
}

// ---- PCI function ----------------------------------------------------------------------------------------------------

pub struct Ahci {
    hba: Arc<Hba>,
    workers: Vec<JoinHandle<()>>,
    engines: Vec<Arc<Mutex<Engine>>>,
    fast_mmio: Option<Arc<dyn MmioFastPath>>,
    fast_guards: Vec<Box<dyn Send>>,
}

impl Ahci {
    /// A controller with one port per drive, in order. `gsi`: where its INTA# line goes.
    pub fn new(drives: Vec<Drive>, mem: Arc<dyn GuestMemoryAccess>, irq: Arc<dyn InterruptSink>, gsi: u32) -> Self {
        assert!(!drives.is_empty() && drives.len() <= MAX_DRIVES, "1 to {MAX_DRIVES} SATA drives");
        let signatures: Vec<u32> = drives.iter().map(|d| if matches!(d.kind, DriveKind::Cdrom) { 0xEB14_0101 } else { 0x101 }).collect();
        let regs = Regs { ghc: 0, is: 0, msi: Msi::default(), ports: drives.iter().map(|_| Port::default()).collect(), stop: false };
        let hba = Arc::new(Hba { regs: Mutex::new(regs), work: (0..drives.len()).map(|_| Condvar::new()).collect(), signatures, mem, irq, legacy: AtomicBool::new(true), line: Mutex::new(false), gsi });
        {
            let mut r = hba.lock();
            (0..drives.len()).for_each(|i| hba.reset_port(&mut r, i));
        }
        let engines: Vec<_> = drives
            .into_iter()
            .enumerate()
            .map(|(port, drive)| {
                Arc::new(Mutex::new(Engine {
                    port,
                    drive,
                    reset: false,
                    sense: (0, 0, 0),
                    buf: Vec::new(),
                    slow_streak: 0,
                    worker_remaining: 0,
                }))
            })
            .collect();
        let workers = engines
            .iter()
            .enumerate()
            .map(|(i, engine)| {
                let worker = Worker {
                    hba: hba.clone(),
                    port: i,
                    engine: engine.clone(),
                };
                std::thread::Builder::new()
                    .name(format!("sata{i}"))
                    .spawn(move || worker.run())
                    .expect("spawn SATA thread")
            })
            .collect();
        Self {
            hba,
            workers,
            engines,
            fast_mmio: None,
            fast_guards: Vec::new(),
        }
    }

    pub fn with_fast_mmio(mut self, provider: Arc<dyn MmioFastPath>) -> Self {
        self.fast_mmio = Some(provider);
        self
    }

    fn write_register(&self, offset: u64, value: u32) {
        if offset >= 0x100 && (offset - 0x100) % 0x80 == 0x38 {
            let port = ((offset - 0x100) / 0x80) as usize;
            if port < self.engines.len() {
                self.issue_ci(port, value);
            }
        } else {
            self.hba.write(offset, value);
        }
    }

    fn issue_ci(&self, port: usize, bits: u32) {
        run_inline_request(self.hba.clone(), port, bits, self.engines[port].clone());
    }
}

impl Drop for Ahci {
    fn drop(&mut self) {
        self.fast_guards.clear();
        self.hba.lock().stop = true;
        for work in &self.hba.work {
            work.notify_one();
        }
        for w in self.workers.drain(..) {
            let _ = w.join();
        }
    }
}

impl PciFunction for Ahci {
    fn ids(&self) -> PciIds {
        PciIds { vendor: 0x8086, device: 0x2922, class: 0x01_06_01, revision: 2, subsystem_vendor: 0x1AF4, subsystem: 0x1100 }
    }
    fn bars(&self) -> Vec<BarSpec> {
        vec![BarSpec { index: 5, size: 0x1000, is_64bit: false, prefetchable: false }]
    }
    fn capabilities_pointer(&self) -> u8 {
        CAP_MSI as u8
    }

    fn config_read(&mut self, offset: u16, data: &mut [u8]) {
        let r = self.hba.lock();
        let mut cap = [0u8; 16];
        cap[0] = 0x05; // MSI, last capability
        cap[2] = 0x80 | u8::from(r.msi.enabled); // one vector, 64-bit address
        cap[4..12].copy_from_slice(&r.msi.addr.to_le_bytes());
        cap[12..16].copy_from_slice(&r.msi.data.to_le_bytes());
        for (i, b) in data.iter_mut().enumerate() {
            *b = (offset as usize + i).checked_sub(CAP_MSI as usize).and_then(|o| cap.get(o)).copied().unwrap_or(0);
        }
    }

    fn config_write(&mut self, offset: u16, data: &[u8]) {
        let mut r = self.hba.lock();
        let put = |v: u64, at: usize, b: u8| v & !(0xFF << (at * 8)) | u64::from(b) << (at * 8);
        for (i, &b) in data.iter().enumerate() {
            match (offset as usize + i).wrapping_sub(CAP_MSI as usize) {
                2 => r.msi.enabled = b & 1 != 0,
                o @ 4..=11 => r.msi.addr = put(r.msi.addr, o - 4, b),
                o @ 12..=13 => r.msi.data = put(u64::from(r.msi.data), o - 12, b) as u32,
                _ => {}
            }
        }
        let legacy = !r.msi.enabled;
        drop(r);
        // The line goes down before message interrupts take over, and may go up after they end.
        if legacy {
            self.hba.legacy.store(true, Ordering::Release);
        }
        self.hba.update_line();
        self.hba.legacy.store(legacy, Ordering::Release);
    }

    fn bar_read(&mut self, _bar: u8, offset: u64, data: &mut [u8]) {
        let low = u64::from(self.hba.read(offset & !3));
        let high = if data.len() == 8 { u64::from(self.hba.read((offset & !3) + 4)) } else { 0 };
        from_u64((high << 32 | low) >> ((offset & 3) * 8), data);
    }

    fn bar_write(&mut self, _bar: u8, offset: u64, data: &[u8]) {
        // Registers are dwords; drivers never write less.
        if offset & 3 != 0 || !matches!(data.len(), 4 | 8) {
            log::debug!("ahci: ignored {}-byte write at {offset:#x}", data.len());
            return;
        }
        let v = to_u64(data);
        self.write_register(offset, v as u32);
        if data.len() == 8 {
            self.write_register(offset + 4, (v >> 32) as u32);
        }
    }

    fn bar_moved(&mut self, bar: u8, addr: Option<u64>) {
        if bar != 5 {
            return;
        }
        self.fast_guards.clear();
        let (Some(provider), Some(addr)) = (&self.fast_mmio, addr) else {
            return;
        };
        for port in 0..self.engines.len() {
            let hba_addr = addr + 0x100 + port as u64 * 0x80 + 0x34;
            let hba = self.hba.clone();
            let engine = self.engines[port].clone();
            let handler: FastWriteHandler = Arc::new(move |offset, data| {
                if offset & 3 != 0 || !matches!(data.len(), 4 | 8) || offset + data.len() as u64 > 8
                {
                    return;
                }
                let value = to_u64(data);
                if offset == 0 {
                    hba.write(0x100 + port as u64 * 0x80 + 0x34, value as u32);
                }
                if offset == 4 {
                    run_inline_request(hba.clone(), port, value as u32, engine.clone());
                }
                if offset == 0 && data.len() == 8 {
                    run_inline_request(hba.clone(), port, (value >> 32) as u32, engine.clone());
                }
            });
            self.fast_guards
                .push(provider.register_write(hba_addr, 8, handler));
        }
    }
}

// ---- command execution -----------------------------------------------------------------------------------------------

/// How a command ended.
enum Done {
    /// Finished; `true` when data went to the guest in PIO fashion.
    Ok { pio: bool },
    /// The error register's value.
    Failed(u8),
    /// NCQ command finished.
    Queued,
    /// Software reset: `Some` when it was released and the signature must be reported.
    Reset(bool),
}

struct Worker {
    hba: Arc<Hba>,
    port: usize,
    engine: Arc<Mutex<Engine>>,
}

struct Engine {
    port: usize,
    drive: Drive,
    reset: bool,
    /// Sense key, ASC, ASCQ of the last failed packet command.
    sense: (u8, u8, u8),
    buf: Vec<u8>,
    slow_streak: u8,
    worker_remaining: u8,
}

/// Guest memory of one command.
struct Transfer {
    segments: Vec<(*mut u8, usize)>,
    len: usize,
}

struct Command {
    fis: [u8; 20],
    packet: [u8; 16],
    transfer: Transfer,
    header: u64,
}

fn run_inline_request(hba: Arc<Hba>, port: usize, bits: u32, engine: Arc<Mutex<Engine>>) {
    let action = {
        let mut r = hba.lock();
        let p = &mut r.ports[port];
        if p.cmd & CMD_ST == 0 {
            None
        } else {
            p.ci |= bits;
            if !p.halted && !p.busy && p.ci.count_ones() == 1 {
                let slot = p.ci.trailing_zeros();
                p.busy = true;
                p.next_slot = slot;
                Some((slot, p.epoch, p.clb))
            } else {
                None
            }
        }
    };
    if let Some((slot, epoch, clb)) = action {
        run_inline(hba, port, slot, epoch, clb, engine);
    } else {
        let r = hba.lock();
        let wake = r.ports[port].ci != 0 && !r.ports[port].busy;
        drop(r);
        if wake {
            hba.work[port].notify_one();
        }
    }
}

fn run_inline(
    hba: Arc<Hba>,
    port: usize,
    slot: u32,
    epoch: u64,
    clb: u64,
    engine_arc: Arc<Mutex<Engine>>,
) {
    let mut engine = engine_arc.lock().unwrap_or_else(|e| e.into_inner());
    let worker = Worker {
        hba: hba.clone(),
        port,
        engine: engine_arc.clone(),
    };
    if engine.worker_remaining != 0 {
        drop(engine);
        worker.clear_busy(epoch);
        return;
    }
    let command = worker.fetch(clb + u64::from(slot) * 32);
    let current = {
        let r = hba.lock();
        r.ports[port].epoch == epoch && r.ports[port].busy
    };
    if !current {
        drop(engine);
        worker.clear_busy(epoch);
        return;
    }
    let Some(command) = command else {
        engine.slow_streak = 0;
        drop(engine);
        worker.clear_busy(epoch);
        return;
    };
    if !engine.inlineable(&command) {
        engine.slow_streak = 0;
        drop(engine);
        worker.clear_busy(epoch);
        return;
    }
    let started = std::time::Instant::now();
    let mut moved = 0;
    let done = engine.execute(&command, &mut moved);
    if started.elapsed() > std::time::Duration::from_millis(2) {
        engine.slow_streak = engine.slow_streak.saturating_add(1);
        if engine.slow_streak >= 2 {
            engine.worker_remaining = 64;
            engine.slow_streak = 0;
        }
    } else {
        engine.slow_streak = 0;
    }
    worker.finish(
        &engine,
        slot,
        epoch,
        done,
        moved,
        &command.fis,
        Some(command.header),
    );
}

impl Worker {
    fn run(self) {
        let hba = self.hba.clone();
        loop {
            let (slot, epoch, clb) = {
                let mut r = hba.lock();
                loop {
                    if r.stop {
                        return;
                    }
                    let p = &mut r.ports[self.port];
                    if p.ci != 0 && !p.busy && !p.halted && p.cmd & CMD_ST != 0 {
                        let slot = (0..32)
                            .map(|i| (p.next_slot + i) % 32)
                            .find(|s| p.ci >> s & 1 != 0)
                            .unwrap_or(0);
                        p.next_slot = slot;
                        p.busy = true;
                        break (slot, p.epoch, p.clb);
                    }
                    r = hba.work[self.port].wait(r).unwrap_or_else(|e| e.into_inner());
                }
            };
            let mut engine = self.engine.lock().unwrap_or_else(|e| e.into_inner());
            engine.worker_remaining = engine.worker_remaining.saturating_sub(1);
            let command = self.fetch(clb + u64::from(slot) * 32);
            let current = {
                let r = hba.lock();
                r.ports[self.port].epoch == epoch && r.ports[self.port].busy
            };
            if !current {
                drop(engine);
                self.clear_busy(epoch);
                continue;
            }
            let (done, moved, fis, header) = match command {
                Some(c) => {
                    let mut moved = 0;
                    let done = engine.execute(&c, &mut moved);
                    (done, moved, c.fis, Some(c.header))
                }
                None => {
                    log::warn!("sata{}: command table outside guest memory", self.port);
                    (Done::Failed(ERR_ABRT), 0, [0; 20], None)
                }
            };
            self.finish(&engine, slot, epoch, done, moved, &fis, header);
        }
    }

    fn clear_busy(&self, epoch: u64) {
        let mut r = self.hba.lock();
        let p = &mut r.ports[self.port];
        if p.epoch == epoch || p.busy {
            p.busy = false;
        }
        let wake = p.ci != 0;
        drop(r);
        if wake {
            self.hba.work[self.port].notify_one();
        }
    }

    fn fetch(&self, header: u64) -> Option<Command> {
        let mem = &self.hba.mem;
        let flags = mem.read_u32(header).ok()?;
        let table = mem.read_u64(header + 8).ok()? & !0x7F;
        let (mut fis, mut packet) = ([0u8; 20], [0u8; 16]);
        mem.read_bytes(table, &mut fis).ok()?;
        mem.read_bytes(table + 0x40, &mut packet).ok()?;
        let mut t = Transfer { segments: Vec::new(), len: 0 };
        let mut last_end = u64::MAX;
        for i in 0..u64::from(flags >> 16) {
            let entry = table + 0x80 + i * 16;
            let addr = mem.read_u64(entry).ok()?;
            let len = (mem.read_u32(entry + 12).ok()? & 0x3F_FFFF) as usize + 1;
            let ptr = mem.host_ptr(addr, len)?;
            match t.segments.last_mut() {
                // Neighbours in the guest are neighbours in the host if one lookup covers both.
                Some(s) if last_end == addr && mem.host_ptr(addr - s.1 as u64, s.1 + len) == Some(s.0) => s.1 += len,
                _ => t.segments.push((ptr, len)),
            }
            last_end = addr + len as u64;
            t.len += len;
        }
        Some(Command { fis, packet, transfer: t, header })
    }

    fn finish(
        &self,
        engine: &Engine,
        slot: u32,
        epoch: u64,
        done: Done,
        moved: usize,
        fis: &[u8; 20],
        header: Option<u64>,
    ) {
        let hba = self.hba.clone();
        let mut guard = hba.lock();
        let r = &mut *guard;
        let p = &mut r.ports[self.port];
        p.busy = false;
        if p.epoch != epoch {
            let wake = p.ci != 0;
            drop(guard);
            if wake {
                hba.work[self.port].notify_one();
            }
            return;
        }
        if let Some(header) = header {
            let _ = hba.mem.write_u32(header + 4, moved as u32);
        }
        let fb = (p.cmd & CMD_FRE != 0).then_some(p.fb);
        let post = |offset: u64, bytes: &[u8]| {
            if let Some(fb) = fb {
                let _ = hba.mem.write_bytes(fb + offset, bytes);
            }
        };
        let mut causes = 0;
        let mut clear_ci = false;
        let (mut status, mut error) = (ST_READY, 0u8);
        let mut reply = *fis;
        match done {
            Done::Queued => {
                p.next_slot = (slot + 1) % 32;
                p.tfd = u32::from(ST_READY);
                let mut sdb = [0xA1, 0x40, ST_READY & 0x77, 0, 0, 0, 0, 0];
                sdb[4..].copy_from_slice(&(1u32 << slot).to_le_bytes());
                post(0x58, &sdb);
                p.ci &= !(1 << slot);
                p.sact &= !(1 << slot);
                let wake = p.ci != 0;
                let msi = hba.raise(r, self.port, IS_SDBS);
                drop(guard);
                if wake {
                    hba.work[self.port].notify_one();
                }
                if let Some((addr, data)) = msi {
                    hba.irq.msi(addr, data);
                }
                hba.update_line();
                return;
            }
            Done::Reset(released) => {
                p.next_slot = (slot + 1) % 32;
                if !released {
                    p.ci &= !(1 << slot);
                    let wake = p.ci != 0;
                    drop(guard);
                    if wake {
                        hba.work[self.port].notify_one();
                    }
                    return;
                }
                p.sig = hba.signatures[self.port];
                clear_ci = true;
                reply = [0; 20];
                let s = p.sig.to_le_bytes();
                reply[12] = s[0];
                reply[4..7].copy_from_slice(&s[1..4]);
                error = 1;
            }
            Done::Ok { pio } => {
                p.next_slot = (slot + 1) % 32;
                clear_ci = true;
                if pio {
                    let mut f = reply;
                    f[0] = 0x5F;
                    f[1] = 0x60;
                    f[2] = 0x58;
                    f[3] = 0;
                    f[15] = ST_READY;
                    f[16..18].copy_from_slice(&(moved.min(0xFFFF) as u16).to_le_bytes());
                    post(0x20, &f);
                    causes |= IS_PSS;
                }
            }
            Done::Failed(e) => {
                p.halted = true;
                error = e;
                status |= ST_ERR;
                causes |= IS_TFES;
            }
        }
        if matches!(engine.drive.kind, DriveKind::Cdrom) {
            reply[12] = 3; // interrupt reason: command complete
        }
        p.tfd = u32::from(error) << 8 | u32::from(status);
        reply[0] = 0x34;
        reply[1] = 0x40;
        reply[2] = status;
        reply[3] = error;
        reply[15] = 0;
        post(0x40, &reply);
        if clear_ci {
            p.ci &= !(1 << slot);
        }
        let wake = p.ci != 0;
        let msi = hba.raise(r, self.port, causes | IS_DHRS);
        drop(guard);
        if wake {
            hba.work[self.port].notify_one();
        }
        if let Some((addr, data)) = msi {
            hba.irq.msi(addr, data);
        }
        hba.update_line();
    }
}

impl Engine {
    fn inlineable(&self, c: &Command) -> bool {
        if !matches!(&self.drive.kind, DriveKind::Disk { .. })
            || c.fis[0] != 0x27
            || c.fis[1] & 0x80 == 0
            || c.fis[7] & 0x80 != 0
            || c.transfer.len > 64 * 1024
        {
            return false;
        }
        matches!(
            c.fis[2],
            0x20 | 0x21
                | 0x24
                | 0x25
                | 0x29
                | 0xC4
                | 0xC8
                | 0xC9
                | 0x60
                | 0x30
                | 0x31
                | 0x34
                | 0x35
                | 0x39
                | 0xC5
                | 0xCA
                | 0xCB
                | 0x61
        )
    }

    fn execute(&mut self, c: &Command, moved: &mut usize) -> Done {
        let f = &c.fis;
        if f[0] != 0x27 {
            return Done::Failed(ERR_ABRT);
        }
        if f[1] & 0x80 == 0 {
            // Device control register: bit 2 is the software reset line.
            let assert = f[15] & 4 != 0;
            let released = self.reset && !assert;
            self.reset = assert;
            return Done::Reset(released);
        }
        match self.drive.kind {
            DriveKind::Cdrom => self.execute_atapi(c, moved),
            DriveKind::Disk { read_only } => self.execute_ata(c, read_only, moved),
        }
    }

    fn execute_ata(&mut self, c: &Command, read_only: bool, moved: &mut usize) -> Done {
        let f = &c.fis;
        let lba28 = u64::from(f[4]) | u64::from(f[5]) << 8 | u64::from(f[6]) << 16 | u64::from(f[7] & 0xF) << 24;
        let lba48 = u64::from(f[4]) | u64::from(f[5]) << 8 | u64::from(f[6]) << 16 | u64::from(f[8]) << 24 | u64::from(f[9]) << 32 | u64::from(f[10]) << 40;
        let count28 = if f[12] == 0 { 256 } else { u64::from(f[12]) };
        let some48 = |v: u64| if v == 0 { 65536 } else { v };
        let count48 = some48(u64::from(f[12]) | u64::from(f[13]) << 8);
        let queued = some48(u64::from(f[3]) | u64::from(f[11]) << 8);
        let fua = f[7] & 0x80 != 0;
        match f[2] {
            0xEC => self.reply(c, &self.identify_disk(), 512, moved),
            0x20 | 0x21 | 0xC4 => self.read(c, lba28, count28, true, moved),
            0xC8 | 0xC9 => self.read(c, lba28, count28, false, moved),
            0x24 | 0x29 => self.read(c, lba48, count48, true, moved),
            0x25 => self.read(c, lba48, count48, false, moved),
            0x60 => queue(self.read(c, lba48, queued, false, moved)),
            0x30 | 0x31 | 0x34 | 0x35 | 0x39 | 0x3D | 0x61 | 0xC5 | 0xCA | 0xCB | 0x06 if read_only => Done::Failed(ERR_ABRT),
            0x30 | 0x31 | 0xC5 | 0xCA | 0xCB => self.write(c, lba28, count28, false, moved),
            0x34 | 0x35 | 0x39 => self.write(c, lba48, count48, false, moved),
            0x3D => self.write(c, lba48, count48, true, moved),
            0x61 => queue(self.write(c, lba48, queued, fua, moved)),
            0x06 if f[3] & 1 != 0 => self.trim(c, count48),
            0xE7 | 0xEA => match self.drive.backend.flush() {
                Ok(()) => Done::Ok { pio: false },
                Err(e) => self.host_error("flush", e),
            },
            0x40 | 0x41 if lba28 + count28 <= self.sectors() => Done::Ok { pio: false },
            0x42 if lba48 + count48 <= self.sectors() => Done::Ok { pio: false },
            // SET FEATURES, IDLE, STANDBY, SLEEP, SET MULTIPLE, CHECK POWER MODE, INITIALIZE DEVICE PARAMETERS
            0xEF | 0xE0..=0xE3 | 0xE5 | 0xE6 | 0xC6 | 0x91 | 0x10 => Done::Ok { pio: false },
            other => {
                log::debug!("sata{}: ATA command {other:#04x} not supported", self.port);
                Done::Failed(ERR_ABRT)
            }
        }
    }

    fn sectors(&self) -> u64 {
        self.drive.backend.len() / SECTOR
    }

    fn host_error(&self, what: &str, e: std::io::Error) -> Done {
        log::error!("sata{}: {what} failed on the host: {e}", self.port);
        Done::Failed(0x40) // uncorrectable
    }

    /// Byte range of a disk access, if it is inside the disk and the guest gave enough memory.
    fn range(&self, c: &Command, lba: u64, count: u64) -> Option<Range<u64>> {
        let bytes = count * SECTOR;
        (lba.checked_add(count)? <= self.sectors() && c.transfer.len as u64 >= bytes).then(|| lba * SECTOR..lba * SECTOR + bytes)
    }

    fn read(&mut self, c: &Command, lba: u64, count: u64, pio: bool, moved: &mut usize) -> Done {
        let Some(range) = self.range(c, lba, count) else {
            return Done::Failed(0x10 | ERR_ABRT);
        };
        match self.load(&c.transfer, range, moved) {
            Ok(()) => Done::Ok { pio },
            Err(e) => self.host_error("read", e),
        }
    }

    /// Host file to guest memory. One segment goes straight there, more take a single read and a copy.
    fn load(&mut self, t: &Transfer, range: Range<u64>, moved: &mut usize) -> std::io::Result<()> {
        let len = (range.end - range.start) as usize;
        match t.segments[..] {
            [(ptr, n)] if n >= len => {
                // SAFETY: `fetch` checked that the segment is guest RAM, which outlives the device.
                self.drive.backend.read_at(range.start, unsafe { std::slice::from_raw_parts_mut(ptr, len) })?;
            }
            _ => {
                self.buf.resize(len, 0);
                self.drive.backend.read_at(range.start, &mut self.buf)?;
                scatter(t, &self.buf);
            }
        }
        *moved = len;
        Ok(())
    }

    fn write(&mut self, c: &Command, lba: u64, count: u64, flush: bool, moved: &mut usize) -> Done {
        let Some(range) = self.range(c, lba, count) else {
            return Done::Failed(0x10 | ERR_ABRT);
        };
        let len = (range.end - range.start) as usize;
        let result = match c.transfer.segments[..] {
            // SAFETY: as in `load`.
            [(ptr, n)] if n >= len => self.drive.backend.write_at(range.start, unsafe { std::slice::from_raw_parts(ptr, len) }),
            _ => {
                gather(&c.transfer, len, &mut self.buf);
                self.drive.backend.write_at(range.start, &self.buf)
            }
        };
        *moved = len;
        match result.and_then(|()| if flush { self.drive.backend.flush() } else { Ok(()) }) {
            Ok(()) => Done::Ok { pio: false },
            Err(e) => self.host_error("write", e),
        }
    }

    /// DATA SET MANAGEMENT / TRIM: gives freed ranges back to the host's disk.
    fn trim(&mut self, c: &Command, blocks: u64) -> Done {
        let len = (blocks * 512).min(c.transfer.len as u64).min(MAX_TRANSFER as u64) as usize;
        gather(&c.transfer, len, &mut self.buf);
        for e in self.buf.chunks_exact(8) {
            let v = to_u64(e);
            let (lba, count) = (v & 0xFFFF_FFFF_FFFF, v >> 48);
            if count == 0 {
                continue;
            }
            if lba + count > self.sectors() {
                return Done::Failed(0x10 | ERR_ABRT);
            }
            if let Err(e) = self.drive.backend.discard(lba * SECTOR, count * SECTOR) {
                log::debug!("sata{}: trim: {e}", self.port);
            }
        }
        Done::Ok { pio: false }
    }

    /// Sends a generated answer, cut to what the guest asked for.
    fn reply(&self, c: &Command, data: &[u8], asked: usize, moved: &mut usize) -> Done {
        let n = data.len().min(asked).min(c.transfer.len);
        scatter(&c.transfer, &data[..n]);
        *moved = n;
        Done::Ok { pio: true }
    }

    fn identify_disk(&self) -> Vec<u8> {
        let mut w = [0u16; 256];
        let total = self.sectors();
        w[0] = 0x0040;
        w[1] = 16383;
        w[3] = 16;
        w[6] = 63;
        w[47] = 0x8010;
        w[59] = 0x0110;
        let small = total.min(0x0FFF_FFFF) as u32;
        w[60] = small as u16;
        w[61] = (small >> 16) as u16;
        w[69] = 0x4020; // trimmed sectors read as zeros
        w[75] = 31;
        w[82] = 0x4020; // write cache
        w[83] = 0x7400; // LBA48, FLUSH CACHE (EXT)
        w[84] = 0x4040; // WRITE DMA FUA EXT
        w[85] = 0x4020;
        w[86] = 0x3400;
        w[87] = 0x4040;
        (0..4).for_each(|i| w[100 + i] = (total >> (16 * i)) as u16);
        w[105] = 8;
        w[106] = 0x6003; // 4 KiB physical sectors
        w[169] = 1; // TRIM
        w[217] = 1; // solid state
        self.identify_common(&mut w, "SharpnessVM Disk", 0x010E)
    }

    fn identify_cdrom(&self) -> Vec<u8> {
        let mut w = [0u16; 256];
        w[0] = 0x85C0;
        w[82] = 0x4010; // PACKET
        w[83] = 0x4000;
        w[84] = 0x4000;
        w[85] = 0x4010;
        w[87] = 0x4000;
        self.identify_common(&mut w, "SharpnessVM DVD-ROM", 0x000E)
    }

    fn identify_common(&self, w: &mut [u16; 256], model: &str, sata: u16) -> Vec<u8> {
        let mut text = |at: usize, words: usize, s: &str| {
            let b = format!("{s:<width$}", width = words * 2).into_bytes();
            (0..words).for_each(|i| w[at + i] = u16::from_be_bytes([b[i * 2], b[i * 2 + 1]]));
        };
        text(10, 10, &self.drive.serial);
        text(23, 4, "1.0");
        text(27, 20, model);
        w[49] = 0x0F00; // LBA, DMA, IORDY
        w[50] = 0x4000;
        w[53] = 6;
        w[63] = 7;
        w[64] = 3;
        (65..69).for_each(|i| w[i] = 120);
        w[76] = sata;
        w[80] = 0x01F0;
        w[88] = 0x407F; // UDMA 6
        w[222] = 0x103F;
        w[255] = 0x00A5;
        let mut out: Vec<u8> = w.iter().flat_map(|v| v.to_le_bytes()).collect();
        let sum = out.iter().fold(0u8, |a, b| a.wrapping_add(*b));
        out[511] = 0u8.wrapping_sub(sum);
        out
    }

    // ---- ATAPI -------------------------------------------------------------------------------------------------------

    fn execute_atapi(&mut self, c: &Command, moved: &mut usize) -> Done {
        match c.fis[2] {
            0xA1 => self.reply(c, &self.identify_cdrom(), 512, moved),
            0xA0 => self.packet(c, moved),
            0x08 | 0xEF | 0xE0..=0xE3 | 0xE5 | 0xE6 | 0xE7 | 0xEA => Done::Ok { pio: false },
            _ => Done::Failed(ERR_ABRT),
        }
    }

    fn check(&mut self, key: u8, asc: u8) -> Done {
        self.sense = (key, asc, 0);
        Done::Failed(key << 4 | ERR_ABRT)
    }

    fn packet(&mut self, c: &Command, moved: &mut usize) -> Done {
        let p = &c.packet;
        let be16 = |o: usize| usize::from(u16::from_be_bytes([p[o], p[o + 1]]));
        let be32 = |o: usize| u32::from_be_bytes([p[o], p[o + 1], p[o + 2], p[o + 3]]);
        let blocks = (self.drive.backend.len() / CD_SECTOR) as u32;
        let dvd = blocks > 405_000; // more than a CD holds
        let msf = |lba: u32| {
            let f = lba + 150;
            [0, (f / 75 / 60) as u8, (f / 75 % 60) as u8, (f % 75) as u8]
        };
        match p[0] {
            // TEST UNIT READY, START STOP UNIT, PREVENT REMOVAL, VERIFY, SET CD SPEED, SYNCHRONIZE CACHE, SEEK
            0x00 | 0x1B | 0x1E | 0x2F | 0xBB | 0x35 | 0x2B => Done::Ok { pio: false },
            0x03 => {
                let (key, asc, ascq) = std::mem::take(&mut self.sense);
                let mut d = [0u8; 18];
                (d[0], d[2], d[7], d[12], d[13]) = (0x70, key, 10, asc, ascq);
                self.reply(c, &d, usize::from(p[4]), moved)
            }
            0x12 if p[1] & 1 != 0 => {
                let page: &[u8] = match p[2] {
                    0x00 => &[5, 0, 0, 2, 0, 0x80],
                    0x80 => &[5, 0x80, 0, 4, b'0', b'0', b'0', b'1'],
                    _ => return self.check(5, 0x24),
                };
                self.reply(c, page, be16(3), moved)
            }
            0x12 => {
                let mut d = vec![5, 0x80, 5, 0x32, 31, 0, 0, 0];
                d.extend(b"SHARPVM DVD-ROM         1.0 ");
                self.reply(c, &d, be16(3), moved)
            }
            0x25 => {
                let mut d = [0u8; 8];
                d[..4].copy_from_slice(&blocks.saturating_sub(1).to_be_bytes());
                d[4..].copy_from_slice(&(CD_SECTOR as u32).to_be_bytes());
                self.reply(c, &d, 8, moved)
            }
            0x28 | 0xA8 => {
                let (lba, count) = (be32(2), if p[0] == 0x28 { be16(7) as u32 } else { be32(6) });
                let end = u64::from(lba) + u64::from(count);
                let bytes = u64::from(count) * CD_SECTOR;
                if end > u64::from(blocks) {
                    return self.check(5, 0x21); // out of range
                }
                if count == 0 {
                    return Done::Ok { pio: false };
                }
                if bytes > c.transfer.len as u64 || bytes > MAX_TRANSFER as u64 {
                    return self.check(5, 0x24);
                }
                match self.load(&c.transfer, u64::from(lba) * CD_SECTOR..end * CD_SECTOR, moved) {
                    Ok(()) => Done::Ok { pio: true },
                    Err(e) => {
                        log::error!("sata{}: reading the disc image: {e}", self.port);
                        self.check(3, 0x11)
                    }
                }
            }
            0x43 => {
                let time = p[1] & 2 != 0;
                let addr = |lba: u32| if time { msf(lba) } else { lba.to_be_bytes() };
                let mut d = vec![0, 0, 1, 1];
                match p[2] & 0xF {
                    0 => {
                        for (track, lba) in [(1u8, 0), (0xAA, blocks)] {
                            if p[6] <= track {
                                d.extend([0, 0x14, track, 0]);
                                d.extend(addr(lba));
                            }
                        }
                    }
                    1 => {
                        d.extend([0, 0x14, 1, 0]);
                        d.extend(addr(0));
                    }
                    _ => return self.check(5, 0x24),
                }
                let n = d.len() as u16 - 2;
                d[..2].copy_from_slice(&n.to_be_bytes());
                self.reply(c, &d, be16(7), moved)
            }
            0x46 => {
                let profile: u16 = if dvd { 0x10 } else { 0x08 };
                let mut d = vec![0u8; 8];
                d[6..8].copy_from_slice(&profile.to_be_bytes());
                let features: [(u16, &[u8]); 7] = [
                    (0x0000, &[0, 0x10, dvd as u8, 0, 0, 0x08, !dvd as u8, 0]), // profiles
                    (0x0001, &[0, 0, 0, 7, 1, 0, 0, 0]),                         // core: SATA
                    (0x0002, &[2, 0, 0, 0]),                                     // morphing
                    (0x0003, &[0x29, 0, 0, 0]),                                  // removable: tray
                    (0x0010, &[0, 0, 8, 0, 0, 1, 0, 0]),                         // random readable
                    (0x001E, &[0, 0, 0, 0]),                                     // CD read
                    (0x001F, &[0, 0, 0, 0]),                                     // DVD read
                ];
                let start = be16(2) as u16;
                for (code, body) in features {
                    let wanted = match p[1] & 3 {
                        2 => code == start,
                        _ => code >= start,
                    };
                    if wanted {
                        d.extend(code.to_be_bytes());
                        d.extend([3, body.len() as u8]);
                        d.extend(body);
                    }
                }
                let n = d.len() as u32 - 4;
                d[..4].copy_from_slice(&n.to_be_bytes());
                self.reply(c, &d, be16(7), moved)
            }
            0x4A => {
                // Polled media events: nothing new, disc present, tray closed.
                let d: &[u8] = if p[4] & 0x10 != 0 { &[0, 6, 4, 0x10, 0, 2, 0, 0] } else { &[0, 2, 0x80, 0x10] };
                self.reply(c, d, be16(7), moved)
            }
            0x51 => {
                let mut d = [0u8; 34];
                (d[1], d[2], d[3], d[4], d[5], d[6], d[7]) = (32, 0x0E, 1, 1, 1, 1, 0x20);
                self.reply(c, &d, be16(7), moved)
            }
            0x52 => {
                let mut d = [0u8; 36];
                (d[1], d[2], d[3], d[5], d[6], d[7]) = (34, 1, 1, 4, 0x40, 1);
                d[24..28].copy_from_slice(&blocks.to_be_bytes());
                self.reply(c, &d, be16(7), moved)
            }
            0xAD if dvd && p[7] == 0 => {
                let mut d = [0u8; 21];
                (d[1], d[4], d[5], d[6]) = (19, 0x01, 0x02, 0x01);
                d[8..12].copy_from_slice(&0x0003_0000u32.to_be_bytes());
                d[12..16].copy_from_slice(&(0x0003_0000 + blocks - 1).to_be_bytes());
                self.reply(c, &d, be16(8), moved)
            }
            0x1A | 0x5A => {
                let ten = p[0] == 0x5A;
                let mut pages = Vec::new();
                let page = p[2] & 0x3F;
                if matches!(page, 0x01 | 0x3F) {
                    pages.extend([0x01, 6, 0, 5, 0, 0, 0, 0]);
                }
                if matches!(page, 0x2A | 0x3F) {
                    // Capabilities: reads CD-R/RW and DVD-ROM, tray, 48x.
                    pages.extend([0x2A, 18, 0x0B, 0, 0x71, 0x60, 0x29, 0, 0x21, 0x13, 0, 2, 2, 0, 0x21, 0x13, 0, 0, 0, 0]);
                }
                if pages.is_empty() {
                    return self.check(5, 0x24);
                }
                let mut d = if ten { vec![0, pages.len() as u8 + 6, 0, 0, 0, 0, 0, 0] } else { vec![pages.len() as u8 + 3, 0, 0, 0] };
                d.extend(pages);
                self.reply(c, &d, if ten { be16(7) } else { usize::from(p[4]) }, moved)
            }
            0xBD => self.reply(c, &[0, 0, 0, 0, 0, 0, 0, 0], be16(8), moved),
            other => {
                log::debug!("sata{}: packet command {other:#04x} not supported", self.port);
                self.check(5, 0x20)
            }
        }
    }
}

fn queue(d: Done) -> Done {
    if matches!(d, Done::Ok { .. }) { Done::Queued } else { d }
}

fn scatter(t: &Transfer, mut data: &[u8]) {
    for &(ptr, len) in &t.segments {
        let n = len.min(data.len());
        // SAFETY: `fetch` checked every segment.
        unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, n) };
        data = &data[n..];
        if data.is_empty() {
            break;
        }
    }
}

fn gather(t: &Transfer, len: usize, buf: &mut Vec<u8>) {
    buf.clear();
    for &(ptr, n) in &t.segments {
        let n = n.min(len - buf.len());
        // SAFETY: `fetch` checked every segment.
        buf.extend_from_slice(unsafe { std::slice::from_raw_parts(ptr, n) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mem::TestMemory;
    use std::time::{Duration, Instant};

    struct Ram(Mutex<Vec<u8>>);
    impl BlockBackend for Ram {
        fn len(&self) -> u64 {
            self.0.lock().unwrap().len() as u64
        }
        fn read_at(&self, o: u64, b: &mut [u8]) -> std::io::Result<()> {
            b.copy_from_slice(&self.0.lock().unwrap()[o as usize..o as usize + b.len()]);
            Ok(())
        }
        fn write_at(&self, o: u64, b: &[u8]) -> std::io::Result<()> {
            self.0.lock().unwrap()[o as usize..o as usize + b.len()].copy_from_slice(b);
            Ok(())
        }
        fn flush(&self) -> std::io::Result<()> {
            Ok(())
        }
    }

    struct WaitBackend {
        bytes: Mutex<Vec<u8>>,
        gate: (Mutex<(bool, bool)>, Condvar),
        calls: std::sync::atomic::AtomicUsize,
    }
    impl BlockBackend for WaitBackend {
        fn len(&self) -> u64 {
            self.bytes.lock().unwrap().len() as u64
        }
        fn read_at(&self, o: u64, b: &mut [u8]) -> std::io::Result<()> {
            if self
                .calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                == 0
            {
                let (lock, cv) = &self.gate;
                let mut state = lock.lock().unwrap();
                state.0 = true;
                cv.notify_all();
                while !state.1 {
                    state = cv.wait(state).unwrap();
                }
            }
            b.copy_from_slice(&self.bytes.lock().unwrap()[o as usize..o as usize + b.len()]);
            Ok(())
        }
        fn write_at(&self, o: u64, b: &[u8]) -> std::io::Result<()> {
            self.bytes.lock().unwrap()[o as usize..o as usize + b.len()].copy_from_slice(b);
            Ok(())
        }
        fn flush(&self) -> std::io::Result<()> {
            Ok(())
        }
    }

    struct FailingBackend;
    impl BlockBackend for FailingBackend {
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

    struct SlowBackend(Mutex<Vec<std::thread::ThreadId>>);
    impl BlockBackend for SlowBackend {
        fn len(&self) -> u64 {
            1 << 20
        }
        fn read_at(&self, _: u64, b: &mut [u8]) -> std::io::Result<()> {
            self.0.lock().unwrap().push(std::thread::current().id());
            std::thread::sleep(Duration::from_millis(3));
            b.fill(0);
            Ok(())
        }
        fn write_at(&self, _: u64, _: &[u8]) -> std::io::Result<()> {
            Ok(())
        }
        fn flush(&self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn inline_rig(backend: Arc<dyn BlockBackend>) -> (Ahci, Arc<TestMemory>) {
        let mem = Arc::new(TestMemory::new(1 << 20));
        let dev = Ahci::new(
            vec![Drive {
                kind: DriveKind::Disk { read_only: false },
                backend,
                serial: "inline".into(),
            }],
            mem.clone(),
            Arc::new(Msis::default()),
            17,
        );
        dev.hba.write(0x100, 0x1000);
        dev.hba.write(0x108, 0x2000);
        dev.hba.write(0x114, u32::MAX);
        dev.hba.write(0x118, CMD_FRE | CMD_ST);
        (dev, mem)
    }

    fn install_read(mem: &TestMemory, slot: u64) {
        let header = 0x1000 + slot * 32;
        let table = 0x3000 + slot * 0x100;
        let data = 0x10000 + slot * 0x1000;
        mem.write_u32(header, 5 | (1 << 16)).unwrap();
        mem.write_bytes(header + 8, &table.to_le_bytes()).unwrap();
        mem.write_bytes(table, &fis(0x25, slot as u32, 1)).unwrap();
        mem.write_bytes(table + 0x40, &[0; 16]).unwrap();
        mem.write_bytes(table + 0x80, &data.to_le_bytes()).unwrap();
        mem.write_u32(table + 0x8C, 511).unwrap();
    }

    #[derive(Default)]
    struct Msis(Mutex<Vec<(u64, u32)>>, Mutex<Vec<bool>>);
    impl InterruptSink for Msis {
        fn msi(&self, a: u64, d: u32) {
            self.0.lock().unwrap().push((a, d));
        }
        fn set_gsi(&self, gsi: u32, level: bool) {
            assert_eq!(gsi, 17);
            self.1.lock().unwrap().push(level);
        }
    }

    #[derive(Default)]
    struct LockCheckingMsis(
        Mutex<Option<std::sync::Weak<Hba>>>,
        std::sync::atomic::AtomicBool,
    );
    impl InterruptSink for LockCheckingMsis {
        fn msi(&self, _: u64, _: u32) {
            if let Some(hba) = self
                .0
                .lock()
                .unwrap()
                .as_ref()
                .and_then(std::sync::Weak::upgrade)
            {
                self.1.store(
                    hba.regs.try_lock().is_ok(),
                    std::sync::atomic::Ordering::Relaxed,
                );
            }
        }
        fn set_gsi(&self, _: u32, _: bool) {}
    }

    #[derive(Default)]
    struct FakeFast(Mutex<Vec<(u64, u64, FastWriteHandler)>>);
    impl MmioFastPath for FakeFast {
        fn register_write(&self, gpa: u64, len: u64, handler: FastWriteHandler) -> Box<dyn Send> {
            self.0.lock().unwrap().push((gpa, len, handler));
            Box::new(())
        }
    }
    impl FakeFast {
        fn write(&self, gpa: u64, data: &[u8]) -> bool {
            let entry = self
                .0
                .lock()
                .unwrap()
                .iter()
                .find(|(base, len, _)| gpa >= *base && gpa < *base + *len)
                .map(|(base, _, h)| (gpa - *base, h.clone()));
            if let Some((offset, handler)) = entry {
                handler(offset, data);
                true
            } else {
                false
            }
        }
    }

    struct Rig {
        dev: Ahci,
        mem: Arc<TestMemory>,
        msis: Arc<Msis>,
        fast: Option<(Arc<FakeFast>, u64)>,
    }

    const PORT: u64 = 0x100;
    const DATA: u64 = 0x10000;

    impl Rig {
        fn new(kind: DriveKind, data: Vec<u8>) -> Self {
            let mem = Arc::new(TestMemory::new(1 << 20));
            let msis = Arc::new(Msis::default());
            let drive = Drive { kind, backend: Arc::new(Ram(Mutex::new(data))), serial: "T1".into() };
            let mut dev = Ahci::new(vec![drive], mem.clone(), msis.clone(), 17);
            dev.config_write(0x84, &0xFEE0_0000u32.to_le_bytes());
            dev.config_write(0x8C, &0x41u16.to_le_bytes());
            dev.config_write(0x82, &0x81u16.to_le_bytes());
            let mut r = Self {
                dev,
                mem,
                msis,
                fast: None,
            };
            r.w(4, GHC_IE);
            r.w(PORT, 0x1000);
            r.w(PORT + 8, 0x2000);
            r.w(PORT + 0x14, u32::MAX);
            r.w(PORT + 0x18, CMD_FRE | CMD_ST);
            r
        }
        fn with_fast(mut self) -> Self {
            let fast = Arc::new(FakeFast::default());
            let base = 0xD000_0000;
            self.dev = self.dev.with_fast_mmio(fast.clone());
            self.dev.bar_moved(5, Some(base));
            self.fast = Some((fast, base));
            self
        }
        fn w(&mut self, o: u64, v: u32) {
            self.dev.bar_write(5, o, &v.to_le_bytes());
        }
        fn r(&mut self, o: u64) -> u32 {
            let mut b = [0; 4];
            self.dev.bar_read(5, o, &mut b);
            u32::from_le_bytes(b)
        }
        /// Issues a command in slot 3 with two data segments and waits for it.
        fn run(&mut self, fis: &[u8], packet: &[u8], len: u32, ncq: bool) -> u32 {
            let slot = 3u64;
            self.mem.write_bytes(0x1000 + slot * 32, &[5, 0, 2, 0, 0, 0, 0, 0]).unwrap();
            self.mem.write_bytes(0x1008 + slot * 32, &0x3000u64.to_le_bytes()).unwrap();
            self.mem.write_bytes(0x3000, &[0; 0x60]).unwrap();
            self.mem.write_bytes(0x3000, fis).unwrap();
            self.mem.write_bytes(0x3040, packet).unwrap();
            for (i, (a, n)) in [(DATA, len / 2), (DATA + 0x8000, len / 2)].into_iter().enumerate() {
                self.mem.write_bytes(0x3080 + i as u64 * 16, &a.to_le_bytes()).unwrap();
                self.mem.write_u32(0x308C + i as u64 * 16, n - 1).unwrap();
            }
            if ncq {
                self.w(PORT + 0x34, 1 << slot);
            }
            if let Some((fast, base)) = &self.fast {
                assert!(fast.write(base + PORT + 0x34 + 4, &(1u32 << slot).to_le_bytes()));
            } else {
                self.w(PORT + 0x38, 1 << slot);
            }
            let t = Instant::now();
            while self.r(PORT + 0x10) == 0 {
                assert!(t.elapsed() < Duration::from_secs(5), "command timed out");
                std::thread::yield_now();
            }
            let is = self.r(PORT + 0x10);
            self.w(PORT + 0x10, is);
            self.w(8, 1);
            is
        }
        fn data(&self, o: u64, n: usize) -> Vec<u8> {
            let mut b = vec![0; n];
            self.mem.read_bytes(DATA + o, &mut b).unwrap();
            b
        }
    }

    fn fis(cmd: u8, lba: u32, count: u8) -> [u8; 20] {
        let l = lba.to_le_bytes();
        let mut f = [0u8; 20];
        (f[0], f[1], f[2], f[4], f[5], f[6], f[7], f[8], f[12]) = (0x27, 0x80, cmd, l[0], l[1], l[2], 0x40, l[3], count);
        f
    }

    #[test]
    fn disk_reads_writes_and_identifies() {
        let image: Vec<u8> = (0..1 << 20).map(|i: u32| (i / 512) as u8).collect();
        let mut r = Rig::new(DriveKind::Disk { read_only: false }, image);
        assert_eq!(r.r(PORT + 0x24), 0x101);
        assert_eq!(r.run(&fis(0xEC, 0, 0), &[], 512, false) & IS_TFES, 0);
        let mut id = r.data(0, 256);
        id.extend(r.data(0x8000, 256));
        assert_eq!(u32::from_le_bytes(id[200..204].try_into().unwrap()), 2048);
        assert_eq!(id.iter().fold(0u8, |a, b| a.wrapping_add(*b)), 0);

        assert_eq!(r.run(&fis(0x25, 7, 4), &[], 2048, false), IS_DHRS);
        assert_eq!((r.data(0, 1)[0], r.data(512, 1)[0], r.data(0x8000, 1)[0]), (7, 8, 9));
        assert_eq!(r.mem.read_u32(0x1004 + 96).unwrap(), 2048, "PRDBC");
        assert_eq!(r.r(PORT + 0x38), 0);
        assert_eq!(*r.msis.0.lock().unwrap().last().unwrap(), (0xFEE0_0000, 0x41));

        // Queued write (count in the feature bytes, tag 3), then queued read back.
        r.mem.write_bytes(DATA, &[0xAB; 512]).unwrap();
        r.mem.write_bytes(DATA + 0x8000, &[0xCD; 512]).unwrap();
        let mut f = fis(0x61, 100, 3 << 3);
        f[3] = 2;
        assert_eq!(r.run(&f, &[], 1024, true), IS_SDBS);
        r.mem.write_bytes(DATA, &[0; 512]).unwrap();
        f[2] = 0x60;
        assert_eq!(r.run(&f, &[], 1024, true), IS_SDBS);
        assert_eq!((r.data(0, 1)[0], r.data(0x8000, 1)[0], r.r(PORT + 0x34)), (0xAB, 0xCD, 0));
    }

    #[test]
    fn fast_mmio_registers_each_port_and_runs_commands() {
        let mut r = Rig::new(DriveKind::Disk { read_only: false }, vec![0x5A; 1 << 20]).with_fast();
        let (fast, _) = r.fast.as_ref().unwrap();
        assert_eq!(fast.0.lock().unwrap().len(), 1);
        assert_eq!(fast.0.lock().unwrap()[0].1, 8);
        assert_eq!(r.run(&fis(0x25, 0, 1), &[], 512, false), IS_DHRS);
        assert_eq!(r.data(0, 1)[0], 0x5A);
    }

    #[test]
    fn without_msi_the_line_follows_the_status() {
        let mut r = Rig::new(DriveKind::Disk { read_only: false }, vec![0; 4096]);
        r.dev.config_write(0x82, &0x80u16.to_le_bytes());
        let line = |r: &Rig| r.msis.1.lock().unwrap().clone();
        assert!(line(&r).is_empty());
        r.dev.hba.lock().ports[0].is = IS_DHRS;
        r.w(PORT + 0x14, IS_DHRS);
        assert_eq!(line(&r), [true]);
        // Clearing only the controller's bit is not enough while the port has a cause.
        r.w(8, 1);
        assert_eq!(line(&r), [true]);
        r.w(PORT + 0x10, IS_DHRS);
        r.w(8, 1);
        assert_eq!(line(&r), [true, false]);
        r.dev.hba.lock().ports[0].is = IS_DHRS;
        r.w(PORT + 0x14, IS_DHRS);
        r.dev.config_write(0x82, &0x81u16.to_le_bytes());
        assert_eq!(line(&r), [true, false, true, false]);
        assert!(r.msis.0.lock().unwrap().is_empty());
    }

    #[test]
    fn msi_sink_runs_after_hba_unlock() {
        let sink = Arc::new(LockCheckingMsis::default());
        let dev = Ahci::new(
            vec![Drive {
                kind: DriveKind::Disk { read_only: false },
                backend: Arc::new(Ram(Mutex::new(vec![0; 4096]))),
                serial: "x".into(),
            }],
            Arc::new(TestMemory::new(4096)),
            sink.clone(),
            17,
        );
        *sink.0.lock().unwrap() = Some(Arc::downgrade(&dev.hba));
        let mut dev = dev;
        dev.config_write(0x84, &0xFEE0_0000u32.to_le_bytes());
        dev.config_write(0x8C, &0x41u16.to_le_bytes());
        dev.config_write(0x82, &0x81u16.to_le_bytes());
        dev.hba.write(4, GHC_IE);
        dev.hba.lock().ports[0].is = IS_DHRS;
        dev.hba.write(PORT + 0x14, IS_DHRS);
        assert!(sink.1.load(std::sync::atomic::Ordering::Relaxed));
    }

    #[test]
    fn fua_flush_identify_and_large_commands_stay_on_worker() {
        let engine = Engine {
            port: 0,
            drive: Drive {
                kind: DriveKind::Disk { read_only: false },
                backend: Arc::new(Ram(Mutex::new(vec![0; 1 << 20]))),
                serial: "x".into(),
            },
            reset: false,
            sense: (0, 0, 0),
            buf: Vec::new(),
            slow_streak: 0,
            worker_remaining: 0,
        };
        let mut c = Command {
            fis: [0; 20],
            packet: [0; 16],
            transfer: Transfer {
                segments: Vec::new(),
                len: 512,
            },
            header: 0,
        };
        c.fis[0] = 0x27;
        c.fis[1] = 0x80;
        c.fis[2] = 0x25;
        assert!(engine.inlineable(&c));
        c.fis[2] = 0x3D;
        assert!(!engine.inlineable(&c));
        c.fis[2] = 0x61;
        c.fis[7] = 0x80;
        assert!(!engine.inlineable(&c));
        c.fis[2] = 0xEC;
        c.fis[7] = 0;
        assert!(!engine.inlineable(&c));
        c.fis[2] = 0xE7;
        assert!(!engine.inlineable(&c));
        c.fis[2] = 0x25;
        c.transfer.len = 64 * 1024 + 1;
        assert!(!engine.inlineable(&c));
    }

    #[test]
    fn second_slot_queued_during_inline_work_is_completed() {
        let backend = Arc::new(WaitBackend {
            bytes: Mutex::new(vec![0x35; 1 << 20]),
            gate: (Mutex::new((false, false)), Condvar::new()),
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let (dev, mem) = inline_rig(backend.clone());
        install_read(&mem, 0);
        install_read(&mem, 1);
        let hba = dev.hba.clone();
        let engine = dev.engines[0].clone();
        let first = std::thread::spawn(move || run_inline_request(hba, 0, 1, engine));
        {
            let (lock, cv) = &backend.gate;
            let mut state = lock.lock().unwrap();
            while !state.0 {
                state = cv.wait(state).unwrap();
            }
        }
        run_inline_request(dev.hba.clone(), 0, 2, dev.engines[0].clone());
        assert_eq!(dev.hba.lock().ports[0].ci, 3);
        {
            let (lock, cv) = &backend.gate;
            lock.lock().unwrap().1 = true;
            cv.notify_all();
        }
        first.join().unwrap();
        let until = Instant::now() + Duration::from_secs(2);
        while dev.hba.lock().ports[0].ci != 0 {
            assert!(Instant::now() < until);
            std::thread::yield_now();
        }
        assert_eq!(backend.calls.load(std::sync::atomic::Ordering::Relaxed), 2);
        assert!(!dev.hba.lock().ports[0].busy);
    }

    #[test]
    fn stop_and_hba_reset_cancel_inline_completion() {
        for hba_reset in [false, true] {
            let backend = Arc::new(WaitBackend {
                bytes: Mutex::new(vec![0; 1 << 20]),
                gate: (Mutex::new((false, false)), Condvar::new()),
                calls: std::sync::atomic::AtomicUsize::new(0),
            });
            let (dev, mem) = inline_rig(backend.clone());
            install_read(&mem, 0);
            let hba = dev.hba.clone();
            let engine = dev.engines[0].clone();
            let first = std::thread::spawn(move || run_inline_request(hba, 0, 1, engine));
            {
                let (lock, cv) = &backend.gate;
                let mut s = lock.lock().unwrap();
                while !s.0 {
                    s = cv.wait(s).unwrap();
                }
            }
            if hba_reset {
                dev.hba.write(4, GHC_HR);
            } else {
                dev.hba.write(PORT + 0x18, CMD_FRE);
            }
            {
                let (lock, cv) = &backend.gate;
                lock.lock().unwrap().1 = true;
                cv.notify_all();
            }
            first.join().unwrap();
            let r = dev.hba.lock();
            assert!(!r.ports[0].busy);
            assert_eq!(r.ports[0].ci, 0);
            assert_eq!(r.is, 0);
        }
    }

    #[test]
    fn inline_backend_error_halts_the_port() {
        let (dev, mem) = inline_rig(Arc::new(FailingBackend));
        install_read(&mem, 0);
        run_inline_request(dev.hba.clone(), 0, 1, dev.engines[0].clone());
        let r = dev.hba.lock();
        assert!(r.ports[0].halted);
        assert!(!r.ports[0].busy);
        assert_eq!(r.ports[0].ci, 1);
    }

    #[test]
    fn slow_backend_moves_following_commands_to_worker() {
        let backend = Arc::new(SlowBackend(Mutex::new(Vec::new())));
        let (dev, mem) = inline_rig(backend.clone());
        install_read(&mem, 0);
        let vcpu = std::thread::current().id();
        for _ in 0..2 {
            run_inline_request(dev.hba.clone(), 0, 1, dev.engines[0].clone());
        }
        assert_eq!(dev.engines[0].lock().unwrap().worker_remaining, 64);
        run_inline_request(dev.hba.clone(), 0, 1, dev.engines[0].clone());
        let until = Instant::now() + Duration::from_secs(2);
        while dev.hba.lock().ports[0].ci != 0 {
            assert!(Instant::now() < until);
            std::thread::yield_now();
        }
        let threads = backend.0.lock().unwrap();
        assert_eq!(threads.len(), 3);
        assert_eq!(threads[0], vcpu);
        assert_eq!(threads[1], vcpu);
        assert_ne!(threads[2], vcpu);
        assert_eq!(dev.engines[0].lock().unwrap().worker_remaining, 63);
    }

    #[test]
    fn errors_halt_the_port_until_it_restarts() {
        let mut r = Rig::new(DriveKind::Disk { read_only: true }, vec![0; 1 << 20]);
        for f in [fis(0x25, 2047, 4), fis(0x35, 0, 4), fis(0xFC, 0, 0)] {
            assert_ne!(r.run(&f, &[], 2048, false) & IS_TFES, 0);
            assert_ne!(r.r(PORT + 0x20) & 1, 0);
            assert_eq!(r.r(PORT + 0x38), 8, "the failed command stays issued");
            r.w(PORT + 0x18, CMD_FRE);
            assert_eq!((r.r(PORT + 0x38), r.r(PORT + 0x18) & CMD_CR), (0, 0));
            r.w(PORT + 0x18, CMD_FRE | CMD_ST);
        }
        assert_eq!(r.run(&fis(0x25, 0, 4), &[], 2048, false), IS_DHRS);
    }

    #[test]
    fn dvd_answers_packets() {
        let mut image = vec![0u8; 100 * 2048];
        image[5 * 2048] = 0x77;
        let mut r = Rig::new(DriveKind::Cdrom, image);
        assert_eq!(r.r(PORT + 0x24), 0xEB14_0101);
        let packet = fis(0xA0, 0, 0);
        r.run(&packet, &[0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 16, false);
        assert_eq!(r.data(0, 8), [0, 0, 0, 99, 0, 0, 8, 0]);
        r.run(&packet, &[0x28, 0, 0, 0, 0, 5, 0, 0, 1, 0, 0, 0], 2048, false);
        assert_eq!(r.data(0, 1), [0x77]);
        // Past the end: check condition, then the sense data tells why.
        assert_ne!(r.run(&packet, &[0x28, 0, 0, 0, 0, 100, 0, 0, 1, 0, 0, 0], 2048, false) & IS_TFES, 0);
        r.w(PORT + 0x18, CMD_FRE);
        r.w(PORT + 0x18, CMD_FRE | CMD_ST);
        r.run(&packet, &[3, 0, 0, 0, 18, 0, 0, 0, 0, 0, 0, 0], 36, false);
        let sense = r.data(0, 18);
        assert_eq!((sense[2], sense[12]), (5, 0x21));
        for op in 0..=255u8 {
            let is = r.run(&packet, &[op, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF], 64, false);
            if is & IS_TFES != 0 {
                r.w(PORT + 0x18, CMD_FRE);
                r.w(PORT + 0x18, CMD_FRE | CMD_ST);
            }
        }
    }

    #[test]
    fn bad_guest_pointers_only_fail_the_command() {
        let mut r = Rig::new(DriveKind::Disk { read_only: false }, vec![0; 1 << 20]);
        r.w(PORT + 0x18, CMD_FRE);
        r.w(PORT + 4, 0xFFFF_FFFF);
        r.w(PORT + 0x18, CMD_FRE | CMD_ST);
        r.w(PORT + 0x38, 1);
        let t = Instant::now();
        while r.r(PORT + 0x10) & IS_TFES == 0 {
            assert!(t.elapsed() < Duration::from_secs(5));
        }
    }
}
