//! Intel 8042 PS/2 controller with a keyboard (port 1, IRQ 1) and a mouse (port 2, IRQ 12).
//!
//! Ports `0x60` (data) and `0x64` (status / command). The keyboard speaks scancode set 2 like
//! real hardware and the controller translates it to set 1 when bit 6 of the command byte is
//! set (the power-on default, which is what Linux's `atkbd` expects). The host injects keys
//! as *set 1* codes ([`Ps2Input::key`]) because that is what the GUI maps its keys to.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use crate::Device;
use crate::bus::{SharedDevice, from_u64};

pub const DATA_PORT: u64 = 0x60;
pub const STATUS_PORT: u64 = 0x64;
pub const KBD_IRQ: u32 = 1;
pub const MOUSE_IRQ: u32 = 12;

const ST_OBF: u8 = 0x01;
const ST_SYS: u8 = 0x04;
const ST_CMD: u8 = 0x08;
const ST_UNLOCKED: u8 = 0x10;
const ST_AUX: u8 = 0x20;

const CFG_KBD_INT: u8 = 0x01;
const CFG_AUX_INT: u8 = 0x02;
const CFG_SYS: u8 = 0x04;
const CFG_KBD_OFF: u8 = 0x10;
const CFG_AUX_OFF: u8 = 0x20;
const CFG_XLATE: u8 = 0x40;

const QUEUE_LIMIT: usize = 256;
const ACK: u8 = 0xFA;

/// Set 1 make code -> set 2 make code (index = set 1 code; 0 = no such key). Extended (`E0`)
/// keys use the same numbers in both sets (`E0 48` Up in set 1 is `E0 75` in set 2).
#[rustfmt::skip]
const SET1_TO_SET2: [u8; 0x60] = [
    0x00, 0x76, 0x16, 0x1E, 0x26, 0x25, 0x2E, 0x36, 0x3D, 0x3E, 0x46, 0x45, 0x4E, 0x55, 0x66, 0x0D, // 00
    0x15, 0x1D, 0x24, 0x2D, 0x2C, 0x35, 0x3C, 0x43, 0x44, 0x4D, 0x54, 0x5B, 0x5A, 0x14, 0x1C, 0x1B, // 10
    0x23, 0x2B, 0x34, 0x33, 0x3B, 0x42, 0x4B, 0x4C, 0x52, 0x0E, 0x12, 0x5D, 0x1A, 0x22, 0x21, 0x2A, // 20
    0x32, 0x31, 0x3A, 0x41, 0x49, 0x4A, 0x59, 0x7C, 0x11, 0x29, 0x58, 0x05, 0x06, 0x04, 0x0C, 0x03, // 30
    0x0B, 0x83, 0x0A, 0x01, 0x09, 0x77, 0x7E, 0x6C, 0x75, 0x7D, 0x7B, 0x6B, 0x73, 0x74, 0x79, 0x69, // 40
    0x72, 0x7A, 0x70, 0x71, 0x84, 0x00, 0x61, 0x78, 0x07, 0x00, 0x00, 0x1F, 0x27, 0x2F, 0x00, 0x00, // 50
];

