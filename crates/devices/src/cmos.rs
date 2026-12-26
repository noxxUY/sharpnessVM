//! MC146818 CMOS/RTC at ports 0x70/0x71, and a second bank of plain memory at 0x72/0x73. Time is the host's UTC, or a fixed distance from it, in BCD, 24-hour mode.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::Device;

pub struct Cmos {
    index: u8,
    ram: [u8; 128],
    high_index: u8,
    high_ram: [u8; 128],
    offset: i64,
}

impl Cmos {
    /// `offset`: seconds the clock is ahead of UTC.
    pub fn new(offset: i64) -> Self {
        let mut c = Self { index: 0, ram: [0; 128], high_index: 0, high_ram: [0; 128], offset };
        c.ram[0x0A] = 0x26; // 32.768 kHz base, 1024 Hz rate
        c.ram[0x0B] = 0x02; // 24-hour, BCD
        c.ram[0x0D] = 0x80; // valid RAM and time
        c
    }
}

fn bcd(v: u32) -> u8 {
    (((v / 10) << 4) | (v % 10)) as u8
}

/// Days since 1970-01-01 → (year, month, day). Howard Hinnant's civil_from_days.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

impl Device for Cmos {
    fn read(&mut self, offset: u64, data: &mut [u8]) {
        data.fill(0);
        match offset {
            0 => data[0] = self.index,
            2 => data[0] = self.high_index,
            3 => data[0] = self.high_ram[self.high_index as usize],
            _ => {}
        }
        if offset != 1 {
            return;
        }
        let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0).saturating_add(self.offset);
        let (y, mo, d) = civil_from_days(secs.div_euclid(86_400));
        let tod = secs.rem_euclid(86_400) as u32;
        let wday = ((secs.div_euclid(86_400) + 4).rem_euclid(7) + 1) as u32; // 1 = Sunday
        data[0] = match self.index {
            0x00 => bcd(tod % 60),
            0x02 => bcd(tod / 60 % 60),
            0x04 => bcd(tod / 3600),
            0x06 => bcd(wday),
            0x07 => bcd(d),
            0x08 => bcd(mo),
            0x09 => bcd((y % 100) as u32),
            0x32 => bcd((y / 100) as u32), // century
            0x0A => self.ram[0x0A] & 0x7F, // never "update in progress"
            0x0C => 0,
            i => self.ram[i as usize & 0x7F],
        };
    }

    fn write(&mut self, offset: u64, data: &[u8]) {
        match offset {
            0 => self.index = data[0] & 0x7F, // bit 7 is the NMI mask
            1 if !matches!(self.index, 0x00..=0x09 | 0x0C | 0x0D | 0x32) => self.ram[self.index as usize] = data[0],
            2 => self.high_index = data[0] & 0x7F,
            3 => self.high_ram[self.high_index as usize] = data[0],
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_banks() {
        let mut c = Cmos::new(0);
        for (port, value) in [(0, 0x40), (1, 0xAA), (2, 0x40), (3, 0xBB)] {
            c.write(port, &[value]);
        }
        let mut b = [0u8; 1];
        c.read(1, &mut b);
        assert_eq!(b, [0xAA]);
        c.read(3, &mut b);
        assert_eq!(b, [0xBB]);
        c.read(5, &mut b);
        assert_eq!(b, [0]);
    }

    #[test]
    fn civil_dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_437), (2025, 12, 15));
    }
}
