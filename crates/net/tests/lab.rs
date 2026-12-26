//! The simulated internet and the record of the guest's activity.

use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::thread;
use std::time::Duration;

use common::*;
use net::frames;
use net::record::{EventKind, Protocol, Reason};
use net::{EventReader, HostFwd, NetEvent, PcapOptions, RecordOptions, Recorder, UserNetConfig};
use smoltcp::socket::{dhcpv4, tcp, udp};

mod common;

const DNS: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 3);

fn lab(o: RecordOptions) -> (Guest, EventReader) {
    let (record, events) = Recorder::new(o).unwrap();
    (Guest::new(UserNetConfig { simulated: true, record: Some(record), ..Default::default() }, true), events)
}

/// The events so far.
fn drain(r: &EventReader) -> Vec<NetEvent> {
    std::iter::from_fn(|| r.next(Duration::ZERO).ok()).collect()
}

fn resolve(g: &mut Guest, server: Ipv4Addr, name: &str) -> Ipv4Addr {
    let h = g.udp_socket(5300);
    let r = g.ask_udp(h, ep(server, 53), &query(name, 1));
    g.sockets.remove(h);
    let ip: [u8; 4] = r[r.len() - 4..].try_into().unwrap();
    ip.into()
}

#[test]
fn only_one_file_can_open_sockets() {
    // The rest of the crate asks `host::Outside`, which is closed in the simulated internet.
    for (name, text) in [
        ("usernet", include_str!("../src/usernet.rs")),
        ("sim", include_str!("../src/sim.rs")),
        ("record", include_str!("../src/record.rs")),
        ("inspect", include_str!("../src/inspect.rs")),
        ("frames", include_str!("../src/frames.rs")),
        ("dhcp", include_str!("../src/dhcp.rs")),
        ("e1000e", include_str!("../src/e1000e.rs")),
        ("virtio_net", include_str!("../src/virtio_net.rs")),
    ] {
        for call in ["::bind(", "::connect(", "connect_timeout(", "icmp_echo(", "host_dns_servers(", "is_this_pc(", "WinSock", "IpHelper", "Command::"] {
            assert!(!text.contains(call), "{name}.rs uses {call}");
        }
    }
}

#[test]
fn nothing_leaves_the_simulated_internet() {
    let server = TcpListener::bind("0.0.0.0:0").unwrap();
    server.set_nonblocking(true).unwrap();
    let port = server.local_addr().unwrap().port();
    let resolver = UdpSocket::bind("127.0.0.1:0").unwrap();
    resolver.set_nonblocking(true).unwrap();
    let mut addresses = vec![GW, Ipv4Addr::LOCALHOST, Ipv4Addr::new(192, 168, 0, 1), Ipv4Addr::new(1, 1, 1, 1)];
    let s = UdpSocket::bind("0.0.0.0:0").unwrap();
    if s.connect("1.1.1.1:9").is_ok()
        && let std::net::IpAddr::V4(ip) = s.local_addr().unwrap().ip()
    {
        addresses.push(ip); // this PC on its network
    }
    let host_port = free_port();
    let cfg = UserNetConfig {
        simulated: true,
        // The settings that open the most, and a forward to a port that is taken: all of it is ignored.
        host_access: true,
        lan_access: true,
        dns_upstream: Some(resolver.local_addr().unwrap()),
        hostfwd: vec![
            HostFwd { host: SocketAddr::from(([127, 0, 0, 1], host_port)), guest_port: 22 },
            HostFwd { host: server.local_addr().unwrap(), guest_port: 22 },
        ],
        ..Default::default()
    };
    let to = |ip| guest_to(&UserNetConfig::default(), ip);
    let mut g = Guest::new(cfg, true);
    for (i, ip) in addresses.into_iter().enumerate() {
        let h = g.connect(ip, port, 43000 + i as u16);
        let page = g.ask(h, b"GET / HTTP/1.1\r\n\r\n", b"</html>");
        assert!(page.starts_with(b"HTTP/1.1 200 OK"));
        for f in frames::udp_frames(&to(ip), 5000, port, b"hi", 1) {
            g.net.receive(f);
        }
        for f in frames::icmp_frame(&to(ip), 8, 0, [0, 1, 0, 1], b"ping", 1) {
            g.net.receive(f);
        }
        let mut pong = false;
        g.net.process();
        while let Some(f) = g.net.take_tx() {
            pong |= frames::parse_ipv4(&f).is_some_and(|v| v.proto == frames::PROTO_ICMP && v.src == ip && v.payload[0] == 0);
        }
        assert!(pong, "echo from {ip}");
    }
    assert_ne!(resolve(&mut g, DNS, "example.com"), Ipv4Addr::UNSPECIFIED);
    assert!(TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], host_port)), Duration::from_millis(500)).is_err());
    assert_eq!((g.net.outside_uses(), g.net.udp_flows()), (0, 0));
    assert!(server.accept().is_err(), "a connection reached this PC");
    assert!(resolver.recv(&mut [0; 8]).is_err(), "a query reached the resolver");
}

