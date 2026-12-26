//! State of the main window: the VMs, what runs, snapshots and the self-tests. Drawn by `ui.rs`.

use i18n::{app::tr, trf};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use devices::StopReason;
use engine::app::Request;
use engine::client::{self, Control, Event, Session};
use gpui::prelude::*;
use gpui::{AnyWindowHandle, App, Context, Entity, FocusHandle, Styled, Window, div, px};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_component::input::{Input, InputState};
use gpui_component::{Sizable, WindowExt, h_flex, v_flex};
use library::snapshot::{self, Snapshot};
use library::{Library, NewVm, Vm, VmConfig};

use crate::screen::{ScreenPreview, ScreenView};
use crate::terminal::{SharedInput, TerminalView};

/// What the right side shows for a VM.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    Details,
    Snapshots,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RunState {
    Starting,
    Running,
    /// Running, but the vCPUs are parked (Pausar).
    Paused,
    Stopping,
    Stopped,
}

impl RunState {
    pub(crate) fn label(self) -> &'static str {
        match self {
            RunState::Starting => tr("Iniciando…"),
            RunState::Running => tr("En ejecución"),
            RunState::Paused => tr("En pausa"),
            RunState::Stopping => tr("Deteniéndose…"),
            RunState::Stopped => tr("Detenida"),
        }
    }
    pub(crate) fn active(self) -> bool {
        self != RunState::Stopped
    }
}

pub(crate) struct Runtime {
    pub(crate) state: RunState,
    pub(crate) control: Option<Control>,
    session: Session,
    input: SharedInput,
    pub(crate) terminal: Entity<TerminalView>,
    pub(crate) screen: Entity<ScreenView>,
    pub(crate) preview: Entity<ScreenPreview>,
    pub(crate) note: Option<String>,
    /// `note` is an error.
    pub(crate) failed: bool,
    /// The window with the screen and the console, while it is open.
    pub(crate) window: Option<AnyWindowHandle>,
    stopped_at: Option<Instant>,
}

impl Runtime {
    /// The VM is heard while its window is open.
    pub(crate) fn listen(&self) {
        if let Some(c) = &self.control {
            c.listen(self.window.is_some());
        }
    }
}

pub struct Manager {
    /// The main window, while it is open.
    pub(crate) window: Option<AnyWindowHandle>,
    /// Nobody sees the main window: it is minimized, on another desktop or closed.
    pub(crate) hidden: bool,
    /// What programs started later ask of this one.
    requests: Option<Receiver<Request>>,
    looked: Instant,
    /// When the folder of the VMs last changed: another program, such as an agent's, creates and deletes them too.
    folder_changed: Option<SystemTime>,
    pub(crate) lib: Arc<Library>,
    pub(crate) vms: Vec<Vm>,
    pub(crate) selected: Option<String>,
    pub(crate) runtimes: HashMap<String, Runtime>,
    /// Progress line of a VM being created in the background.
    pub(crate) creating: Arc<Mutex<Option<String>>>,
    pub(crate) flash: Option<String>,
    selftest: Option<SelfTest>,
    /// Progress line of a snapshot being taken or restored in the background.
    pub(crate) snap_busy: Arc<Mutex<Option<String>>>,
    /// VMs whose disks are being copied or replaced in the background: they must not run meanwhile.
    copying: Vec<String>,
    /// Snapshots of the selected VM (with the disk space each uses), and which VM they belong to.
    pub(crate) snapshots: Vec<(Snapshot, u64)>,
    pub(crate) snapshots_of: Option<String>,
    /// Size and space used on this PC by each disk of the selected VM (read together with its snapshots).
    pub(crate) disk_sizes: Vec<Option<(u64, u64)>>,
    /// Why Windows Hypervisor Platform cannot be used, if it cannot.
    pub(crate) no_hypervisor: Option<String>,
    /// Page last chosen for each VM.
    pages: HashMap<String, Page>,
    /// The message in `flash` and since when it shows; it goes away by itself.
    flash_shown: Option<(String, Instant)>,
    pub(crate) list_focus: FocusHandle,
    /// Leaving: the program ends once every VM has stopped, or at this time.
    quit_by: Option<Instant>,
}

/// How long a message stays in the status bar.
const FLASH: Duration = Duration::from_secs(15);

fn close_window(window: Option<AnyWindowHandle>, cx: &mut App) {
    if let Some(w) = window {
        cx.defer(move |cx| {
            let _ = w.update(cx, |_, window, _| window.remove_window());
        });
    }
}

/// `--selftest <vm>`: start the VM, type into the console, check the echo, stop, exit.
/// `--selftest-screen <vm>`: also drive the guest through the screen and the PS/2 keyboard.
struct SelfTest {
    vm: String,
    stage: u8,
    since: std::time::Instant,
    /// Screen/keyboard variant (stages 10+).
    screen: bool,
    /// `--selftest-menu`: drive the firmware boot menu with the PS/2 keyboard (stages 30+).
    menu: bool,
    /// Screen size when the menu was showing (menu self-test).
    menu_mode: Option<(u32, u32)>,
    cpu_mark: (std::time::Instant, Duration),
    frames_mark: u64,
    /// `--selftest-snapshot`: pause/resume, live snapshot, restore (stages 50+).
    snapshot: bool,
    snapshot_id: Option<String>,
}


pub(crate) fn footer(ok_label: &'static str, danger: bool) -> DialogFooter {
    let ok = Button::new("dialog-ok").label(ok_label).small();
    let ok = if danger { ok.danger() } else { ok.primary() };
    DialogFooter::new().child(
        h_flex()
            .w_full()
            .justify_end()
            .gap_2()
            .child(div().flex_none().child(DialogClose::new().trigger(|b| b.label(tr("Cancelar")).small())))
            .child(div().flex_none().child(DialogAction::new().child(ok))),
    )
}

impl Manager {
    pub fn new(
        selftest_vm: Option<String>,
        selftest_screen_vm: Option<String>,
        selftest_menu_vm: Option<String>,
        selftest_snapshot_vm: Option<String>,
        requests: Option<Receiver<Request>>,
        cx: &mut Context<Self>,
    ) -> Self {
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
        let snapshot_test = selftest_snapshot_vm.is_some();
        let mut this = Self { window: None, hidden: true, requests, looked: Instant::now(), folder_changed: None, lib, vms, selected, runtimes: HashMap::new(), creating: Arc::new(Mutex::new(None)), flash: None,
            snap_busy: Arc::new(Mutex::new(None)),
            copying: Vec::new(),
            snapshots: Vec::new(),
            snapshots_of: None,
            disk_sizes: Vec::new(),
            no_hypervisor: hypervisor_problem(),
            pages: HashMap::new(),
            flash_shown: None,
            list_focus: cx.focus_handle().tab_stop(true),
            quit_by: None,
            selftest: selftest_menu_vm
                .map(|vm| (vm, true, true))
                .or(selftest_screen_vm.map(|vm| (vm, true, false)))
                .or(selftest_vm.or(selftest_snapshot_vm).map(|vm| (vm, false, false)))
                .map(|(vm, screen, menu)| SelfTest {
                vm,
                stage: 0,
                since: std::time::Instant::now(),
                screen,
                menu,
                menu_mode: None,
                cpu_mark: (std::time::Instant::now(), Duration::ZERO),
                frames_mark: 0,
                snapshot: snapshot_test,
                snapshot_id: None,
            }) };
        this.adopt(cx);
        if this.selftest.is_none() {
            this.connect_agents(cx);
        }
        this
    }

