//! What GPUI does not give on Linux: every key for the guest while its screen has the keyboard (Alt+Tab and the logo
//! key too), and the guest's own pointer image over its picture.
//!
//! Both work on the window GPUI made. On Wayland they share GPUI's connection with a queue of their own, which GPUI's
//! loop fills; on X11 they use a second connection. Nothing blocks: the screen's timer calls [`KeyboardHook::poll`]
//! every few milliseconds. The decisions about keys live in `hostkeys.rs`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use devices::display::Cursor;
use gpui::Window;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};

use crate::hostkeys::{Capture, Out, RawKey};

/// Sends one key to the guest: `(set 1 make code, E0 prefix, pressed)`.
pub type SendKey = Arc<dyn Fn(u8, bool, bool) + Send + Sync>;

enum Keys {
    Wayland(wayland::Keys),
    X11(x11::Keys),
}

/// What happened since the last look.
enum Event {
    Key(RawKey),
    /// The keyboard went to another window.
    Lost,
}

/// The keyboard belongs to the guest while this lives.
pub struct KeyboardHook {
    keys: Keys,
    logic: Capture,
    send: SendKey,
    release_requested: bool,
    lost: bool,
}

impl KeyboardHook {
    pub fn install(window: &Window, send: SendKey) -> Result<Self> {
        let keys = match handles(window)? {
            (RawWindowHandle::Wayland(w), RawDisplayHandle::Wayland(d)) => Keys::Wayland(wayland::Keys::take(d, w)?),
            (RawWindowHandle::Xcb(w), _) => Keys::X11(x11::Keys::take(w.window.get())?),
            _ => bail!("unknown window system"),
        };
        Ok(Self { keys, logic: Capture::new(), send, release_requested: false, lost: false })
    }

    /// Hands the guest the keys that arrived.
    pub fn poll(&mut self) {
        let mut events = Vec::new();
        let alive = match &mut self.keys {
            Keys::Wayland(k) => k.poll(&mut events),
            Keys::X11(k) => k.poll(&mut events),
        };
        if let Err(e) = alive {
            log::warn!("keyboard capture ended: {e:#}");
            self.lost = true;
        }
        let mut out = Vec::new();
        for e in events {
            match e {
                Event::Key(k) => {
                    self.logic.event(k, &mut out);
                }
                Event::Lost => self.lost = true,
            }
        }
        self.apply(&out);
    }

    fn apply(&mut self, out: &[Out]) {
        for o in out {
            match *o {
                Out::Send { code, extended, down } => (self.send)(code, extended, down),
                Out::ReleaseCapture => self.release_requested = true,
            }
        }
    }

    /// True once if the host key was pressed and released alone.
    pub fn take_release_request(&mut self) -> bool {
        std::mem::take(&mut self.release_requested)
    }

    pub fn lost(&self) -> bool {
        self.lost
    }
}

impl Drop for KeyboardHook {
    fn drop(&mut self) {
        // The guest must not keep keys the user can no longer release.
        let mut out = Vec::new();
        self.logic.release_all(&mut out);
        self.apply(&out);
    }
}

fn handles(window: &Window) -> Result<(RawWindowHandle, RawDisplayHandle)> {
    Ok((HasWindowHandle::window_handle(window)?.as_raw(), HasDisplayHandle::display_handle(window)?.as_raw()))
}

enum Pointer {
    Wayland(wayland::Pointer),
    X11(x11::Pointer),
}

/// GPUI sets its own pointer when the style under the mouse changes, a moment after the mouse got there.
const SETTLE: Duration = Duration::from_millis(300);
const FRAME: Duration = Duration::from_millis(16);
const RENEW: Duration = Duration::from_millis(250);

/// The guest's pointer in place of the host's, while the mouse is over the guest's picture.
#[derive(Default)]
pub struct GuestCursor {
    pointer: Option<Pointer>,
    failed: bool,
    /// Guest image and scale (in 1/64) of what is loaded.
    key: (u64, u32),
    shown: bool,
    entered: Option<Instant>,
    applied: Option<Instant>,
}

