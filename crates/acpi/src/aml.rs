//! A tiny AML (ACPI Machine Language) encoder: just enough for the DSDT we generate.
use alloc::vec::Vec;

/// Encodes an AML PkgLength for a package whose body (after the PkgLength) is `body_len` bytes.
pub fn pkg_length(body_len: usize) -> Vec<u8> {
    // The encoded length includes the PkgLength bytes themselves.
    for n in 1..=4usize {
        let total = body_len + n;
        let fits = match n {
            1 => total < 0x40,
            2 => total < 0x1000,
            3 => total < 0x10_0000,
            _ => total < 0x1000_0000,
        };
        if fits {
            let mut v = Vec::new();
            if n == 1 {
                v.push(total as u8);
            } else {
                v.push(((n - 1) as u8) << 6 | (total & 0xF) as u8);
                let mut rest = total >> 4;
                for _ in 1..n {
                    v.push((rest & 0xFF) as u8);
                    rest >>= 8;
                }
            }
            return v;
        }
    }
    panic!("AML package too large");
}

/// A NameString such as `\_SB_.PCI0` or `_HID` (segments are padded to 4 characters with `_`).
pub fn name(s: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut rest = s;
    if let Some(r) = rest.strip_prefix('\\') {
        out.push(b'\\');
        rest = r;
    }
    let segs: Vec<&str> = if rest.is_empty() { Vec::new() } else { rest.split('.').collect() };
    match segs.len() {
        0 => out.push(0x00), // NullName
        1 => {}
        2 => out.push(0x2E),
        n => {
            out.push(0x2F);
            out.push(n as u8);
        }
    }
    for s in segs {
        assert!(s.len() <= 4 && !s.is_empty(), "bad AML name segment {s:?}");
        let mut seg = [b'_'; 4];
        seg[..s.len()].copy_from_slice(s.as_bytes());
        out.extend_from_slice(&seg);
    }
    out
}

/// Integer constant (smallest encoding).
pub fn integer(v: u64) -> Vec<u8> {
    match v {
        0 => alloc::vec![0x00],
        1 => alloc::vec![0x01],
        2..=0xFF => alloc::vec![0x0A, v as u8],
        0x100..=0xFFFF => {
            let b = (v as u16).to_le_bytes();
            alloc::vec![0x0B, b[0], b[1]]
        }
        0x1_0000..=0xFFFF_FFFF => {
            let mut o = alloc::vec![0x0C];
            o.extend_from_slice(&(v as u32).to_le_bytes());
            o
        }
        _ => {
            let mut o = alloc::vec![0x0E];
            o.extend_from_slice(&v.to_le_bytes());
            o
        }
    }
}

/// EISA ID such as "PNP0A08" as a 32-bit value (the DWord used in `_HID`).
pub fn eisa_id(id: &str) -> u32 {
    let b = id.as_bytes();
    assert!(b.len() == 7);
    let c = |i: usize| (b[i] - 0x40) as u16 & 0x1F;
    let word = c(0) << 10 | c(1) << 5 | c(2);
    let hex = |i: usize| (b[i] as char).to_digit(16).unwrap() as u8;
    u32::from_le_bytes([(word >> 8) as u8, word as u8, hex(3) << 4 | hex(4), hex(5) << 4 | hex(6)])
}

fn package(op: &[u8], nm: &[u8], body: &[u8]) -> Vec<u8> {
    let mut inner = Vec::from(nm);
    inner.extend_from_slice(body);
    let mut out = Vec::from(op);
    out.extend(pkg_length(inner.len()));
    out.extend(inner);
    out
}

pub fn scope(n: &str, body: &[u8]) -> Vec<u8> {
    package(&[0x10], &name(n), body)
}
pub fn device(n: &str, body: &[u8]) -> Vec<u8> {
    package(&[0x5B, 0x82], &name(n), body)
}
/// `Name (n, value)` where `value` is an already encoded data object.
/// `Processor (n, id, 0, 0) {}`: how processors were declared before ACPI 6.
pub fn processor(n: &str, id: u8) -> Vec<u8> {
    let mut body = name(n);
    body.extend([id, 0, 0, 0, 0, 0]);
    let mut v = alloc::vec![0x5B, 0x83];
    v.extend(pkg_length(body.len()));
    v.extend(body);
    v
}

