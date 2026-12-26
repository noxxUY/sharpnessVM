//! Hidden window and WGL core contexts.

use crate::{Error, gl};
use std::ffi::{CString, c_void};
use windows::Win32::Foundation::{HMODULE, HWND};
use windows::Win32::Graphics::Gdi::{GetDC, HDC, ReleaseDC};
use windows::Win32::Graphics::OpenGL::{
    ChoosePixelFormat, HGLRC, PFD_DOUBLEBUFFER, PFD_DRAW_TO_WINDOW, PFD_SUPPORT_OPENGL, PFD_TYPE_RGBA,
    PIXELFORMATDESCRIPTOR, SetPixelFormat, wglCreateContext, wglDeleteContext, wglGetProcAddress, wglMakeCurrent,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};
use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExA, DestroyWindow, WINDOW_EX_STYLE, WS_POPUP};
use windows::core::{PCSTR, s};

const CONTEXT_MAJOR_VERSION: i32 = 0x2091;
const CONTEXT_MINOR_VERSION: i32 = 0x2092;
const CONTEXT_FLAGS: i32 = 0x2094;
const CONTEXT_PROFILE_MASK: i32 = 0x9126;
const CONTEXT_CORE_PROFILE_BIT: i32 = 1;
const CONTEXT_DEBUG_BIT: i32 = 1;
const CONTEXT_ROBUST_ACCESS_BIT: i32 = 4;

type CreateContextAttribs = unsafe extern "system" fn(HDC, HGLRC, *const i32) -> HGLRC;

pub struct Platform {
    hwnd: HWND,
    hdc: HDC,
    root: HGLRC,
    create: CreateContextAttribs,
    version: (i32, i32),
    debug: bool,
}

/// One GL context of the share group.
#[derive(Debug, PartialEq, Eq)]
pub struct Context(HGLRC);

fn init_err(what: &str) -> Error {
    Error::Init(format!("{what}: {}", windows::core::Error::from_thread()))
}

impl Platform {
    /// Leaves the root context current.
    pub fn new() -> Result<Self, Error> {
        // SAFETY: plain Win32 calls on objects created here; every failure path below releases them.
        unsafe {
            // "STATIC" is always registered, so no window class of our own is needed.
            let hwnd = CreateWindowExA(
                WINDOW_EX_STYLE(0),
                s!("STATIC"),
                s!("SharpnessVM GL"),
                WS_POPUP,
                0,
                0,
                16,
                16,
                None,
                None,
                None,
                None,
            )
            .map_err(|_| init_err("CreateWindowEx"))?;
            let hdc = GetDC(Some(hwnd));
            match Self::with_window(hwnd, hdc) {
                Ok(platform) => Ok(platform),
                Err(e) => {
                    ReleaseDC(Some(hwnd), hdc);
                    let _ = DestroyWindow(hwnd);
                    Err(e)
                }
            }
        }
    }

