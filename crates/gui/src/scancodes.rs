//! GPUI keystrokes -> PC/XT (set 1) scancodes for the guest's PS/2 keyboard.
//!
//! GPUI does not expose physical scancodes, so keys are matched by name (US layout positions).
//! For printable keys the produced character (`key_char`) wins over the key name: that way a
//! Spanish or Latin American host keyboard still types the right characters into a guest that
//! uses the default US keymap. The shift state the guest sees is then forced as needed.

/// Set 1 make code of a key and whether it carries the `E0` prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Code {
    pub code: u8,
    pub extended: bool,
}

const fn plain(code: u8) -> Code {
    Code { code, extended: false }
}
const fn ext(code: u8) -> Code {
    Code { code, extended: true }
}

pub const LSHIFT: Code = plain(0x2A);
pub const LCTRL: Code = plain(0x1D);
pub const LALT: Code = plain(0x38);
/// Combinations that Windows keeps for itself, to send from a menu.
pub const COMBOS: [(&str, &[Code]); 6] = [
    ("Ctrl+Alt+Supr", &[LCTRL, LALT, Code { code: 0x53, extended: true }]),
    ("Tecla Windows", &[Code { code: 0x5B, extended: true }]),
    ("Alt+Tab", &[LALT, plain(0x0F)]),
    ("Alt+F4", &[LALT, plain(0x3E)]),
    ("Ctrl+Alt+F1", &[LCTRL, LALT, plain(0x3B)]),
    ("Ctrl+Alt+F2", &[LCTRL, LALT, plain(0x3C)]),
];

/// What to send for one key press.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Translated {
    pub code: Code,
    /// `Some(s)`: the guest must see Shift in state `s` while this key goes down.
    pub force_shift: Option<bool>,
}

fn named(key: &str) -> Option<Code> {
    Some(match key {
        "escape" => plain(0x01),
        "backspace" => plain(0x0E),
        "tab" => plain(0x0F),
        "enter" => plain(0x1C),
        "space" => plain(0x39),
        "capslock" => plain(0x3A),
        "numlock" => plain(0x45),
        "scrolllock" => plain(0x46),
        "f1" => plain(0x3B),
        "f2" => plain(0x3C),
        "f3" => plain(0x3D),
        "f4" => plain(0x3E),
        "f5" => plain(0x3F),
        "f6" => plain(0x40),
        "f7" => plain(0x41),
        "f8" => plain(0x42),
        "f9" => plain(0x43),
        "f10" => plain(0x44),
        "f11" => plain(0x57),
        "f12" => plain(0x58),
        "up" => ext(0x48),
        "down" => ext(0x50),
        "left" => ext(0x4B),
        "right" => ext(0x4D),
        "home" => ext(0x47),
        "end" => ext(0x4F),
        "pageup" => ext(0x49),
        "pagedown" => ext(0x51),
        "insert" => ext(0x52),
        "delete" => ext(0x53),
        "menu" => ext(0x5D),
        _ => return None,
    })
}

/// A printable US-layout character: its key and whether it needs Shift.
fn us_char(c: char) -> Option<(Code, bool)> {
    const ROW_Q: &str = "qwertyuiop";
    const ROW_A: &str = "asdfghjkl";
    const ROW_Z: &str = "zxcvbnm";
    let lower = c.to_ascii_lowercase();
    if lower.is_ascii_lowercase() {
        let (row, base) = if let Some(i) = ROW_Q.find(lower) {
            (i, 0x10)
        } else if let Some(i) = ROW_A.find(lower) {
            (i, 0x1E)
        } else {
            (ROW_Z.find(lower)?, 0x2C)
        };
        return Some((plain(base + row as u8), c.is_ascii_uppercase()));
    }
    const DIGITS: &str = "1234567890";
    const SHIFTED_DIGITS: &str = "!@#$%^&*()";
    if let Some(i) = DIGITS.find(c) {
        return Some((plain(0x02 + i as u8), false));
    }
    if let Some(i) = SHIFTED_DIGITS.find(c) {
        return Some((plain(0x02 + i as u8), true));
    }
    let (code, shift) = match c {
        '-' => (0x0C, false),
        '_' => (0x0C, true),
        '=' => (0x0D, false),
        '+' => (0x0D, true),
        '[' => (0x1A, false),
        '{' => (0x1A, true),
        ']' => (0x1B, false),
        '}' => (0x1B, true),
        '\\' => (0x2B, false),
        '|' => (0x2B, true),
        ';' => (0x27, false),
        ':' => (0x27, true),
        '\'' => (0x28, false),
        '"' => (0x28, true),
        '`' => (0x29, false),
        '~' => (0x29, true),
        ',' => (0x33, false),
        '<' => (0x33, true),
        '.' => (0x34, false),
        '>' => (0x34, true),
        '/' => (0x35, false),
        '?' => (0x35, true),
        ' ' => (0x39, false),
        _ => return None,
    };
    Some((plain(code), shift))
}

