//! Everything that touches the real network: [`Outside`], the only door to it, and the helpers that need the system's
//! APIs (resolver discovery, routes, ICMP echo).

use std::io;
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use mio::net::{TcpListener, UdpSocket};

#[cfg(windows)]
use windows::Win32::NetworkManagement::IpHelper::{
    FIXED_INFO_W2KSP1, GetBestRoute, GetNetworkParams, ICMP_ECHO_REPLY, IP_OPTION_INFORMATION, IcmpCloseHandle,
    IcmpCreateFile, IcmpSendEcho, MIB_IPFORWARDROW,
};

/// Fallback resolver when the host has none configured.
pub const FALLBACK_DNS: Ipv4Addr = Ipv4Addr::new(1, 1, 1, 1);

/// The only way from the NAT to the real network, the LAN and this PC. When closed (simulated internet) every method
/// refuses before asking the system for anything. No other file of this crate may open sockets; `tests/lab.rs` checks it.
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
#[cfg(unix)]
pub fn host_dns_servers() -> Vec<Ipv4Addr> {
    resolvers(&std::fs::read_to_string("/etc/resolv.conf").unwrap_or_default())
}

#[cfg(any(unix, test))]
fn resolvers(conf: &str) -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    for ip in conf.lines().filter_map(|l| l.trim_start().strip_prefix("nameserver")).filter_map(|l| l.split_whitespace().next()?.parse().ok()) {
        if ip != Ipv4Addr::UNSPECIFIED && !out.contains(&ip) {
            out.push(ip);
        }
    }
    out
}

/// IPv4 resolvers configured on the host, first one preferred.
#[cfg(windows)]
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

/// Whether connections to `ip` end in this PC: loopback, or any address its adapters have right now. Asks the system which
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
    is_neighbor(ip)
}

/// Whether this PC reaches `ip` without a router. A default route without a router is a VPN or a modem, not a network of
/// neighbors.
#[cfg(unix)]
fn is_neighbor(ip: Ipv4Addr) -> bool {
    std::fs::read_to_string("/proc/net/route").map_or(true, |table| direct_route(&table, ip))
}

/// The same with the text of `/proc/net/route`, where addresses are the in_addr bytes as a number of this processor.
#[cfg(any(unix, test))]
fn direct_route(table: &str, ip: Ipv4Addr) -> bool {
    const UP: u32 = 1;
    const GATEWAY: u32 = 2;
    let ip = u32::from_ne_bytes(ip.octets());
    let mut best: Option<((u32, std::cmp::Reverse<u32>), bool)> = None;
    for line in table.lines().skip(1) {
        let f: Vec<_> = line.split_whitespace().collect();
        let hex = |i: usize| f.get(i).and_then(|v| u32::from_str_radix(v, 16).ok());
        let metric = f.get(6).and_then(|v| v.parse().ok());
        let (Some(to), Some(flags), Some(metric), Some(mask)) = (hex(1), hex(3), metric, hex(7)) else { continue };
        let rank = (mask.count_ones(), std::cmp::Reverse(metric));
        if flags & UP != 0 && ip & mask == to && best.is_none_or(|(b, _)| rank > b) {
            best = Some((rank, mask != 0 && flags & GATEWAY == 0));
        }
    }
    best.is_some_and(|(_, direct)| direct)
}

