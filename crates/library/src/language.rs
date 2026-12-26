//! The language of the app, and of the firmware of the VMs unless they have their own.

use i18n::Lang;

/// Preferences of the app, `key=value` lines in the folder of the machines.
pub const PREFERENCES: &str = "preferences.txt";

/// The first language of the system's own list that there is here, or English.
#[cfg(unix)]
pub fn of_system() -> Lang {
    let var = |name| std::env::var(name).ok().filter(|v| !v.is_empty());
    of_variables(var("LANGUAGE"), var("LC_ALL").or_else(|| var("LC_MESSAGES")).or_else(|| var("LANG")))
}

/// `LANGUAGE` is a list, `es_UY:pt`, that counts only with a locale other than C. The locale is like `es_UY.UTF-8`.
#[cfg(any(unix, test))]
fn of_variables(list: Option<String>, locale: Option<String>) -> Lang {
    let locale = locale.unwrap_or_default().split(['.', '@']).next().unwrap_or_default().replace('_', "-");
    if matches!(locale.as_str(), "" | "C" | "POSIX") {
        return Lang::En;
    }
    let list = list.unwrap_or_default().replace('_', "-");
    Lang::best(list.split(':').chain([locale.as_str()]))
}

/// The first language of the system's own list that there is here, or English.
#[cfg(windows)]
pub fn of_system() -> Lang {
    use windows::Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME};
    use windows::core::PWSTR;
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

/// What the preferences say; `None` = the one of the system.
pub fn chosen(preferences: &str) -> Option<Lang> {
    preferences.lines().filter_map(|l| l.split_once('=')).find(|(k, _)| k.trim() == "language").and_then(|(_, v)| Lang::from_code(v.trim()))
}

/// The one to use now, in every program of SharpnessVM.
pub fn current() -> Lang {
    let text = std::fs::read_to_string(crate::default_root().join(PREFERENCES)).unwrap_or_default();
    chosen(&text).unwrap_or_else(of_system)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_preference_wins() {
        assert_eq!(chosen("theme=dark\nlanguage=pt\n"), Some(Lang::Pt));
        assert_eq!((chosen("language=windows\n"), chosen("")), (None, None));
        of_system();
    }

    #[test]
    fn linux_locales() {
        let of = |list: &str, locale: &str| of_variables(Some(list.into()), Some(locale.into()));
        assert_eq!(of("", "es_UY.UTF-8"), Lang::Es);
        assert_eq!(of("xx:pt_BR:es", "es_UY.UTF-8"), Lang::Pt);
        assert_eq!((of("es", "C.UTF-8"), of_variables(None, None)), (Lang::En, Lang::En));
    }
}