/// What the controller's translation does to one byte coming from a set 2 keyboard.
fn set2_to_set1(b: u8) -> u8 {
    SET1_TO_SET2.iter().position(|&x| x == b && b != 0).map_or(b, |i| i as u8)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum KbdExpect {
    Leds,
    Typematic,
    SetCode,
}

struct Keyboard {
    scanning: bool,
    set: u8,
    expect: Option<KbdExpect>,
}

impl Keyboard {
    fn new() -> Self {
        Self { scanning: true, set: 2, expect: None }
    }

    fn write(&mut self, b: u8, out: &mut Vec<u8>) {
        if let Some(e) = self.expect.take() {
            match e {
                KbdExpect::SetCode => match b {
                    0 => out.extend([ACK, self.set]),
                    1..=3 => {
                        self.set = b;
                        out.push(ACK)
                    }
                    _ => out.push(0xFE),
                },
                KbdExpect::Leds | KbdExpect::Typematic => out.push(ACK),
            }
            return;
        }
        match b {
            0xFF => {
                *self = Keyboard::new();
                out.extend([ACK, 0xAA]);
            }
            0xF6 => {
                self.scanning = true;
                self.set = 2;
                out.push(ACK);
            }
            0xF5 => {
                self.scanning = false;
                out.push(ACK);
            }
            0xF4 => {
                self.scanning = true;
                out.push(ACK);
            }
            0xF3 => {
                self.expect = Some(KbdExpect::Typematic);
                out.push(ACK);
            }
            0xED => {
                self.expect = Some(KbdExpect::Leds);
                out.push(ACK);
            }
            0xF0 => {
                self.expect = Some(KbdExpect::SetCode);
                out.push(ACK);
            }
            0xF2 => out.extend([ACK, 0xAB, 0x83]),
            0xEE => out.push(0xEE),
            _ => out.push(ACK),
        }
    }

    /// Bytes for a key event given as a set 1 code, in the scancode set the OS selected.
    fn key_bytes(&self, code: u8, extended: bool, pressed: bool) -> Vec<u8> {
        let mut v = Vec::with_capacity(4);
        if extended {
            v.push(0xE0);
        }
        if self.set == 1 {
            v.push(code | if pressed { 0 } else { 0x80 });
        } else {
            let Some(&s2) = SET1_TO_SET2.get(code as usize).filter(|&&x| x != 0) else { return Vec::new() };
            if !pressed {
                v.push(0xF0);
            }
            v.push(s2);
        }
        v
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MouseExpect {
    SampleRate,
    Resolution,
}

struct Mouse {
    streaming: bool,
    scaling21: bool,
    resolution: u8,
    sample_rate: u8,
    expect: Option<MouseExpect>,
    buttons: u8,
}

impl Mouse {
    fn new() -> Self {
        Self { streaming: false, scaling21: false, resolution: 2, sample_rate: 100, expect: None, buttons: 0 }
    }

    fn write(&mut self, b: u8, out: &mut Vec<u8>) {
        if let Some(e) = self.expect.take() {
            match e {
                MouseExpect::SampleRate => self.sample_rate = b,
                MouseExpect::Resolution => self.resolution = b,
            }
            out.push(ACK);
            return;
        }
        match b {
            0xFF => {
                *self = Mouse::new();
                out.extend([ACK, 0xAA, 0x00]);
            }
            0xF6 => {
                let (rate, res) = (100, 2);
                *self = Mouse { sample_rate: rate, resolution: res, ..Mouse::new() };
                out.push(ACK);
            }
            0xF5 => {
                self.streaming = false;
                out.push(ACK);
            }
            0xF4 => {
                self.streaming = true;
                out.push(ACK);
            }
            0xF3 => {
                self.expect = Some(MouseExpect::SampleRate);
                out.push(ACK);
            }
            0xE8 => {
                self.expect = Some(MouseExpect::Resolution);
                out.push(ACK);
            }
            0xF2 => out.extend([ACK, 0x00]),
            0xE6 => {
                self.scaling21 = false;
                out.push(ACK);
            }
            0xE7 => {
                self.scaling21 = true;
                out.push(ACK);
            }
            0xE9 => {
                let flags = (self.streaming as u8) << 5 | (self.scaling21 as u8) << 4 | self.buttons & 7;
                out.extend([ACK, flags, self.resolution, self.sample_rate]);
            }
            0xEB => {
                out.push(ACK);
                out.extend(Self::packet(0, 0, self.buttons));
            }
            _ => out.push(ACK),
        }
    }

    /// A standard 3-byte packet. `dy` is positive **upwards** here (PS/2 convention).
    fn packet(dx: i32, dy: i32, buttons: u8) -> [u8; 3] {
        let b0 = 0x08 | buttons & 7 | ((dx < 0) as u8) << 4 | ((dy < 0) as u8) << 5;
        [b0, dx as i8 as u8, dy as i8 as u8]
    }
}

pub struct I8042 {
    cfg: u8,
    /// Output buffer: (byte, came from the mouse).
    out: Option<(u8, bool)>,
    queue: VecDeque<(u8, bool)>,
    last_read: u8,
    /// Command that expects its argument on the data port.
    pending: Option<u8>,
    last_was_cmd: bool,
    out_port: u8,
    kbd: Keyboard,
    mouse: Mouse,
    /// A translated `F0` break prefix was seen: the next byte is a release.
    xlate_break: bool,
    /// Called with `(gsi, level)`.
    irq: Box<dyn Fn(u32, bool) + Send>,
    on_reset: Box<dyn Fn() + Send>,
    line: [bool; 2],
    /// A new byte just became visible in the output buffer: the line needs a fresh edge.
    fresh: bool,
}

impl I8042 {
    pub fn new(irq: Box<dyn Fn(u32, bool) + Send>, on_reset: Box<dyn Fn() + Send>) -> Self {
        Self {
            cfg: CFG_KBD_INT | CFG_AUX_INT | CFG_SYS | CFG_XLATE,
            out: None,
            queue: VecDeque::new(),
            last_read: 0,
            pending: None,
            last_was_cmd: false,
            out_port: 0x03, // reset line high, A20 enabled
            kbd: Keyboard::new(),
            mouse: Mouse::new(),
            xlate_break: false,
            irq,
            on_reset,
            line: [false; 2],
            fresh: false,
        }
    }

    fn push(&mut self, b: u8, aux: bool) {
        if self.out.is_none() {
            self.out = Some((b, aux));
            self.fresh = true;
        } else if self.queue.len() < QUEUE_LIMIT {
            self.queue.push_back((b, aux));
        }
    }

    /// A byte from the keyboard, passing through the controller's translation.
    fn kbd_byte(&mut self, b: u8) {
        if self.cfg & CFG_XLATE == 0 {
            return self.push(b, false);
        }
        match b {
            0xF0 => self.xlate_break = true,
            0xE0 | 0xE1 => self.push(b, false),
            _ => {
                let v = set2_to_set1(b) | if std::mem::take(&mut self.xlate_break) { 0x80 } else { 0 };
                self.push(v, false)
            }
        }
    }

    fn sync_irq(&mut self) {
        let wants = match self.out {
            Some((_, false)) => [self.cfg & CFG_KBD_INT != 0, false],
            Some((_, true)) => [false, self.cfg & CFG_AUX_INT != 0],
            None => [false, false],
        };
        for (i, gsi) in [KBD_IRQ, MOUSE_IRQ].into_iter().enumerate() {
            if wants[i] {
                if !self.line[i] || self.fresh {
                    (self.irq)(gsi, false);
                    (self.irq)(gsi, true);
                    self.line[i] = true;
                }
            } else if self.line[i] {
                (self.irq)(gsi, false);
                self.line[i] = false;
            }
        }
        self.fresh = false;
    }

    fn status(&self) -> u8 {
        let mut s = ST_UNLOCKED;
        if self.out.is_some() {
            s |= ST_OBF;
        }
        if self.out.is_some_and(|(_, aux)| aux) {
            s |= ST_AUX;
        }
        if self.cfg & CFG_SYS != 0 {
            s |= ST_SYS;
        }
        if self.last_was_cmd {
            s |= ST_CMD;
        }
        s
    }

    pub fn read(&mut self, port: u64) -> u8 {
        if port == STATUS_PORT {
            return self.status();
        }
        if let Some((b, _)) = self.out {
            self.last_read = b;
        }
        self.out = self.queue.pop_front();
        self.fresh = self.out.is_some();
        self.sync_irq();
        self.last_read
    }

    pub fn write(&mut self, port: u64, v: u8) {
        if port == STATUS_PORT {
            self.last_was_cmd = true;
            self.command(v);
        } else {
            self.last_was_cmd = false;
            self.data(v);
        }
        self.sync_irq();
    }

    fn command(&mut self, c: u8) {
        match c {
            0x20 => self.push(self.cfg, false),
            0x60 | 0xD1 | 0xD2 | 0xD3 | 0xD4 => self.pending = Some(c),
            0xA7 => self.cfg |= CFG_AUX_OFF,
            0xA8 => self.cfg &= !CFG_AUX_OFF,
            0xA9 | 0xAB => self.push(0x00, false), // interface tests: passed
            0xAA => {
                self.cfg |= CFG_SYS;
                self.push(0x55, false);
            }
            0xAD => self.cfg |= CFG_KBD_OFF,
            0xAE => self.cfg &= !CFG_KBD_OFF,
            0xC0 => self.push(0x00, false),
            0xD0 => self.push(self.out_port, false),
            0xE0 => self.push(0x00, false),
            // 0xF0..=0xFF pulse output lines low; bit 0 low is the CPU reset line.
            0xF0..=0xFF if c & 1 == 0 => (self.on_reset)(),
            _ => {}
        }
    }

    fn data(&mut self, v: u8) {
        match self.pending.take() {
            Some(0x60) => self.cfg = v,
            Some(0xD1) => {
                self.out_port = v;
                if v & 1 == 0 {
                    (self.on_reset)();
                }
            }
            Some(0xD2) => self.kbd_byte(v),
            Some(0xD3) => self.push(v, true),
            Some(0xD4) => {
                let mut r = Vec::new();
                self.mouse.write(v, &mut r);
                for b in r {
                    self.push(b, true);
                }
            }
            _ => {
                let mut r = Vec::new();
                self.kbd.write(v, &mut r);
                for b in r {
                    self.kbd_byte(b);
                }
            }
        }
    }

    /// Host input: a key given by its set 1 code (`extended` = `E0` prefix).
    pub fn key(&mut self, code: u8, extended: bool, pressed: bool) {
        if !self.kbd.scanning || self.cfg & CFG_KBD_OFF != 0 {
            return;
        }
        for b in self.kbd.key_bytes(code, extended, pressed) {
            self.kbd_byte(b);
        }
        self.sync_irq();
    }

    /// Host input: relative mouse motion (`dy` positive = down) and the button state
    /// (bit 0 left, bit 1 right, bit 2 middle).
    pub fn mouse(&mut self, mut dx: i32, mut dy: i32, buttons: u8) {
        self.mouse.buttons = buttons & 7;
        if !self.mouse.streaming || self.cfg & CFG_AUX_OFF != 0 {
            return;
        }
        loop {
            let (sx, sy) = (dx.clamp(-127, 127), dy.clamp(-127, 127));
            for b in Mouse::packet(sx, -sy, buttons) {
                self.push(b, true);
            }
            dx -= sx;
            dy -= sy;
            if dx == 0 && dy == 0 {
                break;
            }
        }
        self.sync_irq();
    }
}

/// One of the two port ranges (`0x60` and `0x64`) of a shared controller.
pub struct I8042Port {
    dev: Arc<Mutex<I8042>>,
    port: u64,
}

impl Device for I8042Port {
    fn read(&mut self, _offset: u64, data: &mut [u8]) {
        let v = self.dev.lock().unwrap().read(self.port);
        from_u64(v as u64, data);
    }
    fn write(&mut self, _offset: u64, data: &[u8]) {
        self.dev.lock().unwrap().write(self.port, data[0]);
    }
}

/// Host-side handle to inject keyboard and mouse events.
#[derive(Clone)]
pub struct Ps2Input(Arc<Mutex<I8042>>, Option<crate::xhci::UsbKeyboard>);

impl Ps2Input {
    /// Sends the keys to this keyboard too: the firmware reads the PS/2 one, and the guest may only have a driver for
    /// the other.
    pub fn with_keyboard(self, keyboard: crate::xhci::UsbKeyboard) -> Self {
        Self(self.0, Some(keyboard))
    }

    /// A key by its PC/XT (set 1) scancode: `code` is the make code, `extended` adds the `E0` prefix.
    pub fn key(&self, code: u8, extended: bool, pressed: bool) {
        self.0.lock().unwrap().key(code, extended, pressed);
        if let Some(k) = &self.1 {
            k.key(code, extended, pressed);
        }
    }

    /// Relative mouse motion; `dy` positive = down. `buttons`: bit 0 left, 1 right, 2 middle.
    pub fn mouse(&self, dx: i32, dy: i32, buttons: u8) {
        self.0.lock().unwrap().mouse(dx, dy, buttons);
    }
}

/// Builds the controller. Returns the host handle and the devices for ports `0x60` and `0x64`.
pub fn controller(
    irq: Box<dyn Fn(u32, bool) + Send>,
    on_reset: Box<dyn Fn() + Send>,
) -> (Ps2Input, SharedDevice, SharedDevice) {
    let dev = Arc::new(Mutex::new(I8042::new(irq, on_reset)));
    let data: SharedDevice = Arc::new(Mutex::new(I8042Port { dev: dev.clone(), port: DATA_PORT }));
    let status: SharedDevice = Arc::new(Mutex::new(I8042Port { dev: dev.clone(), port: STATUS_PORT }));
    (Ps2Input(dev, None), data, status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    struct Rig {
        c: I8042,
        irq: Arc<Mutex<Vec<(u32, bool)>>>,
        resets: Arc<AtomicU32>,
    }

    fn rig() -> Rig {
        let irq = Arc::new(Mutex::new(Vec::new()));
        let resets = Arc::new(AtomicU32::new(0));
        let (i, r) = (irq.clone(), resets.clone());
        let c = I8042::new(
            Box::new(move |g, l| i.lock().unwrap().push((g, l))),
            Box::new(move || {
                r.fetch_add(1, Ordering::SeqCst);
            }),
        );
        Rig { c, irq, resets }
    }

    fn kbd_cmd(c: &mut I8042, b: u8) {
        c.write(DATA_PORT, b);
    }

    fn drain(c: &mut I8042) -> Vec<u8> {
        let mut v = Vec::new();
        while c.status() & ST_OBF != 0 {
            v.push(c.read(DATA_PORT));
        }
        v
    }

    #[test]
    fn self_test_and_config_byte() {
        let mut r = rig();
        r.c.write(STATUS_PORT, 0xAA);
        assert_eq!(drain(&mut r.c), [0x55]);
        r.c.write(STATUS_PORT, 0x20);
        assert_eq!(drain(&mut r.c), [0x47]);
        r.c.write(STATUS_PORT, 0x60);
        r.c.write(DATA_PORT, 0x44); // no interrupts, translation on
        r.c.write(STATUS_PORT, 0x20);
        assert_eq!(drain(&mut r.c), [0x44]);
        r.c.write(STATUS_PORT, 0xAB);
        assert_eq!(drain(&mut r.c), [0x00]);
    }

    #[test]
    fn keyboard_commands_are_translated_like_hardware() {
        let mut r = rig();
        kbd_cmd(&mut r.c, 0xFF);
        assert_eq!(drain(&mut r.c), [0xFA, 0xAA]);
        kbd_cmd(&mut r.c, 0xF2);
        // The MF2 keyboard id AB 83 shows up as AB 41 with translation on (Linux knows this).
        assert_eq!(drain(&mut r.c), [0xFA, 0xAB, 0x41]);
        kbd_cmd(&mut r.c, 0xED);
        kbd_cmd(&mut r.c, 0x02);
        assert_eq!(drain(&mut r.c), [0xFA, 0xFA]);
        kbd_cmd(&mut r.c, 0xF0);
        kbd_cmd(&mut r.c, 0x00);
        assert_eq!(drain(&mut r.c), [0xFA, 0xFA, 0x02 | 0x00]);
    }

    #[test]
    fn host_keys_arrive_as_set1_when_translated() {
        let mut r = rig();
        r.c.key(0x1E, false, true); // A down
        r.c.key(0x1E, false, false); // A up
        r.c.key(0x48, true, true); // Up arrow down
        r.c.key(0x48, true, false);
        assert_eq!(drain(&mut r.c), [0x1E, 0x9E, 0xE0, 0x48, 0xE0, 0xC8]);
    }

    #[test]
    fn host_keys_arrive_as_set2_without_translation() {
        let mut r = rig();
        r.c.write(STATUS_PORT, 0x60);
        r.c.write(DATA_PORT, 0x05);
        r.c.key(0x1E, false, true);
        r.c.key(0x1E, false, false);
        assert_eq!(drain(&mut r.c), [0x1C, 0xF0, 0x1C]);
    }

    #[test]
    fn keys_in_set1_when_the_os_selects_it() {
        let mut r = rig();
        r.c.write(STATUS_PORT, 0x60);
        r.c.write(DATA_PORT, 0x05);
        kbd_cmd(&mut r.c, 0xF0);
        kbd_cmd(&mut r.c, 0x01);
        drain(&mut r.c);
        r.c.key(0x1E, false, true);
        r.c.key(0x1E, false, false);
        assert_eq!(drain(&mut r.c), [0x1E, 0x9E]);
    }

    #[test]
    fn scanning_off_drops_keys() {
        let mut r = rig();
        kbd_cmd(&mut r.c, 0xF5);
        drain(&mut r.c);
        r.c.key(0x1E, false, true);
        assert!(drain(&mut r.c).is_empty());
        kbd_cmd(&mut r.c, 0xF4);
        drain(&mut r.c);
        r.c.key(0x1E, false, true);
        assert_eq!(drain(&mut r.c), [0x1E]);
    }

    #[test]
    fn irq1_is_an_edge_per_byte_and_follows_the_config_byte() {
        let mut r = rig();
        r.c.key(0x1E, false, true);
        r.c.key(0x1E, false, false);
        // First byte raises the line (low then high = an edge).
        assert_eq!(r.irq.lock().unwrap().as_slice(), &[(1, false), (1, true)]);
        r.irq.lock().unwrap().clear();
        // Reading it loads the second byte: a new edge.
        assert_eq!(r.c.read(DATA_PORT), 0x1E);
        assert_eq!(r.irq.lock().unwrap().as_slice(), &[(1, false), (1, true)]);
        r.irq.lock().unwrap().clear();
        // Reading the last byte drops the line.
        assert_eq!(r.c.read(DATA_PORT), 0x9E);
        assert_eq!(r.irq.lock().unwrap().as_slice(), &[(1, false)]);
        // With keyboard interrupts masked in the config byte nothing is raised.
        r.irq.lock().unwrap().clear();
        r.c.write(STATUS_PORT, 0x60);
        r.c.write(DATA_PORT, 0x44);
        r.c.key(0x1E, false, true);
        assert!(r.irq.lock().unwrap().is_empty());
        assert_eq!(r.c.status() & ST_OBF, ST_OBF);
    }

    #[test]
    fn mouse_enable_and_packets() {
        let mut r = rig();
        let aux = |r: &mut Rig, b: u8| {
            r.c.write(STATUS_PORT, 0xD4);
            r.c.write(DATA_PORT, b);
        };
        aux(&mut r, 0xFF);
        assert_eq!(drain(&mut r.c), [0xFA, 0xAA, 0x00]);
        // Not streaming yet: motion is dropped.
        r.c.mouse(5, 5, 0);
        assert!(drain(&mut r.c).is_empty());
        aux(&mut r, 0xF4);
        assert_eq!(drain(&mut r.c), [0xFA]);
        r.c.mouse(10, 3, 1); // right 10, down 3, left button
        // Down is negative in PS/2 (Y grows upwards).
        assert_eq!(drain(&mut r.c), [0x08 | 1 | 0x20, 10, (-3i8) as u8]);
        assert_eq!(r.c.status() & ST_AUX, 0);
        r.c.mouse(300, 0, 0); // split into 127 + 127 + 46
        assert_eq!(drain(&mut r.c).len(), 9);
    }

    #[test]
    fn mouse_irq_is_12_and_status_flags_aux() {
        let mut r = rig();
        r.c.write(STATUS_PORT, 0xD4);
        r.c.write(DATA_PORT, 0xF2);
        assert!(r.irq.lock().unwrap().contains(&(12, true)));
        assert_eq!(r.c.status() & (ST_OBF | ST_AUX), ST_OBF | ST_AUX);
    }

    #[test]
    fn pulse_reset_line() {
        let mut r = rig();
        r.c.write(STATUS_PORT, 0xFE);
        assert_eq!(r.resets.load(Ordering::SeqCst), 1);
        r.c.write(STATUS_PORT, 0xFF); // bit 0 set: no pulse
        assert_eq!(r.resets.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn translation_table_round_trips() {
        for code in 1..0x60u8 {
            let s2 = SET1_TO_SET2[code as usize];
            if s2 != 0 {
                assert_eq!(set2_to_set1(s2), code, "set 1 {code:#x} -> set 2 {s2:#x}");
            }
        }
    }
}
