use super::*;
use std::vec::Vec;

fn cfg() -> Config {
    Config {
        cpu_count: 4,
        lapic_base: 0xFEE0_0000,
        ioapic_base: 0xFEC0_0000,
        ecam_base: 0xB000_0000,
        ecam_buses: 256,
        pm_base: 0x600,
        mmio32_base: 0xC000_0000,
        mmio32_size: 0x3EC0_0000,
        mmio64_base: 0x80_0000_0000,
        mmio64_size: 0x80_0000_0000,
        com1: true,
        maker: Maker::default(),
        sensors: false,
    }
}

fn sum(b: &[u8]) -> u8 {
    b.iter().fold(0u8, |a, &x| a.wrapping_add(x))
}

fn u32at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

/// Table at physical address `addr` inside a blob built for `base`.
fn table(blob: &[u8], base: u64, addr: u64) -> &[u8] {
    let off = (addr - base) as usize;
    let len = u32at(blob, off + 4) as usize;
    &blob[off..off + len]
}

#[test]
fn rsdp_xsdt_chain_and_checksums() {
    let base = 0x1234_0000u64;
    let blob = build(&cfg(), base);
    assert_eq!(&blob[0..8], b"RSD PTR ");
    assert_eq!(sum(&blob[..20]), 0);
    assert_eq!(sum(&blob[..36]), 0);
    assert_eq!(blob[15], 2);
    assert_eq!(base % 16, 0);
    let xsdt = table(&blob, base, u64at(&blob, 24));
    assert_eq!(&xsdt[0..4], b"XSDT");
    assert_eq!(sum(xsdt), 0);
    let n = (xsdt.len() - 36) / 8;
    assert_eq!(n, 3);
    let mut sigs = Vec::new();
    for i in 0..n {
        let t = table(&blob, base, u64at(xsdt, 36 + i * 8));
        assert_eq!(sum(t), 0, "{:?}", &t[0..4]);
        sigs.push(t[0..4].to_vec());
    }
    assert_eq!(sigs, [b"FACP".to_vec(), b"APIC".to_vec(), b"MCFG".to_vec()]);
}

#[test]
fn fadt_points_at_dsdt_and_facs() {
    let base = 0x10_0000u64;
    let blob = build(&cfg(), base);
    let xsdt = table(&blob, base, u64at(&blob, 24));
    let fadt = table(&blob, base, u64at(xsdt, 36));
    assert_eq!(fadt.len(), 276);
    assert_eq!(u32at(fadt, 36) as u64, u64at(fadt, 132));
    assert_eq!(u32at(fadt, 40) as u64, u64at(fadt, 140));
    let dsdt = table(&blob, base, u64at(fadt, 140));
    assert_eq!(&dsdt[0..4], b"DSDT");
    assert_eq!(sum(dsdt), 0);
    let facs_off = (u64at(fadt, 132) - base) as usize;
    assert_eq!(&blob[facs_off..facs_off + 4], b"FACS");
    assert_eq!(u32at(fadt, 56), 0x600);
    assert_eq!(u32at(fadt, 64), 0x604);
    assert_eq!(u32at(fadt, 76), 0x608);
    assert_eq!(u32at(fadt, 112) & (1 << 20), 0, "must not be hardware-reduced");
    assert_eq!(fadt[116], 1); // reset register in system I/O space
    assert_eq!(u64at(fadt, 120), 0xCF9);
}

#[test]
fn madt_has_one_lapic_per_cpu() {
    let c = cfg();
    let madt = build_madt(&c);
    assert_eq!(sum(&madt), 0);
    assert_eq!(u32at(&madt, 36), 0xFEE0_0000);
    let (mut lapics, mut ioapics, mut overrides) = (0, 0, 0);
    let mut o = 44;
    while o < madt.len() {
        let (ty, len) = (madt[o], madt[o + 1] as usize);
        match ty {
            0 => {
                assert_eq!(madt[o + 3] as usize, lapics);
                lapics += 1;
            }
            1 => {
                assert_eq!(u32at(&madt, o + 4), 0xFEC0_0000);
                ioapics += 1;
            }
            2 => {
                assert_eq!((madt[o + 3], u32at(&madt, o + 4), madt[o + 8]), [(0, 2, 0), (9, 9, 0xD)][overrides]);
                overrides += 1;
            }
            _ => {}
        }
        o += len;
    }
    assert_eq!((lapics, ioapics, overrides), (4, 1, 2));
    assert_eq!(o, madt.len());
}

#[test]
fn mcfg_covers_ecam() {
    let m = build_mcfg(&cfg());
    assert_eq!(sum(&m), 0);
    assert_eq!(u64at(&m, 44), 0xB000_0000);
    assert_eq!((m[54], m[55]), (0, 255));
}

// ---- Structural AML validation (a small recursive walker for the subset we emit) ----

fn read_pkg_len(b: &[u8]) -> (usize, usize) {
    let lead = b[0];
    let extra = (lead >> 6) as usize;
    if extra == 0 {
        return ((lead & 0x3F) as usize, 1);
    }
    let mut v = (lead & 0x0F) as usize;
    for i in 0..extra {
        v |= (b[1 + i] as usize) << (4 + 8 * i);
    }
    (v, 1 + extra)
}

fn skip_name(b: &[u8]) -> usize {
    let mut i = 0;
    if b[i] == b'\\' {
        i += 1;
    }
    match b[i] {
        0x2E => i + 1 + 8,
        0x2F => i + 2 + 4 * b[i + 1] as usize,
        0x00 => i + 1,
        _ => i + 4,
    }
}

