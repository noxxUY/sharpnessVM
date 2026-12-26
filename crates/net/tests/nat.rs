//! End-to-end tests of the NAT engine. A second smoltcp stack plays the guest.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::thread;
use std::time::{Duration, Instant};

use net::frames::{self, Endpoints};
use net::{HostFwd, UserNet, UserNetConfig};
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::{dhcpv4, tcp, udp};
use smoltcp::time::Instant as SI;
use smoltcp::wire::{EthernetAddress, HardwareAddress, IpAddress, IpCidr, IpEndpoint};

struct GDev {
    rx: VecDeque<Vec<u8>>,
    tx: VecDeque<Vec<u8>>,
}
struct R(Vec<u8>);
struct T<'a>(&'a mut VecDeque<Vec<u8>>);
impl RxToken for R {
    fn consume<X, F: FnOnce(&[u8]) -> X>(self, f: F) -> X {
        f(&self.0)
    }
}
impl TxToken for T<'_> {
    fn consume<X, F: FnOnce(&mut [u8]) -> X>(self, n: usize, f: F) -> X {
        let mut b = vec![0; n];
        let r = f(&mut b);
        self.0.push_back(b);
        r
    }
}
impl Device for GDev {
    type RxToken<'a> = R;
    type TxToken<'a> = T<'a>;
    fn receive(&mut self, _: SI) -> Option<(R, T<'_>)> {
        let f = self.rx.pop_front()?;
        Some((R(f), T(&mut self.tx)))
    }
    fn transmit(&mut self, _: SI) -> Option<T<'_>> {
        Some(T(&mut self.tx))
    }
    fn capabilities(&self) -> DeviceCapabilities {
        let mut c = DeviceCapabilities::default();
        c.medium = Medium::Ethernet;
        c.max_transmission_unit = 1514;
        c
    }
}

struct Guest {
    net: UserNet,
    iface: Interface,
    dev: GDev,
    sockets: SocketSet<'static>,
    t0: Instant,
}

const GUEST_IP: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 15);
const GW: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 2);

impl Guest {
    fn new(cfg: UserNetConfig, configure_ip: bool) -> Self {
        let mut dev = GDev { rx: VecDeque::new(), tx: VecDeque::new() };
        let t0 = Instant::now();
        let mut iface = Interface::new(
            Config::new(HardwareAddress::Ethernet(EthernetAddress(cfg.mac))),
            &mut dev,
            SI::from_millis(0),
        );
        if configure_ip {
            iface.update_ip_addrs(|a| {
                a.push(IpCidr::new(IpAddress::Ipv4(GUEST_IP), 24)).unwrap();
            });
            iface.routes_mut().add_default_ipv4_route(GW).unwrap();
        }
        let net = UserNet::new(cfg).unwrap();
        Guest { net, iface, dev, sockets: SocketSet::new(vec![]), t0 }
    }

    fn now(&self) -> SI {
        SI::from_millis(self.t0.elapsed().as_millis() as i64)
    }

    fn step(&mut self) {
        let now = self.now();
        self.iface.poll(now, &mut self.dev, &mut self.sockets);
        while let Some(f) = self.dev.tx.pop_front() {
            self.net.receive(f);
        }
        self.net.process();
        self.net.wait(Some(Duration::from_millis(1)));
        self.net.process();
        while let Some(f) = self.net.take_tx() {
            self.dev.rx.push_back(f);
        }
    }

    /// Steps until `cond` is true; panics after 10 s.
    fn run_until(&mut self, what: &str, mut cond: impl FnMut(&mut Guest) -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            self.step();
            if cond(self) {
                return;
            }
        }
        panic!("timed out waiting for: {what}");
    }

    fn tcp_socket(&mut self) -> SocketHandle {
        self.sockets.add(tcp::Socket::new(
            tcp::SocketBuffer::new(vec![0; 64 * 1024]),
            tcp::SocketBuffer::new(vec![0; 64 * 1024]),
        ))
    }

    fn udp_socket(&mut self, port: u16) -> SocketHandle {
        let mut s = udp::Socket::new(
            udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 8], vec![0; 8192]),
            udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 8], vec![0; 8192]),
        );
        s.bind(port).unwrap();
        self.sockets.add(s)
    }
}

