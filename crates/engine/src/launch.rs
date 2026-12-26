//! Starts programs that live on their own.

use i18n::{app::tr, trf};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{
    CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CreateProcessW, DETACHED_PROCESS, GetExitCodeProcess, PROCESS_INFORMATION, STARTUPINFOW, WaitForSingleObject,
};
use windows::core::{HSTRING, PCWSTR, PWSTR};

pub const ENGINE: &str = "sharpnessvm-engine.exe";
pub const APP: &str = "sharpnessvm-gui.exe";
/// Runs inside the VMs of the lab (`crates/guest-helper`).
pub const HELPER: &str = "sharpnessvm-helper.exe";

pub struct Process(HANDLE);

// A process handle works from any thread.
unsafe impl Send for Process {}

impl Process {
    /// The exit code, or `None` if it still runs after `timeout`.
    pub fn wait(&self, timeout: Duration) -> Option<u32> {
        let mut code = 0;
        unsafe {
            if WaitForSingleObject(self.0, timeout.as_millis() as u32) != WAIT_OBJECT_0 {
                return None;
            }
            GetExitCodeProcess(self.0, &mut code).ok()?;
        }
        Some(code)
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// A program of ours, next to the running one.
pub fn sibling(name: &str) -> io::Result<PathBuf> {
    let path = std::env::current_exe()?.with_file_name(name);
    if path.is_file() { Ok(path) } else { Err(io::Error::new(io::ErrorKind::NotFound, trf!("falta {}", path.display()))) }
}

/// Quotes one argument the way Windows programs take them apart.
fn quote(arg: &str) -> String {
    let mut out = String::from('"');
    let mut slashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => slashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', slashes + 1));
                slashes = 0;
            }
            _ => slashes = 0,
        }
        out.push(c);
    }
    out.extend(std::iter::repeat_n('\\', slashes));
    out.push('"');
    out
}

/// Starts `exe` without a console and apart from this process. Unlike `std::process::Command` it hands down no
/// handles: a VM must not keep files or pipes of the window that started it open.
pub fn detached(exe: &Path, args: &[&str]) -> io::Result<Process> {
    let line = std::iter::once(exe.to_string_lossy().as_ref()).chain(args.iter().copied()).map(quote).collect::<Vec<_>>().join(" ");
    let app = HSTRING::from(exe);
    let start = |flags| {
        let mut line: Vec<u16> = line.encode_utf16().chain([0]).collect();
        let startup = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
        let mut info = PROCESS_INFORMATION::default();
        unsafe { CreateProcessW(&app, Some(PWSTR(line.as_mut_ptr())), None, None, false, flags, None, PCWSTR::null(), &startup, &mut info) }?;
        let _ = unsafe { CloseHandle(info.hThread) };
        Ok(Process(info.hProcess))
    };
    let flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
    // Some launchers kill their whole job when they end; not every job lets go.
    start(flags | CREATE_BREAKAWAY_FROM_JOB).or_else(|_: windows::core::Error| start(flags)).map_err(Into::into)
}

/// Starts the engine of the VM in `dir` and returns once it can be reached; false if it ended before that.
///
/// The app does not call this itself but runs `sharpnessvm-engine start`, which calls it and ends. So the engine has no
/// living parent, and whoever kills the app or an agent "with its children" does not cut the power of the VMs.
pub fn engine(dir: &Path) -> io::Result<bool> {
    let process = detached(&std::env::current_exe()?, &["run", &dir.to_string_lossy()])?;
    let until = Instant::now() + Duration::from_secs(20);
    while !crate::is_running(dir) {
        if process.wait(Duration::from_millis(5)).is_some() || Instant::now() > until {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::quote;

    #[test]
    fn arguments_survive_quoting() {
        assert_eq!(quote(r"C:\Mis VMs\a"), r#""C:\Mis VMs\a""#);
        assert_eq!(quote(r"C:\dir\"), r#""C:\dir\\""#);
        assert_eq!(quote(r#"a\"b"#), r#""a\\\"b""#);
    }
}
