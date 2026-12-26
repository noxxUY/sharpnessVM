//! A USB keyboard with the report of the boot protocol: second interface of the tablet in [`crate::xhci`], for guests
//! without a driver for the PS/2 one (macOS).

use std::collections::VecDeque;

/// Modifiers, a reserved byte and up to six keys.
pub type Report = [u8; 8];

#[rustfmt::skip]
pub const REPORT_DESCRIPTOR: [u8; 63] = [
    0x05, 0x01, 0x09, 0x06, 0xA1, 0x01,                                     // Generic Desktop, Keyboard {
    0x05, 0x07, 0x19, 0xE0, 0x29, 0xE7, 0x15, 0x00, 0x25, 0x01,             //   modifiers: 0..1
    0x75, 0x01, 0x95, 0x08, 0x81, 0x02, 0x95, 0x01, 0x75, 0x08, 0x81, 0x01, //   8 bits, a byte of padding
    0x95, 0x05, 0x75, 0x01, 0x05, 0x08, 0x19, 0x01, 0x29, 0x05, 0x91, 0x02, //   5 LEDs
    0x95, 0x01, 0x75, 0x03, 0x91, 0x01,                                     //   3 bits of padding
    0x95, 0x06, 0x75, 0x08, 0x15, 0x00, 0x25, 0x65, 0x05, 0x07,             //   keys: 6 x 0..101
    0x19, 0x00, 0x29, 0x65, 0x81, 0x00, 0xC0,                               // }
];

/// HID usages of the PC/XT (set 1) scancodes 0x00..=0x58; 0 = no such key.
#[rustfmt::skip]
const USAGES: [u8; 0x59] = [
    0x00, 0x29, 0x1E, 0x1F, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x2D, 0x2E, 0x2A, 0x2B, // esc 1-0 - = backspace tab
    0x14, 0x1A, 0x08, 0x15, 0x17, 0x1C, 0x18, 0x0C, 0x12, 0x13, 0x2F, 0x30, 0x28, 0xE0, 0x04, 0x16, // qwertyuiop [ ] enter ctrl a s
    0x07, 0x09, 0x0A, 0x0B, 0x0D, 0x0E, 0x0F, 0x33, 0x34, 0x35, 0xE1, 0x31, 0x1D, 0x1B, 0x06, 0x19, // dfghjkl ; ' ` shift \ zxcv
    0x05, 0x11, 0x10, 0x36, 0x37, 0x38, 0xE5, 0x55, 0xE2, 0x2C, 0x39, 0x3A, 0x3B, 0x3C, 0x3D, 0x3E, // bnm , . / shift * alt space caps F1-F5
    0x3F, 0x40, 0x41, 0x42, 0x43, 0x53, 0x47, 0x5F, 0x60, 0x61, 0x56, 0x5C, 0x5D, 0x5E, 0x57, 0x59, // F6-F10 num scroll 789 - 456 + 1
    0x5A, 0x5B, 0x62, 0x63, 0x00, 0x00, 0x64, 0x44, 0x45,                                           // 2 3 0 . < F11 F12
];

/// The same for scancodes with the `E0` prefix.
fn extended_usage(code: u8) -> u8 {
    match code {
        0x1C => 0x58, // keypad enter
        0x1D => 0xE4, // right control
        0x35 => 0x54, // keypad slash
        0x37 => 0x46, // print screen
        0x38 => 0xE6, // right alt
        0x47 => 0x4A, // home
        0x48 => 0x52, // up
        0x49 => 0x4B, // page up
        0x4B => 0x50, // left
        0x4D => 0x4F, // right
        0x4F => 0x4D, // end
        0x50 => 0x51, // down
        0x51 => 0x4E, // page down
        0x52 => 0x49, // insert
        0x53 => 0x4C, // delete
        0x5B => 0xE3, // left command
        0x5C => 0xE7, // right command
        0x5D => 0x65, // menu
        _ => 0,
    }
}

/// Reports kept while the guest is not asking.
const MAX_REPORTS: usize = 256;

#[derive(Default)]
pub struct Keyboard {
    pub now: Report,
    pub reports: VecDeque<Report>,
}

impl Keyboard {
    /// A key by its set 1 code, like [`crate::i8042::Ps2Input::key`]. The guest repeats held keys by itself.
    pub fn key(&mut self, code: u8, extended: bool, pressed: bool) {
        let usage = if extended { extended_usage(code) } else { USAGES.get(code as usize).copied().unwrap_or(0) };
        let mut next = self.now;
        match usage {
            0 => return,
            0xE0..=0xE7 => {
                let bit = 1 << (usage & 7);
                next[0] = if pressed { next[0] | bit } else { next[0] & !bit };
            }
            _ => {
                let mut held: Vec<u8> = next[2..].iter().copied().filter(|&k| k != 0 && k != usage).collect();
                if pressed && held.len() < 6 {
                    // A held key keeps its place, so a repetition changes nothing.
                    if next[2..].contains(&usage) {
                        return;
                    }
                    held.push(usage);
                }
                held.resize(6, 0);
                next[2..].copy_from_slice(&held);
            }
        }
        if next != self.now {
            self.now = next;
            if self.reports.len() == MAX_REPORTS {
                self.reports.pop_front(); // nobody listens
            }
            self.reports.push_back(next);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_become_reports() {
        let mut k = Keyboard::default();
        k.key(0x2A, false, true); // shift
        k.key(0x1E, false, true); // a
        k.key(0x1E, false, true); // the host repeats it
        k.key(0x30, false, true); // b
        k.key(0x1E, false, false);
        k.key(0x2A, false, false);
        k.key(0x54, false, true); // no such key
        k.key(0x48, true, true); // up
        let sent: Vec<_> = k.reports.iter().map(|r| [r[0], r[2], r[3]]).collect();
        assert_eq!(sent, [[2, 0, 0], [2, 4, 0], [2, 4, 5], [2, 5, 0], [0, 5, 0], [0, 5, 0x52]]);
    }

    #[test]
    fn a_seventh_key_waits_its_turn() {
        let mut k = Keyboard::default();
        (0x02..0x09).for_each(|code| k.key(code, false, true));
        assert_eq!(k.now[2..], [0x1E, 0x1F, 0x20, 0x21, 0x22, 0x23]);
        (0x02..0x09).for_each(|code| k.key(code, false, false));
        assert_eq!(k.now, [0; 8]);
    }
}
