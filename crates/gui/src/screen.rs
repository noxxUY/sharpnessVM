//! The screen of a VM: shows the guest framebuffer and sends the keyboard to its PS/2 controller.
//!
//! A timer polls the [`Display`]; the picture is only copied and turned into a GPUI image when the
//! guest changed it: a GPU counts its frames, a plain framebuffer is compared in place first. Painting reuses
//! the approach measured in `fbdemo.rs`: `paint_image` for the new frame and `drop_image` for the
//! previous one so atlas textures do not pile up. While the view is not on screen the timer does
//! nothing.

use i18n::app::tr;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use devices::display::{Display, DisplayMode};
use devices::virtio::input::ABS_MAX;
use engine::client::{Keyboard, Pointer};
use gpui::prelude::*;
use gpui::{
    App, Bounds, Context, Corners, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent, KeyUpEvent,
    ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, Render,
    RenderImage, ScrollDelta, ScrollEvent, Styled, Window, canvas, div, point, px, rgb, size,
};
use image::{Frame, RgbaImage};
use smallvec::SmallVec;

use crate::brand::{self, Mark};
#[cfg(windows)]
use crate::{cursor::GuestCursor, hook::KeyboardHook};
#[cfg(not(windows))]
use crate::host_linux::{GuestCursor, KeyboardHook};
use crate::scancodes::{self, Code, LALT, LCTRL, LSHIFT};

const POLL: Duration = Duration::from_millis(4);
/// How often the pixels of a display that does not count its frames are compared.
const COMPARE: Duration = Duration::from_millis(16);

/// Another program may have the keyboard for a moment, such as the one that switches windows.
#[cfg(not(windows))]
const HOOK_RETRY: Duration = Duration::from_millis(300);

/// How often the thumbnail is refreshed.
const PREVIEW: Duration = Duration::from_millis(400);

/// Typing performed by the self-test: one key per timer tick.
enum Action {
    Press(scancodes::Translated),
}

