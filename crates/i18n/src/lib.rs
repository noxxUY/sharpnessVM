//! The languages of SharpnessVM, for the firmware and for the app.
//!
//! The Spanish text is the key: `tr("Guardar")` is that text in the current language. [`firmware`] and [`app`] have a
//! table each, one row per text, and the tests check that every text in the code has its row.
#![cfg_attr(not(test), no_std)]

extern crate alloc;

use alloc::string::String;
use core::fmt::{Display, Write};

mod app_texts;
mod firmware_texts;

/// In the order of the columns of the tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Es,
    En,
    Pt,
    Fr,
    De,
    It,
}

/// A text in every language.
type Row = [&'static str; Lang::ALL.len()];

impl Lang {
    pub const ALL: [Lang; 6] = [Lang::Es, Lang::En, Lang::Pt, Lang::Fr, Lang::De, Lang::It];

    /// What the language calls itself.
    pub fn name(self) -> &'static str {
        ["Español", "English", "Português", "Français", "Deutsch", "Italiano"][self as usize]
    }

    pub fn code(self) -> &'static str {
        ["es", "en", "pt", "fr", "de", "it"][self as usize]
    }

    /// From a code such as `es` or a locale such as `es-AR`.
    pub fn from_code(code: &str) -> Option<Lang> {
        let main = code.split(['-', '_']).next()?;
        Lang::ALL.into_iter().find(|l| l.code().eq_ignore_ascii_case(main))
    }

    /// The first of the user's languages that there is, or English.
    pub fn best<'a>(locales: impl IntoIterator<Item = &'a str>) -> Lang {
        locales.into_iter().find_map(Lang::from_code).unwrap_or(Lang::En)
    }

    /// 1,5 or 1.5.
    pub fn decimal(self) -> char {
        if self == Lang::En { '.' } else { ',' }
    }
}

#[cfg(not(test))]
mod state {
    use core::sync::atomic::{AtomicU8, Ordering::Relaxed};
    static CURRENT: AtomicU8 = AtomicU8::new(0);
    pub fn get() -> usize {
        CURRENT.load(Relaxed) as usize
    }
    pub fn set(n: usize) {
        CURRENT.store(n as u8, Relaxed);
    }
}

#[cfg(test)]
mod state {
    // Tests run at the same time.
    std::thread_local!(static CURRENT: core::cell::Cell<usize> = const { core::cell::Cell::new(0) });
    pub fn get() -> usize {
        CURRENT.get()
    }
    pub fn set(n: usize) {
        CURRENT.set(n);
    }
}

pub fn current() -> Lang {
    Lang::ALL[state::get()]
}

pub fn set(lang: Lang) {
    state::set(lang as usize);
}

fn find(table: &'static [Row], text: &'static str) -> &'static str {
    match current() {
        Lang::Es => text,
        l => table.iter().find(|r| r[0] == text).map_or(text, |r| r[l as usize]),
    }
}

/// Puts `args` in the places marked `{}`, in order.
pub fn fill(text: &str, args: &[&dyn Display]) -> String {
    let mut out = String::new();
    let mut args = args.iter();
    let mut parts = text.split("{}");
    out.push_str(parts.next().unwrap_or(""));
    for p in parts {
        if let Some(a) = args.next() {
            let _ = write!(out, "{a}");
        }
        out.push_str(p);
    }
    out
}

/// The texts of the firmware.
pub mod firmware {
    pub fn tr(text: &'static str) -> &'static str {
        super::find(super::firmware_texts::TEXTS, text)
    }
}

/// The texts of the app and of what runs on the PC.
pub mod app {
    pub fn tr(text: &'static str) -> &'static str {
        super::find(super::app_texts::TEXTS, text)
    }
}

/// `trf!("Hay {} de {}", a, b)`: a text with values in it. Uses the `tr` in scope.
#[macro_export]
macro_rules! trf {
    ($text:literal $(, $arg:expr)* $(,)?) => {
        $crate::fill(tr($text), &[$(&$arg),*])
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::path::Path;

    /// The texts inside `tr("…")` and `trf!("…")` of the sources under `dir`.
    fn used(dir: &Path, out: &mut BTreeSet<String>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                used(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                let code = std::fs::read_to_string(&p).unwrap();
                for call in ["tr(", "trf!("] {
                    for (at, _) in code.match_indices(call) {
                        let whole = !code[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_');
                        if let Some(rest) = code[at + call.len()..].trim_start().strip_prefix('"').filter(|_| whole) {
                            out.insert(literal(rest));
                        }
                    }
                }
            }
        }
    }

    fn literal(code: &str) -> String {
        let (mut out, mut chars) = (String::new(), code.chars());
        while let Some(c) = chars.next() {
            match c {
                '"' => break,
                '\\' => match chars.next() {
                    Some('n') => out.push('\n'),
                    Some(c) => out.push(c),
                    None => break,
                },
                c => out.push(c),
            }
        }
        out
    }

    fn check(table: &[Row], dirs: &[&str]) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut code = BTreeSet::new();
        dirs.iter().for_each(|d| used(&root.join(d), &mut code));
        let keys: BTreeSet<String> = table.iter().map(|r| r[0].to_string()).collect();
        let missing: Vec<_> = code.difference(&keys).collect();
        assert!(missing.is_empty(), "without translation: {missing:#?}");
        assert_eq!(keys.len(), table.len(), "a text is twice in the table");
        for r in table {
            for t in r {
                assert!(!t.is_empty(), "{:?}", r[0]);
                assert_eq!(t.matches("{}").count(), r[0].matches("{}").count(), "{t:?}");
                assert_eq!(t.matches('\n').count(), r[0].matches('\n').count(), "{t:?}");
            }
        }
        // Texts of constants are translated where they are shown, so they only have to be somewhere in the code.
        let mut all = String::new();
        fn read(dir: &Path, all: &mut String) {
            for e in std::fs::read_dir(dir).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() { read(&p, all) } else if p.extension().is_some_and(|x| x == "rs") { all.push_str(&std::fs::read_to_string(&p).unwrap()) }
            }
        }
        dirs.iter().for_each(|d| read(&root.join(d), &mut all));
        let unused: Vec<_> = keys.iter().filter(|k| !all.contains(&format!("\"{}\"", k.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n")))).collect();
        assert!(unused.is_empty(), "nobody uses: {unused:#?}");
    }

    #[test]
    fn the_firmware_is_translated() {
        check(firmware_texts::TEXTS, &["firmware/fw/src", "firmware/fwcore/src"]);
    }

    #[test]
    fn the_app_is_translated() {
        check(app_texts::TEXTS, &["gui/src", "library/src", "engine/src"]);
    }

    #[test]
    fn choosing_and_filling() {
        assert_eq!(Lang::best(["ja-JP", "pt-BR", "en-US"]), Lang::Pt);
        assert_eq!((Lang::best(["ja-JP"]), Lang::best([])), (Lang::En, Lang::En));
        assert_eq!(fill("{} de {}", &[&1, &"b{}"]), "1 de b{}");
        set(Lang::De);
        assert_eq!((firmware::tr("Salir"), firmware::tr("no está")), ("Beenden", "no está"));
    }
}
