//! Builds the ACPI tables from the platform description and places them in guest RAM.
use crate::memory;
use crate::port::rdtsc;
use alloc::string::String;
use core::arch::x86_64::{__cpuid, __cpuid_count};
use fwcore::identity::{Identity, padded};
use fwcore::memmap::*;
use fwcore::platform::Platform;
use fwcore::smbios_pc::Processor;

/// Returns the physical address of the RSDP.
pub fn install(plat: &Platform, identity: Option<&Identity>) -> u64 {
    let maker = identity.map(|id| acpi::Maker { oem: padded(&id.acpi_oem), table: padded(&id.acpi_table), creator: padded(&id.acpi_creator) });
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
        maker: maker.unwrap_or_default(),
        sensors: identity.is_some(),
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
pub fn install_smbios(cpus: u32, mem_bytes: u64, identity: Option<&Identity>) -> u64 {
    let uuid = *b"SharpnessVM\0\x40\0\x80\0";
    let tables = match identity {
        Some(id) => fwcore::smbios_pc::tables(cpus.max(1), mem_bytes, id, &processor(cpus.max(1))),
        None => fwcore::smbios::tables(cpus.max(1), mem_bytes, uuid),
    };
    let pages = (tables.len() as u64 + 32).div_ceil(PAGE);
    let base = memory::map().allocate(AllocKind::MaxAddress(0xFFFF_FFFF), T_RT_DATA, pages).expect("no memory for SMBIOS tables");
    let entry = fwcore::smbios::entry_point(base + 32, tables.len());
    unsafe {
        core::ptr::copy_nonoverlapping(entry.as_ptr(), base as *mut u8, entry.len());
        core::ptr::copy_nonoverlapping(tables.as_ptr(), (base + 32) as *mut u8, tables.len());
    }
    base
}

/// The processor as CPUID describes it.
fn processor(cores: u32) -> Processor {
    let (name, amd) = crate::ui::cpu_name();
    let id = __cpuid(1);
    let family = (id.eax >> 8 & 0xF) + (id.eax >> 20 & 0xFF);
    let model = (id.eax >> 4 & 0xF) | (id.eax >> 12 & 0xF0);
    let caches = if amd {
        let (l1, l23) = (__cpuid(0x8000_0005), __cpuid(0x8000_0006));
        [((l1.ecx >> 24) + (l1.edx >> 24)) * cores, (l23.ecx >> 16) * cores, (l23.edx >> 18) * 512]
    } else {
        let mut sizes = [0; 3];
        for c in (0..8).map(|i| __cpuid_count(4, i)).take_while(|c| c.eax & 0x1F != 0) {
            let (level, ways, parts, line) = (c.eax >> 5 & 7, (c.ebx >> 22) + 1, (c.ebx >> 12 & 0x3FF) + 1, (c.ebx & 0xFFF) + 1);
            if let Some(size) = sizes.get_mut(level.wrapping_sub(1) as usize) {
                *size += ways * parts * line * (c.ecx + 1) / 1024 * if level < 3 { cores } else { 1 };
            }
        }
        sizes
    };
    // The clock of the TSC, which is the nominal one, to the nearest 100 MHz.
    let (from, ticks) = (crate::time::now_us(), rdtsc());
    crate::time::stall_us(20_000);
    let mhz = (rdtsc() - ticks) / (crate::time::now_us() - from).max(1);
    Processor {
        maker: if amd { "Advanced Micro Devices, Inc." } else { "Intel(R) Corporation" }.into(),
        name: if name.is_empty() { String::from("Unknown") } else { name },
        id: [id.eax, id.edx],
        mhz: ((mhz + 50) / 100 * 100) as u16,
        caches,
        ddr5: amd && (family == 0x19 && model >= 0x60 || family > 0x19),
    }
}
