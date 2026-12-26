//! USB 3 host controller (xHCI 1.0) with one device plugged in for good: an absolute-pointer "tablet" (USB HID).
//!
//! It is the pointer of guests without virtio drivers: Windows has drivers for both ends in the box. Everything runs
//! on the thread that rings a doorbell or injects input. Four interrupters (macOS asks
//! for three) that share one MSI message.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL};

use crate::bus::{from_u64, to_u64};
use crate::irq::InterruptSink;
use crate::mem::{GuestMemoryAccess, GuestMemoryExt, barrier};
use crate::usb_keyboard::{self, Keyboard};
use crate::usb_sound::{self, Sound};
use crate::pci::{BarSpec, PciFunction, PciIds};

const BAR_SIZE: u64 = 0x4000;
const CAP_MSI: u16 = 0x80;

// Register blocks within the BAR.
const OPERATIONAL: u64 = 0x40;
const PORTS: u64 = OPERATIONAL + 0x400;
const EXTENDED_CAPS: u64 = 0x500;
const RUNTIME: u64 = 0x1000;
const INTERRUPTER: u64 = RUNTIME + 0x20;
const DOORBELLS: u64 = 0x2000;

const INTERRUPTERS: usize = 4;
const MAX_SLOTS: usize = 8;
/// Port 1 is USB 2 and holds the tablet, port 2 is USB 3 and stays empty.
const PORT_COUNT: usize = 2;

const CMD_RUN: u32 = 1 << 0;
const CMD_RESET: u32 = 1 << 1;
const CMD_INTE: u32 = 1 << 2;
/// Report each time the frame counter starts again.
const CMD_EWE: u32 = 1 << 10;
const STS_HALTED: u32 = 1 << 0;
const STS_EINT: u32 = 1 << 3;
const STS_PCD: u32 = 1 << 4;
const IMAN_IP: u32 = 1 << 0;
const IMAN_IE: u32 = 1 << 1;
const ERDP_EHB: u64 = 1 << 3;

const PORT_CCS: u32 = 1 << 0;
const PORT_PED: u32 = 1 << 1;
const PORT_PR: u32 = 1 << 4;
const PORT_PLS: u32 = 0xF << 5;
const PORT_PP: u32 = 1 << 9;
const PORT_FULL_SPEED: u32 = 1 << 10;
const PORT_LWS: u32 = 1 << 16;
const PORT_CSC: u32 = 1 << 17;
const PORT_PRC: u32 = 1 << 21;
const PORT_PLC: u32 = 1 << 22;
const PORT_WRC: u32 = 1 << 19;
const PORT_CHANGES: u32 = 0x7F << 17;
const PORT_WAKE: u32 = 0x7 << 25;
const PORT_WPR: u32 = 1 << 31;
const PLS_U0: u32 = 0;
const PLS_U3: u32 = 3 << 5;
const PLS_RX_DETECT: u32 = 5 << 5;
const PLS_POLLING: u32 = 7 << 5;
const PLS_RESUME: u32 = 15 << 5;

const TRB_NORMAL: u32 = 1;
const TRB_SETUP: u32 = 2;
const TRB_DATA: u32 = 3;
const TRB_STATUS: u32 = 4;
const TRB_ISOCH: u32 = 5;
const TRB_LINK: u32 = 6;
const TRB_EVENT_DATA: u32 = 7;
const TRB_CYCLE: u32 = 1 << 0;
const TRB_TOGGLE: u32 = 1 << 1;
const TRB_ISP: u32 = 1 << 2;
const TRB_CHAIN: u32 = 1 << 4;
const TRB_IOC: u32 = 1 << 5;
const TRB_BIT9: u32 = 1 << 9;
/// Isochronous transfers: any frame will do, the driver names none.
const TRB_SIA: u32 = 1 << 31;

const EV_TRANSFER: u32 = 32;
const EV_COMMAND: u32 = 33;
const EV_PORT: u32 = 34;
const EV_FRAMES: u32 = 39;

const CC_SUCCESS: u32 = 1;
const CC_TRB_ERROR: u32 = 5;
const CC_STALL: u32 = 6;
const CC_NO_SLOTS: u32 = 9;
const CC_SLOT_NOT_ENABLED: u32 = 11;
const CC_SHORT_PACKET: u32 = 13;
const CC_PARAMETER: u32 = 17;
const CC_CONTEXT_STATE: u32 = 19;
const CC_STOPPED: u32 = 26;

const EP_DISABLED: u32 = 0;
const EP_RUNNING: u32 = 1;
const EP_HALTED: u32 = 2;
const EP_STOPPED: u32 = 3;

const SLOT_DEFAULT: u32 = 1;
const SLOT_ADDRESSED: u32 = 2;
const SLOT_CONFIGURED: u32 = 3;

/// Endpoint contexts by "device context index": the control endpoint and the interrupt endpoints of the tablet
/// and of the keyboard.
const DCI_CONTROL: usize = 1;
const DCI_REPORTS: usize = 3;
const DCI_KEYS: usize = 5;
const DCI_SOUND: usize = 6;

/// How often to look whether there is sound to play.
const IDLE_TICK: Duration = Duration::from_millis(30);
/// A host busy for longer than this many milliseconds does not catch up on the sound.
const MAX_LAG: u64 = 200;

/// A ring that never ends would keep a vCPU thread busy forever; this is far above what drivers queue.
const MAX_TRBS: usize = 4096;

type Trb = (u64, u32, u32);

/// The frame counter starts again after this many.
const FRAMES: u64 = 2048;

#[derive(Clone, Copy, Default)]
struct Ring {
    next: u64,
    cycle: bool,
}

#[derive(Clone, Copy, Default)]
struct Endpoint {
    state: u32,
    ring: Ring,
}

#[derive(Clone, Copy, Default)]
struct Slot {
    enabled: bool,
    endpoints: [Endpoint; 32],
}

#[derive(Default)]
struct Msi {
    enabled: bool,
    addr: u64,
    data: u32,
}

/// An event ring and its interrupt.
struct Interrupter {
    iman: u32,
    imod: u32,
    erstsz: u32,
    erstba: u64,
    erdp: u64,
    /// Where the next event goes: segment, entry, cycle.
    enqueue: (u32, u32, bool),
    /// Events that did not fit in the guest's ring.
    waiting: VecDeque<Trb>,
}

impl Default for Interrupter {
    fn default() -> Self {
        Interrupter { iman: 0, imod: 4000, erstsz: 0, erstba: 0, erdp: 0, enqueue: (0, 0, true), waiting: VecDeque::new() }
    }
}

struct State {
    msi: Msi,
    cmd: u32,
    /// EINT and PCD; the halted bit follows `cmd`.
    sts: u32,
    dnctrl: u32,
    crcr: u64,
    commands: Ring,
    dcbaap: u64,
    config: u32,
    ports: [u32; PORT_COUNT],
    interrupters: [Interrupter; INTERRUPTERS],
    slots: [Slot; MAX_SLOTS + 1],
    tablet: Tablet,
    /// Turns of the frame counter the driver was told about.
    turns: u64,
    /// The next frame (millisecond) whose packet of sound is due.
    frame: u64,
}

fn port_after_reset(port: usize) -> u32 {
    if port == 0 { PORT_CCS | PORT_CSC | PORT_PP | PORT_FULL_SPEED | PLS_POLLING } else { PORT_PP | PLS_RX_DETECT }
}

impl State {
    fn new() -> Self {
        State {
            msi: Msi::default(),
            cmd: 0,
            sts: 0,
            dnctrl: 0,
            crcr: 0,
            commands: Ring::default(),
            dcbaap: 0,
            config: 0,
            ports: std::array::from_fn(port_after_reset),
            interrupters: Default::default(),
            slots: Default::default(),
            tablet: Tablet::default(),
            turns: 0,
            frame: 0,
        }
    }
}

struct Controller {
    state: Mutex<State>,
    mem: Arc<dyn GuestMemoryAccess>,
    irq: Arc<dyn InterruptSink>,
    start: Instant,
}

/// The PCI function (`1b36:000d`, class 0C0330). Put it on the bus and keep the [`UsbTablet`].
pub struct Xhci(Arc<Controller>);

/// Host side of the tablet. Cheap to clone; usable from any thread.
#[derive(Clone)]
pub struct UsbTablet(Arc<Controller>);

/// The keyboard on the same device, see [`tablet_with_keyboard`].
#[derive(Clone)]
pub struct UsbKeyboard(Arc<Controller>);

pub fn tablet(mem: Arc<dyn GuestMemoryAccess>, irq: Arc<dyn InterruptSink>) -> (Xhci, UsbTablet) {
    let c = Arc::new(Controller { state: Mutex::new(State::new()), mem, irq, start: Instant::now() });
    (Xhci(c.clone()), UsbTablet(c))
}

