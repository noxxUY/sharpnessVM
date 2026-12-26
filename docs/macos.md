# macOS guests (experimental)

`sharpnessvm run --mac` builds the machine that Intel macOS expects. State on 2026-12-26: the recovery system of
macOS Sonoma 14.6 starts to its window, with screen, mouse, keyboard, disks and internet, and its installer reaches
the licence agreement. **An installation has not been completed yet.**

## What you must bring

SharpnessVM contains nothing from Apple and downloads nothing from Apple. Apple's licence allows macOS only on Apple
computers; whether you may run it is your decision.

- A disk with [OpenCore](https://github.com/acidanthera/OpenCorePkg) (tried: 1.0.8) and the kexts Lilu and VirtualSMC.
  EFI folders made for physical PCs do not work: they patch the kernel for one processor and one graphics card.
- The macOS recovery image, written to a raw disk. As a `.dmg` it works too, but every start is much slower.
- macOS 26 is the last version for Intel processors, and so the last one that can run here.

```
sharpnessvm run --mac --firmware <fw> --mem 4G --cpus 4 --sata opencore.img --sata recovery.img --sata target.img
```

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
| Clock | RTC with two banks of memory; with one, AppleRTC reads past its buffer | AppleRTC |

The window for 64-bit device memory follows the address width of the host, because Intel's desktop processors stop at
39 bits.

## Not done or not tried

- **Fewer than 4 processors.** With 1 or 2 the system starts but the screen stays black (3 of 3 tries); with 4 the
  window always appeared. The cause is not known.
- Hosts with an Intel processor. `SHARPNESSVM_ADDRESS_BITS=39` plays their address width on another PC, nothing more.
- Installing, and the restarts of the installer: UEFI variables are kept in memory and lost when the VM restarts.
- Sound, graphics acceleration, sleep, iCloud.
- The app: `--mac` exists only in the command line.

## Finding out why it stopped

- Boot arguments `-v keepsyms=1 debug=0x100 serial=3` send the log and any panic to the serial port.
- `SHARPNESSVM_CRASH=<file>` saves the first GiB of memory when the machine stops, or when `<file>.now` appears.
- `SHARPNESSVM_MSR_LOG=1` prints each access to a processor register that Hyper-V lacks.