pub struct ScreenView {
    display: Option<Arc<dyn Display>>,
    ps2: Option<Keyboard>,
    /// Absolute pointer (virtio tablet); the host cursor over the picture drives it, no capture needed.
    pointer: Option<Pointer>,
    /// Where the picture was last painted (window coordinates, letterbox excluded).
    image_rect: Option<Bounds<Pixels>>,
    #[cfg(not(windows))]
    host_mouse: Option<Point<Pixels>>,
    /// Buttons the guest believes are down: bit 0 left, 1 right, 2 middle.
    mouse_buttons: u8,
    wheel_acc: f32,
    focus: FocusHandle,
    /// Whether the screen had keyboard focus the last time it rendered.
    focused: bool,
    /// Low-level keyboard hook while the keyboard is captured (see `hook.rs`).
    hook: Option<KeyboardHook>,
    /// Why the hook could not be installed for the current focus.
    hook_error: Option<String>,
    #[cfg(not(windows))]
    hook_retry: Instant,
    /// The host key released the capture: drop keyboard focus on the next render.
    pending_blur: bool,
    mode: Option<DisplayMode>,
    /// Last frame number shown, for displays that count them.
    frame: Option<u64>,
    compared: Instant,
    changed: Instant,
    cursor_seen: Option<u64>,
    cursor: GuestCursor,
    image: Option<Arc<RenderImage>>,
    /// What the window has in its texture atlas; released with `drop_image` when a newer picture is painted.
    painted_image: Option<Arc<RenderImage>>,
    /// The window of the VM is open and shows the screen.
    visible: bool,
    /// Set by the manager: the thumbnail in the details is showing (a few frames per second are enough).
    preview: bool,
    /// Keys currently down (by GPUI key name) and the code sent for them.
    pressed: HashMap<String, Code>,
    sent_shift: bool,
    sent_ctrl: bool,
    sent_alt: bool,
    queue: VecDeque<Action>,
    /// Unique frames turned into images since the VM started.
    pub frames: u64,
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
            pointer: None,
            image_rect: None,
            #[cfg(not(windows))]
            host_mouse: None,
            mouse_buttons: 0,
            wheel_acc: 0.0,
            focus: cx.focus_handle(),
            focused: false,
            hook: None,
            hook_error: None,
            #[cfg(not(windows))]
            hook_retry: Instant::now(),
            pending_blur: false,
            mode: None,
            frame: None,
            compared: Instant::now(),
            changed: Instant::now(),
            cursor_seen: None,
            cursor: Default::default(),
            image: None,
            painted_image: None,
            visible: false,
            preview: false,
            pressed: HashMap::new(),
            sent_shift: false,
            sent_ctrl: false,
            sent_alt: false,
            queue: VecDeque::new(),
            frames: 0,
            build_ns: 0,
            paint_ns: 0,
            painted: 0,
        }
    }

    /// Connects a (new) machine; a guest reset calls this again with the rebuilt devices.
    pub fn attach(&mut self, display: Option<Arc<dyn Display>>, ps2: Keyboard, pointer: Option<Pointer>, cx: &mut Context<Self>) {
        self.display = display;
        self.changed = Instant::now();
        self.ps2 = Some(ps2);
        self.pointer = pointer;
        self.reset_input();
        self.drop_picture();
        cx.notify();
    }

    /// The machine is gone: keep showing nothing and forget the input path.
    pub fn detach(&mut self, cx: &mut Context<Self>) {
        self.display = None;
        self.ps2 = None;
        self.pointer = None;
        self.reset_input();
        self.drop_picture();
        cx.notify();
    }

    pub fn set_visible(&mut self, v: bool) {
        if !v {
            self.cursor.clear();
        }
        self.visible = v;
    }

    /// The window that showed this screen is gone, and its textures with it.
    pub fn window_closed(&mut self) {
        self.set_visible(false);
        self.focused = false;
        self.painted_image = None;
        self.update_capture();
        self.release_all();
        #[cfg(not(windows))]
        self.cursor.forget();
    }

    pub fn set_preview(&mut self, v: bool) {
        self.preview = v;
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

    /// Presses `keys` together and releases them.
    pub fn press_combo(&mut self, keys: &[Code]) {
        for k in keys {
            self.send(*k, true);
        }
        for k in keys.iter().rev() {
            self.send(*k, false);
        }
    }

    /// Queues one named key (`down`, `enter`...) to be pressed through the PS/2 keyboard (self-test).
    pub fn press_named(&mut self, key: &str) {
        if let Some(t) = scancodes::translate(key, None, false, false) {
            self.queue.push_back(Action::Press(t));
        }
    }

    fn drop_picture(&mut self) {
        self.image_rect = None;
        self.image = None;
        self.mode = None;
        self.frame = None;
    }

    fn reset_input(&mut self) {
        self.hook = None; // its Drop releases whatever the old machine held
        self.pressed.clear();
        self.sent_shift = false;
        self.sent_ctrl = false;
        self.sent_alt = false;
        self.queue.clear();
        self.mouse_buttons = 0;
        self.wheel_acc = 0.0;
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
        if self.ps2.is_none() || self.capturing() {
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
        // On Wayland the captured keys come this way too.
        if self.capturing() {
            return cx.stop_propagation();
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

    /// Position of the host cursor inside the picture as guest tablet coordinates; `None` over the letterbox.
    fn tablet_pos(&self, pos: Point<Pixels>) -> Option<(u32, u32)> {
        let r = self.image_rect?;
        map_to_tablet(
            f32::from(pos.x - r.origin.x),
            f32::from(pos.y - r.origin.y),
            f32::from(r.size.width),
            f32::from(r.size.height),
        )
    }

    pub fn on_mouse_move(&mut self, ev: &MouseMoveEvent) {
        if let (Some(p), Some((x, y))) = (&self.pointer, self.tablet_pos(ev.position)) {
            p.abs(x, y);
        }
    }

    pub fn on_mouse_button(&mut self, button: MouseButton, position: Point<Pixels>, down: bool) {
        let bit = match button {
            MouseButton::Left => 1,
            MouseButton::Right => 2,
            MouseButton::Middle => 4,
            _ => return,
        };
        let Some(p) = &self.pointer else { return };
        if down {
            // Presses count only over the picture; the pointer first goes to the click spot.
            let Some((x, y)) = self.tablet_pos(position) else { return };
            p.abs(x, y);
            self.mouse_buttons |= bit;
        } else {
            // A release is always forwarded (also after dragging out of the picture) so no button sticks.
            if let Some((x, y)) = self.tablet_pos(position) {
                p.abs(x, y);
            }
            self.mouse_buttons &= !bit;
        }
        p.buttons(self.mouse_buttons);
    }

    fn on_wheel(&mut self, ev: &ScrollEvent) {
        let (Some(p), Some(_)) = (&self.pointer, self.tablet_pos(ev.position)) else { return };
        // One notch = one line (Windows sends 120 units per notch as 3 lines; pixel deltas use 40 px).
        let lines = match ev.delta {
            ScrollDelta::Lines(l) => l.y,
            ScrollDelta::Pixels(d) => f32::from(d.y) / 40.0,
        };
        self.wheel_acc += lines;
        let notches = self.wheel_acc.trunc();
        if notches != 0.0 {
            self.wheel_acc -= notches;
            p.wheel(notches as i32);
        }
    }

    /// Self-test: moves the pointer to the centre of the picture and clicks the left button, going
    /// through the same conversion as real mouse events. False if nothing has been painted yet.
    pub fn selftest_click_center(&mut self) -> bool {
        let Some(r) = self.image_rect else { return false };
        let c = r.origin + point(r.size.width / 2.0, r.size.height / 2.0);
        self.on_mouse_button(MouseButton::Left, c, true);
        self.on_mouse_button(MouseButton::Left, c, false);
        true
    }

    /// True while the low-level hook gives the guest the system key combinations too.
    pub fn capturing(&self) -> bool {
        self.hook.is_some()
    }

    /// Installs or removes the keyboard hook to match the state: it is wanted exactly while the screen
    /// has keyboard focus, its tab is showing, this program's window is in the foreground and a machine
    /// is attached. Returns true if the state shown to the user changed.
    #[cfg(windows)]
    fn update_capture(&mut self) -> bool {
        let want = self.focused && self.visible && self.ps2.is_some() && crate::hook::foreground_is_ours();
        if !self.focused {
            self.hook_error = None;
        }
        if !want {
            return self.hook.take().is_some();
        }
        if self.hook.is_none() && self.hook_error.is_none() {
            // The screen the user just left lets go at its next round: not an error, try again at ours.
            if crate::hook::busy() {
                return false;
            }
            self.release_all(); // the name-based path must not leave keys down behind the hook's back
            let Some(ps2) = self.ps2.clone() else { return false };
            let send: crate::hook::SendKey = Arc::new(move |code, extended, down| ps2.key(code, extended, down));
            match KeyboardHook::install(send) {
                Ok(h) => self.hook = Some(h),
                Err(e) => {
                    log::warn!("keyboard capture unavailable: {e:#}");
                    self.hook_error = Some(format!("{e:#}"));
                }
            }
            return true;
        }
        let Some(h) = &self.hook else { return false };
        if h.take_release_request() {
            self.hook = None;
            self.pending_blur = true;
            return true;
        }
        if h.lost() {
            self.hook = None; // comes back by itself when the window returns to the foreground
            return true;
        }
        false
    }

    /// Hands over the keys and lets go of the keyboard when it is time. [`Self::capture`] takes it.
    #[cfg(not(windows))]
    fn update_capture(&mut self) -> bool {
        self.cursor.refresh();
        let want = self.focused && self.visible && self.ps2.is_some();
        if !self.focused {
            self.hook_error = None;
        }
        if !want {
            return self.hook.take().is_some();
        }
        let Some(h) = &mut self.hook else { return self.hook_error.is_none() || self.hook_retry.elapsed() > HOOK_RETRY };
        h.poll();
        if h.take_release_request() {
            self.hook = None;
            self.pending_blur = true;
            return true;
        }
        if h.lost() {
            self.hook = None; // comes back by itself with the window
            self.focused = false;
            return true;
        }
        false
    }

    /// Takes the keyboard while the screen has the focus, which only a window can do here.
    #[cfg(not(windows))]
    fn capture(&mut self, window: &Window) {
        let tired = self.hook_error.is_some() && self.hook_retry.elapsed() <= HOOK_RETRY;
        if !self.focused || !self.visible || self.hook.is_some() || tired {
            return;
        }
        let Some(ps2) = self.ps2.clone() else { return };
        self.release_all(); // the name-based path must not leave keys down behind the hook's back
        match KeyboardHook::install(window, Arc::new(move |code, extended, down| ps2.key(code, extended, down))) {
            Ok(h) => {
                self.hook = Some(h);
                self.hook_error = None;
            }
            Err(e) => {
                let e = format!("{e:#}");
                if self.hook_error.as_ref() != Some(&e) {
                    log::warn!("keyboard capture unavailable: {e}");
                }
                self.hook_error = Some(e);
                self.hook_retry = Instant::now();
            }
        }
    }

    /// Timer step: types queued text, then refreshes the picture. Returns true if the view changed.
    fn tick(&mut self) -> bool {
        let capture_changed = self.update_capture();
        // The cursor is applied when painting.
        let cursor = self.display.as_ref().and_then(|d| d.cursor()).map(|c| c.generation);
        let cursor_changed = std::mem::replace(&mut self.cursor_seen, cursor) != cursor;
        self.tick_picture() || capture_changed || cursor_changed
    }

    fn tick_picture(&mut self) -> bool {
        if let Some(Action::Press(t)) = self.queue.pop_front() {
            self.set_shift(t.force_shift.unwrap_or(false));
            self.send(t.code, true);
            self.send(t.code, false);
            self.set_shift(false);
        }
        if !self.visible && !(self.preview && (self.image.is_none() || self.compared.elapsed() >= PREVIEW)) {
            return false;
        }
        let Some(display) = self.display.clone() else { return self.image.is_some() && self.clear_if_needed() };
        // Read before the scanout: a frame that lands in between is picked up on the next tick.
        let frame = display.frame();
        if frame.is_some() && frame == self.frame {
            return false;
        }
        let interval = if self.changed.elapsed() < Duration::from_secs(1) { COMPARE } else { Duration::from_millis(48) };
        if frame.is_none() && self.compared.elapsed() < interval {
            return false;
        }
        self.compared = Instant::now();
        let Some(scan) = display.scanout() else {
            let had = self.clear_if_needed();
            self.frame = frame;
            return had;
        };
        let previous = self.image.as_ref().and_then(|image| image.as_bytes(0));
        if frame.is_none() && Some(scan.mode) == self.mode && previous.is_some_and(|bytes| scan.eq_opaque(bytes)) {
            return false;
        }
        if Some(scan.mode) != self.mode {
            // The guest switched modes: the old picture rectangle has the wrong aspect, so the pointer is
            // ignored until the next paint measures the new one.
            self.image_rect = None;
        }
        let started = Instant::now();
        let Some(data) = scan.copy_opaque() else { return self.clear_if_needed() };
        self.frame = frame;
        self.mode = Some(scan.mode);
        let (w, h) = (scan.mode.width, scan.mode.height);
        let Some(img) = RgbaImage::from_raw(w, h, data) else { return false };
        let img = Arc::new(RenderImage::new(SmallVec::<[Frame; 1]>::from_buf([Frame::new(img)])));
        self.image = Some(img);
        self.changed = Instant::now();
        self.frames += 1;
        self.build_ns += started.elapsed().as_nanos() as u64;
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
        let mut live = Vec::new();
        if self.frame.is_some() && !self.display.as_ref()?.scanout()?.copy_packed(&mut live) {
            return None;
        }
        let raw = if self.frame.is_some() { &live } else { self.image.as_ref()?.as_bytes(0)? };
        let lit = raw.chunks_exact(4).step_by(5).filter(|p| p[0] | p[1] | p[2] != 0).count();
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

    fn paint(&mut self, bounds: Bounds<gpui::Pixels>, window: &mut Window, _cx: &mut App) {
        let started = Instant::now();
        swap_painted(&mut self.painted_image, &self.image, window);
        let (Some(img), Some(m)) = (&self.image, self.mode) else {
            self.image_rect = None;
            self.cursor.clear();
            return;
        };
        let (x, y, pw, ph) = fit_rect(f32::from(bounds.size.width), f32::from(bounds.size.height), m.width as f32, m.height as f32);
        let b = Bounds { origin: bounds.origin + point(px(x), px(y)), size: size(px(pw), px(ph)) };
        self.image_rect = Some(b);
        let _ = window.paint_image(b, b, Corners::default(), img.clone(), 0, false);
        #[cfg(windows)]
        self.show_guest_cursor(b, m, window);
        #[cfg(not(windows))]
        self.show_guest_cursor(b, m, window, _cx);
        self.paint_ns += started.elapsed().as_nanos() as u64;
        self.painted += 1;
    }
}

#[cfg(windows)]
impl ScreenView {
    fn show_guest_cursor(&mut self, picture: Bounds<Pixels>, mode: DisplayMode, window: &Window) {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let cursor = self.display.as_ref().and_then(|d| d.cursor()).filter(|_| self.visible);
        let hwnd = match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Win32(h)) => windows::Win32::Foundation::HWND(h.hwnd.get() as *mut _),
            _ => return,
        };
        let Some(cursor) = cursor else { return self.cursor.clear() };
        let s = window.scale_factor();
        let dev = |v: Pixels| (f32::from(v) * s).round() as i32;
        let rect = windows::Win32::Foundation::RECT {
            left: dev(picture.origin.x),
            top: dev(picture.origin.y),
            right: dev(picture.origin.x + picture.size.width),
            bottom: dev(picture.origin.y + picture.size.height),
        };
        self.cursor.update(hwnd, &cursor, rect, f32::from(picture.size.width) * s / mode.width as f32);
    }
}

#[cfg(not(windows))]
impl ScreenView {
    /// The guest's pointer takes the place of the host's while the mouse is over the picture.
    fn show_guest_cursor(&mut self, picture: Bounds<Pixels>, mode: DisplayMode, window: &mut Window, cx: &mut App) {
        use gpui_component::WindowExt as _;
        let over = self.host_mouse.is_some_and(|m| picture.contains(&m)) && self.visible && !window.has_active_dialog(cx);
        let cursor = self.display.as_ref().filter(|_| over).and_then(|d| d.cursor());
        self.cursor.update(window, cursor.as_ref(), f32::from(picture.size.width) / mode.width as f32);
    }

    fn host_mouse_at(&mut self, at: Option<Point<Pixels>>, window: &mut Window, cx: &mut App) {
        self.host_mouse = at;
        match (self.image_rect, self.mode) {
            (Some(r), Some(m)) => self.show_guest_cursor(r, m, window, cx),
            _ => self.cursor.clear(),
        }
    }
}

/// Releases the texture of the previous picture once `new` takes its place in this window.
fn swap_painted(painted: &mut Option<Arc<RenderImage>>, new: &Option<Arc<RenderImage>>, window: &mut Window) {
    let same = match (&*painted, new) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    };
    if !same {
        if let Some(old) = std::mem::replace(painted, new.clone()) {
            let _ = window.drop_image(old);
        }
    }
}

/// Live thumbnail of a [`ScreenView`] in the main window. It refreshes at its own pace, not at the guest's.
pub struct ScreenPreview {
    screen: gpui::Entity<ScreenView>,
    painted_image: Option<Arc<RenderImage>>,
    shown: Option<(Arc<RenderImage>, DisplayMode)>,
}

impl ScreenPreview {
    pub fn new(screen: gpui::Entity<ScreenView>, cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(PREVIEW).await;
                let step = this.update(cx, |p: &mut Self, cx| {
                    let s = p.screen.read(cx);
                    let next = if s.preview { s.image.clone().zip(s.mode) } else { None };
                    let same = match (&next, &p.shown) {
                        (Some((a, am)), Some((b, bm))) => Arc::ptr_eq(a, b) && am == bm,
                        (None, None) => true,
                        _ => false,
                    };
                    if !same {
                        p.shown = next;
                        cx.notify();
                    }
                });
                if step.is_err() {
                    break;
                }
            }
        })
        .detach();
        Self { screen, painted_image: None, shown: None }
    }

    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window) {
        let Some((img, m)) = &self.shown else {
            swap_painted(&mut self.painted_image, &None, window);
            return;
        };
        swap_painted(&mut self.painted_image, &Some(img.clone()), window);
        let (x, y, pw, ph) = fit_rect(f32::from(bounds.size.width), f32::from(bounds.size.height), m.width as f32, m.height as f32);
        let b = Bounds { origin: bounds.origin + point(px(x), px(y)), size: size(px(pw), px(ph)) };
        let _ = window.paint_image(b, b, Corners::default(), img.clone(), 0, false);
    }
}

