//! Emulated devices of the SharpnessVM machine (see `docs/platform.md`).

pub mod ahci;
pub mod bochs;
pub mod bus;
pub mod cmos;
pub mod control;
pub mod debug;
pub mod display;
pub mod edid;
pub mod fw_cfg;
pub mod i8042;
pub mod ioapic;
pub mod irq;
pub mod mem;
pub mod nvram;
pub mod pci;
pub mod pit;
pub mod pm;
pub mod serial;
pub mod usb_keyboard;
pub mod usb_sound;
pub mod virtio;
pub mod xhci;

pub use bus::{Bus, Device};
pub use control::{StopReason, VmControl};
