# Benchmark results: SharpnessVM vs VirtualBox 7 vs Windows

Measured on December 16, 2026 on the same PC: AMD Ryzen 5 7600 (6 cores, 12 threads), 15 GB of RAM, Windows 11 with Hyper-V active.
How to repeat it: [`README.md`](README.md). Raw numbers: [`results/2026-12-16/`](results/2026-12-16/).

## One line per topic

| Topic | Who wins | By how much |
|---|---|---|
| **Boot** | SharpnessVM | 1.8 s against 7.7 s: **4 times faster** |
| **CPU, 1 thread** | Tie (SharpnessVM slightly ahead) | Both VMs at 92–100% of Windows |
| **CPU, 4 threads** | Tie (SharpnessVM slightly ahead) | primebench 9,768 vs 9,101; sysbench 7,470 vs 7,511 |
| **Memory** | Tie | Each wins some tests; small differences |
| **Disk** | SharpnessVM, by a lot | Between 1.6 and 45 times faster depending on the test |
| **Network (internet download)** | Tie | 5.90 s vs 5.86 s; the connection is the limit |
| **Compiling a program** | SharpnessVM | 9.0 s against 11.1 s with both freshly started: **19% faster** (see note) |
| **Stability** | SharpnessVM | VirtualBox froze several times during the tests; SharpnessVM never did |

## What was compared

- **Both VMs run on the same Microsoft engine** (Hyper-V, through the "WHP" API). VirtualBox confirms it in its log
  (`HM: HMR3Init: Attempting fall back to NEM: AMD-V is not available`). It is the fair comparison: on this PC VirtualBox
  cannot use its own hypervisor.
- **The same Linux, byte for byte:** the same Alpine 3.25.1 disk image (kernel 7.3.9) in both.
- **The same VM:** 1 GiB of RAM, 4 virtual CPUs, a 2 GiB data disk, virtio network with NAT, serial console.
  The only forced difference: VirtualBox has no virtio-**blk**, so it uses virtio-**scsi** (the fastest it offers).
- **The same programs:** `sysbench`, `fio` and `primebench` (a small program of ours: the *same code* compiled
  for Windows and for Linux, so that Windows can be compared too).
- **Each measurement is repeated 3 times** (5 for boot and network) after a warm-up round that is discarded.
  The tables show the **median** and, in parentheses, the minimum and the maximum.

## Results

### Boot (seconds from turning the VM on until it asks for a user; less is better)

| | SharpnessVM | VirtualBox |
|---|---|---|
| Boot | **1.84** (1.77–2.14) | 7.74 (7.64–7.91) |

Our firmware is minimal and boots Linux directly. VirtualBox's (EDK II) initializes much more hardware.

### CPU (events per second; more is better)

| | Windows | SharpnessVM | VirtualBox |
|---|---|---|---|
| primebench, 1 thread | 2,342 | 2,262 | 2,168 |
| primebench, 4 threads | 7,051 (*) | **9,768** | 9,101 |
| sysbench, 1 thread | – | **2,118** | 1,749 |
| sysbench, 4 threads | – | 7,470 | 7,511 |

(*) Windows with 4 threads comes out *worse* than the VMs, and that is not a mistake: the Windows scheduler tends to put two threads on
the same physical core (each core has 2 "hardware threads") and leaves other cores idle. We checked it with the same
program: letting Windows choose, ~7,250; pinning each thread to a different core, ~10,000; squeezing all 4 into 2
cores, ~5,400.

**The same thing was happening to SharpnessVM**, and we fixed it during the benchmark (see "Improvement found" below).

### Memory (MiB/s; more is better)

| | Windows | SharpnessVM | VirtualBox |
|---|---|---|---|
| primebench write, 1 thread | 14,376 | 16,683 | **18,377** |
| primebench read, 1 thread | 47,851 | 49,962 | **58,171** |
| primebench write, 4 threads | 23,888 | 25,006 | **26,388** |
| primebench read, 4 threads | 50,906 | 55,275 | **57,268** |
| sysbench write, 1 thread | – | **26,264** | 22,155 |
| sysbench read, 1 thread | – | **35,569** | 32,779 |
| sysbench write, 4 threads | – | **74,049** | 60,376 |
| sysbench read, 4 threads | – | 132,011 | **136,060** |

A tie: the hardware handles the memory of both VMs directly and neither adds a cost. The VMs beating
Windows in primebench is explained by the core placement above and because Linux and Windows manage memory differently.

### Disk (`fio`, 2 GiB data disk; more IOPS/MiB/s is better, less latency is better)

| Test | SharpnessVM | VirtualBox | Advantage |
|---|---|---|---|
| Sequential write (1 MB blocks) | **2,071 MiB/s** | 1,316 MiB/s | 1.6× |
| Sequential read (1 MB blocks) | **4,213 MiB/s** | 1,912 MiB/s | 2.2× |
| 4 KB random read, one at a time | **68,143 IOPS** | 4,063 IOPS | 17× |
| 4 KB random write, one at a time | **59,582 IOPS** | 4,237 IOPS | 14× |
| 4 KB random read, 32 requests in flight | **61,213 IOPS** | 19,875 IOPS | 3× |
| 4 KB random write, 32 requests in flight | **31,808 IOPS** | 20,810 IOPS | 1.5× |
| 4 KB random read, 4 processes × 32 | **210,902 IOPS** | 4,640 IOPS | 45× |
| Mean latency, random read one at a time | **14 µs** | 244 µs | 17× less |
| Mean latency, random write one at a time | **16 µs** | 234 µs | 15× less |

