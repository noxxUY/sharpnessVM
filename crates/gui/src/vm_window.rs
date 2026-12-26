//! The window of a running VM: a thin bar over its screen or its serial console.

use i18n::{app::tr, trf};
use gpui::prelude::*;
use gpui::{App, Bounds, Context, Entity, Focusable, SharedString, Styled, TitlebarOptions, Window, WindowBounds, WindowOptions, div, px, size};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::dialog::DialogFooter;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::notification::Notification;
use gpui_component::{ActiveTheme, Disableable, Icon, Root, Sizable, WindowExt, h_flex, v_flex};

use crate::brand;
use crate::manager::{Manager, RunState};
use crate::prefs::{self, OnClose};
use crate::scancodes::COMBOS;
use crate::screen::ScreenView;
use crate::terminal::TerminalView;

const BAR: f32 = 32.0;

struct VmWindow {
    manager: Entity<Manager>,
    name: String,
    screen: Entity<ScreenView>,
    terminal: Entity<TerminalView>,
    /// Showing the serial console instead of the screen.
    console: bool,
    /// The platform is not presenting this window (minimized or on another desktop).
    hidden: bool,
    title: String,
}

/// Opens the window of the VM `name`, sized for a guest picture of `picture` pixels. The manager
/// may be in the middle of an update, so the window is created right after it.
pub fn open(manager: Entity<Manager>, name: String, picture: (u32, u32), cx: &mut App) {
    cx.defer(move |cx| {
        let room = cx.primary_display().map(|d| d.bounds().size).unwrap_or(size(px(1280.0), px(800.0)));
        let fit = move |w: f32, h: f32| size(px(w).min(room.width * 0.95), px(h + BAR).min(room.height * 0.88));
        let (w, h) = (picture.0 as f32, picture.1 as f32);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, fit(w, h), cx))),
            window_min_size: Some(size(px(480.0), px(300.0))),
            titlebar: Some(TitlebarOptions { title: Some(name.clone().into()), ..Default::default() }),
            app_id: Some(brand::APP_ID.into()),
            ..Default::default()
        };
        cx.open_window(options, move |window, cx| {
            // One guest pixel per screen pixel, also when Windows scales the desktop.
            let scale = window.scale_factor();
            let title = if brand::draws_title_bar(window) { brand::TITLE_BAR } else { 0.0 };
            if scale > 1.01 || title > 0.0 {
                window.resize(fit(w / scale, h / scale + title));
            }
            brand::paint_title_bar(window, cx);
            let view = cx.new(|cx| VmWindow::new(manager, name, window, cx));
            cx.new(|cx| Root::new(view, window, cx))
        })
        .detach();
    });
}

