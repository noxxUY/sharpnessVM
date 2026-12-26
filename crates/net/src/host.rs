//! Host-side helpers that need Windows APIs: resolver discovery and ICMP echo.

use std::net::Ipv4Addr;

use windows::Win32::NetworkManagement::IpHelper::{
    FIXED_INFO_W2KSP1, GetNetworkParams, ICMP_ECHO_REPLY, IP_OPTION_INFORMATION, IcmpCloseHandle,
    IcmpCreateFile, IcmpSendEcho,
};

/// Fallback resolver when the host has none configured.
pub const FALLBACK_DNS: Ipv4Addr = Ipv4Addr::new(1, 1, 1, 1);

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