impl Render for ScreenPreview {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity();
        // Reading the screen during a draw subscribes this window to every guest frame.
        let waiting = self.shown.is_none();
        div()
            .relative()
            .size_full()
            .child(canvas(|_, _, _| (), move |bounds, _, window, cx| this.update(cx, |p, _| p.paint(bounds, window))).size_full())
            .when(waiting, |d| {
                d.child(div().absolute().size_full().flex().items_center().justify_center().child(brand::mark_on_screen("preview-mark", Mark::Busy, px(40.0))))
            })
    }
}

impl Focusable for ScreenView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ScreenView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.pending_blur) {
            window.blur(cx);
        }
        // The manager is another window of this program: keys typed there are not for the guest.
        // On X11 the capture itself takes the focus from the window.
        let active = window.is_window_active() || (cfg!(not(windows)) && self.capturing());
        let focused = self.focus.is_focused(window) && active;
        self.focused = focused;
        #[cfg(not(windows))]
        self.capture(window);
        if !focused && (!self.pressed.is_empty() || self.sent_shift || self.sent_ctrl || self.sent_alt) {
            self.release_all();
        }
        let view = cx.entity();
        let message = match (&self.display, self.mode) {
            (None, _) => Some(tr("Sin señal")),
            (Some(_), None) => Some(tr("Esperando la pantalla…")),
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
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    this.on_mouse_button(MouseButton::Left, ev.position, true);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, ev: &MouseDownEvent, _w, _cx| this.on_mouse_button(MouseButton::Right, ev.position, true)),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, ev: &MouseDownEvent, _w, _cx| this.on_mouse_button(MouseButton::Middle, ev.position, true)),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _w, _cx| this.on_mouse_move(ev)))
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _w, _cx| this.on_wheel(ev)))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, ev: &MouseUpEvent, _w, _cx| this.on_mouse_button(MouseButton::Left, ev.position, false)))
            .on_mouse_up(MouseButton::Right, cx.listener(|this, ev: &MouseUpEvent, _w, _cx| this.on_mouse_button(MouseButton::Right, ev.position, false)))
            .on_mouse_up(MouseButton::Middle, cx.listener(|this, ev: &MouseUpEvent, _w, _cx| this.on_mouse_button(MouseButton::Middle, ev.position, false)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, ev: &MouseUpEvent, _w, _cx| this.on_mouse_button(MouseButton::Left, ev.position, false)))
            .on_mouse_up_out(MouseButton::Right, cx.listener(|this, ev: &MouseUpEvent, _w, _cx| this.on_mouse_button(MouseButton::Right, ev.position, false)))
            .on_mouse_up_out(MouseButton::Middle, cx.listener(|this, ev: &MouseUpEvent, _w, _cx| this.on_mouse_button(MouseButton::Middle, ev.position, false)))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        view.update(cx, |v, cx| v.paint(bounds, window, cx));
                        #[cfg(not(windows))]
                        {
                            let v = view.clone();
                            window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                                if phase == gpui::DispatchPhase::Capture {
                                    v.update(cx, |v, cx| v.host_mouse_at(Some(ev.position), window, cx));
                                }
                            });
                            window.on_mouse_event(move |_: &gpui::MouseExitEvent, phase, window, cx| {
                                if phase == gpui::DispatchPhase::Capture {
                                    view.update(cx, |v, cx| v.host_mouse_at(None, window, cx));
                                }
                            });
                        }
                    },
                )
                .size_full(),
            )
            .when_some(message, |d, m| {
                let mark = if self.display.is_some() { Mark::Busy } else { Mark::Off };
                d.child(
                    div()
                        .absolute()
                        .size_full()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .items_center()
                        .justify_center()
                        .text_color(brand::on_screen_text())
                        .child(brand::mark_on_screen("screen-mark", mark, px(56.0)))
                        .child(m),
                )
            })
    }
}

