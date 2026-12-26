//! Page-table maintenance: the stub identity-maps 0-4 GiB with 2 MiB pages (tables at
//! `boot::PML4`); here we make the MMIO part uncached and map the 64-bit PCI window on demand.
use crate::boot::{PD0, PDPT, PML4};
use crate::port::Global;

#[repr(C, align(4096))]
struct Table([u64; 512]);

const MAX_PD: usize = 16;
static PDPT64: Global<Table> = Global::new(Table([0; 512]));
static PDS: Global<[Table; MAX_PD]> = Global::new([const { Table([0; 512]) }; MAX_PD]);
static PD_USED: Global<[bool; MAX_PD]> = Global::new([false; MAX_PD]);

const P: u64 = 1;
const RW: u64 = 2;
const PWT: u64 = 8;
const PCD: u64 = 0x10;
const PS: u64 = 0x80;

pub fn init() {
    // 0xB000_0000 and up (ECAM, PCI window, IOAPIC/LAPIC, ROM) -> uncached.
    let pds = PD0 as *mut u64;
    for i in (0xB000_0000u64 >> 21)..2048 {
        unsafe {
            let e = pds.add(i as usize);
            e.write_volatile(e.read_volatile() | PCD | PWT);
        }
    }
    flush_tlb();
}

/// Lets the processor cache the video memory at `[base, base+len)`, whole 2 MiB pages below 4 GiB. It is RAM of the
/// host, so nothing gets lost, and drawing the screen takes a tiny part of the time.
pub fn cache_framebuffer(base: u64, len: u64) {
    if base + len > 1 << 32 {
        return;
    }
    let pds = PD0 as *mut u64;
    for i in base.div_ceil(1 << 21)..(base + len) >> 21 {
        unsafe {
            let e = pds.add(i as usize);
            e.write_volatile(e.read_volatile() & !(PCD | PWT));
        }
    }
    flush_tlb();
}

fn flush_tlb() {
    unsafe { core::arch::asm!("mov rax, cr3", "mov cr3, rax", out("rax") _) };
}

/// Identity-maps the RAM above 4 GiB (up to 512 GiB). Takes one page of low memory per GiB.
pub fn map_high_ram(ram: &[crate::memory::Range]) {
    use fwcore::memmap::{AllocKind, T_BS_DATA};
    let pdpt = PDPT as *mut u64;
    for r in ram.iter().filter(|r| r.start >= 1 << 32) {
        for gib in r.start >> 30..(r.start + r.len).div_ceil(1 << 30).min(512) {
            let pd = crate::memory::map().allocate(AllocKind::MaxAddress(0xFFFF_FFFF), T_BS_DATA, 1).expect("page tables");
            unsafe {
                for i in 0..512 {
                    (pd as *mut u64).add(i).write_volatile(gib << 30 | (i as u64) << 21 | P | RW | PS);
                }
                pdpt.add(gib as usize).write_volatile(pd | P | RW);
            }
        }
    }
    flush_tlb();
}

/// Identity-maps `[base, base+len)` (above 4 GiB) as uncached 2 MiB pages.
/// Only 1 GiB slots 0..MAX_PD of the window starting at the first call's 512 GiB slot are supported.
pub fn map_high_mmio(base: u64, len: u64) {
    assert!(base >= 1 << 32 && base % (1 << 21) == 0);
    let end = (base + len).div_ceil(1 << 21) << 21;
    let pml4 = PML4 as *mut u64;
    let pdpt = PDPT64.get();
    let pml4_idx = ((base >> 39) & 511) as usize;
    unsafe {
        let e = pml4.add(pml4_idx);
        if e.read_volatile() & P == 0 {
            e.write_volatile(pdpt as *const Table as u64 | P | RW);
        } else {
            assert_eq!(e.read_volatile() & !0xFFF, pdpt as *const Table as u64, "PML4 slot already used");
        }
    }
    let mut a = base;
    while a < end {
        let gi = ((a >> 30) & 511) as usize;
        if pdpt.0[gi] & P == 0 {
            let slot = PD_USED.get().iter().position(|u| !u).expect("out of 64-bit MMIO page directories");
            PD_USED.get()[slot] = true;
            pdpt.0[gi] = &PDS.get()[slot] as *const Table as u64 | P | RW;
        }
        let pd = (pdpt.0[gi] & !0xFFF) as *mut u64;
        let idx = ((a >> 21) & 511) as usize;
        unsafe { pd.add(idx).write_volatile((a & !0x1F_FFFF) | P | RW | PS | PCD | PWT) };
        a += 1 << 21;
    }
    flush_tlb();
}
