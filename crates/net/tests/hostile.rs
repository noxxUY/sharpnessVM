//! Random and damaged input from the guest, always the same: nothing may panic, hang or grow without limit.

use std::cell::UnsafeCell;
use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use devices::irq::InterruptSink;
use devices::mem::GuestMemoryAccess;
use net::e1000e::Core;
use net::frames::{self, PROTO_TCP};
use net::inspect::{self, Inspector};
use net::record::{EventKind, Protocol};
use net::{RecordOptions, Recorder, UserNet, UserNetConfig};

mod common;

const REQUEST: &[u8] = b"POST /a HTTP/1.1\r\nHost: h\r\nExpect: 100-continue\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nabcd\r\n0\r\n\r\n";

fn hello() -> Vec<u8> {
    let mut b = vec![0x16, 3, 1, 0, 71, 1, 0, 0, 67, 3, 3];
    b.extend_from_slice(&[7; 32]);
    b.extend_from_slice(&[0, 0, 2, 0x13, 1, 1, 0, 0, 24, 0, 0, 0, 8, 0, 6, 0, 0, 3]);
    b.extend_from_slice(b"a.b");
    b.extend_from_slice(&[0, 43, 0, 3, 2, 3, 4, 0, 16, 0, 1, 0]);
    b
}

#[test]
fn readers_survive_anything() {
    let mut r = Rng(0x5EED_0001);
    let samples = [REQUEST.to_vec(), hello(), query("a.example.com", 1), b"CONNECT a:1 HTTP/1.1\r\n\r\n".to_vec()];
    for i in 0..60_000 {
        let mut b = if i % 4 == 0 {
            let n = r.below(80);
            r.bytes(n)
        } else {
            samples[r.below(samples.len())].clone()
        };
        r.spoil(&mut b);
        let _ = inspect::dns_question(&b);
        let _ = inspect::dns_addresses(&b);
        let mut items = 0;
        let mut it = Inspector::new(1 + r.below(40));
        while !b.is_empty() {
            let n = 1 + r.below(b.len());
            it.feed(&b[..n], Instant::now(), &mut |_| items += 1);
            b.drain(..n);
        }
        it.finish(&mut |_| items += 1);
        assert!(items <= 200);
    }
}

/// A TCP segment from the guest, with good checksums.
fn segment(dst: Ipv4Addr, ports: (u16, u16), (seq, ack): (u32, u32), flags: u8, window: u16, options: &[u8], data: &[u8]) -> Vec<u8> {
    let e = guest_to(&UserNetConfig::default(), dst);
    let mut options = options.to_vec();
    options.resize(options.len().min(40).next_multiple_of(4), 0);
    let mut t = Vec::new();
    t.extend_from_slice(&ports.0.to_be_bytes());
    t.extend_from_slice(&ports.1.to_be_bytes());
    t.extend_from_slice(&seq.to_be_bytes());
    t.extend_from_slice(&ack.to_be_bytes());
    t.extend_from_slice(&[(((20 + options.len()) / 4) << 4) as u8, flags]);
    t.extend_from_slice(&window.to_be_bytes());
    t.extend_from_slice(&[0; 4]);
    t.extend_from_slice(&options);
    t.extend_from_slice(data);
    let mut sum = frames::csum_add(0, &e.src_ip.octets());
    sum = frames::csum_add(sum, &e.dst_ip.octets()) + PROTO_TCP as u32 + t.len() as u32;
    let c = frames::csum_fold(frames::csum_add(sum, &t));
    t[16..18].copy_from_slice(&c.to_be_bytes());
    frames::ip_payload_frames(&e, PROTO_TCP, &t, 1).remove(0)
}

/// What each connection (address, our port, its port) expects next: our sequence number and its own.
type Seqs = HashMap<(Ipv4Addr, u16, u16), (u32, u32)>;

/// Answers the ARP questions of the network, so that it goes on, and takes note of the sequence numbers it used.
fn collect(net: &mut UserNet, seqs: &mut Seqs) {
    while let Some(f) = net.take_tx() {
        assert!(f.len() <= 1514);
        if f[12..14] == [8, 6] {
            net.receive(arp());
        } else if let Some(v) = frames::parse_ipv4(&f)
            && v.proto == PROTO_TCP
        {
            let p = v.payload;
            let long = |at: usize| u32::from_be_bytes(p[at..at + 4].try_into().unwrap());
            let short = |at: usize| u16::from_be_bytes([p[at], p[at + 1]]);
            let data = p.len() - (p[12] >> 4) as usize * 4 + (p[13] & 3).count_ones() as usize; // SYN and FIN count
            seqs.insert((v.src, short(2), short(0)), (long(8), long(4).wrapping_add(data as u32)));
        }
    }
}