/// Returns the number of bytes of the data object at the start of `b`.
fn data_object(b: &[u8]) -> usize {
    match b[0] {
        0x00 | 0x01 => 1,
        0x0A => 2,
        0x0B => 3,
        0x0C => 5,
        0x0E => 9,
        0x0D => 2 + b[1..].iter().position(|&c| c == 0).expect("unterminated string"),
        0x11 => {
            let (len, n) = read_pkg_len(&b[1..]);
            check_resources(&b[1 + n..1 + len]);
            1 + len
        }
        0x12 => {
            let (len, n) = read_pkg_len(&b[1..]);
            let count = b[1 + n] as usize;
            let mut o = 1 + n + 1;
            for _ in 0..count {
                o += data_object(&b[o..]);
            }
            assert_eq!(o, 1 + len, "package length mismatch");
            1 + len
        }
        x => panic!("unexpected data object {x:#x}"),
    }
}

fn check_resources(buf: &[u8]) {
    // buf = BufferSize integer + raw bytes
    let szlen = data_object(buf);
    let size = match buf[0] {
        0x0A => buf[1] as usize,
        0x0B => u16::from_le_bytes([buf[1], buf[2]]) as usize,
        x => panic!("buffer size encoding {x:#x}"),
    };
    let data = &buf[szlen..];
    assert_eq!(data.len(), size);
    let mut o = 0;
    loop {
        let t = data[o];
        if t & 0x80 != 0 {
            let len = u16::from_le_bytes([data[o + 1], data[o + 2]]) as usize;
            o += 3 + len;
        } else {
            let len = (t & 7) as usize;
            if t >> 3 == 0x0F {
                assert_eq!(o + 2, data.len(), "end tag must be last");
                return;
            }
            o += 1 + len;
        }
    }
}

fn walk_terms(b: &[u8], names: &mut Vec<Vec<u8>>) {
    let mut o = 0;
    while o < b.len() {
        match b[o] {
            0x10 | 0x5B => {
                let skip = if b[o] == 0x5B {
                    assert!([0x82, 0x85].contains(&b[o + 1]), "only Device and ThermalZone ext-ops expected");
                    2
                } else {
                    1
                };
                let (len, n) = read_pkg_len(&b[o + skip..]);
                let body = &b[o + skip + n..o + skip + len];
                let nl = skip_name(body);
                names.push(body[..nl].to_vec());
                walk_terms(&body[nl..], names);
                o += skip + len;
            }
            0x08 => {
                let nl = skip_name(&b[o + 1..]);
                names.push(b[o + 1..o + 1 + nl].to_vec());
                o += 1 + nl + data_object(&b[o + 1 + nl..]);
            }
            x => panic!("unexpected AML opcode {x:#x} at {o}"),
        }
    }
    assert_eq!(o, b.len());
}

#[test]
fn dsdt_aml_is_well_formed() {
    let d = build_dsdt(&cfg());
    assert_eq!(sum(&d), 0);
    let mut names = Vec::new();
    walk_terms(&d[36..], &mut names);
    let has = |n: &[u8]| names.iter().any(|x| x.as_slice() == n);
    assert!(has(b"PCI0") && has(b"COM1") && has(b"KBD_") && has(b"MOU_") && has(b"_HID") && has(b"_CRS"));
    assert!(has(b"\\_S5_"));
    // _HID of the host bridge is PNP0A08 encoded as a DWord.
    let needle = [0x0C, 0x41, 0xD0, 0x0A, 0x08];
    assert!(d.windows(5).any(|w| w == needle));
}

/// FNV-1a, to notice any change in the tables ordinary VMs get.
fn fnv(b: &[u8]) -> u64 {
    b.iter().fold(0xCBF2_9CE4_8422_2325, |h, &x| (h ^ x as u64).wrapping_mul(0x100_0000_01B3))
}

#[test]
fn ordinary_tables_stay_as_they_are() {
    let blob = build(&cfg(), 0x1234_0000);
    assert_eq!((blob.len(), fnv(&blob)), (1664, 16036759656926522594));
}

#[test]
fn analysis_vms_have_other_ids_and_sensors() {
    let maker = Maker { oem: *b"OEMOEM", table: *b"TABLEID1", creator: *b"MAKE" };
    let c = Config { maker, sensors: true, ..cfg() };
    let base = 0x1234_0000u64;
    let blob = build(&c, base);
    assert!(!blob.windows(4).any(|w| w == b"SHAR" || w == b"SHRP"));
    assert_eq!((&blob[9..15], sum(&blob[..20]), sum(&blob[..36])), (&b"OEMOEM"[..], 0, 0));
    let xsdt = table(&blob, base, u64at(&blob, 24));
    let sigs: Vec<_> = (36..xsdt.len())
        .step_by(8)
        .map(|o| {
            let t = table(&blob, base, u64at(xsdt, o));
            assert_eq!((sum(t), &t[10..24], &t[28..32]), (0, &b"OEMOEMTABLEID1"[..], &b"MAKE"[..]));
            t[..4].to_vec()
        })
        .collect();
    assert_eq!(sigs, [b"FACP", b"APIC", b"MCFG", b"WSMT"]);
    let mut names = Vec::new();
    walk_terms(&build_dsdt(&c)[36..], &mut names);
    assert!([&b"\\_TZ_"[..], b"TZ00", b"_TMP", b"_CRT"].iter().all(|n| names.iter().any(|x| x == n)));
}
