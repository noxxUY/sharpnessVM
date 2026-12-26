//! Reads the events of the kernel's providers. The layouts are those of their manifests (`wevtutil gp <provider> /ge`) and, for
//! `Process`, of the MOF class `Process_V4_TypeGroup1`, the only one that carries the command line. All for a 64 bit Windows.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use crate::tracker::Raw;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    /// The classic process events of the system logger.
    System,
    Process,
    File,
    Registry,
    Network,
}

pub const PROCESS_KEYWORDS: u64 = 0x10 | 0x40;
/// Names, all the operations, and the ones that carry the path of a deletion, a rename or a new file.
pub const FILE_KEYWORDS: u64 = 0x10 | 0x20 | 0x80 | 0x200 | 0x400 | 0x800 | 0x1000;
/// Of all those, the ones wanted: reading, above all, is left out before it leaves the kernel.
pub const FILE_EVENTS: [u16; 8] = [10, 12, 16, 17, 26, 27, 28, 30];
/// Values set and deleted, keys created, opened (for their names) and deleted.
pub const REGISTRY_KEYWORDS: u64 = 0x100 | 0x200 | 0x1000 | 0x2000 | 0x4000;
pub const NETWORK_KEYWORDS: u64 = 0x10 | 0x20;

const CREATED_NEW_KEY: u32 = 1;

struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(n)?;
        self.0 = tail;
        Some(head)
    }
    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }
    fn port(&mut self) -> Option<u16> {
        Some(self.u16()?.swap_bytes())
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    /// UTF-16 up to a zero, or up to the end.
    fn wide(&mut self) -> String {
        let units: Vec<u16> = self.0.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&u| u != 0).collect();
        self.0 = self.0.get(units.len() * 2 + 2..).unwrap_or_default();
        String::from_utf16_lossy(&units)
    }
    fn narrow(&mut self) -> String {
        let len = self.0.iter().position(|&b| b == 0).unwrap_or(self.0.len());
        let text = String::from_utf8_lossy(&self.0[..len]).into_owned();
        self.0 = self.0.get(len + 1..).unwrap_or_default();
        text
    }
}

/// Reads an event. `kind` is its id, or its opcode for the classic ones, and `pid` the process that caused it.
pub fn decode(provider: Provider, kind: u16, version: u8, pid: u32, data: &[u8]) -> Option<Raw> {
    let mut f = Fields(data);
    match provider {
        Provider::System => system(kind, version, pid, &mut f),
        Provider::Process => process(kind, version, pid, &mut f),
        Provider::File => file(kind, version, pid, &mut f),
        Provider::Registry => registry(kind, pid, &mut f),
        Provider::Network => network(kind, &mut f),
    }
}

fn system(kind: u16, version: u8, creator: u32, f: &mut Fields) -> Option<Raw> {
    // 1 is a process that starts, 3 one that was there when the trace began.
    if !matches!(kind, 1 | 3) || version < 4 {
        return None;
    }
    f.take(8)?;
    let (pid, parent) = (f.u32()?, f.u32()?);
    f.take(4 + 4 + 8 + 4)?;
    // The user: a TOKEN_USER and its SID, or a zero.
    if f.0.get(..4)? == [0; 4] {
        f.take(4)?;
    } else {
        f.take(16)?;
        let subs = *f.0.get(1)? as usize;
        f.take(8 + 4 * subs)?;
    }
    let (name, command_line) = (f.narrow(), f.wide());
    Some(if kind == 1 { Raw::Start { pid, parent, creator, name, command_line } } else { Raw::Running { pid, parent, name, command_line } })
}

fn process(kind: u16, version: u8, creator: u32, f: &mut Fields) -> Option<Raw> {
    let pid;
    match kind {
        1 => {
            pid = f.u32()?;
            if version >= 3 {
                // Sequence, creation, parent, its sequence, session, flags, elevation type and whether it is elevated.
                f.take(8 + 8 + 4 + 8 + 4 + 4 + 4 + 4)?;
                let subs = *f.0.get(1)? as usize;
                f.take(8 + 4 * subs)?;
            } else {
                f.take(8 + 4 + 4 + if version >= 1 { 4 } else { 0 })?;
            }
            Some(Raw::StartDetail { pid, creator, image: f.wide() })
        }
        2 => {
            pid = f.u32()?;
            f.take(if version >= 2 { 8 } else { 0 } + 16)?;
            Some(Raw::Exit { pid, code: f.u32()? })
        }
        5 => {
            f.take(16)?;
            pid = f.u32()?;
            f.take(4 + 4 + 8)?;
            Some(Raw::Module { pid, path: f.wide() })
        }
        _ => None,
    }
}

