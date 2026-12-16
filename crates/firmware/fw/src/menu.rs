//! Boot menu: arrows / digits / Enter with a timeout, on the serial console and, when there is a
//! display, on the GOP framebuffer (keys come from the PS/2 keyboard and from COM1).
use crate::console;
use crate::efi::gop;
use crate::time::now_us;
use alloc::string::String;
use fwcore::menukeys::{MenuState, Outcome, SerialDecoder};

pub struct Item {
    pub title: String,
}

const BG: u32 = 0x0010_1820;
const FG: u32 = 0x00E6_EDF3;
const MUTED: u32 = 0x008B_949E;
const ACCENT: u32 = 0x0058_A6FF;
const SEL_BG: u32 = 0x001F_6FEB;

/// Text drawn straight into the linear framebuffer with the 8x8 font, magnified by `scale`.
struct Screen {
    base: *mut u32,
    width: usize,
    height: usize,
    /// Pixels (not bytes) per row.
    stride: usize,
    scale: usize,
}

impl Screen {
    fn new() -> Option<Self> {
        let (base, w, h, stride_bytes) = gop::framebuffer()?;
        Some(Self {
            base: base as *mut u32,
            width: w as usize,
            height: h as usize,
            stride: stride_bytes as usize / 4,
            scale: (w as usize / 400).clamp(1, 4),
        })
    }

    fn cell(&self) -> usize {
        8 * self.scale
    }

    /// Number of text columns and rows.
    fn grid(&self) -> (usize, usize) {
        (self.width / self.cell(), self.height / self.row_height())
    }

    /// Text rows are 12 pixels (times the scale) apart: the 8x8 glyphs get breathing room.
    fn row_height(&self) -> usize {
        12 * self.scale
    }

    fn fill(&self, x: usize, y: usize, w: usize, h: usize, color: u32) {
        for yy in y..(y + h).min(self.height) {
            for xx in x..(x + w).min(self.width) {
                unsafe { self.base.add(yy * self.stride + xx).write_volatile(color) };
            }
        }
    }

    fn glyph(&self, col: usize, row: usize, ch: u8, fg: u32, bg: u32) {
        let g = font8x8::legacy::BASIC_LEGACY[if ch < 0x80 { ch as usize } else { b'?' as usize }];
        let (x0, y0, s) = (col * self.cell(), row * self.row_height() + 2 * self.scale, self.scale);
        for (gy, bits) in g.iter().enumerate() {
            for gx in 0..8 {
                let color = if bits >> gx & 1 != 0 { fg } else { bg };
                self.fill(x0 + gx * s, y0 + gy * s, s, s, color);
            }
        }
    }

    /// Repaints one whole text row: background band, then `text` starting at column `col`.
    fn line(&self, row: usize, col: usize, text: &str, fg: u32, bg: u32) {
        let (cols, rows) = self.grid();
        if row >= rows {
            return;
        }
        self.fill(0, row * self.row_height(), self.width, self.row_height(), BG);
        // The highlight bar spans the menu width, with a one-cell margin.
        let bar = bg != BG;
        if bar {
            self.fill(2 * self.cell(), row * self.row_height(), self.width.saturating_sub(4 * self.cell()), self.row_height(), bg);
        }
        for (i, b) in text.bytes().enumerate() {
            if col + i >= cols {
                break;
            }
            self.glyph(col + i, row, b, fg, if bar { bg } else { BG });
        }
    }
}

fn draw_all(scr: &Screen, items: &[Item], st: &MenuState, remaining_ms: Option<u64>) {
    scr.fill(0, 0, scr.width, scr.height, BG);
    scr.line(2, 3, "SharpnessVM boot menu", ACCENT, BG);
    scr.line(3, 3, "---------------------", MUTED, BG);
    for i in 0..items.len() {
        draw_item(scr, items, st, i);
    }
    draw_footer(scr, items.len(), st, remaining_ms);
}

