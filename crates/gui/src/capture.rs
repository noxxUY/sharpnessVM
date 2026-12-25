//! Screenshots for the self-test: the guest picture from raw framebuffer pixels, and this
//! process' own window through `PrintWindow` (never the desktop: other apps may be on screen).

use std::path::Path;

use anyhow::{Context, Result, bail};

/// Saves a BGRX picture (`width * 4` bytes per row, tightly packed) as PNG.
pub fn save_bgrx_png(path: &Path, width: u32, height: u32, bgrx: &[u8]) -> Result<()> {
    let rgb: Vec<u8> = bgrx.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0]]).collect();
    let img = image::RgbImage::from_raw(width, height, rgb).context("picture size does not match its pixels")?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    img.save_with_format(path, image::ImageFormat::Png).with_context(|| format!("writing {}", path.display()))
}

/// Saves the client area of this process' window whose title starts with `title` as PNG.
#[cfg(windows)]
pub fn save_own_window_png(path: &Path, title: &str) -> Result<()> {
    use windows::Win32::Foundation::{HWND, LPARAM, RECT};
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetClientRect, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible};

    struct Search<'a> {
        pid: u32,
        title: &'a str,
        best: Option<(HWND, i32)>,
    }
    unsafe extern "system" fn visit(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
        let s = unsafe { &mut *(lparam.0 as *mut Search) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == s.pid && unsafe { IsWindowVisible(hwnd) }.as_bool() {
            let mut rc = RECT::default();
            let mut text = [0u16; 256];
            let n = unsafe { GetWindowTextW(hwnd, &mut text) } as usize;
            if String::from_utf16_lossy(&text[..n]).starts_with(s.title) && unsafe { GetClientRect(hwnd, &mut rc) }.is_ok() {
                let area = (rc.right - rc.left) * (rc.bottom - rc.top);
                if area > s.best.map_or(0, |b| b.1) {
                    s.best = Some((hwnd, area));
                }
            }
        }
        true.into()
    }

    let mut search = Search { pid: unsafe { GetCurrentProcessId() }, title, best: None };
    let _ = unsafe { EnumWindows(Some(visit), LPARAM(&mut search as *mut Search as isize)) };
    let Some((hwnd, _)) = search.best else { bail!("no visible window called {title}") };
    let mut rc = RECT::default();
    unsafe { GetClientRect(hwnd, &mut rc) }?;
    let (w, h) = ((rc.right - rc.left) as u32, (rc.bottom - rc.top) as u32);
    if w == 0 || h == 0 {
        bail!("window has no client area");
    }
    unsafe {
        let hdc = GetDC(Some(hwnd));
        let mem = CreateCompatibleDC(Some(hdc));
        let bmp = CreateCompatibleBitmap(hdc, w as i32, h as i32);
        let old = SelectObject(mem, bmp.into());
        // PW_CLIENTONLY (1) | PW_RENDERFULLCONTENT (2): needed for DirectX-composed windows.
        let printed = PrintWindow(hwnd, mem, PRINT_WINDOW_FLAGS(3)).as_bool();
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let lines = GetDIBits(mem, bmp, 0, h, Some(buf.as_mut_ptr() as *mut _), &mut bmi, DIB_RGB_COLORS);
        SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        ReleaseDC(Some(hwnd), hdc);
        if !printed || lines == 0 {
            bail!("PrintWindow failed");
        }
        save_bgrx_png(path, w, h, &buf)
    }
}

#[cfg(not(windows))]
pub fn save_own_window_png(_path: &Path, _title: &str) -> Result<()> {
    bail!("window capture is Windows-only")
}