/// The tablet is also a keyboard, and loudspeakers if there is somewhere to `play`. Not for guests that read the PS/2
/// keyboard: every key would arrive twice.
pub fn tablet_with_keyboard(
    mem: Arc<dyn GuestMemoryAccess>,
    irq: Arc<dyn InterruptSink>,
    play: Option<usb_sound::Play>,
) -> std::io::Result<(Xhci, UsbTablet, UsbKeyboard)> {
    let (function, tablet) = tablet(mem, irq);
    let sound = play.is_some();
    {
        let mut s = tablet.0.lock();
        s.tablet.keyboard = Some(Keyboard::default());
        s.tablet.sound = play.map(Sound::new);
    }
    if sound {
        let c = Arc::downgrade(&tablet.0);
        std::thread::Builder::new().name("usb-sound".into()).spawn(move || keep_time(&c))?;
    }
    let keyboard = UsbKeyboard(tablet.0.clone());
    Ok((function, tablet, keyboard))
}

/// Takes the sound at its pace and counts frames for the driver, until the controller is gone.
///
/// macOS keeps the time of its sound with the moment each packet is reported, so they go one by one, each in its
/// millisecond. A few reported together have the same time, and it then plays nothing.
fn keep_time(controller: &Weak<Controller>) {
    // It does very little, but on time: on a busy PC it goes first.
    if let Err(e) = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) } {
        log::debug!("xhci: priority of the sound: {e}");
    }
    while let Some(c) = controller.upgrade() {
        let mut s = c.lock();
        let now = c.frame();
        c.count_turns(&mut s, now);
        c.take_sound(&mut s, now);
        let playing = s.tablet.sound.as_ref().is_some_and(|x| x.on);
        drop(s);
        let into_frame = c.start.elapsed().subsec_micros() % 1000;
        drop(c);
        std::thread::sleep(if playing { Duration::from_micros(u64::from(1000 - into_frame)) } else { IDLE_TICK });
    }
}

impl UsbKeyboard {
    /// Same contract as [`crate::i8042::Ps2Input::key`].
    pub fn key(&self, code: u8, extended: bool, pressed: bool) {
        let mut s = self.0.lock();
        if let Some(k) = &mut s.tablet.keyboard {
            k.key(code, extended, pressed);
        }
        self.0.send_reports(&mut s, DCI_KEYS);
    }
}

impl UsbTablet {
    fn input(&self, change: impl FnOnce(&mut Tablet)) {
        let mut s = self.0.lock();
        change(&mut s.tablet);
        self.0.send_reports(&mut s, DCI_REPORTS);
    }
    /// Same contract as [`crate::virtio::input::PointerInput`].
    pub fn abs(&self, x: u32, y: u32) {
        self.input(|t| t.abs(x, y));
    }
    pub fn buttons(&self, mask: u8) {
        self.input(|t| t.set_buttons(mask));
    }
    pub fn wheel(&self, delta: i32) {
        self.input(|t| t.wheel(delta));
    }
    pub fn pending(&self) -> usize {
        self.0.lock().tablet.reports.len()
    }
}

// ---- rings and events ------------------------------------------------------------------------------------------------