fn ep(ip: Ipv4Addr, port: u16) -> IpEndpoint {
    IpEndpoint::new(IpAddress::Ipv4(ip), port)
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

#[test]
fn dhcp_handshake() {
    let mut g = Guest::new(UserNetConfig::default(), false);
    let h = g.sockets.add(dhcpv4::Socket::new());
    let mut got = None;
    g.run_until("dhcp configured", |g| {
        if let Some(dhcpv4::Event::Configured(c)) = g.sockets.get_mut::<dhcpv4::Socket>(h).poll() {
            got = Some((c.address, c.router, c.dns_servers.iter().copied().collect::<Vec<_>>()));
            true
        } else {
            false
        }
    });
    let (addr, router, dns) = got.unwrap();
    assert_eq!(addr.address(), GUEST_IP);
    assert_eq!(addr.prefix_len(), 24);
    assert_eq!(router, Some(GW));
    assert_eq!(dns, vec![Ipv4Addr::new(10, 0, 2, 3)]);
}

#[test]
fn tcp_nat_echo_with_backpressure() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let mut buf = [0u8; 8192];
        loop {
            let n = s.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            s.write_all(&buf[..n]).unwrap();
        }
    });
    let mut g = Guest::new(UserNetConfig::default(), true);
    let h = g.tcp_socket();
    let cx = g.iface.context();
    g.sockets.get_mut::<tcp::Socket>(h).connect(cx, ep(GW, port), 40000).unwrap();

    // 1 MiB: far larger than any buffer, so back-pressure must work in both directions.
    let total = 1 << 20;
    let data: Vec<u8> = (0..total).map(|i| (i * 7 + i / 251) as u8).collect();
    let (mut sent, mut recvd) = (0usize, Vec::with_capacity(total));
    let mut closed = false;
    g.run_until("echo of 1 MiB", |g| {
        let s = g.sockets.get_mut::<tcp::Socket>(h);
        if sent < total && s.can_send() {
            sent += s.send_slice(&data[sent..]).unwrap();
        }
        if sent == total && !closed {
            s.close();
            closed = true;
        }
        while s.can_recv() {
            s.recv(|b| {
                recvd.extend_from_slice(b);
                (b.len(), ())
            })
            .unwrap();
        }
        recvd.len() == total
    });
    assert!(recvd == data, "echoed data differs");
    // Server sees EOF after the guest FIN, closes, and the table drains.
    g.run_until("connection cleanup", |g| g.net.tcp_connections() == 0);
    server.join().unwrap();
}

#[test]
fn tcp_connection_refused_sends_rst() {
    let port = free_port(); // nobody listens
    let mut g = Guest::new(UserNetConfig::default(), true);
    let h = g.tcp_socket();
    let cx = g.iface.context();
    g.sockets.get_mut::<tcp::Socket>(h).connect(cx, ep(GW, port), 40001).unwrap();
    g.run_until("socket closed by RST", |g| g.sockets.get::<tcp::Socket>(h).state() == tcp::State::Closed);
    assert_eq!(g.net.tcp_connections(), 0);
}

#[test]
fn tcp_host_close_reaches_guest() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        s.write_all(b"hello").unwrap();
    });
    let mut g = Guest::new(UserNetConfig::default(), true);
    let h = g.tcp_socket();
    let cx = g.iface.context();
    g.sockets.get_mut::<tcp::Socket>(h).connect(cx, ep(GW, port), 40002).unwrap();
    let mut got = Vec::new();
    g.run_until("data then FIN", |g| {
        let s = g.sockets.get_mut::<tcp::Socket>(h);
        while s.can_recv() {
            s.recv(|b| {
                got.extend_from_slice(b);
                (b.len(), ())
            })
            .unwrap();
        }
        got == b"hello" && !s.may_recv()
    });
    g.sockets.get_mut::<tcp::Socket>(h).close();
    g.run_until("cleanup", |g| g.net.tcp_connections() == 0);
    server.join().unwrap();
}

