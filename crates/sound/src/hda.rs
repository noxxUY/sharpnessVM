//! Intel HD Audio controller (ICH6) with one codec: Windows and Linux bring the driver.
//!
//! The stream position is a function of time: whoever looks (the worker thread every few milliseconds, or the guest
//! reading the position register) first moves the DMA up to now. Interrupts are MSI, or the slot's
//! interrupt line when the driver does not turn MSI on: the one in Windows never does.

use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use devices::irq::InterruptSink;
use devices::mem::{GuestMemoryAccess, GuestMemoryExt};
use devices::pci::{BarSpec, PciFunction, PciIds};

use crate::SoundOut;
use crate::codec::Codec;

const CAP_MSI: usize = 0x60;
const STREAMS: usize = 8;
/// Streams 0-3 record (silence), 4-7 play.
const FIRST_OUTPUT: usize = 4;
const TICK: Duration = Duration::from_millis(3);
/// A longer gap (a paused VM, a busy PC) is not caught up: the stream goes on from where it was.
const MAX_LAG: Duration = Duration::from_millis(200);
/// Buffer list entries walked at a time. Entries of one byte would make millions, with the device locked.
const MAX_ENTRIES: u32 = 1024;

const GCTL_RUNNING: u32 = 1;
const GCTL_WRITABLE: u32 = 1 | 1 << 8;
const INT_GLOBAL: u32 = 1 << 31;
const INT_CONTROLLER: u32 = 1 << 30;
const SD_RESET: u32 = 1;
const SD_RUN: u32 = 1 << 1;
const SD_CTL_WRITABLE: u32 = 0x00FF_001F;
const STS_COMPLETE: u8 = 1 << 2;
const STS_DESCRIPTOR_ERROR: u8 = 1 << 4;
const STS_CAUSES: u8 = 0x1C;
const CORB_RUN: u8 = 1 << 1;
const RIRB_INT: u8 = 1;
const RIRB_RUN: u8 = 1 << 1;

#[derive(Default)]
struct Msi {
    enabled: bool,
    addr: u64,
    data: u32,
}

#[derive(Default)]
struct Stream {
    ctl: u32,
    sts: u8,
    lpib: u32,
    cbl: u32,
    lvi: u16,
    fmt: u16,
    bdl: u64,
    /// Buffer list entry being played and how much of it is done.
    entry: u16,
    offset: u32,
    /// Bytes moved since `since`.
    moved: u64,
    since: Option<Instant>,
}

impl Stream {
    fn running(&self) -> bool {
        self.ctl & SD_RUN != 0
    }

    fn rate(&self) -> u32 {
        let base = if self.fmt & 1 << 14 != 0 { 44100 } else { 48000 };
        base * (u32::from(self.fmt >> 11 & 7) + 1) / (u32::from(self.fmt >> 8 & 7) + 1)
    }

    fn channels(&self) -> usize {
        usize::from(self.fmt & 0xF) + 1
    }

    fn frame_bytes(&self) -> u32 {
        let sample = match self.fmt >> 4 & 7 {
            0 => 1,
            1 => 2,
            _ => 4,
        };
        sample * self.channels() as u32
    }
}

#[derive(Default)]
struct Regs {
    gctl: u32,
    wakeen: u16,
    statests: u16,
    intctl: u32,
    ssync: u32,
    corb: u64,
    corb_wp: u8,
    corb_rp: u16,
    corb_ctl: u8,
    rirb: u64,
    rirb_wp: u8,
    rirb_count: u16,
    rirb_ctl: u8,
    rirb_sts: u8,
    command: u32,
    response: u32,
    command_done: bool,
    positions: u64,
    streams: [Stream; STREAMS],
}

