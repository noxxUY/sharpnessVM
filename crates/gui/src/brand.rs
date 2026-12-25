//! Brand assets, themes and the saw mark (the source of the assets is `docs/brand`).

use std::borrow::Cow;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{Animation, AnimationExt, AnyElement, App, AssetSource, Global, Hsla, Pixels, SharedString, WindowAppearance, div, px, relative, rgb, svg};
use gpui_component::{Theme, ThemeMode};

use crate::prefs;

/// Colors of a theme by role. Contrast between the pairs that meet on screen is checked by the tests.
#[derive(Clone, Copy)]
pub struct Palette {
    dark: bool,
    background: u32,
    /// Toolbars, list of machines, menus and dialogs.
    panel: u32,
    hover: u32,
    line: u32,
    /// Border of fields and checkboxes.
    field: u32,
    text: u32,
    muted: u32,
    /// The main action of a view, focus and sliders.
    accent: u32,
    accent_hover: u32,
    on_accent: u32,
    /// Selected row.
    selected: u32,
    /// A machine that is on.
    on: u32,
    warning: u32,
    danger: u32,
}

const LIGHT: Palette = Palette {
    dark: false,
    background: 0xFFFFFF,
    panel: 0xF6F7F7,
    hover: 0xECEEEE,
    line: 0xDCDFDF,
    field: 0x868C8C,
    text: 0x1A1D1D,
    muted: 0x5B6262,
    accent: 0x1F2424,
    accent_hover: 0x3A4141,
    on_accent: 0xFFFFFF,
    selected: 0xE1E5E5,
    on: 0x0B7A53,
    warning: 0x8A5A00,
    danger: 0xC0322B,
};

const DARK: Palette = Palette {
    dark: true,
    background: 0x1B1D1F,
    panel: 0x232628,
    hover: 0x2E3235,
    line: 0x363B3F,
    field: 0x7B858C,
    text: 0xECEFF1,
    muted: 0xA9B1B6,
    accent: 0xECEFF1,
    accent_hover: 0xFFFFFF,
    on_accent: 0x1B1D1F,
    selected: 0x3A4044,
    on: 0x5FD39A,
    warning: 0xF2C14E,
    danger: 0xF0857D,
};

const FOREST: Palette = Palette {
    dark: true,
    background: 0x0A1F1A,
    panel: 0x0F2A23,
    hover: 0x163A31,
    line: 0x1D463B,
    field: 0x5E8A7C,
    text: 0xEEF7F2,
    muted: 0x9DBDB0,
    accent: 0xC4F7D2,
    accent_hover: 0xDDFBE5,
    on_accent: 0x0A1F1A,
    selected: 0x00513F,
    on: 0xC4F7D2,
    warning: 0xF2C14E,
    danger: 0xF59A92,
};

const MINT: Palette = Palette {
    dark: false,
    background: 0xF4FBF6,
    panel: 0xE6F5EA,
    hover: 0xD8EEDF,
    line: 0xC2DFCC,
    field: 0x5F8A74,
    text: 0x0A1F1A,
    muted: 0x45655A,
    accent: 0x00513F,
    accent_hover: 0x0B6B54,
    on_accent: 0xFFFFFF,
    selected: 0xC4F7D2,
    on: 0x00704F,
    warning: 0x805200,
    danger: 0xB3261E,
};

const OCEAN: Palette = Palette {
    dark: true,
    background: 0x0E1824,
    panel: 0x142131,
    hover: 0x1D2E43,
    line: 0x27394F,
    field: 0x66809C,
    text: 0xEAF1F8,
    muted: 0x9DB1C6,
    accent: 0x8CC4FF,
    accent_hover: 0xB0D7FF,
    on_accent: 0x0E1824,
    selected: 0x1B426B,
    on: 0x6FDBA8,
    warning: 0xF2C14E,
    danger: 0xF59A92,
};

