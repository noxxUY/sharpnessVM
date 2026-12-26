//! Keyboard input of the boot menu, independent of where the bytes come from.
//!
//! * [`Ps2Decoder`] turns the PS/2 keyboard's scancode set 1 bytes (what the i8042 delivers with its
//!   default translation) into [`Key`]s, one per key press (releases are dropped).
//! * [`SerialDecoder`] does the same for a terminal on COM1 (VT100 arrows, digits, Enter).
//! * [`MenuState`] is the selection logic shared by both.

use alloc::vec::Vec;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Home,
    End,
    Enter,
    Esc,
    Backspace,
    Left,
    Right,
    Tab,
    Del,
    F2,
    F9,
    F10,
    F12,
    /// A letter, or space, dash, dot or comma.
    Char(char),
    /// A digit key, 0-9.
    Digit(u8),
    /// Anything else that was pressed (it still cancels the countdown).
    Other,
}

/// Scancode set 1 -> keys. Feed every byte read from port `0x60`.
#[derive(Default)]
pub struct Ps2Decoder {
    /// The previous byte was `E0`.
    extended: bool,
    /// Bytes still to skip of an `E1` sequence (Pause).
    skip: u8,
    shift: bool,
}

/// The rows of a US keyboard, from the scancode of their first key.
const ROWS: [(u8, &[u8]); 3] = [(0x10, b"qwertyuiop"), (0x1E, b"asdfghjkl"), (0x2C, b"zxcvbnm,.")];

impl Ps2Decoder {
    pub fn feed(&mut self, b: u8) -> Option<Key> {
        if self.skip > 0 {
            self.skip -= 1;
            return None;
        }
        match b {
            0xE0 => {
                self.extended = true;
                return None;
            }
            0xE1 => {
                self.skip = 5;
                return None;
            }
            // Controller/keyboard replies that can show up in the stream.
            0xAA if self.shift => {} // not a reply: the left Shift was released
            0xFA | 0xFE | 0xAA | 0x00 | 0xFF => {
                self.extended = false;
                return None;
            }
            _ => {}
        }
        let extended = core::mem::take(&mut self.extended);
        if !extended && matches!(b & 0x7F, 0x2A | 0x36) {
            self.shift = b & 0x80 == 0;
        }
        if b & 0x80 != 0 {
            return None; // key release
        }
        if !extended && let Some(c) = ROWS.iter().find_map(|(first, row)| row.get(b.checked_sub(*first)? as usize)) {
            return Some(Key::Char(if self.shift { c.to_ascii_uppercase() } else { *c } as char));
        }
        Some(match (extended, b) {
            (_, 0x01) => Key::Esc,
            (false, 0x02..=0x0A) => Key::Digit(b - 1),
            (false, 0x0B) => Key::Digit(0),
            (false, 0x0E) => Key::Backspace,
            (_, 0x1C) => Key::Enter, // Enter and keypad Enter
            // Arrows and Home/End: extended, or the keypad's 8/2/7/1 without NumLock (no E0).
            (_, 0x48) => Key::Up,
            (_, 0x50) => Key::Down,
            (_, 0x4B) => Key::Left,
            (_, 0x4D) => Key::Right,
            (_, 0x53) => Key::Del,
            (false, 0x0F) => Key::Tab,
            (false, 0x3C) => Key::F2,
            (false, 0x43) => Key::F9,
            (false, 0x44) => Key::F10,
            (false, 0x58) => Key::F12,
            (false, 0x39) => Key::Char(' '),
            (false, 0x0C) => Key::Char('-'),
            (_, 0x47) => Key::Home,
            (_, 0x4F) => Key::End,
            // Pure modifiers must not cancel the countdown: Shift, Ctrl, Alt, Caps/Num/Scroll lock.
            (_, 0x2A | 0x36 | 0x1D | 0x38 | 0x3A | 0x45 | 0x46) => return None,
            _ => Key::Other,
        })
    }
}

/// Bytes from a serial terminal -> keys (arrows arrive as `ESC [ A`).
#[derive(Default)]
pub struct SerialDecoder {
    esc: Vec<u8>,
}