impl GuestCursor {
    /// `cursor` is the guest's (`None` when it has none or the mouse is elsewhere) and `scale` the size of its picture
    /// on the window relative to the guest's screen.
    pub fn update(&mut self, window: &Window, cursor: Option<&Cursor>, scale: f32) {
        let Some(cursor) = cursor else { return self.clear() };
        if self.failed {
            return;
        }
        if let Err(e) = self.show(window, cursor, scale) {
            log::warn!("the guest's pointer cannot be shown: {e:#}");
            self.failed = true;
            self.pointer = None;
        }
    }

    fn show(&mut self, window: &Window, cursor: &Cursor, scale: f32) -> Result<()> {
        if self.pointer.is_none() {
            self.pointer = Some(match handles(window)? {
                (RawWindowHandle::Wayland(w), RawDisplayHandle::Wayland(d)) => Pointer::Wayland(wayland::Pointer::new(d, w)?),
                (RawWindowHandle::Xcb(w), _) => Pointer::X11(x11::Pointer::new(w.window.get())?),
                _ => bail!("unknown window system"),
            });
            self.key = (u64::MAX, 0);
        }
        let key = (cursor.generation, (scale * 64.0).round() as u32);
        let new = self.key != key;
        let window_scale = window.scale_factor();
        match self.pointer.as_mut().unwrap() {
            Pointer::Wayland(p) => {
                if new {
                    p.load(cursor, scale, window_scale)?;
                }
            }
            Pointer::X11(p) => {
                if new {
                    p.load(cursor, scale * window_scale)?;
                }
            }
        }
        self.key = key;
        self.entered.get_or_insert_with(Instant::now);
        if new || !self.shown || self.applied.is_none_or(|t| t.elapsed() > RENEW) {
            self.apply()?;
        }
        Ok(())
    }

    /// Between updates: insists while GPUI may still put its own pointer.
    pub fn refresh(&mut self) {
        let now = Instant::now();
        let settling = self.entered.is_some_and(|t| now - t < SETTLE) && self.applied.is_some_and(|t| now - t > FRAME);
        if self.shown && settling {
            let _ = self.apply();
        }
    }

    fn apply(&mut self) -> Result<()> {
        match &mut self.pointer {
            Some(Pointer::Wayland(p)) => p.show()?,
            Some(Pointer::X11(p)) => p.show()?,
            None => return Ok(()),
        }
        self.shown = true;
        self.applied = Some(Instant::now());
        Ok(())
    }

    /// Back to the host's own pointer.
    pub fn clear(&mut self) {
        self.entered = None;
        self.applied = None;
        if std::mem::take(&mut self.shown) {
            let done = match &mut self.pointer {
                Some(Pointer::Wayland(p)) => p.hide(),
                Some(Pointer::X11(p)) => p.hide(),
                None => Ok(()),
            };
            if let Err(e) = done {
                log::debug!("host pointer: {e:#}");
            }
        }
    }

    /// The window is gone.
    pub fn forget(&mut self) {
        *self = Self::default();
    }
}

mod wayland {
    use std::io::Write;
    use std::os::fd::{AsFd, FromRawFd};
    use std::time::{Duration, Instant};

    use anyhow::{Context, Result, ensure};
    use devices::display::Cursor;
    use raw_window_handle::{WaylandDisplayHandle, WaylandWindowHandle};
    use wayland_client::backend::{Backend, ObjectId};
    use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
    use wayland_client::protocol::{wl_buffer, wl_compositor, wl_keyboard, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface};
    use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
    use wayland_cursor::CursorTheme;
    use wayland_protocols::wp::cursor_shape::v1::client::{wp_cursor_shape_device_v1 as shape_device, wp_cursor_shape_manager_v1 as shape_manager};
    use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::{
        zwp_keyboard_shortcuts_inhibit_manager_v1 as inhibit_manager, zwp_keyboard_shortcuts_inhibitor_v1 as inhibitor,
    };

    use super::{Event, RawKey};

    #[derive(Default)]
    struct State {
        events: Vec<Event>,
        /// Key that repeats: Wayland leaves that to the programs, and a PC keyboard does it itself.
        held: Option<(u32, Instant)>,
        /// Milliseconds before a key starts to repeat and between repeats (0: never).
        repeat: (u32, u32),
        /// Serial and surface of the last time the mouse came in.
        mouse: Option<(u32, ObjectId)>,
    }