For reference, Windows itself on a file on the same SSD does 71,954 / 59,233 IOPS one at a time and
309,714 IOPS with 4 processes (with the Windows cache on, like both VMs). In other words: **SharpnessVM is almost on
par with Windows for single requests**, and at two thirds with many parallel requests.

Why such a difference: our virtual disk serves each request on the spot, on the virtual CPU's own thread and
with one queue per CPU. VirtualBox passes each request through its SCSI emulation and through other threads. With 4 processes at once
VirtualBox drops to 4,640 IOPS: its queues seem to get in each other's way.

An honest note: both VMs use the Windows cache (VirtualBox's default), so these numbers mostly measure
the "path" of the virtual disk, not the SSD.

### Network (downloading the 378 MiB Alpine ISO; seconds, less is better)

| | Windows | SharpnessVM | VirtualBox |
|---|---|---|---|
| Download | 6.63 | 5.90 | 5.86 |
| Ping to the internet (1.1.1.1), mean | 12 ms | 13.2 ms | 12.8 ms |
| Ping to the virtual gateway | – | **0.10 ms** | 0.54 ms |

A tie: the limit is the internet connection, not the VM. SharpnessVM's internal network answers 5 times faster.

### Compiling a program (Lua 5.4.7, 5 builds in a row with `make -j4`; seconds, less is better)

| | SharpnessVM | VirtualBox |
|---|---|---|
| Build, freshly started VM (9 measurements each, alternating) | **9.0** (8.7–9.3) | 11.1 (9.9–13.4) |
| Main run (see below why it is no use for comparing) | 12.6 (12.5–12.9) | 9.1 (9.0–11.9) |

**We win by 19%, and with much steadier results.** The first version of this report said the opposite, and
it was badly measured. In the main run VirtualBox did each part in a freshly started VM (because it hung in
long sessions), while SharpnessVM did everything in a row and compiled at the end, after 15 minutes of tests.
We repeated the build with the same method for both, alternating between them. Details and raw data:
[`results/2026-12-16/compile-recheck/`](results/2026-12-16/compile-recheck/).

What we also saw:
- While compiling, the virtual CPU hardly ever "exits" to our program (about 550 times per second, almost all for the
  console). There is no hidden cost there.
- **One thing is still open:** in a long session, after the CPU and memory tests, SharpnessVM compiles
  slower (10–12.6 s). We ruled out processor heat and Linux's "huge pages". We do not know whether the same would happen to
  VirtualBox, because it hung in long sessions.

## Improvement found during the benchmark

The first measurement of SharpnessVM with 4 threads gave ~7,150 in primebench, against ~9,100 for VirtualBox. The cause was
how Windows places threads on cores. We fixed it in the code (`crates/vmm/src/placement.rs`): each virtual CPU is pinned to
its own physical core, and if the window has several VMs, the cores are shared out in turns. Result:

| | Before | After |
|---|---|---|
| primebench, 4 threads | 7,150 | **9,768** (+37%) |
| sysbench, 4 threads | 6,012 | **7,470** (+24%) |
| primebench memory read, 1 thread | 28,620 | **49,962** (+75%) |
| Disk, random read one at a time | 7,711 IOPS | **68,143 IOPS** (×9) |

Telling Windows "prefer this core" (without pinning) changed nothing; pinning was needed. It can be turned off with the
environment variable `SHARPNESSVM_NO_PLACEMENT=1`. A limit: if 2 SharpnessVMs run in separate *processes* (two CLIs), each one
places its own and they can land on the same cores.

## VirtualBox problems that came up

1. **It freezes.** With VirtualBox on Hyper-V the Linux guest froze completely several times (0% CPU, no
   response to anything). `VBoxManage controlvm pause` + `resume` revives it. It happened with every clock option we tried.
   The script detects the freeze (the guest sends a "heartbeat" every second), revives it, and **discards and repeats** the
   affected measurement. There were no freezes in the final run; in the earlier ones, several.
2. **Programs that never finish.** The first version of primebench waited 10 seconds with `sleep` and then stopped.
   On VirtualBox, with all 4 CPUs busy, that `sleep` **never woke up** and the program hung. We changed it
   so that each thread watches the clock itself (as sysbench does) and measured **all three** (Windows, SharpnessVM and
   VirtualBox) again with the new version. Also, once a simple command (`uname` and company) did not finish and had to
   be stopped with Ctrl+C. None of this happened on SharpnessVM.
3. **The serial port loses characters** if written to quickly. The script sends it commands 4 letters at a time.

## What we did not measure, or needs care

- **Graphics:** nothing. Neither has 3D acceleration in this test.
- **Windows as a guest:** Linux only.
- **Different sessions:** VirtualBox did each part in a freshly started VM and SharpnessVM did everything in one session. For
  the build that changed the result, and we measured it again (above). For CPU and memory it has no influence, because they are
  the first tests of the session. Nor for disk and network: we tested it by measuring the build after each one.
- **A single PC and a single day.** Another PC (above all an Intel one) may give other numbers.
- **The disk uses the Windows cache in both VMs.** Without a cache, the absolute numbers would drop in both.
- **Disk latency:** we show only the mean. The 99th percentile that `fio` saves measures a part of the path that in
  SharpnessVM is almost zero (the request completes when it is submitted), so it is no use for comparing.

## Suggested next steps

1. Find out why SharpnessVM compiles slower at the end of a long session (after the CPU and
   memory tests) than freshly started.
2. Keep several SharpnessVMs in different processes from competing for the same cores.
3. Measure without the Windows cache (`FILE_FLAG_NO_BUFFERING`) to see the real SSD.
