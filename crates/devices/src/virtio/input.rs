//! virtio-input (device type 18, virtio 1.2 §5.8) as an absolute-pointer "tablet".
//!
//! The host injects events through [`PointerInput`]; they wait in a bounded queue until the
//! guest has buffers on the eventq, so injection never depends on the guest notifying us.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use super::queue::Queue;
use super::{VIRTIO_F_VERSION_1, VirtioDevice, VirtioHandle, VirtioPci};
use crate::bus::from_u64;
use crate::irq::InterruptSink;
use crate::mem::{GuestMemoryAccess, GuestMemoryExt};

/// Absolute axes span `0..=ABS_MAX`.
pub const ABS_MAX: u32 = 32767;

const CFG_ID_NAME: u8 = 0x01;
const CFG_ID_SERIAL: u8 = 0x02;
const CFG_ID_DEVIDS: u8 = 0x03;
const CFG_PROP_BITS: u8 = 0x10;
const CFG_EV_BITS: u8 = 0x11;
const CFG_ABS_INFO: u8 = 0x12;

const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const EV_REL: u16 = 0x02;
const EV_ABS: u16 = 0x03;
const ABS_X: u16 = 0x00;
const ABS_Y: u16 = 0x01;
const REL_WHEEL: u16 = 0x08;
const BTN_LEFT: u16 = 0x110;
const BTN_RIGHT: u16 = 0x111;
const BTN_MIDDLE: u16 = 0x112;
const BUTTONS: [u16; 3] = [BTN_LEFT, BTN_RIGHT, BTN_MIDDLE];
const BUS_VIRTUAL: u16 = 6;
const NAME: &[u8] = b"SharpnessVM Tablet";

/// Events kept while the guest has no free buffers; motion is coalesced, so this only
/// fills up if the guest stops consuming for a long time.
const MAX_PENDING: usize = 1024;
/// Not even clicks wait beyond this: the guest has not read its events for thousands of them.
const MAX_CLICKS: usize = 8 * MAX_PENDING;

type Event = [u8; 8];

fn event(ty: u16, code: u16, value: i32) -> Event {
    let mut e = [0u8; 8];
    e[0..2].copy_from_slice(&ty.to_le_bytes());
    e[2..4].copy_from_slice(&code.to_le_bytes());
    e[4..8].copy_from_slice(&value.to_le_bytes());
    e
}

#[derive(Default)]
struct State {
    pending: VecDeque<Event>,
    x: i32,
    y: i32,
    buttons: u8,
}

impl State {
    fn push_group(&mut self, group: &[Event]) {
        // Never drop button/wheel events (a lost release leaves a button stuck); motion can go.
        let motion_only = group.len() == 3 && group[0][0] == EV_ABS as u8;
        if self.pending.len() + group.len() > if motion_only { MAX_PENDING } else { MAX_CLICKS } {
            return;
        }
        self.pending.extend(group.iter().copied());
    }
}

/// Host side of the guest's absolute pointer, a virtio or a USB tablet. Cheap to clone; usable from any thread.
#[derive(Clone)]
pub struct PointerInput(Tablet);

#[derive(Clone)]
enum Tablet {
    Virtio(VirtioTablet),
    Usb(crate::xhci::UsbTablet),
}

impl From<crate::xhci::UsbTablet> for PointerInput {
    fn from(t: crate::xhci::UsbTablet) -> Self {
        Self(Tablet::Usb(t))
    }
}

impl PointerInput {
    /// Moves the pointer. `x`/`y` are in `0..=ABS_MAX` (clamped).
    pub fn abs(&self, x: u32, y: u32) {
        match &self.0 {
            Tablet::Virtio(t) => t.abs(x, y),
            Tablet::Usb(t) => t.abs(x, y),
        }
    }

    /// Sets the button state: bit 0 left, 1 right, 2 middle. Only changes are sent.
    pub fn buttons(&self, mask: u8) {
        match &self.0 {
            Tablet::Virtio(t) => t.buttons(mask),
            Tablet::Usb(t) => t.buttons(mask),
        }
    }

    /// Scroll wheel notches; positive = away from the user (up).
    pub fn wheel(&self, delta: i32) {
        match &self.0 {
            Tablet::Virtio(t) => t.wheel(delta),
            Tablet::Usb(t) => t.wheel(delta),
        }
    }