fn file(kind: u16, version: u8, pid: u32, f: &mut Fields) -> Option<Raw> {
    if kind == 10 {
        return Some(Raw::FileName { key: f.u64()?, path: f.wide() });
    }
    // Version 1 moved the thread after the pointers and made it half as long.
    let thread_first = version == 0;
    let offset = if kind == 16 { f.u64()? } else { 0 };
    f.take(8 + if thread_first { 8 } else { 0 })?;
    let object = f.u64()?;
    let thread_last = if thread_first { 0 } else { 4 };
    match kind {
        12 | 30 => {
            f.take(thread_last + 12)?;
            let path = f.wide();
            Some(if kind == 30 { Raw::FileCreate { pid, object, path } } else { Raw::FileOpen { object, path } })
        }
        16 => {
            let key = f.u64()?;
            f.take(thread_last)?;
            Some(Raw::FileWrite { pid, object, key, offset, bytes: f.u32()? })
        }
        17 => Some(Raw::FileKey { object, key: f.u64()? }),
        26..=28 => {
            let key = f.u64()?;
            f.take(8 + thread_last + 4)?;
            let path = f.wide();
            Some(match kind {
                26 => Raw::FileDelete { pid, path },
                27 => Raw::FileRename { pid, object, key, path },
                _ => Raw::FileLink { pid, path },
            })
        }
        _ => None,
    }
}

fn registry(kind: u16, pid: u32, f: &mut Fields) -> Option<Raw> {
    if matches!(kind, 1 | 2) {
        let (base, object, status, disposition) = (f.u64()?, f.u64()?, f.u32()?, f.u32()?);
        let (base_name, name) = (f.wide(), f.wide());
        let created = kind == 1 && disposition == CREATED_NEW_KEY;
        return (status == 0).then_some(Raw::KeyOpen { pid, base, object, base_name, name, created });
    }
    let (object, status) = (f.u64()?, f.u32()?);
    if status != 0 {
        return None;
    }
    match kind {
        3 => Some(Raw::KeyDelete { pid, object, key: f.wide() }),
        5 => {
            let (kind, size) = (f.u32()?, f.u32()?);
            let (key, name) = (f.wide(), f.wide());
            let captured = f.u16().and_then(|n| f.take(n as usize)).unwrap_or_default();
            Some(Raw::ValueSet { pid, object, key, name, data: value_text(kind, size as usize, captured) })
        }
        6 => Some(Raw::ValueDelete { pid, object, key: f.wide(), name: f.wide() }),
        _ => None,
    }
}

/// A registry value as text. `size` is its real length, which may be more than what there is in `data`.
pub fn value_text(kind: u32, size: usize, data: &[u8]) -> String {
    const SZ: u32 = 1;
    const EXPAND: u32 = 2;
    const DWORD: u32 = 4;
    const MULTI: u32 = 7;
    const QWORD: u32 = 11;
    if data.is_empty() {
        return if size == 0 { String::new() } else { format!("({size} bytes)") };
    }
    match (kind, data.len()) {
        (SZ | EXPAND | MULTI, _) => {
            let units: Vec<u16> = data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            let text = String::from_utf16_lossy(&units);
            let text = text.trim_end_matches('\0');
            if kind == MULTI { text.replace('\0', "; ") } else { text.split('\0').next().unwrap_or_default().to_owned() }
        }
        (DWORD, 4) => u32::from_le_bytes([data[0], data[1], data[2], data[3]]).to_string(),
        (QWORD, 8) => u64::from_le_bytes(std::array::from_fn(|i| data[i])).to_string(),
        _ => {
            let hex: String = data.iter().take(64).map(|b| format!("{b:02x}")).collect();
            if size > 64 { format!("{hex}… ({size} bytes)") } else { hex }
        }
    }
}

