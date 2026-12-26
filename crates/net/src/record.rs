//! What the guest does on the network, as a stream of events and, if wanted, a pcap file of its frames.
//!
//! The network thread only ever does `try_send`: when the reader falls behind, events are dropped and counted.
//! Everything kept or sent has a size limit, because a hostile guest chooses the contents.

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::frames::{PROTO_ICMP, PROTO_TCP, PROTO_UDP};
use crate::inspect::{self, Item};

const MAX_QUEUE: usize = 16 * 1024;
const MAX_PREVIEW: usize = 4096;
/// Flows of UDP, ICMP and the rest followed at a time.
const MAX_FLOWS: usize = 512;
const FLOW_IDLE: Duration = Duration::from_secs(60);
/// Datagrams of one flow whose contents are recorded; the others are only counted.
const DATAGRAMS: u32 = 8;
const MAX_NAMES: usize = 4096;
const MAX_ANSWERS: usize = 16;
const PCAP_SNAP: usize = 65_549;
const PCAP_QUEUE: usize = 4096;
const PCAP_QUEUE_BYTES: usize = 8 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    /// A TCP connection was established, or the first datagram of a flow was seen.
    Open,
    /// It did not get through; see `reason`.
    Refused,
    /// An HTTP request, once its body ended. `payload` has the start of the body.
    Http,
    /// A TLS ClientHello.
    Tls,
    /// Bytes sent by the guest that are not HTTP or TLS.
    Data,
    DnsQuery,
    DnsAnswer,
    /// The end, with the final byte counts.
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    Tcp,
    Udp,
    Icmp,
    /// Another IP protocol, by number.
    Other(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// The guest closed first.
    Guest,
    /// The other side closed first.
    Remote,
    /// Cut with a reset, an error or a timeout.
    Reset,
    /// Simulated internet: TLS is not intercepted, so the connection ends after the ClientHello.
    TlsNotIntercepted,
    /// No traffic for a while.
    Idle,
    /// Forgotten to make room for newer ones.
    Evicted,
    /// The network was turned off.
    Stopped,
    /// Not allowed by the settings, or not supported by this network (multicast, IPv6, fragments).
    Blocked,
    /// The real connection could not be made.
    Failed,
    /// Too many connections at once.
    Limit,
    /// The handshake was never completed.
    Abandoned,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HttpInfo {
    pub method: String,
    pub host: Option<String>,
    pub path: String,
    pub user_agent: Option<String>,
    pub content_type: Option<String>,
    pub body_bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TlsInfo {
    pub sni: Option<String>,
    /// Highest version offered.
    pub version: String,
    pub alpn: Vec<String>,
    /// Cipher suites and extensions in the order sent, which tells client programs apart.
    pub ciphers: Vec<u16>,
    pub extensions: Vec<u16>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DnsInfo {
    /// `A`, `TXT`... or `TYPE<n>`.
    pub query: String,
    /// Response code (0 = found, 3 = no such name); only in answers.
    pub code: Option<u8>,
    pub addresses: Vec<Ipv4Addr>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetEvent {
    /// Milliseconds since the start of the recording ([`RecordOptions::start`]).
    pub ms: u64,
    /// The same number in all the events of a connection or flow.
    pub flow: u64,
    pub kind: EventKind,
    pub protocol: Protocol,
    pub src: IpAddr,
    /// For ICMP echo, its identifier.
    pub src_port: u16,
    pub dst: IpAddr,
    pub dst_port: u16,
    /// The DNS name: the one asked for, or the one that led the guest to `dst`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http: Option<HttpInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls: Option<TlsInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dns: Option<DnsInfo>,
    /// Payload bytes from the guest so far.
    pub sent: u64,
    /// Payload bytes to the guest so far.
    pub received: u64,
    /// Start of what the guest sent; a hexadecimal string once serialized.
    #[serde(default, with = "hex", skip_serializing_if = "Vec::is_empty")]
    pub payload: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<Reason>,
}

mod hex {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};
    use std::fmt::Write;

    pub fn serialize<S: Serializer>(v: &[u8], s: S) -> Result<S::Ok, S::Error> {
        let mut t = String::with_capacity(v.len() * 2);
        for b in v {
            let _ = write!(t, "{b:02x}");
        }
        s.serialize_str(&t)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let t = String::deserialize(d)?;
        let digit = |c: u8| (c as char).to_digit(16).ok_or_else(|| D::Error::custom("not hexadecimal"));
        if t.len() % 2 != 0 {
            return Err(D::Error::custom("odd number of digits"));
        }
        t.as_bytes().chunks_exact(2).map(|c| Ok((digit(c[0])? << 4 | digit(c[1])?) as u8)).collect()
    }
}

// ---------------------------------------------------------------- recorder

#[derive(Clone, Debug)]
pub struct PcapOptions {
    /// Must not exist yet.
    pub path: PathBuf,
    /// The file never grows past this; later frames are only counted.
    pub max_bytes: u64,
}

#[derive(Clone, Debug)]
pub struct RecordOptions {
    /// Events that wait for the reader; past this they are dropped and counted. At most 16384.
    pub queue: usize,
    /// Bytes of payload per event, 16 to 4096.
    pub preview: usize,
    pub pcap: Option<PcapOptions>,
    /// What `ms` counts from, to share a clock with other recordings. Now, if not given.
    pub start: Option<Instant>,
}

impl Default for RecordOptions {
    fn default() -> Self {
        Self { queue: 4096, preview: 1024, pcap: None, start: None }
    }
}

#[derive(Debug, Default)]
struct Counters {
    /// Shared so that the flows of a guest that restarts, which gets a new network, have numbers of their own.
    flows: AtomicU64,
    dropped: AtomicU64,
    pcap_missed: AtomicU64,
    pcap_full: AtomicBool,
    pcap_waiting: AtomicUsize,
}

struct PcapFrame {
    at: Duration,
    len: usize,
    data: Vec<u8>,
}

/// The network's end of a recording: goes in [`crate::UserNetConfig::record`]. Clones write to the same recording.
#[derive(Clone, Debug)]
pub struct Recorder {
    start: Instant,
    preview: usize,
    events: SyncSender<NetEvent>,
    pcap: Option<SyncSender<PcapFrame>>,
    counters: Arc<Counters>,
}

/// The other end: whoever keeps or shows the events.
pub struct EventReader {
    events: Receiver<NetEvent>,
    counters: Arc<Counters>,
}

impl EventReader {
    /// Waits for the next event. `Disconnected` means that every [`Recorder`] is gone and nothing is left to read.
    pub fn next(&self, timeout: Duration) -> Result<NetEvent, RecvTimeoutError> {
        self.events.recv_timeout(timeout)
    }

    /// Events lost because this reader was behind.
    pub fn dropped(&self) -> u64 {
        self.counters.dropped.load(Ordering::Relaxed)
    }

    /// Frames missing from the pcap file: over its size limit, or the disk was behind.
    pub fn pcap_missed(&self) -> u64 {
        self.counters.pcap_missed.load(Ordering::Relaxed)
    }
}

impl Recorder {
    /// Fails only if the pcap file cannot be created.
    pub fn new(o: RecordOptions) -> io::Result<(Recorder, EventReader)> {
        let counters = Arc::new(Counters::default());
        let pcap = o.pcap.map(|p| start_pcap(&p.path, p.max_bytes, counters.clone())).transpose()?;
        let (events, reader) = sync_channel(o.queue.clamp(1, MAX_QUEUE));
        let start = o.start.unwrap_or_else(Instant::now);
        let preview = o.preview.clamp(16, MAX_PREVIEW);
        Ok((Recorder { start, preview, events, pcap, counters: counters.clone() }, EventReader { events: reader, counters }))
    }

    pub(crate) fn preview(&self) -> usize {
        self.preview
    }

    fn send(&self, e: NetEvent) {
        if self.events.try_send(e).is_err() {
            self.counters.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub(crate) fn frame(&self, frame: &[u8]) {
        let Some(pcap) = &self.pcap else { return };
        let c = &self.counters;
        let data = &frame[..frame.len().min(PCAP_SNAP)];
        let fits = !c.pcap_full.load(Ordering::Relaxed)
            && c.pcap_waiting.load(Ordering::Relaxed) + data.len() <= PCAP_QUEUE_BYTES;
        if fits {
            c.pcap_waiting.fetch_add(data.len(), Ordering::Relaxed);
            let at = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
            if pcap.try_send(PcapFrame { at, len: frame.len(), data: data.to_vec() }).is_ok() {
                return;
            }
            c.pcap_waiting.fetch_sub(data.len(), Ordering::Relaxed);
        }
        c.pcap_missed.fetch_add(1, Ordering::Relaxed);
    }
}

/// Creates the file and the thread that writes it, which ends with the last [`Recorder`].
fn start_pcap(path: &Path, max: u64, counters: Arc<Counters>) -> io::Result<SyncSender<PcapFrame>> {
    let mut file = BufWriter::new(File::create_new(path)?);
    let mut header = Vec::with_capacity(24);
    header.extend_from_slice(&0xA1B2_C3D4u32.to_le_bytes());
    header.extend_from_slice(&[2, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    header.extend_from_slice(&(PCAP_SNAP as u32).to_le_bytes());
    header.extend_from_slice(&1u32.to_le_bytes()); // Ethernet
    file.write_all(&header)?;
    file.flush()?;
    let (tx, rx) = sync_channel::<PcapFrame>(PCAP_QUEUE);
    thread::Builder::new().name("net-pcap".into()).spawn(move || {
        let mut written = header.len() as u64;
        let mut next = rx.recv().ok();
        while let Some(f) = next {
            counters.pcap_waiting.fetch_sub(f.data.len(), Ordering::Relaxed);
            let size = 16 + f.data.len() as u64;
            if counters.pcap_full.load(Ordering::Relaxed) || written + size > max {
                counters.pcap_full.store(true, Ordering::Relaxed);
                counters.pcap_missed.fetch_add(1, Ordering::Relaxed);
            } else {
                let mut h = [0u8; 16];
                h[..4].copy_from_slice(&(f.at.as_secs() as u32).to_le_bytes());
                h[4..8].copy_from_slice(&f.at.subsec_micros().to_le_bytes());
                h[8..12].copy_from_slice(&(f.data.len() as u32).to_le_bytes());
                h[12..].copy_from_slice(&(f.len as u32).to_le_bytes());
                if let Err(e) = file.write_all(&h).and_then(|_| file.write_all(&f.data)) {
                    log::warn!("net: pcap file: {e}");
                    counters.pcap_full.store(true, Ordering::Relaxed);
                }
                written += size;
            }
            // Whatever is waiting is written together; the file is complete whenever the network is quiet.
            next = rx.try_recv().ok().or_else(|| {
                let _ = file.flush();
                rx.recv().ok()
            });
        }
    })?;
    Ok(tx)
}

// ---------------------------------------------------------------- names

/// Which name led to which address, for a limited number of names.
#[derive(Default)]
pub(crate) struct Names {
    by_ip: HashMap<Ipv4Addr, String>,
    by_name: HashMap<String, Ipv4Addr>,
    order: VecDeque<Ipv4Addr>,
    next: u32,
}

impl Names {
    pub fn learn(&mut self, ip: Ipv4Addr, name: &str) {
        match self.by_ip.insert(ip, name.to_owned()) {
            Some(old) if old != name => {
                if self.by_name.get(&old) == Some(&ip) {
                    self.by_name.remove(&old);
                }
            }
            Some(_) => {}
            None => self.order.push_back(ip),
        }
        self.by_name.insert(name.to_owned(), ip);
        if self.order.len() > MAX_NAMES
            && let Some(old) = self.order.pop_front()
            && let Some(name) = self.by_ip.remove(&old)
            && self.by_name.get(&name) == Some(&old)
        {
            self.by_name.remove(&name);
        }
        // A name with many addresses keeps only its last one here, so this map is never the larger one.
        debug_assert!(self.by_name.len() <= self.by_ip.len());
    }

    pub fn name_of(&self, ip: Ipv4Addr) -> Option<&str> {
        self.by_ip.get(&ip).map(String::as_str)
    }

    /// The address of `name` in the simulated internet: always the same while it is remembered. They come from
    /// 198.18.0.0/15, which no real network uses, and take 131070 names to come around.
    pub fn address_for(&mut self, name: &str) -> Ipv4Addr {
        if let Some(ip) = self.by_name.get(name) {
            return *ip;
        }
        let ip = Ipv4Addr::from(u32::from(Ipv4Addr::new(198, 18, 0, 0)) + 1 + self.next);
        self.next = (self.next + 1) % 0x1_FFFE;
        self.learn(ip, name);
        ip
    }
}

// ---------------------------------------------------------------- flows

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct FlowKey {
    pub proto: u8,
    pub src: IpAddr,
    pub sport: u16,
    pub dst: IpAddr,
    pub dport: u16,
}

impl FlowKey {
    pub fn v4(proto: u8, src: Ipv4Addr, sport: u16, dst: Ipv4Addr, dport: u16) -> Self {
        Self { proto, src: src.into(), sport, dst: dst.into(), dport }
    }

    /// Key of an IPv6 packet, without its Ethernet header. Extension headers are not followed.
    pub fn v6(p: &[u8]) -> Option<Self> {
        let address = |at: usize| Some(IpAddr::from(Ipv6Addr::from(<[u8; 16]>::try_from(p.get(at..at + 16)?).ok()?)));
        let proto = *p.get(6)?;
        let port = |at: usize| match p.get(at..at + 2) {
            Some(b) if proto == PROTO_TCP || proto == PROTO_UDP => u16::from_be_bytes([b[0], b[1]]),
            _ => 0,
        };
        Some(Self { proto, src: address(8)?, sport: port(40), dst: address(24)?, dport: port(42) })
    }
}

struct Flow {
    id: u64,
    sent: u64,
    received: u64,
    last: Instant,
    data_left: u32,
    /// Only DNS so far: the queries and answers say it all.
    dns: bool,
}

/// One TCP connection being recorded.
pub(crate) struct TcpLog {
    id: u64,
    key: FlowKey,
    name: Option<String>,
    pub sent: u64,
    pub received: u64,
    /// The first one found is the good one.
    pub reason: Option<Reason>,
}

/// Turns what the NAT sees into events. Without a recorder it only keeps names.
pub(crate) struct Log {
    recorder: Option<Recorder>,
    pub names: Names,
    flows: HashMap<FlowKey, Flow>,
}

impl Log {
    pub fn new(recorder: Option<Recorder>) -> Self {
        Self { recorder, names: Names::default(), flows: HashMap::new() }
    }

    pub fn recorder(&self) -> Option<&Recorder> {
        self.recorder.as_ref()
    }

    pub fn frame(&self, frame: &[u8]) {
        if let Some(r) = &self.recorder {
            r.frame(frame);
        }
    }

    fn id(&self) -> u64 {
        self.recorder.as_ref().map_or(0, |r| r.counters.flows.fetch_add(1, Ordering::Relaxed) + 1)
    }

    fn name(&self, key: &FlowKey) -> Option<String> {
        let IpAddr::V4(ip) = key.dst else { return None };
        self.names.name_of(ip).map(str::to_owned)
    }

    fn emit(&self, key: &FlowKey, flow: u64, kind: EventKind, fill: impl FnOnce(&mut NetEvent)) {
        let Some(r) = &self.recorder else { return };
        let mut e = NetEvent {
            ms: Instant::now().saturating_duration_since(r.start).as_millis() as u64,
            flow,
            kind,
            protocol: match key.proto {
                PROTO_TCP => Protocol::Tcp,
                PROTO_UDP => Protocol::Udp,
                PROTO_ICMP => Protocol::Icmp,
                p => Protocol::Other(p),
            },
            src: key.src,
            src_port: key.sport,
            dst: key.dst,
            dst_port: key.dport,
            name: None,
            http: None,
            tls: None,
            dns: None,
            sent: 0,
            received: 0,
            payload: Vec::new(),
            reason: None,
        };
        fill(&mut e);
        r.send(e);
    }

    // ------------------------------------------------------------ UDP, ICMP and the rest

    /// A datagram from the guest. `blocked`: it goes nowhere.
    pub fn datagram(&mut self, key: FlowKey, data: &[u8], blocked: bool) {
        let Some(preview) = self.recorder.as_ref().map(Recorder::preview) else { return };
        let question = if key.proto == PROTO_UDP && key.dport == 53 { inspect::dns_question(data) } else { None };
        if !self.flows.contains_key(&key) {
            if self.flows.len() >= MAX_FLOWS
                && let Some(oldest) = self.flows.iter().min_by_key(|(_, f)| f.last).map(|(k, _)| *k)
            {
                self.end_flow(oldest, Reason::Evicted);
            }
            let id = self.id();
            let dns = question.is_some() && !blocked;
            if !dns {
                let name = self.name(&key);
                let kind = if blocked { EventKind::Refused } else { EventKind::Open };
                self.emit(&key, id, kind, |e| {
                    e.name = name;
                    e.reason = blocked.then_some(Reason::Blocked);
                });
            }
            let flow = Flow { id, sent: 0, received: 0, last: Instant::now(), data_left: DATAGRAMS, dns };
            self.flows.insert(key, flow);
        }
        let Some(f) = self.flows.get_mut(&key) else { return };
        f.sent += data.len() as u64;
        f.last = Instant::now();
        f.dns &= question.is_some();
        let (id, sent, received) = (f.id, f.sent, f.received);
        if let Some(q) = question {
            self.dns_query(&key, id, &q);
        } else if f.data_left > 0 && !data.is_empty() {
            f.data_left -= 1;
            let name = self.name(&key);
            self.emit(&key, id, EventKind::Data, |e| {
                (e.name, e.sent, e.received) = (name, sent, received);
                e.payload = data[..data.len().min(preview)].to_vec();
            });
        }
    }

    /// A datagram for the guest, which answers those of `key`.
    pub fn answer(&mut self, key: &FlowKey, data: &[u8]) {
        let Some(f) = self.flows.get_mut(key) else { return };
        f.received += data.len() as u64;
        f.last = Instant::now();
        let id = f.id;
        if key.dport == 53 {
            self.dns_answer(key, id, data);
        }
    }

    /// Like [`Log::answer`], when only the size is known.
    pub fn received(&mut self, key: &FlowKey, n: usize) {
        if let Some(f) = self.flows.get_mut(key) {
            f.received += n as u64;
        }
    }

    fn dns_query(&self, key: &FlowKey, id: u64, q: &inspect::Question) {
        self.emit(key, id, EventKind::DnsQuery, |e| {
            e.name = Some(q.name.clone());
            e.dns = Some(DnsInfo { query: q.type_name(), ..Default::default() });
        });
    }

    fn dns_answer(&mut self, key: &FlowKey, id: u64, data: &[u8]) {
        let Some((q, code, mut addresses)) = inspect::dns_addresses(data) else { return };
        addresses.truncate(MAX_ANSWERS);
        for ip in &addresses {
            self.names.learn(*ip, &q.name);
        }
        self.emit(key, id, EventKind::DnsAnswer, |e| {
            e.dns = Some(DnsInfo { query: q.type_name(), code: Some(code), addresses });
            e.name = Some(q.name);
        });
    }

    fn end_flow(&mut self, key: FlowKey, reason: Reason) {
        let Some(f) = self.flows.remove(&key) else { return };
        if f.dns {
            return;
        }
        let name = self.name(&key);
        self.emit(&key, f.id, EventKind::Close, |e| {
            (e.name, e.sent, e.received, e.reason) = (name, f.sent, f.received, Some(reason));
        });
    }

    pub fn expire(&mut self, now: Instant) {
        let old: Vec<_> =
            self.flows.iter().filter(|(_, f)| now.duration_since(f.last) > FLOW_IDLE).map(|(k, _)| *k).collect();
        for k in old {
            self.end_flow(k, Reason::Idle);
        }
    }

    pub fn end_all(&mut self) {
        for k in self.flows.keys().copied().collect::<Vec<_>>() {
            self.end_flow(k, Reason::Stopped);
        }
    }

    // ------------------------------------------------------------ TCP

    pub fn tcp_open(&mut self, key: FlowKey) -> Option<TcpLog> {
        self.recorder.as_ref()?;
        let t = TcpLog { id: self.id(), key, name: self.name(&key), sent: 0, received: 0, reason: None };
        self.tcp_event(&t, EventKind::Open, |_| {});
        Some(t)
    }

    pub fn tcp_refused(&mut self, key: FlowKey, reason: Reason) {
        if self.recorder.is_some() {
            let (id, name) = (self.id(), self.name(&key));
            self.emit(&key, id, EventKind::Refused, |e| (e.name, e.reason) = (name, Some(reason)));
        }
    }

    fn tcp_event(&self, t: &TcpLog, kind: EventKind, fill: impl FnOnce(&mut NetEvent)) {
        self.emit(&t.key, t.id, kind, |e| {
            (e.name, e.sent, e.received) = (t.name.clone(), t.sent, t.received);
            fill(e);
        });
    }

    pub fn tcp_item(&self, t: &TcpLog, item: &Item) {
        match item {
            Item::Continue => {}
            Item::Http(r) => self.tcp_event(t, EventKind::Http, |e| {
                e.http = Some(r.info.clone());
                e.payload = r.body.clone();
            }),
            Item::Tls(h) => self.tcp_event(t, EventKind::Tls, |e| e.tls = Some(h.clone())),
            Item::Data(d) => self.tcp_event(t, EventKind::Data, |e| e.payload = d.clone()),
        }
    }

    /// DNS over TCP in the simulated internet: the query, or the answer to it.
    pub fn tcp_dns(&mut self, t: &TcpLog, message: &[u8], answer: bool) {
        if answer {
            self.dns_answer(&t.key, t.id, message);
        } else if let Some(q) = inspect::dns_question(message) {
            self.dns_query(&t.key, t.id, &q);
        }
    }

    pub fn tcp_close(&self, t: &TcpLog) {
        self.tcp_event(t, EventKind::Close, |e| e.reason = Some(t.reason.unwrap_or(Reason::Reset)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_bounded_and_stable() {
        let mut n = Names::default();
        let first = n.address_for("a.example");
        assert_eq!(n.address_for("a.example"), first);
        assert!(crate::host::is_local_network(first));
        for i in 0..200_000 {
            let ip = n.address_for(&format!("{i}.example"));
            assert!([18, 19].contains(&ip.octets()[1]) && ip.octets()[0] == 198, "{ip}");
        }
        assert_eq!((n.by_ip.len(), n.by_name.len(), n.order.len()), (MAX_NAMES, MAX_NAMES, MAX_NAMES));
        // One name with many addresses, and one address with many names.
        for i in 0..10_000u32 {
            n.learn(Ipv4Addr::from(0x0900_0000 + i), "many.example");
            n.learn(Ipv4Addr::new(9, 9, 9, 9), &format!("alias{i}.example"));
        }
        assert!(n.by_ip.len() <= MAX_NAMES && n.by_name.len() <= MAX_NAMES && n.order.len() <= MAX_NAMES);
        assert_eq!(n.name_of(Ipv4Addr::new(9, 9, 9, 9)), Some("alias9999.example"));
    }
}