    struct Link {
        conn: Connection,
        queue: EventQueue<State>,
        state: State,
        globals: GlobalList,
        seat: wl_seat::WlSeat,
        surface: wl_surface::WlSurface,
    }

    impl Link {
        fn new(display: WaylandDisplayHandle, window: WaylandWindowHandle) -> Result<Self> {
            // SAFETY: both belong to a live GPUI window, and this link goes away before it.
            let (conn, surface) = unsafe {
                let conn = Connection::from_backend(Backend::from_foreign_display(display.display.as_ptr().cast()));
                let id = ObjectId::from_ptr(wl_surface::WlSurface::interface(), window.surface.as_ptr().cast())?;
                let surface = wl_surface::WlSurface::from_id(&conn, id)?;
                (conn, surface)
            };
            let (globals, queue) = registry_queue_init::<State>(&conn)?;
            // Up to version 7 the repeats are the program's business.
            let seat = globals.bind(&queue.handle(), 1..=7, ()).context("no seat")?;
            Ok(Self { conn, queue, state: State { repeat: (500, 33), ..Default::default() }, globals, seat, surface })
        }

        /// GPUI's loop reads the socket; here only what it left in this queue.
        fn dispatch(&mut self) -> Result<()> {
            self.queue.dispatch_pending(&mut self.state)?;
            Ok(())
        }
    }

    pub struct Keys {
        link: Link,
        keyboard: wl_keyboard::WlKeyboard,
        inhibitor: Option<inhibitor::ZwpKeyboardShortcutsInhibitorV1>,
    }

    impl Keys {
        pub fn take(display: WaylandDisplayHandle, window: WaylandWindowHandle) -> Result<Self> {
            let link = Link::new(display, window)?;
            let qh = link.queue.handle();
            let keyboard = link.seat.get_keyboard(&qh, ());
            let manager: Option<inhibit_manager::ZwpKeyboardShortcutsInhibitManagerV1> = link.globals.bind(&qh, 1..=1, ()).ok();
            let inhibitor = manager.map(|m| {
                let i = m.inhibit_shortcuts(&link.surface, &link.seat, &qh, ());
                m.destroy();
                i
            });
            if inhibitor.is_none() {
                log::info!("this desktop keeps its key combinations for itself");
            }
            link.conn.flush()?;
            Ok(Self { link, keyboard, inhibitor })
        }

        pub fn poll(&mut self, out: &mut Vec<Event>) -> Result<()> {
            self.link.dispatch()?;
            let s = &mut self.link.state;
            out.append(&mut s.events);
            if let Some((key, next)) = &mut s.held
                && s.repeat.1 > 0
                && Instant::now() >= *next
            {
                out.push(Event::Key(RawKey::from_evdev(*key, true)));
                *next = Instant::now() + Duration::from_millis(s.repeat.1 as u64);
            }
            Ok(())
        }
    }

    impl Drop for Keys {
        fn drop(&mut self) {
            if let Some(i) = &self.inhibitor {
                i.destroy();
            }
            if self.keyboard.version() >= 3 {
                self.keyboard.release();
            }
            if self.link.seat.version() >= 5 {
                self.link.seat.release();
            }
            let _ = self.link.conn.flush();
        }
    }

    pub struct Pointer {
        link: Link,
        pointer: wl_pointer::WlPointer,
        shm: wl_shm::WlShm,
        /// Holds the image, with its hot spot.
        icon: wl_surface::WlSurface,
        hot: (i32, i32),
        shape: Option<shape_device::WpCursorShapeDeviceV1>,
        /// The host's arrow, for desktops that do not take cursors by name.
        theme: Option<(CursorTheme, wl_surface::WlSurface)>,
    }

    impl Pointer {
        pub fn new(display: WaylandDisplayHandle, window: WaylandWindowHandle) -> Result<Self> {
            let mut link = Link::new(display, window)?;
            let qh = link.queue.handle();
            let compositor: wl_compositor::WlCompositor = link.globals.bind(&qh, 1..=4, ())?;
            let shm: wl_shm::WlShm = link.globals.bind(&qh, 1..=1, ())?;
            let pointer = link.seat.get_pointer(&qh, ());
            let icon = compositor.create_surface(&qh, ());
            let shapes: Option<shape_manager::WpCursorShapeManagerV1> = link.globals.bind(&qh, 1..=1, ()).ok();
            let shape = shapes.map(|m| m.get_pointer(&pointer, &qh, ()));
            let theme = match &shape {
                Some(_) => None,
                None => Some((CursorTheme::load(&link.conn, shm.clone(), 24)?, compositor.create_surface(&qh, ()))),
            };
            // The mouse is already over the window: its position arrives now.
            link.queue.roundtrip(&mut link.state)?;
            Ok(Self { link, pointer, shm, icon, hot: (0, 0), shape, theme })
        }

