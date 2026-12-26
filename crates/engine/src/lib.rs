//! Every running VM lives in a process of its own, `sharpnessvm-engine run <VM directory>`, so it outlives the
//! window and a crash takes down one VM only. Programs that show or drive a VM (the app, the tray icon) are
//! clients: they talk to it over a [`pipe`] and see its screen through shared memory.

pub mod agent;
pub mod app;
pub mod client;
pub mod host;
pub mod keys;
pub mod launch;
mod machine;
pub mod netlog;
pub mod pipe;
mod proto;
pub mod sandbox;
pub mod server;
pub mod tray;

use std::path::Path;

const VM_PREFIX: &str = "sharpnessvm-vm-";

/// FNV-1a: the same for every program, unlike the standard library's hashers.
fn stable_hash(path: &Path) -> u64 {
    let full = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = full.to_string_lossy();
    // One directory has many names there.
    let text = if cfg!(windows) { text.to_lowercase() } else { text.into_owned() };
    text.bytes().fold(0xCBF2_9CE4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01B3))
}

/// The pipe of the VM in `dir`: one per VM, which also keeps it from running twice.
fn vm_pipe(dir: &Path) -> String {
    format!("{VM_PREFIX}{:016x}", stable_hash(dir))
}

/// True if the VM in `dir` has an engine.
pub fn is_running(dir: &Path) -> bool {
    pipe::names().contains(&vm_pipe(dir))
}
