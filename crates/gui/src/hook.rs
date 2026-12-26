//! Keyboard capture, the Win32 half: a `WH_KEYBOARD_LL` hook that gives the guest the keys Windows
//! would keep for itself (Alt+Tab, the Windows keys, Ctrl+Esc...). The decisions live in `hostkeys.rs`.
//!
//! The hook runs on its own thread with its own message loop, so a busy UI thread cannot make Windows
//! time the hook out (Windows silently removes hooks that answer too slowly). The hook is removed when
//! [`KeyboardHook`] is dropped, and by [`emergency_unhook`] from the panic hook; if the process dies
//! Windows removes it by itself.
//!
//! A key is only swallowed while a window of this process is in the foreground; otherwise the capture
//! reports itself lost and every event passes through untouched.

use i18n::app::tr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use anyhow::{Context, Result, anyhow};

use crate::hostkeys::{Capture, Out, RawKey, Verdict};

/// Sends one key to the guest: `(set 1 make code, E0 prefix, pressed)`.
pub type SendKey = Arc<dyn Fn(u8, bool, bool) + Send + Sync>;

/// State shared between the hook thread, the hook procedure and the owner.
pub struct Shared {
    logic: Mutex<Capture>,
    send: SendKey,
    /// The host key was pressed and released alone.
    release_requested: AtomicBool,
    /// A key arrived while no window of this process was in the foreground.
    lost: AtomicBool,
    is_foreground: fn() -> bool,
}

impl Shared {
    fn new(send: SendKey, is_foreground: fn() -> bool) -> Arc<Self> {
        Arc::new(Self {
            logic: Mutex::new(Capture::new()),
            send,
            release_requested: AtomicBool::new(false),
            lost: AtomicBool::new(false),
            is_foreground,
        })
    }

    fn apply(&self, out: &[Out]) {
        for o in out {
            match *o {
                Out::Send { code, extended, down } => (self.send)(code, extended, down),
                Out::ReleaseCapture => self.release_requested.store(true, Ordering::SeqCst),
            }
        }
    }

    /// One key event from the hook procedure.
    fn on_key(&self, k: RawKey) -> Verdict {
        let mut out = Vec::new();
        let verdict = if (self.is_foreground)() {
            self.logic.lock().unwrap().event(k, &mut out)
        } else {
            // Focus moved to another program: stop swallowing and let go of what the guest holds.
            self.lost.store(true, Ordering::SeqCst);
            self.logic.lock().unwrap().release_all(&mut out);
            Verdict::Pass
        };
        self.apply(&out);
        verdict
    }

    fn release_all(&self) {
        let mut out = Vec::new();
        self.logic.lock().unwrap().release_all(&mut out);
        self.apply(&out);
    }
}

/// The single active hook's state, read by the hook procedure.
static ACTIVE: Mutex<Option<Arc<Shared>>> = Mutex::new(None);
/// Thread id of the hook thread (0 = none), for [`emergency_unhook`].
static HOOK_THREAD: AtomicU32 = AtomicU32::new(0);

pub struct KeyboardHook {
    shared: Arc<Shared>,
    thread_id: u32,
    join: Option<JoinHandle<()>>,
}

impl KeyboardHook {
    /// Installs the hook. Fails if one is already active in this process or Windows refuses.
    pub fn install(send: SendKey) -> Result<Self> {
        Self::install_with(send, foreground_is_ours)
    }

