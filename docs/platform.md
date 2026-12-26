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
| `0x80_0000_0000 – …` | 64-bit PCI MMIO window (512 GiB, 64-bit BARs). On hosts with 39-bit physical addresses it starts at `0x40_0000_0000` |

The vCPU starts in the architectural reset state: real mode, `CS.base = 0xFFFF_0000`, `IP = 0xFFF0`
→ first instruction fetched at `0xFFFF_FFF0` (last 16 bytes of the ROM).

## I/O ports

| Port | Device |
|---|---|
| `0x3F8–0x3FF` | COM1, 16550A UART, ISA IRQ 4. Absent if the VM has its serial port off; the firmware then leaves it out of the ACPI tables. Firmware + Linux console |
| `0x60` / `0x64` | **i8042 PS/2 controller**: data at `0x60`, status/command at `0x64`. Keyboard on IRQ 1, mouse (aux port) on IRQ 12. See "Input" below |
| `0x70–0x71` | CMOS/RTC (MC146818). Index 0x00–0x09 time/date in BCD, 0x0B status B |
| `0x402` | Optional debug console (QEMU "debugcon" compatible); absent ports read as `0xFF` |
| `0x501` | Debug exit (QEMU `isa-debug-exit` compatible): writing value v stops the VM with exit code `(v << 1) | 1` |
| `0x510` (u16 write) / `0x511` (u8 read) | **fw_cfg**, QEMU-compatible legacy I/O interface (see below) |
| `0x600–0x67F` | ACPI PM block (ICH9 layout): `0x600` PM1a_EVT (4 bytes), `0x604` PM1a_CNT (2 bytes; SLP_EN with SLP_TYP=5 → power off), `0x608` PM timer (24-bit, 3.579545 MHz) |
| `0xCF8` / `0xCFC–0xCFF` | PCI config mechanism #1 |
| `0xCF9` | Reset control: write `0x06` or `0x0E` → reset VM |

The PIT (8254, ports `0x40–0x43` and `0x61`) is emulated for guests that calibrate their timers with it. There is
no PIC (8259): interrupts go through the IOAPIC/LAPIC.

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
| `opt/sharpnessvm/setup` | Optional. The settings of the VM for the firmware's setup utility, text (`fwcore::settings`), see "Setup utility" |
| `opt/sharpnessvm/setup-save` | With the one above. Takes the changed settings: selecting it empties it, writes to `0x511` append, and the first read hands the text to the VMM and returns a u32 LE length and an error text (empty = stored) |
| `opt/sharpnessvm/nvram` | Optional. The UEFI variables of the last time: records of attributes, data length and name length (u32 LE), GUID, name (UTF-16) and data |
| `opt/sharpnessvm/nvram-save` | With the one above. Takes one such record per change, with the protocol of `setup-save`; no data = deleted. Variables of the global and image security GUIDs stay out: the firmware makes them at every start |
| `opt/sharpnessvm/boot-timeout` | Optional. u32 milliseconds for the boot menu |
| `opt/sharpnessvm/resolution` | Present with the display. Two u32 (little-endian): width, height of the screen the VM is configured for (`--resolution`, `resolution` in `vm.toml`; default 1024x768). The firmware's GOP starts in it |

`opt/sharpnessvm/platform` (version 1):

