//! Keystroke -> VT byte sequences for the serial console.

/// Minimal description of a key press, decoupled from GPUI so it can be unit-tested.
pub struct Key<'a> {
    pub key: &'a str,
    pub key_char: Option<&'a str>,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

/// Returns the bytes to send to the guest, or `None` when the key produces nothing.
pub fn to_vt(k: &Key, app_cursor: bool) -> Option<Vec<u8>> {
    let csi = |c: char| -> Vec<u8> {
        if app_cursor { format!("\x1bO{c}").into_bytes() } else { format!("\x1b[{c}").into_bytes() }
    };
    let tilde = |n: u8| format!("\x1b[{n}~").into_bytes();
    let named: Option<Vec<u8>> = match k.key {
        "enter" => Some(b"\r".to_vec()),
        "backspace" => Some(vec![if k.ctrl { 0x08 } else { 0x7f }]),
        "tab" => Some(if k.shift { b"\x1b[Z".to_vec() } else { b"\t".to_vec() }),
        "escape" => Some(vec![0x1b]),
        "up" => Some(csi('A')),
        "down" => Some(csi('B')),
        "right" => Some(csi('C')),
        "left" => Some(csi('D')),
        "home" => Some(csi('H')),
        "end" => Some(csi('F')),
        "pageup" => Some(tilde(5)),
        "pagedown" => Some(tilde(6)),
        "insert" => Some(tilde(2)),
        "delete" => Some(tilde(3)),
        "f1" => Some(b"\x1bOP".to_vec()),
        "f2" => Some(b"\x1bOQ".to_vec()),
        "f3" => Some(b"\x1bOR".to_vec()),
        "f4" => Some(b"\x1bOS".to_vec()),
        "f5" => Some(tilde(15)),
        "f6" => Some(tilde(17)),
        "f7" => Some(tilde(18)),
        "f8" => Some(tilde(19)),
        "f9" => Some(tilde(20)),
        "f10" => Some(tilde(21)),
        "f11" => Some(tilde(23)),
        "f12" => Some(tilde(24)),
        _ => None,
    };
    if let Some(mut seq) = named {
        if k.alt && seq[0] != 0x1b {
            seq.insert(0, 0x1b);
        }
        return Some(seq);
    }
    if k.ctrl {
        let c = k.key.chars().next().filter(|_| k.key.chars().count() == 1)?;
        let b = match c.to_ascii_lowercase() {
            'a'..='z' => c.to_ascii_lowercase() as u8 - b'a' + 1,
            ' ' | '@' | '2' => 0,
            '[' | '3' => 0x1b,
            '\u{5c}' | '4' => 0x1c,
            ']' | '5' => 0x1d,
            '^' | '6' => 0x1e,
            '_' | '7' | '/' => 0x1f,
            '8' | '?' => 0x7f,
            _ => return None,
        };
        let mut v = vec![b];
        if k.alt {
            v.insert(0, 0x1b);
        }
        return Some(v);
    }
    let text = match k.key {
        "space" => " ",
        _ => k.key_char?,
    };
    if text.is_empty() {
        return None;
    }
    let mut v = text.as_bytes().to_vec();
    if k.alt {
        v.insert(0, 0x1b);
    }
    Some(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k<'a>(key: &'a str, ch: Option<&'a str>) -> Key<'a> {
        Key { key, key_char: ch, ctrl: false, alt: false, shift: false }
    }

    #[test]
    fn basics() {
        assert_eq!(to_vt(&k("enter", Some("\n")), false).unwrap(), b"\r");
        assert_eq!(to_vt(&k("backspace", None), false).unwrap(), [0x7f]);
        assert_eq!(to_vt(&k("a", Some("a")), false).unwrap(), b"a");
        assert_eq!(to_vt(&k("a", Some("A")), false).unwrap(), b"A");
        assert_eq!(to_vt(&k("space", Some(" ")), false).unwrap(), b" ");
        assert_eq!(to_vt(&k("up", None), false).unwrap(), b"\x1b[A");
        assert_eq!(to_vt(&k("up", None), true).unwrap(), b"\x1bOA");
        assert_eq!(to_vt(&k("delete", None), false).unwrap(), b"\x1b[3~");
        assert_eq!(to_vt(&k("ñ", Some("ñ")), false).unwrap(), "ñ".as_bytes());
        assert!(to_vt(&k("shift", None), false).is_none());
    }

    #[test]
    fn ctrl_and_alt() {
        let mut c = k("c", Some("c"));
        c.ctrl = true;
        assert_eq!(to_vt(&c, false).unwrap(), [3]);
        let mut d = k("d", None);
        d.ctrl = true;
        assert_eq!(to_vt(&d, false).unwrap(), [4]);
        let mut a = k("x", Some("x"));
        a.alt = true;
        assert_eq!(to_vt(&a, false).unwrap(), b"\x1bx");
    }
}
