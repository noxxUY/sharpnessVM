//! User-mode networking (slirp-style NAT). Guest Ethernet frames go in through
//! [`UserNet::receive`]; frames for the guest come out of [`UserNet::take_tx`].
//!
//! * TCP: the guest's SYN is held while a host `TcpStream` connects, then smoltcp
//!   (any-IP mode, one listener per destination) terminates the guest side and a pump
//!   moves bytes both ways with smoltcp's windows providing back-pressure.
//! * UDP (incl. DNS to the virtual resolver) and ICMP echo are NATed by hand.
//! * DHCP is answered by [`crate::dhcp`].
//! * With [`UserNetConfig::simulated`] the other side of everything is [`crate::sim`] and [`Outside`] is closed: no
//!   socket of this PC is ever opened.
//! * With [`UserNetConfig::record`] what the guest does is reported by [`crate::record`].

use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpStream as StdTcpStream};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use devices::virtio::{VirtioHandle, VirtioPci};
use devices::{irq::InterruptSink, mem::GuestMemoryAccess};
use mio::net::{TcpListener, TcpStream, UdpSocket};
use mio::{Events, Interest, Poll, Token, Waker};
use smoltcp::iface::{Config, Interface, PollResult, SocketHandle, SocketSet};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::tcp;
use smoltcp::time::Instant as SmolInstant;
use smoltcp::wire::{EthernetAddress, HardwareAddress, IpAddress, IpCidr, IpListenEndpoint};

use crate::dhcp::{self, DhcpParams};
use crate::e1000e::{Core, E1000e, RxOutcome};
use crate::frames::{self, Endpoints, PROTO_ICMP, PROTO_TCP, PROTO_UDP};
use crate::host::{self, Outside};
use crate::inspect::{Inspector, Item};
use crate::record::{FlowKey, Log, Reason, Recorder, TcpLog};
use crate::sim::{self, Service};
use crate::virtio_net::{FrameBackend, VirtioNet};

const ETHERTYPE_ARP: u16 = 0x0806;
const ETHERTYPE_IPV6: u16 = 0x86DD;

const TOKEN_WAKER: Token = Token(0);
const KIND_SHIFT: usize = 56;
const KIND_TCP: usize = 1;
const KIND_UDP: usize = 2;
const KIND_FWD: usize = 3;

const MAX_TCP_CONNS: usize = 1024;
const MAX_UDP_FLOWS: usize = 512;
const TCP_BUF: usize = 256 * 1024;
/// Simulated connections are cheap to make for the guest, so they are smaller, and the quietest gives way to a new one.
const MAX_SIM_CONNS: usize = 256;
const SIM_TCP_BUF: usize = 16 * 1024;
/// How long the guest has to close its side after a simulated service closed.
const SIM_CLOSE_TIMEOUT: Duration = Duration::from_secs(10);
const UDP_IDLE: Duration = Duration::from_secs(60);
const DNS_IDLE: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const ESTABLISH_TIMEOUT: Duration = Duration::from_secs(15);
const OUT_LIMIT: usize = 512;
const MAX_GUEST_QUEUE: usize = 4096;
const RX_HIGH_WATER: usize = 256;
const MAX_PINGS: usize = 16;
/// Frames copied to an e1000e receive ring per lock hold.
const E1000E_RX_BATCH: usize = 64;
/// Guest frames accepted while its replies pile up; past this, the rest wait in the guest's ring or are dropped.
const MAX_BACKLOG: usize = 1024;
const MAX_BACKLOG_BYTES: usize = 16 << 20;
/// Largest frame taken from the guest: an IPv4 packet of the maximum size with its Ethernet header.
const MAX_FRAME: usize = frames::ETH_HDR + 0xFFFF;
/// Datagrams read per flow before the others, and the guest, get their turn.
const UDP_BATCH: usize = 64;
/// Interrupt delays shorter than this are waited for without sleeping (the poll timeout has 1 ms steps).
const E1000E_SPIN: Duration = Duration::from_millis(1);

/// Host→guest port forward (TCP only).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostFwd {
    /// Address the host listens on, e.g. `127.0.0.1:2222`.
    pub host: SocketAddr,
    /// Port inside the guest the connection is forwarded to.
    pub guest_port: u16,
}

/// UserNet network settings.
#[derive(Clone, Debug)]
pub struct UserNetConfig {
    /// MAC address of the guest NIC.
    pub mac: [u8; 6],
    /// MAC address the virtual gateway answers with.
    pub gateway_mac: [u8; 6],
    pub guest_ip: Ipv4Addr,
    pub gateway: Ipv4Addr,
    pub dns: Ipv4Addr,
    pub hostfwd: Vec<HostFwd>,
    /// Whether the guest may connect to the programs of this PC. Port forwards and DNS work either way.
    pub host_access: bool,
    /// Whether the guest may connect to the other devices of the networks this PC is in. DNS works either way.
    pub lan_access: bool,
    /// Use this upstream resolver instead of the host's (tests, overrides).
    pub dns_upstream: Option<SocketAddr>,
    /// Simulated internet, to analyze malware: every name exists and every server answers, but nothing leaves the VM.
    /// `hostfwd`, `host_access`, `lan_access` and `dns_upstream` have no effect.
    pub simulated: bool,
    /// Where to report what the guest does.
    pub record: Option<Recorder>,
}

impl Default for UserNetConfig {
    fn default() -> Self {
        Self {
            mac: [0x02, 0x53, 0x56, 0x4d, 0, 1],
            gateway_mac: [0x52, 0x55, 0x0a, 0x00, 0x02, 0x02],
            guest_ip: Ipv4Addr::new(10, 0, 2, 15),
            gateway: Ipv4Addr::new(10, 0, 2, 2),
            dns: Ipv4Addr::new(10, 0, 2, 3),
            hostfwd: Vec::new(),
            host_access: true,
            lan_access: true,
            dns_upstream: None,
            simulated: false,
            record: None,
        }
    }
}

fn start() -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    *START.get_or_init(Instant::now)
}

fn smol_now() -> SmolInstant {
    SmolInstant::from_millis(start().elapsed().as_millis() as i64)
}

// ---------------------------------------------------------------- smoltcp device

struct StackDevice {
    /// Goes before the others, whatever else is waiting. See [`UserNet::deliver_syn`].
    first: Option<Vec<u8>>,
    incoming: VecDeque<Vec<u8>>,
    /// Memory held by `incoming`.
    incoming_bytes: usize,
    outgoing: VecDeque<Vec<u8>>,
}

struct RxTok(Vec<u8>);
struct TxTok<'a>(&'a mut VecDeque<Vec<u8>>);

