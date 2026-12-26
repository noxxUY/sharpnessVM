//! Virtio network device and user-mode (slirp-style) NAT backend.

pub mod dhcp;
pub mod e1000e;
pub mod frames;
pub mod host;
pub mod inspect;
pub mod record;
mod sim;
pub mod usernet;
pub mod virtio_net;

pub use e1000e::E1000e;
pub use record::{EventReader, NetEvent, PcapOptions, RecordOptions, Recorder};
pub use usernet::{HostFwd, NetHandle, UserNet, UserNetConfig, attach, attach_e1000e};
pub use virtio_net::{FrameBackend, VirtioNet};
