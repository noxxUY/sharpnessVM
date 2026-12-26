use std::io;
use std::path::Path;

/// There is no sandbox for Linux yet, and without one a VM of the lab does not start.
pub fn start(_: &Path, _: library::Vm) -> io::Result<bool> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "VMs of the lab need the sandbox of the engine, which only exists on Windows"))
}

pub fn log_what_is_missing() {}

/// The name under which other programs find memory that this one calls `name`.
pub fn public_name(name: &str) -> String {
    name.into()
}