impl RxToken for RxTok {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}
impl TxToken for TxTok<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut b = vec![0; len];
        let r = f(&mut b);
        self.0.push_back(b);
        r
    }
}
impl StackDevice {
    fn push(&mut self, frame: Vec<u8>) {
        self.incoming_bytes += frame.capacity();
        self.incoming.push_back(frame);
    }
}
impl Device for StackDevice {
    type RxToken<'a> = RxTok;
    type TxToken<'a> = TxTok<'a>;
    fn receive(&mut self, _t: SmolInstant) -> Option<(RxTok, TxTok<'_>)> {
        if let Some(f) = self.first.take() {
            return Some((RxTok(f), TxTok(&mut self.outgoing)));
        }
        if self.outgoing.len() >= OUT_LIMIT {
            return None;
        }
        let f = self.incoming.pop_front()?;
        self.incoming_bytes -= f.capacity();
        Some((RxTok(f), TxTok(&mut self.outgoing)))
    }
    fn transmit(&mut self, _t: SmolInstant) -> Option<TxTok<'_>> {
        if self.outgoing.len() >= OUT_LIMIT {
            return None;
        }
        Some(TxTok(&mut self.outgoing))
    }
    fn capabilities(&self) -> DeviceCapabilities {
        let mut c = DeviceCapabilities::default();
        c.medium = Medium::Ethernet;
        c.max_transmission_unit = 1514;
        c
    }
}

// ---------------------------------------------------------------- tables

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct TcpKey {
    src: Ipv4Addr,
    sport: u16,
    dst: Ipv4Addr,
    dport: u16,
}

impl TcpKey {
    fn flow(&self) -> FlowKey {
        FlowKey::v4(PROTO_TCP, self.src, self.sport, self.dst, self.dport)
    }
}

/// Who the guest is talking to.
enum Peer {
    Host(TcpStream),
    Simulated(Box<Service>),
}

/// What is known of a connection that is being recorded or simulated.
struct Watch {
    inspector: Inspector,
    log: Option<TcpLog>,
}

impl Watch {
    /// Bytes from the guest.
    fn sent(&mut self, data: &[u8], now: Instant, log: &Log, service: Option<&mut Service>) {
        let Self { inspector, log: tcp } = self;
        if let Some(t) = tcp {
            t.sent += data.len() as u64;
        }
        inspector.feed(data, now, &mut Self::report(tcp, log, service));
    }

    fn report(tcp: &Option<TcpLog>, log: &Log, mut service: Option<&mut Service>) -> impl FnMut(Item) {
        move |item| {
            if let Some(t) = tcp {
                log.tcp_item(t, &item);
            }
            if let Some(s) = &mut service {
                s.item(&item);
            }
        }
    }

    fn received(&mut self, n: usize) {
        if let Some(t) = &mut self.log {
            t.received += n as u64;
        }
    }

    fn because(&mut self, reason: Reason) {
        if let Some(t) = &mut self.log {
            t.reason.get_or_insert(reason);
        }
    }

    fn end(mut self, log: &Log) {
        self.inspector.finish(&mut Self::report(&self.log, log, None));
        if let Some(t) = &self.log {
            log.tcp_close(t);
        }
    }
}

struct TcpConn {
    handle: SocketHandle,
    id: usize,
    peer: Peer,
    watch: Option<Watch>,
    /// Last time the guest sent something (simulated connections only).
    last: Instant,
    started: Instant,
    established: bool,
    host_read_open: bool,
    host_write_open: bool,
    want_read: bool,
    write_blocked: bool,
    dead: bool,
}

impl TcpConn {
    fn new(handle: SocketHandle, id: usize, peer: Peer) -> Self {
        Self {
            handle,
            id,
            peer,
            watch: None,
            last: Instant::now(),
            started: Instant::now(),
            established: false,
            host_read_open: true,
            host_write_open: true,
            want_read: true,
            write_blocked: false,
            dead: false,
        }
    }

    fn because(&mut self, reason: Reason) {
        if let Some(w) = &mut self.watch {
            w.because(reason);
        }
    }

    /// Whether nothing is left to do now that the guest's side is over. What the guest sent before closing may still
    /// wait for a slow host peer.
    fn finished(&self, sock: &tcp::Socket) -> bool {
        match sock.state() {
            tcp::State::Closed if !self.established => true, // the guest refused the connection
            tcp::State::Closed | tcp::State::TimeWait => {
                self.established && (sock.recv_queue() == 0 || !self.host_write_open)
            }
            _ => false,
        }
    }
}

struct PendingConnect {
    frame: Vec<u8>,
    seq: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct UdpKey {
    src: Ipv4Addr,
    sport: u16,
    dst: Ipv4Addr,
    dport: u16,
}

struct UdpFlow {
    sock: UdpSocket,
    key: UdpKey,
    last: Instant,
    idle: Duration,
    want_read: bool,
}

struct Forward {
    listener: TcpListener,
    guest_port: u16,
    ready: bool,
}

enum Done {
    Connect { key: TcpKey, result: io::Result<StdTcpStream> },
    Pong { key: FlowKey, message: usize, frames: Vec<Vec<u8>> },
}

/// The user-mode NAT engine. Not thread-safe; owned by one worker thread.
pub struct UserNet {
    config: UserNetConfig,
    outside: Outside,
    log: Log,
    poll: Poll,
    waker: Arc<Waker>,
    iface: Interface,
    device: StackDevice,
    sockets: SocketSet<'static>,
    pending_in: VecDeque<Vec<u8>>,
    out: VecDeque<Vec<u8>>,
    conns: HashMap<TcpKey, TcpConn>,
    tcp_tokens: HashMap<usize, TcpKey>,
    pending: HashMap<TcpKey, PendingConnect>,
    udp: HashMap<UdpKey, UdpFlow>,
    udp_tokens: HashMap<usize, UdpKey>,
    forwards: Vec<Forward>,
    done_tx: Sender<Done>,
    done_rx: Receiver<Done>,
    next_id: usize,
    next_port: u16,
    ident: Arc<AtomicU16>,
    pings: Arc<AtomicUsize>,
    dns_cache: Option<(Instant, SocketAddr)>,
    scratch: Vec<u8>,
}

impl UserNet {
    pub fn new(config: UserNetConfig) -> io::Result<Self> {
        let poll = Poll::new()?;
        let waker = Arc::new(Waker::new(poll.registry(), TOKEN_WAKER)?);
        let mut device = StackDevice {
            first: None,
            incoming: VecDeque::new(),
            incoming_bytes: 0,
            outgoing: VecDeque::new(),
        };
        let mut cfg = Config::new(HardwareAddress::Ethernet(EthernetAddress(config.gateway_mac)));
        cfg.random_seed = 0x5348_4152;
        let mut iface = Interface::new(cfg, &mut device, smol_now());
        iface.update_ip_addrs(|a| {
            let _ = a.push(IpCidr::new(IpAddress::Ipv4(config.gateway), 24));
        });
        let _ = iface.routes_mut().add_default_ipv4_route(config.gateway);
        iface.set_any_ip(true);

        let outside = Outside::new(!config.simulated);
        let mut forwards = Vec::new();
        let hostfwd = if config.simulated { &[][..] } else { &config.hostfwd[..] };
        for (i, f) in hostfwd.iter().enumerate() {
            let mut listener = outside
                .listen(f.host)
                .map_err(|e| io::Error::new(e.kind(), format!("host forward {}: {e}", f.host)))?;
            poll.registry().register(&mut listener, Token((KIND_FWD << KIND_SHIFT) | i), Interest::READABLE)?;
            forwards.push(Forward { listener, guest_port: f.guest_port, ready: true });
        }
        let (done_tx, done_rx) = channel();
        Ok(Self {
            log: Log::new(config.record.clone()),
            config,
            outside,
            poll,
            waker,
            iface,
            device,
            sockets: SocketSet::new(vec![]),
            pending_in: VecDeque::new(),
            out: VecDeque::new(),
            conns: HashMap::new(),
            tcp_tokens: HashMap::new(),
            pending: HashMap::new(),
            udp: HashMap::new(),
            udp_tokens: HashMap::new(),
            forwards,
            done_tx,
            done_rx,
            next_id: 1,
            next_port: 49152,
            ident: Arc::new(AtomicU16::new(1)),
            pings: Arc::new(AtomicUsize::new(0)),
            dns_cache: None,
            scratch: vec![0; 64 * 1024],
        })
    }

