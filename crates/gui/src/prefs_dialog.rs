//! The "Preferencias" dialog: look, windows, this PC, agents, keyboard, about.

use i18n::Lang;
use i18n::{app::tr, trf};
use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, FontWeight, Styled, Window, div, px, svg};
use gpui_component::button::Button;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::kbd::Kbd;
use gpui_component::radio::Radio;
use gpui_component::{ActiveTheme, Disableable, Sizable, WindowExt, h_flex, v_flex};

use mcp::connect::Program;

use crate::brand::{self, ThemeChoice};
use crate::form::{help, note, row, sections};
use crate::manager::Manager;
use crate::prefs::{self, OnClose};

const TITLES: [(&str, &str); 6] = [
    ("Apariencia", "icons/palette.svg"),
    ("Ventanas", "icons/app-window.svg"),
    ("Esta PC", "icons/server.svg"),
    ("Agentes", "icons/bot.svg"),
    ("Teclado", "icons/keyboard.svg"),
    ("Acerca de", "icons/info.svg"),
];
pub const ABOUT: usize = 5;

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
    /// Each program for agents, whether it is on this PC and whether it knows SharpnessVM.
    programs: Vec<(Program, bool, bool)>,
    /// The one being connected or disconnected.
    connecting: Option<Program>,
    /// How the last connection went, and whether it failed.
    said: Option<(String, bool)>,
}

