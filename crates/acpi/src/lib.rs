#![no_std]
//! ACPI table builders shared by the firmware (no_std, needs `alloc`).
//!
//! [`build`] produces one contiguous blob holding RSDP, XSDT, FADT, FACS, DSDT, MADT and MCFG.
//! Tables point at each other with physical addresses, so the blob must be built for the
//! address where it will live (`base`). The RSDP is at offset 0 of the blob.
extern crate alloc;
#[cfg(test)]
extern crate std;

pub mod aml;

use alloc::vec::Vec;

/// Platform description (mirrors `docs/platform.md`).
#[derive(Clone, Debug)]
pub struct Config {
    pub cpu_count: u32,
    pub lapic_base: u32,
    pub ioapic_base: u32,
    pub ecam_base: u64,
    /// Number of buses covered by the ECAM window (256 for 256 MiB).
    pub ecam_buses: u16,
    /// PM block base: PM1a_EVT at +0, PM1a_CNT at +4, PM timer at +8.
    pub pm_base: u16,
    pub mmio32_base: u32,
    pub mmio32_size: u32,
    pub mmio64_base: u64,
    pub mmio64_size: u64,
    /// The machine has a serial port.
    pub com1: bool,
    pub maker: Maker,
    /// A malware analysis VM: also a thermal zone and the WSMT, which virtual machines rarely have.
    pub sensors: bool,
}

/// Who made the tables, in the header of each.
#[derive(Clone, Debug)]
pub struct Maker {
    pub oem: [u8; 6],
    pub table: [u8; 8],
    pub creator: [u8; 4],
}

impl Default for Maker {
    fn default() -> Self {
        Self { oem: *b"SHARPV", table: *b"SHARPVM1", creator: *b"SHRP" }
    }
}

pub fn checksum(data: &[u8]) -> u8 {
    0u8.wrapping_sub(data.iter().fold(0u8, |a, &b| a.wrapping_add(b)))
}

/// Starts an SDT: 36-byte header with the length and checksum still unset.
fn sdt(cfg: &Config, sig: &[u8; 4], revision: u8) -> Vec<u8> {
    let mut v = Vec::with_capacity(64);
    v.extend_from_slice(sig);
    v.extend_from_slice(&0u32.to_le_bytes()); // length
    v.push(revision);
    v.push(0); // checksum
    v.extend_from_slice(&cfg.maker.oem);
    v.extend_from_slice(&cfg.maker.table);
    v.extend_from_slice(&1u32.to_le_bytes()); // OEM revision
    v.extend_from_slice(&cfg.maker.creator);
    v.extend_from_slice(&1u32.to_le_bytes()); // creator revision
    v
}

/// Fills in the length and checksum of an SDT.
fn seal(mut t: Vec<u8>) -> Vec<u8> {
    let len = t.len() as u32;
    t[4..8].copy_from_slice(&len.to_le_bytes());
    t[9] = 0;
    t[9] = checksum(&t);
    t
}

/// Generic address of a register accessed `access` bytes at a time (Windows insists on that field).
fn gas(space: u8, width: u8, access: u8, addr: u64) -> [u8; 12] {
    let mut g = [0u8; 12];
    g[0] = space;
    g[1] = width;
    g[3] = access.trailing_zeros() as u8 + 1; // 1 = byte, 2 = word, 3 = dword
    g[4..12].copy_from_slice(&addr.to_le_bytes());
    g
}

fn put(t: &mut [u8], off: usize, bytes: &[u8]) {
    t[off..off + bytes.len()].copy_from_slice(bytes);
}

pub fn build_facs() -> Vec<u8> {
    let mut t = alloc::vec![0u8; 64];
    t[0..4].copy_from_slice(b"FACS");
    t[4..8].copy_from_slice(&64u32.to_le_bytes());
    t[32] = 2; // version
    t
}

