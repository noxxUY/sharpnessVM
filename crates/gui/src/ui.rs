//! The main window: a toolbar, the list of machines and the details of the selected one. Each
//! machine that is on has its own window (`vm_window.rs`).

use i18n::{app::tr, trf};
use gpui::prelude::*;
use gpui::{AnyElement, App, Context, Entity, FontWeight, KeyDownEvent, MouseButton, SharedString, Styled, Window, div, px, svg};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::dialog::DialogFooter;
use gpui_component::menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_component::tab::{Tab, TabBar};
use gpui_component::{ActiveTheme, Disableable, Icon, Sizable, WindowExt, h_flex, v_flex};
use library::Vm;

use crate::brand::{self, Mark, ThemeChoice};
use crate::prefs::{self, OnClose};
use crate::prefs_dialog::ABOUT;
use crate::manager::{Manager, Page, RunState, human_bytes};
use crate::settings::{Section, bus_label};

const PAGES: [(Page, &str); 2] = [(Page::Details, "Detalles"), (Page::Snapshots, "Snapshots")];

/// What can be done with the selected machine right now.
#[derive(Clone, Copy)]
struct Can {
    start: bool,
    /// It is on: its window can be shown.
    show: bool,
    pause: bool,
    paused: bool,
    stop: bool,
    /// Settings, delete.
    edit: bool,
    snapshot: bool,
    any: bool,
}

type Do = fn(&mut Manager, &str, &mut Window, &mut Context<Manager>);

/// A menu item that acts on the selected machine.
fn item(this: &Entity<Manager>, label: &'static str, enabled: bool, act: Do) -> PopupMenuItem {
    let this = this.clone();
    PopupMenuItem::new(label).disabled(!enabled).on_click(move |_, window, cx| this.update(cx, |m, cx| m.act(act, window, cx)))
}

/// Context menu of the list.
fn machine_menu(menu: PopupMenu, this: &Entity<Manager>, cx: &App) -> PopupMenu {
    let can = this.read(cx).can();
    let first = if can.show {
        item(this, tr("Mostrar"), true, |m, vm, _, cx| m.show_window(vm, cx))
    } else {
        item(this, tr("Iniciar"), can.start, |m, vm, _, cx| m.start(vm, cx))
    };
    menu.item(first)
        .item(item(this, if can.paused { tr("Reanudar") } else { tr("Pausar") }, can.pause, |m, vm, _, cx| m.toggle_pause(vm, cx)))
        .item(item(this, tr("Reiniciar…"), can.pause, |m, vm, w, cx| m.confirm_power(vm, true, w, cx)))
        .item(item(this, tr("Detener…"), can.stop, |m, vm, w, cx| m.confirm_power(vm, false, w, cx)))
        .separator()
        .item(item(this, tr("Configuración…"), can.edit, |m, _, w, cx| m.open_settings(Section::General, w, cx)))
        .item(item(this, tr("Tomar snapshot…"), can.snapshot, |m, vm, w, cx| m.open_snapshot_dialog(vm, w, cx)))
        .item(item(this, tr("Duplicar…"), can.edit, |m, _, w, cx| m.open_duplicate(w, cx)))
        .item(item(this, tr("Abrir carpeta"), can.any, |m, _, _, cx| {
            if let Some(vm) = m.selected_vm() {
                cx.open_with_system(&vm.dir);
            }
        }))
        .separator()
        .item(item(this, tr("Eliminar…"), can.edit, |m, _, w, cx| m.delete_selected(w, cx)))
}

/// The machines go on without the main window, unless the preferences say something else.
pub fn confirm_quit(manager: &Entity<Manager>, window: &mut Window, cx: &mut App) {
    let this = manager.downgrade();
    window.on_window_should_close(cx, move |window, cx| this.upgrade().is_none_or(|m| may_quit(m, window, cx)));
}

