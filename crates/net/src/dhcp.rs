//! Minimal DHCPv4 server: hands the single guest its fixed address.

use std::net::Ipv4Addr;

const MAGIC: [u8; 4] = [99, 130, 83, 99];
const DISCOVER: u8 = 1;
const OFFER: u8 = 2;
const REQUEST: u8 = 3;
const INFORM: u8 = 8;
const ACK: u8 = 5;
const NAK: u8 = 6;

pub const LEASE_SECS: u32 = 86_400;

#[derive(Clone, Debug)]
pub struct DhcpParams {
    pub guest_ip: Ipv4Addr,
    pub gateway: Ipv4Addr,
    pub dns: Ipv4Addr,
    pub prefix: u8,
}

/// A reply to send plus how to address it.
pub struct DhcpReply {
    pub payload: Vec<u8>,
    /// Unicast target when the client already has an address (renewal); otherwise broadcast.
    pub unicast_to: Option<Ipv4Addr>,
    pub client_mac: [u8; 6],
}

/// Parses a BOOTP/DHCP request and builds the reply, if any.
pub fn handle(p: &DhcpParams, req: &[u8]) -> Option<DhcpReply> {
    if req.len() < 240 || req[0] != 1 || req[236..240] != MAGIC {
        return None;
    }
    let hlen = req[2] as usize;
    if hlen != 6 {
        return None;
    }
    let ciaddr = Ipv4Addr::new(req[12], req[13], req[14], req[15]);
    let mut msg_type = 0u8;
    let mut requested: Option<Ipv4Addr> = None;
    let mut server_id: Option<Ipv4Addr> = None;
    let mut opts = &req[240..];
    while let [code, rest @ ..] = opts {
        match *code {
            0 => opts = rest,
            255 => break,
            c => {
                let [len, rest @ ..] = rest else { break };
                let len = *len as usize;
                if rest.len() < len {
                    break;
                }
                let v = &rest[..len];
                match c {
                    53 if len == 1 => msg_type = v[0],
                    50 if len == 4 => requested = Some(Ipv4Addr::new(v[0], v[1], v[2], v[3])),
                    54 if len == 4 => server_id = Some(Ipv4Addr::new(v[0], v[1], v[2], v[3])),
                    _ => {}
                }
                opts = &rest[len..];
            }
        }
    }
    // A request addressed to another server is not ours to answer.
    if server_id.is_some_and(|s| s != p.gateway) {
        return None;
    }
    let (reply_type, yiaddr, lease) = match msg_type {
        DISCOVER => (OFFER, p.guest_ip, true),
        REQUEST => {
            let want = requested.unwrap_or(ciaddr);
            if want == p.guest_ip {
                (ACK, p.guest_ip, true)
            } else {
                (NAK, Ipv4Addr::UNSPECIFIED, false)
            }
        }
        INFORM => (ACK, Ipv4Addr::UNSPECIFIED, false),
        _ => return None,
    };

    let mut r = vec![0u8; 240];
    r[0] = 2;
    r[1] = 1;
    r[2] = 6;
    r[4..8].copy_from_slice(&req[4..8]); // xid
    r[10..12].copy_from_slice(&req[10..12]); // flags
    if msg_type == INFORM {
        r[12..16].copy_from_slice(&ciaddr.octets());
    }
    r[16..20].copy_from_slice(&yiaddr.octets());
    r[20..24].copy_from_slice(&p.gateway.octets()); // siaddr
    r[24..28].copy_from_slice(&req[24..28]); // giaddr
    r[28..44].copy_from_slice(&req[28..44]); // chaddr
    r[236..240].copy_from_slice(&MAGIC);

    let mut opt = |code: u8, v: &[u8]| {
        r.push(code);
        r.push(v.len() as u8);
        r.extend_from_slice(v);
    };
    opt(53, &[reply_type]);
    opt(54, &p.gateway.octets());
    if reply_type != NAK {
        if lease {
            opt(51, &LEASE_SECS.to_be_bytes());
            opt(58, &(LEASE_SECS / 2).to_be_bytes());
            opt(59, &(LEASE_SECS / 8 * 7).to_be_bytes());
        }
        let mask = if p.prefix == 0 { 0 } else { u32::MAX << (32 - p.prefix as u32) };
        opt(1, &mask.to_be_bytes());
        opt(3, &p.gateway.octets());
        opt(6, &p.dns.octets());
        let bcast = u32::from(p.guest_ip) | !mask;
        opt(28, &bcast.to_be_bytes());
        opt(26, &1500u16.to_be_bytes());
    }
    r.push(255);
    while r.len() < 300 {
        r.push(0);
    }

    let mut mac = [0u8; 6];
    mac.copy_from_slice(&req[28..34]);
    let unicast_to = (!ciaddr.is_unspecified() && reply_type != NAK).then_some(ciaddr);
    Some(DhcpReply { payload: r, unicast_to, client_mac: mac })
}