    /// Events the guest has not taken yet (tests, diagnostics).
    pub fn pending(&self) -> usize {
        match &self.0 {
            Tablet::Virtio(t) => t.pending(),
            Tablet::Usb(t) => t.pending(),
        }
    }
}

#[derive(Clone)]
struct VirtioTablet {
    state: Arc<Mutex<State>>,
    handle: VirtioHandle<VirtioInput>,
}

impl VirtioTablet {
    fn abs(&self, x: u32, y: u32) {
        let (x, y) = (x.min(ABS_MAX) as i32, y.min(ABS_MAX) as i32);
        {
            let mut s = self.state.lock().unwrap();
            if (s.x, s.y) == (x, y) {
                return;
            }
            (s.x, s.y) = (x, y);
            // The previous motion is still waiting for the guest: replace it instead of queueing more.
            let n = s.pending.len();
            let tail_is_motion = n >= 3
                && s.pending[n - 3][..4] == event(EV_ABS, ABS_X, 0)[..4]
                && s.pending[n - 2][..4] == event(EV_ABS, ABS_Y, 0)[..4]
                && s.pending[n - 1] == event(EV_SYN, 0, 0);
            if tail_is_motion {
                s.pending.truncate(n - 3);
            }
            s.push_group(&[event(EV_ABS, ABS_X, x), event(EV_ABS, ABS_Y, y), event(EV_SYN, 0, 0)]);
        }
        self.handle.notify(0);
    }

    fn buttons(&self, mask: u8) {
        {
            let mut s = self.state.lock().unwrap();
            let changed = s.buttons ^ mask;
            if changed == 0 {
                return;
            }
            for (i, code) in BUTTONS.iter().enumerate() {
                if changed & (1 << i) != 0 {
                    let down = (mask >> i) & 1 != 0;
                    s.push_group(&[event(EV_KEY, *code, down as i32), event(EV_SYN, 0, 0)]);
                }
            }
            s.buttons = mask & 7;
        }
        self.handle.notify(0);
    }

    fn wheel(&self, delta: i32) {
        if delta == 0 {
            return;
        }
        self.state.lock().unwrap().push_group(&[event(EV_REL, REL_WHEEL, delta), event(EV_SYN, 0, 0)]);
        self.handle.notify(0);
    }

    fn pending(&self) -> usize {
        self.state.lock().unwrap().pending.len()
    }
}

pub struct VirtioInput {
    state: Arc<Mutex<State>>,
    select: u8,
    subsel: u8,
}

/// Builds the tablet and its PCI function (`1af4:1052`). Put the function on the PCI bus and keep the handle.
pub fn tablet(
    mem: Arc<dyn GuestMemoryAccess>,
    irq: Arc<dyn InterruptSink>,
) -> (VirtioHandle<VirtioInput>, PointerInput) {
    let state = Arc::new(Mutex::new(State::default()));
    let dev = VirtioInput { state: state.clone(), select: 0, subsel: 0 };
    let handle = VirtioHandle::new(VirtioPci::new(dev, mem, irq));
    (handle.clone(), PointerInput(Tablet::Virtio(VirtioTablet { state, handle })))
}

fn bitmap(bits: &[u16]) -> Vec<u8> {
    let Some(&max) = bits.iter().max() else { return Vec::new() };
    let mut v = vec![0u8; max as usize / 8 + 1];
    for &b in bits {
        v[b as usize / 8] |= 1 << (b % 8);
    }
    v
}

impl VirtioInput {
    /// Payload of the config union for the current select/subsel.
    fn payload(&self) -> Vec<u8> {
        match (self.select, self.subsel) {
            (CFG_ID_NAME, _) => NAME.to_vec(),
            (CFG_ID_SERIAL, _) => Vec::new(),
            (CFG_ID_DEVIDS, _) => {
                let mut v = Vec::new();
                for x in [BUS_VIRTUAL, 0x1AF4, 0x0001, 0x0001] {
                    v.extend(x.to_le_bytes());
                }
                v
            }
            (CFG_PROP_BITS, _) => Vec::new(),
            (CFG_EV_BITS, s) if s as u16 == EV_KEY => bitmap(&BUTTONS),
            (CFG_EV_BITS, s) if s as u16 == EV_REL => bitmap(&[REL_WHEEL]),
            (CFG_EV_BITS, s) if s as u16 == EV_ABS => bitmap(&[ABS_X, ABS_Y]),
            (CFG_ABS_INFO, s) if s as u16 == ABS_X || s as u16 == ABS_Y => {
                // struct virtio_input_absinfo: min, max, fuzz, flat, res
                let mut v = Vec::new();
                for x in [0u32, ABS_MAX, 0, 0, 0] {
                    v.extend(x.to_le_bytes());
                }
                v
            }
            _ => Vec::new(),
        }
    }

