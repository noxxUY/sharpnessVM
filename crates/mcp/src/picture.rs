//! The screen of a VM as an agent gets it.

use anyhow::{Context, Result};
use base64::Engine as _;
use devices::display::{Cursor, Display};
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ExtendedColorType, ImageEncoder, RgbImage, imageops};

/// Longest side of a picture. Models shrink larger ones themselves, and then the coordinates they give are off.
const MAX_SIDE: u32 = 1568;

/// Size of the picture of a screen of `w` by `h`.
pub fn size_for(w: u32, h: u32) -> (u32, u32) {
    let side = w.max(h);
    if side <= MAX_SIDE {
        return (w, h);
    }
    let scaled = |v: u32| (v as u64 * MAX_SIDE as u64 / side as u64).max(1) as u32;
    (scaled(w), scaled(h))
}

/// A copy of the screen: packed BGRX rows.
pub struct Shot {
    pub width: u32,
    pub height: u32,
    pixels: Vec<u8>,
}

impl Shot {
    /// `None` while the guest shows nothing.
    pub fn take(display: &dyn Display) -> Option<Self> {
        let s = display.scanout()?;
        let mut pixels = Vec::new();
        s.copy_packed(&mut pixels).then_some(Self { width: s.mode.width, height: s.mode.height, pixels })
    }

    /// Whether it is all of one color.
    pub fn is_blank(&self) -> bool {
        self.pixels.chunks_exact(4).all(|p| p[..3] == self.pixels[..3])
    }

    /// Whether both look the same but for something small, such as a blinking cursor or a clock.
    pub fn is_like(&self, other: &Self) -> bool {
        self.changed(other) <= self.pixels.len() / 4 / 1000
    }

    /// How many pixels are different.
    pub fn changed(&self, other: &Self) -> usize {
        if (self.width, self.height) != (other.width, other.height) {
            return usize::MAX;
        }
        self.pixels.chunks_exact(4).zip(other.pixels.chunks_exact(4)).filter(|(a, b)| a[..3] != b[..3]).count()
    }

    /// PNG in base64, with the pointer of the guest on it if the guest leaves drawing it to us.
    pub fn encode(&self, cursor: Option<&Cursor>) -> Result<String> {
        let rgb = self.pixels.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0]]).collect();
        let mut img = RgbImage::from_raw(self.width, self.height, rgb).context("the screen has a strange size")?;
        if let Some(c) = cursor {
            draw(&mut img, c);
        }
        let (w, h) = size_for(self.width, self.height);
        if (w, h) != (self.width, self.height) {
            img = imageops::resize(&img, w, h, imageops::FilterType::Triangle);
        }
        let mut png = Vec::new();
        PngEncoder::new_with_quality(&mut png, CompressionType::Default, FilterType::Adaptive).write_image(&img, w, h, ExtendedColorType::Rgb8)?;
        Ok(base64::engine::general_purpose::STANDARD.encode(png))
    }
}

fn draw(img: &mut RgbImage, c: &Cursor) {
    for (i, p) in c.pixels.chunks_exact(4).take(c.width as usize * c.height as usize).enumerate() {
        let x = c.x as i64 - c.hot_x as i64 + (i as u32 % c.width) as i64;
        let y = c.y as i64 - c.hot_y as i64 + (i as u32 / c.width) as i64;
        if (0..img.width() as i64).contains(&x) && (0..img.height() as i64).contains(&y) {
            let below = &mut img.get_pixel_mut(x as u32, y as u32).0;
            for (b, over) in below.iter_mut().zip([p[2], p[1], p[0]]) {
                // The color of the pointer is premultiplied.
                *b = (over as u32 + *b as u32 * (255 - p[3] as u32) / 255).min(255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn shot(w: u32, h: u32) -> Shot {
        Shot { width: w, height: h, pixels: [10, 20, 30, 0].repeat((w * h) as usize) }
    }

    #[test]
    fn colors_size_and_pointer() {
        let cursor = Cursor { generation: 1, width: 2, height: 1, hot_x: 1, hot_y: 0, x: 0, y: 3, pixels: Arc::new(vec![1, 1, 1, 255, 0, 0, 255, 255]) };
        let png = base64::engine::general_purpose::STANDARD.decode(shot(8, 4).encode(Some(&cursor)).unwrap()).unwrap();
        let img = image::load_from_memory(&png).unwrap().to_rgb8();
        assert_eq!((img.dimensions(), img.get_pixel(3, 2).0, img.get_pixel(0, 3).0), ((8, 4), [30, 20, 10], [255, 0, 0]));
        assert_eq!((size_for(1280, 800), size_for(3136, 1000), size_for(1000, 3136)), ((1280, 800), (1568, 500), (500, 1568)));
    }

    #[test]
    fn a_blinking_cursor_is_not_a_change() {
        let (a, mut b) = (shot(100, 100), shot(100, 100));
        b.pixels[..4 * 10].fill(200);
        assert!(a.is_like(&b));
        b.pixels[..4 * 100].fill(200);
        assert!(!a.is_like(&b) && !a.is_like(&shot(100, 99)));
    }
}
