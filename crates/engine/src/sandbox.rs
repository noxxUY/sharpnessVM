//! The engine of a lab VM runs locked in, see "Rights of the engine" in `docs/security.md`. It cannot open anything of this PC, so the launcher
//! opens the disks and the rest for it and hands them down.

use std::fs::File;

use crate::machine::{DiskFiles, Firmware};

/// What the launcher opened for the engine of a lab VM.
pub struct Handed {
    pub(crate) firmware: Firmware,
    /// Instead of the first ones, which may ask for the setup utility. That is for once.
    pub(crate) settings_after_reset: Option<String>,
    /// Of each connected disk, in order.
    pub(crate) disks: Vec<DiskFiles>,
    /// Where the network is written, if it has one.
    pub(crate) events: Option<File>,
}

#[cfg_attr(windows, path = "sandbox_windows.rs")]
#[cfg_attr(not(windows), path = "sandbox_linux.rs")]
mod os;

#[cfg(windows)]
pub use os::{RUN_LAB, check, run_lab};
pub use os::{log_what_is_missing, public_name, start};