    pub fn config(&self) -> &UserNetConfig {
        &self.config
    }

    /// Handle used by other threads to interrupt [`UserNet::wait`].
    pub fn waker(&self) -> Arc<Waker> {
        self.waker.clone()
    }

    /// Queue an Ethernet frame received from the guest.
    pub fn receive(&mut self, frame: Vec<u8>) {
        self.log.frame(&frame);
        if frame.len() > MAX_FRAME {
            return;
        }
        self.pending_in.push_back(frame);
    }

    /// Next frame for the guest, if any.
    pub fn take_tx(&mut self) -> Option<Vec<u8>> {
        let f = self.out.pop_front().or_else(|| self.device.outgoing.pop_front())?;
        self.log.frame(&f);
        Some(f)
    }

    pub fn has_tx(&self) -> bool {
        !self.out.is_empty() || !self.device.outgoing.is_empty()
    }

    /// Guest frames accepted but not processed yet (the TCP engine stops while its replies pile up).
    fn backlog(&self) -> usize {
        self.pending_in.len() + self.device.incoming.len()
    }

    /// Whether the guest has to wait before sending more.
    fn congested(&self) -> bool {
        self.backlog() >= MAX_BACKLOG || self.device.incoming_bytes >= MAX_BACKLOG_BYTES
    }

    /// Address of the virtual DNS server (guest-visible).
    pub fn dns_socket_addr(&self) -> SocketAddr {
        SocketAddr::from((self.config.dns, 53))
    }

    // ------------------------------------------------------------ main loop

    /// Blocks until a host socket is ready, the waker fires, or `timeout` elapses.
    pub fn wait(&mut self, timeout: Option<Duration>) {
        let mut events = Events::with_capacity(256);
        if let Err(e) = self.poll.poll(&mut events, timeout) {
            if e.kind() != io::ErrorKind::Interrupted {
                log::warn!("net: poll failed: {e}");
            }
        }
        for ev in events.iter() {
            let t = ev.token().0;
            let id = t & ((1 << KIND_SHIFT) - 1);
            match t >> KIND_SHIFT {
                KIND_TCP => {
                    if let Some(c) = self.tcp_tokens.get(&id).and_then(|k| self.conns.get_mut(k)) {
                        if ev.is_readable() || ev.is_read_closed() || ev.is_error() {
                            c.want_read = true;
                        }
                        if ev.is_writable() || ev.is_error() {
                            c.write_blocked = false;
                        }
                    }
                }
                KIND_UDP => {
                    if let Some(f) = self.udp_tokens.get(&id).and_then(|k| self.udp.get_mut(k)) {
                        f.want_read = true;
                    }
                }
                KIND_FWD => {
                    if let Some(f) = self.forwards.get_mut(id) {
                        f.ready = true;
                    }
                }
                _ => {}
            }
        }
    }

    /// How long the caller may sleep before `process` must run again.
    pub fn next_timeout(&mut self) -> Duration {
        if self.udp.values().any(|f| f.want_read) {
            return Duration::ZERO; // datagrams left for the next pass
        }
        let mut t = Duration::from_secs(1);
        if let Some(d) = self.iface.poll_delay(smol_now(), &self.sockets) {
            t = t.min(Duration::from_micros(d.total_micros()));
        }
        t
    }

    /// Runs everything that is ready: guest frames, host sockets, smoltcp, timers.
    pub fn process(&mut self) {
        self.drain_done();
        while let Some(f) = self.pending_in.pop_front() {
            self.classify(f);
        }
        self.accept_forwards();
        self.read_udp();
        for _ in 0..8 {
            self.pump_tcp();
            let r = self.iface.poll(smol_now(), &mut self.device, &mut self.sockets);
            self.drain_done();
            let more = r == PollResult::SocketStateChanged || !self.pending_in.is_empty();
            while let Some(f) = self.pending_in.pop_front() {
                self.classify(f);
            }
            if !more {
                break;
            }
        }
        self.reap();
    }

    // ------------------------------------------------------------ classification

    /// Endpoints for a frame travelling to the guest, appearing to come from `src_ip`.
    fn to_guest(&self, dst_ip: Ipv4Addr, src_ip: Ipv4Addr) -> Endpoints {
        Endpoints { src_mac: self.config.gateway_mac, dst_mac: self.config.mac, src_ip, dst_ip }
    }

    fn push_out(&mut self, frames: Vec<Vec<u8>>) {
        for f in frames {
            if self.out.len() < 4 * OUT_LIMIT {
                self.out.push_back(f);
            }
        }
    }

    fn in_guest_subnet(&self, ip: Ipv4Addr) -> bool {
        ip.octets()[..3] == self.config.gateway.octets()[..3]
    }

    /// Whether the guest may talk to `ip` at all (otherwise the packet is dropped).
    fn routable(&self, ip: Ipv4Addr) -> bool {
        if ip.is_unspecified() || ip.is_broadcast() || ip.is_multicast() {
            return false;
        }
        if self.in_guest_subnet(ip) {
            return ip == self.config.gateway || ip == self.config.dns;
        }
        true
    }

