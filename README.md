<p align="center">
  <img src="docs/brand/svg/fetch.svg" alt="SharpnessVM in the style of fastfetch: the saw logo drawn with characters, next to the project's facts: virtual machines for Windows 11, 60,000 lines of Rust, its own UEFI firmware, Alpine Linux and Windows 11 guests, boot in 1.84 seconds">
</p>

SharpnessVM runs virtual machines on Windows 11 and Linux, each in its own window. The goal is to support every major system: Linux, Windows and macOS. The monitor, the UEFI firmware, the devices and the app are our own Rust code, on top of Windows Hypervisor Platform or KVM.

It is also made for AI agents. Through a [local MCP server](docs/mcp.md), an agent can create a machine, turn it on, look at the screen, click and type on its own.

| | Status |
| --- | --- |
| **Linux** | Works, with 3D acceleration |
| **Windows 11** | Works, without 3D acceleration |
| **macOS** | In progress: the Sonoma installer starts, but no installation has been completed yet |
| **MCP server** | Works, for Claude Code, Codex and Cursor |

macOS support is not in this branch yet.

<p align="center">
  <img width="49%" src="docs/screenshots/app-dark.png" alt="The main window: the list of machines on the left, and the details and live preview of the selected one on the right">
  <img width="49%" src="docs/screenshots/bios-setup.png" alt="BIOS setup, Advanced page: cores, virtualization, memory, resolution, devices and disks, with help for each option on the right">
</p>

## Performance

<img src="docs/brand/svg/bench.svg" alt="SharpnessVM against VirtualBox 7: 4 KB random read 16.8 times faster, boot 4.2, sequential read 2.2, compiling Lua 1.2, CPU with 4 threads 1.1, internet download 1.0">

<img src="docs/brand/svg/ram-uso.svg" alt="Peak RAM in Windows: app open with no machines 66 MB, Linux in the terminal 220 MB, Linux with a screen in the app 318 MB, 3D desktop 692 MB, creating a disk 14 MB">

<img src="docs/brand/svg/cpu-funciones.svg" alt="The 8 functions that use the most processor. The top ones: gui::main 5.05 s, virgl::emit_framebuffer 2.00 s, virgl::queries::signalled 1.91 s and virtio::blk::read_at 1.47 s">

<img src="docs/brand/svg/ram-funciones.svg" alt="The 8 functions that hold the most RAM. The top ones: video memory 39.8 MB, the screen copy 14.7 MB and the serial console 6.6 MB">

CPU, memory and network speed are a tie with VirtualBox. Per-function times come from a busy PC: use them to compare functions. [More charts and how we measured](docs/performance.md).

## Quick start

You need Windows 11 with **Windows Hypervisor Platform** on, stable Rust (MSVC), the `x86_64-unknown-none` target and the Windows SDK.

```powershell
cd crates\firmware; cargo xtask; cd ..\..      # UEFI firmware, only once
cargo build --release -p gui -p engine -p mcp -p guest-helper
target\release\sharpnessvm-gui.exe
```

On Linux, `sh packaging/linux/install.sh` builds and installs it: [requirements and what has been tested](docs/linux.md).

Prefer the terminal? See [running without the app](docs/features.md#terminal).

## Documentation

[Features](docs/features.md) · [Performance](docs/performance.md) · [Virtual machine](docs/platform.md) · [App](docs/gui.md) · [Linux](docs/linux.md) · [Engine](docs/engine.md) · [AI agents](docs/mcp.md) · [3D](docs/gpu.md) · [Windows 11 guests](docs/windows.md) · [Plan](PLAN.md)