```
u32 version = 1
u32 cpu_count
u64 ecam_base        = 0xB000_0000
u64 mmio32_base      = 0xC000_0000
u64 mmio32_size
u64 mmio64_base      = 0x80_0000_0000 (0x40_0000_0000 on 39-bit hosts)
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

| `00:xx.0` (after the virtio devices) | **Display**, Bochs/QEMU "std VGA" (dispi interface): vendor `0x1234`, device `0x1111`, revision 2, class `03/00/00`. Absent with `--no-display`. See "Display" below |
| `00:xx.0` (after the display) | **virtio-input tablet** (`1af4:1052`), absent with `--no-display`. See "Input" below |

### Guests without virtio drivers (Windows)

A VM with a SATA disk or a DVD drive (`--sata`, `--cdrom`; `bus = "sata"` / `"cdrom"` of a `[[disks]]` entry in `vm.toml`) gets
devices that Windows has drivers for in the box. All three use MSI(-X). See `docs/windows.md`.

| Instead of | Device |
|---|---|
| virtio-blk | **AHCI** (`8086:2922`, class 01/06/01, BAR5, `devices::ahci`): up to 6 disks (NCQ, TRIM frees space in the sparse image) and ATAPI DVD drives. Virtio disks can be there too |
| virtio-net | **Intel 82574L** (`8086:10d3`, `net::e1000e`) on the same user-mode NAT |
| virtio-input | **xHCI** (`1b36:000d`, class 0C/03/30, 64-bit BAR0, `devices::xhci`) with a USB HID tablet always plugged into port 1. Same host side, `PointerInput` |

The firmware enumerates bus 0, sizes and assigns BARs, enables memory decoding and bus mastering.
Linux re-uses the firmware's assignments. Interrupts for virtio: MSI-X; they do not drive INTx.

### Sound and interrupt lines

After the network card and the display comes an **Intel HD Audio** controller (`8086:2668`, class 04/03/00, 64-bit BAR0 of 16 KiB, crate
`crates/sound`; absent with `--no-sound` or `sound = false`): 4 output and 4 input streams (the inputs record silence) and one codec with a
stereo 16-bit output at 44.1/48 kHz. It plays on the PC's default device through WASAPI, or into a WAV file with `--sound-file`. The
stream position is computed from the clock each time somebody looks at it; a worker thread moves the data every 3 ms while a stream runs.

It uses MSI if the driver turns it on (Linux) and otherwise INTA#: Windows' `hdaudbus.inf` turns MSI off. INTA# of slot *n* is GSI
`16 + n % 8`, level-triggered (`_PRT` in the DSDT, `devices::pci::intx_gsi`). WHP reports the guest's EOI of level interrupts as an exit,
which clears the remote IRR in the IOAPIC model and delivers again while the line is still up.

## Display (PCI `1234:1111`)

Compatible with QEMU's `-vga std` / `bochs-display`, so the stock Linux `bochs` DRM driver binds to it.
There is no legacy VGA: no VGA ports (`0x3C0…`), no `0xA0000` window, no BIOS/option ROM.

| BAR | Type | Size | Use |
|---|---|---|---|
| BAR0 | 32-bit memory, prefetchable | 32 MiB | Linear framebuffer ("VRAM"). Backed by host memory mapped into the guest (`Vm::map_memory`), so pixel writes never exit. The VMM maps it when the BAR becomes decodable and unmaps it when the OS moves or disables the BAR (PCI `bar_moved`) |
| BAR2 | 32-bit memory | 4 KiB | MMIO registers, laid out like QEMU's `bochs-display` |

BAR2 layout: `0x000–0x07F` EDID 1.4 base block (see "Resolution"), `0x080–0x3FF` zero, `0x400–0x41F` VGA port window (writes ignored),
`0x500 + 2·n` dispi register `n` (16 bit), `0x600` QEMU extended register "size" (reads 8),
`0x604` byte order (reads `0x1E1E1E1E` = little endian).

Dispi registers: `0` ID (reads `0xB0C5`), `1` XRES, `2` YRES, `3` BPP, `4` ENABLE (bit 0 enable, bit 1 get-caps,
bit 6 LFB, bit 7 no-clear-memory), `5` BANK (ignored), `6` VIRT_WIDTH (stride = VIRT_WIDTH × bytes per pixel),
`7` VIRT_HEIGHT, `8` X_OFFSET, `9` Y_OFFSET (panning), `10` VIDEO_MEMORY_64K (reads 256).
Enabling a mode clears video memory unless "no-clear-memory" is set; modes that do not fit in the 32 MiB of video memory are refused.
The host only shows **32 bpp** modes (bytes in memory: B, G, R, unused = `DRM_FORMAT_XRGB8888`).

Host side (`devices::display`): the `Display` trait gives the GUI the current `Scanout` (mode: width, height, stride,
format; pointer into the framebuffer) and a *generation* counter that changes on every mode switch / enable / disable.
It is device-agnostic: a virtio-gpu scanout can implement it later.

### virtio-gpu (`--gpu`, `gpu = true` in `vm.toml`)

Replaces the display above with one function, `1af4:1050`, class `03/00/00` (like QEMU's `virtio-vga`): the same boot framebuffer and
dispi registers in BAR0 and BAR2, plus the virtio registers and MSI-X table in BAR4. The firmware's GOP drives it exactly like the plain
display. When Linux's `virtio-gpu` driver sets a scanout the picture comes from the GPU instead, until the driver resets the device.
Queues: 0 control, 1 cursor (hardware cursor, shown as the real Windows cursor). Features: `EDID`, `VIRGL` when the host has a usable
OpenGL, `INDIRECT_DESC`, `EVENT_IDX`. One scanout, no blob resources. See `docs/gpu.md`.

### Resolution

The VM has one configured screen size (default 1024x768, `--resolution WxH` / `resolution = "WxH"` in `vm.toml`, the "Resolución" field of
the GUI's *Nueva máquina virtual* dialog). Limits (`devices::edid::check_resolution`): 640x480 to 3840x2160, width a multiple of 8, and two
32-bit frames must fit in VRAM, i.e. up to 2560x1440 / 2560x1600 today. Both consumers learn it without any kernel command line change:
- **Firmware**: the VMM publishes it in fw_cfg (`opt/sharpnessvm/resolution`); the GOP programs that mode at boot (adding it to its mode list
  when it is not one of the eight built-in ones).
- **Linux**: the `bochs` DRM driver has no mode of its own: with no EDID it always prefers 1024x768, whatever the firmware set. The display
  therefore serves an EDID (`devices::edid`, BAR2 `0x000–0x07F`, the way QEMU's `bochs-display edid=on` does) whose preferred detailed timing
  is the configured size, plus 1280x720/1280x800/1280x1024/1600x900/1920x1080/1440x900/1680x1050/1600x1200 as standard timings and
  640x480/800x600/1024x768 as established timings. fbcon and desktop environments start in the preferred mode and can switch to the others
  (the guest writes the dispi registers again; the GUI follows, see `docs/gui.md`). Existing `boot.toml` command lines are untouched.

Firmware (`efi/gop.rs`): finds `1234:1111`, programs the configured resolution (**1024×768×32** by default) before the boot menu and installs
`EFI_GRAPHICS_OUTPUT_PROTOCOL` (`PixelBlueGreenRedReserved8BitPerColor`, framebuffer = BAR0, 8 modes: 1024×768,
800×600, 640×480, 1280×720, 1280×800, 1280×1024, 1600×900, 1920×1080; `QueryMode`, `SetMode`, `Blt`).
The Linux EFI stub copies it into `screen_info` (used by efifb/simpledrm where the kernel has them; Alpine's `virt`
kernel does not, it takes the screen over with the `bochs` module). The boot menu is drawn on the GOP framebuffer as well as on the serial console (see "Boot flow").

## Input (i8042 at `0x60` / `0x64`)

Keyboard (IRQ 1 = GSI 1) and mouse (IRQ 12 = GSI 12), both edge-triggered through the IOAPIC: the line is pulsed
for every byte that reaches the output buffer. Keyboard: scancode set 2 natively (sets 1 and 2 selectable with `F0`),
controller translation to set 1 enabled by default (command byte `0x47`, bit 6), commands `FF F6 F5 F4 F3 F2 F0 ED EE`.
Mouse: standard 3-byte packets after `F4`. Controller commands: `20 60 A7 A8 A9 AA AB AD AE C0 D0 D1 D2 D3 D4 E0`,
`FE` (pulse reset line) resets the VM. The host injects keys as set 1 codes (`Ps2Input::key`) and mouse motion
(`Ps2Input::mouse`).

### virtio-input tablet (PCI `1af4:1052`, virtio id 18)

An **absolute pointer** next to the PS/2 mouse, present whenever the display is (absent with `--no-display`). It is
what makes the host cursor and the guest pointer agree without capturing the mouse (like VirtualBox mouse integration).
Implementation: `crates/devices/src/virtio/input.rs`; class `09/80/00`; two queues (0 eventq, 1 statusq), `VIRTIO_F_VERSION_1` only.
- Config space (`select`/`subsel` at offsets 0/1, `size` at 2, union at 8): `ID_NAME` = "SharpnessVM Tablet", `ID_SERIAL` empty,
  `ID_DEVIDS` = bus `BUS_VIRTUAL`, vendor `0x1AF4`, `PROP_BITS` empty, `EV_BITS`: `EV_KEY` {`BTN_LEFT`,`BTN_RIGHT`,`BTN_MIDDLE`},
  `EV_REL` {`REL_WHEEL`}, `EV_ABS` {`ABS_X`,`ABS_Y`}; `ABS_INFO` for both axes: min 0, max 32767.
- eventq delivers 8-byte `virtio_input_event`s (type, code, value; groups end with `EV_SYN`). The statusq is drained and ignored.
- Host side: `PointerInput` (`abs(x, y)`, `buttons(mask)`, `wheel(delta)`, cloneable, any thread), obtained from
  `Machine::pointer_input()`. Events wait in a queue (max 1024) until the guest has eventq buffers; a pending motion is replaced
  by a newer one, button/wheel events are never dropped. Each call wakes the queue itself, the guest does not need to notify.
  A guest reset builds a new machine and therefore a new `PointerInput`; a driver reset clears the queue.
- Guest: Alpine's `virtio_input` module is loaded by mdev from the PCI modalias (no image change needed); the device shows up in
  `/proc/bus/input/devices` as `Name="SharpnessVM Tablet"` with `ABS=3 KEY=70000 REL=100`.
- Test hook: `sharpnessvm run --pointer-demo <secs>` (hidden) injects moves, a click and wheel notches every 500 ms after `<secs>`.

## ACPI

The **firmware** builds the ACPI tables (shared `no_std` crate `crates/acpi`) from fw_cfg data and
installs them as an EFI configuration table: RSDP (rev 2) → XSDT → FADT (+ DSDT), MADT
(one LAPIC entry per CPU, with a processor device `\_SB.Cxxx` in the DSDT, IOAPIC with GSI base 0, ISA IRQ0→GSI2 override), MCFG (ECAM). DSDT contains
`\_SB.PCI0` (`PNP0A08`/`PNP0A03`, `_CRS` with the windows above), and inside it, because its I/O window covers their ports, `COM1` (`PNP0501`),
`KBD` (`PNP0303`, I/O `0x60` and `0x64`, IRQ 1) and `MOU` (`PNP0F13`, IRQ 12); ISA IRQs map 1:1 to
GSIs (only IRQ 0 → GSI 2 is overridden). FADT `IAPC_BOOT_ARCH` = `0x0016`: 8042 present, no legacy VGA, no ASPM control.
FADT: hardware-reduced = no; PM1a_EVT/CNT and PM_TMR at the ports above; reset register = 0xCF9. Every register
address carries its access size: Windows stops with 0x5C (`HAL_INITIALIZATION_FAILED`) when it is 0.

## Boot flow

1. Reset vector stub (16-bit) → protected mode → long mode with identity-mapped page tables
   covering at least 0–4 GiB + the 64-bit MMIO window; jump into Rust.
2. Serial init, read fw_cfg, build memory map, set up allocator.
3. PCI enumeration + BAR assignment; find virtio-blk and AHCI drives.
4. For each disk, read the GPT, find the EFI System Partition (FAT12/16/32) and list what boots: the entries of the boot config, else
   `\EFI\Microsoft\Boot\bootmgfw.efi`, else `\EFI\BOOT\BOOTX64.EFI`. DVDs (El Torito, EFI image) come after the disks; "Press any key
   to boot from CD" is answered by the firmware.
5. Boot menu (timeout), on the serial console and, with a display, on the screen: the GOP mode is programmed first and the menu is
   drawn into the framebuffer with IBM Plex Sans (`fwcore/src/font.rs`). Keys come from COM1 and from the **PS/2 keyboard** (polled i8042, set 1): Up/Down,
   Home/End, digits (an unambiguous digit selects its entry, longer numbers for more than 9 entries), Enter boots, any key stops the
   countdown. Then load the selected `.efi` (Linux kernel EFI stub) through a minimal
   UEFI implementation (Boot Services, Runtime Services, LoadImage/StartImage, Simple File System,
   LoadFile2 initrd media for the initrd, Block I/O and Disk I/O, memory map, ExitBootServices, ACPI and SMBIOS 3 configuration tables).
   Runtime services survive `SetVirtualAddressMap`. UEFI variables live in RAM: a reset or power off forgets them.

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
cmdline = "console=tty0 console=ttyS0 modules=virtio_pci,virtio_blk"
```

