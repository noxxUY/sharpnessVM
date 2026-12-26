//! SMBIOS tables of a desktop PC, for malware analysis VMs: `smbios::tables` says the machine is virtual and has only
//! the structures an operating system needs, while a PC has more than 40 with its connectors, slots, caches and sensors.
use crate::identity::Identity;
use crate::smbios::Table;
use alloc::string::String;
use alloc::vec::Vec;

/// What the firmware reads from the processor.
#[derive(Clone, Debug, Default)]
pub struct Processor {
    pub maker: String,
    pub name: String,
    /// EAX and EDX of CPUID leaf 1.
    pub id: [u32; 2],
    pub mhz: u16,
    /// KiB: L1 of all the cores, L2 of all the cores, L3.
    pub caches: [u32; 3],
    /// The processor goes with DDR5 instead of DDR4.
    pub ddr5: bool,
}

const NOT_PROVIDED: [u8; 2] = 0xFFFEu16.to_le_bytes();
/// A reading or limit the sensor does not give.
const UNKNOWN: [u8; 2] = 0x8000u16.to_le_bytes();

fn cache(t: &mut Table, level: u8, kib: u32) -> u16 {
    // Sizes count in KiB, or in 64 KiB with the top bit.
    let small = if kib < 0x8000 { kib as u16 } else { 0x8000 | (kib / 64).min(0x7FFF) as u16 };
    let large = if kib < 0x8000 { kib } else { 0x8000_0000 | (kib / 64) };
    let mut b = alloc::vec![1];
    b.extend((0x180u16 | (level as u16 - 1)).to_le_bytes()); // enabled, internal, write back
    b.extend(small.to_le_bytes());
    b.extend(small.to_le_bytes());
    b.extend([0x20, 0, 0x20, 0]); // synchronous
    b.extend([0, 6, 5, if level == 3 { 9 } else { 7 }]); // multi-bit ECC, unified, 16 or 8 ways
    b.extend(large.to_le_bytes());
    b.extend(large.to_le_bytes());
    t.add(7, &b, &[["L1 - Cache", "L2 - Cache", "L3 - Cache"][level as usize - 1]])
}

/// Voltage (26), temperature (28) or current (29) probe.
fn probe(t: &mut Table, ty: u8, name: &str, location: u8, max: i16, min: i16, nominal: i16) -> u16 {
    let mut b = alloc::vec![1, 3 << 5 | location]; // status OK
    b.extend(max.to_le_bytes());
    b.extend(min.to_le_bytes());
    b.extend(UNKNOWN); // resolution
    b.extend(UNKNOWN); // tolerance
    b.extend(UNKNOWN); // accuracy
    b.extend([0; 4]);
    b.extend(nominal.to_le_bytes());
    t.add(ty, &b, &[name])
}