#[test]
fn udp_nat_roundtrip() {
    let server = UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    server.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let t = thread::spawn(move || {
        let mut b = [0u8; 2048];
        let (n, from) = server.recv_from(&mut b).unwrap();
        let mut reply = b"re:".to_vec();
        reply.extend_from_slice(&b[..n]);
        server.send_to(&reply, from).unwrap();
    });
    let mut g = Guest::new(UserNetConfig::default(), true);
    let h = g.udp_socket(5000);
    g.sockets.get_mut::<udp::Socket>(h).send_slice(b"ping", ep(GW, port)).unwrap();
    let mut reply = None;
    g.run_until("udp reply", |g| {
        if let Ok((d, meta)) = g.sockets.get_mut::<udp::Socket>(h).recv() {
            reply = Some((d.to_vec(), meta.endpoint));
            true
        } else {
            false
        }
    });
    let (d, from) = reply.unwrap();
    assert_eq!(d, b"re:ping");
    assert_eq!(from, ep(GW, port));
    assert_eq!(g.net.udp_flows(), 1);
    t.join().unwrap();
}

#[test]
fn dns_relay_to_fake_resolver() {
    let server = UdpSocket::bind("127.0.0.1:0").unwrap();
    let upstream = server.local_addr().unwrap();
    server.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let t = thread::spawn(move || {
        let mut b = [0u8; 512];
        let (n, from) = server.recv_from(&mut b).unwrap();
        b[2] |= 0x80; // QR: response
        server.send_to(&b[..n], from).unwrap();
    });
    let cfg = UserNetConfig { dns_upstream: Some(upstream), ..Default::default() };
    let mut g = Guest::new(cfg, true);
    let h = g.udp_socket(5001);
    // Minimal query for example.com A.
    let mut q = vec![0x12, 0x34, 0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0];
    q.extend_from_slice(b"\x07example\x03com\x00\x00\x01\x00\x01");
    let dns = Ipv4Addr::new(10, 0, 2, 3);
    g.sockets.get_mut::<udp::Socket>(h).send_slice(&q, ep(dns, 53)).unwrap();
    let mut reply = None;
    g.run_until("dns reply", |g| {
        if let Ok((d, meta)) = g.sockets.get_mut::<udp::Socket>(h).recv() {
            reply = Some((d.to_vec(), meta.endpoint));
            true
        } else {
            false
        }
    });
    let (d, from) = reply.unwrap();
    assert_eq!(from, ep(dns, 53));
    assert_eq!(&d[..2], &[0x12, 0x34]);
    assert!(d[2] & 0x80 != 0);
    assert_eq!(d.len(), q.len());
    t.join().unwrap();
}

fn guest_to(cfg: &UserNetConfig, dst: Ipv4Addr) -> Endpoints {
    Endpoints { src_mac: cfg.mac, dst_mac: cfg.gateway_mac, src_ip: GUEST_IP, dst_ip: dst }
}

fn wait_frames(net: &mut UserNet, want: usize) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let end = Instant::now() + Duration::from_secs(5);
    while out.len() < want && Instant::now() < end {
        net.process();
        while let Some(f) = net.take_tx() {
            out.push(f);
        }
        if out.len() < want {
            net.wait(Some(Duration::from_millis(5)));
        }
    }
    out
}

