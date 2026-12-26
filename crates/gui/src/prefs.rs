//! Preferences of the program, kept as `key=value` lines in the folder of the machines.

use std::path::PathBuf;

use gpui::{App, Global};

use crate::brand::ThemeChoice;

const FILE: &str = "preferences.txt";

/// What closing a window does to the machines that are on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OnClose {
    Ask,
    Keep,
    Stop,
}

impl OnClose {
    pub const ALL: [OnClose; 3] = [OnClose::Ask, OnClose::Keep, OnClose::Stop];

    pub fn label(self) -> &'static str {
        match self {
            OnClose::Ask => "Preguntar",
            OnClose::Keep => "Dejar la máquina encendida",
            OnClose::Stop => "Detener la máquina",
        }
    }

    fn key(self) -> &'static str {
        match self {
            OnClose::Ask => "ask",
            OnClose::Keep => "keep",
            OnClose::Stop => "stop",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Prefs {
    pub theme: ThemeChoice,
    pub on_close: OnClose,
}

impl Global for Prefs {}

impl Prefs {
    fn parse(text: &str) -> Self {
        let get = |key: &str| text.lines().find_map(|l| l.split_once('=').filter(|(k, _)| k.trim() == key).map(|(_, v)| v.trim()));
        Self {
            theme: get("theme").and_then(ThemeChoice::from_key).unwrap_or(ThemeChoice::System),
            on_close: get("on_close").and_then(|v| OnClose::ALL.into_iter().find(|c| c.key() == v)).unwrap_or(OnClose::Keep),
        }
    }

    fn text(&self) -> String {
        format!("theme={}\non_close={}\n", self.theme.key(), self.on_close.key())
    }
}

fn path() -> PathBuf {
    library::default_root().join(FILE)
}

pub fn load(cx: &mut App) {
    let prefs = Prefs::parse(&std::fs::read_to_string(path()).unwrap_or_default());
    cx.set_global(prefs);
}

pub fn get(cx: &App) -> Prefs {
    *cx.global::<Prefs>()
}

/// Changes the preferences and saves them.
pub fn set(cx: &mut App, change: impl FnOnce(&mut Prefs)) {
    let mut p = get(cx);
    change(&mut p);
    cx.set_global(p);
    if let Err(e) = library::write_atomic(&path(), p.text().as_bytes()) {
        log::warn!("the preferences were not saved: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survive_the_file_and_tolerate_garbage() {
        for theme in ThemeChoice::ALL {
            for on_close in OnClose::ALL {
                let p = Prefs { theme, on_close };
                assert_eq!(Prefs::parse(&p.text()), p);
            }
        }
        let default = Prefs { theme: ThemeChoice::System, on_close: OnClose::Keep };
        assert_eq!(Prefs::parse(""), default);
        assert_eq!(Prefs::parse("theme=otro\nbasura\non_close"), default);
    }
}
