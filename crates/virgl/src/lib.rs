//! Host side of the virgl protocol: executes the guest's Gallium command stream on the host's OpenGL.
//! Behaviour follows virglrenderer (MIT); see docs/gpu.md for the contract.

use std::time::Duration;

/// A piece of guest RAM. Must stay valid until the resource it backs is detached or destroyed.
#[derive(Clone, Copy, Debug)]
pub struct IoVec {
    pub ptr: *mut u8,
    pub len: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResourceCreate {
    pub target: u32,
    pub format: u32,
    pub bind: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub array_size: u32,
    pub last_level: u32,
    pub nr_samples: u32,
    pub flags: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Box3 {
    pub x: u32,
    pub y: u32,
    pub z: u32,
    pub w: u32,
    pub h: u32,
    pub d: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Transfer {
    pub level: u32,
    pub stride: u32,
    pub layer_stride: u32,
    pub offset: u64,
    pub region: Box3,
}

/// A finished readback: tightly packed BGRX, row 0 = top.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Readback {
    pub res: u32,
    pub width: u32,
    pub height: u32,
    pub tag: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("OpenGL setup failed: {0}")]
    Init(String),
    #[error("unknown context {0}")]
    NoContext(u32),
    #[error("unknown resource {0}")]
    NoResource(u32),
    #[error("invalid argument: {0}")]
    Invalid(&'static str),
    #[error("context {0} is in an error state")]
    ContextLost(u32),
    #[error("command failed: {0}")]
    Command(String),
    #[error("3 readbacks are already in flight")]
    ReadbackBusy,
}

/// Owns the host GL contexts. `!Send`: create it and call it from one thread.
pub struct Renderer {
    _not_send: std::marker::PhantomData<*mut ()>,
}

impl Renderer {
    pub fn new() -> Result<Self, Error> {
        Err(Error::Init("not implemented yet".into()))
    }
    pub fn gl_info(&self) -> &str {
        ""
    }
    /// `(id, max_version, size)`; VIRGL = 1, VIRGL2 = 2.
    pub fn capsets(&self) -> Vec<(u32, u32, u32)> {
        Vec::new()
    }
    pub fn capset(&self, _id: u32, _version: u32) -> Vec<u8> {
        Vec::new()
    }
    pub fn ctx_create(&mut self, ctx: u32, _name: &str) -> Result<(), Error> {
        Err(Error::NoContext(ctx))
    }
    pub fn ctx_destroy(&mut self, _ctx: u32) {}
    pub fn ctx_attach_resource(&mut self, _ctx: u32, _res: u32) {}
    pub fn ctx_detach_resource(&mut self, _ctx: u32, _res: u32) {}
    pub fn resource_create(&mut self, res: u32, _args: &ResourceCreate) -> Result<(), Error> {
        Err(Error::NoResource(res))
    }
    pub fn resource_unref(&mut self, _res: u32) {}
    pub fn attach_backing(&mut self, res: u32, _iov: Vec<IoVec>) -> Result<(), Error> {
        Err(Error::NoResource(res))
    }
    pub fn detach_backing(&mut self, _res: u32) {}
    pub fn transfer_to_host(&mut self, _ctx: u32, res: u32, _t: &Transfer) -> Result<(), Error> {
        Err(Error::NoResource(res))
    }
    pub fn transfer_from_host(&mut self, _ctx: u32, res: u32, _t: &Transfer) -> Result<(), Error> {
        Err(Error::NoResource(res))
    }
    pub fn submit(&mut self, ctx: u32, _cmds: &[u32]) -> Result<(), Error> {
        Err(Error::NoContext(ctx))
    }
    pub fn create_fence(&mut self, _fence: u64) {}
    /// Signalled fences, in creation order.
    pub fn poll_fences(&mut self, _wait: Duration) -> Vec<u64> {
        Vec::new()
    }
    /// Starts an async copy of a colour texture (level 0) to host memory. Up to 3 may be in flight.
    pub fn readback_start(&mut self, res: u32, _width: u32, _height: u32, _tag: u64) -> Result<(), Error> {
        Err(Error::NoResource(res))
    }
    /// Hands over finished readbacks, oldest first.
    pub fn readback_poll(&mut self, _f: &mut dyn FnMut(&Readback, &[u8])) {}
    /// Guest reset: drops every context, resource and fence.
    pub fn reset(&mut self) {}
}
