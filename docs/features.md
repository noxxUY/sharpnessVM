# Features

| | |
| --- | --- |
| **Windows 11** | Installs by itself from a Spanish ISO, without a TPM. With sound, heard while its window is open. It draws with the CPU: DirectX works out of the box and OpenGL with [a script](windows/graphics.ps1). |
| **Screen and keyboard** | One window per machine, from 640×480 to 2560×1440, or full screen. The mouse works without capture; the captured keyboard includes Alt+Tab and the Windows key. Right Ctrl releases it. |
| **3D acceleration** | OpenGL for Linux on the PC's graphics card, with virtio-gpu and Mesa. No Vulkan. Tested only on NVIDIA. |
| **AI agents** | Claude Code, Codex and Cursor can create machines and use their desktop, through [an MCP server](mcp.md). Your own machines only with your permission. |
| **Snapshots** | Named copies of the disks, even with the VM on. They save the disks, not the memory. Restore them with the VM off. |
| **Pause and resume** | Freezes the CPUs and the guest's clock: the guest does not see the pause as lost time. |
| **Disks** | Virtio, SATA and DVD, in raw images that take only the space that is written. |
| **Network** | Internet access through NAT, with no drivers to install in Windows, and ports from the PC to the machine. Access to the PC and to the local network can be turned off. |
| **BIOS** | Memory, cores, nested virtualization, devices, disks, clock, boot order and password. F12 opens the boot menu. It has no TPM. |
| **Secure Boot** | Blocks anything not signed with Microsoft's keys, and you can allow a system by hand. |
| **Languages** | Spanish, English, Portuguese, French, German and Italian, in the app and in the BIOS. It uses the language of Windows, or the one you choose. |
| **Themes** | White or black, following Windows or fixed to the one you choose. |
| **Terminal** | VMs also run without a window, with `sharpnessvm run`. |

The guests tested are Alpine Linux and Windows 11.

## Screens

<p align="center">
  <img width="49%" src="screenshots/app-vm.png" alt="Window of a machine showing the XFCE desktop of Alpine Linux, under a bar with pause, reset, stop, snapshot, keys, screenshot, console and full screen">
  <img width="49%" src="screenshots/app-console.png" alt="Window of a machine showing the serial console of Alpine Linux">
  <img width="49%" src="screenshots/app-new.png" alt="New virtual machine dialog with Windows 11 selected">
  <img width="49%" src="screenshots/app-settings.png" alt="Settings of a machine, Boot section: BIOS, language, password, logo, boot menu, boot order and Secure Boot">
  <img width="49%" src="screenshots/app-snapshots.png" alt="Snapshots tab of a machine, with saved copies and buttons to restore or delete each one">
  <img width="49%" src="screenshots/boot-menu.png" alt="Boot menu with three systems to choose from">
  <img width="49%" src="screenshots/bios-security.png" alt="BIOS setup, Security page: password and Secure Boot">
</p>

## Terminal

```powershell
# Disk with Alpine Linux
cargo run --release -p disk --bin sharpnessvm-disk -- alpine-image --out vms\alpine.img

# Boot it in this terminal (Ctrl+A, then X to stop)
cargo run --release -p sharpnessvm -- run --disk vms\alpine.img --mem 1G --cpus 4
```

If something does not start, `cargo run --release -p sharpnessvm -- check` tells you whether Windows Hypervisor Platform is on. To build the app, `GPUI_FXC_PATH` can point to `fxc.exe` from the Windows SDK.

| Option | What it is for |
| --- | --- |
| `--boot-timeout <ms>` | How long the boot menu waits |
| `--read-only` | Do not write to the disk |
| `--no-display` | No graphics card (the PS/2 keyboard stays) |
| `--gpu` | 3D acceleration |
| `--no-sound`, `--sound-file <wav>` | No sound card, or record what plays to a file |
| `--nested` | Allow virtual machines inside (experimental) |
| `--doorbells`, `--no-enlightenments` | Hypervisor settings, for measuring |
| `--debugcon <file>` | Save the firmware's messages |
| `SHARPNESSVM_STATS=1` | Virtual CPU statistics at the end |
| `SHARPNESSVM_HOME` | Another folder for the app's machines (default: `%USERPROFILE%\SharpnessVM`) |
| `GPUI_FXC_PATH` | Where `fxc.exe` is, if the app build cannot find it |

## Crates

| Crate | What it does |
| --- | --- |
| `crates/hv` | Hypervisor abstraction and WHP backend |
| `crates/vmm` | Builds the machine and runs the virtual CPUs |
| `crates/devices` | Serial, PCI, virtio, screen, keyboard and clocks |
| `crates/gpu` | virtio-gpu graphics card |
| `crates/virgl`, `crates/tgsi` | The guest's OpenGL on the PC's GPU |
| `crates/firmware` | `no_std` UEFI firmware, from the reset vector to Linux |
| `crates/acpi` | ACPI tables, shared with the firmware |
| `crates/disk` | Disk images and Alpine download |
| `crates/sound` | Sound card |
| `crates/net` | virtio network with user-mode NAT |
| `crates/i18n` | The texts in each language |
| `crates/library` | VM definitions (`vm.toml`) |
| `crates/engine` | The engine: one process per VM, which keeps going if you close the app |
| `crates/gui` | The app, with GPUI |
| `crates/cli` | The `sharpnessvm` command |
