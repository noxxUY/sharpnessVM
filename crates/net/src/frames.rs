//! Hand-rolled Ethernet/IPv4/UDP/ICMP/TCP-RST frame parsing and building, used for
//! everything that does not go through smoltcp's TCP engine.

use std::net::Ipv4Addr;

pub const ETH_HDR: usize = 14;
pub const ETHERTYPE_IPV4: u16 = 0x0800;
pub const PROTO_ICMP: u8 = 1;
pub const PROTO_TCP: u8 = 6;
pub const PROTO_UDP: u8 = 17;
/// Largest IPv4 packet we put in one Ethernet frame.
pub const IP_MTU: usize = 1500;

pub fn csum_add(mut sum: u32, data: &[u8]) -> u32 {
    let mut chunks = data.chunks_exact(2);
    for c in &mut chunks {
        sum += u16::from_be_bytes([c[0], c[1]]) as u32;
    }
    if let [b] = chunks.remainder() {
        sum += (*b as u32) << 8;
    }
    sum
}

pub fn csum_fold(mut sum: u32) -> u16 {
    while sum >> 16 != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

fn pseudo_sum(src: Ipv4Addr, dst: Ipv4Addr, proto: u8, len: usize) -> u32 {
    let mut s = csum_add(0, &src.octets());
    s = csum_add(s, &dst.octets());
    s + proto as u32 + len as u32
}

/// A parsed Ethernet frame carrying IPv4 (no fragments, no options handling beyond IHL).
pub struct Ipv4View<'a> {
    pub src_mac: [u8; 6],
    pub dst_mac: [u8; 6],
    pub src: Ipv4Addr,
    pub dst: Ipv4Addr,
    pub proto: u8,
    pub ttl: u8,
    pub fragment: bool,
    /// Length of the packet; the frame may be longer.
    pub total: usize,
    pub payload: &'a [u8],
}

pub fn parse_ipv4(frame: &[u8]) -> Option<Ipv4View<'_>> {
    if frame.len() < ETH_HDR + 20 || u16::from_be_bytes([frame[12], frame[13]]) != ETHERTYPE_IPV4 {
        return None;
    }
    let ip = &frame[ETH_HDR..];
    if ip[0] >> 4 != 4 {
        return None;
    }
    let ihl = (ip[0] & 0xF) as usize * 4;
    let total = u16::from_be_bytes([ip[2], ip[3]]) as usize;
    if ihl < 20 || total < ihl || total > ip.len() {
        return None;
    }
    let frag = u16::from_be_bytes([ip[6], ip[7]]);
    Some(Ipv4View {
        src_mac: frame[6..12].try_into().unwrap(),
        dst_mac: frame[0..6].try_into().unwrap(),
        src: Ipv4Addr::new(ip[12], ip[13], ip[14], ip[15]),
        dst: Ipv4Addr::new(ip[16], ip[17], ip[18], ip[19]),
        proto: ip[9],
        ttl: ip[8],
        fragment: frag & 0x3FFF != 0,
        total,
        payload: &ip[ihl..total],
    })
}

pub struct UdpView<'a> {
    pub src_port: u16,
    pub dst_port: u16,
    pub data: &'a [u8],
}

pub fn parse_udp(p: &[u8]) -> Option<UdpView<'_>> {
    if p.len() < 8 {
        return None;
    }
    let len = u16::from_be_bytes([p[4], p[5]]) as usize;
    if len < 8 || len > p.len() {
        return None;
    }
    Some(UdpView {
        src_port: u16::from_be_bytes([p[0], p[1]]),
        dst_port: u16::from_be_bytes([p[2], p[3]]),
        data: &p[8..len],
    })
}

fn ip_header(src: Ipv4Addr, dst: Ipv4Addr, proto: u8, ident: u16, frag_field: u16, payload_len: usize) -> [u8; 20] {
    let mut h = [0u8; 20];
    h[0] = 0x45;
    h[2..4].copy_from_slice(&((20 + payload_len) as u16).to_be_bytes());
    h[4..6].copy_from_slice(&ident.to_be_bytes());
    h[6..8].copy_from_slice(&frag_field.to_be_bytes());
    h[8] = 64;
    h[9] = proto;
    h[12..16].copy_from_slice(&src.octets());
    h[16..20].copy_from_slice(&dst.octets());
    let c = csum_fold(csum_add(0, &h));
    h[10..12].copy_from_slice(&c.to_be_bytes());
    h
}

fn eth_ip_frame(dst_mac: [u8; 6], src_mac: [u8; 6], ip_hdr: &[u8; 20], payload: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(ETH_HDR + 20 + payload.len());
    f.extend_from_slice(&dst_mac);
    f.extend_from_slice(&src_mac);
    f.extend_from_slice(&ETHERTYPE_IPV4.to_be_bytes());
    f.extend_from_slice(ip_hdr);
    f.extend_from_slice(payload);
    f
}

