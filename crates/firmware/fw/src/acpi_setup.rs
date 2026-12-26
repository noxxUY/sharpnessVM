//! Builds the ACPI tables from the platform description and places them in guest RAM.
use crate::memory;
use fwcore::memmap::*;
use fwcore::platform::Platform;

/// Returns the physical address of the RSDP.
pub fn install(plat: &Platform) -> u64 {
    let cfg = acpi::Config {
        cpu_count: plat.cpu_count.max(1),
        lapic_base: plat.lapic_base as u32,
        ioapic_base: plat.ioapic_base as u32,
        ecam_base: plat.ecam_base,
        ecam_buses: 256,
        pm_base: plat.pm_base,
        mmio32_base: plat.mmio32_base as u32,
        mmio32_size: plat.mmio32_size as u32,
        mmio64_base: plat.mmio64_base,
        mmio64_size: plat.mmio64_size,
        com1: crate::console::present(),
        mac: crate::fwcfg::find("opt/sharpnessvm/mac").is_some(),
    };
    let size = acpi::build(&cfg, 0).len() as u64;
    let pages = size.div_ceil(PAGE);
    // Below 4 GiB so even 32-bit consumers can reach the tables.
    let base = memory::map()
        .allocate(AllocKind::MaxAddress(0xFFFF_FFFF), T_ACPI_RECLAIM, pages)
        .expect("no memory for ACPI tables");
    let blob = acpi::build(&cfg, base);
    unsafe { core::ptr::copy_nonoverlapping(blob.as_ptr(), base as *mut u8, blob.len()) };
    base
}

/// Places the SMBIOS tables in RAM; returns the address of the entry point.
pub fn install_smbios(cpus: u32, mem_bytes: u64) -> u64 {
    let uuid = *b"SharpnessVM\0\x40\0\x80\0";
    let tables = fwcore::smbios::tables(cpus.max(1), mem_bytes, uuid);
    let pages = (tables.len() as u64 + 32).div_ceil(PAGE);
    let base = memory::map().allocate(AllocKind::MaxAddress(0xFFFF_FFFF), T_RT_DATA, pages).expect("no memory for SMBIOS tables");
    let entry = fwcore::smbios::entry_point(base + 32, tables.len());
    unsafe {
        core::ptr::copy_nonoverlapping(entry.as_ptr(), base as *mut u8, entry.len());
        core::ptr::copy_nonoverlapping(tables.as_ptr(), (base + 32) as *mut u8, tables.len());
    }
    base
}
