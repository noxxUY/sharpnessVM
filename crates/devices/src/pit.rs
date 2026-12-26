//! Intel 8254 PIT (ports 0x40–0x43) plus the gate/output bits of port 0x61.
//!
//! Linux uses channel 2 (gated by port 0x61) to calibrate the TSC and channel 0 (IRQ 0,
//! routed to GSI 2) as an early clock event. Counters are computed from host time on read;
//! a timer thread ([`Pit::next_irq_deadline`]) raises channel 0's interrupt.

use std::time::{Duration, Instant};

use crate::Device;

pub const PIT_HZ: u64 = 1_193_182;
/// Shortest time between interrupts, about 100 µs. A counter of 1 asks for a million per second, which would keep a
/// host thread busy for nothing.
const MIN_IRQ_TICKS: u64 = 120;

#[derive(Clone, Copy, Default)]
struct Channel {
    mode: u8,
    /// 1 = LSB, 2 = MSB, 3 = LSB then MSB.
    access: u8,
    reload: u16,
    /// When the counter was (re)loaded; None until programmed.
    start: Option<Instant>,
    latched: Option<u16>,
    read_hi: bool,
    write_hi: bool,
    write_lsb: u8,
    status_latched: Option<u8>,
    /// Gate input (only channel 2's is controllable, via port 0x61).
    gate: bool,
}

impl Channel {
    fn period(&self) -> u64 {
        if self.reload == 0 { 0x10000 } else { self.reload as u64 }
    }

    /// Ticks between interrupts: the period, or several of them if it is too short.
    fn irq_period(&self) -> u64 {
        let p = self.period();
        if self.mode == 0 { p } else { p * MIN_IRQ_TICKS.div_ceil(p) }
    }

    fn elapsed_ticks(&self, now: Instant) -> Option<u64> {
        let start = self.start?;
        Some((now.saturating_duration_since(start).as_nanos() * PIT_HZ as u128 / 1_000_000_000) as u64)
    }

    fn count(&self, now: Instant) -> u16 {
        let Some(t) = self.elapsed_ticks(now) else { return self.reload };
        let p = self.period();
        match self.mode {
            0 | 1 => p.saturating_sub(t) as u16, // counts down once, then wraps (ignored)
            3 => {
                // Square wave decrements by 2 each tick.
                let r = (t * 2) % p;
                (p - r) as u16
            }
            _ => (p - t % p) as u16,
        }
    }

    fn output(&self, now: Instant) -> bool {
        let Some(t) = self.elapsed_ticks(now) else { return false };
        let p = self.period();
        match self.mode {
            0 => t >= p,
            2 => t % p != p - 1,
            3 => t % p < p.div_ceil(2),
            _ => true,
        }
    }
}

pub struct Pit {
    ch: [Channel; 3],
    speaker: bool,
    changed: std::sync::Arc<std::sync::Condvar>,
    /// Last channel-0 period index for which an interrupt was raised.
    irq_fired: u64,
}

impl Default for Pit {
    fn default() -> Self {
        let mut ch = [Channel::default(); 3];
        ch[0].gate = true;
        ch[1].gate = true;
        Self { ch, speaker: false, changed: std::sync::Arc::new(std::sync::Condvar::new()), irq_fired: 0 }
    }
}

impl Pit {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn changed(&self) -> std::sync::Arc<std::sync::Condvar> {
        self.changed.clone()
    }

    fn load(&mut self, i: usize, value: u16) {
        let c = &mut self.ch[i];
        c.reload = value;
        c.start = if c.gate || i != 2 { Some(Instant::now()) } else { None };
        if i == 0 {
            self.irq_fired = 0;
            self.changed.notify_all();
        }
    }

