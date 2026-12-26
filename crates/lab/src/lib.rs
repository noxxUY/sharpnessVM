//! The host side of the malware analysis lab: talks to the helper inside the VM, gathers what it and the outside sources saw,
//! and turns it into findings and a report. See `docs/lab.md`.
//!
//! Everything that comes from the guest is hostile: it is bounded when it arrives and its text is escaped, because people and
//! AI agents read it.

pub mod analysis;
pub mod boot;
pub mod client;
pub mod examine;
pub mod report;
pub mod rules;
pub mod text;

pub use analysis::{Analysis, Event, Kind, Scope, Source};
pub use client::{Channel, Client, Error};
pub use examine::{Job, examine};
pub use guest_helper::proto;
