//! Keyboard capture, the logic half: what to do with each key event the low-level hook sees.
//!
//! While the guest screen is focused, `hook.rs` installs a `WH_KEYBOARD_LL` hook and feeds every event
//! to [`Capture::event`]. The result says whether Windows should still see the key (`Pass`) or the
//! guest takes it (`Swallow`), and which PS/2 set 1 codes to send. Nothing here touches Win32, so it is
//! unit-tested on its own. On Linux `host_linux.rs` feeds it the keys instead.
//!
//! Rules:
//! * Every key goes to the guest by its *hardware* scancode (`KBDLLHOOKSTRUCT.scanCode`, plus `E0` for
//!   extended keys), so Alt+Tab, the Windows keys, Ctrl+Esc, Alt+Esc and Alt+F4 reach the guest while
//!   captured. (Ctrl+Alt+Del is handled by Windows below the hook and cannot be captured.)
//! * Right Ctrl is the host key: it never reaches the guest. Pressed and released on its own it
//!   releases the capture; used together with another key it does nothing (those keys are dropped).
//! * Only keys whose press was swallowed get their release swallowed. A key that was already down when
//!   the capture began (a Shift held while clicking) has its release passed to Windows, otherwise the
//!   host would think it is still down.
//! * Events injected by other programs are not touched.

use std::collections::BTreeSet;

pub const VK_NUMLOCK: u32 = 0x90;
pub const VK_PAUSE: u32 = 0x13;
pub const VK_RCONTROL: u32 = 0xA3;

const LLKHF_EXTENDED: u32 = 0x01;
const LLKHF_INJECTED: u32 = 0x10;
const LLKHF_LOWER_IL_INJECTED: u32 = 0x02;
const LLKHF_UP: u32 = 0x80;

/// The fields of `KBDLLHOOKSTRUCT` the logic needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawKey {
    pub vk: u32,
    pub scan: u32,
    pub flags: u32,
}

impl RawKey {
    /// A key by its Linux code (`linux/input-event-codes.h`; X11 adds 8 to it).
    #[cfg(any(not(windows), test))]
    pub fn from_evdev(code: u32, down: bool) -> Self {
        let (scan, extended) = match code {
            1..=83 | 86..=88 => (code, false),
            89 => (0x73, false),
            92 => (0x79, false),
            93 => (0x70, false),
            94 => (0x7B, false),
            121 => (0x7E, false),
            124 => (0x7D, false),
            96 => (0x1C, true),
            97 => (0x1D, true),
            98 => (0x35, true),
            99 => (0x37, true),
            100 => (0x38, true),
            102..=104 => (0x47 + code - 102, true),
            105 => (0x4B, true),
            106 => (0x4D, true),
            107..=111 => (0x4F + code - 107, true),
            113 => (0x20, true),
            114 => (0x2E, true),
            115 => (0x30, true),
            125..=127 => (0x5B + code - 125, true),
            163 => (0x19, true),
            164 => (0x22, true),
            165 => (0x10, true),
            166 => (0x24, true),
            _ => (0, false),
        };
        let vk = match code {
            97 => VK_RCONTROL,
            119 => VK_PAUSE,
            _ => 0,
        };
        Self { vk, scan, flags: if extended { LLKHF_EXTENDED } else { 0 } | if down { 0 } else { LLKHF_UP } }
    }

    pub fn is_up(&self) -> bool {
        self.flags & LLKHF_UP != 0
    }
    pub fn is_extended(&self) -> bool {
        self.flags & LLKHF_EXTENDED != 0
    }
    pub fn is_injected(&self) -> bool {
        self.flags & (LLKHF_INJECTED | LLKHF_LOWER_IL_INJECTED) != 0
    }

    /// The PS/2 set 1 make code and `E0` flag of this key, or `None` for keys that have none
    /// (Pause, or scancodes outside the 7-bit range).
    pub fn ps2_code(&self) -> Option<(u8, bool)> {
        if self.vk == VK_PAUSE || self.scan == 0 || self.scan > 0x7F {
            return None;
        }
        // Windows flags NumLock as extended to tell it from Pause; the keyboard itself sends plain 0x45.
        let ext = self.is_extended() && self.vk != VK_NUMLOCK;
        Some((self.scan as u8, ext))
    }
}

/// What Windows should do with the event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// The guest got it: Windows must not see it.
    Swallow,
    /// Not ours: let Windows handle it normally.
    Pass,
}

/// Something for the caller to do besides returning the verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Out {
    /// Send this key to the guest's PS/2 keyboard.
    Send { code: u8, extended: bool, down: bool },
    /// The host key was pressed and released alone: give the keyboard back to the host.
    ReleaseCapture,
}

#[derive(Default)]
pub struct Capture {
    /// Keys whose press was swallowed and that are still down: `(scancode, extended)`.
    down: BTreeSet<(u8, bool)>,
    host_down: bool,
    /// Another key was pressed while the host key was down.
    host_used: bool,
}