fn programs() -> Vec<(Program, bool, bool)> {
    Program::ALL.map(|p| (p, p.is_installed(), p.is_connected())).to_vec()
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
        let follows = if cfg!(windows) {
            tr("«Como Windows» cambia solo entre claro y oscuro cuando cambia Windows.")
        } else {
            tr("«Como el sistema» cambia solo entre claro y oscuro cuando cambia tu escritorio.")
        };
        v_flex().gap_3().child(note(follows, cx)).child(h_flex().flex_wrap().gap_3().children(tiles))
            .child(div().pt_2().child(row(tr("Idioma"), h_flex().child(self.language(cx)))))
            .child(help(tr("También es el idioma de la BIOS de las máquinas, salvo que elijas otro en la suya."), cx))
            .into_any_element()
    }

    fn language(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let current = prefs::get(cx).language;
        let name = |l: Option<Lang>| l.map_or(brand::like_the_system(), Lang::name);
        Button::new("language").label(name(current)).small().dropdown_caret(true).dropdown_menu(move |mut menu, _w, _cx| {
            for l in [None].into_iter().chain(Lang::ALL.map(Some)) {
                menu = menu.item(PopupMenuItem::new(name(l)).checked(l == current).on_click(move |_, _w, cx| {
                    prefs::set(cx, |p| p.language = l);
                    i18n::set(l.unwrap_or_else(library::language::of_system));
                    cx.refresh_windows();
                }));
            }
            menu
        })
    }

    fn windows(&self, cx: &mut Context<Self>) -> AnyElement {
        let current = prefs::get(cx).on_close;
        v_flex()
            .gap_3()
            .child(div().text_sm().child(tr("Al cerrar una ventana con máquinas encendidas")))
            .children(OnClose::ALL.map(|c| {
                Radio::new(c.label()).label(c.label()).checked(c == current).on_click(cx.listener(move |_, _, _w, cx| {
                    prefs::set(cx, |p| p.on_close = c);
                    cx.notify();
                }))
            }))
            .child(note(tr("Una máquina que sigue encendida se vuelve a ver con «Mostrar» o desde el ícono junto al reloj."), cx))
            .into_any_element()
    }

    fn host(&self, cx: &mut Context<Self>) -> AnyElement {
        let m = self.manager.read(cx);
        let root = m.lib.root().display().to_string();
        let whp = m.no_hypervisor.clone();
        let ready = if whp.is_none() { tr("Activado") } else { tr("No está activado") };
        v_flex()
            .gap_3()
            .child(row(
                tr("Hypervisor"),
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().flex_1().child(ready))
                    .child(Button::new("whp-check").label(tr("Comprobar")).small().on_click(cx.listener(|this, _, _w, cx| {
                        this.manager.update(cx, |m, cx| m.check_hypervisor(cx));
                        cx.notify();
                    }))),
            ))
            .child(help(
                if cfg!(windows) {
                    tr("Windows Hypervisor Platform, la parte de Windows que ejecuta las máquinas.")
                } else {
                    tr("KVM, la parte de Linux que ejecuta las máquinas.")
                },
                cx,
            ))
            .child(row(
                tr("Máquinas"),
                h_flex().gap_2().items_center().child(div().flex_1().min_w_0().truncate().child(root)).child(Button::new("root-open").label(tr("Abrir")).small().on_click(cx.listener(
                    |this, _, _w, cx| {
                        let dir = this.manager.read(cx).lib.root().to_path_buf();
                        cx.open_with_system(&dir);
                    },
                ))),
            ))
            .child(help(tr("Cada máquina es una carpeta con su configuración, sus discos y sus snapshots."), cx))
            .into_any_element()
    }

    fn agents(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let rows = self.programs.iter().map(|&(p, installed, connected)| {
            let state = match (installed, connected) {
                (false, _) => tr("No está en esta PC"),
                (true, true) => tr("Conectado"),
                (true, false) => tr("Sin conectar"),
            };
            row(
                p.name(),
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().flex_1().when(!installed, |d| d.text_color(theme.muted_foreground)).child(state))
                    .child(
                        Button::new(p.name())
                            .label(if connected { tr("Desconectar") } else { tr("Conectar") })
                            .accessibility_label(if connected { trf!("Desconectar {}", p.name()) } else { trf!("Conectar {}", p.name()) })
                            .small()
                            .loading(self.connecting == Some(p))
                            .disabled(!installed || self.connecting.is_some())
                            .on_click(cx.listener(move |this, _, _w, cx| this.connect(p, !connected, cx))),
                    ),
            )
        });
        v_flex()
            .gap_3()
            .child(note(tr("Un agente de IA conectado puede crear máquinas y usar su escritorio como una persona. Todo pasa en esta PC."), cx))
            .children(rows)
            .children(self.said.clone().map(|(text, failed)| div().text_xs().when(failed, |d| d.text_color(theme.danger)).child(text)))
            .child(help(tr("Se conectan solos cuando se abre SharpnessVM. El que desconectes queda desconectado."), cx))
            .child(help(tr("Usa libremente las máquinas que crea, que llegan a internet pero no a esta PC ni a tu red. Para las demás necesita tu permiso, en la configuración de cada una."), cx))
            .into_any_element()
    }

    fn connect(&mut self, p: Program, on: bool, cx: &mut Context<Self>) {
        prefs::set(cx, |prefs| prefs.agents_off[p as usize] = !on);
        (self.connecting, self.said) = (Some(p), None);
        cx.notify();
        let vms = self.manager.read(cx).lib.root().to_path_buf();
        let task = cx.background_spawn(async move { if on { p.connect(&vms) } else { p.disconnect() } });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.connecting = None;
                this.programs = programs();
                this.said = Some(match result {
                    Ok(()) if !on => (trf!("{} ya no puede usar SharpnessVM en sus próximas sesiones.", p.name()), false),
                    Ok(()) => (trf!("Listo. {} lo ve en la próxima sesión que abras.", p.name()), false),
                    Err(e) if on => (trf!("No se pudo conectar: {}", format!("{e:#}")), true),
                    Err(e) => (trf!("No se pudo desconectar: {}", format!("{e:#}")), true),
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn keys(&self, cx: &mut Context<Self>) -> AnyElement {
        let list = |keys: &[(&'static [&'static str], &'static str)]| {
            v_flex().gap_2().children(keys.iter().map(|(keys, what)| {
                h_flex()
                    .gap_3()
                    .items_center()
                    .text_sm()
                    .child(h_flex().w(px(116.0)).flex_none().gap_1().children(keys.iter().map(|k| Kbd::label(tr(k)))))
                    .child(div().flex_1().min_w_0().child(tr(what)))
            }))
        };
        v_flex()
            .gap_3()
            .child(note(tr("En la lista de máquinas"), cx))
            .child(list(&LIST_KEYS))
            .child(note(tr("En la ventana de una máquina"), cx))
            .child(list(&VM_KEYS))
            .child(note(tr("Mientras la máquina tiene el teclado, Alt+Tab y la tecla Windows van para ella. Ctrl+Alt+Supr se manda desde el botón del teclado."), cx))
            .into_any_element()
    }

    fn about(&self, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .gap_3()
            .text_sm()
            .child(svg().path("brand/saw.svg").size(px(40.0)).text_color(cx.theme().foreground))
            .child(trf!("Versión {}", env!("CARGO_PKG_VERSION")))
            .child(if cfg!(windows) {
                tr("Máquinas virtuales para Windows 11, escritas en Rust, sobre Windows Hypervisor Platform.")
            } else {
                tr("Máquinas virtuales para Linux, escritas en Rust, sobre KVM.")
            })
            .into_any_element()
    }
}

impl Render for PrefsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match self.section {
            0 => self.themes(cx),
            1 => self.windows(cx),
            2 => self.host(cx),
            3 => self.agents(cx),
            4 => self.keys(cx),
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
    /// Tells the programs for agents on this PC about SharpnessVM, also after it moved. Not the ones the user disconnected,
    /// and not when the machines are in a folder chosen for this run, as in tests.
    pub fn connect_agents(&mut self, cx: &mut Context<Self>) {
        if std::env::var_os("SHARPNESSVM_HOME").is_some() {
            return;
        }
        let (off, vms) = (prefs::get(cx).agents_off, self.lib.root().to_path_buf());
        let task = cx.background_spawn(async move {
            let missing = Program::ALL.into_iter().filter(|&p| !off[p as usize] && p.is_installed() && !p.is_current(&vms));
            let connected = missing.filter(|p| p.connect(&vms).inspect_err(|e| log::warn!("{} was not connected: {e:#}", p.name())).is_ok());
            connected.map(Program::name).collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let names = task.await;
            if !names.is_empty() {
                let _ = this.update(cx, |m, cx| {
                    m.flash = Some(trf!("Listo para agentes: {}. Lo ven en su próxima sesión.", names.join(", ")));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn open_prefs(&mut self, section: usize, window: &mut Window, cx: &mut Context<Self>) {
        let manager = cx.entity();
        let view = cx.new(|_| PrefsView { manager, section, programs: programs(), connecting: None, said: None });
        window.open_dialog(cx, move |dialog, _w, _cx| dialog.title(tr("Preferencias")).w(px(640.0)).margin_top(px(16.0)).child(view.clone()));
    }
}
