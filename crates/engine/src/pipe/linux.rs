//! Sockets in the abstract namespace: their names go away with the program that has them, however it ends. Unlike files
//! they have no owner, so both sides check who is at the other end.

use std::collections::HashSet;
use std::io::{self, ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::fd::AsRawFd;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::time::Instant;

pub struct Pipe(UnixStream);

impl Pipe {
    /// Opens the pipe `name`.
    pub fn connect(name: &str) -> io::Result<Self> {
        let stream = UnixStream::connect_addr(&SocketAddr::from_abstract_name(name)?)?;
        if !is_this_user(&stream) {
            return Err(ErrorKind::PermissionDenied.into());
        }
        Ok(Self(stream))
    }

    /// Ends the reads and writes in progress, and any later one.
    pub fn shutdown(&self) {
        let _ = self.0.shutdown(Shutdown::Both);
    }

    pub(super) fn read_exact(&self, mut buf: &mut [u8], deadline: Option<Instant>) -> io::Result<()> {
        while !buf.is_empty() {
            if let Some(d) = deadline {
                self.wait_to_read(d)?;
            }
            match (&self.0).read(buf) {
                Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(n) => buf = &mut buf[n..],
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn wait_to_read(&self, deadline: Instant) -> io::Result<()> {
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let ms = left.as_micros().div_ceil(1000).min(i32::MAX as u128) as i32;
            let mut p = libc::pollfd { fd: self.0.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            // SAFETY: one descriptor, which outlives the call.
            match unsafe { libc::poll(&mut p, 1, ms) } {
                0 => return Err(ErrorKind::TimedOut.into()),
                n if n > 0 => return Ok(()),
                _ => match io::Error::last_os_error() {
                    e if e.kind() == ErrorKind::Interrupted => {}
                    e => return Err(e),
                },
            }
        }
    }

    pub(super) fn write_all(&self, buf: &[u8]) -> io::Result<()> {
        (&self.0).write_all(buf)
    }
}

/// Accepts clients of one pipe name. Only one listener can exist per name.
pub struct Listener(UnixListener);

impl Listener {
    pub fn new(name: &str) -> io::Result<Self> {
        Ok(Self(UnixListener::bind_addr(&SocketAddr::from_abstract_name(name)?)?))
    }

    /// Waits for the next client.
    pub fn accept(&mut self) -> io::Result<Pipe> {
        loop {
            let (stream, _) = self.0.accept()?;
            if is_this_user(&stream) {
                return Ok(Pipe(stream));
            }
        }
    }
}

fn is_this_user(stream: &UnixStream) -> bool {
    let mut peer = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut len = size_of_val(&peer) as libc::socklen_t;
    // SAFETY: `peer` is what this option fills in, and `len` its size.
    let ok = unsafe { libc::getsockopt(stream.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut peer).cast(), &mut len) } == 0;
    // SAFETY: always succeeds.
    ok && peer.uid == unsafe { libc::geteuid() }
}

/// The names of all the listeners on this PC.
pub fn names() -> HashSet<String> {
    listening(&std::fs::read_to_string("/proc/net/unix").unwrap_or_default())
}

/// Lines are `address: references protocol flags type state inode path`; the connections of a listener have its path too.
fn listening(table: &str) -> HashSet<String> {
    const ACCEPTS: u32 = 1 << 16;
    let name = |line: &str| {
        let f: Vec<_> = line.split_whitespace().collect();
        let flags = u32::from_str_radix(f.get(3)?, 16).ok()?;
        f.get(7)?.strip_prefix('@').filter(|_| flags & ACCEPTS != 0).map(String::from)
    };
    table.lines().skip(1).filter_map(name).collect()
}