fn single_char(s: &str) -> Option<char> {
    let mut it = s.chars();
    let c = it.next()?;
    it.next().is_none().then_some(c)
}

/// Translates a GPUI key press. `ctrl`/`alt` are the host modifier states; with either held,
/// the key name is used instead of the produced character (Ctrl+C is the C key, not "\x03").
pub fn translate(key: &str, key_char: Option<&str>, ctrl: bool, alt: bool) -> Option<Translated> {
    if let Some(code) = named(key) {
        return Some(Translated { code, force_shift: None });
    }
    if !ctrl && !alt {
        if let Some((code, shift)) = key_char.and_then(single_char).and_then(us_char) {
            return Some(Translated { code, force_shift: Some(shift) });
        }
    }
    let (code, _) = single_char(key).and_then(us_char)?;
    Some(Translated { code, force_shift: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_keys() {
        assert_eq!(translate("enter", Some("\n"), false, false).unwrap().code, plain(0x1C));
        assert_eq!(translate("up", None, false, false).unwrap().code, ext(0x48));
        assert_eq!(translate("f11", None, false, false).unwrap().code, plain(0x57));
        assert!(translate("shift", None, false, false).is_none());
    }

    #[test]
    fn typed_characters_win_over_key_names() {
        // Spanish layout: Shift+7 types "/" and the guest (US keymap) must receive "/" = key 0x35, no shift.
        let t = translate("7", Some("/"), false, false).unwrap();
        assert_eq!((t.code, t.force_shift), (plain(0x35), Some(false)));
        // "?" needs Shift on the US layout.
        let t = translate("'", Some("?"), false, false).unwrap();
        assert_eq!((t.code, t.force_shift), (plain(0x35), Some(true)));
        // AltGr+Q = "@" on es-ES.
        let t = translate("q", Some("@"), false, false).unwrap();
        assert_eq!((t.code, t.force_shift), (plain(0x03), Some(true)));
        // Uppercase letters.
        let t = translate("a", Some("A"), false, false).unwrap();
        assert_eq!((t.code, t.force_shift), (plain(0x1E), Some(true)));
        let t = translate("a", Some("a"), false, false).unwrap();
        assert_eq!((t.code, t.force_shift), (plain(0x1E), Some(false)));
    }

    #[test]
    fn ctrl_and_alt_use_the_key_name() {
        let t = translate("c", Some("c"), true, false).unwrap();
        assert_eq!((t.code, t.force_shift), (plain(0x2E), None));
        let t = translate("c", None, true, false).unwrap();
        assert_eq!(t.code, plain(0x2E));
    }

    #[test]
    fn unknown_characters_fall_back_or_drop() {
        // "ñ" has no US key: use the key name if it maps, else nothing.
        assert!(translate("ñ", Some("ñ"), false, false).is_none());
        assert_eq!(translate(";", Some("ñ"), false, false).unwrap().code, plain(0x27));
    }

    #[test]
    fn every_ascii_char_has_a_us_key() {
        for c in (0x20u8..0x7F).map(|b| b as char) {
            assert!(us_char(c).is_some(), "{c:?}");
        }
    }
}
