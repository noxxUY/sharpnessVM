//! "Pantalla": shows the guest framebuffer and sends the keyboard to its PS/2 controller.
//!
//! A 16 ms timer polls the [`Display`]; the picture is only copied and turned into a GPUI image
//! when the guest changed it (the live framebuffer is compared in place first). Painting reuses
//! the approach measured in `fbdemo.rs`: `paint_image` for the new frame and `drop_image` for the
//! previous one so atlas textures do not pile up. While the view is not on screen the timer does
//! nothing.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use devices::display::{Display, DisplayMode};
use devices::i8042::Ps2Input;
use gpui::prelude::*;
use gpui::{
    App, Bounds, Context, Corners, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent, KeyUpEvent,
    ModifiersChangedEvent, ParentElement, Render, RenderImage, Styled, Window, canvas, div, point, px, rgb, size,
};
use image::{Frame, RgbaImage};
use smallvec::SmallVec;

use crate::scancodes::{self, Code, LALT, LCTRL, LSHIFT};

const POLL: Duration = Duration::from_millis(16);
/// The timer pauses when the view has not been rendered for this long (another tab is showing).
const HIDDEN_AFTER: Duration = Duration::from_millis(400);

/// Typing performed by the self-test: one key per timer tick.
enum Action {
    Press(scancodes::Translated),
}

pub struct ScreenView {
    display: Option<Arc<dyn Display>>,
    ps2: Option<Ps2Input>,
    focus: FocusHandle,
    mode: Option<DisplayMode>,
    /// Last picture shown, tightly packed BGRX rows.
    raw: Vec<u8>,
    image: Option<Arc<RenderImage>>,
    /// Images already replaced; released with `drop_image` on the next paint.
    retired: Vec<Arc<RenderImage>>,
    last_render: Instant,
    /// Keys currently down (by GPUI key name) and the code sent for them.
    pressed: HashMap<String, Code>,
    sent_shift: bool,
    sent_ctrl: bool,
    sent_alt: bool,
    queue: VecDeque<Action>,
    /// Unique frames turned into images since the VM started.
    pub frames: u64,
    window: (Instant, u64),
    /// Frames per second over the last full second (for the status line and the self-test).
    pub fps: f32,
    /// Time spent comparing/copying/building images and painting them (measurements).
    build_ns: u64,
    paint_ns: u64,
    painted: u64,
}

