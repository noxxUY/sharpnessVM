//! User-mode networking (slirp-style NAT). Guest Ethernet frames go in through
//! [`UserNet::receive`]; frames for the guest come out of [`UserNet::take_tx`].
//!
//! * TCP: the guest's SYN is held while a host `TcpStream` connects, then smoltcp
//!   (any-IP mode, one listener per destination) terminates the guest side and a pump
//!   moves bytes both ways with smoltcp's windows providing back-pressure.
//! * UDP (incl. DNS to the virtual resolver) and ICMP echo are NATed by hand.
//! * DHCP is answered by [`crate::dhcp`].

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
use crate::host;
use crate::virtio_net::{FrameBackend, VirtioNet};

const TOKEN_WAKER: Token = Token(0);
const KIND_SHIFT: usize = 56;
const KIND_TCP: usize = 1;
const KIND_UDP: usize = 2;
const KIND_FWD: usize = 3;

const MAX_TCP_CONNS: usize = 1024;
const MAX_UDP_FLOWS: usize = 512;
const TCP_BUF: usize = 256 * 1024;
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
    incoming: VecDeque<Vec<u8>>,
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
impl Device for StackDevice {
    type RxToken<'a> = RxTok;
    type TxToken<'a> = TxTok<'a>;
    fn receive(&mut self, _t: SmolInstant) -> Option<(RxTok, TxTok<'_>)> {
        if self.outgoing.len() >= OUT_LIMIT {
            return None;
        }
        let f = self.incoming.pop_front()?;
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

struct TcpConn {
    handle: SocketHandle,
    id: usize,
    host: TcpStream,
    started: Instant,
    established: bool,
    host_read_open: bool,
    host_write_open: bool,
    want_read: bool,
    write_blocked: bool,
    dead: bool,
}

impl TcpConn {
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
    Frames(Vec<Vec<u8>>),
}

/// The user-mode NAT engine. Not thread-safe; owned by one worker thread.
pub struct UserNet {
    config: UserNetConfig,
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
        let mut device = StackDevice { incoming: VecDeque::new(), outgoing: VecDeque::new() };
        let mut cfg = Config::new(HardwareAddress::Ethernet(EthernetAddress(config.gateway_mac)));
        cfg.random_seed = 0x5348_4152;
        let mut iface = Interface::new(cfg, &mut device, smol_now());
        iface.update_ip_addrs(|a| {
            let _ = a.push(IpCidr::new(IpAddress::Ipv4(config.gateway), 24));
        });
        let _ = iface.routes_mut().add_default_ipv4_route(config.gateway);
        iface.set_any_ip(true);

        let mut forwards = Vec::new();
        for (i, f) in config.hostfwd.iter().enumerate() {
            let mut listener = TcpListener::bind(f.host)
                .map_err(|e| io::Error::new(e.kind(), format!("host forward {}: {e}", f.host)))?;
            poll.registry().register(&mut listener, Token((KIND_FWD << KIND_SHIFT) | i), Interest::READABLE)?;
            forwards.push(Forward { listener, guest_port: f.guest_port, ready: true });
        }
        let (done_tx, done_rx) = channel();
        Ok(Self {
            config,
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
        self.pending_in.push_back(frame);
    }

    /// Next frame for the guest, if any.
    pub fn take_tx(&mut self) -> Option<Vec<u8>> {
        if let Some(f) = self.out.pop_front() {
            return Some(f);
        }
        self.device.outgoing.pop_front()
    }

    pub fn has_tx(&self) -> bool {
        !self.out.is_empty() || !self.device.outgoing.is_empty()
    }

    /// Guest frames accepted but not processed yet (the TCP engine stops while its replies pile up).
    fn backlog(&self) -> usize {
        self.pending_in.len() + self.device.incoming.len()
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

    fn classify(&mut self, frame: Vec<u8>) {
        if frame.len() < frames::ETH_HDR {
            return;
        }
        if u16::from_be_bytes([frame[12], frame[13]]) != frames::ETHERTYPE_IPV4 {
            // ARP is answered by smoltcp (proxy ARP via any-IP); anything else is dropped there.
            self.device.incoming.push_back(frame);
            return;
        }
        let Some(v) = frames::parse_ipv4(&frame) else { return };
        if v.fragment {
            return;
        }
        match v.proto {
            PROTO_UDP => {
                let Some(u) = frames::parse_udp(v.payload) else { return };
                if u.dst_port == 67 {
                    let data = u.data.to_vec();
                    self.handle_dhcp(&data);
                } else {
                    let (src, dst) = (v.src, v.dst);
                    let (sp, dp, data) = (u.src_port, u.dst_port, u.data.to_vec());
                    self.handle_udp(src, sp, dst, dp, &data);
                }
            }
            PROTO_ICMP => {
                let (src, dst, ttl, payload) = (v.src, v.dst, v.ttl, v.payload.to_vec());
                self.handle_icmp(src, dst, ttl, &payload);
            }
            PROTO_TCP => {
                let Some(t) = frames::parse_tcp(v.payload) else { return };
                if t.syn && !t.ack {
                    let (src, dst, seq, sp, dp) = (v.src, v.dst, t.seq, t.src_port, t.dst_port);
                    self.handle_syn(frame, src, sp, dst, dp, seq);
                } else {
                    self.device.incoming.push_back(frame);
                }
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------ DHCP

    fn handle_dhcp(&mut self, data: &[u8]) {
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
        let ident = self.ident.fetch_add(1, Ordering::Relaxed);
        let f = frames::udp_frames(&ep, 67, 68, &r.payload, ident);
        self.push_out(f);
    }

    // ------------------------------------------------------------ ICMP

    fn handle_icmp(&mut self, src: Ipv4Addr, dst: Ipv4Addr, ttl: u8, p: &[u8]) {
        if p.len() < 8 || p[0] != 8 || p[1] != 0 {
            return;
        }
        let rest: [u8; 4] = p[4..8].try_into().unwrap();
        let data = p[8..].to_vec();
        let ident = self.ident.fetch_add(1, Ordering::Relaxed);
        if dst == self.config.gateway || dst == self.config.dns {
            let ep = self.to_guest(src, dst);
            let f = frames::icmp_frame(&ep, 0, 0, rest, &data, ident);
            self.push_out(f);
            return;
        }
        if !self.routable(dst) {
            return;
        }
        if !self.allowed(dst) {
            return;
        }
        if self.pings.fetch_add(1, Ordering::AcqRel) >= MAX_PINGS {
            self.pings.fetch_sub(1, Ordering::AcqRel);
            return;
        }
        let ep = self.to_guest(src, dst);
        let (tx, waker, pings) = (self.done_tx.clone(), self.waker.clone(), self.pings.clone());
        let ping = thread::Builder::new().name("ping".into()).spawn(move || {
            if let host::EchoResult::Reply { data, .. } = host::icmp_echo(dst, &data, ttl, 3000) {
                let f = frames::icmp_frame(&ep, 0, 0, rest, &data, ident);
                let _ = tx.send(Done::Frames(f));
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
        let ip = host::host_dns_servers()
            .into_iter()
            .find(|ip| !self.in_guest_subnet(*ip))
            .unwrap_or(host::FALLBACK_DNS);
        let a = SocketAddr::from((ip, 53));
        self.dns_cache = Some((Instant::now(), a));
        a
    }

    /// Whether the settings let the guest reach `dst`, an address outside its own network.
    fn allowed(&self, dst: Ipv4Addr) -> bool {
        match (self.config.host_access, self.config.lan_access) {
            (true, true) => true,
            (false, true) => !host::is_this_pc(dst),
            (true, false) => !host::is_local_network(dst) || host::is_this_pc(dst),
            (false, false) => !host::is_local_network(dst) && !host::is_this_pc(dst),
        }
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
        if !self.routable(dst) || dport == 0 {
            return;
        }
        let key = UdpKey { src, sport, dst, dport };
        if !self.udp.contains_key(&key) {
            if self.udp.len() >= MAX_UDP_FLOWS
                && let Some(oldest) = self.udp.values().min_by_key(|f| f.last).map(|f| f.key)
            {
                self.remove_flow(oldest);
            }
            let Some(up) = self.upstream(dst, dport) else { return };
            let created = UdpSocket::bind("0.0.0.0:0".parse().unwrap()).and_then(|s| {
                s.connect(up)?;
                Ok(s)
            });
            let mut sock = match created {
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
        let f = self.udp.get_mut(&key).unwrap();
        f.last = Instant::now();
        if let Err(e) = f.sock.send(data) {
            log::debug!("net: udp send: {e}");
        }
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
            let ep = self.to_guest(key.src, key.dst);
            let ident = self.ident.fetch_add(1, Ordering::Relaxed);
            let f = frames::udp_frames(&ep, key.dport, key.sport, &data, ident);
            self.push_out(f);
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

    fn rst_syn(&mut self, src: Ipv4Addr, sport: u16, dst: Ipv4Addr, dport: u16, seq: u32) {
        let ep = self.to_guest(src, dst);
        let f = frames::tcp_rst_for_syn(&ep, sport, dport, seq);
        self.push_out(vec![f]);
    }

    fn handle_syn(&mut self, frame: Vec<u8>, src: Ipv4Addr, sport: u16, dst: Ipv4Addr, dport: u16, seq: u32) {
        let key = TcpKey { src, sport, dst, dport };
        if let Some(c) = self.conns.get(&key) {
            let st = self.sockets.get::<tcp::Socket>(c.handle).state();
            if matches!(st, tcp::State::Closed | tcp::State::TimeWait) {
                self.remove_conn(key);
            } else {
                self.device.incoming.push_back(frame);
                return;
            }
        }
        if self.pending.contains_key(&key) {
            return; // SYN retransmission while the host connect is in flight
        }
        if !self.routable(dst) || dport == 0 || self.conns.len() + self.pending.len() >= MAX_TCP_CONNS {
            self.rst_syn(src, sport, dst, dport, seq);
            return;
        }
        let Some(up) = self.upstream(dst, dport) else {
            self.rst_syn(src, sport, dst, dport, seq);
            return;
        };
        self.pending.insert(key, PendingConnect { frame, seq });
        let (tx, waker) = (self.done_tx.clone(), self.waker.clone());
        let connect = thread::Builder::new().name("connect".into()).spawn(move || {
            let result = StdTcpStream::connect_timeout(&up, CONNECT_TIMEOUT);
            let _ = tx.send(Done::Connect { key, result });
            let _ = waker.wake();
        });
        if let Err(e) = connect {
            log::warn!("net: connect to {up}: {e}");
            self.pending.remove(&key);
            self.rst_syn(src, sport, dst, dport, seq);
        }
    }

    fn drain_done(&mut self) {
        while let Ok(d) = self.done_rx.try_recv() {
            match d {
                Done::Frames(f) => self.push_out(f),
                Done::Connect { key, result } => {
                    let Some(p) = self.pending.remove(&key) else { continue };
                    match result {
                        Ok(std_stream) => {
                            if let Err(e) = self.adopt_guest_conn(key, std_stream, p.frame) {
                                log::debug!("net: adopt {key:?}: {e}");
                                self.rst_syn(key.src, key.sport, key.dst, key.dport, p.seq);
                            }
                        }
                        Err(e) => {
                            log::debug!("net: connect for {key:?} failed: {e}");
                            self.rst_syn(key.src, key.sport, key.dst, key.dport, p.seq);
                        }
                    }
                }
            }
        }
    }

    fn new_tcp_socket() -> tcp::Socket<'static> {
        let mut s = tcp::Socket::new(
            tcp::SocketBuffer::new(vec![0; TCP_BUF]),
            tcp::SocketBuffer::new(vec![0; TCP_BUF]),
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
        self.conns.insert(
            key,
            TcpConn {
                handle,
                id,
                host,
                started: Instant::now(),
                established: false,
                host_read_open: true,
                host_write_open: true,
                want_read: true,
                write_blocked: false,
                dead: false,
            },
        );
        Ok(())
    }

    fn adopt_guest_conn(&mut self, key: TcpKey, stream: StdTcpStream, syn: Vec<u8>) -> io::Result<()> {
        let mut s = Self::new_tcp_socket();
        s.listen(IpListenEndpoint { addr: Some(IpAddress::Ipv4(key.dst)), port: key.dport })
            .map_err(|e| io::Error::other(format!("listen: {e}")))?;
        let handle = self.sockets.add(s);
        if let Err(e) = self.register_conn(key, handle, stream) {
            self.sockets.remove(handle);
            return Err(e);
        }
        self.device.incoming.push_back(syn);
        Ok(())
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
        let mut s = Self::new_tcp_socket();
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
        let Self { conns, sockets, scratch, .. } = self;
        for c in conns.values_mut() {
            Self::pump_conn(c, sockets, scratch);
        }
    }

    fn pump_conn(c: &mut TcpConn, sockets: &mut SocketSet<'static>, scratch: &mut [u8]) {
        if c.dead {
            return;
        }
        let sock = sockets.get_mut::<tcp::Socket>(c.handle);
        let state = sock.state();
        if !c.established {
            if matches!(state, tcp::State::Established | tcp::State::CloseWait) {
                c.established = true;
            } else if c.started.elapsed() > ESTABLISH_TIMEOUT && state != tcp::State::Closed {
                sock.abort();
                c.dead = true;
                return;
            }
        }
        if state == tcp::State::Closed && c.finished(sock) {
            c.dead = true;
            return;
        }
        if !c.established {
            return;
        }

        // guest -> host
        if c.host_write_open && !c.write_blocked {
            while sock.can_recv() {
                let r = sock.recv(|buf| match c.host.write(buf) {
                    Ok(n) => (n, Ok(n)),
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
            let _ = c.host.shutdown(Shutdown::Write);
            c.host_write_open = false;
        }

        // host -> guest
        if c.host_read_open && c.want_read {
            while sock.can_send() {
                let space = (sock.send_capacity() - sock.send_queue()).min(scratch.len());
                if space == 0 {
                    break;
                }
                match c.host.read(&mut scratch[..space]) {
                    Ok(0) => {
                        c.host_read_open = false;
                        sock.close();
                        break;
                    }
                    Ok(n) => {
                        let _ = sock.send_slice(&scratch[..n]);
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

    fn remove_conn(&mut self, key: TcpKey) {
        if let Some(mut c) = self.conns.remove(&key) {
            let _ = self.poll.registry().deregister(&mut c.host);
            let _ = c.host.shutdown(Shutdown::Both);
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
    }

    /// Number of live TCP connections (tests, diagnostics).
    pub fn tcp_connections(&self) -> usize {
        self.conns.len() + self.pending.len()
    }

    pub fn udp_flows(&self) -> usize {
        self.udp.len()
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
            if net.backlog() < MAX_BACKLOG {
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
            let mut busy = net.backlog() < MAX_BACKLOG && card.with_core(|c| c.transmit(&mut from_guest));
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
