//! Answers the host: one thread reads, one writes, and each long task has its own.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::fs::FileExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use crate::etw::{Trace, volumes};
use crate::outbox::Outbox;
use crate::proto::{Action, CHUNK, Decoder, Hello, Incoming, Item, MAX_TEXT, Reply, Request, ToGuest, clip, encode, parse};
use crate::registry::{Key, current};
use crate::run::{Sample, command};
use crate::tracker::{Out, Tracker};
use crate::{persist, proto};

const MAX_TASKS: usize = 4;
const MAX_RUN: Duration = Duration::from_secs(3600);
/// Bytes of items in a message.
const ITEMS_BYTES: usize = 16 * 1024;

struct Monitor {
    trace: Trace,
    tracker: Arc<Mutex<Tracker>>,
    stop: Arc<AtomicBool>,
    clock: JoinHandle<()>,
}

struct Server {
    outbox: Arc<Outbox>,
    monitor: Mutex<Option<Monitor>>,
    tasks: AtomicUsize,
}

fn now_us() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_micros() as u64)
}

/// Whether this program runs as administrator, which the monitoring needs.
pub fn elevated() -> bool {
    let (mut token, mut info, mut n) = (HANDLE::default(), TOKEN_ELEVATION::default(), 0);
    // SAFETY: the token is new and has no other owner, and the size is that of `info`.
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let token = OwnedHandle::from_raw_handle(token.0);
        let (place, size) = (&mut info as *mut _ as *mut _, size_of::<TOKEN_ELEVATION>() as u32);
        GetTokenInformation(HANDLE(token.as_raw_handle()), TokenElevation, Some(place), size, &mut n).is_ok() && info.TokenIsElevated != 0
    }
}

/// Serves until the other end closes.
pub fn serve(mut input: impl Read, mut output: impl Write + Send + 'static) -> io::Result<()> {
    let outbox = Arc::new(Outbox::default());
    let server = Arc::new(Server { outbox: outbox.clone(), monitor: Mutex::new(None), tasks: AtomicUsize::new(0) });
    let writer = std::thread::spawn({
        let outbox = outbox.clone();
        move || {
            while let Some(message) = outbox.next() {
                let Some(frame) = encode(&message) else { continue };
                if output.write_all(&frame).and_then(|_| output.flush()).is_err() {
                    outbox.close();
                    return;
                }
            }
        }
    });
    let result = server.read(&mut input);
    drop(server.monitor.lock().unwrap().take());
    outbox.close();
    let _ = writer.join();
    result
}

