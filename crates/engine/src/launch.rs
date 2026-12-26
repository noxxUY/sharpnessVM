//! Starts programs that live on their own.

use i18n::{app::tr, trf};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[cfg_attr(windows, path = "launch_windows.rs")]
#[cfg_attr(not(windows), path = "launch_linux.rs")]
mod os;

pub use os::{Process, detached};
#[cfg(windows)]
pub use os::{Lab, Rights, confined};

/// Exit code of `sharpnessvm-engine start` when Windows did not let the engine start as it has to.
pub const NOT_STARTED: u32 = 3;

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

/// Starts the engine of the VM in `dir`, and the tray icon, and returns once it can be reached; false if it ended before that.
///
/// The app does not call this itself but runs `sharpnessvm-engine start`, which calls it and ends. So the engine has no
/// living parent, and whoever kills the app or an agent "with its children" does not cut the power of the VMs.
pub fn engine(dir: &Path) -> io::Result<bool> {
    let exe = std::env::current_exe()?;
    let dir = &std::path::absolute(dir)?;
    let started = match lab_vm(dir) {
        _ if crate::is_running(dir) => true,
        // Never without its sandbox.
        Some(vm) => crate::sandbox::start(&exe, vm)?,
        None => ordinary(&exe, dir)?,
    };
    // Here and not in the engine, which may not start programs. There is only one tray: a second one leaves by itself.
    if started && std::env::var_os("SHARPNESSVM_NO_TRAY").is_none() {
        let _ = detached(&exe, &["tray"]);
    }
    Ok(started)
}

fn ordinary(exe: &Path, dir: &Path) -> io::Result<bool> {
    let text = dir.to_string_lossy();
    let args = ["run", &text];
    #[cfg(windows)]
    // The engine writes in its log what it did not get.
    let process = confined(exe, &args, Rights::Vm).or_else(|_| detached(exe, &args))?;
    #[cfg(not(windows))]
    let process = detached(exe, &args)?;
    let until = Instant::now() + Duration::from_secs(20);
    while !crate::is_running(dir) {
        if process.wait(Duration::from_millis(5)).is_some() || Instant::now() > until {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The VM in `dir` if it is one of the lab. The engine of an ordinary one looks at the file again, and refuses to run these.
fn lab_vm(dir: &Path) -> Option<library::Vm> {
    let vm = library::Library::new(dir.parent()?).load(&dir.file_name()?.to_string_lossy()).ok()?;
    vm.config.lab.is_some().then_some(vm)
}