impl Controller {
    /// Milliseconds since the start; the guest sees the low 11 bits.
    fn frame(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    /// Reports a new turn of the frame counter. Before the driver can read the counter, or it takes the new low
    /// numbers for old ones.
    fn count_turns(&self, s: &mut State, now: u64) {
        if now / FRAMES != s.turns {
            s.turns = now / FRAMES;
            if s.cmd & (CMD_RUN | CMD_EWE) == CMD_RUN | CMD_EWE {
                self.event(s, 0, (0, CC_SUCCESS << 24, EV_FRAMES << 10));
            }
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn read_trb(&self, at: u64) -> Option<Trb> {
        let control = self.mem.read_u32(at + 12).ok()?;
        barrier(); // the cycle bit says the rest is valid
        Some((self.mem.read_u64(at).ok()?, self.mem.read_u32(at + 8).ok()?, control))
    }

    /// Next TRB the driver handed over, with its address; follows link TRBs.
    fn next_trb(&self, ring: &mut Ring) -> Option<(u64, Trb)> {
        for _ in 0..MAX_TRBS {
            let at = ring.next;
            let trb = self.read_trb(at)?;
            if (trb.2 & TRB_CYCLE != 0) != ring.cycle {
                return None;
            }
            if trb_type(trb.2) != TRB_LINK {
                ring.next = at + 16;
                return Some((at, trb));
            }
            ring.next = trb.0 & !0xF;
            ring.cycle ^= trb.2 & TRB_TOGGLE != 0;
        }
        None
    }

    fn segment(&self, i: &Interrupter, index: u32) -> Option<(u64, u32)> {
        let entry = (i.erstba & !0x3F) + u64::from(index) * 16;
        let size = self.mem.read_u32(entry + 8).ok()? & 0xFFFF;
        (size != 0).then_some((self.mem.read_u64(entry).ok()? & !0x3F, size))
    }

    /// Address where the next event goes.
    fn enqueue_address(&self, i: &Interrupter) -> Option<u64> {
        Some(self.segment(i, i.enqueue.0)?.0 + u64::from(i.enqueue.1) * 16)
    }

    /// `target`: the interrupter that reports it. Commands and ports always use the first one.
    fn event(&self, s: &mut State, target: usize, event: Trb) {
        self.quiet_event(s, target, event, false);
    }

    /// With `quiet`, the driver finds the event when it looks; no interrupt.
    fn quiet_event(&self, s: &mut State, target: usize, event: Trb, quiet: bool) {
        // Only a driver that never takes its events gets here.
        let waiting = &mut s.interrupters[target].waiting;
        if waiting.len() < 2 * MAX_TRBS {
            waiting.push_back(event);
        }
        self.flush_events(s, target, quiet);
    }

    fn flush_events(&self, s: &mut State, target: usize, quiet: bool) {
        let mut posted = false;
        let i = &mut s.interrupters[target];
        while let Some(&(param, status, control)) = i.waiting.front() {
            if i.erstsz == 0 {
                break;
            }
            let (segment, entry, cycle) = i.enqueue;
            let Some((base, size)) = self.segment(i, segment) else { break };
            let next = if entry + 1 < size {
                (segment, entry + 1, cycle)
            } else if segment + 1 < i.erstsz {
                (segment + 1, 0, cycle)
            } else {
                (0, 0, !cycle)
            };
            let Some((next_base, _)) = self.segment(i, next.0) else { break };
            if next_base + u64::from(next.1) * 16 == i.erdp & !0xF {
                break; // full: goes on when the driver moves ERDP
            }
            let at = base + u64::from(entry) * 16;
            let ok = self.mem.write_bytes(at, &param.to_le_bytes()).is_ok() && self.mem.write_u32(at + 8, status).is_ok();
            barrier();
            if !ok || self.mem.write_u32(at + 12, control & !TRB_CYCLE | u32::from(cycle)).is_err() {
                log::warn!("xhci: event ring outside guest memory");
                break;
            }
            i.enqueue = next;
            i.waiting.pop_front();
            posted = true;
        }
        if posted && !quiet {
            self.raise(s, target);
        }
    }

    fn raise(&self, s: &mut State, target: usize) {
        s.interrupters[target].iman |= IMAN_IP;
        s.sts |= STS_EINT;
        self.deliver(s);
    }

    fn deliver(&self, s: &mut State) {
        if s.cmd & CMD_INTE == 0 || !s.msi.enabled {
            return;
        }
        let mut send = false;
        for i in &mut s.interrupters {
            if i.iman & (IMAN_IP | IMAN_IE) == IMAN_IP | IMAN_IE && i.erdp & ERDP_EHB == 0 {
                i.erdp |= ERDP_EHB;
                i.iman &= !IMAN_IP; // a message interrupt clears it
                send = true;
            }
        }
        if send {
            self.irq.msi(s.msi.addr, s.msi.data);
        }
    }

    fn port_event(&self, s: &mut State, port: usize) {
        s.sts |= STS_PCD;
        if s.cmd & CMD_RUN != 0 {
            self.event(s, 0, ((port as u64 + 1) << 24, CC_SUCCESS << 24, EV_PORT << 10));
        }
    }

    // ---- registers ---------------------------------------------------------------------------------------------------

    fn read(&self, offset: u64) -> u32 {
        let mut s = self.lock();
        match offset {
            0x00 => 0x0100 << 16 | OPERATIONAL as u32,
            0x04 => (PORT_COUNT as u32) << 24 | (INTERRUPTERS as u32) << 8 | MAX_SLOTS as u32,
            0x08 => 4 << 4, // up to 16 event ring segments, no scratchpad
            0x10 => ((EXTENDED_CAPS / 4) as u32) << 16 | 1, // 64-bit addresses, 32-byte contexts
            0x14 => DOORBELLS as u32,
            0x18 => RUNTIME as u32,
            0x40 => s.cmd,
            0x44 => s.sts | if s.cmd & CMD_RUN == 0 { STS_HALTED } else { 0 },
            0x48 => 1, // 4 KiB pages
            0x54 => s.dnctrl,
            0x70 => s.dcbaap as u32,
            0x74 => (s.dcbaap >> 32) as u32,
            0x78 => s.config,
            // Supported protocols: USB 2 on port 1, USB 3 on port 2.
            0x500 => 0x0200_0402,
            0x510 => 0x0300_0002,
            0x504 | 0x514 => u32::from_le_bytes(*b"USB "),
            0x508 => 1 << 8 | 1,
            0x518 => 1 << 8 | 2,
            RUNTIME => {
                let eighths = (self.start.elapsed().as_micros() / 125) as u64;
                self.count_turns(&mut s, eighths / 8);
                eighths as u32 & 0x3FFF
            }
            _ if (PORTS..PORTS + 16 * PORT_COUNT as u64).contains(&offset) && offset % 16 == 0 => {
                s.ports[((offset - PORTS) / 16) as usize]
            }
            _ => {
                let Some((index, register)) = interrupter_register(offset) else { return 0 };
                let i = &s.interrupters[index];
                match register {
                    0x00 => i.iman,
                    0x04 => i.imod,
                    0x08 => i.erstsz,
                    0x10 => i.erstba as u32,
                    0x14 => (i.erstba >> 32) as u32,
                    0x18 => i.erdp as u32,
                    0x1C => (i.erdp >> 32) as u32,
                    _ => 0,
                }
            }
        }
    }

    fn write(&self, offset: u64, v: u32) {
        let mut guard = self.lock();
        let s = &mut *guard;
        let low = |old: u64| old & !0xFFFF_FFFF | u64::from(v);
        let high = |old: u64| old & 0xFFFF_FFFF | u64::from(v) << 32;
        match offset {
            0x40 => {
                if v & CMD_RESET != 0 {
                    let msi = std::mem::take(&mut s.msi);
                    let keyboard = s.tablet.keyboard.as_ref().map(|_| Keyboard::default());
                    let mut sound = s.tablet.sound.take();
                    if let Some(x) = &mut sound {
                        x.reset();
                    }
                    *s = State { msi, tablet: Tablet { keyboard, sound, ..Tablet::default() }, ..State::new() };
                    return;
                }
                let started = s.cmd & CMD_RUN == 0 && v & CMD_RUN != 0;
                s.cmd = v & (CMD_RUN | CMD_INTE | 1 << 3 | CMD_EWE);
                if started {
                    for port in 0..PORT_COUNT {
                        if s.ports[port] & PORT_CHANGES != 0 {
                            self.port_event(s, port);
                        }
                    }
                }
                self.deliver(s);
            }
            0x44 => s.sts &= !(v & (STS_EINT | STS_PCD)),
            0x54 => s.dnctrl = v & 0xFFFF,
            // The ring pointer reads as zero; stop and abort have nothing to stop, commands end at once.
            0x58 => {
                s.crcr = low(s.crcr);
                if v & 0b110 == 0 {
                    s.commands = Ring { next: s.crcr & !0x3F, cycle: v & 1 != 0 };
                }
            }
            0x5C => {
                s.crcr = high(s.crcr);
                if s.crcr & 0b110 == 0 {
                    s.commands.next = s.crcr & !0x3F;
                }
            }
            0x70 => s.dcbaap = low(s.dcbaap) & !0x3F,
            0x74 => s.dcbaap = high(s.dcbaap),
            0x78 => s.config = v & 0xFF,
            _ if (PORTS..PORTS + 16 * PORT_COUNT as u64).contains(&offset) => {
                if offset % 16 == 0 {
                    self.write_port(s, ((offset - PORTS) / 16) as usize, v);
                }
            }
            _ if (DOORBELLS..DOORBELLS + 4 * (MAX_SLOTS as u64 + 1)).contains(&offset) => {
                if s.cmd & CMD_RUN != 0 {
                    match ((offset - DOORBELLS) / 4, v as usize & 0xFF) {
                        (0, _) => self.run_commands(s),
                        (slot, DCI_CONTROL) => self.run_control(s, slot as usize),
                        (_, dci @ (DCI_REPORTS | DCI_KEYS)) => self.send_reports(s, dci),
                        (slot, DCI_SOUND) => {
                            self.ready(s, slot as usize, DCI_SOUND);
                        }
                        _ => {}
                    }
                }
            }
            _ => {
                let Some((index, register)) = interrupter_register(offset) else { return };
                let i = &mut s.interrupters[index];
                match register {
                    0x00 => {
                        i.iman = v & IMAN_IE | i.iman & !v & IMAN_IP;
                        self.deliver(s);
                    }
                    0x04 => i.imod = v,
                    0x08 => i.erstsz = (v & 0xFFFF).min(16),
                    0x10 | 0x14 => {
                        i.erstba = if register == 0x10 { low(i.erstba) & !0x3F } else { high(i.erstba) };
                        i.enqueue = (0, 0, true);
                    }
                    0x18 => {
                        let busy = i.erdp & ERDP_EHB & !u64::from(v);
                        i.erdp = low(i.erdp) & !ERDP_EHB | busy;
                        self.dequeue_moved(s, index);
                    }
                    0x1C => {
                        i.erdp = high(i.erdp);
                        self.dequeue_moved(s, index);
                    }
                    _ => {}
                }
            }
        }
    }

    /// The driver consumed events: there may be room for more, or some it has not seen yet.
    fn dequeue_moved(&self, s: &mut State, index: usize) {
        if s.cmd & CMD_RUN == 0 {
            return;
        }
        self.flush_events(s, index, false);
        let i = &s.interrupters[index];
        if i.erdp & ERDP_EHB == 0 && self.enqueue_address(i).is_some_and(|a| a != i.erdp & !0xF) {
            self.raise(s, index);
        }
    }

    fn write_port(&self, s: &mut State, port: usize, v: u32) {
        let p = &mut s.ports[port];
        *p &= !(v & PORT_CHANGES);
        *p = *p & !PORT_WAKE | v & PORT_WAKE;
        let connected = *p & PORT_CCS != 0;
        let mut changed = 0;
        if v & (PORT_PR | PORT_WPR) != 0 {
            if connected {
                *p = *p & !PORT_PLS | PORT_PED | PLS_U0;
            }
            changed = PORT_PRC | if v & PORT_WPR != 0 { PORT_WRC } else { 0 };
        } else if connected && v & PORT_PED != 0 {
            *p &= !PORT_PED; // writing 1 disables the port
        } else if connected && v & PORT_LWS != 0 {
            let target = v & PORT_PLS;
            if target == PLS_U0 && matches!(*p & PORT_PLS, PLS_U3 | PLS_RESUME) {
                changed = PORT_PLC;
            }
            if matches!(target, PLS_U0 | PLS_U3 | PLS_RESUME) {
                *p = *p & !PORT_PLS | target;
            }
        }
        if changed != 0 {
            s.ports[port] |= changed;
            self.port_event(s, port);
        }
    }

    // ---- commands ----------------------------------------------------------------------------------------------------

    fn run_commands(&self, s: &mut State) {
        for _ in 0..MAX_TRBS {
            let mut ring = s.commands;
            let next = self.next_trb(&mut ring);
            s.commands = ring;
            let Some((at, (param, status, control))) = next else { return };
            let mut slot = (control >> 24) as usize;
            let code = match trb_type(control) {
                9 => match (1..=MAX_SLOTS).find(|&i| !s.slots[i].enabled) {
                    Some(free) => {
                        s.slots[free] = Slot { enabled: true, ..Slot::default() };
                        slot = free;
                        CC_SUCCESS
                    }
                    None => CC_NO_SLOTS,
                },
                // Nothing to do; macOS sends the second one (latency tolerance) when sound starts and stops.
                23 | 20 => CC_SUCCESS,
                10..=17 if !(1..=MAX_SLOTS).contains(&slot) || !s.slots[slot].enabled => CC_SLOT_NOT_ENABLED,
                kind @ 10..=17 => self.slot_command(s, kind, slot, param, status, control).unwrap_or(CC_PARAMETER),
                other => {
                    log::debug!("xhci: command {other} not supported");
                    CC_TRB_ERROR
                }
            };
            self.event(s, 0, (at, code << 24, EV_COMMAND << 10 | (slot as u32) << 24));
        }
    }

    /// Address of the slot's output device context.
    fn context(&self, s: &State, slot: usize) -> Option<u64> {
        self.mem.read_u64(s.dcbaap + slot as u64 * 8).ok().map(|a| a & !0x3F).filter(|&a| a != 0)
    }

    fn update(&self, at: u64, mask: u32, value: u32) -> Option<()> {
        let old = self.mem.read_u32(at).ok()?;
        self.mem.write_u32(at, old & !mask | value & mask).ok()
    }

    /// Records the endpoint's state and ring position, here and in the guest's context.
    fn set_endpoint(&self, s: &mut State, slot: usize, dci: usize, state: u32) -> Option<()> {
        s.slots[slot].endpoints[dci].state = state;
        let ring = s.slots[slot].endpoints[dci].ring;
        let at = self.context(s, slot)? + dci as u64 * 32;
        self.update(at, 7, state)?;
        self.mem.write_bytes(at + 8, &(ring.next | u64::from(ring.cycle)).to_le_bytes()).ok()
    }

    fn start_endpoint(&self, s: &mut State, slot: usize, dci: usize, input: u64) -> Option<()> {
        let mut ctx = [0u8; 32];
        self.mem.read_bytes(input + 32 * (dci as u64 + 1), &mut ctx).ok()?;
        self.mem.write_bytes(self.context(s, slot)? + dci as u64 * 32, &ctx).ok()?;
        let dequeue = u64::from_le_bytes(ctx[8..16].try_into().ok()?);
        s.slots[slot].endpoints[dci].ring = Ring { next: dequeue & !0xF, cycle: dequeue & 1 != 0 };
        self.set_endpoint(s, slot, dci, EP_RUNNING)
    }

    fn slot_command(&self, s: &mut State, kind: u32, slot: usize, param: u64, _status: u32, control: u32) -> Option<u32> {
        let input = param & !0xF;
        let out = self.context(s, slot);
        let flags = |at: u64| self.mem.read_u32(input + at).ok();
        let dci = (control >> 16) as usize & 0x1F;
        match kind {
            // Disable slot
            10 => {
                s.slots[slot] = Slot::default();
                if let Some(out) = out {
                    self.update(out + 12, 0xF800_0000, 0)?;
                }
            }
            // Address device; bit 9 = only set it up, without the SET_ADDRESS request
            11 => {
                let out = out?;
                if flags(4)? & 0b11 != 0b11 {
                    return Some(CC_PARAMETER);
                }
                let mut ctx = [0u8; 32];
                self.mem.read_bytes(input + 32, &mut ctx).ok()?;
                if ctx[6] != 1 {
                    return Some(CC_TRB_ERROR); // nothing is plugged into that port
                }
                self.mem.write_bytes(out, &ctx).ok()?;
                let (state, address) = if control & TRB_BIT9 != 0 { (SLOT_DEFAULT, 0) } else { (SLOT_ADDRESSED, slot as u32) };
                self.mem.write_u32(out + 12, state << 27 | address).ok()?;
                self.start_endpoint(s, slot, DCI_CONTROL, input)?;
            }
            // Configure endpoint; bit 9 = deconfigure
            12 => {
                let out = out?;
                let (drop, add) = if control & TRB_BIT9 != 0 { (!0b11, 0) } else { (flags(0)?, flags(4)?) };
                for dci in 2..32 {
                    if drop >> dci & 1 != 0 {
                        s.slots[slot].endpoints[dci] = Endpoint::default();
                        self.update(out + dci as u64 * 32, 7, EP_DISABLED)?;
                    }
                    if add >> dci & 1 != 0 {
                        self.start_endpoint(s, slot, dci, input)?;
                    }
                }
                let configured = s.slots[slot].endpoints[2..].iter().any(|e| e.state != EP_DISABLED);
                if control & TRB_BIT9 == 0 {
                    self.update(out, 0xF800_0000, self.mem.read_u32(input + 32).ok()?)?;
                }
                self.update(out + 12, 0xF800_0000, if configured { SLOT_CONFIGURED } else { SLOT_ADDRESSED } << 27)?;
            }
            // Evaluate context: exit latency, interrupter, control packet size
            13 => {
                let (out, add) = (out?, flags(4)?);
                if add & 1 != 0 {
                    self.update(out + 4, 0xFFFF, self.mem.read_u32(input + 36).ok()?)?;
                    self.update(out + 8, 0xFFC0_0000, self.mem.read_u32(input + 40).ok()?)?;
                }
                if add & 2 != 0 {
                    self.update(out + 36, 0xFFFF_0000, self.mem.read_u32(input + 68).ok()?)?;
                }
            }
            // Reset, stop and move an endpoint
            14 if s.slots[slot].endpoints[dci].state == EP_HALTED => self.set_endpoint(s, slot, dci, EP_STOPPED)?,
            15 if s.slots[slot].endpoints[dci].state == EP_RUNNING => {
                let mut ring = s.slots[slot].endpoints[dci].ring;
                let armed = self.next_trb(&mut ring);
                self.set_endpoint(s, slot, dci, EP_STOPPED)?;
                if let Some((at, (_, length, _))) = armed {
                    let status = CC_STOPPED << 24 | length & 0x1_FFFF;
                    self.event(s, target(length), (at, status, transfer_control(slot, dci)));
                }
            }
            16 if matches!(s.slots[slot].endpoints[dci].state, EP_STOPPED | 4) => {
                s.slots[slot].endpoints[dci].ring = Ring { next: input, cycle: param & 1 != 0 };
                self.set_endpoint(s, slot, dci, EP_STOPPED)?;
            }
            14..=16 => return Some(CC_CONTEXT_STATE),
            // Reset device
            17 => {
                let out = out?;
                for dci in 2..32 {
                    s.slots[slot].endpoints[dci] = Endpoint::default();
                    self.update(out + dci as u64 * 32, 7, EP_DISABLED)?;
                }
                self.mem.write_u32(out + 12, SLOT_DEFAULT << 27).ok()?;
            }
            _ => return Some(CC_TRB_ERROR),
        }
        Some(CC_SUCCESS)
    }

    // ---- transfers ---------------------------------------------------------------------------------------------------

    /// Restarts a stopped endpoint (that is what its doorbell means) and returns its ring if it can run.
    fn ready(&self, s: &mut State, slot: usize, dci: usize) -> Option<Ring> {
        let e = s.slots[slot].endpoints[dci];
        if e.state == EP_STOPPED {
            self.set_endpoint(s, slot, dci, EP_RUNNING)?;
        }
        matches!(e.state, EP_RUNNING | EP_STOPPED).then_some(e.ring)
    }


    fn run_control(&self, s: &mut State, slot: usize) {
        let Some(mut ring) = self.ready(s, slot, DCI_CONTROL) else { return };
        // The answer to the last setup packet; `None` = the device refuses it.
        let mut answer: Option<Vec<u8>> = Some(Vec::new());
        // The request that brings data, and what it brought.
        let (mut setup, mut received) = ([0u8; 8], Vec::new());
        let (mut sent, mut event_length) = (0usize, 0u32);
        let (mut short, mut reported) = (false, false);
        for _ in 0..MAX_TRBS {
            let before = ring;
            let Some((at, (param, status, control))) = self.next_trb(&mut ring) else { break };
            let length = status & 0x1_FFFF;
            let mut left = 0;
            match trb_type(control) {
                TRB_SETUP => {
                    setup = param.to_le_bytes();
                    received.clear();
                    answer = s.tablet.control(setup);
                    (sent, event_length, short, reported) = (0, 0, false, false);
                }
                TRB_DATA | TRB_NORMAL if answer.is_some() => {
                    let data = answer.as_deref().unwrap_or_default();
                    let to_host = trb_type(control) == TRB_NORMAL || control & 1 << 16 != 0;
                    let n = if to_host { (data.len() - sent).min(length as usize) } else { length as usize };
                    if to_host {
                        if self.mem.write_bytes(param, &data[sent..sent + n]).is_err() {
                            log::warn!("xhci: transfer outside guest memory");
                        }
                        sent += n;
                    } else {
                        // No request needs more; the rest is accepted and ignored.
                        let mut data = [0; 8];
                        let kept = n.min(8);
                        if received.is_empty() && self.mem.read_bytes(param, &mut data[..kept]).is_ok() {
                            received.extend_from_slice(&data[..kept]);
                        }
                    }
                    left = length - n as u32;
                    event_length += n as u32;
                    short |= left != 0;
                }
                TRB_STATUS => {
                    s.tablet.received(setup, &received);
                    (short, reported) = (false, false);
                }
                _ => {}
            }
            if answer.is_none() && matches!(trb_type(control), TRB_DATA | TRB_NORMAL | TRB_STATUS) {
                s.slots[slot].endpoints[DCI_CONTROL].ring = before;
                self.set_endpoint(s, slot, DCI_CONTROL, EP_HALTED);
                self.event(s, target(status), (at, CC_STALL << 24 | length, transfer_control(slot, DCI_CONTROL)));
                return;
            }
            if !reported && (control & TRB_IOC != 0 || short && control & TRB_ISP != 0) {
                let code = if short { CC_SHORT_PACKET } else { CC_SUCCESS } << 24;
                self.event(s, target(status), if trb_type(control) == TRB_EVENT_DATA {
                    (param, code | event_length, transfer_control(slot, DCI_CONTROL) | 1 << 2)
                } else {
                    (at, code | left, transfer_control(slot, DCI_CONTROL))
                });
                reported = true;
            }
            if trb_type(control) == TRB_EVENT_DATA {
                event_length = 0;
            }
            s.slots[slot].endpoints[DCI_CONTROL].ring = ring;
        }
    }

    /// Hands queued reports of the tablet or the keyboard to the transfers the driver has waiting.
    fn send_reports(&self, s: &mut State, dci: usize) {
        if s.cmd & CMD_RUN == 0 {
            return;
        }
        let Some(slot) = (1..=MAX_SLOTS).find(|&i| s.slots[i].endpoints[dci].state != EP_DISABLED) else { return };
        let Some(mut ring) = self.ready(s, slot, dci) else { return };
        while let Some(report) = s.tablet.next_report(dci) {
            let (mut sent, mut short, mut reported) = (0usize, false, false);
            // Bounded: the links of a broken ring can make a chain without end.
            for _ in 0..MAX_TRBS {
                let Some((at, (param, status, control))) = self.next_trb(&mut ring) else { return };
                let length = status & 0x1_FFFF;
                let mut left = 0;
                if trb_type(control) == TRB_NORMAL {
                    let n = (report.len() - sent).min(length as usize);
                    if self.mem.write_bytes(param, &report[sent..sent + n]).is_err() {
                        log::warn!("xhci: transfer outside guest memory");
                    }
                    sent += n;
                    left = length - n as u32;
                    short |= left != 0;
                }
                if !reported && (control & TRB_IOC != 0 || short && control & TRB_ISP != 0) {
                    let code = if short { CC_SHORT_PACKET } else { CC_SUCCESS } << 24;
                    self.event(s, target(status), if trb_type(control) == TRB_EVENT_DATA {
                        (param, code | sent as u32, transfer_control(slot, dci) | 1 << 2)
                    } else {
                        (at, code | left, transfer_control(slot, dci))
                    });
                    reported = true;
                }
                if control & TRB_CHAIN == 0 {
                    break;
                }
            }
            s.slots[slot].endpoints[dci].ring = ring;
            s.tablet.report_taken(dci);
        }
    }

    /// Plays the packets due up to the frame `now`.
    fn take_sound(&self, s: &mut State, now: u64) {
        let slot = (1..=MAX_SLOTS).find(|&i| s.slots[i].endpoints[DCI_SOUND].state == EP_RUNNING);
        let Some(slot) = slot.filter(|_| s.cmd & CMD_RUN != 0) else {
            s.frame = now;
            return;
        };
        if s.frame + MAX_LAG < now {
            s.frame = now;
        }
        while s.frame <= now {
            let mut ring = s.slots[slot].endpoints[DCI_SOUND].ring;
            let mut packet = Vec::new();
            let mut first = true;
            // Bounded, as in `send_reports`.
            for _ in 0..MAX_TRBS {
                let Some((at, (param, status, control))) = self.next_trb(&mut ring) else {
                    // Nothing queued: the next packet starts whenever it comes.
                    s.frame = now + 1;
                    return;
                };
                if std::mem::take(&mut first) && trb_type(control) == TRB_ISOCH && control & TRB_SIA == 0 {
                    // Meant for a later frame? A frame more than half a turn ahead is one that passed.
                    let ahead = (u64::from(control >> 20) & (FRAMES - 1)).wrapping_sub(s.frame) & (FRAMES - 1);
                    if (1..FRAMES / 2).contains(&ahead) {
                        s.frame += ahead;
                        break;
                    }
                }
                if matches!(trb_type(control), TRB_ISOCH | TRB_NORMAL) {
                    let (at, n) = (packet.len(), (status & 0x1_FFFF) as usize);
                    packet.resize((at + n).min(usb_sound::MAX_PACKET), 0);
                    if self.mem.read_bytes(param, &mut packet[at..]).is_err() {
                        log::warn!("xhci: transfer outside guest memory");
                    }
                }
                if control & TRB_IOC != 0 {
                    let event = if trb_type(control) == TRB_EVENT_DATA {
                        (param, CC_SUCCESS << 24 | packet.len() as u32, transfer_control(slot, DCI_SOUND) | 1 << 2)
                    } else {
                        (at, CC_SUCCESS << 24, transfer_control(slot, DCI_SOUND))
                    };
                    self.quiet_event(s, target(status), event, control & TRB_BIT9 != 0);
                }
                if control & TRB_CHAIN == 0 {
                    s.slots[slot].endpoints[DCI_SOUND].ring = ring;
                    s.frame += 1;
                    if let Some(sound) = &mut s.tablet.sound {
                        sound.packet(&packet);
                    }
                    break;
                }
            }
        }
    }
}


/// Which interrupter a register belongs to, and its offset there.
fn interrupter_register(offset: u64) -> Option<(usize, u64)> {
    let at = offset.checked_sub(INTERRUPTER)?;
    let index = (at / 32) as usize;
    (index < INTERRUPTERS).then_some((index, at % 32))
}

/// The interrupter a transfer asks to be reported on.
fn target(status: u32) -> usize {
    ((status >> 22) as usize).min(INTERRUPTERS - 1)
}

fn trb_type(control: u32) -> u32 {
    control >> 10 & 0x3F
}

fn transfer_control(slot: usize, dci: usize) -> u32 {
    EV_TRANSFER << 10 | (slot as u32) << 24 | (dci as u32) << 16
}

// ---- the tablet ------------------------------------------------------------------------------------------------------

/// Reports kept while the guest is not asking; motion is coalesced and dropped first.
const MAX_REPORTS: usize = 256;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Report {
    buttons: u8,
    x: u16,
    y: u16,
    wheel: i8,
    /// Only the position changed, so a newer position may replace it.
    motion: bool,
}

impl Report {
    fn bytes(&self) -> [u8; 6] {
        let ([xl, xh], [yl, yh]) = (self.x.to_le_bytes(), self.y.to_le_bytes());
        [self.buttons, xl, xh, yl, yh, self.wheel as u8]
    }
}

#[derive(Default)]
struct Tablet {
    now: Report,
    reports: VecDeque<Report>,
    configuration: u8,
    idle: u8,
    protocol: u8,
    keyboard: Option<Keyboard>,
    sound: Option<Sound>,
}

/// Three buttons, X and Y in 0..=32767, wheel.
#[rustfmt::skip]
const REPORT_DESCRIPTOR: [u8; 72] = [
    0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x09, 0x01, 0xA1, 0x00,             // Generic Desktop, Mouse { Pointer {
    0x05, 0x09, 0x19, 0x01, 0x29, 0x03, 0x15, 0x00, 0x25, 0x01,             //   buttons 1-3: 0..1
    0x95, 0x03, 0x75, 0x01, 0x81, 0x02, 0x95, 0x01, 0x75, 0x05, 0x81, 0x01, //   3 bits, 5 bits of padding
    0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x15, 0x00, 0x26, 0xFF, 0x7F,       //   X, Y: 0..32767
    0x35, 0x00, 0x46, 0xFF, 0x7F, 0x75, 0x10, 0x95, 0x02, 0x81, 0x02,       //   2 x 16 bits, absolute
    0x09, 0x38, 0x15, 0x81, 0x25, 0x7F, 0x35, 0x00, 0x45, 0x00,             //   wheel: -127..127
    0x75, 0x08, 0x95, 0x01, 0x81, 0x06, 0xC0, 0xC0,                         //   8 bits, relative } }
];

/// USB 1.1, 64-byte control packets, pid.codes' test IDs, three strings, one configuration.
const DEVICE_DESCRIPTOR: [u8; 18] = [18, 1, 0x10, 0x01, 0, 0, 0, 64, 0x09, 0x12, 0x01, 0x00, 0x00, 0x01, 1, 2, 3, 1];

const HID_DESCRIPTOR: [u8; 9] = [9, 0x21, 0x11, 0x01, 0, 1, 0x22, REPORT_DESCRIPTOR.len() as u8, 0];

/// Country 33, the layout of the United States: without one, macOS asks every new user to identify the keyboard.
const KEYBOARD_HID_DESCRIPTOR: [u8; 9] = [9, 0x21, 0x11, 0x01, 33, 1, 0x22, usb_keyboard::REPORT_DESCRIPTOR.len() as u8, 0];

fn configuration_descriptor(keyboard: bool, sound: bool) -> Vec<u8> {
    let (length, interfaces) = match (keyboard, sound) {
        (false, _) => (34, 1),
        (true, false) => (59, 2),
        (true, true) => (59 + usb_sound::DESCRIPTORS.len() as u8, 4),
    };
    let mut d = vec![9, 2, length, 0, interfaces, 1, 0, 0xC0, 0]; // self powered
    d.extend([9, 4, 0, 0, 1, 3, 0, 0, 0]); // HID, no boot protocol
    d.extend(HID_DESCRIPTOR);
    d.extend([7, 5, 0x81, 3, 8, 0, 4]); // interrupt IN, 8 bytes, every 4 ms
    if keyboard {
        d.extend([9, 4, 1, 0, 1, 3, 1, 1, 0]); // HID, boot protocol, keyboard
        d.extend(KEYBOARD_HID_DESCRIPTOR);
        d.extend([7, 5, 0x82, 3, 8, 0, 4]);
        if sound {
            d.extend(usb_sound::DESCRIPTORS);
        }
    }
    d
}

fn string_descriptor(index: u8) -> Option<Vec<u8>> {
    let text = match index {
        0 => return Some(vec![4, 3, 0x09, 0x04]),
        1 => "SharpnessVM",
        2 => "SharpnessVM Tablet",
        3 => "1",
        _ => return None,
    };
    let mut d = vec![2 + 2 * text.len() as u8, 3];
    d.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    Some(d)
}

impl Tablet {
    fn next_report(&self, dci: usize) -> Option<Vec<u8>> {
        match &self.keyboard {
            Some(k) if dci == DCI_KEYS => k.reports.front().map(|r| r.to_vec()),
            _ => self.reports.front().map(|r| r.bytes().to_vec()),
        }
    }

    fn report_taken(&mut self, dci: usize) {
        match &mut self.keyboard {
            Some(k) if dci == DCI_KEYS => drop(k.reports.pop_front()),
            _ => drop(self.reports.pop_front()),
        }
    }

    fn push(&mut self, motion: bool) {
        self.now.motion = motion;
        let queued = self.reports.len();
        match self.reports.back_mut() {
            Some(last) if motion && last.motion => *last = self.now,
            _ if motion && queued >= MAX_REPORTS => {}
            _ => {
                if queued >= 2 * MAX_REPORTS {
                    self.reports.pop_front(); // nobody has listened for hundreds of clicks
                }
                self.reports.push_back(self.now);
            }
        }
        self.now.wheel = 0;
    }

    fn abs(&mut self, x: u32, y: u32) {
        let (x, y) = (x.min(0x7FFF) as u16, y.min(0x7FFF) as u16);
        if (self.now.x, self.now.y) != (x, y) {
            (self.now.x, self.now.y) = (x, y);
            self.push(true);
        }
    }

    fn set_buttons(&mut self, mask: u8) {
        if self.now.buttons != mask & 7 {
            self.now.buttons = mask & 7;
            self.push(false);
        }
    }

    fn wheel(&mut self, delta: i32) {
        if delta != 0 {
            self.now.wheel = delta.clamp(-127, 127) as i8;
            self.push(false);
        }
    }

    /// What a request brought in its data stage. Reports for the keyboard's lights are ignored.
    fn received(&mut self, setup: [u8; 8], data: &[u8]) {
        if let ([0x21, 1, _, control, usb_sound::CONTROL_INTERFACE, unit, ..], Some(sound)) = (setup, &mut self.sound) {
            sound.set(control, unit, data);
        }
    }

    /// Answers a request on the control endpoint; `None` = stall.
    fn control(&mut self, setup: [u8; 8]) -> Option<Vec<u8>> {
        let [kind, request, value_low, value_high, index, unit, length_low, length_high] = setup;
        // The keyboard, if the request is for its interface.
        let keyboard = self.keyboard.as_ref().filter(|_| index == 1);
        let mut data = match (kind, request) {
            (0x80, 6) => match value_high {
                1 => {
                    let mut d = DEVICE_DESCRIPTOR;
                    // Another product.
                    d[10] = 1 + u8::from(self.keyboard.is_some()) + u8::from(self.sound.is_some());
                    d.to_vec()
                }
                2 if value_low == 0 => configuration_descriptor(self.keyboard.is_some(), self.sound.is_some()),
                // With sound, its name is also that of the loudspeakers.
                3 if value_low == 2 && self.sound.is_some() => string_descriptor(1)?,
                3 => string_descriptor(value_low)?,
                _ => return None,
            },
            (0x81, 6) if keyboard.is_some() => match value_high {
                0x21 => KEYBOARD_HID_DESCRIPTOR.to_vec(),
                0x22 => usb_keyboard::REPORT_DESCRIPTOR.to_vec(),
                _ => return None,
            },
            (0x81, 6) => match value_high {
                0x21 => HID_DESCRIPTOR.to_vec(),
                0x22 => REPORT_DESCRIPTOR.to_vec(),
                _ => return None,
            },
            (0x80, 0) => vec![1, 0], // self powered
            (0x81 | 0x82, 0) => vec![0, 0],
            (0x80, 8) => vec![self.configuration],
            (0x81, 10) => vec![u8::from(index == usb_sound::STREAM_INTERFACE && self.sound.as_ref().is_some_and(|x| x.on))],
            (0x00, 9) => {
                self.configuration = value_low;
                self.reports.clear(); // whatever happened before the driver came up is stale
                if let Some(k) = &mut self.keyboard {
                    k.reports.clear();
                }
                vec![]
            }
            (0x01, 11) => {
                if let Some(sound) = self.sound.as_mut().filter(|_| index == usb_sound::STREAM_INTERFACE) {
                    sound.on = value_low != 0;
                }
                vec![]
            }
            (0xA1, 0x81..=0x84) if index == usb_sound::CONTROL_INTERFACE => self.sound.as_ref()?.get(request, value_high, unit)?,
            // The new value comes in the data stage, see `received`.
            (0x21, 1) if index == usb_sound::CONTROL_INTERFACE => vec![],
            // Set address, clear and set feature: nothing to do.
            (0x00, 5) | (0x00..=0x02, 1 | 3) => vec![],
            (0xA1, 1) => keyboard.map_or(self.now.bytes().to_vec(), |k| k.now.to_vec()),
            (0xA1, 2) => vec![self.idle],
            (0xA1, 3) => vec![self.protocol],
            (0x21, 9) => vec![],
            (0x21, 10) => {
                self.idle = value_high;
                vec![]
            }
            (0x21, 11) => {
                self.protocol = value_low;
                vec![]
            }
            _ => return None,
        };
        data.truncate(u16::from_le_bytes([length_low, length_high]) as usize);
        Some(data)
    }
}

// ---- PCI -------------------------------------------------------------------------------------------------------------

impl PciFunction for Xhci {
    fn ids(&self) -> PciIds {
        PciIds { vendor: 0x1B36, device: 0x000D, class: 0x0C_03_30, revision: 1, subsystem_vendor: 0x1AF4, subsystem: 0x1100 }
    }
    fn bars(&self) -> Vec<BarSpec> {
        vec![BarSpec { index: 0, size: BAR_SIZE, is_64bit: true, prefetchable: false }]
    }
    fn capabilities_pointer(&self) -> u8 {
        CAP_MSI as u8
    }

    fn config_read(&mut self, offset: u16, data: &mut [u8]) {
        let s = self.0.lock();
        let mut cap = [0u8; 16];
        cap[0] = 0x05; // MSI, last capability
        cap[2] = 0x80 | u8::from(s.msi.enabled); // one vector, 64-bit address
        cap[4..12].copy_from_slice(&s.msi.addr.to_le_bytes());
        cap[12..16].copy_from_slice(&s.msi.data.to_le_bytes());
        for (i, b) in data.iter_mut().enumerate() {
            *b = match offset as usize + i {
                0x60 => 0x30, // SBRN: USB 3.0
                0x61 => 0x20, // FLADJ: the default frame length
                o => o.checked_sub(CAP_MSI as usize).and_then(|o| cap.get(o)).copied().unwrap_or(0),
            };
        }
    }

    fn config_write(&mut self, offset: u16, data: &[u8]) {
        let mut s = self.0.lock();
        let put = |v: u64, at: usize, b: u8| v & !(0xFF << (at * 8)) | u64::from(b) << (at * 8);
        for (i, &b) in data.iter().enumerate() {
            match (offset as usize + i).wrapping_sub(CAP_MSI as usize) {
                2 => s.msi.enabled = b & 1 != 0,
                o @ 4..=11 => s.msi.addr = put(s.msi.addr, o - 4, b),
                o @ 12..=13 => s.msi.data = put(u64::from(s.msi.data), o - 12, b) as u32,
                _ => {}
            }
        }
        self.0.deliver(&mut s);
    }

    fn bar_read(&mut self, _bar: u8, offset: u64, data: &mut [u8]) {
        let low = u64::from(self.0.read(offset & !3));
        let high = if data.len() == 8 { u64::from(self.0.read((offset & !3) + 4)) } else { 0 };
        from_u64((high << 32 | low) >> ((offset & 3) * 8), data);
    }

    fn bar_write(&mut self, _bar: u8, offset: u64, data: &[u8]) {
        if offset & 3 != 0 || data.len() < 4 {
            log::debug!("xhci: ignored {}-byte write at {offset:#x}", data.len());
            return;
        }
        let v = to_u64(data);
        self.0.write(offset, v as u32);
        if data.len() == 8 {
            self.0.write(offset + 4, (v >> 32) as u32);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mem::TestMemory;

    #[derive(Default)]
    struct Msis(Mutex<u32>);
    impl InterruptSink for Msis {
        fn msi(&self, _: u64, d: u32) {
            assert_eq!(d, 0x51);
            *self.0.lock().unwrap() += 1;
        }
        fn set_gsi(&self, _: u32, _: bool) {}
    }

    const COMMANDS: u64 = 0x1000;
    const EVENTS: u64 = 0x2000;
    const INPUT: u64 = 0x3000;
    const OUTPUT: u64 = 0x4000;
    const CONTROL: u64 = 0x5000;
    const REPORTS: u64 = 0x6000;
    const DATA: u64 = 0x7000;
    const EVENT_RING_SIZE: u64 = 16;

    struct Rig {
        dev: Xhci,
        tablet: UsbTablet,
        mem: Arc<TestMemory>,
        msis: Arc<Msis>,
        event: (u64, bool),
        command: u64,
        control: u64,
    }

    impl Rig {
        fn new() -> Self {
            let mem = Arc::new(TestMemory::new(0x10000));
            let msis = Arc::new(Msis::default());
            let (mut dev, tablet) = tablet(mem.clone(), msis.clone());
            dev.config_write(0x8C, &0x51u16.to_le_bytes());
            dev.config_write(0x82, &0x81u16.to_le_bytes());
            let mut r = Rig { dev, tablet, mem, msis, event: (0, true), command: 0, control: 0 };
            r.w(0x40, CMD_RESET);
            r.w64(0x58, COMMANDS | 1);
            r.w64(0x70, 0x800); // device contexts
            r.mem.write_bytes(0x800 + 8, &OUTPUT.to_le_bytes()).unwrap();
            r.mem.write_bytes(0x900, &EVENTS.to_le_bytes()).unwrap();
            r.mem.write_u32(0x908, EVENT_RING_SIZE as u32).unwrap();
            r.w(INTERRUPTER + 8, 1);
            r.w64(INTERRUPTER + 0x18, EVENTS);
            r.w64(INTERRUPTER + 0x10, 0x900);
            r.w(INTERRUPTER, IMAN_IE);
            r.w(0x40, CMD_RUN | CMD_INTE);
            r
        }
        fn w(&mut self, o: u64, v: u32) {
            self.dev.bar_write(0, o, &v.to_le_bytes());
        }
        fn w64(&mut self, o: u64, v: u64) {
            self.dev.bar_write(0, o, &v.to_le_bytes());
        }
        fn r(&mut self, o: u64) -> u32 {
            let mut b = [0; 4];
            self.dev.bar_read(0, o, &mut b);
            u32::from_le_bytes(b)
        }
        fn put(&self, at: u64, param: u64, status: u32, control: u32) {
            self.mem.write_bytes(at, &param.to_le_bytes()).unwrap();
            self.mem.write_u32(at + 8, status).unwrap();
            self.mem.write_u32(at + 12, control).unwrap();
        }
        /// Takes the next event: (type, code, residue, parameter, slot).
        fn event(&mut self) -> Option<(u32, u32, u32, u64, u32)> {
            let at = EVENTS + self.event.0 * 16;
            let (param, status, control) = self.dev.0.read_trb(at)?;
            if (control & 1 != 0) != self.event.1 {
                return None;
            }
            self.event.0 += 1;
            if self.event.0 == EVENT_RING_SIZE {
                self.event = (0, !self.event.1);
            }
            let next = EVENTS + self.event.0 * 16;
            self.w64(INTERRUPTER + 0x18, next | ERDP_EHB);
            Some((trb_type(control), status >> 24, status & 0xFF_FFFF, param, control >> 24))
        }
        fn command(&mut self, kind: u32, param: u64, control: u32) -> (u32, u32) {
            let at = COMMANDS + self.command * 16;
            self.command += 1;
            self.put(at, param, 0, kind << 10 | control | 1);
            self.w(DOORBELLS, 0);
            let (ty, code, _, trb, slot) = self.event().unwrap();
            assert_eq!((ty, trb), (EV_COMMAND, at));
            (code, slot)
        }
        /// A control transfer with a data stage; returns (completion code, bytes).
        fn get(&mut self, setup: [u8; 8]) -> (u32, Vec<u8>) {
            let at = CONTROL + self.control * 16;
            let length = u32::from(u16::from_le_bytes([setup[6], setup[7]]));
            self.put(at, u64::from_le_bytes(setup), 8, TRB_SETUP << 10 | 1 << 6 | 3 << 16 | 1);
            self.put(at + 16, DATA, length, TRB_DATA << 10 | 1 << 16 | TRB_ISP | 1);
            self.put(at + 32, 0, 0, TRB_STATUS << 10 | TRB_IOC | 1);
            self.control += 3;
            self.w(DOORBELLS + 4, DCI_CONTROL as u32);
            let mut left = 0;
            loop {
                let (_, code, residue, ..) = self.event().unwrap();
                if code == CC_SHORT_PACKET {
                    left = residue;
                    continue;
                }
                let mut data = vec![0; (length - left) as usize];
                self.mem.read_bytes(DATA, &mut data).unwrap();
                return (code, data);
            }
        }
        /// What a driver does up to a configured tablet.
        fn enumerate(&mut self) {
            assert_eq!(self.event().unwrap().0, EV_PORT);
            assert_eq!(self.r(PORTS) & (PORT_CCS | PORT_PED), PORT_CCS);
            self.w(PORTS, PORT_PP | PORT_CSC | PORT_PR);
            assert_eq!(self.event().unwrap(), (EV_PORT, CC_SUCCESS, 0, 1 << 24, 0));
            assert_eq!(self.r(PORTS) & (PORT_PED | PORT_PRC | PORT_CSC), PORT_PED | PORT_PRC);
            self.w(PORTS, PORT_PP | PORT_PRC);
            assert_eq!(self.command(9, 0, 0), (CC_SUCCESS, 1));
            self.mem.write_u32(INPUT + 4, 0b11).unwrap();
            self.mem.write_u32(INPUT + 0x20, 1 << 27 | 1 << 20).unwrap();
            self.mem.write_u32(INPUT + 0x24, 1 << 16).unwrap();
            self.mem.write_u32(INPUT + 0x44, 64 << 16 | 4 << 3 | 3 << 1).unwrap();
            self.mem.write_bytes(INPUT + 0x48, &(CONTROL | 1).to_le_bytes()).unwrap();
            assert_eq!(self.command(11, INPUT, 1 << 24), (CC_SUCCESS, 1));
            assert_eq!(self.mem.read_u32(OUTPUT + 12).unwrap(), SLOT_ADDRESSED << 27 | 1);
        }
        fn configure(&mut self) {
            self.mem.write_u32(INPUT + 4, 0b1001).unwrap();
            self.mem.write_u32(INPUT + 0x20, 3 << 27 | 1 << 20).unwrap();
            self.mem.write_u32(INPUT + 0x84, 8 << 16 | 7 << 3).unwrap();
            self.mem.write_bytes(INPUT + 0x88, &(REPORTS | 1).to_le_bytes()).unwrap();
            assert_eq!(self.command(12, INPUT, 1 << 24), (CC_SUCCESS, 1));
            assert_eq!(self.mem.read_u32(OUTPUT + 0x60).unwrap() & 7, EP_RUNNING);
            assert_eq!(self.mem.read_u32(OUTPUT + 12).unwrap() >> 27, SLOT_CONFIGURED);
        }
    }

    #[test]
    fn descriptors_through_the_control_endpoint() {
        let mut r = Rig::new();
        r.enumerate();
        assert_eq!(r.get([0x80, 6, 0, 1, 0, 0, 18, 0]), (CC_SUCCESS, DEVICE_DESCRIPTOR.to_vec()));
        // Asking for more than there is ends in a short packet, then success.
        let (code, config) = r.get([0x80, 6, 0, 2, 0, 0, 255, 0]);
        assert_eq!((code, config.len(), config[2]), (CC_SUCCESS, 34, 34));
        assert_eq!(r.get([0x81, 6, 0, 0x22, 0, 0, 72, 0]).1, REPORT_DESCRIPTOR);
        assert_eq!(r.get([0x80, 6, 2, 3, 9, 4, 255, 0]).1.len(), 2 + 2 * "SharpnessVM Tablet".len());
        assert!(*r.msis.0.lock().unwrap() > 0);
    }

    #[test]
    fn unknown_requests_stall_and_recover() {
        let mut r = Rig::new();
        r.enumerate();
        assert_eq!(r.get([0x80, 6, 0, 6, 0, 0, 10, 0]).0, CC_STALL); // device qualifier
        assert_eq!(r.mem.read_u32(OUTPUT + 0x20).unwrap() & 7, EP_HALTED);
        let ep = 1 << 24 | 1 << 16;
        assert_eq!(r.command(16, 0, ep).0, CC_CONTEXT_STATE);
        assert_eq!(r.command(14, 0, ep).0, CC_SUCCESS);
        let next = CONTROL + r.control * 16;
        assert_eq!(r.command(16, next | 1, ep).0, CC_SUCCESS);
        assert_eq!(r.get([0x80, 8, 0, 0, 0, 0, 1, 0]), (CC_SUCCESS, vec![0]));
    }

    #[test]
    fn reports_wait_for_transfers() {
        let mut r = Rig::new();
        r.enumerate();
        r.configure();
        r.tablet.abs(5, 5);
        r.tablet.abs(0x1234, 0x2345); // replaces the first
        r.tablet.buttons(1);
        r.tablet.wheel(-2);
        assert_eq!(r.tablet.pending(), 3);
        for i in 0..4 {
            r.put(REPORTS + i * 16, DATA + i * 16, 6, TRB_NORMAL << 10 | TRB_IOC | TRB_ISP | 1);
        }
        r.w(DOORBELLS + 4, DCI_REPORTS as u32);
        let expected = [[0, 0x34, 0x12, 0x45, 0x23, 0], [1, 0x34, 0x12, 0x45, 0x23, 0], [1, 0x34, 0x12, 0x45, 0x23, 0xFE]];
        for (i, want) in expected.iter().enumerate() {
            assert_eq!(r.event().unwrap(), (EV_TRANSFER, CC_SUCCESS, 0, REPORTS + i as u64 * 16, 1));
            let mut got = [0; 6];
            r.mem.read_bytes(DATA + i as u64 * 16, &mut got).unwrap();
            assert_eq!(got, *want);
        }
        assert!(r.event().is_none());
        // The fourth transfer is waiting: input goes straight to it, or stopping reports it.
        r.put(COMMANDS + r.command * 16, 0, 0, 15 << 10 | 1 << 24 | 3 << 16 | 1);
        r.command += 1;
        r.w(DOORBELLS, 0);
        assert_eq!(r.event().unwrap(), (EV_TRANSFER, CC_STOPPED, 6, REPORTS + 48, 1));
        assert_eq!(r.event().unwrap().0, EV_COMMAND);
        r.w(DOORBELLS + 4, DCI_REPORTS as u32);
        r.tablet.buttons(0);
        assert_eq!(r.event().unwrap().3, REPORTS + 48);
    }

    #[test]
    fn an_endless_chain_does_not_hang_the_host() {
        let mut r = Rig::new();
        r.enumerate();
        r.configure();
        r.put(REPORTS, DATA, 6, TRB_NORMAL << 10 | TRB_CHAIN | 1);
        r.put(REPORTS + 16, REPORTS, 0, TRB_LINK << 10 | TRB_CHAIN | 1);
        r.tablet.buttons(1);
        r.w(DOORBELLS + 4, DCI_REPORTS as u32);
        assert_eq!(r.tablet.pending(), 0);
    }

    #[test]
    fn the_keyboard_is_a_second_interface() {
        const KEYS: u64 = 0x6800;
        let mut r = Rig::new();
        assert_eq!(configuration_descriptor(false, false).len(), 34);
        let configuration = configuration_descriptor(true, false);
        assert_eq!((configuration.len(), configuration[2]), (59, 59));
        let keyboard = UsbKeyboard(r.dev.0.clone());
        r.dev.0.lock().tablet.keyboard = Some(Keyboard::default());
        r.enumerate();
        assert_eq!(r.get([0x81, 6, 0, 0x22, 1, 0, 63, 0]).1, usb_keyboard::REPORT_DESCRIPTOR);
        assert_eq!(r.get([0x81, 6, 0, 0x22, 0, 0, 72, 0]).1, REPORT_DESCRIPTOR);
        r.configure();
        // Its endpoint, added by a second "configure endpoint".
        r.mem.write_u32(INPUT + 4, 0b10_0001).unwrap();
        r.mem.write_u32(INPUT + 0x20, 5 << 27 | 1 << 20).unwrap();
        r.mem.write_u32(INPUT + 0xC4, 8 << 16 | 7 << 3).unwrap();
        r.mem.write_bytes(INPUT + 0xC8, &(KEYS | 1).to_le_bytes()).unwrap();
        assert_eq!(r.command(12, INPUT, 1 << 24), (CC_SUCCESS, 1));
        r.put(KEYS, DATA, 8, TRB_NORMAL << 10 | TRB_IOC | TRB_ISP | 1);
        r.w(DOORBELLS + 4, DCI_KEYS as u32);
        keyboard.key(0x1E, false, true);
        assert_eq!(r.event().unwrap(), (EV_TRANSFER, CC_SUCCESS, 0, KEYS, 1));
        let mut report = [0; 8];
        r.mem.read_bytes(DATA, &mut report).unwrap();
        assert_eq!(report, [0, 0, 4, 0, 0, 0, 0, 0]);
        r.w(0x40, CMD_RESET);
        assert!(r.dev.0.lock().tablet.keyboard.is_some());
    }

    #[test]
    fn sound_is_taken_a_packet_per_frame() {
        const SOUND: u64 = 0x6800;
        let mut r = Rig::new();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let h = heard.clone();
        r.dev.0.lock().tablet.keyboard = Some(Keyboard::default());
        r.dev.0.lock().tablet.sound = Some(Sound::new(Box::new(move |x| h.lock().unwrap().push(x.to_vec()))));
        r.enumerate();
        let configuration = configuration_descriptor(true, true);
        assert_eq!((configuration.len(), configuration[2], configuration[4]), (160, 160, 4));
        assert_eq!(r.get([0xA1, 0x82, 0, 2, 2, 2, 2, 0]), (CC_SUCCESS, vec![0x00, 0xC4])); // -60 dB
        r.configure();
        r.mem.write_u32(INPUT + 4, 0b100_0001).unwrap();
        r.mem.write_u32(INPUT + 0x20, 6 << 27 | 1 << 20).unwrap();
        r.mem.write_u32(INPUT + 0xE4, 196 << 16 | 1 << 3).unwrap();
        r.mem.write_bytes(INPUT + 0xE8, &(SOUND | 1).to_le_bytes()).unwrap();
        assert_eq!(r.command(12, INPUT, 1 << 24), (CC_SUCCESS, 1));
        r.mem.write_bytes(DATA, &[1, 0, 2, 0, 3, 0, 4, 0]).unwrap();
        // One for any frame, one in two pieces for frame 2050, and nothing else.
        r.put(SOUND, DATA, 8, TRB_ISOCH << 10 | TRB_SIA | TRB_IOC | 1);
        r.put(SOUND + 16, DATA, 4, TRB_ISOCH << 10 | 2 << 20 | TRB_CHAIN | 1);
        r.put(SOUND + 32, DATA + 4, 4, TRB_NORMAL << 10 | TRB_IOC | TRB_BIT9 | 1);
        let c = r.dev.0.clone();
        c.lock().frame = 2047;
        c.take_sound(&mut c.lock(), 2047);
        assert_eq!(*heard.lock().unwrap(), [[[1, 2], [3, 4]]]);
        assert_eq!(r.event().unwrap(), (EV_TRANSFER, CC_SUCCESS, 0, SOUND, 1));
        c.take_sound(&mut c.lock(), 2049);
        assert_eq!(heard.lock().unwrap().len(), 1);
        let before = *r.msis.0.lock().unwrap();
        c.take_sound(&mut c.lock(), 2055);
        assert_eq!(heard.lock().unwrap()[1], [[1, 2], [3, 4]]);
        assert_eq!(*r.msis.0.lock().unwrap(), before, "asked for no interrupt");
        assert_eq!(r.event().unwrap(), (EV_TRANSFER, CC_SUCCESS, 0, SOUND + 32, 1));
        c.take_sound(&mut c.lock(), 2060);
        assert_eq!(heard.lock().unwrap().len(), 2);
    }

    #[test]
    fn transfers_choose_their_interrupter() {
        let mut r = Rig::new();
        r.enumerate();
        r.configure();
        const SECOND: u64 = 0x8000;
        let second = INTERRUPTER + 2 * 32;
        r.mem.write_bytes(0x940, &SECOND.to_le_bytes()).unwrap();
        r.mem.write_u32(0x948, EVENT_RING_SIZE as u32).unwrap();
        r.w(second + 8, 1);
        r.w64(second + 0x18, SECOND);
        r.w64(second + 0x10, 0x940);
        r.w(second, IMAN_IE);
        r.put(REPORTS, DATA, 2 << 22 | 8, TRB_NORMAL << 10 | TRB_IOC | TRB_ISP | 1);
        r.w(DOORBELLS + 4, DCI_REPORTS as u32);
        let before = *r.msis.0.lock().unwrap();
        r.tablet.buttons(1);
        assert_eq!(*r.msis.0.lock().unwrap(), before + 1);
        assert!(r.event().is_none());
        assert_eq!(r.mem.read_u64(SECOND).unwrap(), REPORTS);
        assert_eq!(r.r(second + 0x18) as u64 & ERDP_EHB, ERDP_EHB);
    }

    #[test]
    fn a_full_event_ring_loses_nothing() {
        let mut r = Rig::new();
        r.enumerate();
        r.configure();
        for i in 0..40 {
            r.put(REPORTS + i * 16, DATA, 6, TRB_NORMAL << 10 | TRB_IOC | 1);
            r.tablet.buttons(i as u8 & 1 ^ 1);
        }
        r.w(DOORBELLS + 4, DCI_REPORTS as u32);
        assert_eq!(r.tablet.pending(), 0);
        for i in 0..40 {
            assert_eq!(r.event().unwrap().3, REPORTS + i * 16);
        }
        assert!(r.event().is_none());
    }
}
