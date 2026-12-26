//! Starts programs that live on their own.

use i18n::{app::tr, trf};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[cfg_attr(windows, path = "launch_windows.rs")]
#[cfg_attr(not(windows), path = "launch_linux.rs")]
mod os;

pub use os::{Process, detached};

pub const ENGINE: &str = "sharpnessvm-engine";
pub const APP: &str = "sharpnessvm-gui";
pub const MCP: &str = "sharpnessvm-mcp";
/// Runs inside the VMs of the lab (`crates/guest-helper`), which have Windows whatever this PC has.
pub const HELPER: &str = if cfg!(windows) { "sharpnessvm-helper" } else { "sharpnessvm-helper.exe" };

/// A program of ours, next to the running one.
pub fn sibling(name: &str) -> io::Result<PathBuf> {
    let path = std::env::current_exe()?.with_file_name(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    if path.is_file() { Ok(path) } else { Err(io::Error::new(io::ErrorKind::NotFound, trf!("falta {}", path.display()))) }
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
