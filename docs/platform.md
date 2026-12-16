# SharpnessVM machine spec ("sharpnessvm-q1")

Contract between the VMM (`crates/vmm`, `crates/devices`) and the firmware (`crates/firmware`).
The I/O layout deliberately mirrors QEMU's `q35` machine so the firmware can also be
developed and tested on `qemu-system-x86_64 -machine q35 -bios sharpnessvm-fw.bin`.
Anything that differs from q35 must be discoverable at runtime (fw_cfg), never hardcoded.

## Guest physical memory map

| Range | Use |
|---|---|
| `0x0000_0000 – min(RAM, 0xB000_0000)` | RAM (low). Firmware reports `0xA_0000–0xF_FFFF` as reserved in its memory map |
| `0xB000_0000 – 0xBFFF_FFFF` | PCIe ECAM (256 buses × 1 MiB). Only bus 0 populated |
| `0xC000_0000 – 0xFEBF_FFFF` | 32-bit PCI MMIO window (firmware assigns BARs here) |
| `0xFEC0_0000` | IOAPIC (24 pins) |
| `0xFED0_0000` | (reserved, future HPET) |
| `0xFEE0_0000` | Local APIC (emulated by WHP, xAPIC mode) |
| `0xFF00_0000 – 0xFFFF_FFFF` | Firmware ROM window. A ROM of size S is mapped read-only+exec at `0x1_0000_0000 - S` |
| `0x1_0000_0000 – …` | RAM above 4 GiB (if RAM > 0xB000_0000) |
| `0x80_0000_0000 – …` | 64-bit PCI MMIO window (512 GiB, 64-bit BARs) |

The vCPU starts in the architectural reset state: real mode, `CS.base = 0xFFFF_0000`, `IP = 0xFFF0`
→ first instruction fetched at `0xFFFF_FFF0` (last 16 bytes of the ROM).

## I/O ports

| Port | Device |
|---|---|
| `0x3F8–0x3FF` | COM1, 16550A UART, ISA IRQ 4. Firmware + Linux console |
| `0x70–0x71` | CMOS/RTC (MC146818). Index 0x00–0x09 time/date in BCD, 0x0B status B |
| `0x402` | Debug console (QEMU "debugcon" compatible): every byte written goes to the host log |
| `0x501` | Debug exit (QEMU `isa-debug-exit` compatible): writing value v stops the VM with exit code `(v << 1) | 1` |
| `0x510` (u16 write) / `0x511` (u8 read) | **fw_cfg**, QEMU-compatible legacy I/O interface (see below) |
| `0x600–0x67F` | ACPI PM block (ICH9 layout): `0x600` PM1a_EVT (4 bytes), `0x604` PM1a_CNT (2 bytes; SLP_EN with SLP_TYP=5 → power off), `0x608` PM timer (24-bit, 3.579545 MHz) |
| `0xCF8` / `0xCFC–0xCFF` | PCI config mechanism #1 |
| `0xCF9` | Reset control: write `0x06` or `0x0E` → reset VM |

No PIC (8259) and no PIT (8254) are emulated: interrupts go through the IOAPIC/LAPIC, and timing
uses the TSC, the LAPIC timer and the PM timer. (May be added later if Linux insists.)

## fw_cfg (QEMU-compatible subset)

Write a 16-bit selector to `0x510`, then read bytes sequentially from `0x511`
(selecting resets the offset to 0). Little-endian unless noted.

| Selector | Item |
|---|---|
| `0x0000` | Signature: ASCII `"QEMU"` (kept for compatibility) |
| `0x0001` | Interface ID, u32 = 1 (no DMA interface yet) |
| `0x0005` | Number of boot CPUs, u16 |
| `0x0019` | File directory: u32 **big-endian** count, then entries `{ u32 BE size, u16 BE select, u16 reserved, char name[56] }` |

Files (found through the directory):

| Name | Content |
|---|---|
| `etc/e820` | Array of `{ u64 addr, u64 len, u32 type }` (type 1 = RAM, 2 = reserved). RAM regions only (QEMU-compatible) |
| `opt/sharpnessvm/platform` | Present only on SharpnessVM. Packed struct, see below. Absent on QEMU → firmware uses the q35 defaults in this document |
| `opt/sharpnessvm/boot-timeout` | Optional. u32 milliseconds for the boot menu |

`opt/sharpnessvm/platform` (version 1):

```
u32 version = 1
u32 cpu_count
u64 ecam_base        = 0xB000_0000
u64 mmio32_base      = 0xC000_0000
u64 mmio32_size
u64 mmio64_base      = 0x80_0000_0000
u64 mmio64_size
u64 ioapic_base      = 0xFEC0_0000
u64 lapic_base       = 0xFEE0_0000
u16 pm_base          = 0x600
```

## PCI (bus 0)

| BDF | Device |
|---|---|
| `00:00.0` | Host bridge (vendor `0x1B36` Red Hat, device `0x0008`), class 06/00 |
| `00:01.0 …` | virtio devices, **modern only** (virtio 1.x): vendor `0x1AF4`, device `0x1040 + virtio_id` (blk = `0x1042`, net = `0x1041`). Virtio PCI capabilities (common/notify/isr/device cfg) in a **64-bit memory BAR (BAR4)**. MSI-X table in the same BAR |

The firmware enumerates bus 0, sizes and assigns BARs, enables memory decoding and bus mastering.
Linux re-uses the firmware's assignments. Interrupts for virtio: MSI-X (preferred); INTx not wired.

## ACPI

The **firmware** builds the ACPI tables (shared `no_std` crate `crates/acpi`) from fw_cfg data and
installs them as an EFI configuration table: RSDP (rev 2) → XSDT → FADT (+ DSDT), MADT
(one LAPIC entry per CPU, IOAPIC with GSI base 0, ISA IRQ0→GSI2 override), MCFG (ECAM). DSDT contains
`\_SB.PCI0` (`PNP0A08`/`PNP0A03`, `_CRS` with the windows above) and `\_SB.COM1` (`PNP0501`).
FADT: hardware-reduced = no; PM1a_EVT/CNT and PM_TMR at the ports above; reset register = 0xCF9.

## Boot flow

1. Reset vector stub (16-bit) → protected mode → long mode with identity-mapped page tables
   covering at least 0–4 GiB + the 64-bit MMIO window; jump into Rust.
2. Serial init, read fw_cfg, build memory map, set up allocator.
3. PCI enumeration + BAR assignment; find virtio-blk devices.
4. Read GPT, find the EFI System Partition (FAT32), read the boot config.
5. Text boot menu (timeout), then load the selected `.efi` (Linux kernel EFI stub) through a minimal
   UEFI implementation (Boot Services, Runtime Services, LoadImage/StartImage, Simple File System,
   LoadFile2 initrd media for the initrd, memory map, ExitBootServices, ACPI configuration table).

## Boot configuration on the ESP

`\sharpnessvm\boot.toml` (simple key = value subset, parsed by the firmware):

```toml
timeout_ms = 3000
default = "alpine"

[[entry]]
name = "alpine"
title = "Alpine Linux (virt)"
kernel = "\\alpine\\vmlinuz-virt"
initrd = "\\alpine\\initramfs-virt"
cmdline = "console=ttyS0 modules=virtio_pci,virtio_blk"
```

If missing, the firmware falls back to `\EFI\BOOT\BOOTX64.EFI`.