impl SerialDecoder {
    pub fn feed(&mut self, c: u8) -> Option<Key> {
        if !self.esc.is_empty() || c == 0x1B {
            self.esc.push(c);
            // `ESC [` numbers and a letter or `~`, or `ESC O` and a letter.
            let done = match self.esc[..] {
                [_] | [_, b'[' | b'O'] => false,
                [_, b'[', ..] => (0x40..=0x7E).contains(&c) || self.esc.len() > 8,
                _ => true,
            };
            if !done {
                return None;
            }
            let k = match &self.esc[1..] {
                b"[A" | b"OA" => Key::Up,
                b"[B" | b"OB" => Key::Down,
                b"[C" | b"OC" => Key::Right,
                b"[D" | b"OD" => Key::Left,
                b"[H" | b"[1~" => Key::Home,
                b"[F" | b"[4~" => Key::End,
                b"[3~" => Key::Del,
                b"OQ" | b"[12~" => Key::F2,
                b"[20~" => Key::F9,
                b"[21~" => Key::F10,
                b"[24~" => Key::F12,
                _ => Key::Other,
            };
            self.esc.clear();
            return Some(k);
        }
        Some(match c {
            b'\r' | b'\n' => Key::Enter,
            b'\t' => Key::Tab,
            b'0'..=b'9' => Key::Digit(c - b'0'),
            0x7F | 0x08 => Key::Backspace,
            b' ' | b'-' | b'.' | b',' => Key::Char(c as char),
            c if c.is_ascii_alphabetic() => Key::Char(c as char),
            _ => Key::Other,
        })
    }

    /// True between the bytes of a sequence.
    pub fn pending(&self) -> bool {
        !self.esc.is_empty()
    }

    /// Nothing followed for a while: a lone `ESC` was the key itself.
    pub fn give_up(&mut self) -> Option<Key> {
        let alone = self.esc.len() == 1;
        self.esc.clear();
        alone.then_some(Key::Esc)
    }
}

/// What the menu does after a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing visible changed.
    Idle,
    /// The selection or the typed number changed: redraw.
    Changed,
    /// The user confirmed entry `index`.
    Boot(usize),
}

pub struct MenuState {
    pub len: usize,
    pub sel: usize,
    /// Multi-digit entry number being typed (menus with more than 9 entries).
    pub typed: Option<usize>,
}

impl MenuState {
    pub fn new(len: usize, default: usize) -> Self {
        Self { len, sel: default.min(len.saturating_sub(1)), typed: None }
    }

