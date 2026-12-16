//! Emulated devices of the SharpnessVM machine (see `docs/platform.md`).

pub mod bus;
pub mod cmos;
pub mod control;
pub mod debug;
pub mod fw_cfg;
pub mod pm;
pub mod serial;

pub use bus::{Bus, Device};
pub use control::{StopReason, VmControl};