pub fn name_obj(n: &str, value: &[u8]) -> Vec<u8> {
    let mut out = alloc::vec![0x08];
    out.extend(name(n));
    out.extend_from_slice(value);
    out
}
/// An ASCII string constant.
pub fn string(s: &str) -> Vec<u8> {
    let mut v = alloc::vec![0x0D];
    v.extend_from_slice(s.as_bytes());
    v.push(0);
    v
}
pub fn name_int(n: &str, v: u64) -> Vec<u8> {
    name_obj(n, &integer(v))
}
pub fn name_eisa(n: &str, id: &str) -> Vec<u8> {
    let mut v = alloc::vec![0x0C];
    v.extend_from_slice(&eisa_id(id).to_le_bytes());
    name_obj(n, &v)
}
/// Package of integer elements.
pub fn int_package(items: &[u64]) -> Vec<u8> {
    let items: Vec<_> = items.iter().map(|&i| integer(i)).collect();
    package_of(&items)
}
/// Package of elements that are already encoded.
pub fn package_of(items: &[Vec<u8>]) -> Vec<u8> {
    let mut body = alloc::vec![items.len() as u8];
    for i in items {
        body.extend(i);
    }
    let mut out = alloc::vec![0x12];
    out.extend(pkg_length(body.len()));
    out.extend(body);
    out
}
/// Buffer object holding raw bytes (used for resource templates).
pub fn buffer(data: &[u8]) -> Vec<u8> {
    let size = integer(data.len() as u64);
    let mut body = size;
    body.extend_from_slice(data);
    let mut out = alloc::vec![0x11];
    out.extend(pkg_length(body.len()));
    out.extend(body);
    out
}

/// Resource template descriptors (the bytes that go inside a `Buffer`).
pub mod res {
    use alloc::vec::Vec;

    pub fn io(base: u16, len: u8) -> Vec<u8> {
        let b = base.to_le_bytes();
        alloc::vec![0x47, 1, b[0], b[1], b[0], b[1], 1, len]
    }
    pub fn irq(n: u8) -> Vec<u8> {
        let m = (1u16 << n).to_le_bytes();
        alloc::vec![0x22, m[0], m[1]]
    }
    pub fn memory32_fixed(base: u32, len: u32, rw: bool) -> Vec<u8> {
        let mut v = alloc::vec![0x86, 9, 0, rw as u8];
        v.extend_from_slice(&base.to_le_bytes());
        v.extend_from_slice(&len.to_le_bytes());
        v
    }
    /// Producer, fixed min/max address-space descriptors. `kind`: 0 memory, 1 I/O, 2 bus number.
    fn space_flags(kind: u8) -> [u8; 3] {
        // general flags: bit2 min fixed, bit3 max fixed (producer, positive decode)
        [kind, 0x0C, if kind == 0 { 0x01 } else { 0 }]
    }
    pub fn word_space(kind: u8, min: u16, len: u32) -> Vec<u8> {
        let max = (min as u32 + len - 1) as u16;
        let mut v = alloc::vec![0x88, 13, 0];
        v.extend_from_slice(&space_flags(kind));
        for x in [0u16, min, max, 0, len as u16] {
            v.extend_from_slice(&x.to_le_bytes());
        }
        v
    }
    pub fn dword_space(kind: u8, min: u32, len: u32) -> Vec<u8> {
        let max = min + (len - 1);
        let mut v = alloc::vec![0x87, 23, 0];
        v.extend_from_slice(&space_flags(kind));
        for x in [0u32, min, max, 0, len] {
            v.extend_from_slice(&x.to_le_bytes());
        }
        v
    }
    pub fn qword_space(kind: u8, min: u64, len: u64) -> Vec<u8> {
        let max = min + (len - 1);
        let mut v = alloc::vec![0x8A, 43, 0];
        v.extend_from_slice(&space_flags(kind));
        for x in [0u64, min, max, 0, len] {
            v.extend_from_slice(&x.to_le_bytes());
        }
        v
    }
    pub fn end_tag() -> Vec<u8> {
        alloc::vec![0x79, 0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkg_length_encodings() {
        assert_eq!(pkg_length(0), [1]);
        assert_eq!(pkg_length(61), [62]);
        assert_eq!(pkg_length(62), [63]);
        assert_eq!(pkg_length(63), [0x41, 0x04]); // total 65 = 0x41
        assert_eq!(pkg_length(0x100), [0x40 | 0x2, 0x10]); // total 0x102
        assert_eq!(pkg_length(0xFFF), [0x80 | 0x2, 0x00, 0x01]); // total 0x1002
    }

    #[test]
    fn eisa() {
        assert_eq!(eisa_id("PNP0A08"), 0x080A_D041);
        assert_eq!(eisa_id("PNP0A03"), 0x030A_D041);
        assert_eq!(eisa_id("PNP0501"), 0x0105_D041);
        assert_eq!(eisa_id("PNP0C02"), 0x020C_D041);
    }

    #[test]
    fn names_and_ints() {
        assert_eq!(name("\\_SB"), b"\\_SB_");
        assert_eq!(name("\\_SB.PCI0"), [0x5C, 0x2E, b'_', b'S', b'B', b'_', b'P', b'C', b'I', b'0']);
        assert_eq!(name("_HID"), b"_HID");
        assert_eq!(integer(5), [0x0A, 5]);
        assert_eq!(integer(0x1234), [0x0B, 0x34, 0x12]);
        assert_eq!(integer(0x80_0000_0000)[0], 0x0E);
    }
}
