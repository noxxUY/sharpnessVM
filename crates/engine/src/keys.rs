//! Names and characters to keys, for programs that type into a VM.

use std::thread::sleep;
use std::time::Duration;

use crate::client::Keyboard;

/// Scancode (set 1) of a key, and whether it has the `E0` prefix.
pub type Key = (u8, bool);

const SHIFT: Key = (0x2A, false);

/// A key by its name on a US keyboard, such as `enter`, `ctrl`, `f5`, `a` or `/`.
pub fn named(name: &str) -> Option<Key> {
    let name = name.to_lowercase();
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return character(c).map(|(code, _)| (code, false));
    }
    if let Some(n) = name.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()) {
        return match n {
            1..=10 => Some((0x3A + n, false)),
            11 | 12 => Some((0x4C + n, false)),
            _ => None,
        };
    }
    Some(match name.as_str() {
        "esc" | "escape" => (0x01, false),
        "backspace" => (0x0E, false),
        "tab" => (0x0F, false),
        "enter" | "return" => (0x1C, false),
        "ctrl" | "control" => (0x1D, false),
        "shift" => SHIFT,
        "alt" => (0x38, false),
        "space" => (0x39, false),
        "capslock" => (0x3A, false),
        "rightctrl" => (0x1D, true),
        "printscreen" | "print" => (0x37, true),
        "altgr" | "rightalt" => (0x38, true),
        "home" => (0x47, true),
        "up" => (0x48, true),
        "pageup" | "pgup" => (0x49, true),
        "left" => (0x4B, true),
        "right" => (0x4D, true),
        "end" => (0x4F, true),
        "down" => (0x50, true),
        "pagedown" | "pgdn" => (0x51, true),
        "insert" | "ins" => (0x52, true),
        "delete" | "del" => (0x53, true),
        "win" | "super" | "meta" | "cmd" => (0x5B, true),
        "menu" => (0x5D, true),
        _ => return None,
    })
}

/// The key of a character on a US keyboard, and whether it needs Shift. The guest decides what its keyboard means, so
/// with another layout set there the text comes out different.
pub fn character(c: char) -> Option<(u8, bool)> {
    const ROWS: [(u8, &str, &str); 4] = [
        (0x02, "1234567890-=", "!@#$%^&*()_+"),
        (0x10, "qwertyuiop[]", "QWERTYUIOP{}"),
        (0x1E, "asdfghjkl;'`", "ASDFGHJKL:\"~"),
        (0x2B, "\\zxcvbnm,./", "|ZXCVBNM<>?"),
    ];
    match c {
        ' ' => return Some((0x39, false)),
        '\n' => return Some((0x1C, false)),
        '\t' => return Some((0x0F, false)),
        _ => {}
    }
    ROWS.iter().find_map(|(first, plain, shifted)| {
        let find = |row: &str| row.chars().position(|x| x == c).map(|i| first + i as u8);
        find(plain).map(|k| (k, false)).or_else(|| find(shifted).map(|k| (k, true)))
    })
}

/// Presses `keys` together, in order, and lets them go in the opposite order.
pub fn press(keyboard: &Keyboard, keys: &[Key], hold: Duration) {
    for (code, extended) in keys {
        keyboard.key(*code, *extended, true);
    }
    sleep(hold);
    for (code, extended) in keys.iter().rev() {
        keyboard.key(*code, *extended, false);
    }
    sleep(hold);
}

/// Characters typed in one go. Windows drops what comes after a hundred events that no program has read yet, and a
/// character with Shift makes four.
const AT_ONCE: usize = 20;

/// Types `text`, which must only have characters that [`character`] knows. `caught_up` runs between parts of it, and
/// should return once the guest seems to have read the last one.
pub fn type_text(keyboard: &Keyboard, text: &str, mut caught_up: impl FnMut()) {
    let keys: Vec<_> = text.chars().filter_map(character).collect();
    for (i, part) in keys.chunks(AT_ONCE).enumerate() {
        if i > 0 {
            caught_up();
        }
        for &(code, shift) in part {
            let chord = [SHIFT, (code, false)];
            press(keyboard, &chord[usize::from(!shift)..], Duration::from_millis(10));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_characters() {
        for (name, key) in [("f1", (0x3B, false)), ("F10", (0x44, false)), ("f11", (0x57, false)), ("f12", (0x58, false)), ("Win", (0x5B, true)), ("a", (0x1E, false)), ("A", (0x1E, false)), ("/", (0x35, false)), ("5", (0x06, false))] {
            assert_eq!(named(name), Some(key), "{name}");
        }
        assert!(["f0", "f13", "hyper", "", "ñ"].iter().all(|n| named(n).is_none()));
        assert_eq!((character('?'), character('\\'), character('~'), character('é')), (Some((0x35, true)), Some((0x2B, false)), Some((0x29, true)), None));
        assert!((' '..='~').all(|c| character(c).is_some()));
    }
}
