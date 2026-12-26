//! Readers for what is visible in the guest's traffic: DNS questions, HTTP requests and TLS ClientHellos.
//! The input is hostile: every reader works on slices with checked bounds and keeps a limited amount.

use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use crate::record::{HttpInfo, TlsInfo};

/// Longest HTTP head or ClientHello that is waited for.
const HEAD_MAX: usize = 16 * 1024;
const MAX_LIST: usize = 128;
/// Data events per connection; what comes after is only counted.
const DATA_EVENTS: u32 = 64;
/// Data that does not fill an event is reported after this long without more.
const QUIET: Duration = Duration::from_secs(1);
/// The same for what may still become a request or a ClientHello.
const QUIET_HEAD: Duration = Duration::from_secs(10);

struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n)?;
        self.0 = b;
        Some(a)
    }
    fn u8(&mut self) -> Option<usize> {
        Some(self.take(1)?[0] as usize)
    }
    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_be_bytes([b[0], b[1]]))
    }
    /// A block preceded by its length in two bytes.
    fn block(&mut self) -> Option<Cursor<'a>> {
        let n = self.u16()?;
        self.take(n as usize).map(Cursor)
    }
}

fn text(b: &[u8], max: usize) -> String {
    String::from_utf8_lossy(&b[..b.len().min(max)]).into_owned()
}

// ---------------------------------------------------------------- DNS

/// The first question of a DNS message.
pub struct Question {
    /// Lower case, without the final dot; odd bytes as `\ddd`.
    pub name: String,
    pub kind: u16,
    /// Where the question ends in the message.
    pub end: usize,
}

impl Question {
    pub fn type_name(&self) -> String {
        let known = match self.kind {
            1 => "A",
            2 => "NS",
            5 => "CNAME",
            6 => "SOA",
            12 => "PTR",
            15 => "MX",
            16 => "TXT",
            28 => "AAAA",
            33 => "SRV",
            65 => "HTTPS",
            255 => "ANY",
            n => return format!("TYPE{n}"),
        };
        known.into()
    }
}

pub fn dns_question(m: &[u8]) -> Option<Question> {
    if m.len() < 12 || u16::from_be_bytes([m[4], m[5]]) == 0 {
        return None;
    }
    let mut c = Cursor(&m[12..]);
    let mut name = String::new();
    let mut wire = 0;
    loop {
        let n = c.u8()?;
        if n == 0 {
            break;
        }
        wire += n + 1;
        // Longer labels are reserved or pointers, which have nothing to point to in the first name.
        if n > 63 || wire > 254 {
            return None;
        }
        if !name.is_empty() {
            name.push('.');
        }
        for b in c.take(n)? {
            match b {
                b'.' | b'\\' => name.extend(['\\', *b as char]),
                0x21..0x7F => name.push(b.to_ascii_lowercase() as char),
                _ => name.push_str(&format!("\\{b:03}")),
            }
        }
    }
    let kind = c.u16()?;
    c.u16()?;
    Some(Question { name, kind, end: m.len() - c.0.len() })
}

/// The question of a DNS response, its code and the IPv4 addresses it gives.
pub fn dns_addresses(m: &[u8]) -> Option<(Question, u8, Vec<Ipv4Addr>)> {
    let q = dns_question(m)?;
    if m[2] & 0x80 == 0 || m[5] != 1 || m[4] != 0 {
        return None;
    }
    let mut out = Vec::new();
    let mut c = Cursor(&m[q.end..]);
    for _ in 0..u16::from_be_bytes([m[6], m[7]]).min(64) {
        let Some((kind, data)) = dns_record(&mut c) else { break };
        if let (1, &[a, b, c, d]) = (kind, data) {
            out.push(Ipv4Addr::new(a, b, c, d));
        }
    }
    let code = m[3] & 0xF;
    Some((q, code, out))
}

fn dns_record<'a>(c: &mut Cursor<'a>) -> Option<(u16, &'a [u8])> {
    loop {
        match c.u8()? {
            0 => break,
            n if n >= 0xC0 => {
                c.u8()?;
                break;
            }
            n => c.take(n)?,
        };
    }
    let kind = c.u16()?;
    c.take(6)?; // class, time to live
    Some((kind, c.block()?.0))
}

// ---------------------------------------------------------------- TLS

enum Found<T> {
    /// And how many bytes it took.
    Yes(T, usize),
    More,
    No,
}