pub fn build_fadt(cfg: &Config, facs: u64, dsdt: u64) -> Vec<u8> {
    let mut t = sdt(cfg, b"FACP", 6);
    t.resize(276, 0);
    let pm = cfg.pm_base as u32;
    put(&mut t, 36, &(facs as u32).to_le_bytes());
    put(&mut t, 40, &(dsdt as u32).to_le_bytes());
    t[45] = 1; // preferred PM profile: desktop, so Windows shuts down with the power button
    put(&mut t, 46, &9u16.to_le_bytes()); // SCI_INT (no SMI command, ACPI always enabled)
    put(&mut t, 56, &pm.to_le_bytes()); // PM1a_EVT_BLK
    put(&mut t, 64, &(pm + 4).to_le_bytes()); // PM1a_CNT_BLK
    put(&mut t, 76, &(pm + 8).to_le_bytes()); // PM_TMR_BLK
    t[88] = 4; // PM1_EVT_LEN
    t[89] = 2; // PM1_CNT_LEN
    t[91] = 4; // PM_TMR_LEN
    put(&mut t, 96, &101u16.to_le_bytes()); // P_LVL2_LAT: C2 unsupported
    put(&mut t, 98, &1001u16.to_le_bytes()); // P_LVL3_LAT: C3 unsupported
    t[108] = 0x32; // CMOS century register
    // IAPC_BOOT_ARCH: 8042 present (bit 1), no legacy VGA (bit 2: the display is a PCI device
    // with no VGA ports/memory), no ASPM control (bit 4). CMOS RTC present.
    put(&mut t, 109, &0x0016u16.to_le_bytes());
    // Flags: WBINVD(0), no sleep button(5), RESET_REG_SUP(10). Bit 4 off: the power button is in the PM1 registers.
    let flags: u32 = 1 | 1 << 5 | 1 << 10;
    put(&mut t, 112, &flags.to_le_bytes());
    put(&mut t, 116, &gas(1, 8, 1, 0xCF9)); // RESET_REG
    t[128] = 0x06; // RESET_VALUE
    t[131] = 0; // FADT minor version
    put(&mut t, 132, &facs.to_le_bytes()); // X_FIRMWARE_CTRL
    put(&mut t, 140, &dsdt.to_le_bytes()); // X_DSDT
    put(&mut t, 148, &gas(1, 32, 2, pm as u64)); // X_PM1a_EVT_BLK
    put(&mut t, 172, &gas(1, 16, 2, pm as u64 + 4)); // X_PM1a_CNT_BLK
    put(&mut t, 208, &gas(1, 32, 4, pm as u64 + 8)); // X_PM_TMR_BLK
    seal(t)
}

pub fn build_madt(cfg: &Config) -> Vec<u8> {
    let mut t = sdt(cfg, b"APIC", 3);
    t.extend_from_slice(&cfg.lapic_base.to_le_bytes());
    t.extend_from_slice(&0u32.to_le_bytes()); // flags: no dual 8259
    for i in 0..cfg.cpu_count {
        // Processor Local APIC: type 0, len 8, ACPI processor id, APIC id, flags (enabled)
        t.extend_from_slice(&[0, 8, i as u8, i as u8]);
        t.extend_from_slice(&1u32.to_le_bytes());
    }
    // I/O APIC: type 1, len 12, id, reserved, address, GSI base
    t.extend_from_slice(&[1, 12, cfg.cpu_count as u8, 0]);
    t.extend_from_slice(&cfg.ioapic_base.to_le_bytes());
    t.extend_from_slice(&0u32.to_le_bytes());
    // Interrupt source override: ISA IRQ0 -> GSI 2 (type 2, len 10, bus 0, source, GSI, flags)
    t.extend_from_slice(&[2, 10, 0, 0]);
    t.extend_from_slice(&2u32.to_le_bytes());
    t.extend_from_slice(&0u16.to_le_bytes());
    // The SCI (IRQ9 -> GSI 9) is level-triggered and active high, unlike the other ISA interrupts.
    t.extend_from_slice(&[2, 10, 0, 9]);
    t.extend_from_slice(&9u32.to_le_bytes());
    t.extend_from_slice(&0x000Du16.to_le_bytes());
    // Local APIC NMI on LINT1 for all processors: type 4, len 6, 0xFF, flags, LINT#
    t.extend_from_slice(&[4, 6, 0xFF, 0, 0, 1]);
    seal(t)
}

pub fn build_mcfg(cfg: &Config) -> Vec<u8> {
    let mut t = sdt(cfg, b"MCFG", 1);
    t.extend_from_slice(&[0u8; 8]);
    t.extend_from_slice(&cfg.ecam_base.to_le_bytes());
    t.extend_from_slice(&0u16.to_le_bytes()); // segment
    t.push(0); // start bus
    t.push((cfg.ecam_buses - 1) as u8); // end bus
    t.extend_from_slice(&0u32.to_le_bytes());
    seal(t)
}

/// Windows SMM Security Mitigations Table. It promises nothing: the machine has no SMM.
pub fn build_wsmt(cfg: &Config) -> Vec<u8> {
    let mut t = sdt(cfg, b"WSMT", 1);
    t.extend_from_slice(&0u32.to_le_bytes());
    seal(t)
}