impl ScreenView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                let alive = this
                    .update(cx, |v, cx| {
                        if v.tick() {
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        })
        .detach();
        Self {
            display: None,
            ps2: None,
            focus: cx.focus_handle(),
            mode: None,
            raw: Vec::new(),
            image: None,
            retired: Vec::new(),
            last_render: Instant::now(),
            pressed: HashMap::new(),
            sent_shift: false,
            sent_ctrl: false,
            sent_alt: false,
            queue: VecDeque::new(),
            frames: 0,
            window: (Instant::now(), 0),
            fps: 0.0,
            build_ns: 0,
            paint_ns: 0,
            painted: 0,
        }
    }

    /// Connects a (new) machine; a guest reset calls this again with the rebuilt devices.
    pub fn attach(&mut self, display: Option<Arc<dyn Display>>, ps2: Ps2Input, cx: &mut Context<Self>) {
        self.display = display;
        self.ps2 = Some(ps2);
        self.reset_input();
        self.drop_picture();
        cx.notify();
    }

    /// The machine is gone: keep showing nothing and forget the input path.
    pub fn detach(&mut self, cx: &mut Context<Self>) {
        self.display = None;
        self.ps2 = None;
        self.reset_input();
        self.drop_picture();
        cx.notify();
    }

    pub fn focus_handle_pub(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub fn mode(&self) -> Option<DisplayMode> {
        self.mode
    }

    #[allow(dead_code)]
    pub fn has_display(&self) -> bool {
        self.display.is_some()
    }

    /// Queues `text` to be typed through the PS/2 keyboard (self-test).
    pub fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            let (key, ch) = if c == '\n' { ("enter".to_string(), None) } else { (c.to_string(), Some(c.to_string())) };
            if let Some(t) = scancodes::translate(&key, ch.as_deref(), false, false) {
                self.queue.push_back(Action::Press(t));
            }
        }
    }

    fn drop_picture(&mut self) {
        self.retired.extend(self.image.take());
        self.mode = None;
        self.raw.clear();
    }

    fn reset_input(&mut self) {
        self.pressed.clear();
        self.sent_shift = false;
        self.sent_ctrl = false;
        self.sent_alt = false;
        self.queue.clear();
    }

    fn send(&self, c: Code, down: bool) {
        if let Some(p) = &self.ps2 {
            p.key(c.code, c.extended, down);
        }
    }

    fn set_shift(&mut self, on: bool) {
        if self.sent_shift != on {
            self.sent_shift = on;
            self.send(LSHIFT, on);
        }
    }

    fn set_ctrl(&mut self, on: bool) {
        if self.sent_ctrl != on {
            self.sent_ctrl = on;
            self.send(LCTRL, on);
        }
    }

    fn set_alt(&mut self, on: bool) {
        if self.sent_alt != on {
            self.sent_alt = on;
            self.send(LALT, on);
        }
    }

    /// Releases everything the guest thinks is down (focus lost, machine reset).
    fn release_all(&mut self) {
        let down: Vec<Code> = self.pressed.drain().map(|(_, c)| c).collect();
        for c in down {
            self.send(c, false);
        }
        self.set_shift(false);
        self.set_ctrl(false);
        self.set_alt(false);
    }

    fn on_modifiers(&mut self, ev: &ModifiersChangedEvent) {
        if self.ps2.is_none() {
            return;
        }
        let m = &ev.modifiers;
        self.set_shift(m.shift);
        self.set_ctrl(m.control);
        self.set_alt(m.alt);
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        if self.ps2.is_none() {
            return;
        }
        let ks = &ev.keystroke;
        if ks.modifiers.platform {
            return;
        }
        // AltGr arrives as Ctrl+Alt with `prefer_character_input`: it only builds a character.
        let char_input = ev.prefer_character_input;
        let (ctrl, alt) = (ks.modifiers.control && !char_input, ks.modifiers.alt && !char_input);
        let Some(t) = scancodes::translate(&ks.key, ks.key_char.as_deref(), ctrl, alt) else { return };
        self.set_ctrl(ctrl);
        self.set_alt(alt);
        let host_shift = ks.modifiers.shift;
        self.set_shift(t.force_shift.unwrap_or(host_shift));
        self.send(t.code, true);
        self.pressed.insert(ks.key.to_string(), t.code);
        self.set_shift(host_shift);
        cx.stop_propagation();
    }

    fn on_key_up(&mut self, ev: &KeyUpEvent, cx: &mut Context<Self>) {
        if let Some(code) = self.pressed.remove(ev.keystroke.key.as_str()) {
            self.send(code, false);
            cx.stop_propagation();
        }
    }

    /// Timer step: types queued text, then refreshes the picture. Returns true if the view changed.
    fn tick(&mut self) -> bool {
        if let Some(Action::Press(t)) = self.queue.pop_front() {
            self.set_shift(t.force_shift.unwrap_or(false));
            self.send(t.code, true);
            self.send(t.code, false);
            self.set_shift(false);
        }
        if self.last_render.elapsed() > HIDDEN_AFTER {
            return false;
        }
        let Some(display) = self.display.clone() else { return self.image.is_some() && self.clear_if_needed() };
        let Some(scan) = display.scanout() else { return self.clear_if_needed() };
        if Some(scan.mode) == self.mode && scan.eq_packed(&self.raw) {
            return false;
        }
        let started = Instant::now();
        if !scan.copy_packed(&mut self.raw) {
            return self.clear_if_needed();
        }
        self.mode = Some(scan.mode);
        let (w, h) = (scan.mode.width, scan.mode.height);
        // GPUI images are BGRA; the guest's unused byte is usually 0, so force opaque alpha.
        let mut data = self.raw.clone();
        for px in data.chunks_exact_mut(4) {
            px[3] = 0xFF;
        }
        let Some(img) = RgbaImage::from_raw(w, h, data) else { return false };
        let img = Arc::new(RenderImage::new(SmallVec::<[Frame; 1]>::from_elem(Frame::new(img), 1)));
        self.retired.extend(self.image.replace(img));
        self.frames += 1;
        self.build_ns += started.elapsed().as_nanos() as u64;
        let now = Instant::now();
        if now.duration_since(self.window.0) >= Duration::from_secs(1) {
            self.fps = (self.frames - self.window.1) as f32 / now.duration_since(self.window.0).as_secs_f32();
            self.window = (now, self.frames);
        }
        true
    }

    fn clear_if_needed(&mut self) -> bool {
        let had = self.image.is_some() || self.mode.is_some();
        self.drop_picture();
        had
    }

    /// Non-black pixels in the last picture shown (sampled), and the picture size.
    pub fn lit_pixels(&self) -> Option<(u32, u32, usize)> {
        let m = self.mode?;
        let lit = self.raw.chunks_exact(4).step_by(5).filter(|p| p[0] | p[1] | p[2] != 0).count();
        Some((m.width, m.height, lit))
    }

    pub fn display_handle(&self) -> Option<Arc<dyn Display>> {
        self.display.clone()
    }

    /// "copy+build 0.9 ms, paint_image 0.3 ms" averages for the measurements report.
    pub fn cost_summary(&self) -> String {
        format!(
            "compare+copy+build {:.2} ms, paint_image {:.2} ms (average over {} frames / {} paints)",
            self.build_ns as f64 / self.frames.max(1) as f64 / 1e6,
            self.paint_ns as f64 / self.painted.max(1) as f64 / 1e6,
            self.frames,
            self.painted
        )
    }

    fn paint(&mut self, bounds: Bounds<gpui::Pixels>, window: &mut Window) {
        let started = Instant::now();
        for old in self.retired.drain(..) {
            let _ = window.drop_image(old);
        }
        let (Some(img), Some(m)) = (&self.image, self.mode) else { return };
        let (w, h) = (px(m.width as f32), px(m.height as f32));
        let scale = (bounds.size.width / w).min(bounds.size.height / h);
        let sz = size(w * scale, h * scale);
        let origin = bounds.origin + point((bounds.size.width - sz.width) / 2.0, (bounds.size.height - sz.height) / 2.0);
        let b = Bounds { origin, size: sz };
        let _ = window.paint_image(b, b, Corners::default(), img.clone(), 0, false);
        self.paint_ns += started.elapsed().as_nanos() as u64;
        self.painted += 1;
    }
}

