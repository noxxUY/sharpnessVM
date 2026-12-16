//! Time source: the ACPI PM timer (24-bit, 3.579545 MHz) at port 0x608, plus CMOS RTC.
use crate::port::*;

const PM_TMR: u16 = 0x608;
const HZ: u64 = 3_579_545;

static LAST: Global<(u32, u64)> = Global::new((0, 0)); // (last raw, accumulated ticks)

/// Monotonic microseconds since first call. Must be polled at least every ~4 s.
pub fn now_us() -> u64 {
    let raw = inl(PM_TMR) & 0x00FF_FFFF;
    let st = LAST.get();
    let delta = raw.wrapping_sub(st.0) & 0x00FF_FFFF;
    st.0 = raw;
    st.1 += delta as u64;
    st.1 * 1_000_000 / HZ
}

/// Busy-wait for `us` microseconds.
pub fn stall_us(us: u64) {
    let end = now_us() + us;
    while now_us() < end {
        core::hint::spin_loop();
    }
}

fn cmos(idx: u8) -> u8 {
    outb(0x70, idx);
    inb(0x71)
}
fn bcd(v: u8) -> u8 {
    (v & 0x0F) + (v >> 4) * 10
}

#[derive(Clone, Copy, Debug)]
pub struct DateTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

pub fn rtc_now() -> DateTime {
    // Wait for any update-in-progress to finish.
    for _ in 0..10_000 {
        if cmos(0x0A) & 0x80 == 0 {
            break;
        }
    }
    let b = cmos(0x0B);
    let conv = |v: u8| if b & 4 != 0 { v } else { bcd(v) };
    let mut hour = cmos(4);
    let pm = hour & 0x80 != 0;
    hour = conv(hour & 0x7F);
    if b & 2 == 0 && pm {
        hour = (hour % 12) + 12;
    }
    let century = match conv(cmos(0x32)) {
        0 => 20,
        c => c as u16,
    };
    DateTime {
        year: century * 100 + conv(cmos(9)) as u16,
        month: conv(cmos(8)).max(1),
        day: conv(cmos(7)).max(1),
        hour,
        minute: conv(cmos(2)),
        second: conv(cmos(0)),
    }
}