struct State {
    msi: Msi,
    regs: Regs,
    codec: Codec,
    started: Instant,
    mem: Arc<dyn GuestMemoryAccess>,
    irq: Arc<dyn InterruptSink>,
    /// I/O APIC input of the interrupt line, and its level.
    gsi: u32,
    line: bool,
    out: Box<dyn SoundOut>,
    ended: bool,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

pub struct Hda {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
}

impl Hda {
    pub fn new(mem: Arc<dyn GuestMemoryAccess>, irq: Arc<dyn InterruptSink>, gsi: u32, out: Box<dyn SoundOut>) -> std::io::Result<Self> {
        let state = State {
            msi: Msi::default(),
            regs: Regs::default(),
            codec: Codec::default(),
            started: Instant::now(),
            mem,
            irq,
            gsi,
            line: false,
            out,
            ended: false,
        };
        let shared = Arc::new(Shared { state: Mutex::new(state), wake: Condvar::new() });
        let s = shared.clone();
        let worker = std::thread::Builder::new().name("sound".into()).spawn(move || work(&s))?;
        Ok(Self { shared, worker: Some(worker) })
    }
}

impl Drop for Hda {
    fn drop(&mut self) {
        self.shared.lock().ended = true;
        self.shared.wake.notify_one();
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

fn work(shared: &Shared) {
    loop {
        {
            let idle = |s: &mut State| !s.ended && !s.regs.streams.iter().any(Stream::running);
            let mut s = shared.wake.wait_while(shared.lock(), idle).unwrap_or_else(|e| e.into_inner());
            if s.ended {
                return;
            }
            s.advance(Instant::now());
        }
        std::thread::sleep(TICK);
    }
}

impl State {
    /// Interrupt causes, as `INTSTS` shows them.
    fn causes(&self) -> u32 {
        let r = &self.regs;
        let mut v = 0;
        for (i, s) in r.streams.iter().enumerate() {
            if s.sts & STS_CAUSES & (s.ctl as u8 & 0x1C) != 0 {
                v |= 1 << i;
            }
        }
        if r.rirb_sts & r.rirb_ctl & RIRB_INT != 0 || r.statests & r.wakeen != 0 {
            v |= INT_CONTROLLER;
        }
        if v & r.intctl != 0 { v | INT_GLOBAL } else { v }
    }

    fn asserted(&self) -> bool {
        self.regs.intctl & INT_GLOBAL != 0 && self.causes() & INT_GLOBAL != 0
    }

    /// Something that interrupts happened, or was just enabled.
    fn interrupt(&mut self) {
        if self.msi.enabled && self.asserted() {
            self.irq.msi(self.msi.addr, self.msi.data);
        }
        self.update_line();
    }

    fn update_line(&mut self) {
        let level = !self.msi.enabled && self.asserted();
        if level != std::mem::replace(&mut self.line, level) {
            self.irq.set_gsi(self.gsi, level);
        }
    }

    fn advance(&mut self, now: Instant) {
        let mut completed = false;
        for i in 0..STREAMS {
            completed |= self.advance_stream(i, now);
        }
        if self.regs.positions & 1 != 0 {
            let base = self.regs.positions & !0x7F;
            for (i, s) in self.regs.streams.iter().enumerate() {
                let _ = self.mem.write_u32(base.saturating_add(i as u64 * 8), s.lpib);
            }
        }
        if completed {
            self.interrupt();
        }
    }

    /// Moves what stream `i` owes since the last time. True if that finished a buffer the guest wants to hear about.
    fn advance_stream(&mut self, i: usize, now: Instant) -> bool {
        let s = &mut self.regs.streams[i];
        if !s.running() {
            return false;
        }
        let since = *s.since.get_or_insert(now);
        if self.regs.ssync & 1 << i != 0 {
            (s.since, s.moved) = (Some(now), 0);
            return false;
        }
        let frame = u64::from(s.frame_bytes());
        let bytes_in = |d: Duration| d.as_micros() as u64 * u64::from(s.rate()) / 1_000_000 * frame;
        let mut due = bytes_in(now.saturating_duration_since(since)).saturating_sub(s.moved);
        if due > bytes_in(MAX_LAG) {
            (s.since, s.moved) = (Some(now), 0);
            due = 0;
        }
        let mut played = Vec::new();
        let mut completed = false;
        let mut entries = 0;
        while due > 0 {
            entries += 1;
            if entries > MAX_ENTRIES {
                (s.since, s.moved) = (Some(now), 0);
                break;
            }
            let at = s.bdl.saturating_add(u64::from(s.entry) * 16);
            let entry = (self.mem.read_u64(at), self.mem.read_u32(at.saturating_add(8)), self.mem.read_u32(at.saturating_add(12)));
            let (Ok(addr), Ok(len @ 1..), Ok(flags)) = entry else {
                s.sts |= STS_DESCRIPTOR_ERROR;
                s.ctl &= !SD_RUN;
                return true;
            };
            let n = due.min(u64::from(len.saturating_sub(s.offset)));
            let from = played.len();
            played.resize(from + n as usize, 0);
            let at = addr.saturating_add(u64::from(s.offset));
            // Memory that is not there plays (and records) as silence.
            let _ = if i >= FIRST_OUTPUT { self.mem.read_bytes(at, &mut played[from..]) } else { self.mem.write_bytes(at, &played[from..]) };
            due -= n;
            s.moved += n;
            s.offset += n as u32;
            s.lpib = s.lpib.wrapping_add(n as u32);
            if s.cbl != 0 {
                s.lpib %= s.cbl;
            }
            if s.offset >= len {
                s.offset = 0;
                s.entry = if s.entry >= s.lvi { 0 } else { s.entry + 1 };
                if flags & 1 != 0 {
                    s.sts |= STS_COMPLETE;
                    completed = true;
                }
            }
        }
        let tag = (s.ctl >> 20 & 0xF) as u8;
        if i >= FIRST_OUTPUT && tag != 0 && tag == self.codec.stream() && s.fmt >> 4 & 7 == 1 && !played.is_empty() {
            let volume = self.codec.volume();
            let channels = s.channels();
            let samples: Vec<[i16; 2]> = played
                .chunks_exact(channels * 2)
                .map(|f| {
                    let sample = |c: usize| f32::from(i16::from_le_bytes([f[c * 2], f[c * 2 + 1]]));
                    [(sample(0) * volume[0]) as i16, (sample(1.min(channels - 1)) * volume[1]) as i16]
                })
                .collect();
            self.out.play(s.rate(), &samples);
        }
        completed
    }

    /// Answers the commands waiting in the CORB.
    fn run_commands(&mut self) {
        let mut answered = false;
        while self.regs.corb_ctl & CORB_RUN != 0 && self.regs.rirb_ctl & RIRB_RUN != 0 && self.regs.corb_rp as u8 != self.regs.corb_wp {
            let r = &mut self.regs;
            r.corb_rp = u16::from((r.corb_rp as u8).wrapping_add(1));
            let Ok(cmd) = self.mem.read_u32(r.corb.saturating_add(u64::from(r.corb_rp) * 4)) else { continue };
            if cmd >> 28 != 0 {
                continue; // no codec at that address: nobody answers
            }
            let response = self.codec.command(cmd & 0x0FFF_FFFF);
            r.rirb_wp = r.rirb_wp.wrapping_add(1);
            let at = r.rirb.saturating_add(u64::from(r.rirb_wp) * 8);
            let _ = self.mem.write_u32(at, response).and_then(|()| self.mem.write_u32(at.saturating_add(4), 0));
            answered = true;
        }
        if answered {
            self.regs.rirb_sts |= RIRB_INT;
            self.interrupt();
        }
    }

    fn read(&mut self, offset: usize) -> u32 {
        let r = &self.regs;
        match offset {
            0x00 => 1 << 24 | 0x4401, // version 1.0; 4 output and 4 input streams, 64-bit addresses
            0x04 => 0x001D_003C,
            0x08 => r.gctl,
            0x0C => u32::from(r.statests) << 16 | u32::from(r.wakeen),
            0x20 => r.intctl,
            0x24 => self.causes(),
            0x30 | 0x2030 => (self.started.elapsed().as_nanos() * 24 / 1000) as u32,
            0x38 => r.ssync,
            0x40 => r.corb as u32,
            0x44 => (r.corb >> 32) as u32,
            0x48 => u32::from(r.corb_rp) << 16 | u32::from(r.corb_wp),
            0x4C => 0x42 << 16 | u32::from(r.corb_ctl), // 256 entries, the only size
            0x50 => r.rirb as u32,
            0x54 => (r.rirb >> 32) as u32,
            0x58 => u32::from(r.rirb_count) << 16 | u32::from(r.rirb_wp),
            0x5C => 0x42 << 16 | u32::from(r.rirb_sts) << 8 | u32::from(r.rirb_ctl),
            0x60 => r.command,
            0x64 => r.response,
            0x68 => u32::from(r.command_done) << 1,
            0x70 => r.positions as u32,
            0x74 => (r.positions >> 32) as u32,
            0x80..0x180 => {
                let i = (offset - 0x80) / 0x20;
                if offset % 0x20 == 0x04 {
                    self.advance(Instant::now());
                }
                let s = &self.regs.streams[i];
                match offset % 0x20 {
                    0x00 => u32::from(s.sts | u8::from(s.running()) << 5) << 24 | s.ctl,
                    0x04 => s.lpib,
                    0x08 => s.cbl,
                    0x0C => s.lvi.into(),
                    0x10 => u32::from(s.fmt) << 16 | 0xFF,
                    0x18 => s.bdl as u32,
                    0x1C => (s.bdl >> 32) as u32,
                    _ => 0,
                }
            }
            0x2084..0x2180 if offset % 0x20 == 4 => {
                self.advance(Instant::now());
                self.regs.streams[(offset - 0x2084) / 0x20].lpib
            }
            _ => 0,
        }
    }

    /// Writes the bytes of the register at `offset` that `mask` covers. Returns true if a stream started.
    fn write(&mut self, offset: usize, value: u32, mask: u32) -> bool {
        let r = &mut self.regs;
        let put = |old: u32| old & !mask | value & mask;
        let low = |old: u64| old & !0xFFFF_FFFF | u64::from(put(old as u32) & !0x7F);
        let high = |old: u64| old & 0xFFFF_FFFF | u64::from(put((old >> 32) as u32)) << 32;
        // Bits written as 1 to a write-one-to-clear register.
        let ones = value & mask;
        match offset {
            0x08 => {
                let was_running = r.gctl & GCTL_RUNNING != 0;
                r.gctl = put(r.gctl) & GCTL_WRITABLE;
                if r.gctl & GCTL_RUNNING == 0 {
                    *r = Regs { wakeen: r.wakeen, ..Regs::default() };
                    self.codec = Codec::default();
                } else if !was_running {
                    r.statests = 1; // the codec shows up
                    self.interrupt();
                }
            }
            0x0C => {
                r.wakeen = put(r.wakeen.into()) as u16 & 1;
                r.statests &= !((ones >> 16) as u16);
                self.interrupt();
            }
            0x20 => {
                r.intctl = put(r.intctl) & (INT_GLOBAL | INT_CONTROLLER | 0xFF);
                self.interrupt();
            }
            0x38 => r.ssync = put(r.ssync) & 0xFF,
            0x40 => r.corb = low(r.corb),
            0x44 => r.corb = high(r.corb),
            0x48 => {
                if mask & 0x8000_0000 != 0 {
                    // The driver sets the reset bit, waits to see it, and takes it back.
                    r.corb_rp = if value & 0x8000_0000 != 0 { 0x8000 } else { r.corb_rp & 0xFF };
                }
                r.corb_wp = put(r.corb_wp.into()) as u8;
                self.run_commands();
            }
            0x4C => {
                r.corb_ctl = put(r.corb_ctl.into()) as u8 & 3;
                self.run_commands();
            }
            0x50 => r.rirb = low(r.rirb),
            0x54 => r.rirb = high(r.rirb),
            0x58 => {
                if ones & 0x8000 != 0 {
                    r.rirb_wp = 0;
                }
                r.rirb_count = (put(u32::from(r.rirb_count) << 16) >> 16) as u16 & 0xFF;
            }
            0x5C => {
                r.rirb_ctl = put(r.rirb_ctl.into()) as u8 & 7;
                r.rirb_sts &= !((ones >> 8) as u8);
                self.run_commands();
            }
            0x60 => r.command = put(r.command),
            0x68 => {
                if ones & 2 != 0 {
                    r.command_done = false;
                }
                if ones & 1 != 0 && r.command >> 28 == 0 {
                    r.response = self.codec.command(r.command & 0x0FFF_FFFF);
                    r.command_done = true;
                }
            }
            0x70 => r.positions = r.positions & !0xFFFF_FFFF | u64::from(put(r.positions as u32) & !0x7E),
            0x74 => r.positions = high(r.positions),
            0x80..0x180 => return self.write_stream((offset - 0x80) / 0x20, offset % 0x20, value, mask),
            _ => {}
        }
        false
    }

    fn write_stream(&mut self, i: usize, offset: usize, value: u32, mask: u32) -> bool {
        // What played until now played with the old settings.
        self.advance(Instant::now());
        let s = &mut self.regs.streams[i];
        let put = |old: u32| old & !mask | value & mask;
        match offset {
            0x00 => {
                let was_running = s.running();
                s.sts &= !((value & mask) >> 24) as u8;
                s.ctl = put(s.ctl) & SD_CTL_WRITABLE;
                if s.ctl & SD_RESET != 0 {
                    *s = Stream { ctl: SD_RESET, ..Stream::default() };
                } else if s.running() && !was_running {
                    (s.since, s.moved) = (Some(Instant::now()), 0);
                    return true;
                }
                self.interrupt();
            }
            0x08 => s.cbl = put(s.cbl),
            0x0C => s.lvi = put(s.lvi.into()) as u16 & 0xFF,
            0x10 => s.fmt = (put(u32::from(s.fmt) << 16) >> 16) as u16,
            0x18 => s.bdl = s.bdl & !0xFFFF_FFFF | u64::from(put(s.bdl as u32) & !0x7F),
            0x1C => s.bdl = s.bdl & 0xFFFF_FFFF | u64::from(put((s.bdl >> 32) as u32)) << 32,
            _ => {}
        }
        false
    }

    fn msi_capability(&self) -> [u8; 16] {
        let mut cap = [0u8; 16];
        cap[0] = 0x05; // MSI, last capability
        cap[2] = 0x80 | u8::from(self.msi.enabled); // one vector, 64-bit address
        cap[4..12].copy_from_slice(&self.msi.addr.to_le_bytes());
        cap[12..16].copy_from_slice(&self.msi.data.to_le_bytes());
        cap
    }
}

impl PciFunction for Hda {
    fn ids(&self) -> PciIds {
        PciIds { vendor: 0x8086, device: 0x2668, class: 0x04_03_00, revision: 1, subsystem_vendor: 0x1AF4, subsystem: 0x1100 }
    }

    fn bars(&self) -> Vec<BarSpec> {
        vec![BarSpec { index: 0, size: 0x4000, is_64bit: true, prefetchable: false }]
    }

    fn capabilities_pointer(&self) -> u8 {
        CAP_MSI as u8
    }

    fn config_read(&mut self, offset: u16, data: &mut [u8]) {
        let cap = self.shared.lock().msi_capability();
        for (i, b) in data.iter_mut().enumerate() {
            *b = (offset as usize + i).checked_sub(CAP_MSI).and_then(|o| cap.get(o)).copied().unwrap_or(0);
        }
    }

    fn config_write(&mut self, offset: u16, data: &[u8]) {
        let mut s = self.shared.lock();
        let mut cap = s.msi_capability();
        for (i, &b) in data.iter().enumerate() {
            if let Some(to) = (offset as usize + i).checked_sub(CAP_MSI).and_then(|o| cap.get_mut(o)) {
                *to = b;
            }
        }
        s.msi = Msi {
            enabled: cap[2] & 1 != 0,
            addr: u64::from_le_bytes(cap[4..12].try_into().unwrap()) & !3,
            data: u16::from_le_bytes([cap[12], cap[13]]).into(),
        };
        s.update_line();
    }

    fn bar_read(&mut self, _bar: u8, offset: u64, data: &mut [u8]) {
        let mut s = self.shared.lock();
        let mut word = (usize::MAX, [0; 4]);
        for (i, b) in data.iter_mut().enumerate() {
            let at = offset as usize + i;
            if word.0 != at & !3 {
                word = (at & !3, s.read(at & !3).to_le_bytes());
            }
            *b = word.1[at & 3];
        }
    }

    fn bar_write(&mut self, _bar: u8, offset: u64, data: &[u8]) {
        let mut s = self.shared.lock();
        let mut started = false;
        let mut done = 0;
        while done < data.len() {
            let at = offset as usize + done;
            let n = (4 - at % 4).min(data.len() - done);
            let (mut value, mut mask) = ([0; 4], [0; 4]);
            value[at % 4..][..n].copy_from_slice(&data[done..][..n]);
            mask[at % 4..][..n].fill(0xFF);
            started |= s.write(at & !3, u32::from_le_bytes(value), u32::from_le_bytes(mask));
            done += n;
        }
        s.update_line();
        if started {
            self.shared.wake.notify_one();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::UnsafeCell;

    struct Memory(UnsafeCell<Vec<u8>>);
    unsafe impl Send for Memory {}
    unsafe impl Sync for Memory {}
    impl GuestMemoryAccess for Memory {
        fn host_ptr(&self, gpa: u64, len: usize) -> Option<*mut u8> {
            let v = unsafe { &mut *self.0.get() };
            ((gpa as usize).checked_add(len)? <= v.len()).then(|| unsafe { v.as_mut_ptr().add(gpa as usize) })
        }
    }

    #[derive(Default)]
    struct Msis(Mutex<u32>, Mutex<bool>);
    impl InterruptSink for Msis {
        fn msi(&self, address: u64, data: u32) {
            assert_eq!((address, data), (0xFEE0_0000, 0x61));
            *self.0.lock().unwrap() += 1;
        }
        fn set_gsi(&self, gsi: u32, level: bool) {
            assert_eq!(gsi, 20);
            *self.1.lock().unwrap() = level;
        }
    }

    #[derive(Clone, Default)]
    struct Recorder(Arc<Mutex<Vec<[i16; 2]>>>);
    impl SoundOut for Recorder {
        fn play(&mut self, rate: u32, samples: &[[i16; 2]]) {
            assert_eq!(rate, 48000);
            self.0.lock().unwrap().extend(samples);
        }
    }

    struct Rig {
        dev: Hda,
        mem: Arc<Memory>,
        msis: Arc<Msis>,
        heard: Recorder,
    }

    impl Rig {
        fn new() -> Self {
            let (mem, msis, heard) = (Arc::new(Memory(UnsafeCell::new(vec![0; 1 << 20]))), Arc::new(Msis::default()), Recorder::default());
            let mut dev = Hda::new(mem.clone(), msis.clone(), 20, Box::new(heard.clone())).unwrap();
            dev.config_write(CAP_MSI as u16 + 4, &0xFEE0_0000u32.to_le_bytes());
            dev.config_write(CAP_MSI as u16 + 12, &0x61u16.to_le_bytes());
            dev.config_write(CAP_MSI as u16 + 2, &1u16.to_le_bytes());
            let mut r = Self { dev, mem, msis, heard };
            r.w32(0x08, 1);
            assert_eq!(r.r32(0x0C) >> 16, 1, "the codec is announced");
            r.w32(0x20, INT_GLOBAL | INT_CONTROLLER | 0xFF);
            r
        }
        fn r32(&mut self, at: u64) -> u32 {
            let mut b = [0; 4];
            self.dev.bar_read(0, at, &mut b);
            u32::from_le_bytes(b)
        }
        fn w32(&mut self, at: u64, v: u32) {
            self.dev.bar_write(0, at, &v.to_le_bytes());
        }
        fn w16(&mut self, at: u64, v: u16) {
            self.dev.bar_write(0, at, &v.to_le_bytes());
        }
        fn w8(&mut self, at: u64, v: u8) {
            self.dev.bar_write(0, at, &[v]);
        }
        fn msis(&self) -> u32 {
            *self.msis.0.lock().unwrap()
        }
    }

    #[test]
    fn commands_go_through_the_rings() {
        let mut r = Rig::new();
        r.w32(0x40, 0x1000);
        r.w32(0x50, 0x2000);
        r.w16(0x4A, 0x8000);
        assert_eq!(r.r32(0x48) >> 16, 0x8000);
        r.w16(0x4A, 0);
        assert_eq!(r.r32(0x48) >> 16, 0);
        r.w16(0x58, 0x8000);
        r.w16(0x5A, 1);
        r.w8(0x5C, 3);
        r.w8(0x4C, 2);
        r.mem.write_u32(0x1004, 0x000F_0000).unwrap(); // root: vendor
        r.mem.write_u32(0x1008, 0x100F_0000).unwrap(); // another codec: no answer
        r.mem.write_u32(0x100C, 0x000F_0004).unwrap(); // root: function groups
        let before = r.msis();
        r.w16(0x48, 3);
        assert_eq!(r.r32(0x48), 3 << 16 | 3);
        assert_eq!(r.r32(0x58) & 0xFF, 2);
        assert_eq!(r.mem.read_u32(0x2008).unwrap(), 0x1AF4_0010);
        assert_eq!(r.mem.read_u32(0x2010).unwrap(), 0x0001_0001);
        assert_eq!(r.msis(), before + 1);
        assert_eq!(r.r32(0x24), INT_GLOBAL | INT_CONTROLLER);
        r.w8(0x5D, 5);
        assert_eq!(r.r32(0x24), 0);
        // The immediate command registers reach the same codec.
        r.w32(0x60, 0x000F_0000);
        r.w16(0x68, 1);
        assert_eq!((r.r32(0x68) & 3, r.r32(0x64)), (2, 0x1AF4_0010));
    }

    #[test]
    fn plays_the_buffer_at_its_pace() {
        let mut r = Rig::new();
        // Two buffers of 10 ms (480 frames), both with interrupt, holding a ramp.
        for (i, at) in [0x10000u64, 0x20000].into_iter().enumerate() {
            r.mem.write_bytes(0x3000 + i as u64 * 16, &at.to_le_bytes()).unwrap();
            r.mem.write_u32(0x3008 + i as u64 * 16, 1920).unwrap();
            r.mem.write_u32(0x300C + i as u64 * 16, 1).unwrap();
            for f in 0..480u64 {
                r.mem.write_u32(at + f * 4, (i as u32 * 480 + f as u32) * 0x0001_0001).unwrap();
            }
        }
        r.w32(0x60, 0x0027_0610); // the converter plays stream 1
        r.w16(0x68, 1);
        r.w32(0x70, 0x4001);
        const SD: u64 = 0x100;
        r.w32(SD + 0x18, 0x3000);
        r.w32(SD + 0x08, 3840);
        r.w16(SD + 0x0C, 1);
        r.w16(SD + 0x12, 0x0011);
        let start = Instant::now();
        r.w32(SD, 1 << 20 | 0x1C | SD_RUN);
        std::thread::sleep(Duration::from_millis(100));
        let lpib = r.r32(SD + 4);
        let elapsed = start.elapsed();
        r.w8(SD, 0);
        let heard = r.heard.0.lock().unwrap().clone();
        let expected = elapsed.as_micros() as usize * 48 / 1000;
        assert!(heard.len() <= expected && heard.len() + 480 > expected, "{} frames in {elapsed:?}", heard.len());
        assert!(heard.iter().enumerate().all(|(i, s)| *s == [(i % 960) as i16; 2]), "the ramp must arrive whole");
        assert!(lpib < 3840 && lpib % 4 == 0);
        assert!(r.msis() >= 8, "{} interrupts", r.msis());
        assert_ne!(r.mem.read_u32(0x4000 + 4 * 8).unwrap(), 0, "position buffer");
        // Acknowledge, then reset the stream.
        r.w8(SD + 3, 0x1C);
        assert_eq!(r.r32(0x24), 0);
        r.w8(SD, 1);
        assert_eq!(r.r32(SD) & 0xFF_FFFF, 1);
        r.w8(SD, 0);
        assert_eq!((r.r32(SD), r.r32(SD + 4)), (0, 0));
    }

    #[test]
    fn without_msi_the_line_follows_the_cause() {
        let mut r = Rig::new();
        r.dev.config_write(CAP_MSI as u16 + 2, &0u16.to_le_bytes());
        let line = |r: &Rig| *r.msis.1.lock().unwrap();
        assert!(!line(&r));
        r.w32(0x0C, 1); // the codec's announcement may interrupt now
        assert!(line(&r));
        r.w32(0x0C, 1 << 16 | 1);
        assert!(!line(&r));
    }

    #[test]
    fn tiny_buffers_do_not_hold_the_device() {
        let mut r = Rig::new();
        r.mem.write_u32(0x3008, 1).unwrap(); // one entry of one byte
        for sd in (0x80..0x180).step_by(0x20) {
            r.w32(sd + 0x18, 0x3000);
            r.w16(sd + 0x12, 0x383F); // 192 kHz, 16 channels of 32 bits
            r.w32(sd, SD_RUN);
        }
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(100) {
            r.dev.shared.lock().advance(Instant::now());
        }
        // What does not fit in one go is dropped instead of being owed.
        let s = &r.dev.shared.lock().regs.streams[0];
        assert!(s.moved <= u64::from(MAX_ENTRIES));
    }

    #[test]
    fn a_panic_elsewhere_does_not_spread() {
        let r = Rig::new();
        let shared = r.dev.shared.clone();
        let _ = std::thread::spawn(move || {
            let _state = shared.lock();
            panic!("on purpose");
        })
        .join();
        drop(r); // locks the state and waits for the worker
    }

    #[test]
    fn hostile_registers_and_rings() {
        struct Silence;
        impl SoundOut for Silence {
            fn play(&mut self, _: u32, _: &[[i16; 2]]) {}
        }
        struct NoIrq;
        impl InterruptSink for NoIrq {
            fn msi(&self, _: u64, _: u32) {}
            fn set_gsi(&self, _: u32, _: bool) {}
        }
        let mem = Arc::new(Memory(UnsafeCell::new(vec![0; 1 << 20])));
        let mut dev = Hda::new(mem.clone(), Arc::new(NoIrq), 20, Box::new(Silence)).unwrap();
        let mut x = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 11) % n
        };
        for i in 0..20_000 {
            if i % 64 == 0 {
                dev.bar_write(0, 0x08, &1u32.to_le_bytes());
            }
            let value = match next(8) {
                0 => u64::MAX - next(0x200),
                1 | 2 => next(16) * 0x1000,
                3 => 1 << next(64),
                4 => next(1 << 53),
                _ => next(8),
            };
            mem.write_bytes(next(0x2000) * 8, &value.to_le_bytes()).unwrap();
            let at = match next(4) {
                0 => next(0x4000),
                1 => 0x40 + next(0x34),
                _ => 0x80 + next(8) * 0x20 + [0, 0, 2, 3, 8, 0xC, 0x12, 0x18, 0x1C][next(9) as usize],
            };
            let n = [1, 2, 4, 8][next(4) as usize];
            dev.bar_write(0, at, &value.to_le_bytes()[..n]);
            dev.bar_read(0, next(0x4000), &mut [0; 8][..n]);
            dev.shared.lock().advance(Instant::now() + Duration::from_millis(next(300)));
        }
        // A panic in the worker would show here.
        assert!(!dev.shared.state.is_poisoned());
    }

    #[test]
    fn a_broken_buffer_list_stops_the_stream() {
        let mut r = Rig::new();
        r.w32(0x100 + 0x18, 0x3000); // entries of length 0
        r.w16(0x100 + 0x12, 0x0011);
        r.w32(0x100, 1 << 20 | 0x1C | SD_RUN);
        let limit = Instant::now() + Duration::from_secs(5);
        while r.r32(0x100) & SD_RUN != 0 && Instant::now() < limit {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(r.r32(0x100) & SD_RUN, 0);
        assert_ne!(r.r32(0x100) >> 24 & u32::from(STS_DESCRIPTOR_ERROR), 0);
    }
}
