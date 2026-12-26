<p align="center">
  <img src="docs/brand/svg/fetch.svg" alt="SharpnessVM in the style of fastfetch: the saw logo drawn with characters, next to the project's facts: virtual machines for Windows 11, 58,000 lines of Rust, its own UEFI firmware, Alpine Linux and Windows 11 guests, boot in 1.84 seconds">
</p>

<p align="center">
  <a href="#quick-start">Quick start</a> ·
  <a href="#what-it-does-today">What it does today</a> ·
  <a href="#performance">Performance</a> ·
  <a href="#how-it-is-built">How it is built</a> ·
  <a href="#documentation">Documentation</a>
</p>

SharpnessVM runs Linux and Windows 11 in a window on Windows 11. The virtual machine monitor, the UEFI firmware, the devices and the app are our own Rust code. Windows Hypervisor Platform does the processor virtualization, so it works alongside Hyper-V.

<p align="center">
  <img src="docs/screenshots/app-dark.png" width="780" alt="The main window: the list of machines on the left, and the details and live preview of the selected one on the right">
</p>

Every running machine opens in its own window. This is Alpine Linux with XFCE and 3D acceleration:

<p align="center">
  <img src="docs/screenshots/app-vm.png" width="780" alt="Window of a machine showing the XFCE desktop of Alpine Linux, under a bar with pause, reset, stop, snapshot, keys, screenshot, console and full screen">
</p>

Create machines with Alpine, Windows 11 or any system you choose, and set everything up from the app:

<p align="center">
  <img src="docs/screenshots/app-new.png" width="49%" alt="New virtual machine dialog with Windows 11 selected">
  <img src="docs/screenshots/app-settings.png" width="49%" alt="Settings of a machine, Boot section: BIOS, language, password, logo, boot menu, boot order and Secure Boot">
</p>

Save named copies of the disks and go back to any of them, or use the machine through its serial console:

<p align="center">
  <img src="docs/screenshots/app-snapshots.png" width="49%" alt="Snapshots tab of a machine, with saved copies and buttons to restore or delete each one">
  <img src="docs/screenshots/app-console.png" width="49%" alt="Window of a machine showing the serial console of Alpine Linux">
</p>

Press F2 at power-on to open the BIOS. What you change there shows up in the app's settings, and the other way around:

<p align="center">
  <img src="docs/screenshots/bios-setup.png" width="780" alt="BIOS setup, Advanced page: cores, virtualization, memory, resolution, devices and disks, with help for each option on the right">
</p>

<p align="center">
  <img src="docs/screenshots/bios-security.png" width="49%" alt="BIOS setup, Security page: password and Secure Boot">
  <img src="docs/screenshots/boot-menu.png" width="49%" alt="Boot menu with three systems to choose from">
</p>

## Performance

### Against VirtualBox

<img src="docs/brand/svg/bench.svg" alt="SharpnessVM against VirtualBox 7: 4 KB random read 16.8 times faster, boot 4.2, sequential read 2.2, compiling Lua 1.2, CPU with 4 threads 1.1, internet download 1.0">

Measured on December 16, 2026 on a Ryzen 5 7600 with Hyper-V on, using the same Alpine image in both VMs. On that PC VirtualBox also runs on the Windows hypervisor. The disk tests use the Windows cache in both cases. CPU, memory and network are a tie. Method, full tables and raw data: [bench/RESULTS.md](bench/RESULTS.md) (in Spanish).

### RAM

<img src="docs/brand/svg/ram-uso.svg" alt="Peak RAM in Windows: app open with no machines 66 MB, Linux in the terminal 220 MB, Linux with a screen in the app 318 MB, 3D desktop 692 MB, creating a disk 14 MB">

A machine's RAM is not taken all at once at power-on: Windows hands it over as the guest uses it.

<img src="docs/brand/svg/ram-tiempo.svg" alt="RAM of a 1 GB Linux machine over 13 seconds: it climbs to 217 MB by the login prompt and stays at 220 MB">

### What each function uses

We measured processor time, RAM, calls and size for every function. These use the most.

<img src="docs/brand/svg/cpu-funciones.svg" alt="The 12 functions that use the most processor. The top ones: gui::main 5.05 s, virgl::emit_framebuffer 2.00 s, virgl::queries::signalled 1.91 s and virtio::blk::read_at 1.47 s">

<img src="docs/brand/svg/ram-funciones.svg" alt="The 12 functions that hold the most RAM. The top ones: video memory 39.8 MB, the screen copy 14.7 MB and the serial console 6.6 MB">

