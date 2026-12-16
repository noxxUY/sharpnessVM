//! Main window: VM list on the left, details + serial console on the right.

use std::collections::HashMap;
use std::sync::mpsc::TryRecvError;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use devices::{StopReason, VmControl};
use gpui::prelude::*;
use gpui::{App, Context, Entity, IntoElement, ParentElement, Render, SharedString, Styled, Window, div, px};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_component::input::{Input, InputState};
use gpui_component::notification::Notification;
use gpui_component::{ActiveTheme, Disableable, WindowExt, h_flex, v_flex};
use library::{Library, NewVm, Vm};

use crate::runner::{self, Event, Session};
use crate::terminal::{SharedInput, TerminalView};

#[derive(Clone, Copy, PartialEq, Eq)]
enum RunState {
    Starting,
    Running,
    Stopping,
    Stopped,
}

impl RunState {
    fn label(self) -> &'static str {
        match self {
            RunState::Starting => "Iniciando…",
            RunState::Running => "En ejecución",
            RunState::Stopping => "Deteniéndose…",
            RunState::Stopped => "Detenida",
        }
    }
    fn active(self) -> bool {
        self != RunState::Stopped
    }
}

struct Runtime {
    state: RunState,
    control: Option<Arc<VmControl>>,
    session: Session,
    input: SharedInput,
    terminal: Entity<TerminalView>,
    note: Option<String>,
}

pub struct Manager {
    lib: Arc<Library>,
    vms: Vec<Vm>,
    selected: Option<String>,
    runtimes: HashMap<String, Runtime>,
    /// Progress line of a VM being created in the background.
    creating: Arc<Mutex<Option<String>>>,
    flash: Option<String>,
    selftest: Option<SelfTest>,
}

/// `--selftest <vm>`: start the VM, type into the console, check the echo, stop, exit.
struct SelfTest {
    vm: String,
    stage: u8,
    since: std::time::Instant,
}


fn footer(ok_label: &'static str, danger: bool) -> DialogFooter {
    let ok = Button::new("dialog-ok").label(ok_label);
    let ok = if danger { ok.danger() } else { ok.primary() };
    DialogFooter::new()
        .child(DialogClose::new().trigger(|b| b.label("Cancelar")))
        .child(DialogAction::new().child(ok))
}

/// Contents of the "Nueva VM" dialog.
struct NewVmForm {
    name: Entity<InputState>,
    memory: Entity<InputState>,
    cpus: Entity<InputState>,
    alpine: bool,
}