#[test]
fn dhcp_works_in_the_simulated_internet() {
    let mut g = Guest::new(UserNetConfig { simulated: true, ..Default::default() }, false);
    let h = g.sockets.add(dhcpv4::Socket::new());
    g.run_until("an address", |g| {
        matches!(g.sockets.get_mut::<dhcpv4::Socket>(h).poll(), Some(dhcpv4::Event::Configured(c)) if c.address.address() == GUEST_IP)
    });
}

#[test]
fn a_request_is_answered_and_recorded_with_its_name() {
    let (mut g, events) = lab(RecordOptions::default());
    // Any server will do, not only the one given by DHCP.
    let ip = resolve(&mut g, Ipv4Addr::new(8, 8, 8, 8), "www.MsftConnectTest.com");
    let h = g.connect(ip, 8080, 44000);
    let get = b"GET /connecttest.txt HTTP/1.1\r\nHost: www.msftconnecttest.com\r\nUser-Agent: NCSI\r\n\r\n";
    let page = g.ask(h, get, b"\r\n\r\nMicrosoft Connect Test");
    let post = b"POST /gate.php HTTP/1.1\r\nHost: c2.test\r\nConnection: close\r\nContent-Length: 6\r\n\r\nstolen";
    let second = g.ask(h, post, b"</html>");
    g.sockets.get_mut::<tcp::Socket>(h).close();
    g.run_until("the end", |g| g.net.tcp_connections() == 0);
    let e = drain(&events);
    let kinds: Vec<_> = e.iter().map(|e| e.kind).collect();
    use EventKind::*;
    assert_eq!(kinds, [DnsQuery, DnsAnswer, Open, Http, Http, Close]);
    assert!(e.iter().all(|e| e.name.as_deref() == Some("www.msftconnecttest.com")), "{e:?}");
    assert_eq!(e[1].dns.as_ref().unwrap().addresses, [ip]);
    let get_info = e[3].http.as_ref().unwrap();
    assert_eq!((get_info.path.as_str(), get_info.user_agent.as_deref()), ("/connecttest.txt", Some("NCSI")));
    let post_info = e[4].http.as_ref().unwrap();
    assert_eq!((post_info.host.as_deref(), post_info.body_bytes, e[4].payload.as_slice()), (Some("c2.test"), 6, &b"stolen"[..]));
    let end = &e[5];
    assert_eq!((end.protocol, end.src_port, end.dst_port, end.reason), (Protocol::Tcp, 44000, 8080, Some(Reason::Remote)));
    assert_eq!((end.sent, end.received), ((get.len() + post.len()) as u64, (page.len() + second.len()) as u64));
    assert!(e.windows(2).all(|w| w[0].ms <= w[1].ms));
    // As a line of JSON and back.
    let line = serde_json::to_string(&e[4]).unwrap();
    assert!(line.contains("\"payload\":\"73746f6c656e\"") && line.contains("\"kind\":\"http\""), "{line}");
    assert_eq!(serde_json::from_str::<NetEvent>(&line).unwrap(), e[4]);
}

/// A ClientHello with just a server name, TLS 1.2.
fn hello(name: &str) -> Vec<u8> {
    let n = name.len() as u8;
    let mut body = vec![3, 3];
    body.extend_from_slice(&[7; 32]);
    body.extend_from_slice(&[0, 0, 2, 0xC0, 0x2F, 1, 0, 0, n + 9, 0, 0, 0, n + 5, 0, n + 3, 0, 0, n]);
    body.extend_from_slice(name.as_bytes());
    let len = body.len() as u8;
    [&[0x16, 3, 1, 0, len + 4, 1, 0, 0, len][..], &body].concat()
}