pub fn tables(cpus: u32, mem_bytes: u64, id: &Identity, cpu: &Processor) -> Vec<u8> {
    let mut t = Table { data: Vec::new(), handle: 0 };
    // Type 0, firmware: PCI, upgradeable, boot from CD, selectable boot, EDD; ACPI, USB; boot specification, UEFI.
    let mut b = alloc::vec![1, 2, 0, 0xF0, 3, 0xFF];
    b.extend((1u64 << 7 | 1 << 11 | 1 << 15 | 1 << 16 | 1 << 19).to_le_bytes());
    b.extend([0x03, 0x0D, 5, 17, 0xFF, 0xFF, 16, 0]);
    t.add(0, &b, &[&id.firmware_vendor, &id.firmware_version, &id.firmware_date]);
    // Type 1, system: woken by the power switch.
    let mut b = alloc::vec![1, 2, 3, 4];
    b.extend(id.uuid_bytes().unwrap_or_default());
    b.extend([6, 5, 6]);
    t.add(1, &b, &[&id.maker, &id.product, "1.0", &id.serial, &id.sku, &id.family]);
    // Type 2, board, inside the chassis that comes next.
    let chassis = t.handle + 1;
    let mut b = alloc::vec![1, 2, 3, 4, 5, 9, 6];
    b.extend(chassis.to_le_bytes());
    b.extend([10, 0]);
    t.add(2, &b, &[&id.maker, &id.board, &id.board_version, &id.board_serial, "Default string", "Default string"]);
    // Type 3, chassis: desktop, everything safe.
    t.add(3, &[1, 3, 2, 3, 4, 3, 3, 3, 3, 0, 0, 0, 0, 0, 1, 0, 0, 5], &[&id.maker, "1.0", &id.chassis_serial, "Default string", &id.sku]);
    // Type 7, caches; type 4, the processor that has them.
    let caches: Vec<u16> = (1..=3).map(|level| cache(&mut t, level, cpu.caches[level as usize - 1])).collect();
    let n = cpus.min(255) as u8;
    let mut b = alloc::vec![1, 3, 1, 2]; // central processor, family "other"
    b.extend(cpu.id.iter().flat_map(|r| r.to_le_bytes()));
    b.extend([3, 0x8C]); // version; 1.2 V
    b.extend(100u16.to_le_bytes());
    b.extend(cpu.mhz.to_le_bytes());
    b.extend(cpu.mhz.to_le_bytes());
    b.extend([0x41, 1]); // enabled, other socket
    caches.iter().for_each(|h| b.extend(h.to_le_bytes()));
    b.extend([4, 5, 6, n, n, n]);
    b.extend(0xACu16.to_le_bytes()); // 64-bit, multi-core, enhanced virtualization, power control
    b.extend(1u16.to_le_bytes());
    (0..3).for_each(|_| b.extend((cpus as u16).to_le_bytes()));
    t.add(4, &b, &["CPU Socket", &cpu.maker, &cpu.name, "Unknown", "Unknown", "Unknown"]);
    // Type 8, connectors: inside, outside, kind of port.
    for (inside, outside, connector, port) in [
        ("J1A1", "PS/2 Keyboard/Mouse", 0x0F, 0x0D),
        ("J2A1", "Video", 0x07, 0x1C),
        ("J3A1", "USB 1", 0x12, 0x10),
        ("J3A2", "USB 2", 0x12, 0x10),
        ("J3A3", "USB 3", 0x12, 0x10),
        ("J3A4", "USB 4", 0x12, 0x10),
        ("J4A1", "LAN", 0x0B, 0x1F),
        ("J5A1", "Audio Line Out", 0x1F, 0x1D),
        ("J5A2", "Audio Mic In", 0x1F, 0x1D),
    ] {
        t.add(8, &[1, 0, 2, connector, port], &[inside, outside]);
    }
    for inside in ["SATA1", "SATA2", "SATA3", "SATA4", "CPU_FAN", "ATX_POWER"] {
        t.add(8, &[1, if inside.starts_with("SATA") { 0x22 } else { 0xFF }, 0, 0, if inside.starts_with("SATA") { 0x20 } else { 0xFF }], &[inside]);
    }
    // Type 9, free PCI Express slots, on buses the machine does not have.
    for (i, (name, kind, width)) in [("PCIEX16", 0xB6, 13), ("PCIEX1_1", 0xB2, 8), ("PCIEX1_2", 0xB2, 8)].into_iter().enumerate() {
        t.add(9, &[1, kind, width, 3, if i == 0 { 4 } else { 3 }, i as u8 + 1, 0, 0x0C, 1, 0xFF, 0xFF, 0xFF, 0xFF], &[name]);
    }
    // Type 11, maker's strings; type 13, language; type 32, boot status.
    t.add(11, &[1], &["Default string"]);
    let mut b = alloc::vec![1, 0];
    b.extend([0; 15]);
    b.push(1);
    t.add(13, &b, &["en|US|iso8859-1"]);
    t.add(32, &[0; 7], &[]);
    // Type 16, memory array of four slots; type 17, two of them with a module; type 19, the addresses.
    let mut b = alloc::vec![3, 3, 3];
    b.extend((128u32 << 20).to_le_bytes()); // up to 128 GiB
    b.extend(NOT_PROVIDED);
    b.extend(4u16.to_le_bytes());
    b.extend([0; 8]);
    let array = t.add(16, &b, &[]);
    let module = (mem_bytes >> 20) / 2;
    let (kind, speed, millivolts) = if cpu.ddr5 { (0x22, 4800u16, 1100u16) } else { (0x1A, 3200, 1200) };
    for (i, slot) in ["DIMM_A1", "DIMM_A2", "DIMM_B1", "DIMM_B2"].into_iter().enumerate() {
        let mib = if i % 2 == 1 { module } else { 0 };
        let mut b = Vec::from(array.to_le_bytes());
        b.extend(NOT_PROVIDED);
        if mib == 0 {
            b.extend([0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 9, 0, 1, 2, 2, 4, 0]); // unknown widths, empty
            b.extend([0; 19]);
            t.add(17, &b, &[slot, if i == 0 { "BANK 0" } else { "BANK 2" }]);
            continue;
        }
        b.extend([64, 0, 64, 0]);
        b.extend(if mib < 0x7FFF { mib as u16 } else { 0x7FFF }.to_le_bytes());
        b.extend([9, 0, 1, 2, kind, 0x80, 0x40]); // DIMM, synchronous and unbuffered
        b.extend(speed.to_le_bytes());
        b.extend([3, 4, 5, 6, 1]);
        b.extend(if mib < 0x7FFF { 0 } else { mib as u32 }.to_le_bytes());
        b.extend(speed.to_le_bytes());
        (0..3).for_each(|_| b.extend(millivolts.to_le_bytes()));
        let serial = if i == 1 { &id.board_serial } else { &id.chassis_serial };
        let serial = &serial[serial.len().saturating_sub(8)..];
        t.add(17, &b, &[slot, if i == 1 { "BANK 1" } else { "BANK 3" }, &id.memory_maker, serial, "Default string", &id.memory_part]);
    }
    let mut b = Vec::from([0xFF; 8]);
    b.extend(array.to_le_bytes());
    b.push(2);
    b.extend(0u64.to_le_bytes());
    b.extend((mem_bytes - 1).to_le_bytes());
    t.add(19, &b, &[]);
    // Sensors. Millivolts, tenths of a degree, milliamperes. Places: 3 processor, 7 board, 10 power unit.
    probe(&mut t, 26, "CPU Vcore", 3, 1450, 600, 1200);
    probe(&mut t, 26, "+12V", 10, 12600, 11400, 12000);
    probe(&mut t, 26, "+3.3V", 10, 3465, 3135, 3300);
    let heat = probe(&mut t, 28, "CPU Temperature", 3, 950, 0, 420);
    probe(&mut t, 28, "Motherboard Temperature", 7, 800, 0, 340);
    probe(&mut t, 29, "CPU Current", 3, 15000, 0, 9000);
    for (name, kind, rpm) in [("CPU Fan", 3, 1150u16), ("Chassis Fan", 4, 820)] {
        let mut b = Vec::from(heat.to_le_bytes());
        b.extend([3 << 5 | kind, 0, 0, 0, 0, 0]); // status OK, its kind
        b.extend(rpm.to_le_bytes());
        b.push(1);
        t.add(27, &b, &[name]);
    }
    // Type 41, devices on the board, where the machine has them.
    for (name, kind) in [("Onboard LAN", 5), ("Onboard Audio", 7), ("Onboard SATA", 9)] {
        t.add(41, &[1, 0x80 | kind, 1, 0, 0, 0xFF, 0xFF], &[name]);
    }
    t.add(127, &[], &[]);
    t.data
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::sample;

    /// Type, formatted part and strings of every structure.
    fn walk(t: &[u8]) -> Vec<(u8, Vec<u8>, Vec<String>)> {
        let (mut at, mut out) = (0, Vec::new());
        while at < t.len() {
            let body = t[at..at + t[at + 1] as usize].to_vec();
            at += body.len();
            let mut strings = Vec::new();
            if t[at] == 0 {
                at += 1;
            }
            while t[at] != 0 {
                let end = at + t[at..].iter().position(|b| *b == 0).unwrap();
                strings.push(String::from_utf8(t[at..end].to_vec()).unwrap());
                at = end + 1;
            }
            at += 1;
            out.push((body[0], body, strings));
        }
        out
    }

    #[test]
    fn a_whole_pc() {
        let cpu = Processor { maker: "Maker".into(), name: "Name".into(), id: [1, 2], mhz: 3800, caches: [384, 6144, 32768], ddr5: true };
        for mem in [4u64 << 30, 96 << 30] {
            let all = walk(&tables(4, mem, &sample(), &cpu));
            assert!(all.len() > 40, "al-khaser calls 40 or fewer a VM, there are {}", all.len());
            assert_eq!(all.last().unwrap().0, 127);
            for (i, (ty, body, strings)) in all.iter().enumerate() {
                assert_eq!(u16::from_le_bytes([body[2], body[3]]) as usize, i, "handles count up");
                // Lengths of the SMBIOS 3.0 specification; type 0 has the 3.1 field for the size of the ROM.
                let (length, string_fields): (usize, &[usize]) = match ty {
                    0 => (0x1A, &[4, 5, 8]),
                    1 => (0x1B, &[4, 5, 6, 7, 0x19, 0x1A]),
                    2 => (0x0F, &[4, 5, 6, 7, 8, 10]),
                    3 => (0x16, &[4, 6, 7, 8, 0x15]),
                    4 => (0x30, &[4, 7, 0x10, 0x20, 0x21, 0x22]),
                    7 => (0x1B, &[4]),
                    8 => (0x09, &[4, 6]),
                    9 => (0x11, &[4]),
                    11 => (0x05, &[]),
                    13 => (0x16, &[0x15]),
                    16 => (0x17, &[]),
                    17 => (0x28, &[0x10, 0x11, 0x17, 0x18, 0x19, 0x1A]),
                    19 => (0x1F, &[]),
                    26 | 28 | 29 => (0x16, &[4]),
                    27 => (0x0F, &[0x0E]),
                    32 => (0x0B, &[]),
                    41 => (0x0B, &[4]),
                    127 => (4, &[]),
                    _ => panic!("type {ty}"),
                };
                assert_eq!(body.len(), length, "type {ty}");
                let highest = string_fields.iter().map(|f| body[*f] as usize).max().unwrap_or(strings.len());
                assert_eq!(highest, strings.len(), "type {ty} numbers its strings");
            }
            let of = |ty: u8| all.iter().filter(move |s| s.0 == ty);
            // The board says which chassis it is in, and the processor its caches.
            let board = of(2).next().unwrap();
            let chassis = u16::from_le_bytes([board.1[11], board.1[12]]) as usize;
            assert_eq!(all[chassis].0, 3);
            let cpu = of(4).next().unwrap();
            for (i, at) in [0x1A, 0x1C, 0x1E].into_iter().enumerate() {
                assert_eq!((all[cpu.1[at] as usize].0, all[cpu.1[at] as usize].1[5] & 7), (7, i as u8));
            }
            let modules: u64 = of(17).map(|m| match u16::from_le_bytes([m.1[12], m.1[13]]) {
                0x7FFF => u32::from_le_bytes(m.1[0x1C..0x20].try_into().unwrap()) as u64,
                mib => mib as u64,
            }).sum();
            assert_eq!(modules << 20, mem);
            let extension = of(0).next().unwrap().1[0x13];
            assert_eq!(extension & 0x18, 0x08, "UEFI, and not virtual");
        }
    }
}