fn client_hello(b: &[u8]) -> Found<TlsInfo> {
    // The message may be split over several records.
    let mut message = Vec::new();
    let mut c = Cursor(b);
    loop {
        if c.0.first().is_some_and(|t| *t != 0x16) || c.0.get(1).is_some_and(|v| *v != 3) {
            return Found::No;
        }
        let Some(part) = c.take(3).and_then(|_| c.block()) else { return Found::More };
        if part.0.is_empty() {
            return Found::No;
        }
        message.extend_from_slice(part.0);
        if message[0] != 1 {
            return Found::No;
        }
        if let [_, h, m, l, body @ ..] = &message[..] {
            let len = u32::from_be_bytes([0, *h, *m, *l]) as usize;
            if len > HEAD_MAX {
                return Found::No;
            }
            if let Some(body) = body.get(..len) {
                return match hello_body(body) {
                    Some(h) => Found::Yes(h, b.len() - c.0.len()),
                    None => Found::No,
                };
            }
        }
    }
}

fn hello_body(b: &[u8]) -> Option<TlsInfo> {
    let mut c = Cursor(b);
    let mut version = c.u16()?;
    c.take(32)?; // random
    let session = c.u8()?;
    c.take(session)?;
    let mut info = TlsInfo::default();
    let mut ciphers = c.block()?;
    while let (Some(s), true) = (ciphers.u16(), info.ciphers.len() < MAX_LIST) {
        info.ciphers.push(s);
    }
    let compression = c.u8()?;
    c.take(compression)?;
    let mut extensions = c.block().unwrap_or(Cursor(&[]));
    while let (Some(kind), Some(mut data), true) = (extensions.u16(), extensions.block(), info.extensions.len() < MAX_LIST) {
        info.extensions.push(kind);
        match kind {
            0 => {
                if let Some(mut list) = data.block()
                    && list.u8() == Some(0)
                    && let Some(name) = list.block()
                {
                    info.sni = Some(text(name.0, 255));
                }
            }
            16 => {
                let mut list = data.block().unwrap_or(Cursor(&[]));
                while let (Some(n), true) = (list.u8(), info.alpn.len() < 8) {
                    let Some(p) = list.take(n) else { break };
                    info.alpn.push(text(p, 255));
                }
            }
            43 => {
                data.u8();
                while let Some(v) = data.u16() {
                    // Values like 0x7A7A are noise that browsers add on purpose.
                    if v & 0x0F0F != 0x0A0A && v >> 8 == 3 {
                        version = version.max(v);
                    }
                }
            }
            _ => {}
        }
    }
    info.version = match version {
        0x0300 => "SSL 3.0".into(),
        0x0301..=0x0304 => format!("TLS 1.{}", version - 0x0301),
        v => format!("0x{v:04x}"),
    };
    Some(info)
}

// ---------------------------------------------------------------- HTTP

pub struct Request {
    pub info: HttpInfo,
    /// Start of the body.
    pub body: Vec<u8>,
    pub keep_alive: bool,
    /// The client asked for JSON.
    pub json: bool,
}

struct Head {
    request: Request,
    /// None: chunked.
    length: Option<u64>,
    expects: bool,
}

fn request_head(b: &[u8]) -> Found<Head> {
    let mut at = 0;
    let mut line = || {
        let n = b[at..].iter().position(|c| *c == b'\n')?;
        let l = &b[at..at + n];
        at += n + 1;
        Some((l.strip_suffix(b"\r").unwrap_or(l), at))
    };
    let method_len = b.iter().take_while(|c| c.is_ascii_uppercase()).count();
    if method_len > 20 || b.get(method_len).is_some_and(|c| *c != b' ') || (method_len == 0 && !b.is_empty()) {
        return Found::No;
    }
    let Some((first, _)) = line() else { return Found::More };
    let mut parts = first.splitn(3, |c| *c == b' ');
    let (Some(method), Some(path), Some(version)) = (parts.next(), parts.next(), parts.next()) else { return Found::No };
    if !version.starts_with(b"HTTP/1.") {
        return Found::No;
    }
    let info = HttpInfo { method: text(method, 20), path: text(path, 2048), ..Default::default() };
    let request = Request { info, body: Vec::new(), keep_alive: version != b"HTTP/1.0", json: false };
    let mut head = Head { request, length: Some(0), expects: false };
    loop {
        let Some((l, end)) = line() else { return Found::More };
        if l.is_empty() {
            return Found::Yes(head, end);
        }
        let Some(colon) = l.iter().position(|c| *c == b':') else { continue };
        let (name, value) = (l[..colon].trim_ascii(), l[colon + 1..].trim_ascii());
        let has = |word: &str| text(value, 1024).to_ascii_lowercase().contains(word);
        let r = &mut head.request;
        match name.to_ascii_lowercase().as_slice() {
            b"host" => r.info.host = Some(text(value, 255)),
            b"user-agent" => r.info.user_agent = Some(text(value, 1024)),
            b"content-type" => r.info.content_type = Some(text(value, 255)),
            b"accept" => r.json = has("json"),
            b"connection" => r.keep_alive = !has("close") && (r.keep_alive || has("keep-alive")),
            b"expect" => head.expects = has("100-continue"),
            b"transfer-encoding" if has("chunked") => head.length = None,
            b"content-length" if head.length.is_some() => head.length = Some(text(value, 32).parse().unwrap_or(0)),
            _ => {}
        }
    }
}

