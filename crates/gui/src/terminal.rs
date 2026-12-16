//! Serial console: `alacritty_terminal` grid + a GPUI view that paints it and forwards keys.

use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use alacritty_terminal::event::{Event as TermEvent, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, NamedColor, Processor, Rgb, StdSyncHandler};
use devices::serial::SerialInput;
use gpui::{
    App, Bounds, Context, FocusHandle, Focusable, Font, FontStyle, FontWeight, Hsla, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Pixels, Render, ScrollDelta, ScrollEvent, SharedString,
    Styled, TextRun, Window, canvas, div, fill, point, px, rgb, size,
};

use crate::keys::{Key, to_vt};

const FONT_SIZE: f32 = 14.0;
const SCROLLBACK: usize = 5000;
pub const DEFAULT_COLS: usize = 80;
pub const DEFAULT_ROWS: usize = 25;

/// COM1 input of the running machine; empty until the VM is built.
pub type SharedInput = Arc<Mutex<Option<SerialInput>>>;

fn push_input(input: &SharedInput, bytes: &[u8]) {
    if let Some(i) = input.lock().unwrap().as_ref() {
        i.push(bytes);
    }
}

struct Listener {
    input: SharedInput,
}

impl EventListener for Listener {
    fn send_event(&self, event: TermEvent) {
        // Answers to terminal queries (cursor position reports etc.) go back to the guest.
        if let TermEvent::PtyWrite(s) = event {
            push_input(&self.input, s.as_bytes());
        }
    }
}