#[test]
fn tls_is_recorded_and_closed() {
    let (mut g, events) = lab(RecordOptions::default());
    let ip = Ipv4Addr::new(203, 0, 113, 7);
    let h = g.connect(ip, 443, 44001);
    assert_eq!(g.ask(h, &hello("c2.evil.test"), &[2, 40]), [0x15, 3, 1, 0, 2, 2, 40]);
    g.run_until("the server's FIN", |g| !g.sockets.get::<tcp::Socket>(h).may_recv());
    g.sockets.get_mut::<tcp::Socket>(h).close();
    g.run_until("the end", |g| g.net.tcp_connections() == 0);
    let e = drain(&events);
    let kinds: Vec<_> = e.iter().map(|e| e.kind).collect();
    assert_eq!(kinds, [EventKind::Open, EventKind::Tls, EventKind::Close]);
    let tls = e[1].tls.as_ref().unwrap();
    assert_eq!((tls.sni.as_deref(), tls.version.as_str(), &tls.ciphers[..]), (Some("c2.evil.test"), "TLS 1.2", &[0xC02F][..]));
    assert_eq!(e[2].reason, Some(Reason::TlsNotIntercepted));
}

#[test]
fn other_protocols_are_listened_to() {
    let (mut g, events) = lab(RecordOptions { preview: 16, ..Default::default() });
    let ip = Ipv4Addr::new(198, 51, 100, 1);
    let h = g.connect(ip, 4444, 44002);
    g.run_until("the connection", |g| g.sockets.get::<tcp::Socket>(h).may_send());
    g.sockets.get_mut::<tcp::Socket>(h).send_slice(b"\x01\x02hello").unwrap();
    // Reported while the connection is still open.
    let mut e = Vec::new();
    g.run_until("the data", |_| {
        e.extend(drain(&events));
        e.len() == 2
    });
    assert_eq!((e[1].kind, e[1].payload.as_slice()), (EventKind::Data, &b"\x01\x02hello"[..]));
    // Then a lot more: what is kept has a limit, what is counted does not.
    let mut sent = 0;
    g.run_until("everything sent", |g| {
        let s = g.sockets.get_mut::<tcp::Socket>(h);
        if s.can_send() {
            sent += s.send_slice(&vec![b'x'; 200_000 - sent]).unwrap();
        }
        sent == 200_000
    });
    g.sockets.get_mut::<tcp::Socket>(h).close();
    g.run_until("the end", |g| g.net.tcp_connections() == 0);
    let e = drain(&events);
    assert_eq!(e.iter().filter(|e| e.kind == EventKind::Data).count(), 63);
    assert!(e.iter().all(|e| e.payload.len() <= 16));
    assert_eq!((e.last().unwrap().sent, e.last().unwrap().reason), (200_007, Some(Reason::Guest)));

    let mail = g.connect(ip, 25, 44003);
    g.ask(mail, b"", b"220 ");
    g.ask(mail, b"EHLO me\r\nMAIL FROM:<a@b>\r\nRCPT TO:<c@d>\r\nDATA\r\n", b"354 ");
    g.ask(mail, b"secrets\r\n.\r\nQUIT\r\n", b"221 ");
    let h = g.connect(ip, 53, 44004);
    let q = query("tcp.test", 1);
    let r = g.ask(h, &[&[0, q.len() as u8][..], &q].concat(), &[0xC0, 12, 0, 1, 0, 1]);
    assert_eq!(r[1] as usize, r.len() - 2);
    let answers: Vec<_> = drain(&events).into_iter().filter(|e| e.kind == EventKind::DnsAnswer).collect();
    assert_eq!((answers.len(), answers[0].name.as_deref()), (1, Some("tcp.test")));
}

#[test]
fn connections_to_one_place_are_not_mixed_up() {
    let (mut g, events) = lab(RecordOptions::default());
    let ip = Ipv4Addr::new(203, 0, 113, 8);
    // Closes some of them so that there are gaps among the sockets.
    for round in 0..3u16 {
        let all: Vec<_> = (0..20).map(|i| (45000 + round * 100 + i, g.connect(ip, 80, 45000 + round * 100 + i))).collect();
        for (port, h) in &all {
            let r = format!("GET /{port} HTTP/1.1\r\n\r\n");
            g.ask(*h, r.as_bytes(), b"</html>");
        }
        for (port, h) in all {
            if port % 2 == 0 {
                g.sockets.get_mut::<tcp::Socket>(h).abort();
            }
        }
        g.step();
    }
    let requests: Vec<_> = drain(&events).into_iter().filter(|e| e.kind == EventKind::Http).collect();
    assert_eq!(requests.len(), 60);
    for e in requests {
        assert_eq!(e.http.unwrap().path, format!("/{}", e.src_port));
    }
}