    /// Connects to the VMs that are on without this program having started them.
    fn adopt(&mut self, cx: &mut Context<Self>) {
        self.looked = Instant::now();
        // The engine of a VM that just stopped stays a moment.
        let settling = |r: &Runtime| r.state.active() || r.stopped_at.is_some_and(|t| t.elapsed() < Duration::from_secs(5));
        let on: Vec<Vm> = self
            .vms
            .iter()
            .filter(|v| !self.runtimes.get(&v.config.name).is_some_and(settling) && engine::is_running(&v.dir))
            .cloned()
            .collect();
        for vm in on {
            self.follow(&vm, client::attach(&vm.dir), cx);
        }
    }

    /// Does what a program started later, or the tray icon, asks for.
    pub(crate) fn serve(&mut self, request: Request, cx: &mut Context<Self>) {
        match request {
            Request::Open => crate::show_main(cx.entity(), cx),
            Request::Show(name) | Request::Start(name) if !self.vms.iter().any(|v| v.config.name == name) => {
                self.flash = Some(trf!("No hay una máquina llamada «{}»", name));
                crate::show_main(cx.entity(), cx);
            }
            Request::Show(name) => {
                self.adopt(cx);
                self.selected = Some(name.clone());
                if self.state_of(&name).active() {
                    self.show_window(&name, cx);
                } else {
                    crate::show_main(cx.entity(), cx);
                }
            }
            Request::Start(name) => {
                self.adopt(cx);
                if self.state_of(&name).active() {
                    self.show_window(&name, cx);
                } else {
                    self.autostart(&name, cx); // opens the window too
                }
            }
        }
        cx.notify();
    }

    fn refresh(&mut self) {
        self.snapshots_of = None;
        self.vms = self.lib.list();
        if let Some((name, why)) = self.lib.broken().into_iter().next() {
            self.flash = Some(trf!("No se puede leer la máquina «{}»: {}", name, why));
        }
        if self.selected.as_ref().is_none_or(|s| !self.vms.iter().any(|v| &v.config.name == s)) {
            self.selected = self.vms.first().map(|v| v.config.name.clone());
        }
    }

    pub(crate) fn selected_vm(&self) -> Option<&Vm> {
        let s = self.selected.as_ref()?;
        self.vms.iter().find(|v| &v.config.name == s)
    }

    pub(crate) fn state_of(&self, name: &str) -> RunState {
        self.runtimes.get(name).map_or(RunState::Stopped, |r| r.state)
    }

    /// True while the disks of the VM are being copied or replaced.
    pub(crate) fn is_copying(&self, name: &str) -> bool {
        self.copying.iter().any(|n| n == name)
    }

    /// Like [`Manager::is_copying`], and tells the user to wait.
    fn wait_for_copy(&mut self, name: &str, cx: &mut Context<Self>) -> bool {
        let copying = self.is_copying(name);
        if copying {
            self.flash = Some(trf!("Esperá a que termine la copia de los discos de «{}»", name));
            cx.notify();
        }
        copying
    }

    fn copy_ended(&mut self, name: &str) {
        self.copying.retain(|n| n != name);
    }

