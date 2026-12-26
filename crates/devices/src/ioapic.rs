//! 82093AA-style I/O APIC with 24 inputs, at 0xFEC0_0000 (IOREGSEL at +0x00, IOWIN at +0x10).

use std::sync::Arc;

use crate::Device;
use crate::bus::{from_u64, to_u64};

pub const PINS: usize = 24;

/// A fixed/lowest-priority interrupt message for the local APICs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApicMessage {
    pub vector: u8,
    pub destination: u32,
    pub logical: bool,
    /// Only one of the processors in `destination` gets it, instead of all.
    pub lowest_priority: bool,
    pub level: bool,
}

pub type Deliver = Arc<dyn Fn(ApicMessage) + Send + Sync>;

impl ApicMessage {
    /// Decodes an MSI address/data pair. Returns None for non-fixed delivery modes we ignore.
    pub fn from_msi(address: u64, data: u32) -> Option<Self> {
        let mode = (data >> 8) & 7;
        if mode != 0 && mode != 1 {
            log::warn!("ignoring MSI with delivery mode {mode}");
            return None;
        }
        Some(Self {
            vector: data as u8,
            destination: ((address >> 12) & 0xFF) as u32,
            logical: (address >> 2) & 1 != 0,
            lowest_priority: mode == 1,
            level: (data >> 15) & 1 != 0,
        })
    }
}

pub struct IoApic {
    deliver: Deliver,
    select: u32,
    id: u32,
    redirection: [u64; PINS],
    levels: [bool; PINS],
}

const MASKED: u64 = 1 << 16;
const LEVEL: u64 = 1 << 15;
const REMOTE_IRR: u64 = 1 << 14;

impl IoApic {
    pub fn new(deliver: Deliver) -> Self {
        Self { deliver, select: 0, id: 0, redirection: [MASKED; PINS], levels: [false; PINS] }
    }

    fn fire(&mut self, pin: usize) {
        let e = self.redirection[pin];
        if e & MASKED != 0 {
            return;
        }
        let mode = (e >> 8) & 7;
        if mode != 0 && mode != 1 {
            log::warn!("ioapic pin {pin}: unsupported delivery mode {mode}");
            return;
        }
        let level = e & LEVEL != 0;
        if level {
            if e & REMOTE_IRR != 0 {
                return;
            }
            self.redirection[pin] |= REMOTE_IRR;
        }
        (self.deliver)(ApicMessage { vector: e as u8, destination: (e >> 56) as u32, logical: (e >> 11) & 1 != 0, lowest_priority: mode == 1, level });
    }

    /// Sets the level of input `pin`. Edge-triggered pins fire on the rising edge;
    /// level-triggered pins fire while high and not awaiting EOI.
    pub fn set_irq(&mut self, pin: usize, high: bool) {
        if pin >= PINS {
            return;
        }
        let was = std::mem::replace(&mut self.levels[pin], high);
        let level_mode = self.redirection[pin] & LEVEL != 0;
        if high && (!was || level_mode) {
            self.fire(pin);
        }
    }

    /// End of interrupt for `vector` (from the local APIC): clears remote IRR and re-fires
    /// still-asserted level-triggered pins.
    pub fn eoi(&mut self, vector: u8) {
        for pin in 0..PINS {
            let e = self.redirection[pin];
            if e & LEVEL != 0 && e & REMOTE_IRR != 0 && e as u8 == vector {
                self.redirection[pin] &= !REMOTE_IRR;
                if self.levels[pin] {
                    self.fire(pin);
                }
            }
        }
    }

    fn read_reg(&self) -> u32 {
        match self.select {
            0 => self.id << 24,
            1 => ((PINS as u32 - 1) << 16) | 0x11,
            2 => self.id << 24,
            r @ 0x10..=0x3F => {
                let e = self.redirection[((r - 0x10) / 2) as usize];
                if r % 2 == 0 { e as u32 } else { (e >> 32) as u32 }
            }
            _ => 0,
        }
    }

    fn write_reg(&mut self, v: u32) {
        match self.select {
            0 => self.id = (v >> 24) & 0xF,
            r @ 0x10..=0x3F => {
                let pin = ((r - 0x10) / 2) as usize;
                let old = self.redirection[pin];
                let ro = REMOTE_IRR | (1 << 12);
                self.redirection[pin] = if r % 2 == 0 {
                    (old & !0xFFFF_FFFF) | (v as u64 & !ro) | (old & ro)
                } else {
                    (old & 0xFFFF_FFFF) | (v as u64) << 32
                };
                // Unmasking a level-triggered pin that is already asserted delivers it.
                if old & MASKED != 0 && self.redirection[pin] & MASKED == 0 && self.levels[pin] && self.redirection[pin] & LEVEL != 0 {
                    self.fire(pin);
                }
            }
            _ => {}
        }
    }
}

impl Device for IoApic {
    fn read(&mut self, offset: u64, data: &mut [u8]) {
        let v = match offset {
            0x00 => self.select,
            0x10 => self.read_reg(),
            _ => 0,
        };
        from_u64(v as u64, data);
    }

    fn write(&mut self, offset: u64, data: &[u8]) {
        let v = to_u64(data) as u32;
        match offset {
            0x00 => self.select = v & 0xFF,
            0x10 => self.write_reg(v),
            0x40 => self.eoi(v as u8),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn edge_pin_delivers_once_per_rising_edge() {
        let got = Arc::new(Mutex::new(Vec::new()));
        let g = got.clone();
        let mut io = IoApic::new(Arc::new(move |m| g.lock().unwrap().push(m)));
        io.set_irq(4, true); // masked: nothing
        io.write(0, &[0x18]); // redirection 4 low
        io.write(0x10, &0x0000_0024u32.to_le_bytes()); // vector 0x24, unmasked, edge
        io.set_irq(4, false);
        io.set_irq(4, true);
        io.set_irq(4, true);
        assert_eq!(got.lock().unwrap().as_slice(), &[ApicMessage { vector: 0x24, destination: 0, logical: false, lowest_priority: false, level: false }]);
    }

    #[test]
    fn msi_decode() {
        let m = ApicMessage::from_msi(0xFEE0_1000, 0x4041).unwrap();
        assert_eq!(ApicMessage::from_msi(0xFEE0_F00C, 0x0141).unwrap(), ApicMessage { vector: 0x41, destination: 0x0F, logical: true, lowest_priority: true, level: false });
        assert_eq!(m, ApicMessage { vector: 0x41, destination: 1, logical: false, lowest_priority: false, level: false });
    }
}
