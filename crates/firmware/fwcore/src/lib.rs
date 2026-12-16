#![cfg_attr(not(test), no_std)]
//! Pure-logic parts of the firmware (host-testable with `cargo host-test`).
extern crate alloc;

pub mod memmap;
pub mod block;
pub mod platform;