    fn classify(&mut self, mut frame: Vec<u8>) {
        if frame.len() < frames::ETH_HDR {
            return;
        }
        match u16::from_be_bytes([frame[12], frame[13]]) {
            frames::ETHERTYPE_IPV4 => {}
            // Answered by smoltcp (proxy ARP via any-IP).
            ETHERTYPE_ARP if frame.len() <= 1518 => return self.device.push(frame),
            ETHERTYPE_IPV6 => {
                if let Some(key) = FlowKey::v6(&frame[frames::ETH_HDR..]) {
                    self.log.datagram(key, &[], true);
                }
                return;
            }
            _ => return,
        }
        let Some(v) = frames::parse_ipv4(&frame) else { return };
        let other = |log: &mut Log| log.datagram(FlowKey::v4(v.proto, v.src, 0, v.dst, 0), v.payload, true);
        if v.fragment {
            return other(&mut self.log);
        }
        match v.proto {
            PROTO_UDP => {
                let Some(u) = frames::parse_udp(v.payload) else { return };
                if u.dst_port == 67 {
                    let key = FlowKey::v4(PROTO_UDP, v.src, u.src_port, v.dst, 67);
                    self.log.datagram(key, u.data, false);
                    self.handle_dhcp(&key, u.data);
                } else {
                    self.handle_udp(v.src, u.src_port, v.dst, u.dst_port, u.data);
                }
            }
            PROTO_ICMP => self.handle_icmp(v.src, v.dst, v.ttl, v.payload),
            PROTO_TCP => {
                let Some(t) = frames::parse_tcp(v.payload) else { return };
                let (src, dst, end) = (v.src, v.dst, frames::ETH_HDR + v.total);
                frame.truncate(end);
                if t.syn && !t.ack {
                    self.handle_syn(frame, src, t.src_port, dst, t.dst_port, t.seq);
                } else {
                    self.device.push(frame);
                }
            }
            _ => other(&mut self.log),
        }
    }

    // ------------------------------------------------------------ DHCP

    fn handle_dhcp(&mut self, key: &FlowKey, data: &[u8]) {
        let p = DhcpParams {
            guest_ip: self.config.guest_ip,
            gateway: self.config.gateway,
            dns: self.config.dns,
            prefix: 24,
        };
        let Some(r) = dhcp::handle(&p, data) else { return };
        let (dst_ip, dst_mac) = match r.unicast_to {
            Some(ip) => (ip, r.client_mac),
            None => (Ipv4Addr::BROADCAST, [0xFF; 6]),
        };
        let ep = Endpoints { src_mac: self.config.gateway_mac, dst_mac, src_ip: self.config.gateway, dst_ip };
        self.log.answer(key, &r.payload);
        let ident = self.ident.fetch_add(1, Ordering::Relaxed);
        let f = frames::udp_frames(&ep, 67, 68, &r.payload, ident);
        self.push_out(f);
    }

    // ------------------------------------------------------------ ICMP

    fn handle_icmp(&mut self, src: Ipv4Addr, dst: Ipv4Addr, ttl: u8, p: &[u8]) {
        let echo = p.len() >= 8 && p[0] == 8 && p[1] == 0;
        let id = if echo { u16::from_be_bytes([p[4], p[5]]) } else { 0 };
        let key = FlowKey::v4(PROTO_ICMP, src, id, dst, 0);
        let own = dst == self.config.gateway || dst == self.config.dns;
        let local = own || self.config.simulated;
        let reachable = self.routable(dst) && (local || self.allowed(dst));
        self.log.datagram(key, p, !echo || !reachable);
        if !echo || !reachable {
            return;
        }
        let rest: [u8; 4] = p[4..8].try_into().unwrap();
        let data = p[8..].to_vec();
        let ident = self.ident.fetch_add(1, Ordering::Relaxed);
        if local {
            let ep = self.to_guest(src, dst);
            self.log.answer(&key, p);
            let f = frames::icmp_frame(&ep, 0, 0, rest, &data, ident);
            self.push_out(f);
            return;
        }
        if self.pings.fetch_add(1, Ordering::AcqRel) >= MAX_PINGS {
            self.pings.fetch_sub(1, Ordering::AcqRel);
            return;
        }
        let ep = self.to_guest(src, dst);
        let (tx, waker, pings) = (self.done_tx.clone(), self.waker.clone(), self.pings.clone());
        let outside = self.outside.clone();
        let ping = thread::Builder::new().name("ping".into()).spawn(move || {
            if let host::EchoResult::Reply { data, .. } = outside.ping(dst, &data, ttl, 3000) {
                let frames = frames::icmp_frame(&ep, 0, 0, rest, &data, ident);
                let _ = tx.send(Done::Pong { key, message: data.len() + 8, frames });
                let _ = waker.wake();
            }
            pings.fetch_sub(1, Ordering::AcqRel);
        });
        if let Err(e) = ping {
            log::warn!("net: ping: {e}");
            self.pings.fetch_sub(1, Ordering::AcqRel);
        }
    }

    // ------------------------------------------------------------ UDP

    fn resolver(&mut self) -> SocketAddr {
        if let Some(a) = self.config.dns_upstream {
            return a;
        }
        if let Some((t, a)) = self.dns_cache {
            if t.elapsed() < Duration::from_secs(30) {
                return a;
            }
        }
        let ip = self
            .outside
            .dns_servers()
            .into_iter()
            .find(|ip| !self.in_guest_subnet(*ip))
            .unwrap_or(host::FALLBACK_DNS);
        let a = SocketAddr::from((ip, 53));
        self.dns_cache = Some((Instant::now(), a));
        a
    }

    /// Whether the settings let the guest reach `dst`, an address outside its own network.
    fn allowed(&self, dst: Ipv4Addr) -> bool {
        self.outside.allows(dst, self.config.host_access, self.config.lan_access)
    }

    /// Real destination for a guest-visible one, or None when it must be dropped.
    fn upstream(&mut self, dst: Ipv4Addr, dport: u16) -> Option<SocketAddr> {
        if dst == self.config.dns {
            return (dport == 53).then(|| self.resolver());
        }
        if dst == self.config.gateway {
            return self.config.host_access.then(|| SocketAddr::from((Ipv4Addr::LOCALHOST, dport)));
        }
        if !self.allowed(dst) {
            return None;
        }
        Some(SocketAddr::from((dst, dport)))
    }

