//! Shows the guest's hardware cursor as the real Windows cursor while it is over the guest's picture, so it
//! moves without any lag. GPUI has no custom cursors, so the window is subclassed to answer `WM_SETCURSOR`.

use std::cell::{Cell, RefCell};

use devices::display::Cursor;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS, DeleteObject, HBITMAP, PtInRect, ScreenToClient,
};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, DestroyCursor, GetCursorPos, HCURSOR, HICON, HTCLIENT, ICONINFO, IDC_ARROW, LoadCursorW, SetCursor, WM_SETCURSOR,
};

thread_local! {
    /// Cursor to show, and where (client pixels). Windows are created and painted on the GUI thread only.
    static ACTIVE: Cell<Option<(HCURSOR, RECT)>> = const { Cell::new(None) };
    static SUBCLASSED: RefCell<Vec<isize>> = const { RefCell::new(Vec::new()) };
}

#[derive(Default)]
pub struct GuestCursor {
    handle: Option<HCURSOR>,
    /// Guest image and scale (in 1/64) `handle` was made from.
    key: (u64, u32),
}

impl GuestCursor {
    /// `rect` is the picture on the window's client area and `scale` its size relative to the guest's screen.
    pub fn update(&mut self, hwnd: HWND, cursor: &Cursor, rect: RECT, scale: f32) {
        subclass(hwnd);
        let key = (cursor.generation, (scale * 64.0).round() as u32);
        if self.handle.is_none() || self.key != key {
            let old = self.handle.take();
            self.handle = create(cursor, scale);
            self.key = key;
            // Windows keeps drawing the old one until told otherwise.
            if over(hwnd, &rect) {
                unsafe { SetCursor(self.handle) };
            }
            old.map(|h| unsafe { DestroyCursor(h) });
        }
        ACTIVE.set(self.handle.map(|h| (h, rect)));
    }

    /// Back to the host's own pointer.
    pub fn clear(&mut self) {
        if let Some(h) = self.handle.take() {
            ACTIVE.set(None);
            unsafe {
                SetCursor(LoadCursorW(None, IDC_ARROW).ok());
                let _ = DestroyCursor(h);
            }
        }
    }
}

impl Drop for GuestCursor {
    fn drop(&mut self) {
        self.clear();
    }
}

fn over(hwnd: HWND, rect: &RECT) -> bool {
    let mut p = POINT::default();
    unsafe { GetCursorPos(&mut p).is_ok() && ScreenToClient(hwnd, &mut p).as_bool() && PtInRect(rect, p).as_bool() }
}

fn subclass(hwnd: HWND) {
    SUBCLASSED.with_borrow_mut(|v| {
        if !v.contains(&(hwnd.0 as isize)) && unsafe { SetWindowSubclass(hwnd, Some(proc), 1, 0) }.as_bool() {
            v.push(hwnd.0 as isize);
        }
    });
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM, _id: usize, _data: usize) -> LRESULT {
    if msg == WM_SETCURSOR && l.0 as u32 & 0xFFFF == HTCLIENT {
        if let Some((cursor, rect)) = ACTIVE.get() {
            if over(hwnd, &rect) {
                unsafe { SetCursor(Some(cursor)) };
                return LRESULT(1);
            }
        }
    }
    unsafe { DefSubclassProc(hwnd, msg, w, l) }
}

/// The guest's image at `scale`, straight (not premultiplied) BGRA, with its size. An invisible 1x1 one when hidden.
fn scaled(c: &Cursor, scale: f32) -> (Vec<u8>, i32, i32) {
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
            let a = sum[3];
            let straight = |v: u32| if a == 0 { 0 } else { (v * 255 / a).min(255) as u8 };
            out.extend([straight(sum[0]), straight(sum[1]), straight(sum[2]), (a / n) as u8]);
        }
    }
    (out, w, h)
}

fn create(c: &Cursor, scale: f32) -> Option<HCURSOR> {
    let (pixels, w, h) = scaled(c, scale);
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    // With an all-zero alpha channel Windows falls back to the AND mask: all ones keeps the image invisible.
    let mask_bits = vec![0xFFu8; (w as usize).div_ceil(16) * 2 * h as usize];
    unsafe {
        let mut bits = std::ptr::null_mut();
        let color: HBITMAP = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast::<u8>(), pixels.len());
        let mask = CreateBitmap(w, h, 1, 1, Some(mask_bits.as_ptr().cast()));
        let hot = |v: u32, max: i32| ((v as f32 * scale) as i32).clamp(0, max - 1) as u32;
        let icon = CreateIconIndirect(&ICONINFO {
            fIcon: false.into(),
            xHotspot: hot(c.hot_x, w),
            yHotspot: hot(c.hot_y, h),
            hbmMask: mask,
            hbmColor: color,
        });
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        icon.ok().map(|i: HICON| HCURSOR(i.0))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn cursor(width: u32, height: u32, pixels: Vec<u8>) -> Cursor {
        Cursor { generation: 1, width, height, hot_x: 1, hot_y: 1, x: 0, y: 0, pixels: Arc::new(pixels) }
    }

    #[test]
    fn scales_and_unpremultiplies() {
        // Half-transparent white, premultiplied.
        let c = cursor(4, 2, [128u8; 4].repeat(8));
        let (px, w, h) = scaled(&c, 1.0);
        assert_eq!((w, h, &px[..4]), (4, 2, &[255, 255, 255, 128][..]));
        let (px, w, h) = scaled(&c, 0.5);
        assert_eq!((w, h, px.len()), (2, 1, 8));
        assert_eq!(scaled(&c, 1.5).0.len(), 6 * 3 * 4);
    }

    #[test]
    fn hidden_or_inconsistent_images_are_invisible() {
        assert_eq!(scaled(&cursor(64, 64, vec![]), 1.0), (vec![0; 4], 1, 1));
        assert_eq!(scaled(&cursor(64, 64, vec![1; 8]), 1.0), (vec![0; 4], 1, 1));
    }

    #[test]
    fn windows_accepts_the_cursor() {
        let h = create(&cursor(64, 64, vec![200; 64 * 64 * 4]), 0.75).expect("cursor");
        unsafe { DestroyCursor(h) }.unwrap();
        let h = create(&cursor(0, 0, vec![]), 1.0).expect("invisible cursor");
        unsafe { DestroyCursor(h) }.unwrap();
    }
}
