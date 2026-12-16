//! Virtio network device and user-mode (slirp-style) NAT backend.

pub mod dhcp;
pub mod frames;
pub mod host;
pub mod usernet;
pub mod virtio_net;

pub use usernet::{HostFwd, NetHandle, UserNet, UserNetConfig, attach};
pub use virtio_net::{FrameBackend, VirtioNet};
