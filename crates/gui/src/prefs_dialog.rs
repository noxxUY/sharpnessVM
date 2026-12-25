//! The "Preferencias" dialog: look, windows, this PC, keyboard, about.

use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, FontWeight, Styled, Window, div, px, svg};
use gpui_component::button::Button;
use gpui_component::kbd::Kbd;
use gpui_component::radio::Radio;
use gpui_component::{ActiveTheme, Sizable, WindowExt, h_flex, v_flex};

use crate::brand::{self, ThemeChoice};
use crate::form::{help, note, row, sections};
use crate::manager::Manager;
use crate::prefs::{self, OnClose};

const TITLES: [(&str, &str); 5] = [
    ("Apariencia", "icons/palette.svg"),
    ("Ventanas", "icons/app-window.svg"),
    ("Esta PC", "icons/server.svg"),
    ("Teclado", "icons/keyboard.svg"),
    ("Acerca de", "icons/info.svg"),
];
pub const ABOUT: usize = 4;

/// Keys and what they do; the second list is for the window of a machine.
const LIST_KEYS: [(&[&str], &str); 6] = [
    (&["↑", "↓"], "Elegir una máquina"),
    (&["Enter"], "Iniciar, o mostrar su ventana"),
    (&["F2"], "Configuración"),
    (&["Supr"], "Eliminar"),
    (&["Ctrl", "N"], "Nueva máquina"),
    (&["Ctrl", ","], "Preferencias"),
];
const VM_KEYS: [(&[&str], &str); 2] = [
    (&["Ctrl derecho"], "Soltar el teclado, y mostrar la barra en pantalla completa"),
    (&["Shift", "RePág"], "Ver el historial de la consola serie"),
];

struct PrefsView {
    manager: Entity<Manager>,
    section: usize,
}

impl PrefsView {
    fn themes(&self, cx: &mut Context<Self>) -> AnyElement {
        let current = prefs::get(cx).theme;
        let theme = cx.theme().clone();
        let tile = |t: ThemeChoice| {
            let (bg, panel, accent, on) = brand::swatch(t, cx);
            let on_now = t == current;
            Button::new(t.label())
                .ghost_tile()
                .accessibility_label(t.label())
                .child(
                    v_flex()
                        .w(px(122.0))
                        .gap_1()
                        .child(
                            // A tiny main window in the colors of the theme.
                            h_flex()
                                .h(px(58.0))
                                .rounded(theme.radius)
                                .overflow_hidden()
                                .border_1()
                                .border_color(if on_now { theme.ring } else { theme.border })
                                .bg(bg)
                                .items_start()
                                .child(v_flex().w(px(40.0)).h_full().p_1().gap_1().bg(panel).child(div().h(px(6.0)).w(px(24.0)).rounded(px(2.0)).bg(on)))
                                .child(div().p_2().child(div().h(px(10.0)).w(px(34.0)).rounded(px(2.0)).bg(accent))),
                        )
                        .child(div().text_xs().when(on_now, |d| d.font_weight(FontWeight::SEMIBOLD)).child(t.label())),
                )
                .on_click(cx.listener(move |_, _, _w, cx| {
                    brand::choose(t, cx);
                    cx.notify();
                }))
        };
        let tiles: Vec<_> = ThemeChoice::ALL.into_iter().map(tile).collect();
        v_flex().gap_3().child(note("«Como Windows» cambia solo entre claro y oscuro cuando cambia Windows.", cx)).child(h_flex().flex_wrap().gap_3().children(tiles)).into_any_element()
    }

    fn windows(&self, cx: &mut Context<Self>) -> AnyElement {
        let current = prefs::get(cx).on_close;
        v_flex()
            .gap_3()
            .child(div().text_sm().child("Al cerrar la ventana de una máquina encendida"))
            .children(OnClose::ALL.map(|c| {
                Radio::new(c.label()).label(c.label()).checked(c == current).on_click(cx.listener(move |_, _, _w, cx| {
                    prefs::set(cx, |p| p.on_close = c);
                    cx.notify();
                }))
            }))
            .child(note("Una máquina que sigue encendida se vuelve a ver con «Mostrar». Al cerrar la ventana principal se detienen todas.", cx))
            .into_any_element()
    }