/// False while it asks what to do with the machines that are on.
fn may_quit(m: Entity<Manager>, window: &mut Window, cx: &mut App) -> bool {
    let on = m.read(cx).running();
    if on == 0 {
        return true;
    }
    match prefs::get(cx).on_close {
        OnClose::Keep => return true,
        OnClose::Stop => {
            m.update(cx, |m, cx| m.quit(cx));
            return false; // the program ends when they have stopped
        }
        OnClose::Ask => {}
    }
    if window.has_active_dialog(cx) {
        return false;
    }
    window.open_dialog(cx, move |dialog, _w, _cx| {
        let m = m.clone();
        let text = if on == 1 {
            tr("Hay una máquina encendida. Puede seguir en segundo plano. Detenerla es como cortarle la luz: se pierde lo que no se guardó.").to_string()
        } else {
            trf!("Hay {} máquinas encendidas. Pueden seguir en segundo plano. Detenerlas es como cortarles la luz: se pierde lo que no se guardó.", on)
        };
        dialog
            .title(tr("Salir de SharpnessVM"))
            .w(px(400.0))
            .child(div().text_sm().child(text))
            .footer(
                DialogFooter::new().child(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(Button::new("quit-cancel").label(tr("Cancelar")).ghost().small().on_click(|_, window, cx| window.close_dialog(cx)))
                        .child(Button::new("quit-stop").label(tr("Detener y salir")).small().on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            m.update(cx, |m, cx| m.quit(cx));
                        }))
                        .child(
                            Button::new("quit-keep").label(tr("Dejar encendidas")).primary().small().on_click(|_, window, _| window.remove_window()),
                        ),
                ),
            )
    });
    false
}

impl Manager {
    fn act(&mut self, act: Do, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(name) = self.selected.clone() {
            act(self, &name, window, cx);
        }
    }

    fn can(&self) -> Can {
        let any = self.selected_vm().is_some();
        let st = self.selected.as_deref().map_or(RunState::Stopped, |n| self.state_of(n));
        let copying = self.selected.as_deref().is_some_and(|n| self.is_copying(n));
        Can {
            any,
            start: any && !st.active() && !copying,
            show: any && st.active(),
            pause: matches!(st, RunState::Running | RunState::Paused) && !copying,
            paused: st == RunState::Paused,
            stop: matches!(st, RunState::Running | RunState::Paused | RunState::Starting),
            edit: any && !st.active() && !copying,
            snapshot: any && !copying && self.snap_busy.lock().unwrap().is_none() && !matches!(st, RunState::Starting | RunState::Stopping),
        }
    }