struct Size {
    cols: usize,
    rows: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

pub struct TerminalView {
    term: Term<Listener>,
    parser: Processor<StdSyncHandler>,
    input: SharedInput,
    rx: Receiver<Vec<u8>>,
    focus: FocusHandle,
    cols: usize,
    rows: usize,
    /// Total bytes received from the guest.
    pub received: u64,
}

impl TerminalView {
    pub fn new(input: SharedInput, rx: Receiver<Vec<u8>>, cx: &mut Context<Self>) -> Self {
        let size = Size { cols: DEFAULT_COLS, rows: DEFAULT_ROWS };
        let config = Config { scrolling_history: SCROLLBACK, ..Config::default() };
        let term = Term::new(config, &size, Listener { input: input.clone() });
        // Drain guest output ~60 times per second; repaint only when something arrived.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(16)).await;
                let alive = this
                    .update(cx, |v, cx| {
                        if v.pump() {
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
        Self { term, parser: Processor::new(), input, rx, focus: cx.focus_handle(), cols: DEFAULT_COLS, rows: DEFAULT_ROWS, received: 0 }
    }

    /// Feeds pending guest bytes into the terminal. Returns true if anything changed.
    fn pump(&mut self) -> bool {
        let mut any = false;
        while let Ok(chunk) = self.rx.try_recv() {
            self.received += chunk.len() as u64;
            self.parser.advance(&mut self.term, &chunk);
            any = true;
        }
        any
    }

    /// Feeds bytes directly (used by tests and local notices).
    #[allow(dead_code)]
    pub fn feed(&mut self, bytes: &[u8]) {
        self.received += bytes.len() as u64;
        self.parser.advance(&mut self.term, bytes);
    }

    fn resize(&mut self, cols: usize, rows: usize) {
        if cols >= 2 && rows >= 1 && (cols != self.cols || rows != self.rows) {
            self.cols = cols;
            self.rows = rows;
            self.term.resize(Size { cols, rows });
        }
    }

    fn on_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let ks = &ev.keystroke;
        if ks.modifiers.platform {
            return;
        }
        // Shift+PageUp/PageDown scroll the history instead of going to the guest.
        if ks.modifiers.shift && (ks.key == "pageup" || ks.key == "pagedown") {
            let s = if ks.key == "pageup" { Scroll::PageUp } else { Scroll::PageDown };
            self.term.scroll_display(s);
            cx.notify();
            return;
        }
        let key = Key {
            key: &ks.key,
            key_char: ks.key_char.as_deref(),
            ctrl: ks.modifiers.control,
            alt: ks.modifiers.alt,
            shift: ks.modifiers.shift,
        };
        let app_cursor = self.term.mode().contains(TermMode::APP_CURSOR);
        if let Some(bytes) = to_vt(&key, app_cursor) {
            self.term.scroll_display(Scroll::Bottom);
            push_input(&self.input, &bytes);
            cx.stop_propagation();
            cx.notify();
        }
    }
}

impl TerminalView {
    /// Visible screen as text, one line per row (for the self-test).
    pub fn screen_text(&self) -> String {
        let grid = self.term.grid();
        (0..self.rows)
            .map(|r| {
                let line: String = (0..self.cols).map(|c| grid[Line(r as i32)][Column(c)].c).collect();
                line.trim_end().to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Scrollback plus the visible screen as text, oldest line first (for the self-test).
    pub fn full_text(&self) -> String {
        let grid = self.term.grid();
        let top = -(grid.history_size() as i32);
        (top..self.rows as i32)
            .map(|r| {
                let line: String = (0..self.cols).map(|c| grid[Line(r)][Column(c)].c).collect();
                line.trim_end().to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn focus_handle_pub(&self) -> FocusHandle {
        self.focus.clone()
    }
}

impl Focusable for TerminalView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn mono_font(bold: bool) -> Font {
    Font {
        family: SharedString::from("Cascadia Mono"),
        features: Default::default(),
        fallbacks: Some(gpui::FontFallbacks::from_fonts(vec!["Consolas".into(), "Courier New".into()])),
        weight: if bold { FontWeight::BOLD } else { FontWeight::NORMAL },
        style: FontStyle::Normal,
    }
}

const ANSI: [u32; 16] = [
    0x000000, 0xcd3131, 0x0dbc79, 0xe5e510, 0x2472c8, 0xbc3fbc, 0x11a8cd, 0xe5e5e5, 0x666666, 0xf14c4c, 0x23d18b, 0xf5f543,
    0x3b8eea, 0xd670d6, 0x29b8db, 0xffffff,
];
const DEFAULT_FG: u32 = 0xd4d4d4;
const DEFAULT_BG: u32 = 0x14161a;

fn indexed(i: u8) -> u32 {
    match i {
        0..=15 => ANSI[i as usize],
        16..=231 => {
            let n = i - 16;
            let lv = |v: u8| if v == 0 { 0u32 } else { 55 + 40 * v as u32 };
            (lv(n / 36) << 16) | (lv((n / 6) % 6) << 8) | lv(n % 6)
        }
        _ => {
            let g = 8 + 10 * (i as u32 - 232);
            (g << 16) | (g << 8) | g
        }
    }
}

fn resolve(c: Color, is_fg: bool, bold: bool) -> u32 {
    match c {
        Color::Spec(Rgb { r, g, b }) => ((r as u32) << 16) | ((g as u32) << 8) | b as u32,
        Color::Indexed(i) => indexed(if bold && is_fg && i < 8 { i + 8 } else { i }),
        Color::Named(n) => match n {
            NamedColor::Foreground | NamedColor::BrightForeground | NamedColor::DimForeground => DEFAULT_FG,
            NamedColor::Background => DEFAULT_BG,
            NamedColor::Cursor => DEFAULT_FG,
            other => {
                let i = other as usize;
                match i {
                    0..=7 => ANSI[if bold && is_fg { i + 8 } else { i }],
                    8..=15 => ANSI[i],
                    259..=266 => ANSI[i - 259],
                    _ => DEFAULT_FG,
                }
            }
        },
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Style {
    fg: u32,
    bg: u32,
    bold: bool,
    underline: bool,
}

#[derive(Clone, Copy)]
struct Glyph {
    c: char,
    style: Style,
}

struct Metrics {
    cell_w: Pixels,
    line_h: Pixels,
}

fn metrics(window: &Window) -> Metrics {
    let ts = window.text_system();
    let id = ts.resolve_font(&mono_font(false));
    let fs = px(FONT_SIZE);
    let cell_w = ts.advance(id, fs, 'm').map(|s| s.width).unwrap_or(px(8.0));
    let line_h = (ts.ascent(id, fs) + ts.descent(id, fs).abs()).ceil() + px(2.0);
    Metrics { cell_w, line_h }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let focused = self.focus.is_focused(window);
        let view_for_paint = view.clone();
        div()
            .id("serial-terminal")
            .track_focus(&self.focus)
            .key_context("Terminal")
            .size_full()
            .bg(rgb(DEFAULT_BG))
            .overflow_hidden()
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _w, cx| this.on_key(ev, cx)))
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _ev, window, _cx| window.focus(&this.focus, _cx)))
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, window, cx| {
                let m = metrics(window);
                let lines = match ev.delta {
                    ScrollDelta::Lines(p) => p.y,
                    ScrollDelta::Pixels(p) => p.y / m.line_h,
                };
                let n = lines.round() as i32;
                if n != 0 {
                    this.term.scroll_display(Scroll::Delta(n));
                    cx.notify();
                }
            }))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let m = metrics(window);
                        let pad = px(6.0);
                        let cols = ((bounds.size.width - pad * 2.0) / m.cell_w).floor().max(2.0) as usize;
                        let rows = ((bounds.size.height - pad * 2.0) / m.line_h).floor().max(1.0) as usize;
                        view.update(cx, |v, _| v.resize(cols, rows));
                        (m, pad)
                    },
                    move |bounds, (m, pad), window, cx| {
                        paint_terminal(&view_for_paint, bounds, &m, pad, focused, window, cx);
                    },
                )
                .size_full(),
            )
    }
}

fn paint_terminal(
    view: &gpui::Entity<TerminalView>,
    bounds: Bounds<Pixels>,
    m: &Metrics,
    pad: Pixels,
    focused: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let v = view.read(cx);
    let (cols, rows) = (v.cols, v.rows);
    let content = v.term.renderable_content();
    let offset = content.display_offset as i32;
    let blank = Glyph { c: ' ', style: Style { fg: DEFAULT_FG, bg: DEFAULT_BG, bold: false, underline: false } };
    let mut grid = vec![blank; cols * rows];
    for cell in content.display_iter {
        let row = cell.point.line.0 + offset;
        let col = cell.point.column.0;
        if row < 0 || row as usize >= rows || col >= cols {
            continue;
        }
        if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
            continue;
        }
        let bold = cell.flags.intersects(Flags::BOLD | Flags::DIM_BOLD);
        let mut fg = resolve(cell.fg, true, bold);
        let mut bg = resolve(cell.bg, false, false);
        if cell.flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
        }
        let c = if cell.flags.contains(Flags::HIDDEN) || cell.c == '\0' { ' ' } else { cell.c };
        grid[row as usize * cols + col] = Glyph {
            c,
            style: Style { fg, bg, bold, underline: cell.flags.intersects(Flags::ALL_UNDERLINES) },
        };
    }
    let cursor = content.cursor;
    let hide_cursor = !content.mode.contains(TermMode::SHOW_CURSOR) || content.display_offset > 0;
    let cursor_pos = {
        let row = cursor.point.line.0 + offset;
        (row >= 0 && (row as usize) < rows && cursor.point.column.0 < cols)
            .then(|| (row as usize, cursor.point.column.0))
    };
    let _ = (Point::<Line, Column>::default, hide_cursor);

    let origin = bounds.origin + point(pad, pad);
    let fs = px(FONT_SIZE);
    for row in 0..rows {
        let y = origin.y + m.line_h * row as f32;
        let line = &mut grid[row * cols..(row + 1) * cols];
        if let (Some((cr, cc)), false) = (cursor_pos, hide_cursor) {
            if cr == row && focused {
                let s = &mut line[cc].style;
                std::mem::swap(&mut s.fg, &mut s.bg);
            }
        }
        // Background runs.
        let mut start = 0;
        while start < cols {
            let bg = line[start].style.bg;
            let mut end = start + 1;
            while end < cols && line[end].style.bg == bg {
                end += 1;
            }
            if bg != DEFAULT_BG {
                let b = Bounds { origin: point(origin.x + m.cell_w * start as f32, y), size: size(m.cell_w * (end - start) as f32, m.line_h) };
                window.paint_quad(fill(b, rgb(bg)));
            }
            start = end;
        }
        // Text.
        let text: String = line.iter().map(|g| g.c).collect();
        if text.trim().is_empty() {
            continue;
        }
        let mut runs: Vec<TextRun> = Vec::new();
        let mut i = 0;
        while i < cols {
            let st = line[i].style;
            let mut j = i;
            let mut len = 0;
            while j < cols && line[j].style.fg == st.fg && line[j].style.bold == st.bold && line[j].style.underline == st.underline {
                len += line[j].c.len_utf8();
                j += 1;
            }
            runs.push(TextRun {
                len,
                font: mono_font(st.bold),
                color: Hsla::from(rgb(st.fg)),
                background_color: None,
                underline: st.underline.then(|| gpui::UnderlineStyle {
                    thickness: px(1.0),
                    color: Some(Hsla::from(rgb(st.fg))),
                    wavy: false,
                }),
                strikethrough: None,
            });
            i = j;
        }
        let shaped = window.text_system().shape_line(SharedString::from(text), fs, &runs, Some(m.cell_w));
        let _ = shaped.paint(point(origin.x, y), m.line_h, gpui::TextAlign::Left, None, window, cx);
    }
    if let (Some((cr, cc)), false, false) = (cursor_pos, hide_cursor, focused) {
        let b = Bounds { origin: point(origin.x + m.cell_w * cc as f32, origin.y + m.line_h * cr as f32), size: size(m.cell_w, m.line_h) };
        window.paint_quad(gpui::outline(b, rgb(DEFAULT_FG), gpui::BorderStyle::Solid));
    }
}
