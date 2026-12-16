//! Virtio network device and user-mode networking backend.

pub mod usernet;
pub mod virtio_net;

pub use usernet::{NetHandle, UserNet, UserNetConfig, attach};
pub use virtio_net::{FrameBackend, VirtioNet};
