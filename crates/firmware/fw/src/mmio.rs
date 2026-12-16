//! MMIO accessors. Each access is a single `mov` through a fixed register (rdi = address) so
//! any VMM instruction decoder (including minimal ones) can emulate it.
use core::arch::asm;

pub unsafe fn read8(a: u64) -> u8 {
    let v: u8;
    unsafe { asm!("mov al, [rdi]", in("rdi") a, out("al") v, options(nostack, preserves_flags)) };
    v
}
pub unsafe fn read16(a: u64) -> u16 {
    let v: u16;
    unsafe { asm!("mov ax, [rdi]", in("rdi") a, out("ax") v, options(nostack, preserves_flags)) };
    v
}
pub unsafe fn read32(a: u64) -> u32 {
    let v: u32;
    unsafe { asm!("mov eax, [rdi]", in("rdi") a, out("eax") v, options(nostack, preserves_flags)) };
    v
}
pub unsafe fn write8(a: u64, v: u8) {
    unsafe { asm!("mov [rdi], al", in("rdi") a, in("al") v, options(nostack, preserves_flags)) };
}
pub unsafe fn write16(a: u64, v: u16) {
    unsafe { asm!("mov [rdi], ax", in("rdi") a, in("ax") v, options(nostack, preserves_flags)) };
}
pub unsafe fn write32(a: u64, v: u32) {
    unsafe { asm!("mov [rdi], eax", in("rdi") a, in("eax") v, options(nostack, preserves_flags)) };
}
pub unsafe fn write64(a: u64, v: u64) {
    // Two 32-bit accesses: devices only guarantee 32-bit atomicity for 64-bit registers.
    unsafe {
        write32(a, v as u32);
        write32(a + 4, (v >> 32) as u32);
    }
}