    fn handle_udp(&mut self, src: Ipv4Addr, sport: u16, dst: Ipv4Addr, dport: u16, data: &[u8]) {
        let flow = FlowKey::v4(PROTO_UDP, src, sport, dst, dport);
        if !self.routable(dst) || dport == 0 {
            return self.log.datagram(flow, data, true);
        }
        if self.config.simulated {
            self.log.datagram(flow, data, false);
            if dport == 53
                && let Some(reply) = sim::dns_reply(data, &mut self.log.names)
            {
                self.udp_to_guest(&flow, src, sport, dst, dport, &reply);
            }
            return;
        }
        let key = UdpKey { src, sport, dst, dport };
        if !self.udp.contains_key(&key) {
            if self.udp.len() >= MAX_UDP_FLOWS
                && let Some(oldest) = self.udp.values().min_by_key(|f| f.last).map(|f| f.key)
            {
                self.remove_flow(oldest);
            }
            let Some(up) = self.upstream(dst, dport) else { return self.log.datagram(flow, data, true) };
            let mut sock = match self.outside.udp(up) {
                Ok(s) => s,
                Err(e) => {
                    log::debug!("net: udp socket for {up}: {e}");
                    return;
                }
            };
            let id = self.alloc_id();
            let token = Token((KIND_UDP << KIND_SHIFT) | id);
            if self.poll.registry().register(&mut sock, token, Interest::READABLE).is_err() {
                return;
            }
            let idle = if dst == self.config.dns { DNS_IDLE } else { UDP_IDLE };
            self.udp_tokens.insert(id, key);
            self.udp.insert(key, UdpFlow { sock, key, last: Instant::now(), idle, want_read: true });
        }
        self.log.datagram(flow, data, false);
        let f = self.udp.get_mut(&key).unwrap();
        f.last = Instant::now();
        if let Err(e) = f.sock.send(data) {
            log::debug!("net: udp send: {e}");
        }
    }

    fn udp_to_guest(&mut self, flow: &FlowKey, src: Ipv4Addr, sport: u16, dst: Ipv4Addr, dport: u16, data: &[u8]) {
        self.log.answer(flow, data);
        let ep = self.to_guest(src, dst);
        let ident = self.ident.fetch_add(1, Ordering::Relaxed);
        let f = frames::udp_frames(&ep, dport, sport, data, ident);
        self.push_out(f);
    }

    fn remove_flow(&mut self, key: UdpKey) {
        if let Some(mut f) = self.udp.remove(&key) {
            let _ = self.poll.registry().deregister(&mut f.sock);
            self.udp_tokens.retain(|_, v| *v != key);
        }
    }

    fn read_udp(&mut self) {
        if self.out.len() >= OUT_LIMIT {
            return; // the guest is behind: the host's socket buffers hold the rest
        }
        let mut replies: Vec<(UdpKey, Vec<u8>)> = Vec::new();
        for f in self.udp.values_mut() {
            if !f.want_read {
                continue;
            }
            let mut errors = 0;
            for _ in 0..UDP_BATCH {
                match f.sock.recv(&mut self.scratch) {
                    Ok(n) => {
                        f.last = Instant::now();
                        replies.push((f.key, self.scratch[..n].to_vec()));
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        f.want_read = false;
                        break;
                    }
                    Err(_) => {
                        // e.g. ICMP port unreachable surfacing as ConnectionReset on Windows.
                        errors += 1;
                        if errors > 4 {
                            f.want_read = false;
                            break;
                        }
                    }
                }
            }
        }
        for (key, data) in replies {
            let flow = FlowKey::v4(PROTO_UDP, key.src, key.sport, key.dst, key.dport);
            self.udp_to_guest(&flow, key.src, key.sport, key.dst, key.dport, &data);
        }
    }

    // ------------------------------------------------------------ TCP: guest-initiated

    fn alloc_id(&mut self) -> usize {
        let id = self.next_id;
        self.next_id = (self.next_id + 1) & ((1 << KIND_SHIFT) - 1);
        if self.next_id == 0 {
            self.next_id = 1;
        }
        id
    }

    /// Refuses a connection the guest asked for.
    fn refuse(&mut self, key: TcpKey, seq: u32, reason: Reason) {
        self.log.tcp_refused(key.flow(), reason);
        let ep = self.to_guest(key.src, key.dst);
        let f = frames::tcp_rst_for_syn(&ep, key.sport, key.dport, seq);
        self.push_out(vec![f]);
    }

    fn handle_syn(&mut self, frame: Vec<u8>, src: Ipv4Addr, sport: u16, dst: Ipv4Addr, dport: u16, seq: u32) {
        let key = TcpKey { src, sport, dst, dport };
        if let Some(c) = self.conns.get(&key) {
            let st = self.sockets.get::<tcp::Socket>(c.handle).state();
            if matches!(st, tcp::State::Closed | tcp::State::TimeWait) {
                self.remove_conn(key);
            } else {
                self.device.push(frame);
                return;
            }
        }
        if self.pending.contains_key(&key) {
            return; // SYN retransmission while the host connect is in flight
        }
        if !self.routable(dst) || dport == 0 {
            return self.refuse(key, seq, Reason::Blocked);
        }
        if self.config.simulated {
            return self.accept_simulated(key, frame);
        }
        if self.conns.len() + self.pending.len() >= MAX_TCP_CONNS {
            return self.refuse(key, seq, Reason::Limit);
        }
        let Some(up) = self.upstream(dst, dport) else {
            return self.refuse(key, seq, Reason::Blocked);
        };
        self.pending.insert(key, PendingConnect { frame, seq });
        let (tx, waker, outside) = (self.done_tx.clone(), self.waker.clone(), self.outside.clone());
        let connect = thread::Builder::new().name("connect".into()).spawn(move || {
            let result = outside.connect(up, CONNECT_TIMEOUT);
            let _ = tx.send(Done::Connect { key, result });
            let _ = waker.wake();
        });
        if let Err(e) = connect {
            log::warn!("net: connect to {up}: {e}");
            self.pending.remove(&key);
            self.refuse(key, seq, Reason::Failed);
        }
    }

    fn drain_done(&mut self) {
        while let Ok(d) = self.done_rx.try_recv() {
            match d {
                Done::Pong { key, message, frames } => {
                    self.log.received(&key, message);
                    self.push_out(frames);
                }
                Done::Connect { key, result } => {
                    let Some(p) = self.pending.remove(&key) else { continue };
                    match result {
                        Ok(std_stream) => {
                            if let Err(e) = self.adopt_guest_conn(key, std_stream, p.frame) {
                                log::debug!("net: adopt {key:?}: {e}");
                                self.refuse(key, p.seq, Reason::Failed);
                            }
                        }
                        Err(e) => {
                            log::debug!("net: connect for {key:?} failed: {e}");
                            self.refuse(key, p.seq, Reason::Failed);
                        }
                    }
                }
            }
        }
    }

    fn new_tcp_socket(buffer: usize) -> tcp::Socket<'static> {
        let mut s = tcp::Socket::new(
            tcp::SocketBuffer::new(vec![0; buffer]),
            tcp::SocketBuffer::new(vec![0; buffer]),
        );
        s.set_nagle_enabled(false);
        // The timeout is for a guest that vanished; without keep-alives it would also end idle connections.
        s.set_timeout(Some(smoltcp::time::Duration::from_secs(120)));
        s.set_keep_alive(Some(smoltcp::time::Duration::from_secs(30)));
        s
    }

