//! Everything that touches the real network: [`Outside`], the only door to it, and the helpers that need Windows APIs
//! (resolver discovery, ICMP echo).

use std::io;
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use mio::net::{TcpListener, UdpSocket};

use windows::Win32::NetworkManagement::IpHelper::{
    FIXED_INFO_W2KSP1, GetBestRoute, GetNetworkParams, ICMP_ECHO_REPLY, IP_OPTION_INFORMATION, IcmpCloseHandle,
    IcmpCreateFile, IcmpSendEcho, MIB_IPFORWARDROW,
};

/// Fallback resolver when the host has none configured.
pub const FALLBACK_DNS: Ipv4Addr = Ipv4Addr::new(1, 1, 1, 1);

/// The only way from the NAT to the real network, the LAN and this PC. When closed (simulated internet) every method
/// refuses before asking Windows for anything. No other file of this crate may open sockets; `tests/lab.rs` checks it.
#[derive(Clone)]
pub struct Outside {
    open: bool,
    used: Arc<AtomicUsize>,
}

impl Outside {
    pub fn new(open: bool) -> Self {
        Self { open, used: Arc::default() }
    }

    fn enter(&self) -> io::Result<()> {
        if !self.open {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "the internet of this VM is simulated"));
        }
        self.used.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// How many times something was let through.
    pub fn used(&self) -> usize {
        self.used.load(Ordering::Relaxed)
    }

    pub fn listen(&self, at: SocketAddr) -> io::Result<TcpListener> {
        self.enter()?;
        TcpListener::bind(at)
    }

    /// Blocking.
    pub fn connect(&self, to: SocketAddr, timeout: Duration) -> io::Result<TcpStream> {
        self.enter()?;
        TcpStream::connect_timeout(&to, timeout)
    }

    pub fn udp(&self, to: SocketAddr) -> io::Result<UdpSocket> {
        self.enter()?;
        let s = UdpSocket::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)))?;
        s.connect(to)?;
        Ok(s)
    }

    /// Blocking.
    pub fn ping(&self, dst: Ipv4Addr, payload: &[u8], ttl: u8, timeout_ms: u32) -> EchoResult {
        if self.enter().is_err() {
            return EchoResult::Failed;
        }
        icmp_echo(dst, payload, ttl, timeout_ms)
    }

    pub fn dns_servers(&self) -> Vec<Ipv4Addr> {
        if self.enter().is_err() {
            return Vec::new();
        }
        host_dns_servers()
    }

    /// Whether the settings let the guest reach `dst`, an address outside its own network.
    pub fn allows(&self, dst: Ipv4Addr, host_access: bool, lan_access: bool) -> bool {
        if self.enter().is_err() {
            return false;
        }
        match (host_access, lan_access) {
            (true, true) => true,
            (false, true) => !is_this_pc(dst),
            (true, false) => !is_local_network(dst) || is_this_pc(dst),
            (false, false) => !is_local_network(dst) && !is_this_pc(dst),
        }
    }
}

/// IPv4 resolvers configured on the host, first one preferred.
pub fn host_dns_servers() -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    unsafe {
        let mut len = 0u32;
        // First call reports the needed size (ERROR_BUFFER_OVERFLOW).
        let _ = GetNetworkParams(None, &mut len);
        if len == 0 {
            return out;
        }
        // 8-byte aligned backing store for the FIXED_INFO structure and its list.
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        let info = buf.as_mut_ptr() as *mut FIXED_INFO_W2KSP1;
        if GetNetworkParams(Some(info), &mut len).0 != 0 {
            return out;
        }
        let mut node: *const windows::Win32::NetworkManagement::IpHelper::IP_ADDR_STRING = &(*info).DnsServerList;
        while !node.is_null() {
            let raw = &(*node).IpAddress.String;
            let bytes: Vec<u8> = raw.iter().take_while(|c| **c != 0).map(|c| *c as u8).collect();
            if let Some(ip) = std::str::from_utf8(&bytes).ok().and_then(|s| s.trim().parse::<Ipv4Addr>().ok()) {
                if !ip.is_unspecified() && !out.contains(&ip) {
                    out.push(ip);
                }
            }
            node = (*node).Next;
        }
    }
    out
}

