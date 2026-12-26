use std::io;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub struct Process(Mutex<Child>);

impl Process {
    /// The exit code, or `None` if it still runs after `timeout`.
    pub fn wait(&self, timeout: Duration) -> Option<u32> {
        let until = Instant::now() + timeout;
        loop {
            if let Ok(Some(status)) = self.0.lock().unwrap().try_wait() {
                return Some(status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(0)) as u32);
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            std::thread::sleep(left.min(Duration::from_millis(5)));
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let child = self.0.get_mut().unwrap();
        if matches!(child.try_wait(), Ok(None)) {
            // One that ends without anybody waiting for it stays in the list of processes.
            let pid = child.id() as libc::pid_t;
            let _ = std::thread::Builder::new().name("reaper".into()).spawn(move || {
                // SAFETY: plain system call. The number stays with the child until this very wait.
                unsafe { libc::waitpid(pid, std::ptr::null_mut(), 0) }
            });
        }
    }
}

/// Starts `exe` without a terminal and apart from this process. It gets none of the open files of this one: a VM must not
/// keep files or pipes of the window that started it open.
pub fn detached(exe: &Path, args: &[&str]) -> io::Result<Process> {
    let mut command = Command::new(exe);
    command.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    // SAFETY: only system calls that are allowed between `fork` and `exec`.
    unsafe {
        command.pre_exec(|| {
            // Closing the terminal must not end it either.
            libc::setsid();
            Ok(())
        });
    }
    Ok(Process(Mutex::new(command.spawn()?)))
}