    fn eventq(&mut self, q: &mut Queue, mem: &dyn GuestMemoryAccess) -> bool {
        let mut changed = false;
        loop {
            if self.state.lock().unwrap().pending.is_empty() {
                break;
            }
            let chain = match q.pop(mem) {
                Ok(Some(c)) => c,
                _ => break,
            };
            let delivered = match chain.descs.first() {
                Some(d) if d.write && d.len >= 8 => {
                    let e = self.state.lock().unwrap().pending.front().copied();
                    match e {
                        Some(e) if mem.write_bytes(d.addr, &e).is_ok() => {
                            self.state.lock().unwrap().pending.pop_front();
                            true
                        }
                        _ => false,
                    }
                }
                _ => false,
            };
            if q.push_used(mem, chain.head, if delivered { 8 } else { 0 }).is_err() {
                break;
            }
            changed = true;
        }
        changed
    }

    /// The status queue carries LED updates, which a pointer ignores.
    fn statusq(q: &mut Queue, mem: &dyn GuestMemoryAccess) -> bool {
        let mut changed = false;
        while let Ok(Some(chain)) = q.pop(mem) {
            if q.push_used(mem, chain.head, 0).is_err() {
                break;
            }
            changed = true;
        }
        changed
    }
}

impl VirtioDevice for VirtioInput {
    fn device_type(&self) -> u16 {
        18
    }

    fn features(&self) -> u64 {
        VIRTIO_F_VERSION_1
    }

    fn queue_count(&self) -> usize {
        2
    }

    fn queue_max_size(&self) -> u16 {
        64
    }

    fn read_config(&self, offset: u64, data: &mut [u8]) {
        // struct virtio_input_config: select, subsel, size, reserved[5], union (128 bytes)
        let payload = self.payload();
        let mut cfg = [0u8; 136];
        cfg[0] = self.select;
        cfg[1] = self.subsel;
        cfg[2] = payload.len() as u8;
        cfg[8..8 + payload.len()].copy_from_slice(&payload);
        let mut v = [0u8; 8];
        for (i, b) in v.iter_mut().enumerate().take(data.len()) {
            *b = cfg.get(offset as usize + i).copied().unwrap_or(0);
        }
        from_u64(u64::from_le_bytes(v), data);
    }

    fn write_config(&mut self, offset: u64, data: &[u8]) {
        for (i, &b) in data.iter().enumerate() {
            match offset as usize + i {
                0 => self.select = b,
                1 => self.subsel = b,
                _ => {}
            }
        }
    }

    fn process_queue(&mut self, index: usize, queue: &mut Queue, mem: &dyn GuestMemoryAccess) -> bool {
        match index {
            0 => self.eventq(queue, mem),
            1 => Self::statusq(queue, mem),
            _ => false,
        }
    }