        pub fn load(&mut self, cursor: &Cursor, scale: f32, window_scale: f32) -> Result<()> {
            // Whole pixels per point, as buffers have no fractions.
            let dense = if self.icon.version() >= 3 { window_scale.ceil().max(1.0) as i32 } else { 1 };
            let (mut pixels, mut w, mut h) = crate::cursor_image::scaled(cursor, scale * dense as f32);
            if w % dense != 0 || h % dense != 0 {
                (pixels, w, h) = pad(&pixels, w, h, dense);
            }
            // SAFETY: a new descriptor that nobody else owns.
            let mut file = unsafe {
                let fd = libc::memfd_create(c"sharpnessvm-cursor".as_ptr(), libc::MFD_CLOEXEC);
                ensure!(fd >= 0, std::io::Error::last_os_error());
                std::fs::File::from_raw_fd(fd)
            };
            file.write_all(&pixels)?;
            let qh = self.link.queue.handle();
            let pool = self.shm.create_pool(file.as_fd(), pixels.len() as i32, &qh, ());
            let buffer = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Argb8888, &qh, ());
            pool.destroy();
            if dense > 1 {
                self.icon.set_buffer_scale(dense);
            }
            self.icon.attach(Some(&buffer), 0, 0);
            self.icon.damage(0, 0, i32::MAX, i32::MAX);
            self.icon.commit();
            let hot = |v: u32, max: i32| ((v as f32 * scale) as i32).clamp(0, (max / dense - 1).max(0));
            self.hot = (hot(cursor.hot_x, w), hot(cursor.hot_y, h));
            Ok(())
        }

        /// The serial of the mouse's visit to this window, if it is there.
        fn visit(&mut self) -> Result<Option<u32>> {
            self.link.dispatch()?;
            let here = self.link.surface.id();
            Ok(self.link.state.mouse.as_ref().filter(|(_, s)| *s == here).map(|(serial, _)| *serial))
        }

        pub fn show(&mut self) -> Result<()> {
            if let Some(serial) = self.visit()? {
                self.pointer.set_cursor(serial, Some(&self.icon), self.hot.0, self.hot.1);
                self.link.conn.flush()?;
            }
            Ok(())
        }