impl Capture {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn event(&mut self, k: RawKey, out: &mut Vec<Out>) -> Verdict {
        if k.is_injected() {
            return Verdict::Pass;
        }
        if k.vk == VK_RCONTROL {
            return self.host_key(k, out);
        }
        let Some((code, extended)) = k.ps2_code() else {
            // A key the guest cannot be given (Pause): do not let it do host things either.
            return if k.is_up() { Verdict::Pass } else { Verdict::Swallow };
        };
        let id = (code, extended);
        if !k.is_up() {
            if self.host_down {
                // Host key combination: nothing reaches the guest.
                self.host_used = true;
                return Verdict::Swallow;
            }
            self.down.insert(id);
            out.push(Out::Send { code, extended, down: true });
            Verdict::Swallow
        } else if self.down.remove(&id) {
            out.push(Out::Send { code, extended, down: false });
            Verdict::Swallow
        } else {
            Verdict::Pass
        }
    }

    fn host_key(&mut self, k: RawKey, out: &mut Vec<Out>) -> Verdict {
        if !k.is_up() {
            if !self.host_down {
                self.host_down = true;
                self.host_used = false;
            }
            return Verdict::Swallow;
        }
        let was_down = std::mem::take(&mut self.host_down);
        if was_down {
            if !self.host_used {
                out.push(Out::ReleaseCapture);
            }
            Verdict::Swallow
        } else {
            // Pressed before the capture began: Windows must see this release.
            Verdict::Pass
        }
    }

    /// Releases every key the guest believes is down (capture ended). Returns the break codes.
    pub fn release_all(&mut self, out: &mut Vec<Out>) {
        for (code, extended) in std::mem::take(&mut self.down) {
            out.push(Out::Send { code, extended, down: false });
        }
        self.host_down = false;
        self.host_used = false;
    }