/// The guest says who it is.
fn arp() -> Vec<u8> {
    let c = UserNetConfig::default();
    let mut f = [&[0xFF; 6][..], &c.mac, &[8, 6, 0, 1, 8, 0, 6, 4, 0, 2]].concat();
    f.extend_from_slice(&c.mac);
    f.extend_from_slice(&GUEST_IP.octets());
    f.extend_from_slice(&c.gateway_mac);
    f.extend_from_slice(&GW.octets());
    f
}

/// Damaged frames of every kind. `dst` are the only destinations they can have.
fn frames_of_every_kind(net: &mut UserNet, r: &mut Rng, dst: &[Ipv4Addr], rounds: usize) {
    let cfg = UserNetConfig::default();
    let mut seqs = Seqs::new();
    net.receive(arp());
    for i in 0..rounds {
        let to = dst[r.below(dst.len())];
        let e = guest_to(&cfg, to);
        let (sport, dport) = (40_000 + r.below(6) as u16, [80, 443, 25, 21, 53, 4444, 0][r.below(7)]);
        let payload = match r.below(5) {
            0 => REQUEST.to_vec(),
            1 => hello(),
            2 => query("x.y", 1),
            3 => vec![0; r.below(1400)],
            _ => Vec::new(),
        };
        let mut f = match r.below(8) {
            0 => frames::udp_frames(&e, sport, [53, 67, 9, 0][r.below(4)], &payload, 1).remove(0),
            1 => frames::icmp_frame(&e, [8, 0, 3][r.below(3)], 0, [0; 4], &payload, 1).remove(0),
            2 => {
                let n = r.below(100);
                r.bytes(n)
            }
            3 => arp(),
            // Mostly well-formed segments with odd numbers, which get past the checks and into the TCP engine.
            _ => {
                let odd = |r: &mut Rng, n: u32| n.wrapping_add([0, 0, 0, 0, 0, 1, 2, u32::MAX, 1400, 1 << 31, 65_535][r.below(11)]);
                let key = (to, sport, dport);
                let (mine, theirs) = seqs.get(&key).copied().unwrap_or((1000, 0));
                let (seq, ack) = (odd(r, mine), odd(r, theirs));
                let new = !seqs.contains_key(&key) || r.below(12) == 0;
                let flags = if new { 2 } else { [0x10, 0x10, 0x10, 0x18, 0x18, 0x18, 0x11, 4, 0x14, 0x12, 1, 0xFF, 0][r.below(13)] };
                let options: &[u8] = [&[][..], &[2, 4, 0, 1], &[2, 4, 0, 0], &[3, 3, 255, 0], &[4, 2, 5, 10, 0, 0, 0, 1, 0, 0, 0, 9], &[8, 0], &[5, 255]][r.below(7)];
                let data = if new { &[][..] } else { &payload };
                segment(to, (sport, dport), (seq, ack), flags, [0, 1, 1000, 0xFFFF][r.below(4)], options, data)
            }
        };
        if r.below(4) == 0 {
            r.spoil(&mut f);
            // Whatever was damaged, it still goes where it may go.
            if f.len() >= 34 {
                f[30..34].copy_from_slice(&to.octets());
            }
        }
        net.receive(f);
        if i % 3 == 0 {
            net.process();
            collect(net, &mut seqs);
        }
    }
}

