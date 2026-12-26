//! EGL core contexts without a window.

use crate::{Error, gl};
use khronos_egl as egl;
use std::ffi::c_void;

const PLATFORM_DEVICE: egl::Enum = 0x313F;
const PLATFORM_SURFACELESS: egl::Enum = 0x31DD;
const DEFAULT_DISPLAY: *mut c_void = std::ptr::null_mut();

type QueryDevices = unsafe extern "system" fn(egl::Int, *mut *mut c_void, *mut egl::Int) -> egl::Boolean;
type Api = egl::DynamicInstance<egl::EGL1_5>;

pub struct Platform {
    egl: Api,
    display: egl::Display,
    config: egl::Config,
    root: egl::Context,
    version: (i32, i32),
    debug: bool,
}

/// One GL context of the share group.
#[derive(Debug, PartialEq, Eq)]
pub struct Context(egl::Context);

fn init_err(what: &str, e: egl::Error) -> Error {
    Error::Init(format!("{what}: {e}"))
}

impl Platform {
    /// Leaves the root context current.
    pub fn new() -> Result<Self, Error> {
        // SAFETY: the system's EGL library, whose initializers are as safe to run as those of any other library.
        let egl = unsafe { Api::load_required() }.map_err(|e| Error::Init(format!("libEGL.so.1: {e}")))?;
        let mut why = Error::Init("no GPU driver offers EGL without a window".into());
        for display in displays(&egl) {
            match Self::with_display(&egl, display) {
                Ok((config, root, version, debug)) => {
                    gl::load_with(|name| egl.get_proc_address(name).map_or(std::ptr::null(), |f| f as *const c_void));
                    return Ok(Self { egl, display, config, root, version, debug });
                }
                Err(e) => {
                    log::debug!("EGL display skipped: {e}");
                    let _ = egl.terminate(display);
                    why = e;
                }
            }
        }
        Err(why)
    }

    fn with_display(egl: &Api, display: egl::Display) -> Result<(egl::Config, egl::Context, (i32, i32), bool), Error> {
        egl.initialize(display).map_err(|e| init_err("eglInitialize", e))?;
        // Nothing is drawn to a surface of EGL's.
        let wanted = [egl::SURFACE_TYPE, 0, egl::RENDERABLE_TYPE, egl::OPENGL_BIT, egl::NONE];
        let config = egl.choose_first_config(display, &wanted).map_err(|e| init_err("eglChooseConfig", e))?;
        let config = config.ok_or_else(|| Error::Init("the driver has no EGL configuration for OpenGL".into()))?;
        let debug = std::env::var_os("VIRGL_GL_DEBUG").is_some();
        // The renderer relies on direct state access and clip control, hence 4.5.
        let root = [(4, 6), (4, 5)].into_iter().find_map(|v| Some((create(egl, display, config, None, v, debug)?, v)));
        let (root, version) = root.ok_or_else(|| Error::Init("the GPU driver does not support OpenGL 4.5".into()))?;
        egl.make_current(display, None, None, Some(root)).map_err(|e| init_err("eglMakeCurrent", e))?;
        Ok((config, root, version, debug))
    }

    pub fn create_context(&self) -> Option<Context> {
        create(&self.egl, self.display, self.config, Some(self.root), self.version, self.debug).map(Context)
    }

    pub fn make_current(&self, ctx: &Context) -> bool {
        self.egl.make_current(self.display, None, None, Some(ctx.0)).is_ok()
    }

    pub fn make_root_current(&self) -> bool {
        self.egl.make_current(self.display, None, None, Some(self.root)).is_ok()
    }

    /// The caller must have made another context current.
    pub fn delete_context(&self, ctx: Context) {
        let _ = self.egl.destroy_context(self.display, ctx.0);
    }

    pub fn debug(&self) -> bool {
        self.debug
    }
}

impl Drop for Platform {
    fn drop(&mut self) {
        let _ = self.egl.make_current(self.display, None, None, None);
        // The display itself is one for the whole process and may have other users.
        let _ = self.egl.destroy_context(self.display, self.root);
    }
}

/// Mesa's display without a window system, then one per GPU, which is what NVIDIA's driver has.
fn displays(egl: &Api) -> Vec<egl::Display> {
    let extensions = egl.query_string(None, egl::EXTENSIONS).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let has = |name: &str| extensions.split(' ').any(|e| e == name);
    let mut found = Vec::new();
    // SAFETY: each platform gets the native display its extension asks for.
    let mut add = |platform, native| found.extend(unsafe { egl.get_platform_display(platform, native, &[egl::ATTRIB_NONE]) });
    if has("EGL_MESA_platform_surfaceless") {
        add(PLATFORM_SURFACELESS, DEFAULT_DISPLAY);
    }
    if let Some(query) = egl.get_proc_address("eglQueryDevicesEXT").filter(|_| has("EGL_EXT_platform_device")) {
        let (mut devices, mut count) = ([std::ptr::null_mut(); 16], 0);
        // SAFETY: the function's documented signature; it writes no more than the count given.
        unsafe {
            let query: QueryDevices = std::mem::transmute(query);
            query(devices.len() as egl::Int, devices.as_mut_ptr(), &mut count);
        }
        for device in &devices[..usize::try_from(count).unwrap_or(0).min(devices.len())] {
            add(PLATFORM_DEVICE, *device);
        }
    }
    found
}

fn create(egl: &Api, display: egl::Display, config: egl::Config, share: Option<egl::Context>, version: (i32, i32), debug: bool) -> Option<egl::Context> {
    // It is a setting of the thread, and OpenGL ES is what it starts with.
    egl.bind_api(egl::OPENGL_API).ok()?;
    let attribs = [
        egl::CONTEXT_MAJOR_VERSION,
        version.0,
        egl::CONTEXT_MINOR_VERSION,
        version.1,
        egl::CONTEXT_OPENGL_PROFILE_MASK,
        egl::CONTEXT_OPENGL_CORE_PROFILE_BIT,
        // Robust access makes the driver bounds-check what guest shaders and vertex fetches read.
        egl::CONTEXT_OPENGL_ROBUST_ACCESS,
        egl::TRUE as egl::Int,
        egl::CONTEXT_OPENGL_DEBUG,
        debug.into(),
        egl::NONE,
    ];
    egl.create_context(display, config, share, &attribs).ok()
}