pub fn build_dsdt(cfg: &Config) -> Vec<u8> {
    use aml::res;
    // \_SB.PCI0
    let mut crs = Vec::new();
    crs.extend(res::word_space(2, 0, cfg.ecam_buses as u32)); // bus numbers
    crs.extend(res::io(0xCF8, 8)); // config mechanism #1 ports
    crs.extend(res::word_space(1, 0x0000, 0xCF8)); // I/O 0x0000-0x0CF7
    crs.extend(res::word_space(1, 0x0D00, 0x10000 - 0xD00)); // I/O 0x0D00-0xFFFF
    crs.extend(res::dword_space(0, cfg.mmio32_base, cfg.mmio32_size));
    crs.extend(res::qword_space(0, cfg.mmio64_base, cfg.mmio64_size));
    crs.extend(res::end_tag());
    let mut pci = Vec::new();
    pci.extend(aml::name_eisa("_HID", "PNP0A08"));
    pci.extend(aml::name_eisa("_CID", "PNP0A03"));
    pci.extend(aml::name_int("_SEG", 0));
    pci.extend(aml::name_int("_BBN", 0));
    pci.extend(aml::name_int("_UID", 0));
    pci.extend(aml::name_obj("_CRS", &aml::buffer(&crs)));
    // INTA# of each slot goes to the I/O APIC inputs 16-23 in turns (`devices::pci::intx_gsi` says the same).
    let routes: Vec<_> = (0..32u64).map(|slot| aml::int_package(&[slot << 16 | 0xFFFF, 0, 0, 16 + slot % 8])).collect();
    pci.extend(aml::name_obj("_PRT", &aml::package_of(&routes)));

    // The devices with legacy ports go inside PCI0, whose window covers their ports: next to it they would conflict
    // with it, and Windows leaves them without a driver.
    // \_SB.PCI0.COM1
    let mut com = Vec::new();
    com.extend(res::io(0x3F8, 8));
    com.extend(res::irq(4));
    com.extend(res::end_tag());
    let mut com1 = Vec::new();
    com1.extend(aml::name_eisa("_HID", "PNP0501"));
    com1.extend(aml::name_int("_UID", 1));
    com1.extend(aml::name_obj("_CRS", &aml::buffer(&com)));

    // \_SB.PCI0.KBD: i8042 keyboard (PS/2 ports 0x60/0x64, IRQ 1), \_SB.PCI0.MOU: its mouse (IRQ 12).
    let mut kb = Vec::new();
    kb.extend(res::io(0x60, 1));
    kb.extend(res::io(0x64, 1));
    kb.extend(res::irq(1));
    kb.extend(res::end_tag());
    let mut kbd = Vec::new();
    kbd.extend(aml::name_eisa("_HID", "PNP0303"));
    kbd.extend(aml::name_int("_UID", 1));
    kbd.extend(aml::name_obj("_CRS", &aml::buffer(&kb)));
    let mut mo = Vec::new();
    mo.extend(res::irq(12));
    mo.extend(res::end_tag());
    let mut mou = Vec::new();
    mou.extend(aml::name_eisa("_HID", "PNP0F13"));
    mou.extend(aml::name_int("_UID", 1));
    mou.extend(aml::name_obj("_CRS", &aml::buffer(&mo)));

    // \_SB.MBRD: motherboard resources, reserves the ECAM window so Linux trusts MCFG.
    let mut mb = Vec::new();
    mb.extend(res::memory32_fixed(cfg.ecam_base as u32, cfg.ecam_buses as u32 * 0x10_0000, true));
    mb.extend(res::end_tag());
    let mut mbrd = Vec::new();
    mbrd.extend(aml::name_eisa("_HID", "PNP0C02"));
    mbrd.extend(aml::name_int("_UID", 1));
    mbrd.extend(aml::name_obj("_CRS", &aml::buffer(&mb)));

    if cfg.com1 {
        pci.extend(aml::device("COM1", &com1));
    }
    pci.extend(aml::device("KBD", &kbd));
    pci.extend(aml::device("MOU", &mou));
    let mut sb = Vec::new();
    sb.extend(aml::device("PCI0", &pci));
    sb.extend(aml::device("MBRD", &mbrd));

    // \_SB.C000...: processor devices, matched to the MADT by _UID.
    for i in 0..cfg.cpu_count {
        let mut cpu = Vec::new();
        cpu.extend(aml::name_obj("_HID", &aml::string("ACPI0007")));
        cpu.extend(aml::name_int("_UID", i as u64));
        let hex = |d: u32| b"0123456789ABCDEF"[d as usize & 15] as char;
        let name: alloc::string::String = ['C', hex(i >> 8), hex(i >> 4), hex(i)].iter().collect();
        sb.extend(aml::device(&name, &cpu));
    }

    let mut t = sdt(cfg, b"DSDT", 2);
    t.extend(aml::scope("\\_SB", &sb));
    if cfg.sensors {
        // \_TZ.TZ00: 41 C now, shuts down at 105 C, in tenths of a kelvin. The reading never changes.
        let mut zone = aml::name_int("_TMP", 3142);
        zone.extend(aml::name_int("_CRT", 3782));
        zone.extend(aml::name_int("_TZP", 0)); // no need to poll
        t.extend(aml::scope("\\_TZ", &aml::thermal_zone("TZ00", &zone)));
    }
    // Soft-off: SLP_TYP = 5 for S5 (PM1a_CNT write with SLP_EN powers the VM off).
    t.extend(aml::name_obj("\\_S5", &aml::int_package(&[5, 5, 0, 0])));
    seal(t)
}