If missing, the firmware falls back to `\EFI\BOOT\BOOTX64.EFI`.

## Setup utility and Secure Boot

F2 (or Del) at the logo opens the setup, F12 the boot menu. Without the `setup` file (CLI, benchmarks) there is no logo and no setup.
- The guest writes `setup-save`, so the host trusts nothing in it: `library::setup::save` only takes known options in their ranges, never paths, and keeps the rest of `vm.toml`.
- Every reset reads `vm.toml` again and builds a new machine. If it cannot be built, the engine goes back to the last settings that worked and the setup says why.
- An OS can ask for the setup with bit 0 of `OsIndications` ("restart into firmware settings"), and the app with `boot.enter_setup`.
- **Secure Boot** (`fwcore::secureboot`) checks the Authenticode signature (RSA, SHA-256) of what boots and of every image loaded later, against Microsoft's Windows
  certificates (2011 and 2023), those for third parties (optional) and the hashes the owner trusts. Microsoft's revocation list (`dbx.bin`) is built in, so it is as old as the firmware. The keys
  cannot be changed from the guest.
- **Nested virtualization** is `WHvPartitionPropertyCodeNestedVirtualization`; the option shows "not available" where Windows refuses it.
- There is no TPM, and nothing about fans, voltages or CPU speed: a VM has none of them, and WHP has no CPU limit here.
