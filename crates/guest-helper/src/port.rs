//! The serial port, or any other device or pipe, read and written at the same time.

use std::io::{self, Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::Arc;

use windows::Win32::Devices::Communication::{
    COMMTIMEOUTS, DCB, GetCommState, NOPARITY, ONESTOPBIT, PURGE_RXCLEAR, PURGE_TXCLEAR, PurgeComm, SetCommState, SetCommTimeouts, SetupComm,
};
use windows::Win32::Foundation::{ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_NONE, OPEN_EXISTING, ReadFile, WriteFile};
use windows::Win32::System::IO::{GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::CreateEventW;
use windows::core::HSTRING;

/// Each clone is one end for one thread.
pub struct Port {
    file: Arc<OwnedHandle>,
    event: OwnedHandle,
}

fn new_event() -> io::Result<OwnedHandle> {
    // SAFETY: the handle returned is new and has no other owner.
    Ok(unsafe { OwnedHandle::from_raw_handle(CreateEventW(None, true, false, None)?.0) })
}

impl Port {
    /// Opens `COM1`, or the path of a device or a named pipe.
    pub fn open(name: &str) -> io::Result<Self> {
        let serial = name.len() > 3 && name[..3].eq_ignore_ascii_case("com") && name[3..].bytes().all(|b| b.is_ascii_digit());
        let path = if serial { format!(r"\\.\{name}") } else { name.to_owned() };
        // SAFETY: the path outlives the call, and the handle has no other owner.
        let file = unsafe {
            let access = (GENERIC_READ | GENERIC_WRITE).0;
            OwnedHandle::from_raw_handle(CreateFileW(&HSTRING::from(path), access, FILE_SHARE_NONE, None, OPEN_EXISTING, FILE_FLAG_OVERLAPPED, None)?.0)
        };
        // It may be a serial port under another name. Anything else has no state of one.
        let port = HANDLE(file.as_raw_handle());
        // SAFETY: the port is open and the structure lives through the call.
        if serial || unsafe { GetCommState(port, &mut DCB::default()) }.is_ok() {
            configure(port)?;
        }
        Ok(Self { file: Arc::new(file), event: new_event()? })
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self { file: self.file.clone(), event: new_event()? })
    }

    fn run(&self, start: impl FnOnce(HANDLE, *mut OVERLAPPED) -> windows::core::Result<()>) -> io::Result<usize> {
        let file = HANDLE(self.file.as_raw_handle());
        let mut state = OVERLAPPED { hEvent: HANDLE(self.event.as_raw_handle()), ..Default::default() };
        if let Err(e) = start(file, &mut state) {
            if e.code() != ERROR_IO_PENDING.to_hresult() {
                return Err(e.into());
            }
        }
        let mut done = 0;
        // SAFETY: it waits for the end of the operation, so `state` and the buffer outlive it.
        unsafe { GetOverlappedResult(file, &state, &mut done, true)? };
        Ok(done as usize)
    }
}

/// 115200 8N1 without flow control. Reads return what there is, or nothing after a fifth of a second.
fn configure(port: HANDLE) -> io::Result<()> {
    // SAFETY: `port` is an open serial port and the structures live through each call.
    unsafe {
        SetupComm(port, 128 * 1024, 64 * 1024)?;
        let mut dcb = DCB { DCBlength: size_of::<DCB>() as u32, ..Default::default() };
        GetCommState(port, &mut dcb)?;
        dcb.BaudRate = 115_200;
        dcb.ByteSize = 8;
        dcb.Parity = NOPARITY;
        dcb.StopBits = ONESTOPBIT;
        // Binary, and nothing else: no flow control and no byte with a special meaning.
        dcb._bitfield = 1;
        SetCommState(port, &dcb)?;
        let timeouts = COMMTIMEOUTS { ReadIntervalTimeout: u32::MAX, ReadTotalTimeoutMultiplier: u32::MAX, ReadTotalTimeoutConstant: 200, ..Default::default() };
        SetCommTimeouts(port, &timeouts)?;
        PurgeComm(port, PURGE_RXCLEAR | PURGE_TXCLEAR)?;
    }
    Ok(())
}

impl Read for Port {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // SAFETY: `run` waits until the buffer is no longer in use.
        match self.run(|file, state| unsafe { ReadFile(file, Some(buf), None, Some(state)) })? {
            0 => Err(io::ErrorKind::TimedOut.into()),
            n => Ok(n),
        }
    }
}

impl Write for Port {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        // SAFETY: `run` waits until the buffer is no longer in use.
        self.run(|file, state| unsafe { WriteFile(file, Some(buf), None, Some(state)) })
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