    pub fn key(&mut self, k: Key) -> Outcome {
        if self.len == 0 {
            return Outcome::Idle;
        }
        let before = (self.sel, self.typed);
        match k {
            Key::Up => {
                self.typed = None;
                self.sel = self.sel.saturating_sub(1);
            }
            Key::Down => {
                self.typed = None;
                if self.sel + 1 < self.len {
                    self.sel += 1;
                }
            }
            Key::Home => {
                self.typed = None;
                self.sel = 0;
            }
            Key::End => {
                self.typed = None;
                self.sel = self.len - 1;
            }
            Key::Digit(d) => {
                let n = self.typed.unwrap_or(0).saturating_mul(10).saturating_add(d as usize);
                if (1..=self.len).contains(&n) {
                    self.sel = n - 1;
                    // Digit shortcuts: with at most 9 entries, or when no longer number could follow, the digit chooses.
                    self.typed = if n * 10 > self.len { None } else { Some(n) };
                } else {
                    // Not an entry: start over with this digit alone if it is one.
                    self.typed = None;
                    if (1..=self.len).contains(&(d as usize)) {
                        self.sel = d as usize - 1;
                        self.typed = if (d as usize) * 10 > self.len { None } else { Some(d as usize) };
                    }
                }
            }
            Key::Backspace => self.typed = None,
            Key::Enter => {
                self.typed = None;
                return Outcome::Boot(self.sel);
            }
            _ => {}
        }
        if before == (self.sel, self.typed) { Outcome::Idle } else { Outcome::Changed }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ps2(bytes: &[u8]) -> Vec<Key> {
        let mut d = Ps2Decoder::default();
        bytes.iter().filter_map(|&b| d.feed(b)).collect()
    }

    #[test]
    fn ps2_arrows_enter_and_digits() {
        // Up (E0 48, break E0 C8), Down, Enter, "2", Esc.
        assert_eq!(ps2(&[0xE0, 0x48, 0xE0, 0xC8]), [Key::Up]);
        assert_eq!(ps2(&[0xE0, 0x50, 0xE0, 0xD0]), [Key::Down]);
        assert_eq!(ps2(&[0x1C, 0x9C]), [Key::Enter]);
        assert_eq!(ps2(&[0xE0, 0x1C, 0xE0, 0x9C]), [Key::Enter], "keypad Enter");
        assert_eq!(ps2(&[0x03, 0x83]), [Key::Digit(2)]);
        assert_eq!(ps2(&[0x0B, 0x8B]), [Key::Digit(0)]);
        assert_eq!(ps2(&[0x01, 0x81]), [Key::Esc]);
        assert_eq!(ps2(&[0xE0, 0x47, 0xE0, 0x4F]), [Key::Home, Key::End]);
        // Keypad 8 without E0 also moves up.
        assert_eq!(ps2(&[0x48, 0xC8]), [Key::Up]);
    }

    #[test]
    fn ps2_extended_prefix_does_not_leak_and_modifiers_are_silent() {
        // E0 2A is a "fake shift" around Insert/Home on old keyboards: no key, and the next byte is plain.
        assert_eq!(ps2(&[0xE0, 0x2A, 0x02]), [Key::Digit(1)]);
        // Shift down/up, Ctrl, Alt produce nothing.
        assert!(ps2(&[0x2A, 0xAA, 0x1D, 0x9D, 0x38, 0xB8]).is_empty());
        // Pause = E1 1D 45 E1 9D C5: swallowed whole.
        assert!(ps2(&[0xE1, 0x1D, 0x45, 0xE1, 0x9D, 0xC5]).is_empty());
        // A letter cancels the countdown too, and its release is silent.
        assert_eq!(ps2(&[0x1E, 0x9E]), [Key::Char('a')]);
        assert_eq!(ps2(&[0x2A, 0x32, 0xB2, 0xAA, 0x32]), [Key::Char('M'), Key::Char('m')]);
        assert_eq!(ps2(&[0x3C, 0x43, 0x44, 0x58, 0xE0, 0x53, 0xE0, 0x4B]), [Key::F2, Key::F9, Key::F10, Key::F12, Key::Del, Key::Left]);
    }

    #[test]
    fn serial_decoder() {
        let mut d = SerialDecoder::default();
        let mut out = Vec::new();
        for &b in b"\x1b[A\x1b[B\r3\x7f" {
            out.extend(d.feed(b));
        }
        assert_eq!(out, [Key::Up, Key::Down, Key::Enter, Key::Digit(3), Key::Backspace]);
        let keys: Vec<_> = b"\x1bOQ\x1b[21~\x1b[24~\x1b[C".iter().filter_map(|&b| d.feed(b)).collect();
        assert_eq!(keys, [Key::F2, Key::F10, Key::F12, Key::Right]);
        assert_eq!((d.feed(0x1B), d.pending(), d.give_up(), d.pending()), (None, true, Some(Key::Esc), false));
    }

    #[test]
    fn menu_arrows_clamp_and_enter_boots() {
        let mut m = MenuState::new(3, 0);
        assert_eq!(m.key(Key::Up), Outcome::Idle);
        assert_eq!(m.key(Key::Down), Outcome::Changed);
        assert_eq!(m.sel, 1);
        assert_eq!(m.key(Key::Down), Outcome::Changed);
        assert_eq!(m.key(Key::Down), Outcome::Idle);
        assert_eq!(m.sel, 2);
        assert_eq!(m.key(Key::Home), Outcome::Changed);
        assert_eq!(m.sel, 0);
        assert_eq!(m.key(Key::End), Outcome::Changed);
        assert_eq!(m.key(Key::Enter), Outcome::Boot(2));
    }

    #[test]
    fn menu_digit_shortcuts() {
        let mut m = MenuState::new(3, 0);
        assert_eq!(m.key(Key::Digit(2)), Outcome::Changed);
        assert_eq!((m.sel, m.typed), (1, None), "unambiguous: chosen right away");
        assert_eq!(m.key(Key::Digit(9)), Outcome::Idle, "no entry 9");
        assert_eq!(m.key(Key::Digit(0)), Outcome::Idle);
        assert_eq!(m.key(Key::Digit(3)), Outcome::Changed);
        assert_eq!(m.key(Key::Enter), Outcome::Boot(2));
        // More than 9 entries: "1" waits for a second digit, "12" picks entry 12.
        let mut m = MenuState::new(12, 0);
        m.key(Key::Digit(1));
        assert_eq!((m.sel, m.typed), (0, Some(1)));
        m.key(Key::Digit(2));
        assert_eq!((m.sel, m.typed), (11, None));
        // 13 is not an entry: restarts with "3".
        m.key(Key::Digit(1));
        m.key(Key::Digit(3));
        assert_eq!(m.sel, 2);
    }

    #[test]
    fn default_is_clamped_and_empty_menu_is_inert() {
        assert_eq!(MenuState::new(2, 9).sel, 1);
        let mut m = MenuState::new(0, 0);
        assert_eq!(m.key(Key::Enter), Outcome::Idle);
    }
}