// ---------------------------------------------------------------- a connection

/// Something found in what the guest sent over a connection.
pub enum Item {
    /// A request whose body ended.
    Http(Request),
    /// The client waits for a "100 Continue" before sending the body.
    Continue,
    Tls(TlsInfo),
    Data(Vec<u8>),
}

enum Left {
    Bytes(u64),
    ChunkSize(Vec<u8>),
    Chunk(u64),
    /// Bytes in the line being read; an empty one ends the request.
    Trailer(usize),
}

enum State {
    /// Between requests, or at the start.
    Start,
    Body(Box<Request>, Left),
    Raw,
    /// Encrypted, or enough was reported.
    Opaque,
}

/// Follows one direction of a TCP connection, whatever the size of the pieces it comes in.
pub struct Inspector {
    state: State,
    buf: Vec<u8>,
    preview: usize,
    data_left: u32,
    last: Instant,
}

impl Inspector {
    /// `preview`: most bytes of data or body reported at once (at least 1).
    pub fn new(preview: usize) -> Self {
        Self { state: State::Start, buf: Vec::new(), preview: preview.max(1), data_left: DATA_EVENTS, last: Instant::now() }
    }

    pub fn feed(&mut self, mut data: &[u8], now: Instant, emit: &mut dyn FnMut(Item)) {
        self.last = now;
        while !data.is_empty() {
            let used = match self.state {
                State::Opaque => return,
                State::Raw => return self.raw(data, emit),
                State::Start => self.start(data, emit),
                State::Body(..) => self.body(data, emit),
            };
            data = &data[used..];
        }
    }

    /// Reports data that has been waiting for more.
    pub fn tick(&mut self, now: Instant, emit: &mut dyn FnMut(Item)) {
        let quiet = if matches!(self.state, State::Start) { QUIET_HEAD } else { QUIET };
        if !self.buf.is_empty() && now.saturating_duration_since(self.last) >= quiet {
            self.flush(emit);
        }
    }

    /// The connection ended: reports whatever was incomplete.
    pub fn finish(&mut self, emit: &mut dyn FnMut(Item)) {
        self.flush(emit);
        if let State::Body(r, _) = std::mem::replace(&mut self.state, State::Opaque) {
            emit(Item::Http(*r));
        }
    }

    fn flush(&mut self, emit: &mut dyn FnMut(Item)) {
        if matches!(self.state, State::Start) && !self.buf.is_empty() {
            let b = std::mem::take(&mut self.buf);
            self.state = State::Raw;
            self.raw(&b, emit);
        }
        if !self.buf.is_empty() {
            self.data(emit);
        }
    }

    fn data(&mut self, emit: &mut dyn FnMut(Item)) {
        emit(Item::Data(std::mem::take(&mut self.buf)));
        self.data_left -= 1;
        if self.data_left == 0 {
            self.state = State::Opaque;
        }
    }

    fn raw(&mut self, mut data: &[u8], emit: &mut dyn FnMut(Item)) {
        while !data.is_empty() && matches!(self.state, State::Raw) {
            let (now, later) = data.split_at(data.len().min(self.preview - self.buf.len()));
            self.buf.extend_from_slice(now);
            data = later;
            if self.buf.len() == self.preview {
                self.data(emit);
            }
        }
    }

