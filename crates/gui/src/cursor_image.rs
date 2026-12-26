//! The guest's pointer as an image for the host's.

use devices::display::Cursor;

/// The guest's image at `scale`, premultiplied BGRA, with its size. An invisible 1x1 one when hidden.
pub fn scaled(c: &Cursor, scale: f32) -> (Vec<u8>, i32, i32) {
    if c.pixels.len() != c.width as usize * c.height as usize * 4 || c.pixels.is_empty() {
        return (vec![0; 4], 1, 1);
    }
    let size = |v: u32| ((v as f32 * scale).round() as i32).clamp(1, 512);
    let (w, h) = (size(c.width), size(c.height));
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    // Average the source pixels each destination pixel covers.
    let span = |i: i32, dst: i32, src: u32| {
        let a = (i as u64 * src as u64 / dst as u64) as u32;
        let b = ((i as u64 + 1) * src as u64).div_ceil(dst as u64) as u32;
        a..b.clamp(a + 1, src.max(a + 1))
    };
    for y in 0..h {
        for x in 0..w {
            let (mut sum, mut n) = ([0u32; 4], 0);
            for sy in span(y, h, c.height) {
                for sx in span(x, w, c.width) {
                    let at = (sy * c.width + sx) as usize * 4;
                    for (s, v) in sum.iter_mut().zip(&c.pixels[at..at + 4]) {
                        *s += *v as u32;
                    }
                    n += 1;
                }
            }
            out.extend(sum.map(|v| (v / n) as u8));
        }
    }
    (out, w, h)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn scales_and_hides() {
        let cursor = |width, height, pixels| Cursor { generation: 1, width, height, hot_x: 1, hot_y: 1, x: 0, y: 0, pixels: Arc::new(pixels) };
        let c = cursor(4, 2, [128u8; 4].repeat(8));
        let (px, w, h) = scaled(&c, 1.0);
        assert_eq!((w, h, &px[..4]), (4, 2, &[128; 4][..]));
        let (px, w, h) = scaled(&c, 0.5);
        assert_eq!((w, h, px.len()), (2, 1, 8));
        assert_eq!(scaled(&c, 1.5).0.len(), 6 * 3 * 4);
        // Hidden, or with an image that does not match its size.
        assert_eq!(scaled(&cursor(64, 64, vec![]), 1.0), (vec![0; 4], 1, 1));
        assert_eq!(scaled(&cursor(64, 64, vec![1; 8]), 1.0), (vec![0; 4], 1, 1));
    }
}