impl VmWindow {
    fn new(manager: Entity<Manager>, name: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let handle = window.window_handle();
        let (screen, terminal) = manager.update(cx, |m, _| {
            let rt = m.runtimes.get_mut(&name).expect("a VM without a runtime has no window");
            rt.window = Some(handle);
            rt.listen();
            (rt.screen.clone(), rt.terminal.clone())
        });
        screen.update(cx, |s, _| s.set_visible(true));
        window.focus(&screen.focus_handle(cx), cx);
        cx.observe_in(&manager, window, |this, _, window, cx| {
            this.update_title(window, cx);
            cx.notify();
        })
        .detach();
        // The screen only takes the keyboard while this window is the active one.
        cx.observe_window_activation(window, |this, _, cx| {
            this.screen.update(cx, |_, cx| cx.notify());
            cx.notify();
        })
        .detach();
        cx.observe_window_visibility(window, |this, visibility, _, cx| {
            this.hidden = !visibility.is_visible();
            this.update_screen_visibility(cx);
        })
        .detach();
        cx.on_release(|this, cx| {
            this.screen.update(cx, |s, _| s.window_closed());
            let screen = this.screen.clone();
            this.manager.update(cx, |m, cx| {
                if let Some(rt) = m.runtimes.get_mut(&this.name).filter(|rt| rt.screen == screen) {
                    rt.window = None;
                    rt.listen();
                }
                cx.notify();
            });
        })
        .detach();
        let this = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| this.update(cx, |v, cx| v.may_close(window, cx)).unwrap_or(true));
        let mut view = Self { manager, name, screen, terminal, console: false, hidden: false, title: String::new() };
        view.update_title(window, cx);
        view
    }

    fn state(&self, cx: &App) -> RunState {
        self.manager.read(cx).state_of(&self.name)
    }

    fn update_title(&mut self, window: &mut Window, cx: &App) {
        let title = match self.state(cx) {
            RunState::Running => self.name.clone(),
            s => format!("{} ({})", self.name, s.label().to_lowercase()),
        };
        if title != self.title {
            window.set_window_title(&title);
            self.title = title;
        }
    }

    /// Closing the window of a VM that is on asks what to do with it.
    fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !matches!(self.state(cx), RunState::Running | RunState::Paused | RunState::Starting) {
            return true;
        }
        match prefs::get(cx).on_close {
            OnClose::Keep => return true,
            OnClose::Stop => {
                let name = self.name.clone();
                self.manager.update(cx, |m, cx| m.stop(&name, cx));
                return false; // the window goes when the machine has stopped
            }
            OnClose::Ask => {}
        }
        if window.has_active_dialog(cx) {
            return false;
        }
        let (manager, name) = (self.manager.clone(), self.name.clone());
        window.open_dialog(cx, move |dialog, _w, _cx| {
            let (manager, name) = (manager.clone(), name.clone());
            dialog
                .title(tr("La máquina está encendida"))
                .w(px(420.0))
                .child(div().text_sm().child(tr("Puede seguir encendida sin esta ventana. Detenerla es como cortarle la luz: se pierde lo que no se guardó.")))
                .footer(
                    DialogFooter::new().child(
                        h_flex()
                            .w_full()
                            .justify_end()
                            .gap_2()
                            .child(Button::new("close-cancel").label(tr("Cancelar")).ghost().small().on_click(|_, window, cx| window.close_dialog(cx)))
                            .child(Button::new("close-stop").label(tr("Detener")).small().on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                manager.update(cx, |m, cx| m.stop(&name, cx));
                            }))
                            .child(
                                Button::new("close-keep").label(tr("Dejar encendida")).primary().small().on_click(|_, window, _| window.remove_window()),
                            ),
                    ),
                )
        });
        false
    }

    /// Saves what the screen shows to a PNG file of the user's choice.
    fn save_picture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut raw = Vec::new();
        let size = self.screen.read(cx).display_handle().and_then(|d| d.scanout()).filter(|s| s.copy_packed(&mut raw)).map(|s| (s.mode.width, s.mode.height));
        let Some((w, h)) = size else {
            window.push_notification(Notification::error(tr("Todavía no hay imagen en la pantalla")), cx);
            return;
        };
        let dir = library::home_dir().map(|p| p.join("Pictures")).filter(|p| p.is_dir()).unwrap_or_default();
        let name = format!("{} {}.png", self.name, chrono::Local::now().format("%Y-%m-%d %H.%M.%S"));
        let chosen = cx.prompt_for_new_path(&dir, Some(&name));
        cx.spawn_in(window, async move |_, cx| {
            let Ok(Ok(Some(path))) = chosen.await else { return };
            let saved = crate::capture::save_bgrx_png(&path, w, h, &raw);
            let _ = cx.update(|window, cx| {
                let n = match saved {
                    Ok(()) => Notification::success(tr("Captura guardada")),
                    Err(e) => Notification::error(trf!("No se pudo guardar la captura: {}", format!("{:#}", e))),
                };
                window.push_notification(n, cx);
            });
        })
        .detach();
    }

    fn show_console(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.console = on;
        self.update_screen_visibility(cx);
        self.focus_content(window, cx);
        cx.notify();
    }

    fn update_screen_visibility(&self, cx: &mut Context<Self>) {
        let visible = !self.hidden && !self.console;
        self.screen.update(cx, |s, _| s.set_visible(visible));
    }

    fn focus_content(&self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = if self.console { self.terminal.focus_handle(cx) } else { self.screen.focus_handle(cx) };
        window.focus(&handle, cx);
    }

    fn bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.state(cx);
        let on = matches!(state, RunState::Running | RunState::Paused);
        let copying = self.manager.read(cx).is_copying(&self.name);
        let icon = |id: &'static str, path: &'static str, tip: &'static str| {
            Button::new(id).ghost().small().icon(Icon::empty().path(path)).tooltip(tip).accessibility_label(tip)
        };
        let (pause_icon, pause_tip) =
            if state == RunState::Paused { ("icons/play.svg", tr("Reanudar")) } else { ("icons/pause.svg", tr("Pausar")) };
        let (view_icon, view_tip) =
            if self.console { ("icons/monitor.svg", tr("Ver la pantalla")) } else { ("icons/square-terminal.svg", tr("Ver la consola serie")) };
        let (full_icon, full_tip) = if window.is_fullscreen() {
            ("icons/minimize.svg", tr("Salir de pantalla completa"))
        } else {
            ("icons/maximize.svg", tr("Pantalla completa"))
        };
        let focused = self.screen.focus_handle(cx).is_focused(window) && window.is_window_active();
        let status: SharedString = match self.manager.read(cx).message() {
            Some(m) => m.into(),
            None if state != RunState::Running => state.label().into(),
            None if self.console => tr("Consola serie").into(),
            None => self.screen.read(cx).status(focused).into(),
        };
        let screen = self.screen.clone();
        let theme = cx.theme();
        h_flex()
            .h(px(BAR))
            .flex_none()
            .px_1()
            .gap(px(2.0))
            .items_center()
            .bg(theme.sidebar)
            .border_b_1()
            .border_color(theme.border)
            .child(icon("vm-pause", pause_icon, pause_tip).disabled(!on || copying).on_click(cx.listener(|v, _, window, cx| {
                let name = v.name.clone();
                v.manager.update(cx, |m, cx| m.toggle_pause(&name, cx));
                v.focus_content(window, cx);
            })))
            .child(icon("vm-reset", "icons/rotate-ccw.svg", tr("Reiniciar")).disabled(!on || copying).on_click(cx.listener(|v, _, window, cx| {
                let name = v.name.clone();
                v.manager.update(cx, |m, cx| m.confirm_power(&name, true, window, cx));
            })))
            .child(icon("vm-stop", "icons/power.svg", tr("Detener")).disabled(state == RunState::Stopping).on_click(cx.listener(|v, _, window, cx| {
                let name = v.name.clone();
                v.manager.update(cx, |m, cx| m.confirm_power(&name, false, window, cx));
            })))
            .child(icon("vm-snapshot", "icons/camera.svg", tr("Tomar snapshot")).disabled(!on).on_click(cx.listener(|v, _, window, cx| {
                let name = v.name.clone();
                v.manager.update(cx, |m, cx| m.open_snapshot_dialog(&name, window, cx));
            })))
            .child(div().flex_1().min_w_0().px_2().truncate().text_xs().text_right().text_color(theme.muted_foreground).child(status))
            .child(icon("vm-keys", "icons/keyboard.svg", tr("Mandar una combinación de teclas")).disabled(state != RunState::Running).dropdown_menu(move |mut menu, _w, _cx| {
                for (label, keys) in COMBOS {
                    let screen = screen.clone();
                    menu = menu.item(PopupMenuItem::new(tr(label)).on_click(move |_, _w, cx| screen.update(cx, |s, _| s.press_combo(keys))));
                }
                menu
            }))
            .child(icon("vm-picture", "icons/image-down.svg", tr("Guardar una captura")).disabled(!on).on_click(cx.listener(|v, _, window, cx| v.save_picture(window, cx))))
            .child(icon("vm-console", view_icon, view_tip).on_click(cx.listener(|v, _, window, cx| v.show_console(!v.console, window, cx))))
            .child(icon("vm-full", full_icon, full_tip).on_click(cx.listener(|v, _, window, cx| {
                window.toggle_fullscreen();
                v.focus_content(window, cx);
            })))
    }
}

impl Render for VmWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // In full screen the bar comes back when the keyboard is released with the right Ctrl.
        let hide_bar = window.is_fullscreen() && !self.console && self.screen.focus_handle(cx).is_focused(window);
        let bar = (!hide_bar).then(|| self.bar(window, cx).into_any_element());
        let content = if self.console { self.terminal.clone().into_any_element() } else { self.screen.clone().into_any_element() };
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .children(brand::title_bar(self.title.clone(), window, cx, {
                let this = cx.weak_entity();
                move |window, cx| this.update(cx, |v, cx| v.may_close(window, cx)).unwrap_or(true)
            }))
            .children(bar)
            .child(div().flex_1().min_h_0().child(content))
    }
}