fn echo_roundtrip(dst: Ipv4Addr) -> Option<Vec<u8>> {
    let cfg = UserNetConfig::default();
    let mut net = UserNet::new(cfg.clone()).unwrap();
    for f in frames::icmp_frame(&guest_to(&cfg, dst), 8, 0, [0x12, 0x34, 0, 7], b"abcdefgh", 1) {
        net.receive(f);
    }
    let out = wait_frames(&mut net, 1);
    let f = out.first()?;
    let v = frames::parse_ipv4(f).unwrap();
    assert_eq!(v.proto, frames::PROTO_ICMP);
    assert_eq!(v.src, dst);
    assert_eq!(v.dst, GUEST_IP);
    assert_eq!(&f[..6], &cfg.mac);
    // Type 0 (echo reply), same id/seq and payload; checksum verifies.
    assert_eq!(&v.payload[..2], &[0, 0]);
    assert_eq!(&v.payload[4..8], &[0x12, 0x34, 0, 7]);
    assert_eq!(&v.payload[8..], b"abcdefgh");
    assert_eq!(frames::csum_fold(frames::csum_add(0, v.payload)), 0);
    Some(v.payload.to_vec())
}

#[test]
fn icmp_echo_to_gateway_and_dns() {
    assert!(echo_roundtrip(GW).is_some());
    assert!(echo_roundtrip(Ipv4Addr::new(10, 0, 2, 3)).is_some());
}

#[test]
fn icmp_echo_to_external_host_uses_windows_icmp() {
    // Loopback needs no network, but still goes through IcmpSendEcho.
    assert!(echo_roundtrip(Ipv4Addr::LOCALHOST).is_some());
}

#[test]
fn hostfwd_reaches_guest_listener() {
    let host_port = free_port();
    let cfg = UserNetConfig {
        hostfwd: vec![HostFwd { host: SocketAddr::from(([127, 0, 0, 1], host_port)), guest_port: 22 }],
        ..Default::default()
    };
    let mut g = Guest::new(cfg, true);
    let lh = g.tcp_socket();
    g.sockets.get_mut::<tcp::Socket>(lh).listen(22).unwrap();

    let mut client = TcpStream::connect(("127.0.0.1", host_port)).unwrap();
    client.set_read_timeout(Some(Duration::from_millis(1))).unwrap();
    client.write_all(b"SSH-2.0-test\r\n").unwrap();
    let mut seen = Vec::new();
    let mut reply = Vec::new();
    g.run_until("guest sees data and replies", |g| {
        let s = g.sockets.get_mut::<tcp::Socket>(lh);
        while s.can_recv() {
            s.recv(|b| {
                seen.extend_from_slice(b);
                (b.len(), ())
            })
            .unwrap();
        }
        if seen == b"SSH-2.0-test\r\n" && s.can_send() && reply.is_empty() {
            s.send_slice(b"SSH-2.0-guest\r\n").unwrap();
        }
        let mut buf = [0u8; 64];
        if let Ok(n) = client.read(&mut buf) {
            reply.extend_from_slice(&buf[..n]);
        }
        reply == b"SSH-2.0-guest\r\n"
    });
}

#[test]
fn fragments_large_udp_replies() {
    let ep = Endpoints { src_mac: [1; 6], dst_mac: [2; 6], src_ip: GW, dst_ip: GUEST_IP };
    let data = vec![0xAB; 4000];
    let fs = frames::udp_frames(&ep, 53, 5000, &data, 9);
    assert_eq!(fs.len(), 3);
    assert!(fs.iter().all(|f| f.len() <= 1514));
    // Reassemble and check the UDP length covers all data.
    let mut payload = Vec::new();
    for (i, f) in fs.iter().enumerate() {
        let field = u16::from_be_bytes([f[20], f[21]]);
        assert_eq!(field & 0x2000 != 0, i + 1 < fs.len());
        assert_eq!((field & 0x1FFF) as usize * 8, payload.len());
        payload.extend_from_slice(&f[34..]);
    }
    assert_eq!(payload.len(), 4008);
    assert_eq!(&payload[8..], &data[..]);
}