const PLUM: Palette = Palette {
    dark: true,
    background: 0x1C1420,
    panel: 0x261B2B,
    hover: 0x34253B,
    line: 0x412F49,
    field: 0x8B7396,
    text: 0xF5EEF7,
    muted: 0xBBA8C3,
    accent: 0xE9B8F5,
    accent_hover: 0xF4D5FB,
    on_accent: 0x1C1420,
    selected: 0x56306A,
    on: 0x7FDDAE,
    warning: 0xF2C14E,
    danger: 0xF59A92,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ThemeChoice {
    /// Light or dark, as Windows is set.
    System,
    Light,
    Dark,
    Forest,
    Mint,
    Ocean,
    Plum,
}

impl ThemeChoice {
    pub const ALL: [ThemeChoice; 7] = [
        ThemeChoice::System,
        ThemeChoice::Light,
        ThemeChoice::Dark,
        ThemeChoice::Forest,
        ThemeChoice::Mint,
        ThemeChoice::Ocean,
        ThemeChoice::Plum,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ThemeChoice::System => "Como Windows",
            ThemeChoice::Light => "Claro",
            ThemeChoice::Dark => "Oscuro",
            ThemeChoice::Forest => "Bosque",
            ThemeChoice::Mint => "Menta",
            ThemeChoice::Ocean => "Océano",
            ThemeChoice::Plum => "Ciruela",
        }
    }

    /// Name in the preferences file.
    pub fn key(self) -> &'static str {
        match self {
            ThemeChoice::System => "system",
            ThemeChoice::Light => "light",
            ThemeChoice::Dark => "dark",
            ThemeChoice::Forest => "forest",
            ThemeChoice::Mint => "mint",
            ThemeChoice::Ocean => "ocean",
            ThemeChoice::Plum => "plum",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.key() == key.trim())
    }

    fn palette(self, system_dark: bool) -> Palette {
        match self {
            ThemeChoice::System if system_dark => DARK,
            ThemeChoice::System | ThemeChoice::Light => LIGHT,
            ThemeChoice::Dark => DARK,
            ThemeChoice::Forest => FOREST,
            ThemeChoice::Mint => MINT,
            ThemeChoice::Ocean => OCEAN,
            ThemeChoice::Plum => PLUM,
        }
    }
}

struct Current {
    palette: Palette,
}

impl Global for Current {}

/// The brand files on top of the component library's icons.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        let own: &'static [u8] = match path {
            "brand/logo.svg" => include_bytes!("../assets/brand/logo.svg"),
            "brand/saw.svg" => include_bytes!("../assets/brand/saw.svg"),
            "brand/saw-off.svg" => include_bytes!("../assets/brand/saw-off.svg"),
            "brand/saw-pause.svg" => include_bytes!("../assets/brand/saw-pause.svg"),
            _ => return gpui_kit_assets::AllAssets.load(path),
        };
        Ok(Some(Cow::Borrowed(own)))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        gpui_kit_assets::AllAssets.list(path)
    }
}

/// Applies the theme of the preferences. Call after `gpui_component::init` and `prefs::load`.
pub fn init(cx: &mut App) {
    apply(prefs::get(cx).theme, cx);
}

/// Applies `choice` and remembers it.
pub fn choose(choice: ThemeChoice, cx: &mut App) {
    prefs::set(cx, |p| p.theme = choice);
    apply(choice, cx);
}

/// Background, panel, main action and "on" colors of a theme, to show it before choosing it.
pub fn swatch(choice: ThemeChoice, cx: &App) -> (Hsla, Hsla, Hsla, Hsla) {
    let p = choice.palette(system_dark(cx));
    let c = |v: u32| Hsla::from(rgb(v));
    (c(p.background), c(p.panel), c(p.accent), c(p.on))
}

fn system_dark(cx: &App) -> bool {
    matches!(cx.window_appearance(), WindowAppearance::Dark | WindowAppearance::VibrantDark)
}

/// Windows switched between light and dark.
pub fn system_changed(cx: &mut App) {
    if prefs::get(cx).theme == ThemeChoice::System {
        apply(ThemeChoice::System, cx);
    }
}