    fn control(&mut self, v: u8) {
        let sel = (v >> 6) as usize;
        if sel == 3 {
            // Read-back command.
            let now = Instant::now();
            for i in 0..3 {
                if v & (2 << i) == 0 {
                    continue;
                }
                let c = &mut self.ch[i];
                if v & 0x20 == 0 {
                    c.latched = Some(c.count(now));
                    c.read_hi = false;
                }
                if v & 0x10 == 0 {
                    c.status_latched = Some((c.output(now) as u8) << 7 | c.access << 4 | c.mode << 1);
                }
            }
            if v & 0x02 != 0 {
                self.changed.notify_all();
            }
            return;
        }
        let access = (v >> 4) & 3;
        let c = &mut self.ch[sel];
        if access == 0 {
            c.latched = Some(c.count(Instant::now()));
            c.read_hi = false;
            if sel == 0 {
                self.changed.notify_all();
            }
            return;
        }
        c.access = access;
        c.mode = match (v >> 1) & 7 {
            6 => 2,
            7 => 3,
            m => m,
        };
        c.read_hi = false;
        c.write_hi = false;
        c.start = None;
        if sel == 0 {
            self.changed.notify_all();
        }
    }

    fn read_counter(&mut self, i: usize) -> u8 {
        let now = Instant::now();
        let c = &mut self.ch[i];
        if let Some(s) = c.status_latched.take() {
            return s;
        }
        let value = c.latched.unwrap_or_else(|| c.count(now));
        let byte = match c.access {
            1 => value as u8,
            2 => (value >> 8) as u8,
            _ => {
                let b = if c.read_hi { (value >> 8) as u8 } else { value as u8 };
                c.read_hi = !c.read_hi;
                if c.read_hi {
                    return b;
                }
                b
            }
        };
        c.latched = None;
        byte
    }

    fn write_counter(&mut self, i: usize, v: u8) {
        let c = &mut self.ch[i];
        match c.access {
            1 => {
                let value = (c.reload & 0xFF00) | v as u16;
                self.load(i, value);
            }
            2 => {
                let value = (c.reload & 0x00FF) | (v as u16) << 8;
                self.load(i, value);
            }
            _ => {
                if c.write_hi {
                    c.write_hi = false;
                    let value = (v as u16) << 8 | c.write_lsb as u16;
                    self.load(i, value);
                } else {
                    c.write_lsb = v;
                    c.write_hi = true;
                }
            }
        }
    }

    /// When channel 0 should next raise IRQ 0, or None if it is not running.
    pub fn next_irq_deadline(&self) -> Option<Instant> {
        let c = &self.ch[0];
        let start = c.start?;
        let nanos = c.irq_period() * 1_000_000_000 / PIT_HZ;
        let period = Duration::from_nanos(nanos);
        match c.mode {
            0 if self.irq_fired == 0 => Some(start + period),
            2 | 3 => Some(start + Duration::from_nanos(nanos * (self.irq_fired + 1))),
            _ => None,
        }
    }

    /// Call when the deadline passed; returns true if IRQ 0 should be pulsed.
    pub fn tick(&mut self, now: Instant) -> bool {
        match self.next_irq_deadline() {
            Some(d) if now >= d => {
                // Coalesce missed periods (the guest only needs to see time advance).
                let c = &self.ch[0];
                let elapsed = c.elapsed_ticks(now).unwrap_or(0) / c.irq_period();
                self.irq_fired = if c.mode == 0 { 1 } else { elapsed.max(self.irq_fired + 1) };
                true
            }
            _ => false,
        }
    }
}

impl Device for Pit {
    fn read(&mut self, offset: u64, data: &mut [u8]) {
        data.fill(0);
        data[0] = match offset {
            0..=2 => self.read_counter(offset as usize),
            _ => 0,
        };
    }

    fn write(&mut self, offset: u64, data: &[u8]) {
        match offset {
            0..=2 => self.write_counter(offset as usize, data[0]),
            3 => self.control(data[0]),
            _ => {}
        }
    }
}

/// Port 0x61 ("NMI status and control"): bit 0 gate 2, bit 1 speaker, bit 4 refresh toggle, bit 5 OUT2.
pub struct PortB(pub std::sync::Arc<std::sync::Mutex<Pit>>);