    fn mark_of(&self, name: &str) -> Mark {
        match self.state_of(name) {
            RunState::Running => Mark::On,
            RunState::Starting | RunState::Stopping => Mark::Busy,
            RunState::Paused => Mark::Paused,
            RunState::Stopped => Mark::Off,
        }
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let can = self.can();
        let theme = cx.theme().clone();
        let tool = |id: &'static str, label: &'static str, icon: &'static str, enabled: bool, act: Do| {
            Button::new(id)
                .small()
                .icon(Icon::empty().path(icon))
                .label(label)
                .disabled(!enabled)
                .on_click(cx.listener(move |m, _, w, cx| m.act(act, w, cx)))
        };
        let icon = |id: &'static str, path: &'static str, tip: &'static str| {
            Button::new(id).ghost().small().icon(Icon::empty().path(path)).tooltip(tip).accessibility_label(tip)
        };
        let more = cx.entity();
        h_flex()
            .h(px(40.0))
            .flex_none()
            .px_2()
            .gap_1()
            .items_center()
            .bg(theme.sidebar)
            .border_b_1()
            .border_color(theme.border)
            .child(
                Button::new("new")
                    .ghost()
                    .small()
                    .icon(Icon::empty().path("icons/plus.svg"))
                    .label(tr("Nueva"))
                    .on_click(cx.listener(|m, _, w, cx| m.open_new_dialog(w, cx))),
            )
            .child(tool("settings", tr("Configuración"), "icons/settings.svg", can.edit, |m, _, w, cx| m.open_settings(Section::General, w, cx)).ghost())
            .child(div().w(px(1.0)).h(px(18.0)).mx_1().bg(theme.border))
            .child(if can.show {
                tool("show", tr("Mostrar"), "icons/monitor.svg", true, |m, vm, _, cx| m.show_window(vm, cx)).primary()
            } else {
                tool("start", tr("Iniciar"), "icons/play.svg", can.start, |m, vm, _, cx| m.start(vm, cx)).primary()
            })
            .child(if can.paused {
                tool("pause", tr("Reanudar"), "icons/play.svg", can.pause, |m, vm, _, cx| m.toggle_pause(vm, cx)).ghost()
            } else {
                tool("pause", tr("Pausar"), "icons/pause.svg", can.pause, |m, vm, _, cx| m.toggle_pause(vm, cx)).ghost()
            })
            .child(tool("stop", tr("Detener"), "icons/power.svg", can.stop, |m, vm, w, cx| m.confirm_power(vm, false, w, cx)).ghost())
            .child(div().flex_1())
            .child(icon("theme", "icons/palette.svg", tr("Tema")).dropdown_menu(move |mut menu, _w, cx| {
                let current = prefs::get(cx).theme;
                for t in ThemeChoice::ALL {
                    menu = menu.item(PopupMenuItem::new(t.label()).checked(t == current).on_click(move |_, _w, cx| brand::choose(t, cx)));
                }
                menu
            }))
            .child(icon("more", "icons/ellipsis.svg", tr("Más")).dropdown_menu(move |menu, _w, _cx| {
                let (folder, about, prefs) = (more.clone(), more.clone(), more.clone());
                menu.item(PopupMenuItem::new(tr("Preferencias…")).on_click(move |_, w, cx| prefs.update(cx, |m, cx| m.open_prefs(0, w, cx))))
                .item(PopupMenuItem::new(tr("Abrir carpeta de máquinas")).on_click(move |_, _w, cx| {
                    let dir = folder.read(cx).lib.root().to_path_buf();
                    cx.open_with_system(&dir);
                }))
                .item(PopupMenuItem::new(tr("Acerca de SharpnessVM")).on_click(move |_, w, cx| about.update(cx, |m, cx| m.open_prefs(ABOUT, w, cx))))
            }))
    }

    /// Up and down move the selection, Enter starts the machine or shows its window.
    fn list_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.vms.iter().position(|v| Some(&v.config.name) == self.selected.as_ref()).unwrap_or(0);
        let to = match ev.keystroke.key.as_str() {
            "f2" => return self.open_settings(Section::General, window, cx),
            "delete" => return self.delete_selected(window, cx),
            "up" => at.saturating_sub(1),
            "down" => at + 1,
            "enter" => {
                if let Some(name) = self.selected.clone() {
                    self.start_or_show(&name, cx);
                }
                return cx.stop_propagation();
            }
            _ => return,
        };
        if let Some(name) = self.vms.get(to).map(|v| v.config.name.clone()) {
            self.select(&name, cx);
        }
        cx.stop_propagation();
    }

    fn start_or_show(&mut self, name: &str, cx: &mut Context<Self>) {
        if self.state_of(name).active() {
            self.show_window(name, cx);
        } else {
            self.start(name, cx);
        }
    }

    fn machine_list(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let focused = self.list_focus.is_focused(window);
        let mut list = v_flex()
            .id("machines")
            .track_focus(&self.list_focus)
            .on_key_down(cx.listener(|m, ev: &KeyDownEvent, w, cx| m.list_key(ev, w, cx)))
            .size_full()
            .p_1()
            .gap(px(2.0))
            .overflow_y_scroll();
        for vm in &self.vms {
            let name = vm.config.name.clone();
            let active = self.selected.as_deref() == Some(name.as_str());
            let st = self.state_of(&name);
            let (left, right, this) = (name.clone(), name.clone(), cx.entity());
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!("vm-{name}")))
                    .h(px(28.0))
                    .flex_none()
                    .px_2()
                    .gap_2()
                    .items_center()
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(if active && focused { theme.ring } else { theme.transparent })
                    .when(active, |d| d.bg(theme.list_active))
                    .when(!active, |d| d.hover(|d| d.bg(theme.list_hover)))
                    .on_click(cx.listener(move |m, ev: &gpui::ClickEvent, _w, cx| {
                        m.select(&left, cx);
                        if ev.click_count() == 2 {
                            m.start_or_show(&left, cx);
                        }
                    }))
                    .on_mouse_down(MouseButton::Right, cx.listener(move |m, _, _w, cx| m.select(&right, cx)))
                    .child(brand::mark(format!("mark-{name}"), self.mark_of(&name), px(16.0), cx))
                    .child(div().flex_1().min_w_0().truncate().text_sm().child(name))
                    // The mark already says that a machine is on.
                    .when(st.active() && st != RunState::Running, |d| d.child(div().flex_none().text_xs().text_color(theme.muted_foreground).child(st.label())))
                    .context_menu(move |menu, _w, cx| machine_menu(menu, &this, cx)),
            );
        }
        div().w(px(220.0)).h_full().flex_none().border_r_1().border_color(theme.border).bg(theme.sidebar).child(list)
    }

    fn details(&self, vm: &Vm, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let c = &vm.config;
        let rt = self.runtimes.get(&c.name);
        let state = self.state_of(&c.name);
        let row = |k: &'static str, v: String| {
            h_flex()
                .items_start()
                .gap_3()
                .child(div().w(px(96.0)).flex_none().text_color(theme.muted_foreground).child(k))
                .child(div().flex_1().min_w_0().child(v))
        };
        let group = |title: &'static str, rows: Vec<AnyElement>| {
            v_flex()
                .gap(px(5.0))
                .pt_3()
                .border_t_1()
                .border_color(theme.border)
                .text_sm()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                .children(rows)
        };
        let screen = match c.resolution() {
            Ok((w, h)) => format!("{w} × {h}{}", if c.gpu { tr(", con 3D") } else { "" }),
            Err(e) => format!("{e:#}"),
        };
        let mut system = vec![row(tr("Memoria"), format!("{} MiB", c.memory_mib)), row(tr("Procesadores"), c.cpus.to_string()), row(tr("Pantalla"), screen)];
        if let Some(ms) = c.boot_timeout_ms {
            system.push(row(tr("Arranque"), if ms == 0 { tr("Sin esperar en el menú").into() } else if ms == u32::MAX { tr("Espera en el menú a que elijas").into() } else { trf!("Espera {} s en el menú", ms as f64 / 1000.0) }));
        }
        let mut disks: Vec<AnyElement> = Vec::new();
        for (i, d) in c.disks.iter().enumerate() {
            let dvd = d.bus == library::DiskBus::Cdrom;
            let file = d.path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
            let missing = self.disk_sizes.get(i).copied().flatten().is_none();
            let info = match self.disk_sizes.get(i).copied().flatten() {
                _ if !d.connected => tr("Desconectado").to_string(),
                None => tr("No se encuentra el archivo").to_string(),
                Some((size, _)) if dvd => format!("DVD, {}", human_bytes(size)),
                Some((size, used)) => {
                    trf!("{}, {}, usa {}{}", bus_label(d.bus), human_bytes(size), human_bytes(used), if d.read_only { tr(", solo lectura") } else { "" })
                }
            };
            disks.push(
                h_flex()
                    .gap_2()
                    .items_start()
                    .child(svg().path(if dvd { "icons/disc.svg" } else { "icons/hard-drive.svg" }).size(px(14.0)).mt(px(3.0)).flex_none().text_color(theme.muted_foreground))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().child(file))
                            .child(div().text_xs().text_color(if missing { theme.danger } else { theme.muted_foreground }).child(info)),
                    )
                    .into_any_element(),
            );
        }
        if disks.is_empty() {
            disks.push(div().text_color(theme.muted_foreground).child(tr("Sin discos")).into_any_element());
        }
        let mut net = vec![row(tr("Internet"), if c.net.enabled { tr("Conectada, por NAT") } else { tr("Desconectada") }.into()).into_any_element()];
        if c.net.enabled {
            net.push(row(tr("Acceso a esta PC"), if c.net.host_access { tr("Permitido") } else { tr("Bloqueado") }.into()).into_any_element());
            net.push(row(tr("Acceso a tu red"), if c.net.lan_access { tr("Permitido") } else { tr("Bloqueado") }.into()).into_any_element());
        }
        if c.net.enabled && !c.net.forwards.is_empty() {
            let ports: Vec<_> = c.net.forwards.iter().map(|f| format!("{} → {}", f.host, f.guest)).collect();
            net.push(row(tr("Puertos"), ports.join(", ")).into_any_element());
        }
        let left = v_flex()
            .flex_1()
            .min_w_0()
            .gap_3()
            .child(
                v_flex()
                    .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).truncate().child(c.name.clone()))
                    .child(div().text_sm().text_color(theme.muted_foreground).child(state.label())),
            )
            .when_some(rt.and_then(|r| r.note.clone().map(|n| (n, r.failed))), |d, (note, failed)| {
                d.child(
                    h_flex()
                        .gap_2()
                        .items_start()
                        .text_sm()
                        .when(failed, |d| d.child(svg().path("icons/circle-alert.svg").size(px(14.0)).mt(px(3.0)).flex_none().text_color(theme.danger)))
                        .child(div().flex_1().min_w_0().text_color(if failed { theme.danger } else { theme.muted_foreground }).child(note)),
                )
            })
            .child(group(tr("Sistema"), system.into_iter().map(|r| r.into_any_element()).collect()))
            .child(group(tr("Almacenamiento"), disks))
            .child(group(tr("Red"), net));
        let frame = div().id("preview").w(px(200.0)).h(px(150.0)).flex_none().rounded(theme.radius).overflow_hidden();
        let preview = match rt.filter(|_| state.active()) {
            Some(rt) => frame
                .bg(gpui::black())
                .cursor_pointer()
                .on_click(cx.listener(|m, _, w, cx| m.act(|m, vm, _, cx| m.show_window(vm, cx), w, cx)))
                .child(rt.preview.clone()),
            None => {
                frame.bg(theme.sidebar).flex().items_center().justify_center().child(brand::mark("preview-off", Mark::Off, px(40.0), cx))
            }
        };
        div()
            .id("details")
            .size_full()
            .overflow_y_scroll()
            .child(h_flex().items_start().gap_4().p_4().child(left).child(preview))
            .into_any_element()
    }

    fn snapshots_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let can = self.can();
        let busy = self.snap_busy.lock().unwrap().is_some();
        let mut list = v_flex();
        for (snap, used) in &self.snapshots {
            let (id_r, id_d) = (snap.id.clone(), snap.id.clone());
            let (name_r, name_d) = (snap.name.clone(), snap.name.clone());
            let on = if snap.taken_while_running { tr(", con la máquina encendida") } else { "" };
            list = list.child(
                h_flex()
                    .py_2()
                    .gap_2()
                    .items_center()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        v_flex().flex_1().min_w_0().child(div().truncate().child(snap.name.clone())).child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("{}, {}{on}", snap.created_display(), human_bytes(*used))),
                        ),
                    )
                    .child(
                        Button::new(SharedString::from(format!("snap-restore-{}", snap.id)))
                            .label(tr("Restaurar"))
                            .small()
                            .disabled(busy || !can.edit)
                            .on_click(cx.listener(move |m, _, w, cx| m.confirm_restore(id_r.clone(), name_r.clone(), w, cx))),
                    )
                    .child(
                        Button::new(SharedString::from(format!("snap-delete-{}", snap.id)))
                            .label(tr("Eliminar"))
                            .small()
                            .ghost()
                            .disabled(busy)
                            .on_click(cx.listener(move |m, _, w, cx| m.confirm_delete_snapshot(id_d.clone(), name_d.clone(), w, cx))),
                    ),
            );
        }
        let hint = if self.snapshots.is_empty() {
            tr("Todavía no hay snapshots. Tomá uno antes de un cambio grande para poder volver a este punto.")
        } else if !can.edit {
            tr("Para restaurar un snapshot, primero detené la máquina.")
        } else {
            tr("Restaurar devuelve los discos a ese punto. La memoria no se guarda.")
        };
        div()
            .id("snapshots")
            .size_full()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .p_4()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(div().flex_1().min_w_0().text_sm().text_color(theme.muted_foreground).child(hint))
                            .child(
                                Button::new("snap-take")
                                    .label(tr("Tomar snapshot"))
                                    .small()
                                    .disabled(!can.snapshot)
                                    .on_click(cx.listener(|m, _, w, cx| m.act(|m, vm, w, cx| m.open_snapshot_dialog(vm, w, cx), w, cx))),
                            ),
                    )
                    .child(list),
            )
            .into_any_element()
    }

    /// Nothing runs without the hypervisor of the system, so it stays in sight until it is on.
    fn hypervisor_notice(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        h_flex()
            .flex_none()
            .px_3()
            .py_2()
            .gap_3()
            .items_center()
            .border_b_1()
            .border_color(theme.border)
            .text_sm()
            .child(svg().path("icons/triangle-alert.svg").size(px(16.0)).flex_none().text_color(theme.warning))
            .child(div().flex_1().min_w_0().child(if cfg!(windows) {
                tr("Las máquinas no pueden arrancar: falta activar «Plataforma del hipervisor de Windows». Marcala en la lista de características y reiniciá la PC.")
            } else {
                tr("Las máquinas no pueden arrancar: tu usuario no puede usar KVM. Activá la virtualización en la BIOS de la PC y agregá tu usuario al grupo «kvm».")
            }))
            .child(Button::new("whp-again").ghost().small().label(tr("Volver a comprobar")).on_click(cx.listener(|m, _, _w, cx| m.check_hypervisor(cx))))
            .children(cfg!(windows).then(|| Button::new("whp-on").small().label(tr("Abrir la lista")).on_click(cx.listener(|m, _, _w, cx| {
                if let Err(e) = std::process::Command::new("optionalfeatures.exe").spawn() {
                    m.flash = Some(trf!("No se pudo abrir la lista de características: {}", e));
                    cx.notify();
                }
            }))))
    }

    fn welcome(&self, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .child(brand::mark("welcome", Mark::On, px(48.0), cx))
            .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(tr("Creá tu primera máquina virtual")))
            .child(div().text_sm().text_color(cx.theme().muted_foreground).child(tr("Con Alpine Linux listo para usar, Windows 11 o el sistema que quieras instalar.")))
            .child(Button::new("welcome-new").primary().small().label(tr("Nueva máquina")).on_click(cx.listener(|m, _, w, cx| m.open_new_dialog(w, cx))))
            .into_any_element()
    }
}

