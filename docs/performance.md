# Performance

## Against VirtualBox

<img src="brand/svg/bench.svg" alt="SharpnessVM against VirtualBox 7: 4 KB random read 16.8 times faster, boot 4.2, sequential read 2.2, compiling Lua 1.2, CPU with 4 threads 1.1, internet download 1.0">

Measured on December 16, 2026 on a Ryzen 5 7600 with Hyper-V on, using the same Alpine image in both VMs. On that PC VirtualBox also runs on the Windows hypervisor. The disk tests use the Windows cache in both cases. CPU, memory and network are a tie. Full tables and raw data: [bench/RESULTS.md](../bench/RESULTS.md) (in Spanish).

## RAM

<img src="brand/svg/ram-uso.svg" alt="Peak RAM in Windows: app open with no machines 66 MB, Linux in the terminal 220 MB, Linux with a screen in the app 318 MB, 3D desktop 692 MB, creating a disk 14 MB">

<img src="brand/svg/ram-tiempo.svg" alt="RAM of a 1 GB Linux machine over 13 seconds: it climbs to 217 MB by the login prompt and stays at 220 MB">

Windows hands over a machine's RAM as the guest uses it, not all at once at power-on.

## What each function uses

<img src="brand/svg/cpu-funciones.svg" alt="The 8 functions that use the most processor. The top ones: gui::main 5.05 s, virgl::emit_framebuffer 2.00 s, virgl::queries::signalled 1.91 s and virtio::blk::read_at 1.47 s">

<img src="brand/svg/ram-funciones.svg" alt="The 8 functions that hold the most RAM. The top ones: video memory 39.8 MB, the screen copy 14.7 MB and the serial console 6.6 MB">

<img src="brand/svg/modulos.svg" alt="Compiled code per module: gui 960 KB, devices 221 KB, tgsi 210 KB, virgl 173 KB, and the rest under 125 KB">

## Before and after optimizing

<img src="brand/svg/mejoras.svg" alt="Creating an Alpine disk went from 4.98 to 0.41 s, creating an empty one from 1.91 to 0.20 s, and disk file accesses from 138,742 to 22,972">

## How it was measured

- On December 25, 2026, on a Ryzen 5 7600 with 16 GB of RAM, while other programs were running. Use the per-function times to compare functions with each other, not as final speed.
- We measured the optimized version just before merging it with the rest. Each machine now runs in its own process, so RAM is split between programs differently.
- Processor time is an estimate from two runs. The chart leaves out `WhpVcpu::run`, which is where the guest system itself runs.
- RAM per function is what the Rust code asks for. It does not include the virtual machine's RAM, the graphics card's, or what Windows and its drivers ask for.
- The numbers behind these charts are in [docs/brand/charts.json](brand/charts.json). To browse every function as it was before optimizing, open `docs/perf/index.html` in a browser (in Spanish).
