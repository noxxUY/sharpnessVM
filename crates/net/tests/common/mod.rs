//! A guest made of a second smoltcp stack, shared by the tests.
#![allow(dead_code)]

use std::collections::VecDeque;
use std::net::{Ipv4Addr, TcpListener};
use std::time::{Duration, Instant};

use net::frames::Endpoints;
use net::{UserNet, UserNetConfig};
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::{tcp, udp};
use smoltcp::time::Instant as SI;
use smoltcp::wire::{EthernetAddress, HardwareAddress, IpAddress, IpCidr, IpEndpoint};

pub struct GDev {
    pub rx: VecDeque<Vec<u8>>,
    pub tx: VecDeque<Vec<u8>>,
}
pub struct R(Vec<u8>);
pub struct T<'a>(&'a mut VecDeque<Vec<u8>>);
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

pub struct Guest {
    pub net: UserNet,
    pub iface: Interface,
    pub dev: GDev,
    pub sockets: SocketSet<'static>,
    pub t0: Instant,
}

pub const GUEST_IP: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 15);
pub const GW: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 2);

impl Guest {
    pub fn new(cfg: UserNetConfig, configure_ip: bool) -> Self {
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

    pub fn now(&self) -> SI {
        SI::from_millis(self.t0.elapsed().as_millis() as i64)
    }

    pub fn step(&mut self) {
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
    pub fn run_until(&mut self, what: &str, mut cond: impl FnMut(&mut Guest) -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            self.step();
            if cond(self) {
                return;
            }
        }
        panic!("timed out waiting for: {what}");
    }

    pub fn tcp_socket(&mut self) -> SocketHandle {
        self.sockets.add(tcp::Socket::new(
            tcp::SocketBuffer::new(vec![0; 64 * 1024]),
            tcp::SocketBuffer::new(vec![0; 64 * 1024]),
        ))
    }

    pub fn connect(&mut self, ip: Ipv4Addr, port: u16, from: u16) -> SocketHandle {
        let h = self.tcp_socket();
        let cx = self.iface.context();
        self.sockets.get_mut::<tcp::Socket>(h).connect(cx, ep(ip, port), from).unwrap();
        h
    }

    /// Everything received on `h` until now.
    pub fn read(&mut self, h: SocketHandle, to: &mut Vec<u8>) {
        let s = self.sockets.get_mut::<tcp::Socket>(h);
        while s.can_recv() {
            s.recv(|b| {
                to.extend_from_slice(b);
                (b.len(), ())
            })
            .unwrap();
        }
    }

    /// Sends `data` on `h` and returns what comes until it contains `end`.
    pub fn ask(&mut self, h: SocketHandle, data: &[u8], end: &[u8]) -> Vec<u8> {
        let (mut sent, mut got) = (0, Vec::new());
        self.run_until("an answer", |g| {
            let s = g.sockets.get_mut::<tcp::Socket>(h);
            if sent < data.len() && s.can_send() {
                sent += s.send_slice(&data[sent..]).unwrap();
            }
            g.read(h, &mut got);
            sent == data.len() && got.windows(end.len()).any(|w| w == end)
        });
        got
    }

    /// The answer to a datagram.
    pub fn ask_udp(&mut self, h: SocketHandle, to: IpEndpoint, data: &[u8]) -> Vec<u8> {
        self.sockets.get_mut::<udp::Socket>(h).send_slice(data, to).unwrap();
        let mut got = None;
        self.run_until("a datagram", |g| {
            got = g.sockets.get_mut::<udp::Socket>(h).recv().ok().map(|(d, _)| d.to_vec());
            got.is_some()
        });
        got.unwrap()
    }

    pub fn udp_socket(&mut self, port: u16) -> SocketHandle {
        let mut s = udp::Socket::new(
            udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 8], vec![0; 8192]),
            udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 8], vec![0; 8192]),
        );
        s.bind(port).unwrap();
        self.sockets.add(s)
    }
}

pub fn ep(ip: Ipv4Addr, port: u16) -> IpEndpoint {
    IpEndpoint::new(IpAddress::Ipv4(ip), port)
}

pub fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

pub fn guest_to(cfg: &UserNetConfig, dst: Ipv4Addr) -> Endpoints {
    Endpoints { src_mac: cfg.mac, dst_mac: cfg.gateway_mac, src_ip: GUEST_IP, dst_ip: dst }
}

/// A DNS query for one name.
pub fn query(name: &str, kind: u16) -> Vec<u8> {
    let mut q = vec![0x12, 0x34, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for l in name.split('.') {
        q.push(l.len() as u8);
        q.extend_from_slice(l.as_bytes());
    }
    q.push(0);
    q.extend_from_slice(&kind.to_be_bytes());
    q.extend_from_slice(&[0, 1]);
    q
}

/// Repeatable pseudo-random numbers (xorshift).
pub struct Rng(pub u64);
impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() >> 32) as usize % n
    }
    pub fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| (self.next() >> 40) as u8).collect()
    }
    /// Changes a few bytes, or the length.
    pub fn spoil(&mut self, b: &mut Vec<u8>) {
        for _ in 0..self.below(4) {
            if !b.is_empty() {
                let i = self.below(b.len());
                b[i] = [0, 1, 0x7F, 0x80, 0xFF, self.next() as u8][self.below(6)];
            }
        }
        if self.below(6) == 0 {
            let n = self.below(b.len() + 1);
            b.truncate(n);
        }
    }
}
