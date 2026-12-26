//! The language of the app, and of the firmware of the VMs unless they have their own.

use i18n::Lang;
use windows::Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME};
use windows::core::PWSTR;

/// Preferences of the app, `key=value` lines in the folder of the machines.
pub const PREFERENCES: &str = "preferences.txt";

/// The first language of Windows' own list that there is here, or English.
pub fn of_windows() -> Lang {
    let (mut count, mut len) = (0, 0);
    // SAFETY: the first call only asks for the length, and the second writes no more than that.
    let names = unsafe {
        let _ = GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, None, &mut len);
        let mut names = vec![0u16; len as usize];
        match GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, Some(PWSTR(names.as_mut_ptr())), &mut len) {
            Ok(()) => names,
            Err(_) => vec![],
        }
    };
    let names = String::from_utf16_lossy(&names);
    Lang::best(names.split('\0').filter(|n| !n.is_empty()))
}

/// What the preferences say; `None` = the one of Windows.
pub fn chosen(preferences: &str) -> Option<Lang> {
    preferences.lines().filter_map(|l| l.split_once('=')).find(|(k, _)| k.trim() == "language").and_then(|(_, v)| Lang::from_code(v.trim()))
}

/// The one to use now, in every program of SharpnessVM.
pub fn current() -> Lang {
    let text = std::fs::read_to_string(crate::default_root().join(PREFERENCES)).unwrap_or_default();
    chosen(&text).unwrap_or_else(of_windows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_preference_wins() {
        assert_eq!(chosen("theme=dark\nlanguage=pt\n"), Some(Lang::Pt));
        assert_eq!((chosen("language=windows\n"), chosen("")), (None, None));
        of_windows();
    }
}
