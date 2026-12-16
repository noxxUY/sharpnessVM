//! Reset-vector stub: 16-bit real mode -> 32-bit protected mode -> 64-bit long mode.
//!
//! Everything here lives in the `.boot` section at the end of the ROM (read-only).
//! RAM layout used by the stub (also documented in README.md):
//!
//! | Range                   | Use                                   |
//! |-------------------------|---------------------------------------|
//! | `0x0001_0000-0x0001_5FFF` | PML4, PDPT, 4 x PD (identity 0-4 GiB, 2 MiB pages) |
//! | `0x0002_0000-0x0007_FFFF` | boot stack (top = `0x80000`)          |
//! | `0x0010_0000-0x002F_FFFF` | firmware image (.text/.rodata/.data/.bss) |

pub const PML4: u32 = 0x1_0000;
pub const PDPT: u32 = 0x1_1000;
pub const PD0: u32 = 0x1_2000;
pub const STACK_TOP: u32 = 0x8_0000;
pub const STACK_BOTTOM: u32 = 0x2_0000;

core::arch::global_asm!(r#"
    .section .boot, "ax", @progbits
    .code16
    .global _reset16
_reset16:
    cli
    cld
    // lgdt cs:[gdt_ptr] with a 32-bit operand size (0x66) so the full 32-bit base is loaded.
    // CS base is 0xFFFF0000 at reset, so the offset is the low 16 bits.
    .byte 0x66, 0x2e, 0x0f, 0x01, 0x16
    .word gdt_ptr - 0xFFFF0000
    mov eax, cr0
    or eax, 1
    mov cr0, eax
    // jmp 0x08:pm32 (32-bit far jump from 16-bit code)
    .byte 0x66, 0xea
    .long pm32
    .word 0x08

    .code32
pm32:
    mov ax, 0x10
    mov ds, ax
    mov es, ax
    mov ss, ax
    mov fs, ax
    mov gs, ax
    mov esp, {stack_top}

    // Copy the payload (ROM) to its RAM link address.
    mov esi, offset __payload_lma
    mov edi, offset __payload_vma
    mov ecx, offset __payload_size
    add ecx, 3
    shr ecx, 2
    rep movsd
    // Zero .bss.
    mov edi, offset __bss_start
    mov ecx, offset __bss_size
    shr ecx, 2
    xor eax, eax
    rep stosd

    // Page tables: PML4[0] -> PDPT, PDPT[0..4] -> PD0..PD3, PDs map 2 MiB pages (P|RW|PS).
    mov edi, {pml4}
    xor eax, eax
    mov ecx, 0x6000 / 4
    rep stosd
    mov dword ptr [{pml4}], {pdpt} + 3
    mov dword ptr [{pdpt} + 0],  {pd0} + 0x0000 + 3
    mov dword ptr [{pdpt} + 8],  {pd0} + 0x1000 + 3
    mov dword ptr [{pdpt} + 16], {pd0} + 0x2000 + 3
    mov dword ptr [{pdpt} + 24], {pd0} + 0x3000 + 3
    mov edi, {pd0}
    mov eax, 0x83
    mov ecx, 2048
2:
    mov [edi], eax
    add edi, 8
    add eax, 0x200000
    dec ecx
    jnz 2b

    mov eax, cr4
    or eax, 0x20            // PAE
    mov cr4, eax
    mov eax, {pml4}
    mov cr3, eax
    mov ecx, 0xC0000080     // EFER
    rdmsr
    or eax, 0x100           // LME
    wrmsr
    mov eax, cr0
    or eax, 0x80000000      // PG
    mov cr0, eax
    // jmp 0x18:lm64
    .byte 0xea
    .long lm64
    .word 0x18

    .code64
lm64:
    mov ax, 0x10
    mov ds, ax
    mov es, ax
    mov ss, ax
    xor eax, eax
    mov fs, ax
    mov gs, ax
    mov esp, {stack_top}
    xor ebp, ebp
    mov eax, offset fw_main
    call rax
3:
    hlt
    jmp 3b

    // Access bytes have the "accessed" bit set: the ROM is read-only, the CPU must not write it.
    .balign 16
gdt:
    .quad 0
    .quad 0x00CF9B000000FFFF    // 0x08 code32
    .quad 0x00CF93000000FFFF    // 0x10 data
    .quad 0x00AF9B000000FFFF    // 0x18 code64
gdt_end:
gdt_ptr:
    .word gdt_end - gdt - 1
    .long gdt

    .section .reset, "ax", @progbits
    .code16
    jmp _reset16

    // Leave the assembler in 64-bit mode for the global_asm blocks of other modules.
    .code64
    .text
"#,
    stack_top = const STACK_TOP,
    pml4 = const PML4,
    pdpt = const PDPT,
    pd0 = const PD0,
);