    fn register_conn(&mut self, key: TcpKey, handle: SocketHandle, std_stream: StdTcpStream) -> io::Result<()> {
        std_stream.set_nonblocking(true)?;
        let _ = std_stream.set_nodelay(true);
        let mut host = TcpStream::from_std(std_stream);
        let id = self.alloc_id();
        self.poll.registry().register(
            &mut host,
            Token((KIND_TCP << KIND_SHIFT) | id),
            Interest::READABLE | Interest::WRITABLE,
        )?;
        self.tcp_tokens.insert(id, key);
        self.conns.insert(key, TcpConn::new(handle, id, Peer::Host(host)));
        Ok(())
    }

    /// Adds a socket that waits for the connection `key`.
    fn listen_for(&mut self, key: &TcpKey, buffer: usize) -> io::Result<SocketHandle> {
        let mut s = Self::new_tcp_socket(buffer);
        s.listen(IpListenEndpoint { addr: Some(IpAddress::Ipv4(key.dst)), port: key.dport })
            .map_err(|e| io::Error::other(format!("listen: {e}")))?;
        Ok(self.sockets.add(s))
    }

    /// Gives a SYN to the socket just added for it. It must take it at once: a listener left waiting would take the
    /// next connection to the same place, which has another entry in our tables.
    fn deliver_syn(&mut self, handle: SocketHandle, syn: Vec<u8>) -> bool {
        self.device.first = Some(syn);
        self.iface.poll_ingress_single(smol_now(), &mut self.device, &mut self.sockets);
        self.device.first = None;
        self.sockets.get::<tcp::Socket>(handle).state() == tcp::State::SynReceived
    }

    fn adopt_guest_conn(&mut self, key: TcpKey, stream: StdTcpStream, syn: Vec<u8>) -> io::Result<()> {
        let handle = self.listen_for(&key, TCP_BUF)?;
        let result = if self.deliver_syn(handle, syn) {
            self.register_conn(key, handle, stream)
        } else {
            Err(io::Error::other("malformed SYN"))
        };
        if result.is_err() {
            self.sockets.remove(handle);
        }
        result
    }

    /// The simulated internet takes every connection.
    fn accept_simulated(&mut self, key: TcpKey, syn: Vec<u8>) {
        if self.conns.len() >= MAX_SIM_CONNS
            && let Some(quietest) = self.conns.iter().min_by_key(|(_, c)| c.last).map(|(k, _)| *k)
        {
            if let Some(c) = self.conns.get_mut(&quietest) {
                c.because(Reason::Evicted);
            }
            self.remove_conn(quietest);
        }
        let Ok(handle) = self.listen_for(&key, SIM_TCP_BUF) else { return };
        if !self.deliver_syn(handle, syn) {
            self.sockets.remove(handle);
            return;
        }
        let id = self.alloc_id();
        let service = Box::new(Service::new(key.dst, key.dport));
        self.conns.insert(key, TcpConn::new(handle, id, Peer::Simulated(service)));
    }

    // ------------------------------------------------------------ TCP: host-initiated forwards