impl Focusable for ScreenView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ScreenView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.last_render = Instant::now();
        let focused = self.focus.is_focused(window);
        if !focused && (!self.pressed.is_empty() || self.sent_shift || self.sent_ctrl || self.sent_alt) {
            self.release_all();
        }
        let view = cx.entity();
        let message = match (&self.display, self.mode) {
            (None, _) => Some("Sin señal: la VM no está en ejecución o no tiene pantalla"),
            (Some(_), None) => Some("Esperando que el invitado inicialice la pantalla…"),
            (Some(_), Some(_)) => None,
        };
        div()
            .relative()
            .id("guest-screen")
            .track_focus(&self.focus)
            .key_context("GuestScreen")
            .size_full()
            .bg(rgb(0x000000))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _w, cx| this.on_key_down(ev, cx)))
            .on_key_up(cx.listener(|this, ev: &KeyUpEvent, _w, cx| this.on_key_up(ev, cx)))
            .on_modifiers_changed(cx.listener(|this, ev: &ModifiersChangedEvent, _w, _cx| this.on_modifiers(ev)))
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _ev, window, cx| window.focus(&this.focus, cx)))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        view.update(cx, |v, _| v.paint(bounds, window));
                    },
                )
                .size_full(),
            )
            .when_some(message, |d, m| {
                d.child(div().absolute().size_full().flex().items_center().justify_center().text_color(rgb(0x8b949e)).child(m))
            })
    }
}

impl ScreenView {
    /// One line for the tab header.
    pub fn status(&self, focused: bool) -> String {
        let hint = if focused { "teclado capturado · clic fuera para soltarlo" } else { "clic en la pantalla para capturar el teclado" };
        match self.mode {
            Some(m) => format!("{}×{} · {:.0} fps · {hint}", m.width, m.height, self.fps),
            None => hint.to_string(),
        }
    }
}
