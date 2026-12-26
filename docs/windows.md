# Windows 11 as a guest

Works with devices Windows has drivers for in the box (`docs/platform.md`, "Guests without virtio drivers"): nothing to install inside.

## Installing

In the app: **Nueva**, **Windows 11**, choose the ISO. It creates the disk and the answers ISO by itself. By hand:

```
fsutil file createnew disk0.img 0 & fsutil sparse setflag disk0.img     (then grow it to 64 GiB; it takes only what Windows writes)
sharpnessvm run --mem 4G --cpus 4 --sata disk0.img --cdrom Win11.iso --cdrom answers.iso
```

`answers.iso` is optional: any ISO with `docs/windows/autounattend.xml` (and `check.ps1`) in its root. Setup then asks nothing: it **wipes
disk 0**, installs image 5 of the ISO (Pro on the multi-edition ones), accepts the licence, sets Spanish with a US keyboard and the
Montevideo time zone, and creates the local administrator `Usuario` without a password. No product key is given, so Windows runs unactivated.
The VM has no TPM and no Secure Boot, so the file sets Setup's `LabConfig` switches; without it, set them by hand (Shift+F10, `regedit`).
On the first logon `check.ps1` reports the OS, the disks, devices with problems and the network on COM1, which is the CLI's terminal.

Setup restarts twice; the disk boots before the DVD, so the media can stay in. Afterwards `vm.toml` needs only:

```toml
[[disks]]
path = "disk0.img"
bus = "sata"
```

## Sound and graphics

- Sound works without installing anything (Intel HD Audio, `docs/platform.md`).
- DirectX 11 and 12 work out of the box, drawn by the CPU (Windows' WARP). OpenGL is only version 1.1, which is too old for Blender, KiCad
  and many games: run `docs/windows/graphics.ps1` as administrator, once. It installs Mesa (OpenGL 4.x and a Vulkan driver, also on the CPU).
- winget as shipped in the 23H2 ISO crashes (0xC0000005, always at the same address); the current one from https://aka.ms/getwinget works.

## Limits

- No 3D acceleration (`gpu = true` needs a virtio-gpu driver, which only Linux guests have). The resolution is the one of `vm.toml`;
  Windows cannot change it.
- WSL2 and Docker do not work yet. With `virtualization = true` the guest sees AMD's virtualization, but Windows' own hypervisor does not start
  (Kernel-Boot event 124, 0xC00000BB) and WSL says `HCS_E_HYPERV_NOT_INSTALLED`.
- No microphone, no TPM, no clipboard or file sharing.
- UEFI variables are forgotten at power off. Windows does not mind: the firmware finds its boot manager by path.
- The clock of the VM is UTC; `autounattend.xml` tells Windows so (`RealTimeIsUniversal`). Without it the time is off by the time zone.

## When it stops early

- "hal.dll" missing, 0xC0000098 or 0xC000000F: check the ISO first. Partly downloaded ISOs have the right size and holes full of zeros;
  `wimlib-imagex verify sources/boot.wim` tells.
- Windows rests by reading the MSR `GUEST_IDLE`. The partition must offer it (`AccessGuestIdleReg`): without it the read returns at once, and a Windows that does
  nothing used 3.7 processors of the PC instead of 0.05 (4 vCPUs, 2026-12-26).
- `SHARPNESSVM_DUMP=<secs>` writes to the log where each vCPU is, `SHARPNESSVM_PEEK=<rva,...>` values of the guest kernel (`KiBugCheckData`).
- "unsupported MMIO instruction": a driver used an instruction `hv::mmio` does not know. It knows `mov`, `movzx`, `movsx`, `movs`, `stos`.