impl Server {
    fn read(self: &Arc<Self>, input: &mut impl Read) -> io::Result<()> {
        let mut decoder = Decoder::default();
        let mut buf = vec![0; 32 * 1024];
        let mut heard = Instant::now();
        loop {
            match input.read(&mut buf) {
                Ok(0) => return Ok(()),
                Ok(n) => {
                    heard = Instant::now();
                    decoder.push(&buf[..n]);
                }
                Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => {
                    if heard.elapsed() > Duration::from_secs(1) {
                        decoder.give_up();
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::BrokenPipe => return Ok(()),
                Err(e) => return Err(e),
            }
            while let Some(incoming) = decoder.next() {
                match incoming {
                    Incoming::Payload(p) => match parse::<ToGuest>(&p) {
                        Some(m) => self.clone().take(m),
                        None => self.outbox.reply(0, Reply::Error("the request is not understood".into())),
                    },
                    Incoming::OtherVersion(v) => {
                        self.outbox.reply(0, Reply::Error(format!("the host speaks version {v} and this helper {}", proto::VERSION)));
                    }
                }
            }
        }
    }

    fn take(self: Arc<Self>, ToGuest { id, request }: ToGuest) {
        let long = matches!(request, Request::Run { .. } | Request::RunSample { .. } | Request::Persistence | Request::StopMonitor);
        if !long {
            return self.answer(id, request);
        }
        if self.tasks.fetch_add(1, SeqCst) >= MAX_TASKS {
            self.tasks.fetch_sub(1, SeqCst);
            return self.outbox.reply(id, Reply::Error("too many things at once".into()));
        }
        std::thread::spawn(move || {
            self.answer(id, request);
            self.tasks.fetch_sub(1, SeqCst);
        });
    }

    fn answer(&self, id: u32, request: Request) {
        let reply = match request {
            Request::Hello => Ok(Reply::Hello(Hello {
                helper: env!("CARGO_PKG_VERSION").into(),
                system: system(),
                elevated: elevated(),
                now_us: now_us(),
            })),
            Request::Run { command: line, timeout_ms } => {
                let timeout = Duration::from_millis(timeout_ms as u64).min(MAX_RUN);
                command(&line, timeout, |data| self.outbox.reply(id, Reply::Output(data))).map_err(|e| e.to_string())
            }
            Request::Put { path, offset, data, last } => put(&path, offset, &data, last).map_err(|e| format!("{path}: {e}")),
            Request::Get { path, offset } => get(&path, offset).map_err(|e| format!("{path}: {e}")),
            Request::StartMonitor => self.start().map(|_| Reply::MonitorOn),
            Request::StopMonitor => match self.stop() {
                // After the events, so that the host has them all when it reads it.
                Ok(totals) => return self.outbox.reply_last(id, Reply::MonitorOff(totals)),
                Err(e) => Err(e),
            },
            Request::RunSample { command, seconds } => self.sample(id, &command, seconds),
            Request::Persistence => Ok(self.persistence(id)),
        };
        self.outbox.reply(id, reply.unwrap_or_else(|e| Reply::Error(clip(e, MAX_TEXT))));
    }

    fn start(&self) -> Result<(), String> {
        let mut monitor = self.monitor.lock().unwrap();
        if monitor.is_some() {
            return Err("the monitoring is already on".into());
        }
        if !elevated() {
            return Err("the monitoring needs the helper to run as administrator".into());
        }
        self.outbox.reset();
        let tracker = Arc::new(Mutex::new(Tracker::new(std::process::id(), volumes())));
        let trace = Trace::start(Box::new({
            let (tracker, outbox) = (tracker.clone(), self.outbox.clone());
            move |time, raw| {
                let mut out = Vec::new();
                tracker.lock().unwrap().handle(time, raw, &mut out);
                if !out.is_empty() {
                    outbox.events(out);
                }
            }
        }))?;
        let stop = Arc::new(AtomicBool::new(false));
        let clock = std::thread::spawn({
            let (tracker, outbox, stop) = (tracker.clone(), self.outbox.clone(), stop.clone());
            move || {
                while !stop.load(SeqCst) {
                    std::thread::sleep(Duration::from_millis(250));
                    let mut out = Vec::new();
                    tracker.lock().unwrap().tick(now_us(), &mut out);
                    if !out.is_empty() {
                        out.iter_mut().for_each(fill);
                        outbox.events(out);
                    }
                }
            }
        });
        *monitor = Some(Monitor { trace, tracker, stop, clock });
        Ok(())
    }

    fn stop(&self) -> Result<proto::Totals, String> {
        let m = self.monitor.lock().unwrap().take().ok_or("the monitoring is off")?;
        let lost = m.trace.finish();
        m.stop.store(true, SeqCst);
        let _ = m.clock.join();
        let mut out = Vec::new();
        let mut tracker = m.tracker.lock().unwrap();
        tracker.tick(u64::MAX, &mut out);
        out.iter_mut().for_each(fill);
        self.outbox.events(out);
        Ok(self.outbox.totals(lost, tracker.unnamed))
    }

    fn sample(&self, id: u32, line: &str, seconds: u32) -> Result<Reply, String> {
        let tracker = self.monitor.lock().unwrap().as_ref().map(|m| m.tracker.clone()).ok_or("the monitoring is off")?;
        let sample = Sample::prepare(line).map_err(|e| e.to_string())?;
        tracker.lock().unwrap().follow(sample.pid);
        self.outbox.reply(id, Reply::Started { pid: sample.pid });
        sample.resume();
        let end = Instant::now() + Duration::from_secs(seconds as u64).min(MAX_RUN);
        // The events come up to a second late, so an empty tree counts once it has been so for a while.
        let mut empty_since = None::<Instant>;
        loop {
            std::thread::sleep(Duration::from_millis(200));
            let (running, seen) = tracker.lock().unwrap().running(sample.pid);
            let code = sample.exit_code();
            if code.is_some() && seen && running == 0 {
                if empty_since.get_or_insert_with(Instant::now).elapsed() > Duration::from_secs(3) {
                    return Ok(Reply::SampleDone { code, still_running: 0 });
                }
            } else {
                empty_since = None;
            }
            if Instant::now() >= end {
                return Ok(Reply::SampleDone { code, still_running: running });
            }
        }
    }

    fn persistence(&self, id: u32) -> Reply {
        let (items, problems) = persist::list();
        let mut part: Vec<Item> = Vec::new();
        let mut bytes = 0;
        for item in items {
            bytes += item.name.len() + item.value.len() + 8;
            part.push(item);
            if bytes >= ITEMS_BYTES {
                self.outbox.reply(id, Reply::Items(std::mem::take(&mut part)));
                bytes = 0;
            }
        }
        self.outbox.reply(id, Reply::Items(part));
        Reply::ItemsDone { problems }
    }
}

/// The kernel tells that a value was set but usually not to what, so it is read, if it is the sample's and is still there.
fn fill(out: &mut Out) {
    if let (true, Action::ValueSet { key, name, data }) = (out.event.sample, &mut out.event.action) {
        if data.starts_with('(') {
            if let Some(now) = current(key, name) {
                *data = now;
            }
        }
    }
}

/// Name and build of this Windows.
fn system() -> String {
    let key = Key::open(HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows NT\CurrentVersion").ok().flatten();
    let values = key.map(|k| k.values()).unwrap_or_default();
    let get = |n: &str| values.iter().find(|(k, _)| k == n).map(|(_, v)| v.as_str()).unwrap_or("?");
    format!("{} {} build {}.{}", get("ProductName"), get("DisplayVersion"), get("CurrentBuild"), get("UBR"))
}

fn put(path: &str, offset: u64, data: &[u8], last: bool) -> io::Result<Reply> {
    if offset == 0 {
        if let Some(dir) = Path::new(path).parent() {
            std::fs::create_dir_all(dir)?;
        }
    }
    let file = OpenOptions::new().write(true).create(offset == 0).truncate(offset == 0).open(path)?;
    let mut done = 0;
    while done < data.len() {
        done += file.seek_write(&data[done..], offset + done as u64)?;
    }
    if !last {
        return Ok(Reply::Written);
    }
    drop(file);
    // Read back: an antivirus may have taken it away, and it is better to know now.
    let mut hash = Sha256::new();
    let size = io::copy(&mut File::open(path)?, &mut hash)?;
    Ok(Reply::Stored { size, sha256: hash.finalize().into() })
}

fn get(path: &str, offset: u64) -> io::Result<Reply> {
    let file = File::open(path)?;
    let mut data = vec![0; CHUNK];
    let n = file.seek_read(&mut data, offset)?;
    data.truncate(n);
    Ok(Reply::Data { size: file.metadata()?.len(), data })
}
