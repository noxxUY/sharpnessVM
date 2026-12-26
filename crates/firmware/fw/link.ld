/*
 * SharpnessVM firmware layout.
 *
 * The ROM (2 MiB) is mapped read-only at 0xFFE00000..0xFFFFFFFF.
 *   ROM start : payload image (.text/.rodata/.data, load address in ROM)
 *   ROM end   : boot stub (.boot, 1 KiB) + reset vector (.reset, last 16 bytes)
 * The boot stub copies the payload to RAM (VMA 0x00100000), zeroes .bss and jumps to Rust,
 * so every address used by Rust code is below 2 GiB and the default code model works.
 */
ENTRY(_reset16)

MEMORY
{
    ROM (rx)  : ORIGIN = 0xFFE00000, LENGTH = 0x200000
    RAM (rwx) : ORIGIN = 0x00100000, LENGTH = 0x00200000
}

SECTIONS
{
    .text : ALIGN(4096) {
        __payload_vma = .;
        *(.text .text.*)
    } > RAM AT> ROM

    .rodata : ALIGN(64) {
        *(.rodata .rodata.*)
        . = ALIGN(8);
        __got_start = .;
        *(.got .got.*)
        __got_end = .;
    } > RAM AT> ROM

    /* From here on the operating system may write: it maps the pages before as read-only code. */
    .data : ALIGN(4096) {
        __fw_data_start = .;
        *(.data .data.*)
        . = ALIGN(4);
        __payload_end = .;
    } > RAM AT> ROM

    .bss (NOLOAD) : ALIGN(64) {
        __bss_start = .;
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(64);
        __bss_end = .;
    } > RAM

    __payload_lma  = LOADADDR(.text);
    __payload_size = __payload_end - __payload_vma;
    __bss_size     = __bss_end - __bss_start;
    __fw_ram_end   = __bss_end;

    .boot (ORIGIN(ROM) + LENGTH(ROM) - 0x400) : {
        KEEP(*(.boot))
    } > ROM

    .reset (ORIGIN(ROM) + LENGTH(ROM) - 16) : {
        KEEP(*(.reset))
    } > ROM

    /DISCARD/ : { *(.eh_frame*) *(.comment) *(.note*) }
}

ASSERT(LOADADDR(.data) + SIZEOF(.data) <= ORIGIN(ROM) + LENGTH(ROM) - 0x400, "payload overlaps the boot stub")
ASSERT(__bss_end <= ORIGIN(RAM) + LENGTH(RAM), "firmware RAM image too large")
ASSERT(SIZEOF(.boot) <= 0x3F0, "boot stub too large")
