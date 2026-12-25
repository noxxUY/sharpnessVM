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
use gpui_component::{ActiveTheme, Disableable, Selectable, Sizable, WindowExt, h_flex, v_flex};
use library::snapshot::{self, Snapshot};
use library::{Library, NewVm, Vm};

use crate::runner::{self, Event, Session};
use crate::screen::ScreenView;
use crate::terminal::{SharedInput, TerminalView};

/// The two views of a running VM.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Screen,
    Console,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RunState {
    Starting,
    Running,
    /// Running, but the vCPUs are parked (Pausar).
    Paused,
    Stopping,
    Stopped,
}

impl RunState {
    fn label(self) -> &'static str {
        match self {
            RunState::Starting => "Iniciando…",
            RunState::Running => "En ejecución",
            RunState::Paused => "En pausa",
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
    screen: Entity<ScreenView>,
    tab: Tab,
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
    /// Progress line of a snapshot being taken or restored in the background.
    snap_busy: Arc<Mutex<Option<String>>>,
    /// Snapshots of the selected VM (with the disk space each uses), and which VM they belong to.
    snapshots: Vec<(Snapshot, u64)>,
    snapshots_of: Option<String>,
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
    resolution: Entity<InputState>,
    alpine: bool,
    gpu: bool,
}

impl Render for NewVmForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let label = |t: &'static str| div().w(px(120.0)).text_color(cx.theme().muted_foreground).child(t);
        v_flex()
            .gap_3()
            .child(h_flex().items_center().child(label("Nombre")).child(div().flex_1().child(Input::new(&self.name))))
            .child(h_flex().items_center().child(label("Memoria (MiB)")).child(div().flex_1().child(Input::new(&self.memory))))
            .child(h_flex().items_center().child(label("CPUs")).child(div().flex_1().child(Input::new(&self.cpus))))
            .child(h_flex().items_center().child(label("Resolución")).child(div().flex_1().child(Input::new(&self.resolution))))
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child("Tamaño de la pantalla, por ejemplo 800x600, 1280x720, 1280x1024 o 1920x1080."),
            )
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
            .child(
                Checkbox::new("gpu")
                    .label("Aceleración 3D")
                    .checked(self.gpu)
                    .on_click(cx.listener(|this, checked: &bool, _w, cx| {
                        this.gpu = *checked;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child("La VM usa la placa de video de esta PC. El Linux de adentro necesita el driver virtio-gpu y Mesa."),
            )
    }
}

impl Manager {
    pub fn new(
        selftest_vm: Option<String>,
        selftest_screen_vm: Option<String>,
        selftest_menu_vm: Option<String>,
        selftest_snapshot_vm: Option<String>,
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
        Self { lib, vms, selected, runtimes: HashMap::new(), creating: Arc::new(Mutex::new(None)), flash: None,
            snap_busy: Arc::new(Mutex::new(None)),
            snapshots: Vec::new(),
            snapshots_of: None,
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
            }) }
    }

    fn refresh(&mut self) {
        self.snapshots_of = None;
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
        let mut changed = self.creating.lock().unwrap().is_some() || self.snap_busy.lock().unwrap().is_some();
        for (name, rt) in self.runtimes.iter_mut() {
            let visible = rt.tab == Tab::Screen && self.selected.as_ref() == Some(name);
            rt.screen.update(cx, |s, _| s.set_visible(visible));
            loop {
                match rt.session.events.try_recv() {
                    Ok(Event::Ready { control, input, display, ps2, pointer }) => {
                        *rt.input.lock().unwrap() = Some(input);
                        rt.screen.update(cx, |s, cx| s.attach(display, ps2, pointer, cx));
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
                        rt.screen.update(cx, |s, cx| s.detach(cx));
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
                        if st.snapshot {
                            st.stage = 50;
                            st.since = std::time::Instant::now();
                        } else {
                            self.stop(cx);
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
                            println!("selftest: waiting for pixels: display={} mode={:?} frames={} tab_screen={}", s.has_display(), s.mode(), s.frames, rt.tab == Tab::Screen);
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
                        match crate::capture::save_own_window_png(&dir.join("gui-pantalla.png")) {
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
                            "selftest: scrolling guest for {wall:.1}s: {frames} unique frames shown = {:.1} fps; process CPU {:.0}% of one core (includes the vCPU threads); GUI cost per new frame: {}",
                            frames as f64 / wall,
                            cpu / wall * 100.0,
                            s.cost_summary(),
                        );
                        self.stop(cx);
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
                        (Some(before), _) if before == (1024, 768) => {
                            println!("selftest: the menu was already 1024x768, nothing to switch");
                            self.stop(cx);
                            st.stage = 3;
                        }
                        (Some(before), Some((w, h, lit))) if (w, h) == (1024, 768) && lit > 300 => {
                            println!("selftest: MODE_SWITCH_OK the screen followed the guest from {}x{} to {w}x{h} ({lit} lit pixels, {} images built)", before.0, before.1, s.frames);
                            self.save_screenshots(cx, &st.vm, "mode-switch");
                            self.stop(cx);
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
                    self.toggle_pause(cx);
                    let rt = self.runtimes.get(&st.vm).unwrap();
                    let paused = rt.state == RunState::Paused && rt.control.as_ref().is_some_and(|c| c.is_paused());
                    if !paused {
                        fail("Pausar did not pause the VM", cx);
                    }
                    println!("selftest: PAUSE_OK the VM is paused");
                    self.toggle_pause(cx);
                    let rt = self.runtimes.get(&st.vm).unwrap();
                    if rt.state != RunState::Running || rt.control.as_ref().is_some_and(|c| c.is_paused()) {
                        fail("Reanudar did not resume the VM", cx);
                    }
                    println!("selftest: RESUME_OK; taking a snapshot while the VM runs");
                    self.take_snapshot("selftest A".into(), cx);
                    st.stage = 52;
                    st.since = std::time::Instant::now();
                }
            }
            52 => {
                if self.snap_busy.lock().unwrap().is_none() {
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
                    self.stop(cx);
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
        match crate::capture::save_own_window_png(&dir.join(format!("gui-{name}.png"))) {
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

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.start_inner(cx) {
            if let Some(rt) = self.selected.as_ref().and_then(|n| self.runtimes.get(n)) {
                let handle = match rt.tab {
                    Tab::Screen => rt.screen.read(cx).focus_handle_pub(),
                    Tab::Console => rt.terminal.read(cx).focus_handle_pub(),
                };
                window.focus(&handle, cx);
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
        let screen = cx.new(ScreenView::new);
        self.runtimes.insert(
            name,
            Runtime { state: RunState::Starting, control: None, session, input, terminal, screen, tab: Tab::Screen, note: None },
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

    /// Changes 3D acceleration of the selected (stopped) VM.
    fn set_gpu(&mut self, on: bool, cx: &mut Context<Self>) {
        let Some(name) = self.selected.clone() else { return };
        if self.state_of(&name).active() {
            return;
        }
        if let Some(vm) = self.vms.iter_mut().find(|v| v.config.name == name) {
            let before = std::mem::replace(&mut vm.config.gpu, on);
            if let Err(e) = self.lib.save(vm) {
                vm.config.gpu = before;
                self.flash = Some(format!("No se pudo guardar la configuración: {e:#}"));
            }
        }
        cx.notify();
    }

    fn toggle_pause(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.selected.clone() else { return };
        let Some(rt) = self.runtimes.get_mut(&name) else { return };
        let Some(control) = rt.control.clone() else { return };
        match rt.state {
            RunState::Running => {
                if control.pause(Duration::from_secs(5)) {
                    rt.state = RunState::Paused;
                } else {
                    control.resume();
                    self.flash = Some("No se pudo pausar la VM".into());
                }
            }
            RunState::Paused => {
                control.resume();
                rt.state = RunState::Running;
            }
            _ => {}
        }
        cx.notify();
    }

    fn reload_snapshots(&mut self) {
        let Some(vm) = self.selected_vm().cloned() else {
            self.snapshots.clear();
            self.snapshots_of = None;
            return;
        };
        self.snapshots = snapshot::list(&vm).into_iter().map(|s| {
            let used = snapshot::used_bytes(&vm, &s);
            (s, used)
        }).collect();
        self.snapshots_of = Some(vm.config.name);
    }

    fn open_snapshot_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let default = format!("Snapshot {}", chrono::Local::now().format("%d/%m %H:%M"));
        let input = cx.new(|cx| InputState::new(window, cx).default_value(default).placeholder("Nombre del snapshot"));
        let running = self.selected.as_deref().is_some_and(|n| self.state_of(n).active());
        let this = cx.entity();
        window.open_dialog(cx, move |dialog, _w, _cx| {
            let (this, input_ok) = (this.clone(), input.clone());
            let note = if running {
                "Se guarda una copia de los discos. La VM se pausa un momento mientras se copia. Lo que Linux todavía no \
                 escribió al disco no queda en el snapshot (como si se cortara la luz en ese instante)."
            } else {
                "Se guarda una copia de los discos de la VM, para poder volver a este punto más adelante."
            };
            dialog
                .title("Tomar snapshot")
                .w(px(460.0))
                .child(v_flex().gap_3().child(Input::new(&input)).child(div().text_sm().child(note)))
                .footer(footer("Guardar", false))
                .on_ok(move |_, _window, cx| {
                    let name = input_ok.read(cx).value().to_string();
                    this.update(cx, |m, cx| m.take_snapshot(name, cx));
                    true
                })
        });
    }

    /// Copies the disks of the selected VM into a new snapshot, in the background. A running VM is
    /// paused for the copy and resumed afterwards (a VM the user paused stays paused).
    fn take_snapshot(&mut self, name: String, cx: &mut Context<Self>) {
        let Some(vm) = self.selected_vm().cloned() else { return };
        if self.snap_busy.lock().unwrap().is_some() {
            self.flash = Some("Ya hay un snapshot en curso, esperá a que termine".into());
            cx.notify();
            return;
        }
        let control = match self.state_of(&vm.config.name) {
            RunState::Stopped => None,
            RunState::Running | RunState::Paused => self.runtimes.get(&vm.config.name).and_then(|r| r.control.clone()),
            RunState::Starting | RunState::Stopping => {
                self.flash = Some("Esperá a que la VM termine de iniciar o de detenerse".into());
                cx.notify();
                return;
            }
        };
        let label = name.trim().to_string();
        *self.snap_busy.lock().unwrap() = Some(format!("Guardando el snapshot «{label}»…"));
        let busy = self.snap_busy.clone();
        let task = cx.background_spawn(async move {
            let was_paused = control.as_ref().is_some_and(|c| c.is_paused());
            if let Some(c) = &control {
                if !c.pause(Duration::from_secs(10)) {
                    if !was_paused {
                        c.resume();
                    }
                    return Err("no se pudo pausar la VM".to_string());
                }
            }
            let r = snapshot::take(&vm, &name, control.is_some(), &mut |done, total| {
                *busy.lock().unwrap() = Some(format!("Guardando el snapshot «{label}»… {}%", done * 100 / total.max(1)));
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
                m.flash = Some(match result {
                    Ok(n) => format!("Snapshot «{n}» guardado"),
                    Err(e) => format!("No se pudo guardar el snapshot: {e}"),
                });
                m.snapshots_of = None;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn confirm_restore(&mut self, id: String, label: String, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity();
        window.open_dialog(cx, move |dialog, _w, _cx| {
            let (this, id) = (this.clone(), id.clone());
            dialog
                .title("Restaurar snapshot")
                .child(format!(
                    "¿Volver los discos a como estaban en «{label}»? Todo lo que cambió en los discos desde entonces se pierde \
                     (si querés conservarlo, tomá antes otro snapshot)."
                ))
                .footer(footer("Restaurar", true))
                .on_ok(move |_, _w, cx| {
                    this.update(cx, |m, cx| m.restore_snapshot(id.clone(), cx));
                    true
                })
        });
    }

    fn restore_snapshot(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(vm) = self.selected_vm().cloned() else { return };
        if self.state_of(&vm.config.name).active() {
            self.flash = Some("Apagá la VM antes de restaurar un snapshot".into());
            cx.notify();
            return;
        }
        if self.snap_busy.lock().unwrap().is_some() {
            return;
        }
        *self.snap_busy.lock().unwrap() = Some("Restaurando el snapshot…".into());
        let busy = self.snap_busy.clone();
        let task = cx.background_spawn(async move {
            let name = snapshot::list(&vm).into_iter().find(|s| s.id == id).map(|s| s.name).unwrap_or_default();
            snapshot::restore(&vm, &id, &mut |done, total| {
                *busy.lock().unwrap() = Some(format!("Restaurando «{name}»… {}%", done * 100 / total.max(1)));
            })
            .map(|()| name)
            .map_err(|e| format!("{e:#}"))
        });
        let busy = self.snap_busy.clone();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            *busy.lock().unwrap() = None;
            let _ = this.update(cx, |m, cx| {
                m.flash = Some(match result {
                    Ok(n) => format!("Se restauró «{n}»: los discos volvieron a ese punto"),
                    Err(e) => format!("No se pudo restaurar: {e}"),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn confirm_delete_snapshot(&mut self, id: String, label: String, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity();
        window.open_dialog(cx, move |dialog, _w, _cx| {
            let (this, id) = (this.clone(), id.clone());
            dialog
                .title("Eliminar snapshot")
                .child(format!("¿Eliminar el snapshot «{label}»? Los discos actuales de la VM no cambian."))
                .footer(footer("Eliminar", true))
                .on_ok(move |_, _w, cx| {
                    this.update(cx, |m, cx| {
                        if let Some(vm) = m.selected_vm().cloned() {
                            m.flash = Some(match snapshot::delete(&vm, &id) {
                                Ok(()) => "Snapshot eliminado".into(),
                                Err(e) => format!("No se pudo eliminar el snapshot: {e:#}"),
                            });
                        }
                        m.snapshots_of = None;
                        cx.notify();
                    });
                    true
                })
        });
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
            resolution: cx.new(|cx| InputState::new(window, cx).default_value("1024x768").placeholder("1024x768")),
            alpine: true,
            gpu: false,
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
                    let (name, mem, cpus, res, alpine, gpu) = {
                        let f = form_for_ok.read(cx);
                        (
                            f.name.read(cx).value().to_string(),
                            f.memory.read(cx).value().to_string(),
                            f.cpus.read(cx).value().to_string(),
                            f.resolution.read(cx).value().to_string(),
                            f.alpine,
                            f.gpu,
                        )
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
                        let resolution = if res.trim().is_empty() {
                            None
                        } else {
                            let (w, h) = devices::edid::parse_resolution(&res)?;
                            devices::edid::check_resolution(w, h, devices::bochs::VRAM_SIZE)?;
                            Some((w, h))
                        };
                        Ok(NewVm { name: name.trim().to_string(), memory_mib, cpus, alpine_disk: alpine, disk_size_mib: 1024, resolution, gpu })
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
        if self.snapshots_of != self.selected {
            self.reload_snapshots();
        }
        let creating = self.creating.lock().unwrap().clone();
        let snap_busy = self.snap_busy.lock().unwrap().clone();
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
                RunState::Starting | RunState::Stopping | RunState::Paused => theme.warning,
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
                let active = rt.is_some_and(|r| r.state.active());
                let mut col = v_flex().gap_2().p_4().child(div().text_xl().child(vm.config.name.clone()));
                if active {
                    // While running the screen gets the room; the full details come back on stop.
                    col = col.child(
                        div().text_sm().text_color(theme.muted_foreground).child(format!(
                            "{} · {} MiB · {} CPU",
                            sel_state.label(),
                            vm.config.memory_mib,
                            vm.config.cpus
                        )),
                    );
                    if let Some(note) = rt.and_then(|r| r.note.clone()) {
                        col = col.child(div().text_color(theme.warning).child(note));
                    }
                    col.into_any_element()
                } else {
                col = col
                    .child(row("Estado", sel_state.label().to_string()))
                    .child(row("Memoria", format!("{} MiB", vm.config.memory_mib)))
                    .child(row("CPUs", vm.config.cpus.to_string()))
                    .child(
                        h_flex().gap_3().child(div().w(px(110.0)).text_color(theme.muted_foreground).child("Gráficos")).child(
                            Checkbox::new("vm-gpu")
                                .label("Aceleración 3D (usa la placa de video de esta PC)")
                                .checked(vm.config.gpu)
                                .on_click(cx.listener(|this, checked: &bool, _w, cx| this.set_gpu(*checked, cx))),
                        ),
                    )
                    .child(row("Discos", disks))
                    .child(row("Firmware", vm.firmware_path().display().to_string()))
                    .child(row("Carpeta", vm.dir.display().to_string()));
                if let Some(note) = rt.and_then(|r| r.note.clone()) {
                    col = col.child(div().text_color(theme.warning).child(note));
                }
                col = col.child(div().pt_3().text_lg().child("Snapshots"));
                if self.snapshots.is_empty() {
                    col = col.child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("Todavía no hay snapshots. Con «Snapshot» guardás una copia de los discos para volver a ese punto."),
                    );
                }
                for (snap, used) in &self.snapshots {
                    let (id_r, id_d) = (snap.id.clone(), snap.id.clone());
                    let (name_r, name_d) = (snap.name.clone(), snap.name.clone());
                    let busy = snap_busy.is_some();
                    col = col.child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(v_flex().flex_1().child(div().child(snap.name.clone())).child(
                                div().text_xs().text_color(theme.muted_foreground).child(format!(
                                    "{} · {} en disco{}",
                                    snap.created_display(),
                                    human_bytes(*used),
                                    if snap.taken_while_running { " · tomado con la VM encendida" } else { "" }
                                )),
                            ))
                            .child(
                                Button::new(SharedString::from(format!("snap-restore-{}", snap.id)))
                                    .label("Restaurar")
                                    .small()
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, w, cx| this.confirm_restore(id_r.clone(), name_r.clone(), w, cx))),
                            )
                            .child(
                                Button::new(SharedString::from(format!("snap-delete-{}", snap.id)))
                                    .label("Eliminar")
                                    .small()
                                    .ghost()
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, w, cx| this.confirm_delete_snapshot(id_d.clone(), name_d.clone(), w, cx))),
                            ),
                    );
                }
                    col.into_any_element()
                }
            }
        };

        let console: gpui::AnyElement = match self.selected.as_ref().and_then(|n| self.runtimes.get(n)) {
            Some(rt) => {
                let name = self.selected.clone().unwrap_or_default();
                let tab_button = |id: &'static str, label: &'static str, tab: Tab| {
                    let name = name.clone();
                    Button::new(id)
                        .label(label)
                        .ghost()
                        .small()
                        .selected(rt.tab == tab)
                        .on_click(cx.listener(move |this, _, _w, cx| {
                            if let Some(rt) = this.runtimes.get_mut(&name) {
                                rt.tab = tab;
                            }
                            cx.notify();
                        }))
                };
                let hint = match rt.tab {
                    Tab::Screen => {
                        let focused = rt.screen.read(cx).focus_handle_pub().is_focused(window);
                        rt.screen.read(cx).status(focused)
                    }
                    Tab::Console => "Consola serie (COM1) · clic para escribir · Shift+RePág para el historial".to_string(),
                };
                let body: gpui::AnyElement = match rt.tab {
                    Tab::Screen => rt.screen.clone().into_any_element(),
                    Tab::Console => rt.terminal.clone().into_any_element(),
                };
                v_flex()
                    .flex_1()
                    .min_h(px(120.0))
                    .border_t_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .gap_1()
                            .px_2()
                            .py_1()
                            .items_center()
                            .child(tab_button("tab-screen", "Pantalla", Tab::Screen))
                            .child(tab_button("tab-console", "Consola", Tab::Console))
                            .child(div().px_2().text_xs().text_color(theme.muted_foreground).child(hint)),
                    )
                    .child(div().flex_1().min_h_0().child(body))
                    .into_any_element()
            }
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
                Button::new("pause")
                    .label(if sel_state == RunState::Paused { "Reanudar" } else { "Pausar" })
                    .disabled(!matches!(sel_state, RunState::Running | RunState::Paused))
                    .on_click(cx.listener(|this, _, _w, cx| this.toggle_pause(cx))),
            )
            .child(
                Button::new("snapshot")
                    .label("Snapshot")
                    .disabled(!has_sel || snap_busy.is_some() || matches!(sel_state, RunState::Starting | RunState::Stopping))
                    .on_click(cx.listener(|this, _, w, cx| this.open_snapshot_dialog(w, cx))),
            )
            .child(
                Button::new("delete")
                    .danger()
                    .label("Eliminar")
                    .disabled(!has_sel || sel_state.active())
                    .on_click(cx.listener(|this, _, w, cx| this.delete_selected(w, cx))),
            );

        let banner = creating.or(snap_busy).or_else(|| self.flash.clone());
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

fn human_bytes(b: u64) -> String {
    match b {
        b if b >= 1 << 30 => format!("{:.1} GB", b as f64 / (1u64 << 30) as f64),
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

#[allow(dead_code)]
fn _assert_app(_: &App) {}