    fn host(&self, cx: &mut Context<Self>) -> AnyElement {
        let m = self.manager.read(cx);
        let root = m.lib.root().display().to_string();
        let whp = m.no_hypervisor.clone();
        let ready = if whp.is_none() { "Activado" } else { "No está activado" };
        v_flex()
            .gap_3()
            .child(row(
                "Hypervisor",
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().flex_1().child(ready))
                    .child(Button::new("whp-check").label("Comprobar").small().on_click(cx.listener(|this, _, _w, cx| {
                        this.manager.update(cx, |m, cx| m.check_hypervisor(cx));
                        cx.notify();
                    }))),
            ))
            .child(help("Windows Hypervisor Platform, la parte de Windows que ejecuta las máquinas.", cx))
            .child(row(
                "Máquinas",
                h_flex().gap_2().items_center().child(div().flex_1().min_w_0().truncate().child(root)).child(Button::new("root-open").label("Abrir").small().on_click(cx.listener(
                    |this, _, _w, cx| {
                        let dir = this.manager.read(cx).lib.root().to_path_buf();
                        cx.open_with_system(&dir);
                    },
                ))),
            ))
            .child(help("Cada máquina es una carpeta con su configuración, sus discos y sus snapshots.", cx))
            .into_any_element()
    }

    fn keys(&self, cx: &mut Context<Self>) -> AnyElement {
        let list = |keys: &[(&'static [&'static str], &'static str)]| {
            v_flex().gap_2().children(keys.iter().map(|(keys, what)| {
                h_flex()
                    .gap_3()
                    .items_center()
                    .text_sm()
                    .child(h_flex().w(px(116.0)).flex_none().gap_1().children(keys.iter().map(|k| Kbd::label(*k))))
                    .child(div().flex_1().min_w_0().child(*what))
            }))
        };
        v_flex()
            .gap_3()
            .child(note("En la lista de máquinas", cx))
            .child(list(&LIST_KEYS))
            .child(note("En la ventana de una máquina", cx))
            .child(list(&VM_KEYS))
            .child(note("Mientras la máquina tiene el teclado, Alt+Tab y la tecla Windows van para ella. Ctrl+Alt+Supr se manda desde el botón del teclado.", cx))
            .into_any_element()
    }

    fn about(&self, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .gap_3()
            .text_sm()
            .child(svg().path("brand/logo.svg").w(px(188.0)).h(px(22.0)).text_color(cx.theme().foreground))
            .child(format!("Versión {}", env!("CARGO_PKG_VERSION")))
            .child("Máquinas virtuales para Windows 11, escritas en Rust, sobre Windows Hypervisor Platform.")
            .into_any_element()
    }
}

impl Render for PrefsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match self.section {
            0 => self.themes(cx),
            1 => self.windows(cx),
            2 => self.host(cx),
            3 => self.keys(cx),
            _ => self.about(cx),
        };
        sections(&TITLES, self.section, body, |this: &mut Self, i| this.section = i, cx)
    }
}

/// A button that is only its content.
trait Tile {
    fn ghost_tile(self) -> Self;
}

impl Tile for Button {
    fn ghost_tile(self) -> Self {
        use gpui_component::button::ButtonVariants;
        self.ghost().h_auto().p_1()
    }
}

impl Manager {
    pub fn open_prefs(&mut self, section: usize, window: &mut Window, cx: &mut Context<Self>) {
        let manager = cx.entity();
        let view = cx.new(|_| PrefsView { manager, section });
        window.open_dialog(cx, move |dialog, _w, _cx| dialog.title("Preferencias").w(px(640.0)).margin_top(px(16.0)).child(view.clone()));
    }
}