    fn install_with(send: SendKey, is_foreground: fn() -> bool) -> Result<Self> {
        let shared = Shared::new(send, is_foreground);
        {
            let mut active = ACTIVE.lock().unwrap();
            if active.is_some() {
                return Err(anyhow!(tr("el gancho del teclado ya está instalado")));
            }
            *active = Some(shared.clone());
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new().name("keyboard-hook".into()).spawn(move || win::hook_thread(tx));
        let join = thread.context(tr("no se pudo crear el hilo del gancho")).inspect_err(|_| *ACTIVE.lock().unwrap() = None)?;
        match rx.recv() {
            Ok(Ok(thread_id)) => {
                HOOK_THREAD.store(thread_id, Ordering::SeqCst);
                Ok(Self { shared, thread_id, join: Some(join) })
            }
            Ok(Err(e)) => {
                *ACTIVE.lock().unwrap() = None;
                let _ = join.join();
                Err(anyhow!(e))
            }
            Err(_) => {
                *ACTIVE.lock().unwrap() = None;
                Err(anyhow!(tr("el hilo del gancho terminó sin avisar")))
            }
        }
    }

    /// Test double: registers the state the hook procedure reads, without installing a real hook,
    /// so tests that feed synthetic events cannot swallow the developer's real keystrokes.
    #[cfg(test)]
    fn detached(send: SendKey, is_foreground: fn() -> bool) -> Self {
        let shared = Shared::new(send, is_foreground);
        *ACTIVE.lock().unwrap() = Some(shared.clone());
        Self { shared, thread_id: 0, join: None }
    }

    /// True once if the host key was pressed and released alone.
    pub fn take_release_request(&self) -> bool {
        self.shared.release_requested.swap(false, Ordering::SeqCst)
    }

    /// True if a key showed up while another program was in the foreground.
    pub fn lost(&self) -> bool {
        self.shared.lost.load(Ordering::SeqCst)
    }
}

impl Drop for KeyboardHook {
    fn drop(&mut self) {
        win::post_quit(self.thread_id);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
        HOOK_THREAD.store(0, Ordering::SeqCst);
        *ACTIVE.lock().unwrap() = None;
        // The guest must not keep keys the user can no longer release.
        self.shared.release_all();
    }
}

/// True while a screen of this program has the keyboard.
pub fn busy() -> bool {
    ACTIVE.lock().unwrap().is_some()
}

/// Asks the hook thread (if any) to remove the hook. Safe to call from a panic hook.
pub fn emergency_unhook() {
    let id = HOOK_THREAD.swap(0, Ordering::SeqCst);
    if id != 0 {
        win::post_quit(id);
    }
}

/// True if the window in the foreground belongs to this process.
pub fn foreground_is_ours() -> bool {
    win::foreground_pid() == Some(std::process::id())
}

mod win {
    use i18n::{app::tr, trf};
    use std::sync::mpsc::Sender;

    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, GetForegroundWindow, GetMessageW, GetWindowThreadProcessId, HC_ACTION, KBDLLHOOKSTRUCT, MSG,
        PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_QUIT,
    };

    use super::{ACTIVE, RawKey, Verdict};

    pub fn foreground_pid() -> Option<u32> {
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        (pid != 0).then_some(pid)
    }

