# SharpnessVM firmware

`#![no_std]` UEFI-like firmware for the SharpnessVM machine (`docs/platform.md`). It starts at the
x86 reset vector, switches to long mode, finds a virtio-blk disk, reads the ESP and boots a Linux
kernel through its EFI stub.

This directory is its **own cargo workspace** (the root workspace excludes it).

| Crate | What |
|---|---|
| `fw/` | The firmware binary (`x86_64-unknown-none`): boot stub, console, fw_cfg, PCI, virtio-blk, menu, mini UEFI |
| `fwcore/` | Pure logic, unit-tested on the host: memory map/allocator, GPT, FAT32, `boot.toml` parser, PE loader, CRC32, platform struct, test-disk builder |
| `../acpi` | ACPI table builders (shared, member of the root workspace) |
| `xtask/` | Host tool: builds the ROM, makes test disks |
| `harness/` | Tiny WHP runner + virtio-blk model used before the real VMM existed (optional) |

## Build

From `crates/firmware`:

```powershell
cargo xtask            # release build -> target/sharpnessvm-fw.bin  (2 MiB flat ROM)
cargo xtask --debug    # debug build instead
```

`cargo build --release` alone (default target `x86_64-unknown-none`) only produces the ELF
`target/x86_64-unknown-none/release/sharpnessvm-fw`; `cargo xtask` runs it and then converts the ELF
to the flat ROM image (load addresses to ROM offsets, padding `0xFF`). The ROM is 2 MiB and the
VMM maps it at `0xFFE00000`; the last 16 bytes are the reset vector (`jmp` to the boot stub).

## Run

With the real VMM (repo root):

```powershell
cargo build --release
.\target\release\sharpnessvm.exe run --firmware crates\firmware\target\sharpnessvm-fw.bin `
    --mem 512M --cpus 4 --disk vms\alpine.img --boot-timeout 3000
```

With QEMU (if installed):

```powershell
qemu-system-x86_64 -machine q35 -m 1G -bios target/sharpnessvm-fw.bin -serial stdio -display none `
  -device isa-debug-exit,iobase=0x501 -debugcon file:debug.log `
  -drive file=disk.img,if=none,id=d0,format=raw -device virtio-blk-pci,drive=d0,disable-legacy=on
```

(The QEMU path was not tested: QEMU was not installed on the development machine.)

## Tests

```powershell
cargo host-test          # fwcore unit tests (runs on the host)
cargo test -p acpi       # from the repo root
```

Test disks: `cargo xtask mkdisk out.img 48 host_file=/esp/path ...` builds a GPT disk with a FAT32 ESP.

Minimal runner without the VMM: `cd harness; cargo build --release`, then
`harness\target\x86_64-pc-windows-msvc\release\fw-harness.exe target\sharpnessvm-fw.bin 256 disk.img`.

## Guest memory used by the firmware

| Range | Use |
|---|---|
| `0x0000_0000-0x0000_FFFF` | reserved (real-mode leftovers) |
| `0x0001_0000-0x0001_5FFF` | page tables built by the boot stub (identity map 0-4 GiB, 2 MiB pages) |
| `0x0002_0000-0x0007_FFFF` | boot stack (top `0x80000`) |
| `0x000A_0000-0x000F_FFFF` | reserved (legacy area) |
| `0x0010_0000-0x002F_FFFF` | firmware image copied from the ROM: `.text/.rodata/.data/.bss` (EFI runtime code region) |
| `0x0100_0000-0x02FF_FFFF` | firmware heap (32 MiB) |
| top of low RAM | ACPI tables (EfiACPIReclaimMemory) |

The ROM is read-only, so the boot stub copies the payload to RAM at `0x100000`, zeroes `.bss`, sets
up the stack and calls `fw_main`. The firmware needs at least ~64 MiB of RAM.

## Boot flow

1. `boot.rs`: 16-bit reset stub -> protected mode -> long mode -> `fw_main`.
2. Serial (COM1) + debugcon (0x402) console, GDT/IDT (exceptions are printed), fw_cfg RAM discovery.
3. PCI bus 0 enumeration, BAR assignment (32-bit window `0xC0000000+`, 64-bit window `0x80_0000_0000+`),
   modern virtio-pci, virtio-blk (polling). The display (`1234:1111`) is programmed to the VM's resolution (fw_cfg `opt/sharpnessvm/resolution`, default 1024x768x32) before the menu; the GOP protocol is published once the EFI tables exist.
4. GPT -> ESP (FAT32, long names) -> `\sharpnessvm\boot.toml` -> boot menu on serial **and on the GOP screen** (IBM Plex Sans, rasterized by `tools/menu_font.py`, drawn into the
   framebuffer, `fw/src/ui.rs`, `fwcore::setup`). Keys: COM1 (VT100 arrows, digits, Enter) and the polled **PS/2 keyboard** (`fw/src/ps2.rs`, set 1 decoded by
   `fwcore::menukeys`): Up/Down, Home/End, digit shortcuts, Enter; any key stops the countdown. Without a `boot.toml`: `\EFI\BOOT\BOOTX64.EFI`.
   `opt/sharpnessvm/boot-timeout` (fw_cfg, u32 ms) overrides `timeout_ms`.
5. ACPI tables (`crates/acpi`) installed as the ACPI 2.0 configuration table.
6. Mini UEFI (`fw/src/efi`): System Table, Boot Services, Runtime Services, Simple Text In/Out,
   LoadedImage, device paths, Simple File System on the ESP, PE32+ loader with relocations,
   initrd as a LoadFile2 handle (`LINUX_EFI_INITRD_MEDIA_GUID`), cmdline in `LoadOptions` (UCS-2).

Unimplemented services print `[efi] UNIMPLEMENTED: <name>` and return `EFI_UNSUPPORTED`. Add
`sharpnessvm.efi_trace` to an entry's `cmdline` to log every service call (the Linux kernel ignores unknown
parameters).

### EFI runtime services

The firmware image is advertised as `EfiRuntimeServicesCode` (`ENABLE_RUNTIME_REGIONS` in `main.rs`).
This is required: the Linux kernel calls `SetVirtualAddressMap` even when no runtime regions exist, and
crashes if the function is not mapped. `GetTime` reads the CMOS RTC, `ResetSystem` uses `0xCF9` / ACPI PM1a,
variables return `EFI_NOT_FOUND`.

## Known limits

- One vCPU runs the firmware; APs are started by the OS through the ACPI MADT.
- Interrupts are never enabled in the firmware (everything polls). virtio uses polling, no MSI-X.
- virtio-blk only (no virtio-net/gpu/console), reads only; the ESP file system is read-only.
- Variables live in RAM: a reset or power off forgets them. No TPM/RNG protocols. Graphics: GOP on the Bochs/std-VGA display only (`efi/gop.rs`: the configured resolution, 1024x768 by default, 8 built-in modes plus the configured one, `Blt`); the EFI text console is serial only, the boot menu is on both.
