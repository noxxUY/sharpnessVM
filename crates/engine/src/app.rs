//! One window program per library: a second one hands its request to the first and leaves.

use std::io;
use std::path::Path;
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::pipe::{Listener, Pipe};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Request {
    /// Bring the main window to the front.
    Open,
    /// Bring the window of a VM to the front.
    Show(String),
    /// Start a VM and show it.
    Start(String),
}

fn name(library: &Path) -> String {
    format!("sharpnessvm-app-{:016x}", crate::stable_hash(library))
}

pub fn is_open(library: &Path) -> bool {
    crate::pipe::names().contains(&name(library))
}

/// Passes `request` to the program already open on `library`; false if there is none.
pub fn tell(library: &Path, request: &Request) -> bool {
    if !is_open(library) {
        return false;
    }
    // The other process may only take the foreground if the one that has it says so.
    #[cfg(windows)]
    let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(windows::Win32::UI::WindowsAndMessaging::ASFW_ANY) };
    let sent = Pipe::connect(&name(library)).and_then(|p| {
        p.send(request)?;
        p.receive::<bool>(Some(Duration::from_secs(2)))
    });
    sent.is_ok()
}

/// Receives the requests of later programs. Fails if another one serves `library` already.
pub fn serve(library: &Path) -> io::Result<Receiver<Request>> {
    let mut listener = Listener::new(&name(library))?;
    let (tx, rx) = channel();
    thread::Builder::new().name("app-requests".into()).spawn(move || {
        loop {
            let Ok(pipe) = listener.accept() else {
                thread::sleep(Duration::from_millis(100));
                continue;
            };
            if let Ok(r) = pipe.receive::<Request>(Some(Duration::from_secs(1))) {
                if tx.send(r).is_err() {
                    return;
                }
                let _ = pipe.send(&true);
                // Until the other side has read it and left.
                let _ = pipe.receive::<bool>(Some(Duration::from_secs(1)));
            }
        }
    })?;
    Ok(rx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_second_program_reaches_the_first() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!tell(dir.path(), &Request::Open));
        let rx = serve(dir.path()).unwrap();
        assert!(serve(dir.path()).is_err());
        for r in [Request::Show("a b".into()), Request::Open] {
            assert!(tell(dir.path(), &r));
            assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), r);
        }
    }
}