    /// Looks for the start of something known. Returns the bytes of `data` used.
    fn start(&mut self, data: &[u8], emit: &mut dyn FnMut(Item)) -> usize {
        let had = self.buf.len();
        let taken = data.len().min(HEAD_MAX - had);
        if had > 0 {
            self.buf.extend_from_slice(&data[..taken]);
        }
        let view = if had > 0 { &self.buf[..] } else { &data[..taken] };
        let full = view.len() == HEAD_MAX;
        let more = if view[0] == 0x16 {
            match client_hello(view) {
                Found::Yes(h, n) => {
                    self.buf = Vec::new();
                    self.state = State::Opaque;
                    emit(Item::Tls(h));
                    return n.saturating_sub(had);
                }
                Found::More => true,
                Found::No => false,
            }
        } else {
            match request_head(view) {
                Found::Yes(h, n) => {
                    self.buf = Vec::new();
                    if h.expects && h.length != Some(0) {
                        emit(Item::Continue);
                    }
                    match h.length {
                        Some(0) => emit(Item::Http(h.request)),
                        Some(n) => self.state = State::Body(Box::new(h.request), Left::Bytes(n)),
                        None => self.state = State::Body(Box::new(h.request), Left::ChunkSize(Vec::new())),
                    }
                    return n.saturating_sub(had);
                }
                Found::More => true,
                Found::No => false,
            }
        };
        if more && !full {
            if had == 0 {
                self.buf = data[..taken].to_vec();
            }
            return taken;
        }
        self.state = State::Raw;
        if had == 0 {
            return 0;
        }
        let b = std::mem::take(&mut self.buf);
        self.raw(&b, emit);
        taken
    }