    fn reset(&mut self) {
        // The driver starts over: events from before are stale, and it sees no buttons held.
        let mut s = self.state.lock().unwrap();
        s.pending.clear();
        s.buttons = 0;
        s.x = -1;
        s.y = -1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::irq::InterruptSink;
    use crate::mem::TestMemory;
    use crate::virtio::queue::DESC_F_WRITE;

    struct NoIrq;
    impl InterruptSink for NoIrq {
        fn msi(&self, _a: u64, _d: u32) {}
        fn set_gsi(&self, _g: u32, _l: bool) {}
    }

    fn cfg_read(dev: &mut VirtioInput, select: u8, subsel: u8) -> Vec<u8> {
        dev.write_config(0, &[select, subsel]);
        let mut size = [0u8; 1];
        dev.read_config(2, &mut size);
        let mut out = vec![0u8; size[0] as usize];
        for (i, b) in out.iter_mut().enumerate() {
            let mut one = [0u8; 1];
            dev.read_config(8 + i as u64, &mut one);
            *b = one[0];
        }
        out
    }

    fn device() -> VirtioInput {
        VirtioInput { state: Arc::new(Mutex::new(State::default())), select: 0, subsel: 0 }
    }

    #[test]
    fn config_space() {
        let mut d = device();
        assert_eq!(cfg_read(&mut d, CFG_ID_NAME, 0), NAME);
        assert_eq!(cfg_read(&mut d, CFG_ID_DEVIDS, 0).len(), 8);
        // BTN_LEFT/RIGHT/MIDDLE = bits 272..274 → 35 bytes, byte 34 = 0b111
        let keys = cfg_read(&mut d, CFG_EV_BITS, EV_KEY as u8);
        assert_eq!((keys.len(), keys[34]), (35, 0b111));
        assert_eq!(cfg_read(&mut d, CFG_EV_BITS, EV_ABS as u8), vec![0b11]);
        assert_eq!(cfg_read(&mut d, CFG_EV_BITS, EV_REL as u8), vec![0, 1]);
        assert!(cfg_read(&mut d, CFG_EV_BITS, 0x15).is_empty());
        let info = cfg_read(&mut d, CFG_ABS_INFO, ABS_Y as u8);
        assert_eq!(u32::from_le_bytes(info[4..8].try_into().unwrap()), ABS_MAX);
        assert!(cfg_read(&mut d, CFG_ABS_INFO, 2).is_empty());
    }

    fn rig(buffers: u16) -> (TestMemory, Queue) {
        let mem = TestMemory::new(0x10000);
        let mut q = Queue::new(8);
        q.desc_table = 0x1000;
        q.avail_ring = 0x2000;
        q.used_ring = 0x3000;
        q.ready = true;
        for i in 0..buffers {
            let b = 0x1000 + i as u64 * 16;
            mem.write_bytes(b, &(0x4000 + i as u64 * 8).to_le_bytes()).unwrap();
            mem.write_u32(b + 8, 8).unwrap();
            mem.write_u16(b + 12, DESC_F_WRITE).unwrap();
            mem.write_u16(0x2004 + i as u64 * 2, i).unwrap();
        }
        mem.write_u16(0x2002, buffers).unwrap();
        (mem, q)
    }

    #[test]
    fn events_wait_for_buffers_and_coalesce_motion() {
        let mut d = device();
        let (mem, mut q) = rig(3);
        {
            let mut s = d.state.lock().unwrap();
            s.push_group(&[event(EV_ABS, ABS_X, 5), event(EV_ABS, ABS_Y, 6), event(EV_SYN, 0, 0)]);
            s.push_group(&[event(EV_KEY, BTN_LEFT, 1), event(EV_SYN, 0, 0)]);
        }
        // 5 events queued, 3 buffers: three delivered, two wait.
        assert!(d.eventq(&mut q, &mem));
        assert_eq!(mem.read_u16(0x3002).unwrap(), 3);
        let mut e = [0u8; 8];
        mem.read_bytes(0x4000, &mut e).unwrap();
        assert_eq!(e, event(EV_ABS, ABS_X, 5));
        assert_eq!(d.state.lock().unwrap().pending.len(), 2);
    }

    #[test]
    fn statusq_is_drained() {
        let (mem, mut q) = rig(2);
        assert!(VirtioInput::statusq(&mut q, &mem));
        assert_eq!(mem.read_u16(0x3002).unwrap(), 2);
    }

    #[test]
    fn clicks_nobody_reads_do_not_pile_up() {
        let (_f, p) = tablet(Arc::new(TestMemory::new(0x1000)), Arc::new(NoIrq));
        for i in 0..100_000 {
            p.buttons(i as u8 & 1);
            p.wheel(1);
        }
        assert!(p.pending() <= MAX_CLICKS);
    }

    #[test]
    fn host_side_events() {
        let mem: Arc<dyn GuestMemoryAccess> = Arc::new(TestMemory::new(0x1000));
        let (_f, p) = tablet(mem, Arc::new(NoIrq));
        p.abs(100, 200);
        p.abs(300, 400); // replaces the first (still undelivered)
        assert_eq!(p.pending(), 3);
        p.abs(300, 400); // unchanged: nothing
        assert_eq!(p.pending(), 3);
        p.buttons(0b101);
        assert_eq!(p.pending(), 3 + 4);
        p.buttons(0b101);
        p.wheel(-1);
        assert_eq!(p.pending(), 3 + 4 + 2);
        for _ in 0..5000 {
            p.abs(1, 1);
            p.abs(2, 2);
        }
        assert!(p.pending() <= MAX_PENDING + 3);
    }
}
