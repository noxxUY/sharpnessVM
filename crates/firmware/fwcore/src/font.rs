//! The font of the boot menu: IBM Plex Sans, rasterized by `tools/menu_font.py` with 4 bits of coverage per pixel.

static DATA: &[u8] = include_bytes!("../assets/font.bin");
const HEADER: usize = 8;
const GLYPH: usize = 16;

fn u16_at(d: &[u8], o: usize) -> usize {
    u16::from_le_bytes([d[o], d[o + 1]]) as usize
}

fn u32_at(d: &[u8], o: usize) -> usize {
    u32::from_le_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]]) as usize
}

#[derive(Clone, Copy)]
pub struct Font {
    glyphs: &'static [u8],
    pixels: &'static [u8],
    /// Height of a line of text.
    pub line: usize,
}

pub struct Glyph {
    pub width: usize,
    pub height: usize,
    /// Where the picture goes, from the pen and the top of the line.
    pub x: isize,
    pub y: isize,
    /// How much the pen moves.
    pub advance: usize,
    pixels: &'static [u8],
}

impl Glyph {
    /// Coverage of a pixel, 0-15.
    pub fn coverage(&self, x: usize, y: usize) -> u32 {
        let i = y * self.width + x;
        (self.pixels[i / 2] >> if i % 2 == 0 { 4 } else { 0 } & 15) as u32
    }
}

impl Font {
    /// The fonts for text and for titles on a screen `width` pixels wide.
    pub fn for_screen(width: usize) -> (Font, Font) {
        let first = match width {
            0..1000 => 0,
            1000..1600 => 2,
            _ => 4,
        };
        (Self::nth(first), Self::nth(first + 1))
    }

    fn nth(n: usize) -> Font {
        let mut d = DATA;
        for i in 0.. {
            let (count, size) = (u16_at(d, 2), u32_at(d, 4));
            let (glyphs, rest) = d[HEADER..].split_at(count * GLYPH);
            let (pixels, next) = rest.split_at(size);
            if i == n {
                return Font { glyphs, pixels, line: u16_at(d, 0) };
            }
            d = next;
        }
        unreachable!()
    }

    /// The picture of a character; those the font lacks are shown as `?`.
    pub fn glyph(&self, ch: char) -> Glyph {
        let find = |c: char| self.glyphs.chunks_exact(GLYPH).find(|g| u32_at(g, 0) == c as usize);
        let g = find(ch).or_else(|| find('?')).unwrap();
        Glyph {
            width: g[4] as usize,
            height: g[5] as usize,
            x: g[6] as i8 as isize,
            y: g[7] as i8 as isize,
            advance: u16_at(g, 8),
            pixels: &self.pixels[u32_at(g, 12)..],
        }
    }

    pub fn text_width(&self, text: &str) -> usize {
        text.chars().map(|c| self.glyph(c).advance).sum()
    }
}

/// `fg` over `bg` (0x00RRGGBB) with a coverage of 0-15.
pub fn blend(fg: u32, bg: u32, coverage: u32) -> u32 {
    let mix = |shift: u32| ((fg >> shift & 255) * coverage + (bg >> shift & 255) * (15 - coverage) + 7) / 15 << shift;
    mix(16) | mix(8) | mix(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_glyph_is_whole_and_inside_its_line() {
        for n in 0..6 {
            let f = Font::nth(n);
            for ch in (' '..='~').chain("áéíóúüñÁÉÍÓÚÜÑ¿¡«»·…–×°".chars()) {
                let g = f.glyph(ch);
                assert!(g.advance > 0 && g.y >= 0 && g.y as usize + g.height <= f.line, "{ch} in font {n}");
                let ink: u32 = (0..g.height).flat_map(|y| (0..g.width).map(move |x| (x, y))).map(|(x, y)| g.coverage(x, y)).sum();
                assert_eq!(ink == 0, ch == ' ', "{ch} in font {n}");
            }
        }
        let (small, _) = Font::for_screen(800);
        let (large, title) = Font::for_screen(1920);
        assert!(small.line < large.line && large.line < title.line);
        assert_eq!(small.text_width("€"), small.text_width("?"));
    }

    #[test]
    fn blending() {
        assert_eq!(blend(0xFFFFFF, 0x102030, 0), 0x102030);
        assert_eq!(blend(0xFFFFFF, 0x102030, 15), 0xFFFFFF);
        assert_eq!(blend(0xFF0000, 0x0000FF, 5), 0x5500AA);
    }
}