    #[cfg(test)]
    pub fn held(&self) -> usize {
        self.down.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOWN: u32 = 0;
    fn key(vk: u32, scan: u32, flags: u32) -> RawKey {
        RawKey { vk, scan, flags }
    }
    fn press(c: &mut Capture, k: RawKey) -> (Verdict, Vec<Out>) {
        let mut o = Vec::new();
        let v = c.event(k, &mut o);
        (v, o)
    }
    fn send(code: u8, extended: bool, down: bool) -> Out {
        Out::Send { code, extended, down }
    }

    #[test]
    fn linux_codes_name_the_same_keys() {
        let set1 = |code| RawKey::from_evdev(code, true).ps2_code();
        // A, F11, F12, the key next to the left Shift, keypad 6 and right arrow.
        assert_eq!([30, 87, 88, 86, 77, 106].map(set1), [(0x1E, false), (0x57, false), (0x58, false), (0x56, false), (0x4D, false), (0x4D, true)].map(Some));
        // Home, Page Up, End, Delete, AltGr, the logo key, the menu key.
        assert_eq!([102, 104, 107, 111, 100, 125, 127].map(set1), [0x47, 0x49, 0x4F, 0x53, 0x38, 0x5B, 0x5D].map(|c| Some((c, true))));
        assert_eq!([69, 119, 0, 240].map(set1), [Some((0x45, false)), None, None, None]);
        let mut c = Capture::new();
        press(&mut c, RawKey::from_evdev(97, true));
        assert_eq!(press(&mut c, RawKey::from_evdev(97, false)).1, vec![Out::ReleaseCapture]);
    }

    const LALT: (u32, u32) = (0xA4, 0x38);
    const TAB: (u32, u32) = (0x09, 0x0F);

    #[test]
    fn alt_tab_goes_to_the_guest_not_to_windows() {
        let mut c = Capture::new();
        assert_eq!(press(&mut c, key(LALT.0, LALT.1, 0x20)), (Verdict::Swallow, vec![send(0x38, false, true)]));
        assert_eq!(press(&mut c, key(TAB.0, TAB.1, 0x20)), (Verdict::Swallow, vec![send(0x0F, false, true)]));
        assert_eq!(press(&mut c, key(TAB.0, TAB.1, 0x20 | LLKHF_UP)), (Verdict::Swallow, vec![send(0x0F, false, false)]));
        assert_eq!(press(&mut c, key(LALT.0, LALT.1, LLKHF_UP)), (Verdict::Swallow, vec![send(0x38, false, false)]));
        assert_eq!(c.held(), 0);
    }

    #[test]
    fn windows_key_ctrl_esc_alt_esc_alt_f4_are_forwarded() {
        let mut c = Capture::new();
        // Left Windows: extended 0x5B -> E0 5B.
        assert_eq!(press(&mut c, key(0x5B, 0x5B, LLKHF_EXTENDED)), (Verdict::Swallow, vec![send(0x5B, true, true)]));
        assert_eq!(press(&mut c, key(0x5B, 0x5B, LLKHF_EXTENDED | LLKHF_UP)), (Verdict::Swallow, vec![send(0x5B, true, false)]));
        // Ctrl+Esc.
        press(&mut c, key(0xA2, 0x1D, DOWN));
        assert_eq!(press(&mut c, key(0x1B, 0x01, DOWN)).1, vec![send(0x01, false, true)]);
        // Alt+F4.
        press(&mut c, key(LALT.0, LALT.1, 0x20));
        assert_eq!(press(&mut c, key(0x73, 0x3E, 0x20)), (Verdict::Swallow, vec![send(0x3E, false, true)]));
    }

    #[test]
    fn extended_keys_keep_their_e0_prefix() {
        let mut c = Capture::new();
        // Right arrow (E0 4D) and the keypad 6 (plain 4D) are different keys.
        assert_eq!(press(&mut c, key(0x27, 0x4D, LLKHF_EXTENDED)).1, vec![send(0x4D, true, true)]);
        assert_eq!(press(&mut c, key(0x66, 0x4D, DOWN)).1, vec![send(0x4D, false, true)]);
        // Right Alt (AltGr) is E0 38.
        assert_eq!(press(&mut c, key(0xA5, 0x38, LLKHF_EXTENDED)).1, vec![send(0x38, true, true)]);
    }

    #[test]
    fn numlock_is_not_extended_for_the_guest_and_pause_is_dropped() {
        let mut c = Capture::new();
        assert_eq!(press(&mut c, key(VK_NUMLOCK, 0x45, LLKHF_EXTENDED)).1, vec![send(0x45, false, true)]);
        let (v, o) = press(&mut c, key(VK_PAUSE, 0x45, DOWN));
        assert_eq!((v, o.len()), (Verdict::Swallow, 0));
        assert_eq!(press(&mut c, key(VK_PAUSE, 0x45, LLKHF_UP)).0, Verdict::Pass);
    }

    #[test]
    fn host_key_alone_releases_and_never_reaches_the_guest() {
        let mut c = Capture::new();
        let rctrl = |f| key(VK_RCONTROL, 0x1D, LLKHF_EXTENDED | f);
        assert_eq!(press(&mut c, rctrl(DOWN)), (Verdict::Swallow, vec![]));
        // Auto-repeat of the held key changes nothing.
        assert_eq!(press(&mut c, rctrl(DOWN)), (Verdict::Swallow, vec![]));
        assert_eq!(press(&mut c, rctrl(LLKHF_UP)), (Verdict::Swallow, vec![Out::ReleaseCapture]));
    }

    #[test]
    fn host_key_combinations_do_not_release_and_drop_the_other_key() {
        let mut c = Capture::new();
        let rctrl = |f| key(VK_RCONTROL, 0x1D, LLKHF_EXTENDED | f);
        press(&mut c, rctrl(DOWN));
        assert_eq!(press(&mut c, key(0x58, 0x2D, DOWN)), (Verdict::Swallow, vec![]));
        assert_eq!(press(&mut c, rctrl(LLKHF_UP)), (Verdict::Swallow, vec![]));
        assert_eq!(c.held(), 0);
        // The dropped key's release is not ours either (it was never swallowed as a press).
        assert_eq!(press(&mut c, key(0x58, 0x2D, LLKHF_UP)).0, Verdict::Pass);
    }

    #[test]
    fn host_key_held_from_before_the_capture_does_not_release_it() {
        let mut c = Capture::new();
        // The user clicked the screen with Right Ctrl down: its release belongs to Windows.
        assert_eq!(press(&mut c, key(VK_RCONTROL, 0x1D, LLKHF_EXTENDED | LLKHF_UP)), (Verdict::Pass, vec![]));
    }

    #[test]
    fn releases_of_keys_pressed_before_the_capture_pass_through() {
        let mut c = Capture::new();
        // Shift was already down when the capture started.
        assert_eq!(press(&mut c, key(0xA0, 0x2A, LLKHF_UP)), (Verdict::Pass, vec![]));
    }

    #[test]
    fn release_all_sends_breaks_for_held_keys_only() {
        let mut c = Capture::new();
        press(&mut c, key(LALT.0, LALT.1, 0x20));
        press(&mut c, key(0x27, 0x4D, LLKHF_EXTENDED));
        press(&mut c, key(0x41, 0x1E, DOWN));
        press(&mut c, key(0x41, 0x1E, LLKHF_UP));
        let mut o = Vec::new();
        c.release_all(&mut o);
        o.sort_by_key(|x| format!("{x:?}"));
        assert_eq!(o, vec![send(0x38, false, false), send(0x4D, true, false)]);
        assert_eq!(c.held(), 0);
        // Their real releases now go to Windows.
        assert_eq!(press(&mut c, key(LALT.0, LALT.1, LLKHF_UP)).0, Verdict::Pass);
    }

    #[test]
    fn injected_events_are_left_alone() {
        let mut c = Capture::new();
        assert_eq!(press(&mut c, key(0x41, 0x1E, LLKHF_INJECTED)), (Verdict::Pass, vec![]));
        assert_eq!(press(&mut c, key(VK_RCONTROL, 0x1D, LLKHF_INJECTED | LLKHF_UP)), (Verdict::Pass, vec![]));
    }

    #[test]
    fn scancodes_without_a_ps2_equivalent_are_dropped() {
        assert_eq!(key(0x41, 0, DOWN).ps2_code(), None);
        assert_eq!(key(0xFF, 0xE1, DOWN).ps2_code(), None);
        assert_eq!(key(0x41, 0x1E, DOWN).ps2_code(), Some((0x1E, false)));
    }
}