<details>
<summary>Code size of each module</summary>

<img src="docs/brand/svg/modulos.svg" alt="Compiled code per module: gui 960 KB, devices 221 KB, tgsi 210 KB, virgl 173 KB, and the rest under 125 KB">

</details>

### Before and after optimizing

<img src="docs/brand/svg/mejoras.svg" alt="Creating an Alpine disk went from 4.98 to 0.41 s, creating an empty one from 1.91 to 0.20 s, and disk file accesses from 138,742 to 22,972">

<details>
<summary>How it was measured</summary>

- On December 25, 2026, on a Ryzen 5 7600 with 16 GB of RAM, while other programs were running. Use the per-function times to compare functions with each other, not as final speed.
- We measured the optimized version just before merging it with the rest. Each machine now runs in its own process, so RAM is split between programs differently.
- Processor time is an estimate from two runs. The chart leaves out `WhpVcpu::run`, which is where the guest system itself runs.
- RAM per function is what the Rust code asks for. It does not include the virtual machine's RAM, the graphics card's, or what Windows and its drivers ask for.
- The numbers behind these charts are in [docs/brand/charts.json](docs/brand/charts.json). To browse every function as it was before optimizing, open `docs/perf/index.html` in a browser (in Spanish).

</details>

## Quick start

You need Windows 11 with **Windows Hypervisor Platform** enabled, stable Rust (MSVC) and the `x86_64-unknown-none` target. Building the app in release mode also needs `fxc.exe`, which comes with the Windows SDK.

```powershell
# 1. UEFI firmware (only once)
cd crates\firmware; cargo xtask; cd ..\..

# 2. Disk with Alpine Linux
cargo run --release -p disk --bin sharpnessvm-disk -- alpine-image --out vms\alpine.img

# 3. Boot it in this terminal (Ctrl+A, then X to stop)
cargo run --release -p sharpnessvm -- run --disk vms\alpine.img --mem 1G --cpus 4
```

To use the app with windows:

```powershell
cargo build --release -p gui -p engine
target\release\sharpnessvm-gui.exe
```

If something does not start, `cargo run --release -p sharpnessvm -- check` tells you whether Windows Hypervisor Platform is enabled.

<details>
<summary><code>run</code> options and environment variables</summary>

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

</details>

## What it does today

| | |
| --- | --- |
| **Windows 11** | Installs by itself from a Spanish ISO, without a TPM. With sound. It draws with the CPU: DirectX works out of the box and OpenGL with [a script](docs/windows/graphics.ps1). |
| **Screen and keyboard** | One window per machine, from 640×480 to 2560×1440, or full screen. The mouse works without capture; the captured keyboard includes Alt+Tab and the Windows key. Right Ctrl releases it. |
| **3D acceleration** | OpenGL for Linux on the PC's graphics card, with virtio-gpu and Mesa. No Vulkan. Tested only on NVIDIA. |
| **Snapshots** | Named copies of the disks, even with the VM on. They save the disks, not the memory. Restore them with the VM off. |
| **Pause and resume** | Freezes the CPUs and the guest's clock: the guest does not see the pause as lost time. |
| **Disks** | Virtio, SATA and DVD, in raw images that take only the space that is written. |
| **Network** | Internet access through NAT, with no drivers to install in Windows, and ports from the PC to the machine. |
| **BIOS** | Memory, cores, nested virtualization, devices, disks, clock, boot order and password. F12 opens the boot menu. It has no TPM. |
| **Secure Boot** | Blocks anything not signed with Microsoft's keys, and you can allow a system by hand. |
| **Languages** | Spanish, English, Portuguese, French, German and Italian, in the app and in the BIOS. It uses the language of Windows, or the one you choose. |
| **Themes** | White or black, following Windows or fixed to the one you choose. |
| **Terminal** | VMs also run without a window, with `sharpnessvm run`. |

The guests tested are Alpine Linux and Windows 11.

## How it is built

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

## Documentation

| I want to | Read |
| --- | --- |
| Understand the virtual machine inside | [docs/platform.md](docs/platform.md) |
| Know how the app works | [docs/gui.md](docs/gui.md) |
| Know how VMs run in the background | [docs/engine.md](docs/engine.md) |
| Install Windows 11 | [docs/windows.md](docs/windows.md) |
| Know how 3D acceleration works | [docs/gpu.md](docs/gpu.md) |
| See what each function uses | [docs/perf](docs/perf) |
| Repeat the benchmark | [bench/README.md](bench/README.md) |
| See the plan and what comes next | [PLAN.md](PLAN.md) |
