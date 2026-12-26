//! ALSA's `default` device, which PipeWire and PulseAudio also answer to. The library is loaded at run time, so the
//! program also starts on a PC without it.

use std::ffi::{CStr, c_char, c_int, c_long, c_uint, c_ulong, c_void};
use std::io::{Error, Result};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use super::{LINGER, Shared};

type Pcm = *mut c_void;

const PLAYBACK: c_int = 0;
const S16_LE: c_int = 2;
const INTERLEAVED: c_int = 3;
const STATE_PREPARED: c_int = 2;
/// What the device keeps ahead, in microseconds.
const BUFFER_US: c_uint = 60_000;

struct Alsa {
    open: unsafe extern "C" fn(*mut Pcm, *const c_char, c_int, c_int) -> c_int,
    set_params: unsafe extern "C" fn(Pcm, c_int, c_int, c_uint, c_uint, c_int, c_uint) -> c_int,
    writei: unsafe extern "C" fn(Pcm, *const c_void, c_ulong) -> c_long,
    recover: unsafe extern "C" fn(Pcm, c_int, c_int) -> c_int,
    state: unsafe extern "C" fn(Pcm) -> c_int,
    start: unsafe extern "C" fn(Pcm) -> c_int,
    close: unsafe extern "C" fn(Pcm) -> c_int,
}

/// Its messages on the console say nothing that the returned errors do not.
extern "C" fn quiet() {}

fn alsa() -> Result<&'static Alsa> {
    static LIB: OnceLock<Option<Alsa>> = OnceLock::new();
    LIB.get_or_init(|| unsafe {
        let lib = libc::dlopen(c"libasound.so.2".as_ptr(), libc::RTLD_NOW);
        if lib.is_null() {
            return None;
        }
        let find = |name: &CStr| Some(libc::dlsym(lib, name.as_ptr())).filter(|p| !p.is_null());
        if let Some(set_handler) = find(c"snd_lib_error_set_handler") {
            let set_handler: unsafe extern "C" fn(extern "C" fn()) -> c_int = std::mem::transmute(set_handler);
            set_handler(quiet);
        }
        // SAFETY: the types are the ones of alsa/pcm.h, whose ABI does not change within `.so.2`.
        Some(Alsa {
            open: std::mem::transmute(find(c"snd_pcm_open")?),
            set_params: std::mem::transmute(find(c"snd_pcm_set_params")?),
            writei: std::mem::transmute(find(c"snd_pcm_writei")?),
            recover: std::mem::transmute(find(c"snd_pcm_recover")?),
            state: std::mem::transmute(find(c"snd_pcm_state")?),
            start: std::mem::transmute(find(c"snd_pcm_start")?),
            close: std::mem::transmute(find(c"snd_pcm_close")?),
        })
    })
    .as_ref()
    .ok_or_else(|| Error::other("libasound.so.2 is not installed"))
}

fn check(code: c_int) -> Result<()> {
    if code < 0 { Err(Error::from_raw_os_error(-code)) } else { Ok(()) }
}

pub fn init_thread() -> Result<()> {
    alsa().map(|_| ())
}

pub struct Device {
    lib: &'static Alsa,
    pcm: Pcm,
}

impl Device {
    pub fn open(rate: u32) -> Result<Self> {
        let lib = alsa()?;
        let mut pcm = std::ptr::null_mut();
        check(unsafe { (lib.open)(&mut pcm, c"default".as_ptr(), PLAYBACK, 0) })?;
        let device = Self { lib, pcm };
        check(unsafe { (lib.set_params)(pcm, S16_LE, INTERLEAVED, 2, rate, 1, BUFFER_US) })?;
        Ok(device)
    }

    /// Plays until the guest has been silent for a while, changes the rate or ends.
    pub fn play(&self, shared: &Shared, rate: u32) -> Result<()> {
        let mut last_sound = Instant::now();
        let mut chunk: Vec<[i16; 2]> = Vec::new();
        while last_sound.elapsed() < LINGER {
            chunk.clear();
            {
                let q = shared.0.lock().unwrap();
                let (mut q, _) = shared
                    .1
                    .wait_timeout_while(q, Duration::from_millis(10), |q| !q.closed && q.rate == rate && q.samples.is_empty())
                    .unwrap();
                if q.closed || q.rate != rate {
                    break;
                }
                let n = q.samples.len().min(rate as usize / 100);
                chunk.extend(q.samples.drain(..n));
            }
            if chunk.is_empty() {
                // It starts by itself only with a full buffer: a short sound would stay in it.
                if unsafe { (self.lib.state)(self.pcm) } == STATE_PREPARED && last_sound.elapsed() < Duration::from_millis(200) {
                    unsafe { (self.lib.start)(self.pcm) };
                }
                continue;
            }
            last_sound = Instant::now();
            let mut left = &chunk[..];
            while !left.is_empty() {
                // Waits while the buffer is full, which sets the pace.
                let n = unsafe { (self.lib.writei)(self.pcm, left.as_ptr().cast(), left.len() as c_ulong) };
                if n < 0 {
                    check(unsafe { (self.lib.recover)(self.pcm, n as c_int, 1) })?;
                } else {
                    left = &left[n as usize..];
                }
            }
        }
        Ok(())
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        unsafe { (self.lib.close)(self.pcm) };
    }
}
