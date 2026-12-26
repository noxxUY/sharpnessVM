//! Preferences of the program, kept as `key=value` lines in the folder of the machines.

use i18n::app::tr;
use std::path::PathBuf;

use gpui::{App, Global};
use i18n::Lang;
use library::language::{self, PREFERENCES};

use mcp::connect::Program;

use crate::brand::ThemeChoice;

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
            OnClose::Ask => tr("Preguntar"),
            OnClose::Keep => tr("Dejar la máquina encendida"),
            OnClose::Stop => tr("Detener la máquina"),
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
    /// `None` = the one of Windows.
    pub language: Option<Lang>,
    /// Programs for agents the user disconnected, in the order of `Program::ALL`. The others are connected by themselves.
    pub agents_off: [bool; 3],
}

impl Global for Prefs {}

impl Prefs {
    fn parse(text: &str) -> Self {
        let get = |key: &str| text.lines().find_map(|l| l.split_once('=').filter(|(k, _)| k.trim() == key).map(|(_, v)| v.trim()));
        Self {
            theme: get("theme").and_then(ThemeChoice::from_key).unwrap_or(ThemeChoice::System),
            on_close: get("on_close").and_then(|v| OnClose::ALL.into_iter().find(|c| c.key() == v)).unwrap_or(OnClose::Keep),
            language: language::chosen(text),
            agents_off: Program::ALL.map(|p| get("agents_off").is_some_and(|v| v.split(',').any(|k| k.trim() == p.key()))),
        }
    }

    fn text(&self) -> String {
        let off: Vec<_> = Program::ALL.into_iter().zip(self.agents_off).filter(|(_, off)| *off).map(|(p, _)| p.key()).collect();
        format!("theme={}\non_close={}\nlanguage={}\nagents_off={}\n", self.theme.key(), self.on_close.key(), self.language.map_or("windows", Lang::code), off.join(","))
    }
}

fn path() -> PathBuf {
    library::default_root().join(PREFERENCES)
}

pub fn load(cx: &mut App) {
    let prefs = Prefs::parse(&std::fs::read_to_string(path()).unwrap_or_default());
    i18n::set(prefs.language.unwrap_or_else(language::of_windows));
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
                for language in [None, Some(Lang::En)] {
                    for agents_off in [[false; 3], [true, false, true]] {
                        let p = Prefs { theme, on_close, language, agents_off };
                        assert_eq!(Prefs::parse(&p.text()), p);
                    }
                }
            }
        }
        let default = Prefs { theme: ThemeChoice::System, on_close: OnClose::Keep, language: None, agents_off: [false; 3] };
        assert_eq!(Prefs::parse(""), default);
        assert_eq!(Prefs::parse("theme=otro\nbasura\non_close"), default);
    }
}