#[test]
fn a_refused_forward_is_closed_and_forgotten() {
    let host_port = free_port();
    let cfg = UserNetConfig {
        hostfwd: vec![HostFwd { host: SocketAddr::from(([127, 0, 0, 1], host_port)), guest_port: 22 }],
        ..Default::default()
    };
    let mut g = Guest::new(cfg, true); // nobody listens on 22
    let mut client = TcpStream::connect(("127.0.0.1", host_port)).unwrap();
    client.set_read_timeout(Some(Duration::from_millis(1))).unwrap();
    let mut seen = false;
    g.run_until("the client is told", |g| {
        seen |= g.net.tcp_connections() == 1;
        let closed = match client.read(&mut [0; 8]) {
            Ok(n) => n == 0,
            Err(e) => !matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut),
        };
        seen && closed && g.net.tcp_connections() == 0
    });
}

#[test]
fn a_slow_reader_gets_everything_after_the_guest_closed() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (go, wait) = std::sync::mpsc::channel();
    let server = thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        s.shutdown(std::net::Shutdown::Write).unwrap(); // so that the guest's side ends with its own FIN
        wait.recv().unwrap();
        let mut all = Vec::new();
        s.read_to_end(&mut all).unwrap();
        all.len()
    });
    let mut g = Guest::new(UserNetConfig::default(), true);
    let h = g.tcp_socket();
    let cx = g.iface.context();
    g.sockets.get_mut::<tcp::Socket>(h).connect(cx, ep(GW, port), 40003).unwrap();
    // Sends until the host's buffers are full and ours hold something, then closes.
    let (mut sent, mut last) = (0, Instant::now());
    g.run_until("everything is full", |g| {
        let s = g.sockets.get_mut::<tcp::Socket>(h);
        if s.can_send() {
            let n = s.send_slice(&[7; 16 * 1024]).unwrap();
            if n > 0 {
                (sent, last) = (sent + n, Instant::now());
            }
        }
        sent > 0 && last.elapsed() > Duration::from_millis(300)
    });
    g.sockets.get_mut::<tcp::Socket>(h).close();
    go.send(()).unwrap();
    g.run_until("the end", |g| g.net.tcp_connections() == 0);
    assert_eq!(server.join().unwrap(), sent);
}

#[test]
fn new_udp_flows_replace_the_oldest() {
    let server = UdpSocket::bind("127.0.0.1:0").unwrap();
    server.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let port = server.local_addr().unwrap().port();
    let cfg = UserNetConfig::default();
    let to = guest_to(&cfg, GW);
    let mut net = UserNet::new(cfg).unwrap();
    for i in 0..600u16 {
        for f in frames::udp_frames(&to, 10000 + i, port, &i.to_le_bytes(), i) {
            net.receive(f);
        }
        net.process();
    }
    assert_eq!(net.udp_flows(), 512);
    let mut b = [0; 8];
    while server.recv(&mut b).unwrap() != 2 || u16::from_le_bytes([b[0], b[1]]) != 599 {}
}

#[test]
fn without_host_access_no_address_leads_to_this_pc() {
    // Listens on every address, as a careless program would.
    // Windows may hand out a TCP port whose UDP twin is taken.
    let (tcp_server, udp_server) = (0..50)
        .find_map(|_| {
            let tcp = TcpListener::bind("0.0.0.0:0").unwrap();
            let udp = UdpSocket::bind(tcp.local_addr().unwrap()).ok()?;
            Some((tcp, udp))
        })
        .unwrap();
    tcp_server.set_nonblocking(true).unwrap();
    let port = tcp_server.local_addr().unwrap().port();
    udp_server.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
    let mut addresses = vec![GW, Ipv4Addr::LOCALHOST, Ipv4Addr::new(127, 1, 2, 3)];
    // The address on the local network, if there is one.
    let s = UdpSocket::bind("0.0.0.0:0").unwrap();
    if s.connect("1.1.1.1:9").is_ok()
        && let std::net::IpAddr::V4(ip) = s.local_addr().unwrap().ip()
    {
        addresses.push(ip);
    }
    for allowed in [true, false] {
        for &ip in &addresses {
            let mut g = Guest::new(UserNetConfig { host_access: allowed, ..Default::default() }, true);
            let h = g.tcp_socket();
            let cx = g.iface.context();
            g.sockets.get_mut::<tcp::Socket>(h).connect(cx, ep(ip, port), 40010).unwrap();
            let want = if allowed { tcp::State::Established } else { tcp::State::Closed };
            g.run_until("the connection is decided", |g| g.sockets.get::<tcp::Socket>(h).state() == want);
            assert_eq!(tcp_server.accept().is_ok(), allowed, "TCP to {ip}");
            for f in frames::udp_frames(&guest_to(&UserNetConfig::default(), ip), 5000, port, b"hi", 1) {
                g.net.receive(f);
            }
            g.net.process();
            assert_eq!(udp_server.recv(&mut [0; 8]).is_ok(), allowed, "UDP to {ip}");
        }
    }
}