        pub fn hide(&mut self) -> Result<()> {
            let Some(serial) = self.visit()? else { return Ok(()) };
            if let Some(s) = &self.shape {
                s.set_shape(serial, shape_device::Shape::Default);
            } else if let Some((theme, surface)) = &mut self.theme
                && let Some(arrow) = theme.get_cursor("default")
            {
                let image = &arrow[0];
                let hot = image.hotspot();
                surface.attach(Some(image), 0, 0);
                surface.damage(0, 0, i32::MAX, i32::MAX);
                surface.commit();
                self.pointer.set_cursor(serial, Some(surface), hot.0 as i32, hot.1 as i32);
            }
            self.link.conn.flush()?;
            Ok(())
        }
    }

    impl Drop for Pointer {
        fn drop(&mut self) {
            if let Some(s) = &self.shape {
                s.destroy();
            }
            if self.pointer.version() >= 3 {
                self.pointer.release();
            }
            self.icon.destroy();
            if let Some((_, s)) = &self.theme {
                s.destroy();
            }
            if self.link.seat.version() >= 5 {
                self.link.seat.release();
            }
            let _ = self.link.conn.flush();
        }
    }

    /// Clear pixels at the right and the bottom up to a multiple of `unit`.
    fn pad(pixels: &[u8], w: i32, h: i32, unit: i32) -> (Vec<u8>, i32, i32) {
        let up = |v: i32| (v + unit - 1) / unit * unit;
        let (nw, nh) = (up(w), up(h));
        let mut out = vec![0; (nw * nh * 4) as usize];
        for (from, to) in pixels.chunks_exact(w as usize * 4).zip(out.chunks_exact_mut(nw as usize * 4)) {
            to[..from.len()].copy_from_slice(from);
        }
        (out, nw, nh)
    }

    impl Dispatch<wl_keyboard::WlKeyboard, ()> for State {
        fn event(s: &mut Self, _: &wl_keyboard::WlKeyboard, e: wl_keyboard::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
            match e {
                wl_keyboard::Event::Key { key, state, .. } => {
                    let down = state == WEnum::Value(wl_keyboard::KeyState::Pressed);
                    s.events.push(Event::Key(RawKey::from_evdev(key, down)));
                    if down {
                        s.held = Some((key, Instant::now() + Duration::from_millis(s.repeat.0 as u64)));
                    } else if s.held.is_some_and(|(k, _)| k == key) {
                        s.held = None;
                    }
                }
                wl_keyboard::Event::Leave { .. } => {
                    s.held = None;
                    s.events.push(Event::Lost);
                }
                wl_keyboard::Event::RepeatInfo { rate, delay } => {
                    s.repeat = (delay.max(0) as u32, if rate > 0 { (1000 / rate as u32).max(1) } else { 0 });
                }
                _ => {}
            }
        }
    }

    impl Dispatch<wl_pointer::WlPointer, ()> for State {
        fn event(s: &mut Self, _: &wl_pointer::WlPointer, e: wl_pointer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
            match e {
                wl_pointer::Event::Enter { serial, surface, .. } => s.mouse = Some((serial, surface.id())),
                wl_pointer::Event::Leave { .. } => s.mouse = None,
                _ => {}
            }
        }
    }

    impl Dispatch<wl_buffer::WlBuffer, ()> for State {
        fn event(_: &mut Self, b: &wl_buffer::WlBuffer, e: wl_buffer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
            if let wl_buffer::Event::Release = e {
                b.destroy();
            }
        }
    }

    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
        fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
    }

    delegate_noop!(State: ignore wl_seat::WlSeat);
    delegate_noop!(State: ignore wl_shm::WlShm);
    delegate_noop!(State: ignore wl_surface::WlSurface);
    delegate_noop!(State: ignore inhibitor::ZwpKeyboardShortcutsInhibitorV1);
    delegate_noop!(State: wl_shm_pool::WlShmPool);
    delegate_noop!(State: wl_compositor::WlCompositor);
    delegate_noop!(State: inhibit_manager::ZwpKeyboardShortcutsInhibitManagerV1);
    delegate_noop!(State: shape_manager::WpCursorShapeManagerV1);
    delegate_noop!(State: shape_device::WpCursorShapeDeviceV1);

    #[cfg(test)]
    mod tests {
        #[test]
        fn padding_keeps_the_image_in_its_corner() {
            let image: Vec<u8> = (1..=12).collect(); // 3x1
            let (out, w, h) = super::pad(&image, 3, 1, 2);
            assert_eq!((w, h, out.len()), (4, 2, 32));
            assert_eq!(out[..12], image);
            assert!(out[12..].iter().all(|b| *b == 0));
        }
    }
}

mod x11 {
    use anyhow::{Context, Result, bail};
    use devices::display::Cursor;
    use x11rb::connection::Connection;
    use x11rb::protocol::render::{ConnectionExt as _, CreatePictureAux, PictType};
    use x11rb::protocol::xkb::{self, ConnectionExt as _};
    use x11rb::protocol::xproto::{
        ChangeWindowAttributesAux, ConnectionExt as _, CreateGCAux, EventMask, GrabMode, GrabStatus, ImageFormat, NotifyMode,
    };
    use x11rb::protocol::Event as XEvent;
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;

    use super::{Event, RawKey};

    pub struct Keys(RustConnection);