fn apply(choice: ThemeChoice, cx: &mut App) {
    let p = choice.palette(system_dark(cx));
    cx.set_global(Current { palette: p });
    Theme::change(if p.dark { ThemeMode::Dark } else { ThemeMode::Light }, None, cx);
    Theme::update(cx, |t| {
        t.radius = px(4.0);
        t.radius_lg = px(6.0);
        t.font_size = px(14.0);
        let c = |v: u32| Hsla::from(rgb(v));
        let k = &mut t.colors;
        k.background = c(p.background);
        k.foreground = c(p.text);
        k.muted = c(p.hover);
        k.muted_foreground = c(p.muted);
        k.border = c(p.line);
        k.input = c(p.field);
        k.ring = c(p.accent);
        k.caret = c(p.accent);
        k.selection = c(p.selected);
        k.popover = c(p.panel);
        k.popover_foreground = c(p.text);
        k.sidebar = c(p.panel);
        k.sidebar_foreground = c(p.text);
        k.sidebar_border = c(p.line);
        k.list = c(p.panel);
        k.list_active = c(p.selected);
        k.list_active_border = c(p.accent);
        k.list_hover = c(p.hover);
        k.accent = c(p.hover);
        k.accent_foreground = c(p.text);
        k.success = c(p.on);
        k.warning = c(p.warning);
        k.group_box = c(p.panel);
        k.tab_bar = c(p.background);
        k.tab = c(p.background);
        k.tab_bar_segmented = c(p.selected);
        k.tab_active = c(p.background);
        k.tab_foreground = c(p.muted);
        k.tab_active_foreground = c(p.text);
        k.slider_bar = c(p.accent);
        k.slider_thumb = c(p.background);
        k.window_border = c(p.line);
        for (slot, v) in [
            (&mut k.primary, p.accent),
            (&mut k.button_primary, p.accent),
            (&mut k.primary_hover, p.accent_hover),
            (&mut k.button_primary_hover, p.accent_hover),
            (&mut k.primary_active, p.accent),
            (&mut k.button_primary_active, p.accent),
            (&mut k.primary_foreground, p.on_accent),
            (&mut k.button_primary_foreground, p.on_accent),
            (&mut k.secondary, p.hover),
            (&mut k.button, p.hover),
            (&mut k.button_secondary, p.hover),
            (&mut k.secondary_hover, p.line),
            (&mut k.button_hover, p.line),
            (&mut k.button_secondary_hover, p.line),
            (&mut k.secondary_active, p.selected),
            (&mut k.button_active, p.selected),
            (&mut k.button_secondary_active, p.selected),
            (&mut k.secondary_foreground, p.text),
            (&mut k.button_foreground, p.text),
            (&mut k.button_secondary_foreground, p.text),
            (&mut k.danger, p.danger),
            (&mut k.button_danger, p.danger),
            (&mut k.danger_foreground, p.background),
            (&mut k.button_danger_foreground, p.background),
        ] {
            *slot = c(v);
        }
        for slot in [&mut k.danger_hover, &mut k.button_danger_hover, &mut k.danger_active, &mut k.button_danger_active] {
            *slot = c(p.danger).opacity(0.9);
        }
    });
    // Not from inside a window's own update.
    cx.defer(|cx| {
        for w in cx.windows() {
            let _ = w.update(cx, |_, window, cx| paint_title_bar(window, cx));
        }
    });
}

/// Gives the system title bar the colors of the theme. Windows 10 ignores the exact colors.
pub fn paint_title_bar(window: &gpui::Window, cx: &App) {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use windows::Win32::Foundation::HWND;
        use windows::Win32::Graphics::Dwm::{DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
        let p = cx.global::<Current>().palette;
        let Ok(RawWindowHandle::Win32(h)) = HasWindowHandle::window_handle(window).map(|h| h.as_raw()) else { return };
        let hwnd = HWND(h.hwnd.get() as *mut _);
        let bgr = |v: u32| (v & 0xFF) << 16 | (v & 0xFF00) | v >> 16;
        for (attr, v) in [(DWMWA_USE_IMMERSIVE_DARK_MODE, p.dark as u32), (DWMWA_CAPTION_COLOR, bgr(p.panel)), (DWMWA_TEXT_COLOR, bgr(p.text))] {
            // SAFETY: a live window of this process and a 4-byte value, which is what these attributes take.
            let _ = unsafe { DwmSetWindowAttribute(hwnd, attr, &v as *const u32 as *const _, 4) };
        }
    }
    #[cfg(not(windows))]
    let _ = (window, cx);
}