fn syn(sport: u16, dport: u16) -> Vec<u8> {
    let cfg = UserNetConfig::default();
    let e = guest_to(&cfg, Ipv4Addr::new(203, 0, 113, 9));
    let mut t = vec![0u8; 20];
    t[..2].copy_from_slice(&sport.to_be_bytes());
    t[2..4].copy_from_slice(&dport.to_be_bytes());
    (t[12], t[13], t[14]) = (0x50, 2, 0x20);
    let mut pseudo = [&e.src_ip.octets()[..], &e.dst_ip.octets(), &[0, 6, 0, 20]].concat();
    pseudo.extend_from_slice(&t);
    let c = frames::csum_fold(frames::csum_add(0, &pseudo));
    t[16..18].copy_from_slice(&c.to_be_bytes());
    frames::ip_payload_frames(&e, frames::PROTO_TCP, &t, 1).remove(0)
}

#[test]
fn floods_do_not_grow_anything() {
    let (mut g, events) = lab(RecordOptions { queue: 100, ..Default::default() });
    for i in 0..2000u16 {
        g.net.receive(syn(10_000 + i, 80));
        for f in frames::udp_frames(&guest_to(&UserNetConfig::default(), DNS), 9000 + i, 53, &query(&format!("x{i}.test"), 1), 1) {
            g.net.receive(f);
        }
        g.net.process();
        while g.net.take_tx().is_some() {}
    }
    assert_eq!(g.net.tcp_connections(), 256);
    assert_eq!(drain(&events).len(), 100);
    assert!(events.dropped() > 4000, "{}", events.dropped());
}

#[test]
fn a_syn_with_a_bad_checksum_leaves_no_listener() {
    let (mut g, events) = lab(RecordOptions::default());
    let mut bad = syn(20_000, 80);
    let n = bad.len();
    bad[n - 4] ^= 0x55;
    g.net.receive(bad);
    g.net.process();
    let left = g.net.tcp_connections();
    assert!(drain(&events).is_empty());
    // It would take the next connection to the same place, under the wrong port.
    let h = g.connect(Ipv4Addr::new(203, 0, 113, 9), 80, 20_001);
    g.ask(h, b"GET / HTTP/1.1\r\n\r\n", b"</html>");
    assert!(drain(&events).iter().all(|e| e.src_port == 20_001));
    assert_eq!(left, 0);
}

#[test]
fn traffic_that_goes_nowhere_is_recorded_once() {
    let (mut g, events) = lab(RecordOptions::default());
    let mut v6 = vec![0u8; 14 + 48];
    v6[12..14].copy_from_slice(&[0x86, 0xDD]);
    (v6[14], v6[20]) = (0x60, 17);
    v6[56..58].copy_from_slice(&546u16.to_be_bytes()[..]);
    let to = guest_to(&UserNetConfig::default(), Ipv4Addr::new(239, 255, 255, 250));
    for _ in 0..50 {
        g.net.receive(v6.clone());
        g.net.receive(frames::udp_frames(&to, 1900, 1900, b"M-SEARCH", 1).remove(0));
        g.net.process();
    }
    drop(g);
    let e = drain(&events);
    let refused: Vec<_> = e.iter().filter(|e| e.kind == EventKind::Refused).collect();
    assert_eq!(refused.len(), 2);
    assert!(refused[0].src.is_ipv6() && refused.iter().all(|e| e.reason == Some(Reason::Blocked)));
    let last = e.iter().find(|e| e.kind == EventKind::Close && e.dst_port == 1900).unwrap();
    assert_eq!((last.sent, last.reason), (400, Some(Reason::Stopped)));
}