    impl Keys {
        pub fn take(window: u32) -> Result<Self> {
            let (conn, _) = x11rb::connect(None)?;
            // Held keys repeat their press only, as a PC keyboard does.
            conn.xkb_use_extension(1, 0)?.reply()?;
            let repeat = xkb::PerClientFlag::DETECTABLE_AUTO_REPEAT;
            conn.xkb_per_client_flags(xkb::ID::USE_CORE_KBD.into(), repeat, repeat, Default::default(), Default::default(), Default::default())?.reply()?;
            // Losing the window while the keyboard is taken shows up as a change of focus.
            conn.change_window_attributes(window, &ChangeWindowAttributesAux::new().event_mask(EventMask::FOCUS_CHANGE))?.check()?;
            let status = conn.grab_keyboard(false, window, x11rb::CURRENT_TIME, GrabMode::ASYNC, GrabMode::ASYNC)?.reply()?.status;
            if status != GrabStatus::SUCCESS {
                bail!("the keyboard is taken by another program");
            }
            Ok(Self(conn))
        }

        pub fn poll(&mut self, out: &mut Vec<Event>) -> Result<()> {
            while let Some(e) = self.0.poll_for_event()? {
                match e {
                    XEvent::KeyPress(k) => out.push(Event::Key(RawKey::from_evdev((k.detail as u32).saturating_sub(8), true))),
                    XEvent::KeyRelease(k) => out.push(Event::Key(RawKey::from_evdev((k.detail as u32).saturating_sub(8), false))),
                    XEvent::FocusOut(f) if f.mode == NotifyMode::WHILE_GRABBED => out.push(Event::Lost),
                    _ => {}
                }
            }
            Ok(())
        }
    }

    impl Drop for Keys {
        fn drop(&mut self) {
            let _ = self.0.ungrab_keyboard(x11rb::CURRENT_TIME);
            let _ = self.0.sync();
        }
    }

    pub struct Pointer {
        conn: RustConnection,
        window: u32,
        root: u32,
        cursor: Option<u32>,
    }

    impl Pointer {
        pub fn new(window: u32) -> Result<Self> {
            let (conn, screen) = x11rb::connect(None)?;
            let root = conn.setup().roots[screen].root;
            conn.render_query_version(0, 11)?.reply()?;
            Ok(Self { conn, window, root, cursor: None })
        }

        pub fn load(&mut self, image: &Cursor, scale: f32) -> Result<()> {
            let (pixels, w, h) = crate::cursor_image::scaled(image, scale);
            let c = &self.conn;
            let formats = c.render_query_pict_formats()?.reply()?.formats;
            let argb = |f: &&x11rb::protocol::render::Pictforminfo| {
                f.type_ == PictType::DIRECT && f.depth == 32 && f.direct.alpha_shift == 24 && f.direct.red_shift == 16 && f.direct.blue_shift == 0
            };
            let format = formats.iter().find(argb).context("no format with transparency")?.id;
            let (pixmap, gc, picture, cursor) = (c.generate_id()?, c.generate_id()?, c.generate_id()?, c.generate_id()?);
            c.create_pixmap(32, pixmap, self.root, w as u16, h as u16)?;
            c.create_gc(gc, pixmap, &CreateGCAux::new())?;
            // A request holds 256 KB: big images go in bands.
            let row = w as usize * 4;
            let band = (128 * 1024 / row).max(1);
            for (i, part) in pixels.chunks(band * row).enumerate() {
                c.put_image(ImageFormat::Z_PIXMAP, pixmap, gc, w as u16, (part.len() / row) as u16, 0, (i * band) as i16, 0, 32, part)?;
            }
            c.render_create_picture(picture, pixmap, format, &CreatePictureAux::new())?;
            let hot = |v: u32, max: i32| ((v as f32 * scale) as i32).clamp(0, max - 1) as u16;
            c.render_create_cursor(cursor, picture, hot(image.hot_x, w), hot(image.hot_y, h))?.check()?;
            c.render_free_picture(picture)?;
            c.free_gc(gc)?;
            c.free_pixmap(pixmap)?;
            if let Some(old) = self.cursor.replace(cursor) {
                c.free_cursor(old)?;
            }
            Ok(())
        }

        fn set(&self, cursor: u32) -> Result<()> {
            self.conn.change_window_attributes(self.window, &ChangeWindowAttributesAux::new().cursor(cursor))?;
            self.conn.flush()?;
            Ok(())
        }

        pub fn show(&mut self) -> Result<()> {
            self.set(self.cursor.unwrap_or(x11rb::NONE))
        }

        /// The one of the desktop, which windows without their own take.
        pub fn hide(&mut self) -> Result<()> {
            self.set(x11rb::NONE)
        }
    }
}