/// What the saw mark says about a VM.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// Outline.
    Off,
    /// The saw cuts through from left to right, in a loop.
    Busy,
    /// Two cuts.
    Paused,
    /// Solid.
    On,
}

/// The saw mark as a status indicator. `id` tells apart the animations of several marks.
pub fn mark(id: impl Into<SharedString>, state: Mark, size: Pixels, cx: &App) -> AnyElement {
    draw_mark(id.into(), state, size, &cx.global::<Current>().palette)
}

/// Text over the guest screen, which is black in every theme.
pub fn on_screen_text() -> Hsla {
    rgb(DARK.muted).into()
}

pub fn mark_on_screen(id: impl Into<SharedString>, state: Mark, size: Pixels) -> AnyElement {
    draw_mark(id.into(), state, size, &DARK)
}

fn draw_mark(id: SharedString, state: Mark, size: Pixels, p: &Palette) -> AnyElement {
    let shape = |path: &'static str, color: u32| svg().path(path).size(size).flex_none().text_color(rgb(color));
    match state {
        Mark::Off => shape("brand/saw-off.svg", p.muted).into_any_element(),
        Mark::Paused => shape("brand/saw-pause.svg", p.warning).into_any_element(),
        Mark::On => shape("brand/saw.svg", p.on).into_any_element(),
        Mark::Busy => div()
            .relative()
            .flex_none()
            .size(size)
            .child(shape("brand/saw.svg", p.field))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .h_full()
                    .overflow_hidden()
                    .child(shape("brand/saw.svg", p.on))
                    .with_animation(id, Animation::new(Duration::from_millis(1400)).repeat(), |d, t| d.w(relative(t))),
            )
            .into_any_element(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(v: u32) -> f64 {
        let ch = |s: u32| {
            let c = (v >> s & 0xFF) as f64 / 255.0;
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0)
    }

    fn contrast(a: u32, b: u32) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn every_theme_is_readable() {
        for t in ThemeChoice::ALL {
            for dark in [false, true] {
                let p = t.palette(dark);
                let check = |what: &str, fg: u32, bg: u32, min: f64| {
                    let r = contrast(fg, bg);
                    assert!(r >= min, "{t:?}: {what} {r:.2} < {min}");
                };
                for (name, bg) in [("background", p.background), ("panel", p.panel), ("hover", p.hover), ("selected", p.selected)] {
                    check(&format!("text on {name}"), p.text, bg, 4.5);
                    check(&format!("muted on {name}"), p.muted, bg, 4.5);
                    check(&format!("mark on {name}"), p.on, bg, 3.0);
                    check(&format!("warning mark on {name}"), p.warning, bg, 3.0);
                    check(&format!("danger icon on {name}"), p.danger, bg, 3.0);
                }
                check("tab that is not chosen", p.muted, p.selected, 4.5);
                check("error text", p.danger, p.background, 4.5);
                check("text on secondary hover", p.text, p.line, 4.5);
                check("main button", p.on_accent, p.accent, 4.5);
                check("main button, hover", p.on_accent, p.accent_hover, 4.5);
                check("danger button", p.background, p.danger, 4.5);
                check("field border on background", p.field, p.background, 3.0);
                check("field border on panel", p.field, p.panel, 3.0);
            }
        }
    }

    #[test]
    fn theme_names_survive_the_preferences_file() {
        for t in ThemeChoice::ALL {
            assert_eq!(ThemeChoice::from_key(&format!("{}\n", t.key())), Some(t));
        }
        assert_eq!(ThemeChoice::from_key("otro"), None);
    }
}
