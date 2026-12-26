//! A picture in memory and the few things the firmware draws on it. Black and white, with grays for what matters less.

use crate::font::{Font, blend};
use alloc::string::String;
use alloc::vec::Vec;

pub const BLACK: u32 = 0x000000;
pub const WHITE: u32 = 0xFFFFFF;
/// Explanations.
pub const SOFT: u32 = 0xA6A6A6;
/// What cannot be changed.
pub const OFF: u32 = 0x757575;
pub const LINE: u32 = 0x3D3D3D;

/// The mark of SharpnessVM on a 16x16 grid (`docs/brand/svg/logo-mono.svg`).
const MARK: [(i32, i32); 13] =
    [(0, 0), (4, 10), (8, 0), (10, 5), (12, 0), (16, 10), (16, 16), (12, 6), (10, 11), (8, 6), (4, 16), (0, 6), (0, 0)];

pub struct Canvas {
    pub width: usize,
    pub height: usize,
    /// 0x00RRGGBB, row after row.
    pub pixels: Vec<u32>,
    pub text: Font,
    pub title: Font,
}

impl Canvas {
    pub fn new(width: usize, height: usize) -> Self {
        let (text, title) = Font::for_screen(width);
        Self { width, height, pixels: alloc::vec![BLACK; width * height], text, title }
    }

    pub fn clear(&mut self) {
        self.pixels.fill(BLACK);
    }

    pub fn fill(&mut self, x: usize, y: usize, w: usize, h: usize, color: u32) {
        let (x0, x1) = (x.min(self.width), (x + w).min(self.width));
        for row in y..(y + h).min(self.height) {
            self.pixels[row * self.width + x0..row * self.width + x1].fill(color);
        }
    }

    pub fn frame(&mut self, x: usize, y: usize, w: usize, h: usize, thick: usize, color: u32) {
        self.fill(x, y, w, thick, color);
        self.fill(x, y + h - thick, w, thick, color);
        self.fill(x, y, thick, h, color);
        self.fill(x + w - thick, y, thick, h, color);
    }

    /// Darkens everything drawn so far, so that a box on top stands out.
    pub fn dim(&mut self) {
        for p in &mut self.pixels {
            *p = blend(*p, BLACK, 5);
        }
    }

    /// Writes from `x` as far as `end`; what does not fit is cut with an ellipsis. Returns where it ended.
    pub fn write(&mut self, font: Font, x: usize, y: usize, end: usize, text: &str, color: u32) -> usize {
        let fits = x + font.text_width(text) <= end;
        let limit = if fits { end } else { end.saturating_sub(font.glyph('…').advance) };
        let mut at = x;
        for ch in text.chars() {
            if at + font.glyph(ch).advance > limit {
                break;
            }
            at += self.glyph(font, at, y, ch, color);
        }
        if !fits && at < end {
            at += self.glyph(font, at, y, '…', color);
        }
        at
    }

    pub fn write_right(&mut self, font: Font, end: usize, y: usize, text: &str, color: u32) -> usize {
        let x = end.saturating_sub(font.text_width(text));
        self.write(font, x, y, end, text, color);
        x
    }

    pub fn write_centered(&mut self, font: Font, y: usize, text: &str, color: u32) {
        let x = self.width.saturating_sub(font.text_width(text)) / 2;
        self.write(font, x, y, self.width, text, color);
    }

    fn glyph(&mut self, font: Font, x: usize, y: usize, ch: char, color: u32) -> usize {
        let g = font.glyph(ch);
        for gy in 0..g.height {
            for gx in 0..g.width {
                let (px, py) = (x as isize + g.x + gx as isize, y as isize + g.y + gy as isize);
                if (0..self.width as isize).contains(&px) && (0..self.height as isize).contains(&py) {
                    let p = &mut self.pixels[py as usize * self.width + px as usize];
                    *p = blend(color, *p, g.coverage(gx, gy));
                }
            }
        }
        g.advance
    }

