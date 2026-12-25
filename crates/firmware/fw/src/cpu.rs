//! GDT/IDT in RAM and a fatal exception reporter.
use crate::port::Global;
use core::arch::{asm, global_asm};

#[repr(C)]
pub struct Frame {
    pub r15: u64, pub r14: u64, pub r13: u64, pub r12: u64, pub r11: u64, pub r10: u64,
    pub r9: u64, pub r8: u64, pub rbp: u64, pub rdi: u64, pub rsi: u64, pub rdx: u64,
    pub rcx: u64, pub rbx: u64, pub rax: u64,
    pub vector: u64, pub err: u64,
    pub rip: u64, pub cs: u64, pub rflags: u64, pub rsp: u64, pub ss: u64,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct IdtEntry { lo: u16, sel: u16, ist: u8, attr: u8, mid: u16, hi: u32, zero: u32 }

#[repr(C, packed)]
struct DescPtr { limit: u16, base: u64 }

pub const CS64: u16 = 0x18;
pub const DS: u16 = 0x10;

static GDT: Global<[u64; 4]> = Global::new([
    0,
    0x00CF_9B00_0000_FFFF, // 0x08 code32
    0x00CF_9300_0000_FFFF, // 0x10 data
    0x00AF_9B00_0000_FFFF, // 0x18 code64
]);
static IDT: Global<[IdtEntry; 256]> =
    Global::new([IdtEntry { lo: 0, sel: 0, ist: 0, attr: 0, mid: 0, hi: 0, zero: 0 }; 256]);

unsafe extern "C" {
    static exc_table: [u64; 32];
}

pub fn init() {
    // UEFI applications may use SSE (the firmware itself does not).
    unsafe {
        asm!(
            "mov rax, cr0", "and rax, -5", "or rax, 2", "mov cr0, rax", // EM off, MP on
            "mov rax, cr4", "or rax, 0x600", "mov cr4, rax",            // OSFXSR, OSXMMEXCPT
            "fninit", "push 0x1F80", "ldmxcsr [rsp]", "pop rax",
            out("rax") _,
        );
    }
    let gdt = GDT.get();
    let gp = DescPtr { limit: 31, base: gdt.as_ptr() as u64 };
    unsafe {
        asm!(
            "lgdt [{gp}]",
            "push {cs}",
            "lea {tmp}, [rip + 2f]",
            "push {tmp}",
            "retfq",
            "2:",
            "mov ds, {ds:x}", "mov es, {ds:x}", "mov ss, {ds:x}",
            gp = in(reg) &gp, cs = const CS64 as u64, ds = in(reg) DS as u64, tmp = out(reg) _,
        );
    }
    let idt = IDT.get();
    for (i, h) in unsafe { exc_table }.iter().enumerate() {
        idt[i] = IdtEntry {
            lo: *h as u16, sel: CS64, ist: 0, attr: 0x8E,
            mid: (*h >> 16) as u16, hi: (*h >> 32) as u32, zero: 0,
        };
    }
    let ip = DescPtr { limit: 256 * 16 - 1, base: idt.as_ptr() as u64 };
    unsafe { asm!("lidt [{0}]", in(reg) &ip) };
}

#[unsafe(no_mangle)]
extern "C" fn exception_handler(f: &Frame) -> ! {
    let cr2: u64;
    unsafe { asm!("mov {}, cr2", out(reg) cr2) };
    crate::println!("\n*** CPU EXCEPTION vector={} err={:#x} ***", f.vector, f.err);
    crate::println!("rip={:#018x} cs={:#x} rflags={:#x} rsp={:#018x} cr2={:#x}", f.rip, f.cs, f.rflags, f.rsp, cr2);
    crate::println!("rax={:#018x} rbx={:#018x} rcx={:#018x} rdx={:#018x}", f.rax, f.rbx, f.rcx, f.rdx);
    crate::println!("rsi={:#018x} rdi={:#018x} rbp={:#018x} r8 ={:#018x}", f.rsi, f.rdi, f.rbp, f.r8);
    crate::port::outb(0x501, 0x7f);
    crate::port::halt_forever()
}

global_asm!(r#"
    .text
    .macro EXC n, err
exc_\n:
    .if \err == 0
    push 0
    .endif
    push \n
    jmp exc_common
    .endm
    EXC 0, 0
    EXC 1, 0
    EXC 2, 0
    EXC 3, 0
    EXC 4, 0
    EXC 5, 0
    EXC 6, 0
    EXC 7, 0
    EXC 8, 1
    EXC 9, 0
    EXC 10, 1
    EXC 11, 1
    EXC 12, 1
    EXC 13, 1
    EXC 14, 1
    EXC 15, 0
    EXC 16, 0
    EXC 17, 1
    EXC 18, 0
    EXC 19, 0
    EXC 20, 0
    EXC 21, 1
    EXC 22, 0
    EXC 23, 0
    EXC 24, 0
    EXC 25, 0
    EXC 26, 0
    EXC 27, 0
    EXC 28, 0
    EXC 29, 1
    EXC 30, 1
    EXC 31, 0
exc_common:
    push rax
    push rbx
    push rcx
    push rdx
    push rsi
    push rdi
    push rbp
    push r8
    push r9
    push r10
    push r11
    push r12
    push r13
    push r14
    push r15
    mov rdi, rsp
    cld
    call exception_handler
    .section .rodata
    .balign 8
    .global exc_table
exc_table:
    .quad exc_0
    .quad exc_1
    .quad exc_2
    .quad exc_3
    .quad exc_4
    .quad exc_5
    .quad exc_6
    .quad exc_7
    .quad exc_8
    .quad exc_9
    .quad exc_10
    .quad exc_11
    .quad exc_12
    .quad exc_13
    .quad exc_14
    .quad exc_15
    .quad exc_16
    .quad exc_17
    .quad exc_18
    .quad exc_19
    .quad exc_20
    .quad exc_21
    .quad exc_22
    .quad exc_23
    .quad exc_24
    .quad exc_25
    .quad exc_26
    .quad exc_27
    .quad exc_28
    .quad exc_29
    .quad exc_30
    .quad exc_31
"#);