    pub fn post_quit(thread_id: u32) {
        let _ = unsafe { PostThreadMessageW(thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
    }

    unsafe extern "system" fn proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code == HC_ACTION as i32 && lparam.0 != 0 {
            // Clone the Arc out so the lock is not held while the guest is being fed.
            let shared = ACTIVE.lock().ok().and_then(|g| g.clone());
            if let Some(shared) = shared {
                let k = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
                let raw = RawKey { vk: k.vkCode, scan: k.scanCode, flags: k.flags.0 };
                if shared.on_key(raw) == Verdict::Swallow {
                    return LRESULT(1);
                }
            }
        }
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }

    /// Body of the hook thread: install, report, pump messages until `WM_QUIT`, uninstall.
    pub fn hook_thread(ready: Sender<Result<u32, String>>) {
        let hook = match unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(proc), None, 0) } {
            Ok(h) => h,
            Err(e) => {
                let _ = ready.send(Err(trf!("SetWindowsHookEx falló: {}", e)));
                return;
            }
        };
        let _ = ready.send(Ok(unsafe { GetCurrentThreadId() }));
        let mut msg = MSG::default();
        // GetMessage returns 0 on WM_QUIT and -1 on error; both end the loop.
        while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {}
        let _ = unsafe { UnhookWindowsHookEx(hook) };
    }

    /// Calls the hook procedure directly with a synthetic event (tests).
    #[cfg(test)]
    pub fn call_proc(vk: u32, scan: u32, flags: u32) -> bool {
        use windows::Win32::UI::WindowsAndMessaging::{KBDLLHOOKSTRUCT_FLAGS, WM_KEYDOWN};
        let k = KBDLLHOOKSTRUCT { vkCode: vk, scanCode: scan, flags: KBDLLHOOKSTRUCT_FLAGS(flags), time: 0, dwExtraInfo: 0 };
        let r = unsafe { proc(HC_ACTION as i32, WPARAM(WM_KEYDOWN as usize), LPARAM(&k as *const _ as isize)) };
        r.0 == 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The hook state is process-wide: run these tests one at a time.
    static SERIAL: Mutex<()> = Mutex::new(());

    type Log = Arc<Mutex<Vec<(u8, bool, bool)>>>;

    fn recorder() -> (SendKey, Log) {
        let log: Log = Arc::default();
        let l = log.clone();
        (Arc::new(move |c, e, d| l.lock().unwrap().push((c, e, d))), log)
    }

    #[test]
    fn installs_and_removes_a_real_hook_without_leaving_it_behind() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let (send, _) = recorder();
        // `|| false`: the real hook passes every real keystroke through while the test runs.
        let hook = KeyboardHook::install_with(send, || false).expect("SetWindowsHookEx(WH_KEYBOARD_LL)");
        assert_ne!(HOOK_THREAD.load(Ordering::SeqCst), 0);
        // A second hook is refused while the first lives.
        let (send2, _) = recorder();
        assert!(KeyboardHook::install_with(send2, || false).is_err());
        drop(hook);
        assert_eq!(HOOK_THREAD.load(Ordering::SeqCst), 0);
        assert!(ACTIVE.lock().unwrap().is_none());
        // And it can be installed again afterwards.
        let (send3, _) = recorder();
        drop(KeyboardHook::install_with(send3, || false).unwrap());
    }

    #[test]
    fn the_hook_procedure_swallows_and_forwards_when_the_window_is_foreground() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let (send, log) = recorder();
        let hook = KeyboardHook::detached(send, || true);
        // Alt down, Tab down: both swallowed (returns 1) and sent with their hardware scancodes.
        assert!(win::call_proc(0xA4, 0x38, 0x20));
        assert!(win::call_proc(0x09, 0x0F, 0x20));
        assert_eq!(*log.lock().unwrap(), [(0x38, false, true), (0x0F, false, true)]);
        // Right Ctrl alone: swallowed, never sent, requests the release.
        assert!(win::call_proc(VK_RCTRL, 0x1D, 0x01));
        assert!(win::call_proc(VK_RCTRL, 0x1D, 0x01 | 0x80));
        assert!(hook.take_release_request());
        assert!(!hook.take_release_request());
        assert_eq!(log.lock().unwrap().len(), 2);
        // Dropping the hook releases what the guest still holds (Alt, Tab).
        drop(hook);
        let l = log.lock().unwrap();
        assert!(l.contains(&(0x38, false, false)) && l.contains(&(0x0F, false, false)), "{l:?}");
    }

    const VK_RCTRL: u32 = crate::hostkeys::VK_RCONTROL;

    #[test]
    fn nothing_is_swallowed_when_another_program_is_in_the_foreground() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let (send, log) = recorder();
        let hook = KeyboardHook::detached(send, || false);
        assert!(!win::call_proc(0x09, 0x0F, 0x20), "Windows keeps the key");
        assert!(hook.lost());
        assert!(log.lock().unwrap().is_empty());
    }

    #[test]
    fn foreground_check_runs() {
        // In a test run no window of this process is in the foreground; it must not crash.
        let _ = foreground_is_ours();
    }
}
