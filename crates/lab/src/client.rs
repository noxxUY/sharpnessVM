//! The host's end of the protocol, over any stream of bytes.

use std::fmt;
use std::io::{self, Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::proto::{Batch, CHUNK, Decoder, FromGuest, Hello, Incoming, Item, MAX_OUTPUT, Reply, Request, ToGuest, Totals, encode, parse};
use crate::text::clean;

const TRIES: u32 = 3;
const QUIET: Duration = Duration::from_secs(10);
/// Longest that any request may take beyond what it asked for, even if the guest keeps talking.
const TOTAL: Duration = Duration::from_secs(300);
const MAX_ITEMS: usize = 20_000;

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    /// Nothing came in time: the helper is not running, or the guest is stuck.
    Timeout,
    Cancelled,
    OtherVersion(u16),
    /// What the helper says went wrong. It is text of the guest, already clean.
    Guest(String),
    /// An answer that does not go with the question, or that breaks a limit.
    Unexpected,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "the connection with the VM failed: {e}"),
            Self::Timeout => f.write_str("the helper in the VM does not answer"),
            Self::Cancelled => f.write_str("cancelled"),
            Self::OtherVersion(v) => write!(f, "the helper in the VM speaks version {v} of the protocol, and this program {}", crate::proto::VERSION),
            Self::Guest(e) => write!(f, "the helper in the VM says: {e}"),
            Self::Unexpected => f.write_str("the helper in the VM gave an answer that makes no sense"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
    /// Untrusted, as everything the guest says, and not escaped.
    pub text: String,
    pub code: Option<i32>,
    pub timed_out: bool,
    /// Bytes of output left out.
    pub cut: u64,
}

pub struct SampleEnd {
    pub code: Option<i32>,
    pub still_running: u32,
}

/// Reads and writes over `S`, whose `read` must give up now and then with `TimedOut` or `WouldBlock` for the time limits to work.
pub struct Client<S> {
    stream: S,
    decoder: Decoder,
    next_id: u32,
    events: Box<dyn FnMut(Batch) + Send>,
    cancel: Arc<AtomicBool>,
}

impl<S: Read + Write> Client<S> {
    /// `events` gets what the monitoring sees, as it arrives during any call.
    pub fn new(stream: S, events: impl FnMut(Batch) + Send + 'static) -> Self {
        Self { stream, decoder: Decoder::default(), next_id: 1, events: Box::new(events), cancel: Arc::default() }
    }

    /// Uses `flag` for [`Client::cancel`].
    pub fn cancelled_by(mut self, flag: Arc<AtomicBool>) -> Self {
        self.cancel = flag;
        self
    }

    /// Setting it to true ends the call in progress with [`Error::Cancelled`].
    pub fn cancel(&self) -> Arc<AtomicBool> {
        self.cancel.clone()
    }

    /// The next message, or `None` if there is none yet. It reads once at most: a guest that sends noise without end must not keep us
    /// here, away from the time limits.
    fn receive(&mut self) -> Result<Option<FromGuest>, Error> {
        for read in [false, true] {
            if read {
                let mut buf = [0; 16 * 1024];
                match self.stream.read(&mut buf) {
                    Ok(0) => return Err(Error::Io(io::ErrorKind::UnexpectedEof.into())),
                    Ok(n) => self.decoder.push(&buf[..n]),
                    Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Err(e) => return Err(e.into()),
                }
            }
            while let Some(incoming) = self.decoder.next() {
                match incoming {
                    // A good frame with something else inside is as if it had not come.
                    Incoming::Payload(p) => {
                        if let Some(m) = parse(&p) {
                            return Ok(Some(m));
                        }
                    }
                    Incoming::OtherVersion(v) => return Err(Error::OtherVersion(v)),
                }
            }
        }
        Ok(None)
    }