    /// Drains VM events; runs every 100 ms.
    fn poll(&mut self, cx: &mut Context<Self>) {
        if self.looked.elapsed() > Duration::from_secs(1) {
            let changed = std::fs::metadata(self.lib.root()).and_then(|m| m.modified()).ok();
            if std::mem::replace(&mut self.folder_changed, changed) != changed {
                self.refresh();
                cx.notify();
            }
            self.adopt(cx);
        }
        while let Some(r) = self.requests.as_ref().and_then(|r| r.try_recv().ok()) {
            self.serve(r, cx);
        }
        let mut changed = self.creating.lock().unwrap().is_some() || self.snap_busy.lock().unwrap().is_some();
        let mut ready = false;
        let shown = self.selected.clone().map(|n| (n, self.page()));
        for (name, rt) in self.runtimes.iter_mut() {
            let details = !self.hidden && shown.as_ref().is_some_and(|(n, p)| n == name && *p == Page::Details);
            rt.screen.update(cx, |s, _| s.set_preview(details));
            loop {
                match rt.session.events.try_recv() {
                    Ok(Event::Ready { control, input, display, ps2, pointer }) => {
                        *rt.input.lock().unwrap() = Some(input);
                        rt.screen.update(cx, |s, cx| s.attach(display, ps2, pointer, cx));
                        if rt.state == RunState::Stopping {
                            control.stop();
                        } else {
                            rt.state = RunState::Running;
                        }
                        rt.control = Some(control);
                        rt.listen();
                        ready = true; // the firmware may have changed the settings before this start
                        changed = true;
                    }
                    Ok(Event::Paused(p)) => {
                        match (p, rt.state) {
                            (true, RunState::Running) => rt.state = RunState::Paused,
                            (false, RunState::Paused) => rt.state = RunState::Running,
                            _ => {}
                        }
                        changed = true;
                    }
                    Ok(Event::Exited(r)) => {
                        rt.stopped_at = Some(Instant::now());
                        rt.note = (!matches!(r, Ok(StopReason::HostRequest))).then(|| describe(&r));
                        rt.failed = matches!(r, Err(_) | Ok(StopReason::Error(_)));
                        rt.state = RunState::Stopped;
                        rt.control = None;
                        *rt.input.lock().unwrap() = None;
                        rt.screen.update(cx, |s, cx| s.detach(cx));
                        close_window(rt.window.take(), cx);
                        changed = true;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        if rt.state != RunState::Stopped {
                            rt.state = RunState::Stopped;
                            close_window(rt.window.take(), cx);
                            changed = true;
                        }
                        break;
                    }
                }
            }
        }
        match (&self.flash, &self.flash_shown) {
            (Some(f), Some((shown, since))) if f == shown => {
                if since.elapsed() > FLASH {
                    (self.flash, self.flash_shown) = (None, None);
                    changed = true;
                }
            }
            (Some(f), _) => self.flash_shown = Some((f.clone(), Instant::now())),
            (None, _) => self.flash_shown = None,
        }
        if ready {
            self.refresh();
        }
        if changed {
            cx.notify();
        }
        if self.quit_by.is_some_and(|by| self.running() == 0 || Instant::now() >= by) {
            cx.quit();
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
                self.start(&st.vm, cx);
                println!("selftest: started {}", st.vm);
                st.stage = if st.menu { 30 } else { 1 };
            }
            1 => {
                if let Some(rt) = rt {
                    let text = if rt.state == RunState::Running { rt.terminal.read(cx).screen_text() } else { String::new() };
                    if st.screen && text.contains("login:") {
                        println!("selftest: serial login prompt seen, waiting for the screen");
                        st.stage = 10;
                        st.since = std::time::Instant::now();
                        self.selftest = Some(st);
                        return;
                    }
                    // Test ROM banner, or a real guest (Alpine) at its login prompt.
                    let reply: Option<&[u8]> = if text.contains(tr("Escribi algo")) {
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
                        if st.snapshot {
                            st.stage = 50;
                            st.since = std::time::Instant::now();
                        } else {
                            self.stop(&st.vm, cx);
                            st.stage = 3;
                        }
                    }
                }
            }
            10 => {
                    // The Linux console must be on the screen: bochs mode set and pixels drawn.
                    if let Some(rt) = rt {
                        let s = rt.screen.read(cx);
                        if elapsed.as_secs() % 5 == 0 && elapsed.subsec_millis() < 110 {
                            println!("selftest: waiting for pixels: display={} mode={:?} frames={}", s.has_display(), s.mode(), s.frames);
                        }
                        match s.lit_pixels() {
                            Some((w, h, lit)) if lit > 300 => {
                                println!("selftest: screen {w}x{h}, {lit} lit pixels (sampled), {} frames so far", s.frames);
                                let expected = self.vms.iter().find(|v| v.config.name == st.vm).and_then(|v| v.config.resolution().ok()).unwrap_or((1024, 768));
                                if (w, h) != expected {
                                    fail(&format!("unexpected screen mode {w}x{h}, the VM is configured for {}x{}", expected.0, expected.1), cx);
                                }
                                rt.screen.update(cx, |s, _| s.type_text("root\n"));
                                println!("selftest: typed root + Enter through the PS/2 keyboard");
                                st.stage = 11;
                                st.since = std::time::Instant::now();
                            }
                            _ => {}
                        }
                    }
                }
            11 => {
                if elapsed > Duration::from_secs(5) {
                    if let Some(rt) = rt {
                        rt.screen.update(cx, |s, _| s.type_text("echo PS2_OK_$((6*7)) > /dev/ttyS0\n"));
                        println!("selftest: typed an echo command; waiting for its output on COM1");
                        st.stage = 12;
                        st.since = std::time::Instant::now();
                    }
                }
            }
            12 => {
                if let Some(rt) = rt {
                    if elapsed > Duration::from_secs(15) {
                        if let (Some(m), Some(d)) = (rt.screen.read(cx).mode(), rt.screen.read(cx).display_handle()) {
                            let mut raw = Vec::new();
                            if d.scanout().is_some_and(|sc| sc.copy_packed(&mut raw)) {
                                let _ = crate::capture::save_bgrx_png(std::path::Path::new("vms/debug-screen.png"), m.width, m.height, &raw);
                            }
                        }
                        println!("selftest: serial text:
{}", rt.terminal.read(cx).screen_text());
                        fail("PS2_OK_42 never arrived", cx);
                    }
                    if rt.terminal.read(cx).screen_text().contains("PS2_OK_42") {
                        println!("selftest: PS2_OK_42 arrived on the serial console: the PS/2 keystrokes reached the guest shell");
                        st.stage = 20;
                        st.since = std::time::Instant::now();
                    }
                }
            }
            20 => {
                // The guest reads 5 events from the virtio tablet (move x, move y, sync, click down, sync) and reports them on COM1.
                if let Some(rt) = rt {
                    rt.screen.update(cx, |s, _| {
                        s.type_text("dd if=/dev/input/event1 bs=24 count=5 2>/dev/null | od -An -tu2 -w24 -v | awk '{print \"PTR\",$9,$10,$11}' > /dev/ttyS0
")
                    });
                    println!("selftest: guest waits for 5 tablet events on /dev/input/event1");
                    st.stage = 21;
                    st.since = std::time::Instant::now();
                }
            }
            21 => {
                if elapsed > Duration::from_secs(4) {
                    if let Some(rt) = rt {
                        let ok = rt.screen.update(cx, |s, _| s.selftest_click_center());
                        if ok {
                            println!("selftest: moved the pointer to the picture centre and left-clicked through the screen's mouse path");
                            st.stage = 22;
                            st.since = std::time::Instant::now();
                        } else if elapsed > Duration::from_secs(15) {
                            fail("the picture has not been painted, so there is no pointer rectangle", cx);
                        }
                    }
                }
            }
            22 => {
                if let Some(rt) = rt {
                    let text = rt.terminal.read(cx).screen_text();
                    let lines: Vec<&str> = text.lines().filter(|l| l.starts_with("PTR ")).collect();
                    if lines.len() >= 5 {
                        println!("selftest: guest saw tablet events (PTR type code value): {lines:?}");
                        let centre = |l: &str| l.split_whitespace().nth(3).is_some_and(|v| v == "16383" || v == "16384");
                        let good = lines[0].starts_with("PTR 3 0 ") && centre(lines[0])
                            && lines[1].starts_with("PTR 3 1 ") && centre(lines[1])
                            && lines[3] == "PTR 1 272 1";
                        if !good {
                            fail("unexpected tablet events in the guest", cx);
                        }
                        println!("selftest: POINTER_OK (ABS_X/ABS_Y at the centre, BTN_LEFT down)");
                        st.stage = 13;
                        st.since = std::time::Instant::now();
                    } else if elapsed > Duration::from_secs(15) {
                        println!("selftest: serial text:
{text}");
                        fail("tablet events never arrived in the guest", cx);
                    }
                }
            }
            13 => {
                if elapsed > Duration::from_millis(1500) {
                    if let Some(rt) = rt {
                        let (lit, mode) = {
                            let s = rt.screen.read(cx);
                            (s.lit_pixels(), s.mode())
                        };
                        println!("selftest: after login screen has {lit:?} (w, h, lit pixels)");
                        let dir = std::path::Path::new("docs/screenshots");
                        match crate::capture::save_own_window_png(&dir.join("gui-pantalla.png"), &st.vm) {
                            Ok(()) => println!("selftest: saved docs/screenshots/gui-pantalla.png (own window)"),
                            Err(e) => println!("selftest: window screenshot failed: {e:#}"),
                        }
                        if let (Some(m), Some(display)) = (mode, rt.screen.read(cx).display_handle()) {
                            let mut raw = Vec::new();
                            if display.scanout().is_some_and(|sc| sc.copy_packed(&mut raw)) {
                                match crate::capture::save_bgrx_png(&dir.join("guest-screen.png"), m.width, m.height, &raw) {
                                    Ok(()) => println!("selftest: saved docs/screenshots/guest-screen.png (guest framebuffer)"),
                                    Err(e) => println!("selftest: guest screenshot failed: {e:#}"),
                                }
                            }
                        }
                        // Stress: a loop that makes the guest scroll its console as fast as it can.
                        rt.screen.update(cx, |s, _| s.type_text("while :; do echo $RANDOM$RANDOM$RANDOM$RANDOM$RANDOM$RANDOM; done\n"));
                        st.cpu_mark = (std::time::Instant::now(), crate::fbdemo::process_cpu());
                        st.frames_mark = rt.screen.read(cx).frames;
                        st.stage = 14;
                        st.since = std::time::Instant::now();
                    }
                }
            }
            14 => {
                if elapsed > Duration::from_secs(8) {
                    if let Some(rt) = rt {
                        let wall = st.cpu_mark.0.elapsed().as_secs_f64();
                        let cpu = crate::fbdemo::process_cpu().saturating_sub(st.cpu_mark.1).as_secs_f64();
                        let s = rt.screen.read(cx);
                        let frames = s.frames - st.frames_mark;
                        println!(
                            "selftest: scrolling guest for {wall:.1}s: {frames} unique frames shown = {:.1} fps; CPU of the app {:.0}% of one core (the VM is another process); GUI cost per new frame: {}",
                            frames as f64 / wall,
                            cpu / wall * 100.0,
                            s.cost_summary(),
                        );
                        self.stop(&st.vm, cx);
                        st.stage = 3;
                    }
                }
            }
            30 => {
                // The firmware menu is on the serial console and drawn on the screen.
                if let Some(rt) = rt {
                    let text = rt.terminal.read(cx).screen_text();
                    let lit = rt.screen.read(cx).lit_pixels();
                    if text.contains("SharpnessVM boot menu") && lit.is_some_and(|(_, _, n)| n > 300) {
                        let (w, h, n) = lit.unwrap();
                        println!("selftest: boot menu on the serial console and on the screen ({w}x{h}, {n} lit pixels sampled)");
                        self.save_screenshots(cx, &st.vm, "boot-menu-1");
                        rt.screen.update(cx, |s, _| s.press_named("down"));
                        println!("selftest: pressed Down on the PS/2 keyboard");
                        st.stage = 31;
                        st.since = std::time::Instant::now();
                    }
                }
            }
            31 => {
                if let Some(rt) = rt {
                    let text = rt.terminal.read(cx).screen_text();
                    if text.contains("> 2) ") {
                        println!("selftest: the menu moved to entry 2");
                        self.save_screenshots(cx, &st.vm, "boot-menu-2");
                        rt.screen.update(cx, |s, _| s.press_named("enter"));
                        println!("selftest: pressed Enter on the PS/2 keyboard");
                        st.stage = 32;
                        st.since = std::time::Instant::now();
                    } else if elapsed > Duration::from_secs(15) {
                        fail("Down did not move the menu selection", cx);
                    }
                }
            }
            32 => {
                // The kernel logs its command line right at the start; look for it in the whole history.
                if let Some(rt) = rt {
                    let flat = rt.terminal.read(cx).full_text().replace('\n', "");
                    if let Some(i) = flat.find("Kernel command line") {
                        let line = flat.get(i..(i + 200).min(flat.len())).unwrap_or("");
                        println!("selftest: {}", line.split("rdinit").next().unwrap_or(line).trim_end());
                        if line.contains("entry=two") {
                            println!("selftest: MENU_OK the second entry booted (the kernel command line has entry=two)");
                            // That entry asks for video=Virtual-1:1024x768 while the firmware drew the menu in the VM's own
                            // size: the guest switches modes at run time and the view has to follow.
                            st.menu_mode = rt.screen.read(cx).mode().map(|m| (m.width, m.height));
                            st.stage = 34;
                            st.since = std::time::Instant::now();
                        } else {
                            fail("the kernel booted, but not the second entry", cx);
                        }
                    } else if elapsed > Duration::from_secs(40) {
                        fail("the second entry did not boot", cx);
                    }
                }
            }
            34 => {
                if let Some(rt) = rt {
                    let s = rt.screen.read(cx);
                    match (st.menu_mode, s.lit_pixels()) {
                        (Some((1024, 768)), _) => {
                            println!("selftest: the menu was already 1024x768, nothing to switch");
                            self.stop(&st.vm, cx);
                            st.stage = 3;
                        }
                        (Some(before), Some((w, h, lit))) if (w, h) == (1024, 768) && lit > 300 => {
                            println!("selftest: MODE_SWITCH_OK the screen followed the guest from {}x{} to {w}x{h} ({lit} lit pixels, {} images built)", before.0, before.1, s.frames);
                            self.save_screenshots(cx, &st.vm, "mode-switch");
                            self.stop(&st.vm, cx);
                            st.stage = 3;
                        }
                        _ if elapsed > Duration::from_secs(30) => fail(&format!("the screen did not follow the guest's mode switch (mode {:?}, lit {:?})", s.mode(), s.lit_pixels()), cx),
                        _ => {}
                    }
                }
            }
            50 => {
                if elapsed > Duration::from_secs(2) {
                    if let Some(rt) = rt {
                        let input = rt.input.lock().unwrap().clone().expect("input");
                        // the '' split keeps the typed command (echoed back) from matching the marker
                        input.push(b"printf SNAP_MARK_A | dd of=/dev/vdb conv=notrunc 2>/dev/null; sync; echo WROTE''_A\r");
                        println!("selftest: wrote SNAP_MARK_A to the data disk");
                        st.stage = 51;
                        st.since = std::time::Instant::now();
                    }
                }
            }
            51 => {
                if rt.is_some_and(|r| r.terminal.read(cx).screen_text().contains("WROTE_A")) {
                    self.toggle_pause(&st.vm, cx);
                    st.stage = 57;
                    st.since = std::time::Instant::now();
                }
            }
            57 => {
                if rt.is_some_and(|r| r.state == RunState::Paused && r.control.as_ref().is_some_and(|c| c.is_paused())) {
                    println!("selftest: PAUSE_OK the VM is paused");
                    self.toggle_pause(&st.vm, cx);
                    st.stage = 58;
                    st.since = std::time::Instant::now();
                } else if elapsed > Duration::from_secs(6) {
                    fail("Pausar did not pause the VM", cx);
                }
            }
            58 => {
                if elapsed > Duration::from_secs(6) {
                    fail("Reanudar did not resume the VM", cx);
                }
                if rt.is_some_and(|r| r.state == RunState::Running && r.control.as_ref().is_some_and(|c| !c.is_paused())) {
                    println!("selftest: RESUME_OK; taking a snapshot while the VM runs");
                    self.take_snapshot(&st.vm, "selftest A".into(), cx);
                    st.stage = 52;
                    st.since = std::time::Instant::now();
                }
            }
            52 => {
                // The news that it runs again may come just after the end of the copy.
                let settled = self.state_of(&st.vm) != RunState::Paused || elapsed > Duration::from_secs(20);
                if self.snap_busy.lock().unwrap().is_none() && settled {
                    let vm = self.vms.iter().find(|v| v.config.name == st.vm).cloned().expect("vm");
                    let Some(snap) = snapshot::list(&vm).into_iter().rev().find(|s| s.name == "selftest A") else {
                        fail(&format!("the snapshot was not created: {:?}", self.flash), cx);
                    };
                    if !snap.taken_while_running || self.state_of(&st.vm) != RunState::Running {
                        fail("the live snapshot did not leave the VM running", cx);
                    }
                    println!("selftest: SNAPSHOT_TAKEN {} ({} disks) while running; the VM runs again", snap.id, snap.disks.len());
                    st.snapshot_id = Some(snap.id);
                    let rt = self.runtimes.get(&st.vm).unwrap();
                    let input = rt.input.lock().unwrap().clone().expect("input");
                    input.push(b"printf SNAP_MARK_B | dd of=/dev/vdb conv=notrunc 2>/dev/null; sync; echo WROTE''_B\r");
                    st.stage = 53;
                    st.since = std::time::Instant::now();
                }
            }
            53 => {
                if rt.is_some_and(|r| r.terminal.read(cx).screen_text().contains("WROTE_B")) {
                    println!("selftest: wrote SNAP_MARK_B after the snapshot; stopping the VM");
                    self.stop(&st.vm, cx);
                    st.stage = 54;
                    st.since = std::time::Instant::now();
                }
            }
            54 => {
                if rt.is_some_and(|r| r.state == RunState::Stopped) {
                    let vm = self.vms.iter().find(|v| v.config.name == st.vm).cloned().expect("vm");
                    if read_disk_head(&vm, 1, 11).as_deref() != Some(b"SNAP_MARK_B".as_slice()) {
                        fail("SNAP_MARK_B is not on the data disk before the restore", cx);
                    }
                    self.restore_snapshot(st.snapshot_id.clone().unwrap(), cx);
                    st.stage = 55;
                    st.since = std::time::Instant::now();
                }
            }
            55 => {
                if self.snap_busy.lock().unwrap().is_none() {
                    let vm = self.vms.iter().find(|v| v.config.name == st.vm).cloned().expect("vm");
                    match read_disk_head(&vm, 1, 11) {
                        Some(b) if b == b"SNAP_MARK_A" => {
                            println!("selftest: RESTORE_OK the data disk holds SNAP_MARK_A again ({:?})", self.flash);
                            self.show(Page::Snapshots, cx);
                            st.stage = 56;
                            st.since = std::time::Instant::now();
                        }
                        other => fail(&format!("after the restore the data disk starts with {:?} ({:?})", other.map(|b| String::from_utf8_lossy(&b).into_owned()), self.flash), cx),
                    }
                }
            }
            56 => {
                // let the window redraw with the snapshot list, then capture it
                if elapsed > Duration::from_millis(800) {
                    self.save_screenshots(cx, &st.vm, "snapshots");
                    println!("SELFTEST OK");
                    std::process::exit(0);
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

    /// Self-test helper: this window (via `PrintWindow`) and the guest framebuffer as PNGs.
    fn save_screenshots(&self, cx: &mut Context<Self>, vm: &str, name: &str) {
        let dir = std::path::Path::new("docs/screenshots");
        let title = if name == "snapshots" { "SharpnessVM" } else { vm };
        match crate::capture::save_own_window_png(&dir.join(format!("gui-{name}.png")), title) {
            Ok(()) => println!("selftest: saved docs/screenshots/gui-{name}.png (own window)"),
            Err(e) => println!("selftest: window screenshot failed: {e:#}"),
        }
        let Some(rt) = self.runtimes.get(vm) else { return };
        let screen = rt.screen.read(cx);
        if let (Some(m), Some(display)) = (screen.mode(), screen.display_handle()) {
            let mut raw = Vec::new();
            if display.scanout().is_some_and(|sc| sc.copy_packed(&mut raw)) {
                match crate::capture::save_bgrx_png(&dir.join(format!("guest-{name}.png")), m.width, m.height, &raw) {
                    Ok(()) => println!("selftest: saved docs/screenshots/guest-{name}.png (guest framebuffer)"),
                    Err(e) => println!("selftest: guest screenshot failed: {e:#}"),
                }
            }
        }
    }

    /// VMs that are on.
    pub(crate) fn running(&self) -> usize {
        self.runtimes.values().filter(|r| r.state.active()).count()
    }

    /// Stops every VM and ends the program.
    pub(crate) fn quit(&mut self, cx: &mut Context<Self>) {
        for name in self.runtimes.keys().cloned().collect::<Vec<_>>() {
            self.stop(&name, cx);
        }
        self.quit_by = Some(Instant::now() + Duration::from_secs(10));
        self.flash = Some(tr("Deteniendo las máquinas…").into());
        cx.notify();
    }

    /// Starts the VM and opens its window.
    pub(crate) fn start(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(vm) = self.vms.iter().find(|v| v.config.name == name).cloned() else { return };
        let name = vm.config.name.clone();
        if self.state_of(&name).active() || self.quit_by.is_some() || self.wait_for_copy(&name, cx) {
            return;
        }
        self.follow(&vm, client::start(&vm.dir), cx);
        self.show_window(&name, cx);
    }

    /// Shows the VM behind `session` as one that is on.
    fn follow(&mut self, vm: &Vm, mut session: Session, cx: &mut Context<Self>) {
        let name = vm.config.name.clone();
        let rx = session.serial_rx.take().expect("serial rx");
        let input: SharedInput = Arc::new(Mutex::new(None));
        let terminal = cx.new(|cx| TerminalView::new(input.clone(), rx, cx));
        let screen = cx.new(ScreenView::new);
        let preview = cx.new(|cx| ScreenPreview::new(screen.clone(), cx));
        self.pages.insert(name.clone(), Page::Details);
        self.runtimes.insert(
            name.clone(),
            Runtime { state: RunState::Starting, control: None, session, input, terminal, screen, preview, note: None, failed: false, window: None, stopped_at: None },
        );
        cx.notify();
    }

    /// Brings the window of a VM that is on to the front, opening it if it was closed.
    pub(crate) fn show_window(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(rt) = self.runtimes.get(name).filter(|r| r.state.active()) else { return };
        match rt.window {
            Some(w) => cx.defer(move |cx| {
                let _ = w.update(cx, |_, window, _| window.activate_window());
            }),
            None => {
                let size = self.vms.iter().find(|v| v.config.name == name).and_then(|v| v.config.resolution().ok()).unwrap_or((1024, 768));
                crate::vm_window::open(cx.entity(), name.to_string(), size, cx);
            }
        }
    }

    pub(crate) fn stop(&mut self, name: &str, cx: &mut Context<Self>) {
        if let Some(rt) = self.runtimes.get_mut(name) {
            if rt.state.active() && rt.state != RunState::Stopping {
                // Without a control it is still starting, and stops as soon as it is ready.
                if let Some(c) = &rt.control {
                    c.stop();
                }
                rt.state = RunState::Stopping;
                cx.notify();
            }
        }
    }

    /// Presses the reset button of the VM.
    pub(crate) fn reset(&mut self, name: &str, cx: &mut Context<Self>) {
        if self.wait_for_copy(name, cx) {
            return;
        }
        if let Some(rt) = self.runtimes.get_mut(name).filter(|r| matches!(r.state, RunState::Running | RunState::Paused)) {
            if let Some(c) = &rt.control {
                c.reset();
                rt.state = RunState::Starting;
                cx.notify();
            }
        }
    }

    /// Asks before cutting the power of a VM, or resetting it.
    pub(crate) fn confirm_power(&mut self, name: &str, reset: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (this, name) = (cx.entity(), name.to_string());
        window.open_dialog(cx, move |dialog, _w, _cx| {
            let (this, name) = (this.clone(), name.clone());
            let (title, act, text) = if reset {
                (tr("Reiniciar la máquina"), tr("Reiniciar"), trf!("Es como cortarle la luz a «{}»: se pierde lo que no se guardó. Si podés, reiniciala desde adentro.", name))
            } else {
                (tr("Detener la máquina"), tr("Detener"), trf!("Es como cortarle la luz a «{}»: se pierde lo que no se guardó. Si podés, apagala desde adentro.", name))
            };
            dialog
                .title(title)
                .w(px(420.0))
                .child(div().text_sm().child(text))
                .footer(footer(act, true))
                .on_ok(move |_, _w, cx| {
                    this.update(cx, |m, cx| if reset { m.reset(&name, cx) } else { m.stop(&name, cx) });
                    true
                })
        });
    }

    pub(crate) fn check_hypervisor(&mut self, cx: &mut Context<Self>) {
        self.no_hypervisor = hypervisor_problem();
        cx.notify();
    }

    pub(crate) fn names(&self) -> Vec<String> {
        self.vms.iter().map(|v| v.config.name.clone()).collect()
    }

    /// The page showing for the selected VM.
    pub(crate) fn page(&self) -> Page {
        self.selected.as_ref().and_then(|n| self.pages.get(n)).copied().unwrap_or(Page::Details)
    }

    pub(crate) fn show(&mut self, page: Page, cx: &mut Context<Self>) {
        if let Some(name) = &self.selected {
            self.pages.insert(name.clone(), page);
        }
        cx.notify();
    }

    pub(crate) fn select(&mut self, name: &str, cx: &mut Context<Self>) {
        self.selected = Some(name.to_string());
        cx.notify();
    }

    /// Stores the settings of the VM called `name`, which must be off. `config.name` may be a new name.
    /// `new_disks` are files (with their size in MiB) to create in its directory.
    pub(crate) fn apply_settings(&mut self, name: &str, config: VmConfig, new_disks: &[(PathBuf, u64)], cx: &mut Context<Self>) -> Result<(), String> {
        if self.state_of(name).active() {
            return Err(tr("Apagá la VM para cambiar su configuración").into());
        }
        if self.is_copying(name) {
            return Err(tr("Esperá a que termine la copia de los discos").into());
        }
        let Some(vm) = self.vms.iter().find(|v| v.config.name == name) else { return Err(tr("La VM ya no existe").into()) };
        let mut new = Vm { dir: vm.dir.clone(), config: VmConfig { name: name.to_string(), ..config.clone() } };
        let mut created = Vec::new();
        let stored = new_disks
            .iter()
            .try_for_each(|(file, mib)| {
                Library::new_disk_file(&new, file, *mib)?;
                created.push(new.dir.join(file));
                Ok(())
            })
            .and_then(|()| {
                // The boot order names the disks by their place in the list.
                new.renumber_boot_order(&vm.config.disks);
                Ok(())
            })
            .and_then(|()| if config.name == name { self.lib.save(&new) } else { self.lib.rename(&new, &config.name).map(|_| ()) });
        if let Err(e) = stored {
            for f in created {
                let _ = std::fs::remove_file(f);
            }
            return Err(format!("{e:#}"));
        }
        if config.name != name {
            self.runtimes.remove(name);
            self.pages.remove(name);
            self.selected = Some(config.name);
        }
        self.refresh();
        self.flash = Some(tr("Configuración guardada").into());
        cx.notify();
        Ok(())
    }

    pub(crate) fn toggle_pause(&mut self, name: &str, cx: &mut Context<Self>) {
        // A snapshot holds the machine still while it copies the disks.
        if self.wait_for_copy(name, cx) {
            return;
        }
        let Some(rt) = self.runtimes.get_mut(name) else { return };
        let Some(control) = rt.control.clone() else { return };
        // The new state shows when the engine tells about it.
        match rt.state {
            RunState::Running => {
                let task = cx.background_spawn(async move { control.pause() });
                cx.spawn(async move |this, cx| {
                    if !task.await {
                        let _ = this.update(cx, |m, cx| {
                            m.flash = Some(tr("No se pudo pausar la VM").into());
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
            RunState::Paused => control.resume(),
            _ => {}
        }
    }

    pub(crate) fn reload_snapshots(&mut self) {
        let Some(vm) = self.selected_vm().cloned() else {
            self.snapshots.clear();
            self.disk_sizes.clear();
            self.snapshots_of = None;
            return;
        };
        self.snapshots = snapshot::list(&vm).into_iter().map(|s| {
            let used = snapshot::used_bytes(&vm, &s);
            (s, used)
        }).collect();
        self.disk_sizes = vm.config.disks.iter().map(|d| {
            let p = vm.resolve_disk(d);
            let len = std::fs::metadata(&p).ok()?.len();
            Some((len, snapshot::allocated_size(&p).unwrap_or(len)))
        }).collect();
        self.snapshots_of = Some(vm.config.name);
    }

    pub(crate) fn open_snapshot_dialog(&mut self, vm: &str, window: &mut Window, cx: &mut Context<Self>) {
        let default = trf!("Snapshot {}", chrono::Local::now().format("%d/%m %H:%M"));
        let input = cx.new(|cx| InputState::new(window, cx).default_value(default).placeholder(tr("Nombre del snapshot")));
        let running = self.state_of(vm).active();
        let vm = vm.to_string();
        let this = cx.entity();
        window.open_dialog(cx, move |dialog, _w, _cx| {
            let (this, input_ok, vm) = (this.clone(), input.clone(), vm.clone());
            let note = if running {
                "Se guarda una copia de los discos. La VM se pausa un momento mientras se copia. Lo que Linux todavía no \
                 escribió al disco no queda en el snapshot (como si se cortara la luz en ese instante)."
            } else {
                tr("Se guarda una copia de los discos de la VM, para poder volver a este punto más adelante.")
            };
            dialog
                .title(tr("Tomar snapshot"))
                .w(px(400.0))
                .child(v_flex().gap_3().child(Input::new(&input)).child(div().text_sm().child(note)))
                .footer(footer(tr("Guardar"), false))
                .on_ok(move |_, _window, cx| {
                    let name = input_ok.read(cx).value().to_string();
                    this.update(cx, |m, cx| m.take_snapshot(&vm, name, cx));
                    true
                })
        });
    }

    /// Copies the disks of a VM into a new snapshot, in the background. A running VM is
    /// paused for the copy and resumed afterwards (a VM the user paused stays paused).
    fn take_snapshot(&mut self, vm: &str, name: String, cx: &mut Context<Self>) {
        let Some(vm) = self.vms.iter().find(|v| v.config.name == vm).cloned() else { return };
        if self.snap_busy.lock().unwrap().is_some() {
            self.flash = Some(tr("Ya hay un snapshot en curso, esperá a que termine").into());
            cx.notify();
            return;
        }
        let control = match self.state_of(&vm.config.name) {
            RunState::Stopped => None,
            RunState::Running | RunState::Paused => self.runtimes.get(&vm.config.name).and_then(|r| r.control.clone()),
            RunState::Starting | RunState::Stopping => {
                self.flash = Some(tr("Esperá a que la VM termine de iniciar o de detenerse").into());
                cx.notify();
                return;
            }
        };
        let label = name.trim().to_string();
        let copied = vm.config.name.clone();
        self.copying.push(copied.clone());
        *self.snap_busy.lock().unwrap() = Some(trf!("Guardando el snapshot «{}»…", label));
        let busy = self.snap_busy.clone();
        let task = cx.background_spawn(async move {
            let was_paused = control.as_ref().is_some_and(|c| c.is_paused());
            if let Some(c) = &control {
                if !c.pause() {
                    return Err(tr("no se pudo pausar la VM").to_string());
                }
            }
            let r = snapshot::take(&vm, &name, control.is_some(), &mut |done, total| {
                *busy.lock().unwrap() = Some(trf!("Guardando el snapshot «{}»… {}%", label, done * 100 / total.max(1)));
            });
            if let Some(c) = &control {
                if !was_paused {
                    c.resume();
                }
            }
            r.map(|s| s.name).map_err(|e| format!("{e:#}"))
        });
        let busy = self.snap_busy.clone();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            *busy.lock().unwrap() = None;
            let _ = this.update(cx, |m, cx| {
                m.copy_ended(&copied);
                m.flash = Some(match result {
                    Ok(n) => trf!("Snapshot «{}» guardado", n),
                    Err(e) => trf!("No se pudo guardar el snapshot: {}", e),
                });
                m.snapshots_of = None;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn confirm_restore(&mut self, id: String, label: String, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity();
        window.open_dialog(cx, move |dialog, _w, _cx| {
            let (this, id) = (this.clone(), id.clone());
            dialog
                .title(tr("Restaurar snapshot"))
                .child(format!(
                    "¿Volver los discos a como estaban en «{label}»? Todo lo que cambió en los discos desde entonces se pierde \
                     (si querés conservarlo, tomá antes otro snapshot)."
                ))
                .footer(footer(tr("Restaurar"), true))
                .on_ok(move |_, _w, cx| {
                    this.update(cx, |m, cx| m.restore_snapshot(id.clone(), cx));
                    true
                })
        });
    }

    fn restore_snapshot(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(vm) = self.selected_vm().cloned() else { return };
        if self.state_of(&vm.config.name).active() {
            self.flash = Some(tr("Apagá la VM antes de restaurar un snapshot").into());
            cx.notify();
            return;
        }
        if self.snap_busy.lock().unwrap().is_some() {
            return;
        }
        let copied = vm.config.name.clone();
        if self.wait_for_copy(&copied, cx) {
            return;
        }
        self.copying.push(copied.clone());
        *self.snap_busy.lock().unwrap() = Some(tr("Restaurando el snapshot…").into());
        let busy = self.snap_busy.clone();
        let task = cx.background_spawn(async move {
            let name = snapshot::list(&vm).into_iter().find(|s| s.id == id).map(|s| s.name).unwrap_or_default();
            snapshot::restore(&vm, &id, &mut |done, total| {
                *busy.lock().unwrap() = Some(trf!("Restaurando «{}»… {}%", name, done * 100 / total.max(1)));
            })
            .map(|()| name)
            .map_err(|e| format!("{e:#}"))
        });
        let busy = self.snap_busy.clone();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            *busy.lock().unwrap() = None;
            let _ = this.update(cx, |m, cx| {
                m.copy_ended(&copied);
                m.flash = Some(match result {
                    Ok(n) => trf!("Se restauró «{}»: los discos volvieron a ese punto", n),
                    Err(e) => trf!("No se pudo restaurar: {}", e),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn confirm_delete_snapshot(&mut self, id: String, label: String, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity();
        window.open_dialog(cx, move |dialog, _w, _cx| {
            let (this, id) = (this.clone(), id.clone());
            dialog
                .title(tr("Eliminar snapshot"))
                .child(trf!("¿Eliminar el snapshot «{}»? Los discos actuales de la VM no cambian.", label))
                .footer(footer(tr("Eliminar"), true))
                .on_ok(move |_, _w, cx| {
                    this.update(cx, |m, cx| {
                        if let Some(vm) = m.selected_vm().cloned() {
                            m.flash = Some(match snapshot::delete(&vm, &id) {
                                Ok(()) => tr("Snapshot eliminado").into(),
                                Err(e) => trf!("No se pudo eliminar el snapshot: {}", format!("{:#}", e)),
                            });
                        }
                        m.snapshots_of = None;
                        cx.notify();
                    });
                    true
                })
        });
    }

    pub(crate) fn delete_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.selected.clone() else { return };
        if self.state_of(&name).active() {
            return;
        }
        let this = cx.entity();
        window.open_dialog(cx, move |dialog, _w, _cx| {
            let this = this.clone();
            let name = name.clone();
            dialog
                .title(tr("Eliminar máquina virtual"))
                .child(trf!("Se borra la carpeta de «{}» con sus discos y snapshots, y no se puede deshacer. Las imágenes y las ISO que están en otras carpetas quedan.", name))
                .footer(footer(tr("Eliminar"), true))
                .on_ok(move |_, window, cx| {
                    this.update(cx, |m, cx| {
                        // It may have been started (from the tray icon) since the question came up.
                        if m.state_of(&name).active() || m.wait_for_copy(&name, cx) {
                            return;
                        }
                        match m.lib.delete(&name) {
                            Ok(()) => {
                                m.runtimes.remove(&name);
                                m.flash = Some(trf!("Se eliminó «{}»", name));
                            }
                            Err(e) => m.flash = Some(trf!("No se pudo eliminar: {}", format!("{:#}", e))),
                        }
                        m.refresh();
                        cx.notify();
                    });
                    let _ = window;
                    true
                })
        });
    }

    pub(crate) fn open_duplicate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(vm) = self.selected_vm().cloned() else { return };
        if self.state_of(&vm.config.name).active() {
            return;
        }
        let name = crate::new_vm::free_name(&trf!("{} copia", vm.config.name), &self.names());
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let this = cx.entity();
        window.open_dialog(cx, move |dialog, _w, _cx| {
            let (this, input_ok, vm) = (this.clone(), input.clone(), vm.clone());
            dialog
                .title(trf!("Duplicar {}", vm.config.name))
                .w(px(420.0))
                .child(
                    v_flex()
                        .gap_3()
                        .child(Input::new(&input).small())
                        .child(div().text_sm().child(tr("Copia la configuración y los discos. Los snapshots quedan en la original."))),
                )
                .footer(footer(tr("Duplicar"), false))
                .on_ok(move |_, window, cx| {
                    let name = input_ok.read(cx).value().trim().to_string();
                    match this.update(cx, |m, cx| m.duplicate(&vm, name, cx)) {
                        Ok(()) => true,
                        Err(e) => crate::form::reject(e, window, cx),
                    }
                })
        });
    }

    fn duplicate(&mut self, vm: &Vm, name: String, cx: &mut Context<Self>) -> Result<(), String> {
        library::validate_name(&name).map_err(|e| e.to_string())?;
        if self.names().iter().any(|n| n.eq_ignore_ascii_case(&name)) {
            return Err(trf!("Ya hay una máquina llamada «{}»", name));
        }
        if self.state_of(&vm.config.name).active() || self.is_copying(&vm.config.name) {
            return Err(tr("La máquina tiene que estar apagada y sin copias en curso").into());
        }
        let (lib, vm, to) = (self.lib.clone(), vm.clone(), name.clone());
        let copied = vm.config.name.clone();
        self.build(Some(copied), trf!("Duplicando «{}»…", vm.config.name), trf!("Se creó «{}»", name), cx, move |progress| {
            lib.duplicate(&vm, &to, &mut |done, total| progress(trf!("Duplicando «{}»… {}%", vm.config.name, done * 100 / total.max(1))))
        })
    }

    pub fn autostart(&mut self, name: &str, cx: &mut Context<Self>) {
        self.selected = Some(name.to_string());
        self.start(name, cx);
    }

    /// What is going on, or the result of the last action.
    pub(crate) fn message(&self) -> Option<String> {
        let progress = self.creating.lock().unwrap().clone();
        progress.or_else(|| self.snap_busy.lock().unwrap().clone()).or_else(|| self.flash.clone())
    }

    pub(crate) fn create_vm(&mut self, opts: NewVm, cx: &mut Context<Self>) {
        let (lib, name) = (self.lib.clone(), opts.name.clone());
        let r = self.build(None, trf!("Creando «{}»…", name), trf!("Se creó «{}»", name), cx, move |progress| lib.create(opts, &mut |s| progress(s.to_string())));
        if let Err(e) = r {
            self.flash = Some(e);
            cx.notify();
        }
    }

    /// Makes a VM in the background with `work`, one at a time, and selects it. `source` is the VM it copies.
    fn build(
        &mut self,
        source: Option<String>,
        starting: String,
        done: String,
        cx: &mut Context<Self>,
        work: impl FnOnce(&dyn Fn(String)) -> anyhow::Result<Vm> + Send + 'static,
    ) -> Result<(), String> {
        if self.creating.lock().unwrap().is_some() {
            return Err(tr("Ya hay una máquina creándose, esperá a que termine").into());
        }
        *self.creating.lock().unwrap() = Some(starting);
        self.copying.extend(source.clone());
        let progress = self.creating.clone();
        let task = cx.background_spawn(async move { work(&|s| *progress.lock().unwrap() = Some(s)).map(|v| v.config.name) });
        let creating = self.creating.clone();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            *creating.lock().unwrap() = None;
            let _ = this.update(cx, |m, cx| {
                if let Some(name) = source {
                    m.copy_ended(&name);
                }
                match result {
                    Ok(name) => {
                        m.flash = Some(done);
                        m.refresh();
                        m.selected = Some(name);
                    }
                    Err(e) => m.flash = Some(trf!("No se pudo crear la máquina: {}", format!("{:#}", e))),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
        Ok(())
    }
}

fn describe(r: &Result<StopReason, String>) -> String {
    match r {
        Ok(StopReason::PowerOff) => tr("El invitado se apagó").into(),
        Ok(StopReason::Reset) => tr("El invitado se reinició").into(),
        Ok(StopReason::HostRequest) => tr("VM detenida").into(),
        Ok(StopReason::DebugExit(c)) => trf!("El invitado terminó con código {}", c),
        Ok(StopReason::Error(e)) => trf!("La VM se detuvo con un error: {}", e),
        Err(e) => trf!("No se pudo iniciar la VM: {}", e),
    }
}

/// Why VMs cannot run on this PC, if they cannot.
fn hypervisor_problem() -> Option<String> {
    if std::env::args().any(|a| a == "--pretend-no-hypervisor") {
        return Some("prueba".into());
    }
    hv::whp::Whp::new().err().map(|e| e.to_string())
}

pub(crate) fn human_bytes(b: u64) -> String {
    match b {
        b if b >= 1 << 30 => format!("{:.1} GB", b as f64 / (1u64 << 30) as f64).replace(".0 ", " ").replace('.', i18n::current().decimal().encode_utf8(&mut [0; 4])),
        b if b >= 1 << 20 => format!("{} MB", b >> 20),
        b => format!("{} KB", b.div_ceil(1024)),
    }
}

/// Self-test helper: the first `n` bytes of the VM's disk number `index`.
fn read_disk_head(vm: &Vm, index: usize, n: usize) -> Option<Vec<u8>> {
    use std::io::Read;
    let d = vm.config.disks.get(index)?;
    let mut f = std::fs::File::open(vm.resolve_disk(d)).ok()?;
    let mut b = vec![0; n];
    f.read_exact(&mut b).ok()?;
    Some(b)
}
