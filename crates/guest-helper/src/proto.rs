//! The protocol between the host and the helper: frames over any byte stream, with a message each.
//!
//! A frame is `magic (4) | version (2) | length (4) | CRC of the payload (4) | CRC of the header (4) | payload`, little endian.
//! The payload is a `ToGuest` or a `FromGuest` in postcard. A serial port can lose bytes and also carries what the system
//! prints while it boots, so the receiver looks for the next good frame instead of trusting that it is at the start of one.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

pub const VERSION: u16 = 1;
pub const MAX_PAYLOAD: usize = 64 * 1024;
/// Bytes of a file in one message. It is smaller than the buffer the helper asks the serial driver for.
pub const CHUNK: usize = 24 * 1024;
/// Longest text of an event or of an item, in bytes.
pub const MAX_TEXT: usize = 2048;
/// Most output of a command that is sent back.
pub const MAX_OUTPUT: usize = 1024 * 1024;
const MAGIC: [u8; 4] = [0xF5, b'S', b'V', b'L'];
const HEADER: usize = 18;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToGuest {
    /// Chosen by the host; the replies carry it back.
    pub id: u32,
    pub request: Request,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Request {
    Hello,
    /// Runs a line of `cmd`. Answered with any number of `Output` and then `Exited`.
    Run { command: String, timeout_ms: u32 },
    /// Writes a piece of a file. The first one, at offset 0, empties it. The last one is answered with the hash of the whole file.
    Put { path: String, offset: u64, data: Vec<u8>, last: bool },
    Get { path: String, offset: u64 },
    StartMonitor,
    StopMonitor,
    /// Runs a program and follows it and everything it starts. Needs the monitoring on. Answered with `Started`, and with
    /// `SampleDone` when they all end or the time is over.
    RunSample { command: String, seconds: u32 },
    /// What starts by itself in this Windows. Answered with any number of `Items` and then `ItemsDone`. The host keeps the
    /// list, where a sample cannot reach it, and compares.
    Persistence,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FromGuest {
    Reply { id: u32, reply: Reply },
    Events(Batch),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reply {
    Hello(Hello),
    Output(Vec<u8>),
    /// `cut` is how many bytes of output were left out.
    Exited { code: Option<i32>, timed_out: bool, cut: u64 },
    Written,
    Stored { size: u64, sha256: [u8; 32] },
    Data { size: u64, data: Vec<u8> },
    MonitorOn,
    MonitorOff(Totals),
    Started { pid: u32 },
    SampleDone { code: Option<i32>, still_running: u32 },
    Items(Vec<Item>),
    ItemsDone { problems: Vec<String> },
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub helper: String,
    pub system: String,
    pub elevated: bool,
    /// Clock of the guest, in microseconds since 1970 (UTC).
    pub now_us: u64,
}

/// Events in the order Windows gave them, with the processes they mention that were not sent before.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Batch {
    pub processes: Vec<Process>,
    pub events: Vec<Event>,
    pub totals: Totals,
}

/// What did not arrive, counted since the monitoring started.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Totals {
    /// Events of the sample that did not fit in the queue of the helper.
    pub dropped_sample: u64,
    pub dropped_background: u64,
    /// Events that Windows itself lost before the helper read them.
    pub lost_by_windows: u64,
    /// Changes of files or registry keys whose name could not be found.
    pub unnamed: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Process {
    /// Number given by the helper: Windows uses the same pid again.
    pub id: u32,
    pub pid: u32,
    pub parent_pid: u32,
    pub parent: Option<u32>,
    pub image: String,
    pub command_line: String,
    pub started_us: u64,
    pub link: Link,
}

/// Why a process counts as part of the sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Link {
    Background,
    /// The program that was analyzed.
    Root,
    /// Started by one that counts.
    Child,
    /// Its program is a file that the sample wrote, whoever started it.
    Dropped,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    /// Microseconds since 1970 (UTC) of the first one, and of the last one of those joined here.
    pub time_us: u64,
    pub last_us: u64,
    /// Equal events joined into this one.
    pub count: u32,
    pub process: u32,
    pub sample: bool,
    pub action: Action,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    ProcessStart,
    ProcessExit { code: u32 },
    ModuleLoad { path: String },
    FileCreate { path: String },
    FileWrite { path: String, bytes: u64 },
    FileDelete { path: String },
    FileRename { from: String, to: String },
    KeyCreate { key: String },
    KeyDelete { key: String },
    ValueSet { key: String, name: String, data: String },
    ValueDelete { key: String, name: String },
    Connect { protocol: String, local: String, remote: String },
    Accept { protocol: String, local: String, remote: String },
    Send { protocol: String, local: String, remote: String, bytes: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Area {
    RunKey,
    Service,
    Driver,
    Task,
    Startup,
    Wmi,
    Hosts,
    Winlogon,
    Ifeo,
}

/// One thing that starts by itself: where it is and what it says.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub area: Area,
    pub name: String,
    pub value: String,
}

/// Cuts a text to `max` bytes without splitting a character.
pub fn clip(mut text: String, max: usize) -> String {
    if text.len() > max {
        let mut end = max;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push('…');
    }
    text
}

/// The frame of a message, or `None` if it does not fit in one.
pub fn encode<T: Serialize>(message: &T) -> Option<Vec<u8>> {
    let payload = postcard::to_stdvec(message).ok().filter(|p| p.len() <= MAX_PAYLOAD)?;
    let mut out = Vec::with_capacity(HEADER + payload.len());
    out.extend(MAGIC);
    out.extend(VERSION.to_le_bytes());
    out.extend((payload.len() as u32).to_le_bytes());
    out.extend(crc32fast::hash(&payload).to_le_bytes());
    out.extend(crc32fast::hash(&out).to_le_bytes());
    out.extend(payload);
    Some(out)
}

/// Reads a message. Bytes left over make it wrong.
pub fn parse<T: DeserializeOwned>(payload: &[u8]) -> Option<T> {
    match postcard::take_from_bytes(payload) {
        Ok((message, [])) => Some(message),
        _ => None,
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Incoming {
    Payload(Vec<u8>),
    /// A good header of a protocol that is not this one.
    OtherVersion(u16),
}

/// Finds the frames in a stream of bytes.
#[derive(Default)]
pub struct Decoder {
    buf: Vec<u8>,
    /// Bytes that were not part of any good frame.
    pub skipped: u64,
}

impl Decoder {
    /// Adds what was received. Call [`Decoder::next`] until it gives nothing before adding more, and at most a frame stays in memory.
    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    fn skip(&mut self, n: usize) {
        self.buf.drain(..n);
        self.skipped += n as u64;
    }

    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Option<Incoming> {
        // How much of the buffer was already discarded, removed at once at the end.
        let mut at = 0;
        let found = loop {
            let rest = &self.buf[at..];
            let Some(start) = (0..rest.len()).find(|&i| MAGIC.starts_with(&rest[i..rest.len().min(i + 4)])) else {
                at = self.buf.len();
                break None;
            };
            at += start;
            let rest = &self.buf[at..];
            if rest.len() < HEADER {
                break None;
            }
            let word = |o: usize| u32::from_le_bytes([rest[o], rest[o + 1], rest[o + 2], rest[o + 3]]);
            let (version, len) = (u16::from_le_bytes([rest[4], rest[5]]), word(6) as usize);
            if crc32fast::hash(&rest[..14]) != word(14) || len > MAX_PAYLOAD {
                at += 1;
                continue;
            }
            let Some(payload) = rest.get(HEADER..HEADER + len) else { break None };
            if crc32fast::hash(payload) != word(10) {
                at += 1;
                continue;
            }
            let found = if version == VERSION { Incoming::Payload(payload.to_vec()) } else { Incoming::OtherVersion(version) };
            break Some((found, HEADER + len));
        };
        self.skip(at);
        found.map(|(found, len)| {
            self.buf.drain(..len);
            found
        })
    }

    /// Whether a frame is half received.
    pub fn waiting(&self) -> bool {
        !self.buf.is_empty()
    }

    /// The rest of the half frame is not coming: looks for another one after its start.
    pub fn give_up(&mut self) {
        if self.waiting() {
            self.skip(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(d: &mut Decoder) -> Vec<Incoming> {
        std::iter::from_fn(|| d.next()).collect()
    }

    fn message(id: u32) -> ToGuest {
        ToGuest { id, request: Request::Run { command: "echo hola".into(), timeout_ms: 5 } }
    }

    #[test]
    fn finds_frames_among_noise_byte_by_byte() {
        let mut stream = b"BdsDxe: loading\r\n\xF5SV\xF5".to_vec();
        stream.extend(encode(&message(1)).unwrap());
        stream.extend(b"\xF5SVLnoise that looks like the start of a frame");
        stream.extend(encode(&message(2)).unwrap());
        let mut d = Decoder::default();
        let mut got = Vec::new();
        for b in &stream {
            d.push(&[*b]);
            got.extend(all(&mut d));
        }
        let got: Vec<ToGuest> = got.into_iter().map(|i| if let Incoming::Payload(p) = i { parse(&p).unwrap() } else { panic!() }).collect();
        assert_eq!(got, [message(1), message(2)]);
        assert!(d.skipped > 0 && !d.waiting());
    }

    #[test]
    fn a_damaged_or_cut_frame_does_not_hide_the_next() {
        let (one, two) = (encode(&message(1)).unwrap(), encode(&message(2)).unwrap());
        for i in 0..one.len() {
            let mut bad = one.clone();
            bad[i] ^= 0x40;
            let mut d = Decoder::default();
            d.push(&bad);
            d.push(&two);
            assert_eq!(all(&mut d), [Incoming::Payload(two[HEADER..].to_vec())], "byte {i}");
            let mut d = Decoder::default();
            d.push(&one[..i]);
            d.push(&two);
            let mut got = all(&mut d);
            while got.is_empty() && d.waiting() {
                d.give_up();
                got = all(&mut d);
            }
            assert_eq!(got, [Incoming::Payload(two[HEADER..].to_vec())], "cut at {i}");
        }
    }

    #[test]
    fn versions_and_limits() {
        let mut other = encode(&message(1)).unwrap();
        other[4] = 9;
        let crc = crc32fast::hash(&other[..14]).to_le_bytes();
        other[14..18].copy_from_slice(&crc);
        let mut d = Decoder::default();
        d.push(&other);
        assert_eq!(all(&mut d), [Incoming::OtherVersion(9)]);
        assert!(encode(&vec![0u8; MAX_PAYLOAD + 1]).is_none());
        let mut long = postcard::to_stdvec(&message(1)).unwrap();
        long.push(0);
        assert!(parse::<ToGuest>(&long).is_none());
        assert_eq!(clip("añb".into(), 2), "a…");
    }

    #[test]
    fn garbage_never_panics() {
        let mut seed = 0x5EED_1234_u64;
        let mut random = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let good = encode(&FromGuest::Reply { id: 1, reply: Reply::ItemsDone { problems: vec!["x".into(); 9] } }).unwrap();
        for _ in 0..20_000 {
            let mut bytes = good.clone();
            for _ in 0..random() % 6 {
                let i = random() as usize % bytes.len();
                bytes[i] = random() as u8;
            }
            bytes.truncate(random() as usize % (bytes.len() + 1));
            let _ = parse::<FromGuest>(&bytes);
            let _ = parse::<FromGuest>(bytes.get(HEADER..).unwrap_or_default());
            let mut d = Decoder::default();
            d.push(&bytes);
            all(&mut d);
            assert!(d.buf.len() <= HEADER + MAX_PAYLOAD);
        }
    }
}