impl Render for Manager {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.snapshots_of != self.selected {
            self.reload_snapshots();
        }
        let theme = cx.theme().clone();
        let page = self.page();
        let content = match self.selected_vm().cloned() {
            None => self.welcome(cx),
            Some(vm) => {
                let body = if page == Page::Snapshots { self.snapshots_page(cx) } else { self.details(&vm, cx) };
                let tabs = TabBar::new("pages")
                    .underline()
                    .small()
                    .px_3()
                    .children(PAGES.map(|(_, label)| Tab::new().label(tr(label))))
                    .selected_index(PAGES.iter().position(|(p, _)| *p == page).unwrap_or(0))
                    .on_click(cx.listener(|m, ix: &usize, _w, cx| m.show(PAGES[*ix].0, cx)));
                h_flex()
                    .size_full()
                    .child(self.machine_list(window, cx))
                    .child(v_flex().flex_1().min_w_0().h_full().child(tabs).child(div().flex_1().min_h_0().child(body)))
                    .into_any_element()
            }
        };
        let message = self.message().map(|m| {
            div()
                .flex_none()
                .px_3()
                .py_1()
                .bg(theme.sidebar)
                .border_t_1()
                .border_color(theme.border)
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(m)
        });
        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            // Without machines there is no list to take the keyboard.
            .when(self.vms.is_empty(), |d| d.track_focus(&self.list_focus))
            .on_key_down(cx.listener(|m, ev: &KeyDownEvent, w, cx| match ev.keystroke.key.as_str() {
                _ if w.has_active_dialog(cx) => {}
                "n" if ev.keystroke.modifiers.control => m.open_new_dialog(w, cx),
                "," if ev.keystroke.modifiers.control => m.open_prefs(0, w, cx),
                _ => {}
            }))
            .children(brand::title_bar("SharpnessVM", window, cx, {
                let this = cx.entity();
                move |window, cx| may_quit(this.clone(), window, cx)
            }))
            .child(self.toolbar(cx))
            .children(self.no_hypervisor.is_some().then(|| self.hypervisor_notice(cx)))
            .child(div().flex_1().min_h_0().child(content))
            .children(message)
    }
}