    fn body(&mut self, data: &[u8], emit: &mut dyn FnMut(Item)) -> usize {
        let State::Body(r, left) = &mut self.state else { return 0 };
        let mut keep = |b: &[u8]| {
            r.info.body_bytes = r.info.body_bytes.saturating_add(b.len() as u64);
            let room = self.preview.saturating_sub(r.body.len());
            r.body.extend_from_slice(&b[..b.len().min(room)]);
        };
        let clip = |n: u64| usize::try_from(n).unwrap_or(usize::MAX).min(data.len());
        let mut over = false;
        let used = match left {
            Left::Bytes(n) => {
                let k = clip(*n);
                keep(&data[..k]);
                *n -= k as u64;
                over = *n == 0;
                k
            }
            Left::ChunkSize(line) => {
                if data[0] != b'\n' {
                    // Extensions after the size are not needed.
                    if line.len() < 64 {
                        line.push(data[0]);
                    }
                } else if !line.trim_ascii().is_empty() {
                    let digits = line.split(|c| *c == b';').next().unwrap_or(&[]).trim_ascii();
                    match std::str::from_utf8(digits).ok().and_then(|s| u64::from_str_radix(s, 16).ok()) {
                        Some(0) => *left = Left::Trailer(0),
                        Some(n) => *left = Left::Chunk(n),
                        None => over = true,
                    }
                } // else: the line end after the previous chunk
                1
            }
            Left::Chunk(n) => {
                let k = clip(*n);
                keep(&data[..k]);
                *n -= k as u64;
                if *n == 0 {
                    *left = Left::ChunkSize(Vec::new());
                }
                k
            }
            Left::Trailer(n) => {
                match data[0] {
                    b'\n' if *n == 0 => over = true,
                    b'\n' => *n = 0,
                    b'\r' => {}
                    _ => *n = 1,
                }
                1
            }
        };
        if over && let State::Body(r, _) = std::mem::replace(&mut self.state, State::Start) {
            emit(Item::Http(*r));
        }
        used
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A ClientHello in one record.
    pub fn hello(sni: &str) -> Vec<u8> {
        let mut ext = Vec::new();
        let mut add = |kind: u16, data: &[u8]| {
            ext.extend_from_slice(&kind.to_be_bytes());
            ext.extend_from_slice(&(data.len() as u16).to_be_bytes());
            ext.extend_from_slice(data);
        };
        let n = sni.len() as u16;
        let mut name = (n + 3).to_be_bytes().to_vec();
        name.push(0);
        name.extend_from_slice(&n.to_be_bytes());
        name.extend_from_slice(sni.as_bytes());
        add(0, &name);
        add(16, b"\x00\x0c\x02h2\x08http/1.1");
        add(43, &[6, 0x7A, 0x7A, 3, 4, 3, 3]);
        let mut body = vec![3, 3];
        body.extend_from_slice(&[9; 32]);
        body.extend_from_slice(&[0, 0, 4, 0x13, 1, 0x13, 2, 1, 0]);
        body.extend_from_slice(&(ext.len() as u16).to_be_bytes());
        body.extend_from_slice(&ext);
        let mut message = vec![1];
        message.extend_from_slice(&(body.len() as u32).to_be_bytes()[1..]);
        message.extend_from_slice(&body);
        let mut record = vec![0x16, 3, 1];
        record.extend_from_slice(&(message.len() as u16).to_be_bytes());
        record.extend_from_slice(&message);
        record
    }

    fn run(data: &[u8], piece: usize) -> Vec<String> {
        let mut out = Vec::new();
        let mut i = Inspector::new(16);
        let mut emit = |item: Item| {
            out.push(match item {
                Item::Http(r) => format!(
                    "{} {} {} {}:{}",
                    r.info.method,
                    r.info.host.unwrap_or_default(),
                    r.info.path,
                    r.info.body_bytes,
                    String::from_utf8_lossy(&r.body)
                ),
                Item::Continue => "continue".into(),
                Item::Tls(h) => format!("tls {} {} {}", h.sni.unwrap_or_default(), h.version, h.alpn.join(",")),
                Item::Data(d) => String::from_utf8_lossy(&d).into_owned(),
            })
        };
        for p in data.chunks(piece) {
            i.feed(p, Instant::now(), &mut emit);
        }
        i.finish(&mut emit);
        out
    }

    #[test]
    fn requests_are_read_in_pieces_of_any_size() {
        let two = b"GET /a?b HTTP/1.1\r\nHost: x.test\r\n\r\nPOST /up HTTP/1.1\r\nhost: y.test\r\nExpect: 100-continue\r\nContent-Length: 20\r\n\r\n01234567890123456789\
            PUT /c HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n3;x=y\r\nabc\r\nA\r\n0123456789\r\n0\r\nT: v\r\n\r\nGET / HTTP/1.0\n\n";
        let connect = [b"CONNECT z.test:443 HTTP/1.1\r\n\r\n".as_slice(), &hello("z.test"), b"secret"].concat();
        for piece in [1, 2, 7, 64, 10_000] {
            assert_eq!(
                run(two, piece),
                ["GET x.test /a?b 0:", "continue", "POST y.test /up 20:0123456789012345", "PUT  /c 13:abc0123456789", "GET  / 0:"]
            );
            assert_eq!(run(&connect, piece), ["CONNECT  z.test:443 0:", "tls z.test TLS 1.3 h2,http/1.1"]);
            assert_eq!(run(b"EHLO me\r\nsomething else", piece), ["EHLO me\r\nsomethi", "ng else"]);
            assert_eq!(run(b"\x00\x01", piece), ["\0\x01"]);
            assert_eq!(run(b"POST / HTTP/1.1\r\nContent-Length: 9\r\n\r\ncut", piece), ["POST  / 3:cut"]);
        }
        // A head that never ends, and data without end.
        assert_eq!(run(&[b'A'; 100_000], 1000).len(), DATA_EVENTS as usize);
        assert_eq!(run(&[b"GET / HTTP/1.1\r\n".as_slice(), &[b'x'; 100_000]].concat(), 1000).len(), DATA_EVENTS as usize);
    }

    #[test]
    fn dns_messages() {
        let mut m = b"\x12\x34\x81\x80\x00\x01\x00\x02\x00\x00\x00\x00\x03WWW\x04te.t\x00\x00\x01\x00\x01".to_vec();
        let end = m.len();
        m.extend_from_slice(b"\xc0\x0c\x00\x05\x00\x01\x00\x00\x00\x09\x00\x02\xc0\x0c");
        m.extend_from_slice(b"\xc0\x0c\x00\x01\x00\x01\x00\x00\x00\x09\x00\x04\x01\x02\x03\x04");
        let (q, code, ips) = dns_addresses(&m).unwrap();
        assert_eq!((q.name.as_str(), q.end, q.type_name().as_str(), code), ("www.te\\.t", end, "A", 0));
        assert_eq!(ips, [Ipv4Addr::new(1, 2, 3, 4)]);
        for n in 0..m.len() {
            assert_eq!(dns_question(&m[..n]).is_some(), n >= end);
            let _ = dns_addresses(&m[..n]);
        }
        // A name that is a pointer to itself.
        assert!(dns_question(b"\x12\x34\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\xc0\x0c\x00\x01\x00\x01").is_none());
    }
}