impl Device for PortB {
    fn read(&mut self, _offset: u64, data: &mut [u8]) {
        let pit = self.0.lock().unwrap();
        let now = Instant::now();
        let refresh = (now.elapsed().as_nanos() / 15_000) as u8 & 1; // toggles ~every 15 µs
        let out2 = pit.ch[2].output(now) as u8;
        data.fill(0);
        data[0] = pit.ch[2].gate as u8 | (pit.speaker as u8) << 1 | refresh << 4 | out2 << 5;
    }

    fn write(&mut self, _offset: u64, data: &[u8]) {
        let mut pit = self.0.lock().unwrap();
        let gate = data[0] & 1 != 0;
        pit.speaker = data[0] & 2 != 0;
        let c = &mut pit.ch[2];
        if gate && !c.gate {
            // Rising gate edge (re)starts the count in modes 0/1/2/3... close enough for calibration.
            c.start = Some(Instant::now());
        }
        c.gate = gate;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode0_counts_down_and_sets_out2() {
        let pit = std::sync::Arc::new(std::sync::Mutex::new(Pit::new()));
        let mut b = PortB(pit.clone());
        b.write(0, &[0]);
        {
            let mut p = pit.lock().unwrap();
            p.write(3, &[0b1011_0000]); // ch2, lo/hi, mode 0
            p.write(2, &[0xFF]);
            p.write(2, &[0xFF]);
        }
        b.write(0, &[1]); // gate on
        let mut v = [0u8];
        b.read(0, &mut v);
        assert_eq!(v[0] & 0x20, 0, "OUT2 low right after start");
        std::thread::sleep(Duration::from_millis(60)); // 0xFFFF ticks ≈ 55 ms
        b.read(0, &mut v);
        assert_eq!(v[0] & 0x20, 0x20, "OUT2 high after terminal count");
    }

    #[test]
    fn channel0_periodic_deadlines() {
        let mut p = Pit::new();
        p.write(3, &[0b0011_0100]); // ch0, lo/hi, mode 2
        p.write(0, &[0x9C]);
        p.write(0, &[0x2E]); // 11932 → 100 Hz
        let d = p.next_irq_deadline().unwrap();
        assert!(!p.tick(d - Duration::from_millis(1)));
        assert!(p.tick(d));
        assert!(p.next_irq_deadline().unwrap() > d);
    }

    #[test]
    fn a_tiny_period_does_not_flood_the_host() {
        for (count, mode) in [(1u16, 2u8), (1, 3), (2, 2), (7, 2), (119, 3)] {
            let mut p = Pit::new();
            p.write(3, &[0b0011_0000 | mode << 1]);
            p.write(0, &[count as u8]);
            p.write(0, &[0]);
            let start = p.next_irq_deadline().unwrap();
            let mut fired = 0;
            while p.next_irq_deadline().unwrap() < start + Duration::from_millis(100) {
                assert!(p.tick(p.next_irq_deadline().unwrap()));
                fired += 1;
            }
            assert!((400..=1001).contains(&fired), "{fired} interrupts in 100 ms with a count of {count}");
        }
    }

    #[test]
    fn programming_channel0_wakes_waiting_timer() {
        use std::sync::{Arc, Barrier, Mutex};

        let pit = Arc::new(Mutex::new(Pit::new()));
        let changed = pit.lock().unwrap().changed();
        pit.lock().unwrap().write(3, &[0b0011_0100]); // ch0, lo/hi, mode 2
        let ready = Arc::new(Barrier::new(2));
        let thread_pit = pit.clone();
        let thread_changed = changed.clone();
        let thread_ready = ready.clone();
        let timer = std::thread::spawn(move || {
            let p = thread_pit.lock().unwrap();
            thread_ready.wait();
            let (p, timeout) = thread_changed.wait_timeout(p, Duration::from_secs(1)).unwrap();
            (!timeout.timed_out(), p.next_irq_deadline().is_some())
        });
        ready.wait();
        let mut p = pit.lock().unwrap();
        p.write(0, &[0x9C]);
        p.write(0, &[0x2E]);
        drop(p);
        assert_eq!(timer.join().unwrap(), (true, true));
    }
}
