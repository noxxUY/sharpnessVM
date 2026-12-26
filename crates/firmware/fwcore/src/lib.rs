#![cfg_attr(not(any(test, feature = "std")), no_std)]
//! Pure-logic parts of the firmware (host-testable with `cargo host-test`).
extern crate alloc;
#[cfg(any(test, feature = "std"))]
extern crate std;

pub mod memmap;
pub mod menukeys;
pub mod block;
pub mod platform;
pub mod bootcfg;
pub mod canvas;
pub mod crc32;
pub mod efikeys;
pub mod eltorito;
pub mod fat;
pub mod font;
pub mod gpt;
pub mod identity;
#[cfg(any(test, feature = "std"))]
pub mod mkdisk;
pub mod password;
pub mod pe;
pub mod secureboot;
pub mod settings;
pub mod setup;
pub mod smbios;
pub mod smbios_pc;
pub mod vars;