#[test]
fn the_pcap_file_has_the_frames_and_a_limit() {
    let path = std::env::temp_dir().join(format!("sharpnessvm-net-{}.pcap", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let pcap = || Some(PcapOptions { path: path.clone(), max_bytes: 5000 });
    let (mut g, events) = lab(RecordOptions { pcap: pcap(), ..Default::default() });
    assert!(Recorder::new(RecordOptions { pcap: pcap(), ..Default::default() }).is_err(), "overwrote a file");
    resolve(&mut g, DNS, "first.test");
    for _ in 0..200 {
        g.net.receive(syn(1, 0));
    }
    drop(g);
    // The file is written by another thread, which ends once the recorder is gone.
    let end = std::time::Instant::now() + Duration::from_secs(5);
    while events.pcap_missed() < 100 && std::time::Instant::now() < end {
        thread::sleep(Duration::from_millis(5));
    }
    thread::sleep(Duration::from_millis(100));
    let b = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert!(b.len() > 4000 && b.len() <= 5000, "{}", b.len());
    let u32_at = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap()) as usize;
    assert_eq!((u32_at(0), u32_at(20)), (0xA1B2_C3D4, 1));
    let (mut at, mut frames) = (24, 0);
    while at < b.len() {
        assert_eq!(u32_at(at + 8), u32_at(at + 12));
        at += 16 + u32_at(at + 8);
        frames += 1;
    }
    assert_eq!(at, b.len());
    assert!(b.windows(5).any(|w| w == b"first"));
    assert!(events.pcap_missed() + frames >= 200);
}

#[test]
fn the_real_network_is_recorded_too() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        use std::io::{Read, Write};
        let (mut s, _) = listener.accept().unwrap();
        let mut b = [0; 1024];
        let n = s.read(&mut b).unwrap();
        s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").unwrap();
        while s.read(&mut b).unwrap_or(0) > 0 {}
        n
    });
    let resolver = UdpSocket::bind("127.0.0.1:0").unwrap();
    let upstream = resolver.local_addr().unwrap();
    let dns = thread::spawn(move || {
        let mut b = [0; 512];
        let (n, from) = resolver.recv_from(&mut b).unwrap();
        // The name leads to the gateway, which is this PC, and to an address that is not allowed.
        (b[2], b[7]) = (0x81, 2);
        let mut r = b[..n].to_vec();
        for ip in [[10, 0, 2, 2], [192, 168, 77, 1]] {
            r.extend_from_slice(&[0xC0, 12, 0, 1, 0, 1, 0, 0, 0, 9, 0, 4]);
            r.extend_from_slice(&ip);
        }
        resolver.send_to(&r, from).unwrap();
    });
    let (record, events) = Recorder::new(RecordOptions::default()).unwrap();
    let cfg = UserNetConfig { dns_upstream: Some(upstream), lan_access: false, record: Some(record), ..Default::default() };
    let mut g = Guest::new(cfg, true);
    let u = g.udp_socket(5301);
    g.ask_udp(u, ep(DNS, 53), &query("rebind.test", 1));
    let h = g.connect(GW, port, 46000);
    g.ask(h, b"GET /x HTTP/1.1\r\nHost: rebind.test\r\n\r\n", b"ok");
    g.sockets.get_mut::<tcp::Socket>(h).close();
    // A name does not open the way to the private address behind it.
    let lan = Ipv4Addr::new(192, 168, 77, 1);
    let blocked = g.connect(lan, 80, 46001);
    g.run_until("the refusal", |g| g.sockets.get::<tcp::Socket>(blocked).state() == tcp::State::Closed);
    g.sockets.get_mut::<udp::Socket>(u).send_slice(b"hi", ep(lan, 9)).unwrap();
    g.run_until("the end", |g| g.net.tcp_connections() == 0);
    dns.join().unwrap();
    assert!(server.join().unwrap() > 0);
    drop(g);
    let e = drain(&events);
    let find = |kind, port| e.iter().find(|e| e.kind == kind && e.dst_port == port).unwrap_or_else(|| panic!("{kind:?} {e:#?}"));
    assert_eq!(find(EventKind::DnsAnswer, 53).dns.as_ref().unwrap().addresses, [GW, lan]);
    let http = find(EventKind::Http, port);
    assert_eq!((http.http.as_ref().unwrap().path.as_str(), http.name.as_deref()), ("/x", Some("rebind.test")));
    let close = find(EventKind::Close, port);
    assert_eq!((close.received, close.reason), (40, Some(Reason::Guest)));
    assert_eq!(find(EventKind::Refused, 80).reason, Some(Reason::Blocked));
    assert_eq!(find(EventKind::Refused, 9).reason, Some(Reason::Blocked));
    let failed = free_port();
    let (record, events) = Recorder::new(RecordOptions::default()).unwrap();
    let mut g = Guest::new(UserNetConfig { record: Some(record), ..Default::default() }, true);
    let h = g.connect(GW, failed, 46002);
    g.run_until("the refusal", |g| g.sockets.get::<tcp::Socket>(h).state() == tcp::State::Closed);
    assert_eq!(drain(&events)[0].reason, Some(Reason::Failed));
}
