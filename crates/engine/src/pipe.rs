//! Named pipes only this user can open, carrying length-prefixed messages.
//!
//! The handles are overlapped because a blocking read on a plain handle also blocks writes from other threads.
//! One thread may read while another writes.

use std::collections::HashSet;
use std::io::{self, ErrorKind};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde::de::DeserializeOwned;
use windows::Win32::Foundation::{CloseHandle, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE, HLOCAL, LocalFree, WAIT_OBJECT_0};
use windows::Win32::Security::Authorization::{ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::{GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_SHARE_NONE, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, ReadFile,
    SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WriteFile,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows::Win32::System::Threading::{CreateEventW, GetCurrentProcess, INFINITE, OpenProcessToken, SetEvent, WaitForMultipleObjects};
use windows::core::{HSTRING, PWSTR};

const ROOT: &str = r"\\.\pipe\";
const BUFFER: u32 = 64 * 1024;
const MAX_MESSAGE: usize = 16 << 20;

struct Handle(HANDLE);

// Kernel handles work from any thread.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn event(manual: bool) -> io::Result<Handle> {
    Ok(Handle(unsafe { CreateEventW(None, manual, false, None) }?))
}

pub struct Pipe {
    handle: Handle,
    reading: Handle,
    writing: Handle,
    /// Set by [`Pipe::shutdown`]; ends every wait.
    closed: Handle,
}

impl Pipe {
    fn new(handle: HANDLE) -> io::Result<Self> {
        let handle = Handle(handle);
        Ok(Self { handle, reading: event(true)?, writing: event(true)?, closed: event(true)? })
    }

    /// Opens the pipe `name`, waiting for a free instance at most a moment.
    pub fn connect(name: &str) -> io::Result<Self> {
        let path = HSTRING::from(format!("{ROOT}{name}"));
        let flags = FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION;
        let mut last = None;
        // All instances are busy for an instant while the server makes the next one.
        for _ in 0..50 {
            match unsafe { CreateFileW(&path, (GENERIC_READ | GENERIC_WRITE).0, FILE_SHARE_NONE, None, OPEN_EXISTING, flags, None) } {
                Ok(h) => return Self::new(h),
                Err(e) if e.code() == windows::Win32::Foundation::ERROR_PIPE_BUSY.to_hresult() => last = Some(e),
                Err(e) => return Err(e.into()),
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Err(last.map_or_else(|| ErrorKind::TimedOut.into(), Into::into))
    }

    /// Ends the reads and writes in progress, and any later one.
    pub fn shutdown(&self) {
        let _ = unsafe { SetEvent(self.closed.0) };
    }

    /// Waits for an operation that was started with `ov`, whose memory must not go away before it is over.
    fn finish(&self, started: windows::core::Result<()>, ov: &OVERLAPPED, deadline: Option<Instant>) -> io::Result<usize> {
        if let Err(e) = started
            && e.code() != ERROR_IO_PENDING.to_hresult()
        {
            return Err(e.into());
        }
        let ms = deadline.map_or(INFINITE, |d| d.saturating_duration_since(Instant::now()).as_millis() as u32);
        let done = unsafe { WaitForMultipleObjects(&[ov.hEvent, self.closed.0], false, ms) } == WAIT_OBJECT_0;
        if !done {
            let _ = unsafe { CancelIoEx(self.handle.0, Some(ov)) };
        }
        let mut n = 0;
        let r = unsafe { GetOverlappedResult(self.handle.0, ov, &mut n, true) };
        if !done && r.is_err() {
            return Err(ErrorKind::TimedOut.into());
        }
        r?;
        Ok(n as usize)
    }

    fn read_exact(&self, mut buf: &mut [u8], deadline: Option<Instant>) -> io::Result<()> {
        while !buf.is_empty() {
            let mut ov = OVERLAPPED { hEvent: self.reading.0, ..Default::default() };
            let started = unsafe { ReadFile(self.handle.0, Some(buf), None, Some(&mut ov)) };
            let n = self.finish(started, &ov, deadline)?;
            if n == 0 {
                return Err(ErrorKind::UnexpectedEof.into());
            }
            buf = &mut buf[n..];
        }
        Ok(())
    }

    fn write_all(&self, mut buf: &[u8]) -> io::Result<()> {
        while !buf.is_empty() {
            let mut ov = OVERLAPPED { hEvent: self.writing.0, ..Default::default() };
            let started = unsafe { WriteFile(self.handle.0, Some(buf), None, Some(&mut ov)) };
            let n = self.finish(started, &ov, None)?;
            buf = &buf[n..];
        }
        Ok(())
    }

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

/// Accepts clients of one pipe name. Only one listener can exist per name.
pub struct Listener {
    path: HSTRING,
    next: Pipe,
}

impl Listener {
    pub fn new(name: &str) -> io::Result<Self> {
        let path = HSTRING::from(format!("{ROOT}{name}"));
        let next = instance(&path, true)?;
        Ok(Self { path, next })
    }

    /// Waits for the next client.
    pub fn accept(&mut self) -> io::Result<Pipe> {
        let mut ov = OVERLAPPED { hEvent: self.next.reading.0, ..Default::default() };
        let started = unsafe { ConnectNamedPipe(self.next.handle.0, Some(&mut ov)) };
        // The client may have connected between the creation of the instance and this call.
        if !matches!(&started, Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult()) {
            self.next.finish(started, &ov, None)?;
        }
        Ok(std::mem::replace(&mut self.next, instance(&self.path, false)?))
    }
}

fn instance(path: &HSTRING, first: bool) -> io::Result<Pipe> {
    let mut open = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
    if first {
        open |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    let mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
    let descriptor = only_this_user()?;
    let security = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: descriptor.0, bInheritHandle: false.into() };
    let h = unsafe { CreateNamedPipeW(path, open, mode, PIPE_UNLIMITED_INSTANCES, BUFFER, BUFFER, 0, Some(&security)) };
    if h.is_invalid() {
        return Err(io::Error::last_os_error());
    }
    Pipe::new(h)
}

/// A security descriptor that lets in this user and nobody else. (By default everyone may read a named pipe.)
fn only_this_user() -> io::Result<PSECURITY_DESCRIPTOR> {
    static CACHE: OnceLock<usize> = OnceLock::new();
    if let Some(&p) = CACHE.get() {
        return Ok(PSECURITY_DESCRIPTOR(p as *mut _));
    }
    let descriptor = unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let token = Handle(token);
        let mut len = 0;
        let _ = GetTokenInformation(token.0, TokenUser, None, 0, &mut len);
        // u64s: the buffer starts with a pointer.
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        GetTokenInformation(token.0, TokenUser, Some(buf.as_mut_ptr().cast()), len, &mut len)?;
        let mut sid = PWSTR::null();
        ConvertSidToStringSidW((*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut sid)?;
        let sddl = format!("D:P(A;;GA;;;{})", sid.to_string().map_err(|e| io::Error::new(ErrorKind::InvalidData, e))?);
        LocalFree(Some(HLOCAL(sid.0.cast())));
        let mut sd = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(&HSTRING::from(sddl), SDDL_REVISION_1, &mut sd, None)?;
        sd
    };
    // Kept for the life of the process.
    Ok(PSECURITY_DESCRIPTOR(*CACHE.get_or_init(|| descriptor.0 as usize) as *mut _))
}

/// The names of all the pipes on this PC.
pub fn names() -> HashSet<String> {
    std::fs::read_dir(ROOT).map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default()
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
