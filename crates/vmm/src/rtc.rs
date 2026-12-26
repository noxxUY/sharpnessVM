//! The clock chip with its periodic interrupt (IRQ 8). Windows takes its timer from there when it has neither those of
//! Hyper-V nor an HPET, which is the case of the analysis profile. Ordinary machines have the plain [`Cmos`].

use std::sync::{Arc, Condvar};
use std::time::{Duration, Instant};

use devices::Device;
use devices::cmos::Cmos;

/// Interrupts the guest is owed at most. After a pause or a stall it does not get all of the lost ones at once.
const MAX_BEHIND: u64 = 32;

const B_PERIODIC: u8 = 0x40;
const C_IRQ: u8 = 0x80;
const C_PERIODIC: u8 = 0x40;
const C_UPDATED: u8 = 0x10;

pub(crate) struct Rtc {
    cmos: Cmos,
    index: u8,
    a: u8,
    b: u8,
    start: Instant,
    /// Periods already told to the guest.
    seen: u64,
    /// When register C was last read, in seconds since `start`.
    second: u64,
    /// The interrupt is on until the guest reads register C.
    raised: bool,
    changed: Arc<Condvar>,
}

impl Rtc {
    pub fn new(cmos: Cmos) -> Self {
        Self { cmos, index: 0, a: 0x26, b: 0x02, start: Instant::now(), seen: 0, second: 0, raised: false, changed: Arc::default() }
    }

    pub fn changed(&self) -> Arc<Condvar> {
        self.changed.clone()
    }

    /// In ticks of the 32.768 kHz crystal.
    fn period(&self) -> Option<u64> {
        match self.a & 0x0F {
            0 => None,
            rate @ 1..=2 => Some(1 << (rate + 6)),
            rate => Some(1 << (rate - 1)),
        }
    }

    fn periods(&self, now: Instant) -> u64 {
        let ticks = now.saturating_duration_since(self.start).as_nanos() * 32_768 / 1_000_000_000;
        self.period().map_or(0, |p| ticks as u64 / p)
    }

    pub fn next_irq_deadline(&self) -> Option<Instant> {
        if self.raised || self.b & B_PERIODIC == 0 {
            return None;
        }
        let ticks = u128::from((self.seen + 1) * self.period()?);
        Some(self.start + Duration::from_nanos((ticks * 1_000_000_000).div_ceil(32_768) as u64))
    }

    /// Returns true if IRQ 8 should be pulsed.
    pub fn tick(&mut self, now: Instant) -> bool {
        if self.next_irq_deadline().is_none_or(|d| now < d) {
            return false;
        }
        self.seen = (self.seen + 1).max(self.periods(now).saturating_sub(MAX_BEHIND));
        self.raised = true;
        true
    }

    fn read_c(&mut self, now: Instant) -> u8 {
        let mut c = 0;
        if self.raised {
            c = C_IRQ | C_PERIODIC;
        } else if self.b & B_PERIODIC == 0 && self.periods(now) > self.seen {
            c = C_PERIODIC;
            self.seen = self.periods(now);
        }
        let second = now.saturating_duration_since(self.start).as_secs();
        if second != self.second {
            self.second = second;
            c |= C_UPDATED;
        }
        self.raised = false;
        self.changed.notify_all();
        c
    }

    fn write_control(&mut self, value: u8, now: Instant) {
        let (rate, on) = (self.a & 0x0F, self.b & B_PERIODIC);
        match self.index {
            0x0A => self.a = value,
            _ => self.b = value,
        }
        if (self.a & 0x0F, self.b & B_PERIODIC) != (rate, on) {
            self.seen = self.periods(now);
            self.changed.notify_all();
        }
    }
}

impl Device for Rtc {
    fn read(&mut self, offset: u64, data: &mut [u8]) {
        self.cmos.read(offset, data);
        if offset == 1 && self.index == 0x0C {
            data[0] = self.read_c(Instant::now());
        }
    }

    fn write(&mut self, offset: u64, data: &[u8]) {
        self.cmos.write(offset, data);
        if offset == 0 {
            self.index = data[0] & 0x7F;
        } else if matches!(self.index, 0x0A | 0x0B) {
            self.write_control(data[0], Instant::now());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(r: &mut Rtc, index: u8, value: u8) {
        r.write(0, &[index]);
        r.write(1, &[value]);
    }

    fn get(r: &mut Rtc, index: u8) -> u8 {
        let mut d = [0];
        r.write(0, &[index]);
        r.read(1, &mut d);
        d[0]
    }

    #[test]
    fn periodic_interrupt() {
        let mut r = Rtc::new(Cmos::new(0));
        assert_eq!(r.next_irq_deadline(), None);
        set(&mut r, 0x0A, 0x2A); // 64 Hz
        set(&mut r, 0x0B, 0x42);
        assert_eq!((get(&mut r, 0x0A), get(&mut r, 0x0B)), (0x2A, 0x42));
        let first = r.next_irq_deadline().unwrap();
        assert!(!r.tick(first - Duration::from_millis(1)));
        assert!(r.tick(first));
        assert!(!r.tick(first + Duration::from_secs(1)), "one interrupt until the guest reads register C");
        assert_eq!(get(&mut r, 0x0C) & 0xC0, 0xC0);
        assert_eq!(get(&mut r, 0x0C) & 0xC0, 0);
        assert_eq!((r.next_irq_deadline().unwrap() - first).as_micros(), 15_625);
        set(&mut r, 0x0B, 0x02);
        assert_eq!(r.next_irq_deadline(), None);
    }

    #[test]
    fn late_interrupts_are_made_up_for_but_not_after_a_pause() {
        let mut r = Rtc::new(Cmos::new(0));
        set(&mut r, 0x0B, 0x42); // 1024 Hz
        let count = |r: &mut Rtc, now| std::iter::from_fn(|| r.tick(now).then(|| r.read_c(now))).count() as u64;
        let first = r.next_irq_deadline().unwrap();
        assert_eq!(count(&mut r, first + Duration::from_millis(10)), 11);
        assert_eq!(count(&mut r, first + Duration::from_secs(60)), MAX_BEHIND + 1);
    }

    #[test]
    fn rates() {
        let mut r = Rtc::new(Cmos::new(0));
        for (rate, hz) in [(1, 256), (2, 128), (3, 8192), (6, 1024), (15, 2)] {
            r.a = 0x20 | rate;
            assert_eq!(r.period(), Some(32_768 / hz));
        }
        r.a = 0x20;
        assert_eq!(r.period(), None);
    }
}
