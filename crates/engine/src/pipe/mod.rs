//! Connections between the programs of this user on this PC, by name, carrying length-prefixed messages.
//!
//! One thread may read while another writes.

use std::io::{self, ErrorKind};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde::de::DeserializeOwned;

#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(not(windows), path = "linux.rs")]
mod os;

pub use os::{Listener, Pipe, names};

const MAX_MESSAGE: usize = 16 << 20;

impl Pipe {
    /// The next message; `timeout` covers all of it.
    pub fn receive<T: DeserializeOwned>(&self, timeout: Option<Duration>) -> io::Result<T> {
        let deadline = timeout.map(|t| Instant::now() + t);
        let mut len = [0; 4];
        self.read_exact(&mut len, deadline)?;
        let len = u32::from_le_bytes(len) as usize;
        if len > MAX_MESSAGE {
            return Err(ErrorKind::InvalidData.into());
        }
        let mut body = vec![0; len];
        self.read_exact(&mut body, deadline)?;
        postcard::from_bytes(&body).map_err(|e| io::Error::new(ErrorKind::InvalidData, e))
    }

    pub fn send<T: Serialize>(&self, message: &T) -> io::Result<()> {
        let mut buf = postcard::to_extend(message, vec![0; 4]).map_err(|e| io::Error::new(ErrorKind::InvalidData, e))?;
        let len = (buf.len() - 4) as u32;
        buf[..4].copy_from_slice(&len.to_le_bytes());
        self.write_all(&buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(what: &str) -> String {
        format!("sharpnessvm-test-{what}-{}", std::process::id())
    }

    #[test]
    fn carries_messages_both_ways_at_once() {
        let name = name("both");
        let mut l = Listener::new(&name).unwrap();
        assert!(Listener::new(&name).is_err(), "a second server took the name");
        assert!(names().contains(&name));
        let server = std::thread::spawn(move || {
            let p = l.accept().unwrap();
            std::thread::scope(|s| {
                s.spawn(|| (0..500u32).for_each(|i| p.send(&vec![i; 1000]).unwrap()));
                (0..500u32).for_each(|i| assert_eq!(p.receive::<u32>(None).unwrap(), i));
            });
            assert!(p.receive::<u32>(None).is_err(), "the client left");
        });
        let c = Pipe::connect(&name).unwrap();
        std::thread::scope(|s| {
            s.spawn(|| (0..500u32).for_each(|i| assert_eq!(c.receive::<Vec<u32>>(None).unwrap(), vec![i; 1000])));
            (0..500u32).for_each(|i| c.send(&i).unwrap());
        });
        drop(c);
        server.join().unwrap();
    }

    #[test]
    fn a_silent_server_does_not_hold_the_client() {
        let name = name("silent");
        let mut l = Listener::new(&name).unwrap();
        let server = std::thread::spawn(move || l.accept().unwrap());
        let c = std::sync::Arc::new(Pipe::connect(&name).unwrap());
        assert_eq!(c.receive::<u32>(Some(Duration::from_millis(50))).unwrap_err().kind(), ErrorKind::TimedOut);
        let reader = std::thread::spawn({
            let c = c.clone();
            move || c.receive::<u32>(None).is_err()
        });
        c.shutdown();
        assert!(reader.join().unwrap());
        drop(server.join().unwrap());
    }
}
