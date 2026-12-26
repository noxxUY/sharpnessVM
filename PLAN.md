# SharpnessVM: one-week plan

A virtualizer for Windows 11 written in Rust, in the style of VirtualBox or VMware, with its own UEFI firmware. Plan agreed on 2026-12-15 in a question-and-answer session. What comes next (VMs for AI agents, over MCP) is in [`docs/agents-plan.md`](docs/agents-plan.md).

## Goal of the week

Boot **Alpine Linux "virt" to a shell** with **our own UEFI firmware in Rust**, from a **GPT/FAT disk** over **virtio-blk**, with **up to 4 vCPUs**, and measure performance against the host and against VirtualBox 7. It starts as a CLI; from day 5 there is a GUI built with GPUI.

Priority: **performance** in CPU, memory and disk, as close to the host as possible.

## Decisions

| Area | Decision |
|---|---|
| Hypervisor | Our own VMM on **Windows Hypervisor Platform (WHP)**. A `trait Hypervisor` interface, so that our own AMD-V/SVM backend can be plugged in later |
| Firmware | **Minimal UEFI in Rust** (`no_std`, 64-bit). The vCPU starts at the real reset vector (`0xFFFFFFF0`); an assembly stub switches to long mode |
| Boot menu | Text: choose an entry, with a timeout. Full setup → roadmap |
| Boot | GPT disk with a FAT ESP. The firmware loads the **Linux kernel as an EFI application** (EFI stub), with initrd and cmdline |
| Media | Disk images only. ISOs (El Torito, GRUB EFI) → roadmap |
| Guest | Kernel and initramfs of Alpine `virt` (official download), put into the image with `sharpnessvm disk create` |
| Devices | 16550 UART (serial), PCI bus (CF8/CFC ports + ECAM), virtio-blk (sparse raw disk), RTC/CMOS, IOAPIC, ACPI (RSDP/XSDT/MADT/FADT/DSDT). Local APIC accelerated by WHP |
| vCPUs | First 1, several (goal: 4) from day 4. One host thread per vCPU |
| Network | virtio-net + user-mode NAT with `smoltcp`: an extra for days 6-7; if there is no time, → roadmap |
| Graphics | Simple framebuffer in the GPUI window (days 6-7) behind `trait Display`. Accelerated GPU (virtio-gpu) → roadmap |
| Interface | CLI first (`sharpnessvm`), GUI with **GPUI 0.3** + `gpui-component` from day 5. Serial console on `alacritty_terminal` |
| Benchmark | Boot time, CPU and disk (sequential and random): host vs SharpnessVM vs VirtualBox 7 (the user installs it later) |
| Code | 100% Rust on the host (with third-party crates). The user does not program: the orchestrator (Claude Code, T-1) designs, assigns and integrates |
| Repo | Local git in `sharpnessd`, project and binary `sharpnessvm`. The user creates the remote later. **No license (private)** |
| Autonomy | Work advances on its own. It only stops for admin steps (enabling WHP, installing VirtualBox). Short demo at the end of each day |

## Architecture (cargo workspace)

```
crates/
  hv/        trait Hypervisor + WHP backend (`windows` crate, WinHvPlatform)
  vmm/       guest memory, vCPU threads, exit dispatch, PIO/MMIO bus
  devices/   serial, pci, virtio (blk, net), rtc, ioapic, framebuffer
  acpi/      ACPI table generation
  disk/      sparse raw images, GPT + FAT (gpt, fatfs crates)
  firmware/  no_std UEFI, target x86_64-unknown-none → flat ROM mapped below 4 GiB
  cli/       `sharpnessvm` binary (run, disk create, list)
  gui/       GPUI (VM list, console, screen)
bench/       benchmark scripts and results
```

VMs are configured in TOML, in `%USERPROFILE%\SharpnessVM\<vm>\`.

## Schedule

| Day | Milestone | Demo |
|---|---|---|
| 1 | Workspace, WHP enabled, basic `hv` + `vmm`, reset vector → stub → 64-bit Rust, UART | The firmware prints "hello" over serial |
| 2 | Firmware: memory map, PCI, virtio-blk driver, GPT/FAT reading. `disk create` tool. Framebuffer prototype in GPUI (risk) | The firmware lists the files of the ESP |
| 3 | Minimal EFI services (Boot/Runtime Services, memory map, LoadImage, LoadFile2 for the initrd), boot menu | **Alpine to a shell** |
| 4 | ACPI + IOAPIC + several vCPUs, exit and I/O optimization, first benchmark | `nproc` = 4, numbers vs host |
| 5 | GUI with GPUI: VM list, create/start/stop, serial console | VM driven from the window |
| 6 | Framebuffer in the GUI, virtio-net + smoltcp (extra) | Graphical console, `ping` |
| 7 | Final benchmark vs VirtualBox, polish, documentation | Performance report |

## Work split between agents

- **Orchestrator (T-1, Claude Code):** `hv`, `vmm`, integration, reviews and merges. The critical path runs in sequence.
- **Claude Code:** `firmware` (from day 1, once the UART and the memory map exist), then ACPI.
- **Codex:** `disk` (GPT/FAT/sparse raw) + `bench`; then virtio-net + smoltcp.
- **Claude Code:** `gui` with GPUI (framebuffer prototype on day 2, full GUI on day 5).

Each agent works in its own git worktree and branch. The orchestrator reviews and integrates.

## Risks

- **Framebuffer in GPUI:** there is no in-place texture update; upload only on change and free the previous image (`drop_image`). Alternative: a native Direct3D 11 panel.
- **Enough EFI for the Linux EFI stub:** implement just what is needed and log every service that gets called.
- **WHP + several vCPUs + interrupts:** APIC/IOAPIC debugging. Get it stable with 1 vCPU first.
- **Terminal:** the existing widgets do not target GPUI 0.3, so we write our own on `alacritty_terminal`.

## Roadmap (after the week)

Done: snapshots, pause/resume, GPU acceleration (virtio-gpu + virgl: the guest's OpenGL on the host's card, see `docs/gpu.md`).

Pending: Vulkan in the guest (Venus), booting from ISO (El Torito, GRUB EFI), full firmware setup, legacy BIOS, our own AMD-V/SVM backend, a guest kernel built by us, shared folders (virtio-fs), clipboard, importing VDI/VMDK.