pub struct Endpoints {
    pub src_mac: [u8; 6],
    pub dst_mac: [u8; 6],
    pub src_ip: Ipv4Addr,
    pub dst_ip: Ipv4Addr,
}

/// Builds the Ethernet frame(s) for one UDP datagram, fragmenting at the IP layer if needed.
pub fn udp_frames(ep: &Endpoints, sport: u16, dport: u16, data: &[u8], ident: u16) -> Vec<Vec<u8>> {
    let mut udp = Vec::with_capacity(8 + data.len());
    udp.extend_from_slice(&sport.to_be_bytes());
    udp.extend_from_slice(&dport.to_be_bytes());
    udp.extend_from_slice(&((8 + data.len()) as u16).to_be_bytes());
    udp.extend_from_slice(&[0, 0]);
    udp.extend_from_slice(data);
    let mut c = csum_fold(csum_add(pseudo_sum(ep.src_ip, ep.dst_ip, PROTO_UDP, udp.len()), &udp));
    if c == 0 {
        c = 0xFFFF;
    }
    udp[6..8].copy_from_slice(&c.to_be_bytes());
    ip_payload_frames(ep, PROTO_UDP, &udp, ident)
}

/// Splits `payload` into IPv4 fragments that fit `IP_MTU`.
pub fn ip_payload_frames(ep: &Endpoints, proto: u8, payload: &[u8], ident: u16) -> Vec<Vec<u8>> {
    let max = (IP_MTU - 20) / 8 * 8;
    if payload.len() <= IP_MTU - 20 {
        let h = ip_header(ep.src_ip, ep.dst_ip, proto, ident, 0x4000, payload.len());
        return vec![eth_ip_frame(ep.dst_mac, ep.src_mac, &h, payload)];
    }
    let mut out = Vec::new();
    let mut off = 0;
    while off < payload.len() {
        let n = max.min(payload.len() - off);
        let more = off + n < payload.len();
        let field = (off / 8) as u16 | if more { 0x2000 } else { 0 };
        let h = ip_header(ep.src_ip, ep.dst_ip, proto, ident, field, n);
        out.push(eth_ip_frame(ep.dst_mac, ep.src_mac, &h, &payload[off..off + n]));
        off += n;
    }
    out
}

/// ICMP message (type, code, rest-of-header, data) with checksum.
pub fn icmp_frame(ep: &Endpoints, ty: u8, code: u8, rest: [u8; 4], data: &[u8], ident: u16) -> Vec<Vec<u8>> {
    let mut m = vec![ty, code, 0, 0];
    m.extend_from_slice(&rest);
    m.extend_from_slice(data);
    let c = csum_fold(csum_add(0, &m));
    m[2..4].copy_from_slice(&c.to_be_bytes());
    ip_payload_frames(ep, PROTO_ICMP, &m, ident)
}

/// RST|ACK answering a SYN: used when the host connection could not be made.
pub fn tcp_rst_for_syn(ep: &Endpoints, syn_sport: u16, syn_dport: u16, syn_seq: u32) -> Vec<u8> {
    // `ep` is from the replier's point of view (src = original destination).
    let mut t = [0u8; 20];
    t[0..2].copy_from_slice(&syn_dport.to_be_bytes());
    t[2..4].copy_from_slice(&syn_sport.to_be_bytes());
    t[8..12].copy_from_slice(&syn_seq.wrapping_add(1).to_be_bytes());
    t[12] = 5 << 4;
    t[13] = 0x14; // RST | ACK
    let c = csum_fold(csum_add(pseudo_sum(ep.src_ip, ep.dst_ip, PROTO_TCP, 20), &t));
    t[16..18].copy_from_slice(&c.to_be_bytes());
    let h = ip_header(ep.src_ip, ep.dst_ip, PROTO_TCP, 0, 0x4000, 20);
    eth_ip_frame(ep.dst_mac, ep.src_mac, &h, &t)
}

/// Minimal TCP header view.
pub struct TcpView {
    pub src_port: u16,
    pub dst_port: u16,
    pub seq: u32,
    pub syn: bool,
    pub ack: bool,
    pub rst: bool,
}

pub fn parse_tcp(p: &[u8]) -> Option<TcpView> {
    if p.len() < 20 {
        return None;
    }
    let flags = p[13];
    Some(TcpView {
        src_port: u16::from_be_bytes([p[0], p[1]]),
        dst_port: u16::from_be_bytes([p[2], p[3]]),
        seq: u32::from_be_bytes([p[4], p[5], p[6], p[7]]),
        syn: flags & 0x02 != 0,
        ack: flags & 0x10 != 0,
        rst: flags & 0x04 != 0,
    })
}