impl ScreenView {
    /// Where the keyboard goes and how to change it, for the bar of the window.
    pub fn status(&self, focused: bool) -> &'static str {
        if self.capturing() {
            tr("Ctrl derecho suelta el teclado")
        } else if focused && self.hook_error.is_some() {
            tr("Teclado en la máquina, sin Alt+Tab ni tecla Windows")
        } else if focused {
            tr("Teclado en la máquina")
        } else {
            tr("Clic en la pantalla para usar el teclado")
        }
    }
}

/// Largest `pw`x`ph` rectangle with the aspect ratio of a `w`x`h` picture that fits in a `bw`x`bh` box, centred:
/// returns `(x, y, pw, ph)` relative to the box.
fn fit_rect(bw: f32, bh: f32, w: f32, h: f32) -> (f32, f32, f32, f32) {
    let scale = (bw / w).min(bh / h);
    let (pw, ph) = (w * scale, h * scale);
    ((bw - pw) / 2.0, (bh - ph) / 2.0, pw, ph)
}

/// Maps a position inside the picture (`x`, `y` from its top-left corner, in a `w`×`h` box) to the
/// tablet's `0..=ABS_MAX` range; `None` when the position is outside the picture.
fn map_to_tablet(x: f32, y: f32, w: f32, h: f32) -> Option<(u32, u32)> {
    if w <= 0.0 || h <= 0.0 || x < 0.0 || y < 0.0 || x >= w || y >= h {
        return None;
    }
    let conv = |v: f32, len: f32| ((v / len * ABS_MAX as f32).round() as u32).min(ABS_MAX);
    Some((conv(x, w), conv(y, h)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_picture_to_tablet_range() {
        assert_eq!(map_to_tablet(0.0, 0.0, 800.0, 600.0), Some((0, 0)));
        assert_eq!(map_to_tablet(400.0, 300.0, 800.0, 600.0), Some((16384, 16384)));
        let (x, y) = map_to_tablet(799.99, 599.99, 800.0, 600.0).unwrap();
        assert!(x >= ABS_MAX - 1 && y >= ABS_MAX - 1 && x <= ABS_MAX && y <= ABS_MAX);
    }

    /// A window position (relative to the picture area) to tablet coordinates, as the mouse handlers do it.
    fn window_to_tablet(area: (f32, f32), mode: (u32, u32), x: f32, y: f32) -> Option<(u32, u32)> {
        let (rx, ry, rw, rh) = fit_rect(area.0, area.1, mode.0 as f32, mode.1 as f32);
        map_to_tablet(x - rx, y - ry, rw, rh)
    }

    #[test]
    fn pointer_mapping_is_right_for_every_resolution_and_letterbox() {
        let area = (1100.0, 560.0); // the GUI's picture area is not the guest's aspect ratio
        for mode in [(800, 600), (1024, 768), (1280, 720), (1280, 1024), (1920, 1080), (2560, 1440)] {
            let (rx, ry, rw, rh) = fit_rect(area.0, area.1, mode.0 as f32, mode.1 as f32);
            // Same aspect ratio as the guest, inside the area, centred.
            assert!((rw / rh - mode.0 as f32 / mode.1 as f32).abs() < 1e-3, "{mode:?}");
            assert!(rw <= area.0 + 0.01 && rh <= area.1 + 0.01 && rx >= -0.01 && ry >= -0.01);
            assert!(((area.0 - rw) / 2.0 - rx).abs() < 0.01 && ((area.1 - rh) / 2.0 - ry).abs() < 0.01);
            // Centre, top-left and bottom-right corners of the picture.
            assert_eq!(window_to_tablet(area, mode, rx + rw / 2.0, ry + rh / 2.0), Some((16384, 16384)), "{mode:?}");
            assert_eq!(window_to_tablet(area, mode, rx, ry), Some((0, 0)));
            let (x, y) = window_to_tablet(area, mode, rx + rw - 0.01, ry + rh - 0.01).unwrap();
            assert!(x >= ABS_MAX - 1 && y >= ABS_MAX - 1, "{mode:?}: {x},{y}");
            // A quarter of the way across lands a quarter of the way up the tablet range, whatever the size.
            let (x, y) = window_to_tablet(area, mode, rx + rw * 0.25, ry + rh * 0.75).unwrap();
            assert!((x as i64 - 8192).abs() <= 1 && (y as i64 - 24575).abs() <= 1, "{mode:?}: {x},{y}");
            // The black bars are outside the picture.
            if rx > 1.0 {
                assert_eq!(window_to_tablet(area, mode, rx - 0.5, ry + 1.0), None);
            }
            if ry > 1.0 {
                assert_eq!(window_to_tablet(area, mode, rx + 1.0, ry - 0.5), None);
            }
        }
    }

    #[test]
    fn ignores_positions_outside_the_picture() {
        assert_eq!(map_to_tablet(-1.0, 10.0, 800.0, 600.0), None);
        assert_eq!(map_to_tablet(10.0, -0.5, 800.0, 600.0), None);
        assert_eq!(map_to_tablet(800.0, 10.0, 800.0, 600.0), None);
        assert_eq!(map_to_tablet(10.0, 600.0, 800.0, 600.0), None);
        assert_eq!(map_to_tablet(1.0, 1.0, 0.0, 0.0), None);
    }
}