    /// Sends a request and gives its replies to `take` until it returns something. It fails after `quiet` without a message, or
    /// after `total`.
    fn ask<T>(&mut self, request: Request, quiet: Duration, total: Duration, mut take: impl FnMut(Reply) -> Option<Result<T, Error>>) -> Result<T, Error> {
        let id = self.next_id;
        self.next_id = self.next_id.checked_add(1).unwrap_or(1);
        let frame = encode(&ToGuest { id, request }).ok_or_else(|| Error::Io(io::Error::other("the request is too long")))?;
        self.stream.write_all(&frame)?;
        self.stream.flush()?;
        let start = Instant::now();
        let mut heard = start;
        loop {
            if self.cancel.load(Relaxed) {
                return Err(Error::Cancelled);
            }
            if start.elapsed() > total || heard.elapsed() > quiet {
                self.decoder.give_up();
                return Err(Error::Timeout);
            }
            match self.receive()? {
                None => {}
                Some(FromGuest::Events(batch)) => {
                    heard = Instant::now();
                    (self.events)(batch);
                }
                // An id of 0 answers a request that could not be read. A late answer to another one says nothing.
                Some(FromGuest::Reply { id: of, reply }) if of == id || of == 0 => {
                    heard = Instant::now();
                    if let Reply::Error(e) = reply {
                        return Err(Error::Guest(clean(&e)));
                    }
                    if let Some(done) = take(reply) {
                        return done;
                    }
                }
                Some(_) => {}
            }
        }
    }

    /// For requests that can be repeated without harm: a serial port may lose one.
    fn insist<T>(&mut self, request: Request, mut take: impl FnMut(Reply) -> Option<Result<T, Error>>) -> Result<T, Error> {
        for _ in 1..TRIES {
            match self.ask(request.clone(), QUIET / 2, TOTAL, &mut take) {
                Err(Error::Timeout) => {}
                done => return done,
            }
        }
        self.ask(request, QUIET / 2, TOTAL, take)
    }

    /// Waits up to `timeout` for the helper to answer: the VM may still be starting.
    pub fn hello(&mut self, timeout: Duration) -> Result<Hello, Error> {
        let end = Instant::now() + timeout;
        loop {
            let hello = self.ask(Request::Hello, Duration::from_secs(2), TOTAL, |r| {
                Some(match r {
                    Reply::Hello(h) => Ok(Hello { helper: clean(&h.helper), system: clean(&h.system), ..h }),
                    _ => Err(Error::Unexpected),
                })
            });
            match hello {
                Err(Error::Timeout) if Instant::now() < end => {}
                done => return done,
            }
        }
    }

    /// Runs a line of `cmd` in the VM.
    pub fn run(&mut self, command: &str, timeout: Duration) -> Result<Output, Error> {
        let mut out = Vec::new();
        let quiet = timeout + QUIET;
        let request = Request::Run { command: command.into(), timeout_ms: timeout.as_millis().min(u32::MAX as u128) as u32 };
        let (code, timed_out, mut cut) = self.ask(request, quiet, quiet + TOTAL, |r| match r {
            Reply::Output(data) => {
                out.extend(data.into_iter().take(MAX_OUTPUT - out.len()));
                None
            }
            Reply::Exited { code, timed_out, cut } => Some(Ok((code, timed_out, cut))),
            _ => Some(Err(Error::Unexpected)),
        })?;
        if out.len() == MAX_OUTPUT {
            cut = cut.max(1);
        }
        Ok(Output { text: String::from_utf8_lossy(&out).into_owned(), code, timed_out, cut })
    }

    /// Writes a file in the VM and checks that it is there whole.
    pub fn put(&mut self, path: &str, mut data: impl Read) -> Result<(), Error> {
        let (mut offset, mut hash) = (0, Sha256::new());
        let mut part = read_chunk(&mut data)?;
        loop {
            let next = read_chunk(&mut data)?;
            hash.update(&part);
            let (size, last) = (offset + part.len() as u64, next.is_empty());
            let request = Request::Put { path: path.into(), offset, data: part, last };
            let stored = self.insist(request, |r| match r {
                Reply::Written if !last => Some(Ok(None)),
                Reply::Stored { size, sha256 } if last => Some(Ok(Some((size, sha256)))),
                _ => Some(Err(Error::Unexpected)),
            })?;
            if let Some(stored) = stored {
                let whole = stored == (size, <[u8; 32]>::from(hash.finalize()));
                return if whole { Ok(()) } else { Err(Error::Guest("the file is not there as it was sent; an antivirus may have changed it".into())) };
            }
            (offset, part) = (size, next);
        }
    }

