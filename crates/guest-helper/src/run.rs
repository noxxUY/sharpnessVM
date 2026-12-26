//! Commands and the sample.

use std::io::{self, Read};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::mpsc::{RecvTimeoutError, sync_channel};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW, TerminateJobObject};
use windows::Win32::System::Threading::{
    CREATE_NEW_CONSOLE, CREATE_SUSPENDED, CreateProcessW, GetExitCodeProcess, PROCESS_INFORMATION, ResumeThread, STARTUPINFOW, WaitForSingleObject,
};
use windows::core::{HSTRING, PWSTR};

use crate::proto::{MAX_OUTPUT, Reply};

/// Runs a line of `cmd`, giving its output as it comes, and returns the final reply.
pub fn command(line: &str, timeout: Duration, mut output: impl FnMut(Vec<u8>)) -> io::Result<Reply> {
    const NO_WINDOW: u32 = 0x0800_0000;
    let (mut reader, writer) = io::pipe()?;
    // A first `cmd` makes the output UTF-8 in any language of Windows, and a second one, which already starts that way, runs the
    // line. It goes in a variable that is expanded after the first has read its own line, so no quote or `&` in it can break it.
    let mut child = Command::new("cmd.exe")
        .raw_arg("/v:on /d /s /c \"chcp 65001>nul & cmd /v:off /d /s /c \"!SVM_LINE!\"\"")
        .env("SVM_LINE", line)
        .stdin(Stdio::null())
        .stdout(writer.try_clone()?)
        .stderr(writer)
        .creation_flags(NO_WINDOW)
        .spawn()?;
    // SAFETY: the job is new and has no other owner; the child is alive while `child` is.
    let job = unsafe {
        let job = OwnedHandle::from_raw_handle(CreateJobObjectW(None, None)?.0);
        AssignProcessToJobObject(HANDLE(job.as_raw_handle()), HANDLE(child.as_raw_handle()))?;
        job
    };
    let (send, receive) = sync_channel::<Vec<u8>>(4);
    std::thread::spawn(move || {
        let mut buf = vec![0; 16 * 1024];
        while let Ok(n @ 1..) = reader.read(&mut buf) {
            if send.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let end = Instant::now() + timeout;
    let (mut sent, mut cut, mut timed_out, mut ended) = (0, 0u64, false, None::<Instant>);
    loop {
        match receive.recv_timeout(Duration::from_millis(50)) {
            Ok(data) => {
                let fits = data.len().min(MAX_OUTPUT - sent);
                cut += (data.len() - fits) as u64;
                sent += fits;
                if fits > 0 {
                    output(data[..fits].to_vec());
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
            // Something it left running may keep the output open.
            Err(RecvTimeoutError::Timeout) if ended.is_some_and(|t| t.elapsed() > Duration::from_millis(500)) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if ended.is_none() && child.try_wait()?.is_some() {
            ended = Some(Instant::now());
        }
        if !timed_out && Instant::now() >= end {
            if ended.is_some() {
                break;
            }
            timed_out = true;
            // SAFETY: the job is open.
            unsafe { TerminateJobObject(HANDLE(job.as_raw_handle()), 1)? };
        }
    }
    if ended.is_none() {
        // The output closed, but the program goes on.
        while !timed_out && child.try_wait()?.is_none() {
            if Instant::now() >= end {
                timed_out = true;
                // SAFETY: the job is open.
                unsafe { TerminateJobObject(HANDLE(job.as_raw_handle()), 1)? };
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let code = if timed_out { None } else { child.wait()?.code() };
    Ok(Reply::Exited { code, timed_out, cut })
}

/// A program that has not run its first instruction yet.
pub struct Sample {
    pub pid: u32,
    process: OwnedHandle,
    thread: OwnedHandle,
}

impl Sample {
    pub fn prepare(line: &str) -> windows::core::Result<Self> {
        // What is not a program (a script, a document) is opened by the program it belongs to.
        Self::create(line).or_else(|_| Self::create(&format!("cmd.exe /d /s /c \"{line}\"")))
    }

    fn create(line: &str) -> windows::core::Result<Self> {
        let mut line: Vec<u16> = HSTRING::from(line).iter().copied().chain([0]).collect();
        let startup = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
        let mut info = PROCESS_INFORMATION::default();
        // SAFETY: the line ends in a zero and can be written; both handles returned are new.
        unsafe {
            let flags = CREATE_SUSPENDED | CREATE_NEW_CONSOLE;
            CreateProcessW(None, Some(PWSTR(line.as_mut_ptr())), None, None, false, flags, None, None, &startup, &mut info)?;
            Ok(Self { pid: info.dwProcessId, process: OwnedHandle::from_raw_handle(info.hProcess.0), thread: OwnedHandle::from_raw_handle(info.hThread.0) })
        }
    }

    pub fn resume(&self) {
        // SAFETY: the thread is open.
        unsafe { ResumeThread(HANDLE(self.thread.as_raw_handle())) };
    }

    pub fn exit_code(&self) -> Option<i32> {
        let process = HANDLE(self.process.as_raw_handle());
        let mut code = 0;
        // SAFETY: the process is open.
        unsafe { (WaitForSingleObject(process, 0) == WAIT_OBJECT_0 && GetExitCodeProcess(process, &mut code).is_ok()).then_some(code as i32) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(line: &str, ms: u64) -> (String, Reply) {
        let mut out = Vec::new();
        let r = command(line, Duration::from_millis(ms), |b| out.extend(b)).unwrap();
        (String::from_utf8(out).unwrap(), r)
    }

    #[test]
    fn output_code_and_timeout() {
        let (out, r) = run("echo \"ñandú\"& echo err 1>&2& exit 3", 20_000);
        assert_eq!(out.replace("\r\n", "\n"), "\"ñandú\"\nerr \n");
        assert_eq!(r, Reply::Exited { code: Some(3), timed_out: false, cut: 0 });
        assert_eq!(run("echo a!b!c & echo \"x & y\" z", 20_000).0.replace("\r\n", "\n"), "a!b!c \n\"x & y\" z\n");
        let start = Instant::now();
        assert_eq!(run("ping -n 30 127.0.0.1 >nul", 300).1, Reply::Exited { code: None, timed_out: true, cut: 0 });
        assert!(start.elapsed() < Duration::from_secs(10));
    }
}
