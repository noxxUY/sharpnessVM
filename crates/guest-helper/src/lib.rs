//! The program that runs inside the analysis VM, and the protocol it shares with the host (`crates/lab`).
//!
//! `proto`, `decode`, `tracker` and `outbox` do not touch Windows and are tested on their own. See `docs/lab.md`.

pub mod decode;
pub mod outbox;
pub mod proto;
pub mod tracker;

#[cfg(windows)]
mod etw;
#[cfg(windows)]
mod persist;
#[cfg(windows)]
pub mod port;
#[cfg(windows)]
mod registry;
#[cfg(windows)]
mod run;
#[cfg(windows)]
pub mod server;
