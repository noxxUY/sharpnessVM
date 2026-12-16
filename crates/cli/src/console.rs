//! Attaches the host terminal to the guest's serial port.
//!
//! In raw mode every key (arrows, Ctrl+C...) goes to the guest as VT sequences.
//! Press Ctrl+A then X to stop the VM (like QEMU), Ctrl+A then P to pause/resume it.

use std::io::Read;
use std::sync::{Arc, Mutex};

use devices::serial::SerialInput;
use devices::{StopReason, VmControl};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Console::*;

/// Restores the console mode on drop.
pub struct RawConsole {
    input: Option<(HANDLE, CONSOLE_MODE)>,
    output: Option<(HANDLE, CONSOLE_MODE)>,
}

impl RawConsole {
    pub fn enable() -> Self {
        unsafe {
            let mut me = Self { input: None, output: None };
            if let Ok(h) = GetStdHandle(STD_INPUT_HANDLE) {
                let mut mode = CONSOLE_MODE::default();
                if GetConsoleMode(h, &mut mode).is_ok() {
                    let raw = (mode & !(ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT))
                        | ENABLE_VIRTUAL_TERMINAL_INPUT;
                    if SetConsoleMode(h, raw).is_ok() {
                        me.input = Some((h, mode));
                    }
                }
            }
            if let Ok(h) = GetStdHandle(STD_OUTPUT_HANDLE) {
                let mut mode = CONSOLE_MODE::default();
                if GetConsoleMode(h, &mut mode).is_ok()
                    && SetConsoleMode(h, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING | DISABLE_NEWLINE_AUTO_RETURN).is_ok()
                {
                    me.output = Some((h, mode));
                }
            }
            me
        }
    }

    pub fn is_raw(&self) -> bool {
        self.input.is_some()
    }
}

impl Drop for RawConsole {
    fn drop(&mut self) {
        unsafe {
            if let Some((h, m)) = self.input {
                let _ = SetConsoleMode(h, m);
            }
            if let Some((h, m)) = self.output {
                let _ = SetConsoleMode(h, m);
            }
        }
    }
}

/// Where keystrokes go; re-pointed at each new machine after a guest reset.
#[derive(Clone, Default)]
pub struct InputTarget(Arc<Mutex<Option<(SerialInput, Arc<VmControl>)>>>);

impl InputTarget {
    pub fn attach(&self, input: SerialInput, control: Arc<VmControl>) {
        *self.0.lock().unwrap() = Some((input, control));
    }
}

/// Forwards stdin to the guest until EOF. Handles the Ctrl+A escape when `raw`.
pub fn spawn_input_thread(raw: bool) -> InputTarget {
    let target = InputTarget::default();
    let t = target.clone();
    std::thread::Builder::new()
        .name("stdin".into())
        .spawn(move || {
            let mut buf = [0u8; 256];
            let mut stdin = std::io::stdin();
            let mut escape = false;
            while let Ok(n) = stdin.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let mut out = Vec::with_capacity(n);
                for &b in &buf[..n] {
                    if raw && escape {
                        escape = false;
                        match b {
                            b'x' | b'X' => {
                                if let Some((_, control)) = t.0.lock().unwrap().as_ref() {
                                    control.request_stop(StopReason::HostRequest);
                                }
                                return;
                            }
                            b'p' | b'P' => {
                                if let Some((_, control)) = t.0.lock().unwrap().as_ref() {
                                    if control.is_paused() {
                                        control.resume();
                                        eprint!("\r\n[sharpnessvm] resumed\r\n");
                                    } else if control.pause(std::time::Duration::from_secs(5)) {
                                        eprint!("\r\n[sharpnessvm] paused (Ctrl+A P resumes)\r\n");
                                    } else {
                                        control.resume();
                                        eprint!("\r\n[sharpnessvm] could not pause\r\n");
                                    }
                                }
                            }
                            0x01 => out.push(0x01),
                            _ => {}
                        }
                    } else if raw && b == 0x01 {
                        escape = true;
                    } else if raw && b == b'\n' {
                        out.push(b'\r');
                    } else {
                        out.push(b);
                    }
                }
                if let Some((input, _)) = t.0.lock().unwrap().as_ref() {
                    input.push(&out);
                }
            }
        })
        .expect("spawn stdin thread");
    target
}