fn draw_item(scr: &Screen, items: &[Item], st: &MenuState, i: usize) {
    use alloc::format;
    let selected = i == st.sel;
    let text = format!("{} {}) {}", if selected { '>' } else { ' ' }, i + 1, items[i].title);
    scr.line(5 + i, 3, &text, if selected { 0x00FF_FFFF } else { FG }, if selected { SEL_BG } else { BG });
}

fn draw_footer(scr: &Screen, count: usize, st: &MenuState, remaining_ms: Option<u64>) {
    use alloc::format;
    let row = 6 + count;
    scr.line(row, 3, "Up/Down or a number to choose, Enter to boot.", MUTED, BG);
    let text = match remaining_ms {
        Some(ms) => format!("Booting entry {} in {} s (any key stops)", st.sel + 1, ms.div_ceil(1000)),
        None => match st.typed {
            Some(n) => format!("Entry number: {n}_"),
            None => String::new(),
        },
    };
    scr.line(row + 1, 3, &text, FG, BG);
}

fn draw_serial(items: &[Item], sel: usize, remaining_ms: Option<u64>) {
    crate::println!();
    crate::println!("  SharpnessVM boot menu");
    crate::println!("  ---------------------");
    for (i, it) in items.iter().enumerate() {
        crate::println!("  {} {}) {}", if i == sel { ">" } else { " " }, i + 1, it.title);
    }
    crate::println!();
    match remaining_ms {
        Some(ms) => crate::println!("  Use arrows or a number + Enter. Booting entry {} in {} s...", sel + 1, ms.div_ceil(1000)),
        None => crate::println!("  Use arrows or a number + Enter."),
    }
}

/// Returns the chosen index. `timeout_ms == 0` selects `default` immediately.
pub fn choose(items: &[Item], default: usize, timeout_ms: u32) -> usize {
    if items.len() <= 1 || timeout_ms == 0 {
        return default.min(items.len().saturating_sub(1));
    }
    let scr = Screen::new();
    let have_kbd = crate::ps2::present();
    if have_kbd {
        crate::ps2::flush();
    }
    let mut st = MenuState::new(items.len(), default);
    let mut serial = SerialDecoder::default();
    let mut deadline = Some(now_us() + timeout_ms as u64 * 1000);
    let mut last_sec = u64::MAX;
    draw_serial(items, st.sel, deadline.map(|_| timeout_ms as u64));
    if let Some(s) = &scr {
        draw_all(s, items, &st, deadline.map(|_| timeout_ms as u64));
    }
    loop {
        let now = now_us();
        if let Some(d) = deadline {
            if now >= d {
                crate::println!("  timeout, booting entry {}", st.sel + 1);
                return st.sel;
            }
            let secs = (d - now).div_ceil(1_000_000);
            if secs != last_sec {
                if last_sec != u64::MAX {
                    crate::println!("  {} s...", secs);
                }
                if let Some(s) = &scr {
                    draw_footer(s, items.len(), &st, Some(((d - now) / 1000).max(1)));
                }
            }
            last_sec = secs;
        }
        let key = (if have_kbd { crate::ps2::poll() } else { None }).or_else(|| console::try_getc().and_then(|c| serial.feed(c)));
        let Some(key) = key else {
            core::hint::spin_loop();
            continue;
        };
        let counting = deadline.take().is_some(); // any key cancels the countdown
        let before = st.sel;
        let outcome = st.key(key);
        if let (Some(s), true) = (&scr, counting || outcome != Outcome::Idle) {
            if before != st.sel {
                draw_item(s, items, &st, before);
                draw_item(s, items, &st, st.sel);
            }
            draw_footer(s, items.len(), &st, None);
        }
        match outcome {
            Outcome::Boot(i) => {
                if let Some(s) = &scr {
                    s.line(8 + items.len(), 3, &alloc::format!("Booting {}...", items[i].title), ACCENT, BG);
                }
                return i;
            }
            Outcome::Changed => draw_serial(items, st.sel, None),
            Outcome::Idle => {}
        }
    }
}
