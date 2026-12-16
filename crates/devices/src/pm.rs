//! ACPI PM block (ICH9 layout, base 0x600) and the 0xCF9 reset port.
//!
//! Offsets: 0x00 PM1a_EVT (status u16, enable u16), 0x04 PM1a_CNT (u16), 0x08 PM timer (u32).

use std::sync::Arc;
use std::time::Instant;

use crate::bus::{from_u64, to_u64};
use crate::{Device, StopReason, VmControl};

const PM_TIMER_HZ: u128 = 3_579_545;
const SCI_EN: u16 = 1;
const SLP_EN: u16 = 1 << 13;

pub struct AcpiPm {
    control: Arc<VmControl>,
    start: Instant,
    status: u16,
    enable: u16,
    cnt: u16,
}

impl AcpiPm {
    pub fn new(control: Arc<VmControl>) -> Self {
        // No SMI_CMD port: ACPI mode is always on, so SCI_EN reads as set.
        Self { control, start: Instant::now(), status: 0, enable: 0, cnt: SCI_EN }
    }
}

impl Device for AcpiPm {
    fn read(&mut self, offset: u64, data: &mut [u8]) {
        let v: u64 = match offset {
            0x00 => self.status as u64 | (self.enable as u64) << 16,
            0x02 => self.enable as u64,
            0x04 => self.cnt as u64,
            0x08 => (self.start.elapsed().as_nanos() * PM_TIMER_HZ / 1_000_000_000) as u64 & 0xFF_FFFF,
            _ => 0,
        };
        from_u64(v, data);
    }

    fn write(&mut self, offset: u64, data: &[u8]) {
        let v = to_u64(data);
        match offset {
            0x00 => {
                self.status &= !(v as u16); // write-1-to-clear
                if data.len() == 4 {
                    self.enable = (v >> 16) as u16;
                }
            }
            0x02 => self.enable = v as u16,
            0x04 => {
                self.cnt = (v as u16 & !SLP_EN) | SCI_EN;
                // Only S5 is supported: any sleep request powers off.
                if v as u16 & SLP_EN != 0 {
                    self.control.request_stop(StopReason::PowerOff);
                }
            }
            _ => {}
        }
    }
}

/// Port 0xCF9: writing a value with bit 2 (reset CPU) set resets the VM.
pub struct ResetPort {
    control: Arc<VmControl>,
    value: u8,
}

impl ResetPort {
    pub fn new(control: Arc<VmControl>) -> Self {
        Self { control, value: 0 }
    }
}

impl Device for ResetPort {
    fn read(&mut self, _offset: u64, data: &mut [u8]) {
        data.fill(0);
        data[0] = self.value;
    }
    fn write(&mut self, _offset: u64, data: &[u8]) {
        self.value = data[0] & 0x0E;
        if data[0] & 0x04 != 0 {
            self.control.request_stop(StopReason::Reset);
        }
    }
}
