# macOS guests (experimental)

`sharpnessvm run --mac` builds the machine that Intel macOS expects. State on 2026-12-26: the recovery system of
macOS Sonoma 14.6 starts to its window, with screen, mouse, keyboard, disks and internet, and its installer reaches
the licence agreement. **An installation has not been completed yet.**

## Installing

New machine, macOS, Create. The app (`disk::macos`) then

- downloads [OpenCore](https://github.com/acidanthera/OpenCorePkg), [Lilu](https://github.com/acidanthera/Lilu) and
  [VirtualSMC](https://github.com/acidanthera/VirtualSMC) from their releases, checks their hashes, and makes the disk that
  starts macOS, with one configuration for every PC and a random UUID for each VM;
- downloads the recovery system of macOS Sonoma from the server Macs get it from. That transfer is not encrypted, so the
  signature of Apple is checked, and then every piece;
- makes the empty disk and sets up the machine.

In the VM: Disk Utility, View, Show All Devices, erase the empty disk as APFS with a GUID partition map; close it, choose
Reinstall macOS and accept Apple's licence. It downloads some 13 GB more. The recovery disk can be removed afterwards.

SharpnessVM contains nothing from Apple. Apple's licence allows macOS only on Apple computers; whether you may run it is
your decision. macOS 26 is the last version for Intel processors, and so the last one that can run here.

From the command line, with the disks of such a VM:

```
sharpnessvm run --mac --nvram nvram.bin --mem 4G --cpus 4 --sata opencore.img --sata disk0.img --sata recovery.img
```

## Why it does not depend on the PC

There are no patches for a processor or a graphics card. Every guest sees the same machine:

| Part | What macOS sees | Its driver |
| --- | --- | --- |
| Processor | A 2018 Core with the features common to hosts since AVX2 (`hv/src/mac_cpu.rs`) | - |
| Intel registers Hyper-V lacks | Fixed values (`MacCpu::msr`), wherever the host faults | - |
| Disk | AHCI with its interrupt line; macOS does not use its message interrupts | AppleAHCI |
| Screen | `macgpu`: the paravirtual card of Apple (`106b:eeee`), drawn with Vulkan 1.3 on the card of the PC | Apple's, in macOS |
| Network | virtio-net | AppleVirtIO |
| Mouse, keyboard | One USB device; there is no driver for PS/2 | Apple's USB HID |
| UEFI variables | Kept in `nvram.bin` of the machine (`--nvram`), which the restarts of the installer need | - |
| Clock | RTC with two banks of memory; with one, AppleRTC reads past its buffer | AppleRTC |

The window for 64-bit device memory follows the address width of the host, because Intel's desktop processors stop at
39 bits.

## Not done or not tried

- **Fewer than 4 processors.** With 1 or 2 the system starts but the screen stays black (3 of 3 tries); with 4 the
  window always appeared. The cause is not known.
- Hosts with an Intel processor. `SHARPNESSVM_ADDRESS_BITS=39` plays their address width on another PC, nothing more.
- Sleep, iCloud.
- Hardware video decoding: macOS decodes with the processor, so the 4K video wallpapers move at about 10 to 25 frames/s.
- A copy of a machine starts with no UEFI variables, and snapshots leave them out.

## Finding out why it stopped

- `guest/macos/config.py` with the arguments `"-v keepsyms=1 debug=0x100 serial=3"` makes a configuration that sends the log and any panic to the serial port.
- `SHARPNESSVM_CRASH=<file>` saves the first GiB of memory when the machine stops, or when `<file>.now` appears.
- `SHARPNESSVM_MSR_LOG=1` prints each access to a processor register that Hyper-V lacks.

## Graphics

`crates/macgpu` is the card and `crates/air` turns the shaders of macOS (AIR, which is LLVM bitcode) into SPIR-V. The card is chosen by
itself; a PC without Vulkan 1.3 and `VK_EXT_robustness2` gets the plain display instead. Seen working: NVIDIA RTX 3060 Ti and the AMD
graphics inside a Ryzen 7600. Not tried: Intel.

- The card must have **no interrupt line** (pin 0): the driver listens to the first interrupt macOS lists, and a line comes before MSI.
  With a line, no interrupt ever reaches it and everything waits for its timers.
- Surfaces are copied to the card again only after opcode 52 or 60 named them, or after another texture over them was drawn.
- `SHARPNESSVM_MACGPU=0` asks for the plain display; a folder as its value gets notes: shaders, passes, pictures of the first works.
- Shaders use raw addresses. They reach only the memory this program has on the card, which is all of the same guest, but a hostile one can
  stop the card for its VM.