    unsafe fn with_window(hwnd: HWND, hdc: HDC) -> Result<Self, Error> {
        // SAFETY: `hwnd`/`hdc` are live; the extension pointer is used only with its documented signature.
        unsafe {
            let pfd = PIXELFORMATDESCRIPTOR {
                nSize: size_of::<PIXELFORMATDESCRIPTOR>() as u16,
                nVersion: 1,
                dwFlags: PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL | PFD_DOUBLEBUFFER,
                iPixelType: PFD_TYPE_RGBA,
                cColorBits: 32,
                ..Default::default()
            };
            let pf = ChoosePixelFormat(hdc, &pfd);
            if pf == 0 {
                return Err(init_err("ChoosePixelFormat"));
            }
            SetPixelFormat(hdc, pf, &pfd).map_err(|_| init_err("SetPixelFormat"))?;
            let legacy = wglCreateContext(hdc).map_err(|_| init_err("wglCreateContext"))?;
            let made = wglMakeCurrent(hdc, legacy);
            let create = wglGetProcAddress(s!("wglCreateContextAttribsARB"));
            let _ = wglMakeCurrent(HDC::default(), HGLRC::default());
            let _ = wglDeleteContext(legacy);
            made.map_err(|_| init_err("wglMakeCurrent"))?;
            let create = create.ok_or_else(|| Error::Init("the driver has no WGL_ARB_create_context".into()))?;
            let create: CreateContextAttribs = std::mem::transmute(create);

            let debug = std::env::var_os("VIRGL_GL_DEBUG").is_some();
            let mut wgl = Platform { hwnd, hdc, root: HGLRC::default(), create, version: (4, 6), debug };
            // The renderer relies on direct state access and clip control, hence 4.5.
            for version in [(4, 6), (4, 5)] {
                wgl.version = version;
                if let Some(ctx) = wgl.create_raw(HGLRC::default()) {
                    wgl.root = ctx;
                    break;
                }
            }
            let root = wgl.root;
            if root.is_invalid() {
                std::mem::forget(wgl);
                return Err(Error::Init("the GPU driver does not support OpenGL 4.5".into()));
            }
            wglMakeCurrent(hdc, root).map_err(|_| init_err("wglMakeCurrent"))?;
            let opengl32 = LoadLibraryA(s!("opengl32.dll")).map_err(|_| init_err("opengl32.dll"))?;
            gl::load_with(|name| load(opengl32, name));
            Ok(wgl)
        }
    }

    fn create_raw(&self, share: HGLRC) -> Option<HGLRC> {
        let attribs = [
            CONTEXT_MAJOR_VERSION,
            self.version.0,
            CONTEXT_MINOR_VERSION,
            self.version.1,
            CONTEXT_PROFILE_MASK,
            CONTEXT_CORE_PROFILE_BIT,
            CONTEXT_FLAGS,
            // Robust access makes the driver bounds-check what guest shaders and vertex fetches read.
            CONTEXT_ROBUST_ACCESS_BIT | if self.debug { CONTEXT_DEBUG_BIT } else { 0 },
            0,
        ];
        // SAFETY: the attribute list is zero-terminated and `hdc` is live.
        let ctx = unsafe { (self.create)(self.hdc, share, attribs.as_ptr()) };
        (!ctx.is_invalid()).then_some(ctx)
    }

    pub fn create_context(&self) -> Option<Context> {
        self.create_raw(self.root).map(Context)
    }

    pub fn make_current(&self, ctx: &Context) -> bool {
        // SAFETY: both handles are live.
        unsafe { wglMakeCurrent(self.hdc, ctx.0).is_ok() }
    }

    pub fn make_root_current(&self) -> bool {
        // SAFETY: both handles are live.
        unsafe { wglMakeCurrent(self.hdc, self.root).is_ok() }
    }

    /// The caller must have made another context current.
    pub fn delete_context(&self, ctx: Context) {
        // SAFETY: `ctx` is owned and not used again.
        unsafe {
            let _ = wglDeleteContext(ctx.0);
        }
    }

    pub fn debug(&self) -> bool {
        self.debug
    }
}

impl Drop for Platform {
    fn drop(&mut self) {
        // SAFETY: owned handles, released once.
        unsafe {
            let _ = wglMakeCurrent(HDC::default(), HGLRC::default());
            let _ = wglDeleteContext(self.root);
            ReleaseDC(Some(self.hwnd), self.hdc);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn load(opengl32: HMODULE, name: &str) -> *const c_void {
    let Ok(cname) = CString::new(name) else { return std::ptr::null() };
    let pname = PCSTR(cname.as_ptr().cast());
    // SAFETY: a context is current; the name is NUL-terminated.
    let p = unsafe { wglGetProcAddress(pname).or_else(|| GetProcAddress(opengl32, pname)) };
    match p.map(|f| f as usize) {
        // wglGetProcAddress may return small sentinels instead of null, and null for GL 1.1 functions.
        // SAFETY: as above.
        Some(1..=3) | Some(usize::MAX) => unsafe {
            GetProcAddress(opengl32, pname).map_or(std::ptr::null(), |f| f as *const c_void)
        },
        Some(p) => p as *const c_void,
        None => std::ptr::null(),
    }
}