fn network(kind: u16, f: &mut Fields) -> Option<Raw> {
    let (v6, base) = if matches!(kind, 26..=31 | 58) { (true, 26) } else { (false, 10) };
    let (pid, bytes) = (f.u32()?, f.u32()?);
    let mut address = || -> Option<IpAddr> {
        Some(if v6 { Ipv6Addr::from(<[u8; 16]>::try_from(f.take(16)?).ok()?).into() } else { Ipv4Addr::from(<[u8; 4]>::try_from(f.take(4)?).ok()?).into() })
    };
    let (remote, local) = (address()?, address()?);
    let (remote, local) = (SocketAddr::new(remote, f.port()?), SocketAddr::new(local, f.port()?));
    Some(match kind {
        42 | 58 => Raw::Send { pid, udp: true, local, remote, bytes },
        _ => match kind.checked_sub(base)? {
            0 => Raw::Send { pid, udp: false, local, remote, bytes },
            2 => Raw::Connect { pid, local, remote },
            5 => Raw::Accept { pid, local, remote },
            _ => return None,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(s: &str) -> Vec<u8> {
        s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
    }

    #[test]
    fn process_start_with_its_command_line() {
        let mut d = vec![0u8; 8];
        d.extend(500u32.to_le_bytes());
        d.extend(400u32.to_le_bytes());
        d.extend([0; 4 + 4 + 8 + 4]);
        d.extend([1; 16]);
        d.extend([1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 33, 2, 0, 0]);
        d.extend(b"a.exe\0");
        d.extend(wide("a.exe --x"));
        let start = Raw::Start { pid: 500, parent: 400, creator: 7, name: "a.exe".into(), command_line: "a.exe --x".into() };
        assert_eq!(decode(Provider::System, 1, 4, 7, &d), Some(start));
        let mut d = 500u32.to_le_bytes().to_vec();
        d.extend([0; 44]);
        d.extend([1, 1, 0, 0, 0, 0, 0, 16, 0, 48, 0, 0]);
        d.extend(wide(r"\Device\x\a.exe"));
        assert_eq!(decode(Provider::Process, 1, 4, 7, &d), Some(Raw::StartDetail { pid: 500, creator: 7, image: r"\Device\x\a.exe".into() }));
    }

    #[test]
    fn files_registry_and_network() {
        let mut d = vec![0u8; 8];
        d.extend(9u64.to_le_bytes());
        d.extend([0; 16]);
        d.extend(wide(r"\Device\x\f"));
        assert_eq!(decode(Provider::File, 30, 1, 3, &d), Some(Raw::FileCreate { pid: 3, object: 9, path: r"\Device\x\f".into() }));
        let mut d = 9u64.to_le_bytes().to_vec();
        d.extend([0; 4]);
        d.extend(1u32.to_le_bytes());
        d.extend(4u32.to_le_bytes());
        d.extend(wide(""));
        d.extend(wide("v"));
        d.extend(4u16.to_le_bytes());
        d.extend(wide("a"));
        assert_eq!(
            decode(Provider::Registry, 5, 0, 3, &d),
            Some(Raw::ValueSet { pid: 3, object: 9, key: "".into(), name: "v".into(), data: "a".into() })
        );
        let mut d = 3u32.to_le_bytes().to_vec();
        d.extend([0, 0, 0, 0, 1, 2, 3, 4, 127, 0, 0, 1, 1, 187, 0, 80]);
        let connect = Raw::Connect { pid: 3, local: "127.0.0.1:80".parse().unwrap(), remote: "1.2.3.4:443".parse().unwrap() };
        assert_eq!(decode(Provider::Network, 12, 0, 0, &d), Some(connect));
    }

    #[test]
    fn values_as_text() {
        assert_eq!(value_text(4, 4, &[1, 0, 0, 0]), "1");
        assert_eq!(value_text(7, 12, &wide("a\0b\0")), "a; b");
        assert_eq!(value_text(3, 100, &[0xAB; 100]), format!("{}… (100 bytes)", "ab".repeat(64)));
        assert_eq!(value_text(1, 40, &[]), "(40 bytes)");
    }

    #[test]
    fn short_or_random_events_never_panic() {
        let mut seed = 0x0DDB_A115_u64;
        let mut random = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..50_000 {
            let data: Vec<u8> = (0..random() % 120).map(|_| random() as u8 & random() as u8).collect();
            for p in [Provider::System, Provider::Process, Provider::File, Provider::Registry, Provider::Network] {
                decode(p, (random() % 64) as u16, (random() % 6) as u8, 1, &data);
            }
        }
    }
}