/// Whether connections to `ip` end in this PC: loopback, or any address its adapters have right now. Asks Windows which
/// address it would connect from, which for its own addresses is the same one; nothing is sent. When in doubt, yes.
pub fn is_this_pc(ip: Ipv4Addr) -> bool {
    let source = || {
        let s = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        s.connect((ip, 9))?;
        s.local_addr()
    };
    ip.is_loopback() || ip.octets()[0] == 0 || source().map_or(true, |a| a.ip() == ip || a.ip().is_loopback())
}

/// Whether `ip` belongs to a private network rather than the internet: the ranges reserved for that, and whatever this PC
/// reaches without a router. When in doubt, yes.
pub fn is_local_network(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    let shared = a == 100 && b & 0xC0 == 64; // between a provider and its customers, and some VPNs
    let testing = a == 198 && b & 0xFE == 18;
    let special = [a, b, c] == [192, 0, 0]; // protocol assignments; some clouds keep their metadata service there
    if special || ip.is_private() || ip.is_loopback() || ip.is_link_local() || shared || testing || a == 0 || a >= 224 {
        return true;
    }
    let mut route = MIB_IPFORWARDROW::default();
    // SAFETY: `route` outlives the call. Addresses are the in_addr bytes as stored in memory.
    if unsafe { GetBestRoute(u32::from_ne_bytes(ip.octets()), None, &mut route) } != 0 {
        // No route at all: there is nothing to reach.
        return false;
    }
    // A default route without a router is a VPN or a modem, not a network of neighbors.
    const DIRECT: u32 = 3;
    // SAFETY: both members of the union are plain numbers.
    route.dwForwardMask != 0 && unsafe { route.Anonymous1.dwForwardType } == DIRECT
}

/// Result of a host ICMP echo.
pub enum EchoResult {
    /// Reply received; payload echoed back.
    Reply { data: Vec<u8>, ttl: u8 },
    /// Timeout or unreachable.
    Failed,
}

/// Blocking ICMP echo through the Windows ICMP helper API (no admin rights needed).
pub fn icmp_echo(dst: Ipv4Addr, payload: &[u8], ttl: u8, timeout_ms: u32) -> EchoResult {
    let payload = &payload[..payload.len().min(1400)];
    unsafe {
        let Ok(h) = IcmpCreateFile() else { return EchoResult::Failed };
        let reply_size = std::mem::size_of::<ICMP_ECHO_REPLY>() + payload.len() + 8 + 64;
        let mut reply = vec![0u64; reply_size.div_ceil(8)];
        let opts = IP_OPTION_INFORMATION { Ttl: ttl.max(1), ..Default::default() };
        // `Ipv4Addr::octets` is network order; the API wants the in_addr bytes as stored in memory.
        let addr = u32::from_ne_bytes(dst.octets());
        let n = IcmpSendEcho(
            h,
            addr,
            payload.as_ptr() as *const _,
            payload.len() as u16,
            Some(&opts),
            reply.as_mut_ptr() as *mut _,
            (reply.len() * 8) as u32,
            timeout_ms,
        );
        let result = if n > 0 {
            let r = &*(reply.as_ptr() as *const ICMP_ECHO_REPLY);
            // Status 0 == IP_SUCCESS.
            if r.Status == 0 && !r.Data.is_null() {
                let data = std::slice::from_raw_parts(r.Data as *const u8, r.DataSize as usize).to_vec();
                EchoResult::Reply { data, ttl: r.Options.Ttl }
            } else {
                EchoResult::Failed
            }
        } else {
            EchoResult::Failed
        };
        let _ = IcmpCloseHandle(h);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_door_refuses_everything() {
        let door = Outside::new(false);
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        server.set_nonblocking(true).unwrap();
        let at = server.local_addr().unwrap();
        assert!(door.connect(at, Duration::from_millis(200)).is_err() && server.accept().is_err());
        assert!(door.listen("127.0.0.1:0".parse().unwrap()).is_err() && door.udp(at).is_err());
        assert!(matches!(door.ping(Ipv4Addr::LOCALHOST, b"x", 64, 200), EchoResult::Failed));
        assert!(door.dns_servers().is_empty() && !door.allows(Ipv4Addr::new(1, 1, 1, 1), true, true));
        assert_eq!(door.used(), 0);
        let open = Outside::new(true);
        assert!(open.connect(at, Duration::from_secs(1)).is_ok());
        assert_eq!(open.used(), 1);
    }
}