#[test]
fn without_host_access_forwards_and_the_internet_still_work() {
    assert!(!net::host::is_this_pc(Ipv4Addr::new(1, 1, 1, 1)) || UdpSocket::bind("0.0.0.0:0").unwrap().connect("1.1.1.1:9").is_err());
    let host_port = free_port();
    let cfg = UserNetConfig {
        hostfwd: vec![HostFwd { host: SocketAddr::from(([127, 0, 0, 1], host_port)), guest_port: 22 }],
        host_access: false,
        ..Default::default()
    };
    let mut g = Guest::new(cfg, true);
    let h = g.tcp_socket();
    g.sockets.get_mut::<tcp::Socket>(h).listen(22).unwrap();
    let _client = TcpStream::connect(("127.0.0.1", host_port)).unwrap();
    g.run_until("the forward", |g| g.sockets.get::<tcp::Socket>(h).state() == tcp::State::Established);
}

#[test]
fn without_lan_access_only_the_internet_is_left() {
    let local = net::host::is_local_network;
    for ip in ["10.1.2.3", "172.16.0.1", "172.31.255.1", "192.168.0.1", "169.254.169.254", "100.64.0.1", "198.18.0.1", "127.0.0.1", "0.1.2.3", "240.0.0.1"] {
        assert!(local(ip.parse().unwrap()), "{ip}");
    }
    for ip in ["1.1.1.1", "8.8.8.8", "172.32.0.1", "100.128.0.1", "192.169.0.1"] {
        assert!(!local(ip.parse().unwrap()), "{ip}");
    }
    // Refused at once, without a packet leaving this PC.
    for host_access in [true, false] {
        let mut g = Guest::new(UserNetConfig { host_access, lan_access: false, ..Default::default() }, true);
        for (i, ip) in [Ipv4Addr::new(192, 168, 77, 1), Ipv4Addr::new(10, 77, 0, 1), Ipv4Addr::new(169, 254, 169, 254)].into_iter().enumerate() {
            let h = g.tcp_socket();
            let cx = g.iface.context();
            g.sockets.get_mut::<tcp::Socket>(h).connect(cx, ep(ip, 80), 41000 + i as u16).unwrap();
            g.run_until("the refusal", |g| g.sockets.get::<tcp::Socket>(h).state() == tcp::State::Closed);
            for f in frames::udp_frames(&guest_to(&UserNetConfig::default(), ip), 5000, 9, b"hi", 1) {
                g.net.receive(f);
            }
            assert_eq!(g.net.udp_flows(), 0, "UDP to {ip}");
        }
    }
    // The other way around: the programs of this PC stay within reach.
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut g = Guest::new(UserNetConfig { lan_access: false, ..Default::default() }, true);
    let h = g.tcp_socket();
    let cx = g.iface.context();
    g.sockets.get_mut::<tcp::Socket>(h).connect(cx, ep(GW, server.local_addr().unwrap().port()), 42000).unwrap();
    g.run_until("the connection", |g| g.sockets.get::<tcp::Socket>(h).state() == tcp::State::Established);
}