    fn accept_forwards(&mut self) {
        for i in 0..self.forwards.len() {
            if !self.forwards[i].ready {
                continue;
            }
            loop {
                match self.forwards[i].listener.accept() {
                    Ok((stream, peer)) => {
                        let gp = self.forwards[i].guest_port;
                        if let Err(e) = self.start_forward(stream, gp) {
                            log::warn!("net: forward from {peer} to guest:{gp} failed: {e}");
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        self.forwards[i].ready = false;
                        break;
                    }
                    Err(e) if e.kind() == io::ErrorKind::ConnectionAborted => continue,
                    Err(e) => {
                        log::warn!("net: accept: {e}");
                        self.forwards[i].ready = false;
                        break;
                    }
                }
            }
        }
    }

    fn start_forward(&mut self, stream: TcpStream, guest_port: u16) -> io::Result<()> {
        if self.conns.len() >= MAX_TCP_CONNS {
            return Err(io::Error::other("too many connections"));
        }
        let std_stream = into_std(stream);
        let key = loop {
            let p = self.next_port;
            self.next_port = if p == 65535 { 49152 } else { p + 1 };
            let key = TcpKey { src: self.config.gateway, sport: p, dst: self.config.guest_ip, dport: guest_port };
            if !self.conns.contains_key(&key) {
                break key;
            }
        };
        let mut s = Self::new_tcp_socket(TCP_BUF);
        let remote = (IpAddress::Ipv4(key.dst), key.dport);
        let local = (IpAddress::Ipv4(key.src), key.sport);
        s.connect(self.iface.context(), remote, local).map_err(|e| io::Error::other(format!("connect: {e}")))?;
        let handle = self.sockets.add(s);
        if let Err(e) = self.register_conn(key, handle, std_stream) {
            self.sockets.remove(handle);
            return Err(e);
        }
        Ok(())
    }

    // ------------------------------------------------------------ TCP pump

    fn pump_tcp(&mut self) {
        let Self { conns, sockets, scratch, log, .. } = self;
        let now = Instant::now();
        for (key, c) in conns {
            Self::pump_conn(key, c, sockets, scratch, log, now);
        }
    }

    fn pump_conn(
        key: &TcpKey,
        c: &mut TcpConn,
        sockets: &mut SocketSet<'static>,
        scratch: &mut [u8],
        log: &mut Log,
        now: Instant,
    ) {
        if c.dead {
            return;
        }
        let sock = sockets.get_mut::<tcp::Socket>(c.handle);
        let state = sock.state();
        if !c.established {
            // With data the connection existed, even if it was also reset since the last look.
            if matches!(state, tcp::State::Established | tcp::State::CloseWait) || sock.recv_queue() > 0 {
                c.established = true;
                let tcp = log.tcp_open(key.flow());
                if tcp.is_some() || matches!(c.peer, Peer::Simulated(_)) {
                    let preview = log.recorder().map_or(16, Recorder::preview);
                    c.watch = Some(Watch { inspector: Inspector::new(preview), log: tcp });
                }
            } else if state == tcp::State::Listen {
                // The guest took its SYN back. The socket must not wait for another one.
                c.dead = true;
                return;
            } else if c.started.elapsed() > ESTABLISH_TIMEOUT && state != tcp::State::Closed {
                sock.abort();
                c.dead = true;
                return;
            }
        }
        if state == tcp::State::Closed && c.finished(sock) {
            c.because(Reason::Reset);
            c.dead = true;
            return;
        }
        if !c.established {
            return;
        }

        if let Some(w) = &mut c.watch {
            w.inspector.tick(now, &mut Watch::report(&w.log, log, None));
        }
        let host = match &mut c.peer {
            Peer::Host(host) => host,
            Peer::Simulated(service) => {
                if let Some(w) = &mut c.watch
                    && !Self::pump_simulated(service, w, sock, scratch, log, &mut c.last, now)
                {
                    sock.abort();
                    c.dead = true;
                }
                return;
            }
        };

        // guest -> host
        if c.host_write_open && !c.write_blocked {
            while sock.can_recv() {
                let r = sock.recv(|buf| match host.write(buf) {
                    Ok(n) => {
                        if let Some(w) = &mut c.watch {
                            w.sent(&buf[..n], now, log, None);
                        }
                        (n, Ok(n))
                    }
                    Err(e) => (0, Err(e)),
                });
                match r {
                    Ok(Ok(0)) => break,
                    Ok(Ok(_)) => {}
                    Ok(Err(e)) if e.kind() == io::ErrorKind::WouldBlock => {
                        c.write_blocked = true;
                        break;
                    }
                    Ok(Err(e)) if e.kind() == io::ErrorKind::Interrupted => {}
                    Ok(Err(_)) => {
                        sock.abort();
                        c.dead = true;
                        return;
                    }
                    Err(_) => break,
                }
            }
        }
        // Guest sent FIN and everything it sent has been written: half-close the host side.
        if c.host_write_open && !sock.may_recv() && sock.recv_queue() == 0 {
            let _ = host.shutdown(Shutdown::Write);
            c.host_write_open = false;
            if let Some(w) = &mut c.watch {
                w.because(if state == tcp::State::Closed { Reason::Reset } else { Reason::Guest });
            }
        }

        // host -> guest
        if c.host_read_open && c.want_read {
            while sock.can_send() {
                let space = (sock.send_capacity() - sock.send_queue()).min(scratch.len());
                if space == 0 {
                    break;
                }
                match host.read(&mut scratch[..space]) {
                    Ok(0) => {
                        c.host_read_open = false;
                        if let Some(w) = &mut c.watch {
                            w.because(Reason::Remote);
                        }
                        sock.close();
                        break;
                    }
                    Ok(n) => {
                        let _ = sock.send_slice(&scratch[..n]);
                        if let Some(w) = &mut c.watch {
                            w.received(n);
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        c.want_read = false;
                        break;
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => {
                        sock.abort();
                        c.dead = true;
                        return;
                    }
                }
            }
        }
    }

    /// Moves bytes between the guest and a simulated service. False when the guest does not close its side.
    fn pump_simulated(
        s: &mut Service,
        w: &mut Watch,
        sock: &mut tcp::Socket<'static>,
        scratch: &mut [u8],
        log: &mut Log,
        last: &mut Instant,
        now: Instant,
    ) -> bool {
        loop {
            if !s.out.is_empty() {
                if !sock.may_send() {
                    s.out.clear();
                } else if let Ok(n) = sock.send_slice(&s.out) {
                    s.out.drain(..n);
                    w.received(n);
                }
                if !s.out.is_empty() {
                    return true; // no more input until the guest reads this
                }
            }
            if s.close && s.closed_at.is_none() {
                s.closed_at = Some(now);
                w.because(if s.tls { Reason::TlsNotIntercepted } else { Reason::Remote });
                sock.close();
            }
            let piece = scratch.len().min(sim::PIECE);
            let n = if sock.can_recv() { sock.recv_slice(&mut scratch[..piece]).unwrap_or(0) } else { 0 };
            if n == 0 {
                break;
            }
            *last = now;
            let data = &scratch[..n];
            s.bytes(data, log, w.log.as_ref());
            w.sent(data, now, log, Some(s));
        }
        if !sock.may_recv() {
            w.because(if sock.state() == tcp::State::Closed { Reason::Reset } else { Reason::Guest });
            sock.close();
        }
        s.closed_at.is_none_or(|t| now.duration_since(t) < SIM_CLOSE_TIMEOUT)
    }

    fn remove_conn(&mut self, key: TcpKey) {
        if let Some(c) = self.conns.remove(&key) {
            match c.watch {
                Some(w) => w.end(&self.log),
                None if !c.established => self.log.tcp_refused(key.flow(), Reason::Abandoned),
                None => {}
            }
            if let Peer::Host(mut host) = c.peer {
                let _ = self.poll.registry().deregister(&mut host);
                let _ = host.shutdown(Shutdown::Both);
            }
            self.tcp_tokens.remove(&c.id);
            self.sockets.remove(c.handle);
        }
    }

    fn reap(&mut self) {
        let mut dead = Vec::new();
        for (k, c) in &self.conns {
            if c.dead || c.finished(self.sockets.get::<tcp::Socket>(c.handle)) {
                dead.push(*k);
            }
        }
        // Aborted sockets emitted their RST in the poll that ran before this call.
        for k in dead {
            self.remove_conn(k);
        }
        let now = Instant::now();
        let expired: Vec<UdpKey> =
            self.udp.iter().filter(|(_, f)| now.duration_since(f.last) > f.idle).map(|(k, _)| *k).collect();
        for k in expired {
            self.remove_flow(k);
        }
        self.log.expire(now);
    }

    /// Number of live TCP connections (tests, diagnostics).
    pub fn tcp_connections(&self) -> usize {
        self.conns.len() + self.pending.len()
    }

    pub fn udp_flows(&self) -> usize {
        self.udp.len()
    }

    /// How many times this network asked Windows for something that has to do with a real one (tests, diagnostics).
    pub fn outside_uses(&self) -> usize {
        self.outside.used()
    }
}

impl Drop for UserNet {
    /// Reports the end of what was still open.
    fn drop(&mut self) {
        for (_, mut c) in self.conns.drain() {
            c.because(Reason::Stopped);
            if let Some(w) = c.watch {
                w.end(&self.log);
            }
        }
        self.log.end_all();
    }
}

#[cfg(windows)]
fn into_std(s: TcpStream) -> StdTcpStream {
    use std::os::windows::io::{FromRawSocket, IntoRawSocket};
    unsafe { StdTcpStream::from_raw_socket(s.into_raw_socket()) }
}
#[cfg(unix)]
fn into_std(s: TcpStream) -> StdTcpStream {
    use std::os::fd::{FromRawFd, IntoRawFd};
    unsafe { StdTcpStream::from_raw_fd(s.into_raw_fd()) }
}

// ---------------------------------------------------------------- worker + attach

/// Frames from the guest, with a wake-up for the worker.
struct GuestQueue {
    frames: Mutex<VecDeque<Vec<u8>>>,
    waker: Arc<Waker>,
}

impl FrameBackend for GuestQueue {
    fn send_frame(&self, frame: Vec<u8>) {
        let mut q = self.frames.lock().unwrap();
        let was_empty = q.is_empty();
        if q.len() < MAX_GUEST_QUEUE {
            q.push_back(frame);
        }
        drop(q);
        if was_empty {
            let _ = self.waker.wake();
        }
    }
}

/// Owns the networking worker. Dropping it stops and joins the worker thread.
pub struct NetHandle {
    stop: Arc<AtomicBool>,
    waker: Arc<Waker>,
    worker: Option<JoinHandle<()>>,
}

impl Drop for NetHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.waker.wake();
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

/// Attach a virtio-net PCI function and start the user-mode networking worker.
/// Insert the returned PCI handle into the PCI bus and keep `NetHandle` for the VM's lifetime.
pub fn attach(
    mac: [u8; 6],
    config: UserNetConfig,
    mem: Arc<dyn GuestMemoryAccess>,
    irq: Arc<dyn InterruptSink>,
) -> io::Result<(VirtioHandle<VirtioNet>, NetHandle)> {
    let mut config = config;
    config.mac = mac;
    let mut net = UserNet::new(config)?;
    let waker = net.waker();
    let queue = Arc::new(GuestQueue { frames: Mutex::new(VecDeque::new()), waker: waker.clone() });
    let virtio = VirtioNet::new(mac, queue.clone());
    let handle = VirtioHandle::new(VirtioPci::new(virtio, mem, irq));
    let worker_handle = handle.clone();
    let rx = handle.with_device(|dev| dev.rx_injector());
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = stop.clone();
    let worker = thread::Builder::new().name("sharpnessvm-usernet".into()).spawn(move || {
        while !worker_stop.load(Ordering::Acquire) {
            // As with the e1000e: a guest that sends without taking replies must not grow our queues.
            if !net.congested() {
                let frames = std::mem::take(&mut *queue.frames.lock().unwrap());
                frames.into_iter().for_each(|f| net.receive(f));
            }
            net.process();
            let mut injected = false;
            while rx.pending() < RX_HIGH_WATER {
                let Some(f) = net.take_tx() else { break };
                rx.inject(f);
                injected = true;
            }
            if injected {
                worker_handle.notify(0);
            }
            if worker_stop.load(Ordering::Acquire) {
                break;
            }
            // While the guest has no RX buffers free, poll for them; otherwise sleep until
            // a socket, the guest or a timer needs us.
            let wait = if net.has_tx() || net.backlog() > 0 { Duration::from_millis(1) } else { net.next_timeout() };
            net.wait(Some(wait));
        }
    })?;
    Ok((handle, NetHandle { stop, waker, worker: Some(worker) }))
}

/// Like [`attach`], with an Intel 82574L (`e1000e`) instead of virtio-net, for guests without virtio drivers.
/// The worker thread also does the card's descriptor ring work.
pub fn attach_e1000e(
    mac: [u8; 6],
    config: UserNetConfig,
    mem: Arc<dyn GuestMemoryAccess>,
    irq: Arc<dyn InterruptSink>,
) -> io::Result<(E1000e, NetHandle)> {
    let mut config = config;
    config.mac = mac;
    let mut net = UserNet::new(config)?;
    let waker = net.waker();
    let nic = E1000e::new(Core::new(mac, mem, irq, true), waker.clone());
    let card = nic.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = stop.clone();
    let worker = thread::Builder::new().name("sharpnessvm-usernet".into()).spawn(move || {
        let mut from_guest = Vec::new();
        let mut held: Option<Vec<u8>> = None;
        while !worker_stop.load(Ordering::Acquire) {
            card.begin_work();
            // A guest that sends without taking replies must not grow our queues: leave its frames in its ring.
            // The backlog only builds up while replies wait, so sending resumes when the guest takes them.
            let mut busy = !net.congested() && card.with_core(|c| c.transmit(&mut from_guest));
            for f in from_guest.drain(..) {
                net.receive(f);
            }
            net.process();
            // Bounded: the guest's frames get their turn again after one ring's worth or so.
            for _ in 0..RX_HIGH_WATER / E1000E_RX_BATCH {
                let blocked = card.with_core(|c| {
                    for _ in 0..E1000E_RX_BATCH {
                        let Some(f) = held.take().or_else(|| net.take_tx()) else { return true };
                        if c.receive(&f) == RxOutcome::Full {
                            held = Some(f);
                            return true;
                        }
                    }
                    false
                });
                if blocked {
                    break;
                }
            }
            let due = card.with_core(|c| {
                c.finish_receive();
                c.run_timers()
            });
            // A frame still held means the ring is full: the guest's next RDT write wakes us.
            busy |= held.is_none() && net.has_tx();
            let mut wait = if busy { Duration::ZERO } else { net.next_timeout() };
            if held.is_some() {
                wait = wait.max(Duration::from_millis(1)); // whatever is due cannot be delivered yet
            }
            if let Some(due) = due {
                let left = due.saturating_duration_since(Instant::now());
                wait = wait.min(if left < E1000E_SPIN { Duration::ZERO } else { left });
            }
            net.wait(Some(wait));
        }
    })?;
    Ok((nic, NetHandle { stop, waker, worker: Some(worker) }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_that_wait_have_a_memory_limit() {
        let cfg = UserNetConfig { simulated: true, ..Default::default() };
        let ep = Endpoints { src_mac: cfg.mac, dst_mac: cfg.gateway_mac, src_ip: cfg.guest_ip, dst_ip: cfg.gateway };
        let mut net = UserNet::new(cfg).unwrap();
        // The guest does not take its replies, so the TCP engine is stopped.
        net.device.outgoing.extend(vec![Vec::new(); OUT_LIMIT]);
        // A small segment in a frame of the largest size, ARP that is too long, IPv6, and one frame over the limit.
        let mut tcp = frames::tcp_rst_for_syn(&ep, 80, 1000, 1);
        tcp.resize(MAX_FRAME, 0);
        let typed = |a: u8, b: u8, len: usize| {
            let mut f = vec![0; len];
            (f[12], f[13]) = (a, b);
            f
        };
        let mut taken = 0;
        while !net.congested() {
            for f in [tcp.clone(), typed(8, 6, 1519), typed(0x86, 0xDD, 60_000), typed(8, 0, MAX_FRAME + 1)] {
                net.receive(f);
            }
            net.process();
            taken += 1;
            assert_eq!(net.backlog(), taken, "only TCP waits");
        }
        assert!(taken < MAX_BACKLOG && net.device.incoming_bytes <= MAX_BACKLOG_BYTES + MAX_FRAME);
        // Once the guest reads, everything goes on.
        while net.take_tx().is_some() {}
        net.process();
        assert_eq!((net.backlog(), net.device.incoming_bytes), (0, 0));
    }
}