    /// The mark, `size` pixels wide and tall, with soft edges.
    pub fn mark(&mut self, x: usize, y: usize, size: usize, color: u32) {
        const SUB: i32 = 4;
        let unit = size as i32 * SUB * 2;
        // Crossings of a horizontal line with the outline, in half subpixels.
        for py in 0..size {
            let mut cover = alloc::vec![0u32; size];
            for sy in 0..SUB {
                let line = (py as i32 * SUB + sy) * 2 + 1;
                let mut cross: Vec<i32> = MARK
                    .windows(2)
                    .filter_map(|w| {
                        let ((x0, y0), (x1, y1)) = ((w[0].0 * unit / 16, w[0].1 * unit / 16), (w[1].0 * unit / 16, w[1].1 * unit / 16));
                        ((y0 <= line) != (y1 <= line)).then(|| x0 + (line - y0) * (x1 - x0) / (y1 - y0))
                    })
                    .collect();
                cross.sort_unstable();
                for span in cross.chunks_exact(2) {
                    for (px, c) in cover.iter_mut().enumerate() {
                        *c += (0..SUB).filter(|sx| (span[0]..span[1]).contains(&((px as i32 * SUB + sx) * 2 + 1))).count() as u32;
                    }
                }
            }
            for (px, c) in cover.into_iter().enumerate() {
                if c > 0 && x + px < self.width && y + py < self.height {
                    let p = &mut self.pixels[(y + py) * self.width + x + px];
                    *p = blend(color, *p, c * 15 / 16);
                }
            }
        }
    }

    /// The keys that do something, along the bottom edge.
    pub fn keys(&mut self, keys: &[(&str, &str)]) {
        let (font, line) = (self.text, self.text.line);
        let (h, pad) = (line * 2, line / 3);
        let top = self.height - h;
        self.fill(0, top, self.width, 1, LINE);
        let (mut x, y) = (line, top + (h - line) / 2);
        for (key, what) in keys {
            let w = font.text_width(key) + 2 * pad;
            if x + w + pad + font.text_width(what) > self.width - line / 2 {
                break;
            }
            self.frame(x, y - 1, w, line + 2, 1, OFF);
            self.write(font, x + pad, y, x + w, key, WHITE);
            x = self.write(font, x + w + pad, y, self.width, what, SOFT) + line;
        }
    }
}

/// Breaks `text` into lines of at most `width` pixels; `\n` always starts a new one.
pub fn wrap(font: Font, text: &str, width: usize) -> Vec<String> {
    let mut out = Vec::new();
    for paragraph in text.split('\n') {
        let mut line = String::new();
        for word in paragraph.split(' ') {
            if !line.is_empty() && font.text_width(&line) + font.text_width(" ") + font.text_width(word) > width {
                out.push(core::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        out.push(line);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drawing_stays_inside() {
        let mut c = Canvas::new(640, 480);
        c.fill(600, 470, 100, 100, WHITE);
        c.mark(630, 470, 40, WHITE);
        c.write(c.title, 620, 475, 9999, "Ñandú", WHITE);
        assert_eq!(c.pixels.len(), 640 * 480);
        c.clear();
        c.mark(100, 100, 64, WHITE);
        let lit = |c: &Canvas, x: usize, y: usize| c.pixels[y * 640 + x] != BLACK;
        assert!(lit(&c, 116, 145) && !lit(&c, 116, 105) && !lit(&c, 101, 160));
    }

    #[test]
    fn long_text_is_cut_and_wrapped() {
        let mut c = Canvas::new(800, 600);
        let long = "una explicación bastante larga que no entra en un renglón";
        assert!(c.write(c.text, 10, 10, 150, long, WHITE) <= 150);
        let lines = wrap(c.text, long, 150);
        assert!(lines.len() > 2 && lines.iter().all(|l| c.text.text_width(l) <= 150));
        assert_eq!(lines.join(" "), long);
        assert_eq!(wrap(c.text, "a\n\nb", 150), ["a", "", "b"]);
    }
}
