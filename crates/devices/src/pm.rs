//! ACPI PM block (ICH9 layout, base 0x600) and the 0xCF9 reset port.
//!
//! Offsets: 0x00 PM1a_EVT (status u16, enable u16), 0x04 PM1a_CNT (u16), 0x08 PM timer (u32).

use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::bus::{from_u64, to_u64};
use crate::{Device, StopReason, VmControl};

const PM_TIMER_HZ: u128 = 3_579_545;
const SCI_EN: u16 = 1;
const SLP_EN: u16 = 1 << 13;
/// Power button, in the status and in the enable register.
const PWRBTN: u16 = 1 << 8;

/// The events of the PM block and their interrupt (the SCI).
struct Events {
    status: u16,
    enable: u16,
    irq: Box<dyn Fn(bool) + Send>,
}

impl Events {
    fn update(&self) {
        (self.irq)(self.status & self.enable != 0);
    }
}

pub struct AcpiPm {
    control: Arc<VmControl>,
    start: Instant,
    events: Arc<Mutex<Events>>,
    cnt: u16,
}

/// The power button of the case.
#[derive(Clone)]
pub struct PowerButton(Arc<Mutex<Events>>);

impl PowerButton {
    /// Asks the operating system to shut down. False if none listens to the button.
    pub fn press(&self) -> bool {
        let mut e = self.0.lock().unwrap();
        if e.enable & PWRBTN == 0 {
            return false;
        }
        e.status |= PWRBTN;
        e.update();
        true
    }
}

impl AcpiPm {
    /// `irq` sets the level of the SCI.
    pub fn new(control: Arc<VmControl>, irq: Box<dyn Fn(bool) + Send>) -> Self {
        // No SMI_CMD port: ACPI mode is always on, so SCI_EN reads as set.
        Self { control, start: Instant::now(), events: Arc::new(Mutex::new(Events { status: 0, enable: 0, irq })), cnt: SCI_EN }
    }

    pub fn power_button(&self) -> PowerButton {
        PowerButton(self.events.clone())
    }
}

impl Device for AcpiPm {
    fn read(&mut self, offset: u64, data: &mut [u8]) {
        let v: u64 = match offset {
            0x00 | 0x02 => {
                let e = self.events.lock().unwrap();
                (e.status as u64 | (e.enable as u64) << 16) >> (offset * 8)
            }
            0x04 => self.cnt as u64,
            0x08 => (self.start.elapsed().as_nanos() * PM_TIMER_HZ / 1_000_000_000) as u64 & 0xFF_FFFF,
            _ => 0,
        };
        from_u64(v, data);
    }

    fn write(&mut self, offset: u64, data: &[u8]) {
        let v = to_u64(data);
        match offset {
            0x00 | 0x02 => {
                let mut e = self.events.lock().unwrap();
                if offset == 0 {
                    e.status &= !(v as u16); // write-1-to-clear
                }
                if offset == 2 || data.len() == 4 {
                    e.enable = (v >> (16 - offset * 8)) as u16;
                }
                e.update();
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

    #[test]
    fn the_power_button_interrupts_whoever_listens() {
        let line = Arc::new(AtomicBool::new(false));
        let l = line.clone();
        let mut pm = AcpiPm::new(Arc::new(VmControl::new()), Box::new(move |on| l.store(on, SeqCst)));
        let button = pm.power_button();
        let read = |pm: &mut AcpiPm, at, len: usize| {
            let mut b = [0; 4];
            pm.read(at, &mut b[..len]);
            u32::from_le_bytes(b)
        };
        assert!(!button.press() && !line.load(SeqCst), "nobody listens");
        pm.write(2, &PWRBTN.to_le_bytes());
        assert!(!line.load(SeqCst), "an old press does not count");
        assert!(button.press() && line.load(SeqCst));
        assert_eq!((read(&mut pm, 0, 2), read(&mut pm, 2, 2), read(&mut pm, 0, 4)), (0x100, 0x100, 0x100_0100));
        pm.write(0, &1u16.to_le_bytes());
        assert!(line.load(SeqCst), "another event was cleared");
        pm.write(0, &PWRBTN.to_le_bytes());
        assert!(!line.load(SeqCst));
        assert_eq!(read(&mut pm, 0, 4), 0x100_0000, "still listening");
        pm.write(0, &[0; 4]);
        assert!(!button.press());
    }
}