    /// Reads a file of the VM, of at most `max` bytes, into `out`. Returns its size.
    pub fn get(&mut self, path: &str, max: u64, mut out: impl Write) -> Result<u64, Error> {
        let mut offset = 0;
        loop {
            let (size, data) = self.insist(Request::Get { path: path.into(), offset }, |r| {
                Some(match r {
                    Reply::Data { size, data } if data.len() <= CHUNK => Ok((size, data)),
                    _ => Err(Error::Unexpected),
                })
            })?;
            if size > max || offset + data.len() as u64 > max {
                return Err(Error::Guest(format!("the file has {size} bytes, and the limit is {max}")));
            }
            out.write_all(&data)?;
            offset += data.len() as u64;
            // An empty piece is the end even if the size says otherwise.
            if data.is_empty() || offset >= size {
                return Ok(offset);
            }
        }
    }

    pub fn start_monitor(&mut self) -> Result<(), Error> {
        self.ask(Request::StartMonitor, QUIET * 3, TOTAL, |r| Some(if r == Reply::MonitorOn { Ok(()) } else { Err(Error::Unexpected) }))
    }

    /// When it returns, every event has been given.
    pub fn stop_monitor(&mut self) -> Result<Totals, Error> {
        self.ask(Request::StopMonitor, QUIET * 3, TOTAL, |r| {
            Some(match r {
                Reply::MonitorOff(t) => Ok(t),
                _ => Err(Error::Unexpected),
            })
        })
    }

    /// Runs a program in the VM and follows it for `seconds`, or until it and everything it started have ended.
    pub fn run_sample(&mut self, command: &str, seconds: u32, mut started: impl FnMut(u32)) -> Result<SampleEnd, Error> {
        let time = Duration::from_secs(seconds as u64) + QUIET * 3;
        self.ask(Request::RunSample { command: command.into(), seconds }, time, time, |r| match r {
            Reply::Started { pid } => {
                started(pid);
                None
            }
            Reply::SampleDone { code, still_running } => Some(Ok(SampleEnd { code, still_running })),
            _ => Some(Err(Error::Unexpected)),
        })
    }

    /// What starts by itself in the VM, and what could not be read. Both are clean.
    pub fn persistence(&mut self) -> Result<(Vec<Item>, Vec<String>), Error> {
        let mut items = Vec::new();
        self.ask(Request::Persistence, QUIET * 6, TOTAL, |r| match r {
            Reply::Items(more) if items.len() + more.len() <= MAX_ITEMS => {
                items.extend(more.into_iter().map(|i| Item { area: i.area, name: clean(&i.name), value: clean(&i.value) }));
                None
            }
            Reply::ItemsDone { problems } => Some(Ok((std::mem::take(&mut items), problems.iter().take(100).map(|p| clean(p)).collect()))),
            _ => Some(Err(Error::Unexpected)),
        })
    }
}

fn read_chunk(data: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut part = Vec::with_capacity(CHUNK);
    data.take(CHUNK as u64).read_to_end(&mut part)?;
    Ok(part)
}

/// A stream made of a receiver of bytes and a function that sends them, which is how the engine gives a serial port.
pub struct Channel<F> {
    receive: Receiver<Vec<u8>>,
    send: F,
    left: Vec<u8>,
}

impl<F: FnMut(&[u8])> Channel<F> {
    pub fn new(receive: Receiver<Vec<u8>>, send: F) -> Self {
        Self { receive, send, left: Vec::new() }
    }
}

impl<F> Read for Channel<F> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left.is_empty() {
            self.left = match self.receive.recv_timeout(Duration::from_millis(50)) {
                Ok(b) => b,
                Err(RecvTimeoutError::Timeout) => return Err(io::ErrorKind::TimedOut.into()),
                Err(RecvTimeoutError::Disconnected) => return Ok(0),
            };
            // The engine sends a byte at a time: what is already there goes together.
            while self.left.len() < buf.len() {
                let Ok(more) = self.receive.try_recv() else { break };
                self.left.extend(more);
            }
            if self.left.is_empty() {
                return Err(io::ErrorKind::TimedOut.into());
            }
        }
        let n = buf.len().min(self.left.len());
        buf[..n].copy_from_slice(&self.left[..n]);
        self.left.drain(..n);
        Ok(n)
    }
}

impl<F: FnMut(&[u8])> Write for Channel<F> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        (self.send)(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
