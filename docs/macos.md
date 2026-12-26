# macOS guests (experimental)

`sharpnessvm run --mac` builds the machine that Intel macOS expects. State on 2026-12-26: the recovery system of
macOS Sonoma 14.6 starts to its window, with screen, mouse, keyboard, disks and internet, and its installer reaches
the licence agreement. **An installation has not been completed yet.**

## What you must bring

SharpnessVM contains nothing from Apple and downloads nothing from Apple. Apple's licence allows macOS only on Apple
computers; whether you may run it is your decision.

- A disk with [OpenCore](https://github.com/acidanthera/OpenCorePkg) and the kexts
  [Lilu](https://github.com/acidanthera/Lilu) and [VirtualSMC](https://github.com/acidanthera/VirtualSMC) (tried: 1.0.8,
  1.7.2, 1.3.8). Unpack the three releases and run `python guest/macos/opencore.py <OpenCore> <Lilu> <VirtualSMC> opencore.img`.
  EFI folders made for physical PCs do not work: they patch the kernel for one processor and one graphics card.
- The macOS recovery system. `Utilities/macrecovery` of OpenCore downloads `BaseSystem.dmg` from Apple;
  `python guest/macos/undmg.py BaseSystem.dmg recovery.img` turns it into a disk.
- macOS 26 is the last version for Intel processors, and so the last one that can run here.

In the app: New machine, macOS, and choose both images. OpenCore is copied into the folder of the machine and the
recovery image is used where it is. From the command line:

```
sharpnessvm run --mac --nvram mac.nvram --firmware <fw> --mem 4G --cpus 4 --sata opencore.img --sata target.img --sata recovery.img
```

Then, in the recovery window: Disk Utility, View, Show All Devices, erase the empty disk as APFS with a GUID partition
map; close it and choose Reinstall macOS. It downloads some 13 GB. The recovery disk can be removed afterwards.

## Why it does not depend on the PC

There are no patches for a processor or a graphics card. Every guest sees the same machine:

| Part | What macOS sees | Its driver |
| --- | --- | --- |
| Processor | A 2018 Core with the features common to hosts since AVX2 (`hv/src/mac_cpu.rs`) | - |
| Intel registers Hyper-V lacks | Fixed values (`MacCpu::msr`), wherever the host faults | - |
| Disk | AHCI with its interrupt line; macOS does not use its message interrupts | AppleAHCI |
| Screen | std VGA, no acceleration | Apple's, for QEMU |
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
- Sound, graphics acceleration, sleep, iCloud.
- A copy of a machine starts with no UEFI variables, and snapshots leave them out.

## Finding out why it stopped

- `opencore.py` with the argument `"-v keepsyms=1 debug=0x100 serial=3"` sends the log and any panic to the serial port.
- `SHARPNESSVM_CRASH=<file>` saves the first GiB of memory when the machine stops, or when `<file>.now` appears.
- `SHARPNESSVM_MSR_LOG=1` prints each access to a processor register that Hyper-V lacks.