/// Whether this PC reaches `ip` without a router. A default route without a router is a VPN or a modem, not a network of
/// neighbors.
#[cfg(windows)]
fn is_neighbor(ip: Ipv4Addr) -> bool {
    let mut route = MIB_IPFORWARDROW::default();
    // SAFETY: `route` outlives the call. Addresses are the in_addr bytes as stored in memory.
    if unsafe { GetBestRoute(u32::from_ne_bytes(ip.octets()), None, &mut route) } != 0 {
        // No route at all: there is nothing to reach.
        return false;
    }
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

/// Blocking ICMP echo through the kind of ICMP socket that needs no rights (`net.ipv4.ping_group_range`).
#[cfg(unix)]
pub fn icmp_echo(dst: Ipv4Addr, payload: &[u8], ttl: u8, timeout_ms: u32) -> EchoResult {
    echo(dst, &payload[..payload.len().min(1400)], ttl.max(1), Duration::from_millis(timeout_ms.max(1).into())).unwrap_or(EchoResult::Failed)
}

#[cfg(unix)]
fn echo(dst: Ipv4Addr, payload: &[u8], ttl: u8, timeout: Duration) -> io::Result<EchoResult> {
    use std::os::fd::{AsRawFd, FromRawFd};
    // The kernel fills in the identifier and the checksum, and only gives us the answers to our own.
    const REQUEST: [u8; 8] = [8, 0, 0, 0, 0, 0, 0, 1];
    // SAFETY: plain system call; the descriptor is new. The methods of `UdpSocket` used here are those of any
    // datagram socket.
    let socket = unsafe {
        let fd = libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, libc::IPPROTO_ICMP);
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        std::net::UdpSocket::from_raw_fd(fd)
    };
    let on: libc::c_int = 1;
    // SAFETY: the value and its size match.
    if unsafe { libc::setsockopt(socket.as_raw_fd(), libc::IPPROTO_IP, libc::IP_RECVTTL, (&raw const on).cast(), size_of_val(&on) as u32) } < 0 {
        return Err(io::Error::last_os_error());
    }
    socket.set_ttl(ttl.into())?;
    socket.connect((dst, 0))?;
    socket.send(&[&REQUEST, payload].concat())?;
    let end = std::time::Instant::now() + timeout;
    loop {
        let left = end.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return Ok(EchoResult::Failed);
        }
        socket.set_read_timeout(Some(left))?;
        let mut data = vec![0u8; payload.len() + 64];
        let mut control = [0u64; 8];
        let mut part = libc::iovec { iov_base: data.as_mut_ptr().cast(), iov_len: data.len() };
        // SAFETY: `msghdr` is plain data; the buffers it points at outlive the call, which writes no more than their sizes,
        // and the control messages are walked with the system's own macros.
        let (n, reply_ttl) = unsafe {
            let mut m: libc::msghdr = std::mem::zeroed();
            m.msg_iov = &mut part;
            m.msg_iovlen = 1;
            m.msg_control = control.as_mut_ptr().cast();
            m.msg_controllen = size_of_val(&control) as _;
            let n = libc::recvmsg(socket.as_raw_fd(), &mut m, 0);
            let mut ttl = 64;
            let mut c = if n < 0 { std::ptr::null_mut() } else { libc::CMSG_FIRSTHDR(&m) };
            while !c.is_null() {
                if ((*c).cmsg_level, (*c).cmsg_type) == (libc::IPPROTO_IP, libc::IP_TTL) {
                    ttl = libc::CMSG_DATA(c).cast::<libc::c_int>().read_unaligned() as u8;
                }
                c = libc::CMSG_NXTHDR(&m, c);
            }
            (n, ttl)
        };
        match usize::try_from(n) {
            Err(_) => match io::Error::last_os_error() {
                e if e.kind() == io::ErrorKind::Interrupted => {}
                e => return Err(e),
            },
            // An answer (0), not something else about our packet.
            Ok(n) if n >= 8 && data[0] == 0 => return Ok(EchoResult::Reply { data: data[8..n].to_vec(), ttl: reply_ttl }),
            Ok(_) => {}
        }
    }
}

/// Blocking ICMP echo through the Windows ICMP helper API (no admin rights needed).
#[cfg(windows)]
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
    fn linux_resolvers_and_routes() {
        let conf = "# x\nnameserver 127.0.0.53\nnameserver fe80::1\n nameserver 1.1.1.1 \nnameserver 1.1.1.1\nsearch lan\n";
        assert_eq!(resolvers(conf), [Ipv4Addr::new(127, 0, 0, 53), Ipv4Addr::new(1, 1, 1, 1)]);
        let table = "Iface Destination Gateway Flags RefCnt Use Metric Mask MTU Window IRTT\n\
            eth0 00000000 0101A8C0 0003 0 0 100 00000000 0 0 0\n\
            eth0 00007B0A 00000000 0001 0 0 100 0000FFFF 0 0 0\n\
            eth0 00077B0A 0101A8C0 0003 0 0 100 00FFFFFF 0 0 0\n";
        assert!(direct_route(table, Ipv4Addr::new(10, 123, 1, 1)));
        assert!(!direct_route(table, Ipv4Addr::new(10, 123, 7, 1)), "through a router");
        assert!(!direct_route(table, Ipv4Addr::new(8, 8, 8, 8)));
        assert!(!direct_route("", Ipv4Addr::new(8, 8, 8, 8)));
        assert!(!direct_route("h\ntun0 00000000 00000000 0001 0 0 0 00000000 0 0 0", Ipv4Addr::new(8, 8, 8, 8)));
    }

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
