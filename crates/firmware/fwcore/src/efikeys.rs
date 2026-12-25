//! PS/2 scancodes (set 1, US layout) -> EFI key strokes `(scan code, UTF-16 unit)`.

#[derive(Default)]
pub struct EfiKeys {
    extended: bool,
    skip: u8,
    shift: bool,
    caps: bool,
}

const PLAIN: &[u8; 0x3A] = b"\0\x001234567890-=\x08\tqwertyuiop[]\r\0asdfghjkl;'`\0\\zxcvbnm,./\0*\0 ";
const SHIFTED: &[u8; 0x3A] = b"\0\0!@#$%^&*()_+\x08\tQWERTYUIOP{}\r\0ASDFGHJKL:\"~\0|ZXCVBNM<>?\0*\0 ";

impl EfiKeys {
    pub fn feed(&mut self, b: u8) -> Option<(u16, u16)> {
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
            0xFA | 0xFE | 0x00 | 0xFF => return None,
            _ => {}
        }
        let extended = core::mem::take(&mut self.extended);
        let (code, down) = (b & 0x7F, b & 0x80 == 0);
        if matches!(code, 0x2A | 0x36) {
            if !extended {
                self.shift = down;
            }
            return None;
        }
        if !down {
            return None;
        }
        let scan = match code {
            0x01 => 0x17,
            0x3B..=0x44 => code as u16 - 0x3B + 0x0B, // F1-F10
            0x57 | 0x58 => code as u16 - 0x57 + 0x15, // F11, F12
            0x48 => 1,
            0x50 => 2,
            0x4D => 3,
            0x4B => 4,
            0x47 => 5,
            0x4F => 6,
            0x52 => 7,
            0x53 => 8,
            0x49 => 9,
            0x51 => 0xA,
            _ => 0,
        };
        if scan != 0 {
            return Some((scan, 0));
        }
        if code == 0x3A {
            self.caps = !self.caps;
            return None;
        }
        let c = match (extended, code) {
            (true, 0x1C) => b'\r',
            (true, 0x35) => b'/',
            (true, _) => 0,
            (false, _) => {
                let i = code as usize;
                let plain = PLAIN.get(i).copied().unwrap_or(0);
                if self.shift != (self.caps && plain.is_ascii_lowercase()) { SHIFTED.get(i).copied().unwrap_or(0) } else { plain }
            }
        };
        (c != 0).then_some((0, c as u16))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_shift_arrows_and_function_keys() {
        let mut k = EfiKeys::default();
        let mut run = |b: &[u8]| b.iter().filter_map(|&b| k.feed(b)).collect::<Vec<_>>();
        let c = |c: char| (0, c as u16);
        assert_eq!(run(&[0x1E, 0x9E, 0x2A, 0x1E, 0x9E, 0x03, 0xAA, 0x1E]), [c('a'), c('A'), c('@'), c('a')]);
        assert_eq!(run(&[0x1C, 0x39, 0x0E, 0x35, 0x2B]), [c('\r'), c(' '), c('\u{8}'), c('/'), c('\\')]);
        assert_eq!(run(&[0xE0, 0x48, 0xE0, 0xC8, 0x3B, 0x42, 0x58, 0x01]), [(1, 0), (0xB, 0), (0x12, 0), (0x16, 0), (0x17, 0)]);
        assert_eq!(run(&[0x3A, 0x10, 0x02, 0x3A, 0x10]), [c('Q'), c('1'), c('q')]);
        assert_eq!(run(&[0x1D, 0x38, 0xE1, 0x1D, 0x45, 0xE1, 0x9D, 0xC5]), []);
    }
}