fn align_up(v: usize, a: usize) -> usize {
    v.div_ceil(a) * a
}

/// Builds all tables into one blob that will be placed at physical address `base`
/// (must be 64-byte aligned). RSDP is at offset 0.
pub fn build(cfg: &Config, base: u64) -> Vec<u8> {
    assert!(base % 64 == 0);
    let facs = build_facs();
    let madt = build_madt(cfg);
    let mcfg = build_mcfg(cfg);
    let dsdt = build_dsdt(cfg);
    let wsmt = if cfg.sensors { build_wsmt(cfg) } else { Vec::new() };

    // Layout: RSDP | XSDT | FACS | FADT | DSDT | MADT | MCFG (| WSMT), each 64-byte aligned.
    let xsdt_len = 36 + (3 + cfg.sensors as usize) * 8;
    let off_rsdp = 0usize;
    let off_xsdt = align_up(off_rsdp + 36, 64);
    let off_facs = align_up(off_xsdt + xsdt_len, 64);
    let off_fadt = align_up(off_facs + facs.len(), 64);
    let off_dsdt = align_up(off_fadt + 276, 64);
    let off_madt = align_up(off_dsdt + dsdt.len(), 64);
    let off_mcfg = align_up(off_madt + madt.len(), 64);
    let off_wsmt = align_up(off_mcfg + mcfg.len(), 64);
    let total = align_up(off_wsmt + wsmt.len(), 64);
    let addr = |o: usize| base + o as u64;

    let fadt = build_fadt(cfg, addr(off_facs), addr(off_dsdt));
    let mut xsdt = sdt(cfg, b"XSDT", 1);
    for o in [off_fadt, off_madt, off_mcfg] {
        xsdt.extend_from_slice(&addr(o).to_le_bytes());
    }
    if cfg.sensors {
        xsdt.extend_from_slice(&addr(off_wsmt).to_le_bytes());
    }
    let xsdt = seal(xsdt);

    let mut rsdp = Vec::with_capacity(36);
    rsdp.extend_from_slice(b"RSD PTR ");
    rsdp.push(0); // checksum (first 20 bytes)
    rsdp.extend_from_slice(&cfg.maker.oem);
    rsdp.push(2); // revision
    rsdp.extend_from_slice(&0u32.to_le_bytes()); // RSDT address: none
    rsdp.extend_from_slice(&36u32.to_le_bytes());
    rsdp.extend_from_slice(&addr(off_xsdt).to_le_bytes());
    rsdp.push(0); // extended checksum
    rsdp.extend_from_slice(&[0, 0, 0]);
    rsdp[8] = checksum(&rsdp[..20]);
    rsdp[32] = checksum(&rsdp);

    let mut blob = alloc::vec![0u8; total];
    for (off, data) in [
        (off_rsdp, &rsdp),
        (off_xsdt, &xsdt),
        (off_facs, &facs),
        (off_fadt, &fadt),
        (off_dsdt, &dsdt),
        (off_madt, &madt),
        (off_mcfg, &mcfg),
        (off_wsmt, &wsmt),
    ] {
        blob[off..off + data.len()].copy_from_slice(data);
    }
    blob
}

#[cfg(test)]
mod tests;