#[test]
fn the_simulated_internet_survives_anything() {
    let (record, events) = Recorder::new(RecordOptions { queue: 16_384, ..Default::default() }).unwrap();
    let (mut open, mut http, mut tls) = (0, 0, 0);
    for seed in 1..=4 {
        let cfg = UserNetConfig { simulated: true, record: Some(record.clone()), ..Default::default() };
        let mut net = UserNet::new(cfg).unwrap();
        let dst = [GW, Ipv4Addr::new(10, 0, 2, 3), Ipv4Addr::new(1, 1, 1, 1), GUEST_IP, Ipv4Addr::BROADCAST, Ipv4Addr::new(224, 0, 0, 1)];
        frames_of_every_kind(&mut net, &mut Rng(0x5EED_0100 + seed), &dst, 20_000);
        assert_eq!(net.outside_uses(), 0);
        assert!(net.tcp_connections() <= 256);
        while let Ok(e) = events.next(Duration::ZERO) {
            open += (e.kind == EventKind::Open && e.protocol == Protocol::Tcp) as u32;
            http += (e.kind == EventKind::Http) as u32;
            tls += (e.kind == EventKind::Tls) as u32;
        }
    }
    // The garbage has to go past the handshake for this to mean anything.
    eprintln!("{open} connections, {http} requests, {tls} ClientHellos");
    assert!(open > 100 && http > 10 && tls > 10, "{open} connections, {http} requests, {tls} ClientHellos");
}

#[test]
fn the_nat_survives_anything() {
    // Only destinations that the settings refuse: these tests must not send garbage to the network of whoever runs them.
    let cfg = UserNetConfig { host_access: false, lan_access: false, ..Default::default() };
    let mut net = UserNet::new(cfg).unwrap();
    let dst = [GW, Ipv4Addr::new(192, 168, 77, 1), Ipv4Addr::new(169, 254, 169, 254), GUEST_IP, Ipv4Addr::LOCALHOST];
    frames_of_every_kind(&mut net, &mut Rng(0x5EED_0200), &dst, 5_000);
    assert_eq!((net.tcp_connections(), net.udp_flows()), (0, 0));
}

struct Mem(UnsafeCell<Vec<u8>>);
unsafe impl Sync for Mem {}
impl GuestMemoryAccess for Mem {
    fn host_ptr(&self, gpa: u64, len: usize) -> Option<*mut u8> {
        let v = unsafe { &mut *self.0.get() };
        let end = usize::try_from(gpa).ok()?.checked_add(len)?;
        (end <= v.len()).then(|| unsafe { v.as_mut_ptr().add(gpa as usize) })
    }
}
struct NoIrq;
impl InterruptSink for NoIrq {
    fn msi(&self, _: u64, _: u32) {}
    fn set_gsi(&self, _: u32, _: bool) {}
}

#[test]
fn the_network_card_survives_anything() {
    let mut r = Rng(0x5EED_0300);
    // The registers that matter: control, interrupts, both rings of each kind, checksums and buffers.
    let mut regs: Vec<u32> = vec![0, 0x18, 0x20, 0xC0, 0xC8, 0xD0, 0xD8, 0xDC, 0xE4, 0xE8, 0xF8, 0x100, 0x400, 0x2170, 0x5000, 0x5008, 0xB608];
    for base in [0x2800, 0x2900, 0x3800, 0x3900] {
        regs.extend((0..0x2C).step_by(4).map(|o| base + o));
    }
    for merge in [false, true] {
        let mem = Arc::new(Mem(UnsafeCell::new(r.bytes(0x2_0000))));
        let mut c = Core::new([2, 0, 0, 0, 0, 1], mem, Arc::new(NoIrq), merge);
        let mut out = Vec::new();
        for _ in 0..40_000 {
            let reg = if r.below(8) == 0 { r.below(0x2_0000) as u32 } else { regs[r.below(regs.len())] };
            let v = match r.below(5) {
                0 => r.next() as u32,
                1 => u32::MAX,
                2 => r.below(0x2_0000) as u32,
                3 => 1 << r.below(32),
                _ => r.below(64) as u32,
            };
            c.write(reg, if reg == 0 { v & !(1 << 26) } else { v }); // a reset would undo the rest
            c.read(reg);
            if r.below(3) == 0 {
                // On, with rings inside the memory.
                for (reg, v) in [(0x400, 2), (0x100, 0x801A | r.next() as u32 & 0x3FFF_0C00), (0x2804, 0), (0x3804, 0), (0x3808, 0x800), (0x2808, 0x800)] {
                    c.write(reg, v);
                }
                c.transmit(&mut out);
                assert!(out.len() <= 1024 + 4096 && out.iter().map(Vec::len).sum::<usize>() <= 4 << 20);
                out.clear();
                let n = r.below(1600);
                let f = r.bytes(n);
                c.receive(&f);
                c.finish_receive();
                c.run_timers();
            }
        }
    }
}