impl Render for NewVmForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let label = |t: &'static str| div().w(px(120.0)).text_color(cx.theme().muted_foreground).child(t);
        v_flex()
            .gap_3()
            .child(h_flex().items_center().child(label("Nombre")).child(div().flex_1().child(Input::new(&self.name))))
            .child(h_flex().items_center().child(label("Memoria (MiB)")).child(div().flex_1().child(Input::new(&self.memory))))
            .child(h_flex().items_center().child(label("CPUs")).child(div().flex_1().child(Input::new(&self.cpus))))
            .child(
                Checkbox::new("alpine")
                    .label("Crear disco con Alpine Linux")
                    .checked(self.alpine)
                    .on_click(cx.listener(|this, checked: &bool, _w, cx| {
                        this.alpine = *checked;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child("Con el disco Alpine se descarga el sistema la primera vez (puede tardar un rato)."),
            )
    }
}

impl Manager {
    pub fn new(selftest_vm: Option<String>, cx: &mut Context<Self>) -> Self {
        let lib = Arc::new(Library::default_location());
        let _ = std::fs::create_dir_all(lib.root());
        let vms = lib.list();
        let selected = vms.first().map(|v| v.config.name.clone());
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                if this.update(cx, |m, cx| m.poll(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        Self { lib, vms, selected, runtimes: HashMap::new(), creating: Arc::new(Mutex::new(None)), flash: None,
            selftest: selftest_vm.map(|vm| SelfTest { vm, stage: 0, since: std::time::Instant::now() }) }
    }

    fn refresh(&mut self) {
        self.vms = self.lib.list();
        if self.selected.as_ref().is_none_or(|s| !self.vms.iter().any(|v| &v.config.name == s)) {
            self.selected = self.vms.first().map(|v| v.config.name.clone());
        }
    }

    fn selected_vm(&self) -> Option<&Vm> {
        let s = self.selected.as_ref()?;
        self.vms.iter().find(|v| &v.config.name == s)
    }

    fn state_of(&self, name: &str) -> RunState {
        self.runtimes.get(name).map_or(RunState::Stopped, |r| r.state)
    }

    /// Drains VM events; runs every 100 ms.
    fn poll(&mut self, cx: &mut Context<Self>) {
        let mut changed = self.creating.lock().unwrap().is_some();
        for rt in self.runtimes.values_mut() {
            loop {
                match rt.session.events.try_recv() {
                    Ok(Event::Ready { control, input }) => {
                        *rt.input.lock().unwrap() = Some(input);
                        if rt.state == RunState::Stopping {
                            control.request_stop(StopReason::HostRequest);
                        } else {
                            rt.state = RunState::Running;
                        }
                        rt.control = Some(control);
                        changed = true;
                    }
                    Ok(Event::Exited(r)) => {
                        rt.note = Some(runner::describe(&r));
                        rt.state = RunState::Stopped;
                        rt.control = None;
                        *rt.input.lock().unwrap() = None;
                        changed = true;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        if rt.state != RunState::Stopped {
                            rt.state = RunState::Stopped;
                            changed = true;
                        }
                        break;
                    }
                }
            }
        }
        if changed {
            cx.notify();
        }
        self.step_selftest(cx);
    }

    fn step_selftest(&mut self, cx: &mut Context<Self>) {
        let Some(mut st) = self.selftest.take() else { return };
        let fail = |msg: &str, _cx: &mut Context<Self>| -> ! {
            println!("SELFTEST FAIL: {msg}");
            std::process::exit(1)
        };
        let elapsed = st.since.elapsed();
        if elapsed > Duration::from_secs(90) {
            fail(&format!("timeout in stage {}", st.stage), cx);
        }
        let rt = self.runtimes.get(&st.vm);
        match st.stage {
            0 => {
                self.selected = Some(st.vm.clone());
                self.start_inner(cx);
                println!("selftest: started {}", st.vm);
                st.stage = 1;
            }
            1 => {
                if let Some(rt) = rt {
                    let text = if rt.state == RunState::Running { rt.terminal.read(cx).screen_text() } else { String::new() };
                    // Test ROM banner, or a real guest (Alpine) at its login prompt.
                    let reply: Option<&[u8]> = if text.contains("Escribi algo") {
                        Some(b"hola\r")
                    } else if text.contains("login:") {
                        Some(b"root\r")
                    } else {
                        None
                    };
                    if let Some(reply) = reply {
                        println!("selftest: running, prompt visible on the terminal");
                        let input = rt.input.lock().unwrap().clone().expect("input");
                        input.push(reply);
                        st.stage = 2;
                        st.since = std::time::Instant::now();
                    } else if rt.state == RunState::Stopped {
                        fail(&format!("VM stopped early: {:?}", rt.note), cx);
                    }
                }
            }
            2 => {
                if let Some(rt) = rt {
                    let text = rt.terminal.read(cx).screen_text();
                    if text.contains("hola") || text.contains("Welcome to Alpine!") {
                        println!("selftest: echo received:\n{text}");
                        self.stop(cx);
                        st.stage = 3;
                    }
                }
            }
            3 => {
                if rt.is_some_and(|r| r.state == RunState::Stopped) {
                    println!("selftest: stopped ({})", rt.and_then(|r| r.note.clone()).unwrap_or_default());
                    println!("SELFTEST OK");
                    std::process::exit(0);
                }
            }
            _ => {}
        }
        self.selftest = Some(st);
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.start_inner(cx) {
            if let Some(rt) = self.selected.as_ref().and_then(|n| self.runtimes.get(n)) {
                window.focus(&rt.terminal.read(cx).focus_handle_pub(), cx);
            }
        }
    }

    fn start_inner(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(vm) = self.selected_vm().cloned() else { return false };
        let name = vm.config.name.clone();
        if self.state_of(&name).active() {
            return false;
        }
        let mut session = runner::start(&vm);
        let rx = session.serial_rx.take().expect("serial rx");
        let input: SharedInput = Arc::new(Mutex::new(None));
        let terminal = cx.new(|cx| TerminalView::new(input.clone(), rx, cx));
        self.runtimes.insert(
            name,
            Runtime { state: RunState::Starting, control: None, session, input, terminal, note: None },
        );
        cx.notify();
        true
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.selected.clone() else { return };
        if let Some(rt) = self.runtimes.get_mut(&name) {
            if rt.state.active() && rt.state != RunState::Stopping {
                match &rt.control {
                    Some(c) => c.request_stop(StopReason::HostRequest),
                    None => {} // still starting: stop as soon as it is ready
                }
                rt.state = RunState::Stopping;
                cx.notify();
            }
        }
    }

    fn delete_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.selected.clone() else { return };
        if self.state_of(&name).active() {
            return;
        }
        let this = cx.entity();
        window.open_dialog(cx, move |dialog, _w, _cx| {
            let this = this.clone();
            let name = name.clone();
            dialog
                .title("Eliminar máquina virtual")
                .child(format!("¿Seguro que querés eliminar «{name}»? Se borran también sus discos y no se puede deshacer."))
                .footer(footer("Eliminar", true))
                .on_ok(move |_, window, cx| {
                    this.update(cx, |m, cx| {
                        match m.lib.delete(&name) {
                            Ok(()) => {
                                m.runtimes.remove(&name);
                                m.flash = Some(format!("Se eliminó «{name}»"));
                            }
                            Err(e) => m.flash = Some(format!("No se pudo eliminar: {e:#}")),
                        }
                        m.refresh();
                        cx.notify();
                    });
                    let _ = window;
                    true
                })
        });
    }

    pub fn open_new_dialog_pub(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_new_dialog(window, cx);
    }

    pub fn autostart(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = Some(name.to_string());
        self.start(window, cx);
    }

    fn open_new_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let form = cx.new(|cx| NewVmForm {
            name: cx.new(|cx| InputState::new(window, cx).default_value("Alpine").placeholder("Nombre de la VM")),
            memory: cx.new(|cx| InputState::new(window, cx).default_value("1024")),
            cpus: cx.new(|cx| InputState::new(window, cx).default_value("1")),
            alpine: true,
        });
        let this = cx.entity();
        window.open_dialog(cx, move |dialog, _w, _cx| {
            let form_for_ok = form.clone();
            let this = this.clone();
            dialog
                .title("Nueva máquina virtual")
                .w(px(460.0))
                .child(form.clone())
                .footer(footer("Crear", false))
                .on_ok(move |_, window, cx| {
                    let (name, mem, cpus, alpine) = {
                        let f = form_for_ok.read(cx);
                        (f.name.read(cx).value().to_string(), f.memory.read(cx).value().to_string(), f.cpus.read(cx).value().to_string(), f.alpine)
                    };
                    let parsed = (|| -> Result<NewVm, String> {
                        library::validate_name(name.trim()).map_err(|e| e.to_string())?;
                        let memory_mib = mem.trim().parse::<u64>().map_err(|_| "La memoria tiene que ser un número de MiB".to_string())?;
                        let cpus = cpus.trim().parse::<u32>().map_err(|_| "La cantidad de CPUs tiene que ser un número".to_string())?;
                        if memory_mib < 16 {
                            return Err("La memoria mínima es 16 MiB".into());
                        }
                        if !(1..=64).contains(&cpus) {
                            return Err("Las CPUs tienen que estar entre 1 y 64".into());
                        }
                        Ok(NewVm { name: name.trim().to_string(), memory_mib, cpus, alpine_disk: alpine, disk_size_mib: 1024 })
                    })();
                    match parsed {
                        Ok(opts) => {
                            this.update(cx, |m, cx| m.create_vm(opts, cx));
                            true
                        }
                        Err(msg) => {
                            window.push_notification(Notification::error(msg).title("Datos inválidos"), cx);
                            false
                        }
                    }
                })
        });
    }

    fn create_vm(&mut self, opts: NewVm, cx: &mut Context<Self>) {
        if self.creating.lock().unwrap().is_some() {
            self.flash = Some("Ya hay una VM creándose, esperá a que termine".into());
            cx.notify();
            return;
        }
        let name = opts.name.clone();
        *self.creating.lock().unwrap() = Some(format!("Creando «{name}»…"));
        let lib = self.lib.clone();
        let progress = self.creating.clone();
        let task = cx.background_spawn(async move {
            let p = progress.clone();
            lib.create(opts, &mut |s| *p.lock().unwrap() = Some(s.to_string())).map(|v| v.config.name).map_err(|e| format!("{e:#}"))
        });
        let creating = self.creating.clone();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            *creating.lock().unwrap() = None;
            let _ = this.update(cx, |m, cx| {
                match result {
                    Ok(name) => {
                        m.flash = Some(format!("Se creó «{name}»"));
                        m.refresh();
                        m.selected = Some(name);
                    }
                    Err(e) => m.flash = Some(format!("No se pudo crear la VM: {e}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for Manager {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let creating = self.creating.lock().unwrap().clone();
        let sel_state = self.selected.as_deref().map_or(RunState::Stopped, |n| self.state_of(n));
        let has_sel = self.selected.is_some();

        // Left: list of VMs.
        let mut list = v_flex().gap_1().p_2();
        for vm in &self.vms {
            let name = vm.config.name.clone();
            let active = self.selected.as_deref() == Some(name.as_str());
            let st = self.state_of(&name);
            let dot = match st {
                RunState::Running => theme.success,
                RunState::Starting | RunState::Stopping => theme.warning,
                RunState::Stopped => theme.muted_foreground,
            };
            let click_name = name.clone();
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!("vm-{name}")))
                    .gap_2()
                    .items_center()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .cursor_pointer()
                    .when(active, |d| d.bg(theme.list_active))
                    .hover(|d| d.bg(theme.list_hover))
                    .on_click(cx.listener(move |this, _, _w, cx| {
                        this.selected = Some(click_name.clone());
                        cx.notify();
                    }))
                    .child(div().size(px(8.0)).rounded_full().bg(dot))
                    .child(v_flex().child(div().child(name)).child(
                        div().text_xs().text_color(theme.muted_foreground).child(format!(
                            "{} MiB · {} CPU · {}",
                            vm.config.memory_mib,
                            vm.config.cpus,
                            st.label()
                        )),
                    )),
            );
        }
        if self.vms.is_empty() {
            list = list.child(div().p_3().text_color(theme.muted_foreground).child("No hay máquinas virtuales. Creá una con «Nueva»."));
        }

        // Right: details.
        let details: gpui::AnyElement = match self.selected_vm() {
            None => div().p_6().text_color(theme.muted_foreground).child("Elegí una máquina virtual de la lista.").into_any_element(),
            Some(vm) => {
                let rt = self.runtimes.get(&vm.config.name);
                let row = |k: &'static str, v: String| {
                    h_flex().gap_3().child(div().w(px(110.0)).text_color(theme.muted_foreground).child(k)).child(div().child(v))
                };
                let disks = if vm.config.disks.is_empty() {
                    "Ninguno".to_string()
                } else {
                    vm.config
                        .disks
                        .iter()
                        .map(|d| format!("{}{}", vm.resolve_disk(d).display(), if d.read_only { " (solo lectura)" } else { "" }))
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                let mut col = v_flex()
                    .gap_2()
                    .p_4()
                    .child(div().text_xl().child(vm.config.name.clone()))
                    .child(row("Estado", sel_state.label().to_string()))
                    .child(row("Memoria", format!("{} MiB", vm.config.memory_mib)))
                    .child(row("CPUs", vm.config.cpus.to_string()))
                    .child(row("Discos", disks))
                    .child(row("Firmware", vm.firmware_path().display().to_string()))
                    .child(row("Carpeta", vm.dir.display().to_string()));
                if let Some(note) = rt.and_then(|r| r.note.clone()) {
                    col = col.child(div().text_color(theme.warning).child(note));
                }
                col.into_any_element()
            }
        };

        let console: gpui::AnyElement = match self.selected.as_ref().and_then(|n| self.runtimes.get(n)) {
            Some(rt) => v_flex()
                .flex_1()
                .min_h(px(120.0))
                .border_t_1()
                .border_color(theme.border)
                .child(div().px_3().py_1().text_xs().text_color(theme.muted_foreground).child("Consola serie (COM1) · clic para escribir · Shift+RePág para el historial"))
                .child(div().flex_1().child(rt.terminal.clone()))
                .into_any_element(),
            None => div().into_any_element(),
        };

        let toolbar = h_flex()
            .gap_2()
            .p_2()
            .border_b_1()
            .border_color(theme.border)
            .child(Button::new("new").label("Nueva").on_click(cx.listener(|this, _, w, cx| this.open_new_dialog(w, cx))))
            .child(
                Button::new("start")
                    .primary()
                    .label("Iniciar")
                    .disabled(!has_sel || sel_state.active())
                    .on_click(cx.listener(|this, _, w, cx| this.start(w, cx))),
            )
            .child(
                Button::new("stop")
                    .label("Detener")
                    .disabled(!matches!(sel_state, RunState::Running | RunState::Starting))
                    .on_click(cx.listener(|this, _, _w, cx| this.stop(cx))),
            )
            .child(
                Button::new("delete")
                    .danger()
                    .label("Eliminar")
                    .disabled(!has_sel || sel_state.active())
                    .on_click(cx.listener(|this, _, w, cx| this.delete_selected(w, cx))),
            );

        let banner = creating.or_else(|| self.flash.clone());
        let _ = window;
        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(toolbar)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .w(px(280.0))
                            .h_full()
                            .flex_none()
                            .border_r_1()
                            .border_color(theme.border)
                            .bg(theme.sidebar)
                            .overflow_hidden()
                            .child(list),
                    )
                    .child(v_flex().flex_1().min_w_0().h_full().child(details).child(console)),
            )
            .when_some(banner, |d, b| {
                d.child(div().px_3().py_1().border_t_1().border_color(theme.border).text_sm().text_color(theme.muted_foreground).child(b))
            })
    }
}

#[allow(dead_code)]
fn _assert_app(_: &App) {}
