# Security: a hostile guest

What stands between a program that controls the guest completely (administrator, kernel, its own drivers) and the PC that runs the VM.

**In short:** the devices were reviewed and tested against garbage, and the bugs found are fixed. That is not proof that real malware cannot
escape. Nobody outside the project has audited the code. A VM of the malware lab runs in a sandbox on Windows, so a missed memory-safety bug in a device does not
give the guest the rights of the user; in an ordinary VM it does. The sandbox makes an escape harder, not impossible: do not run dangerous samples on a PC that holds
anything you care about.

## Threat model

- **The attacker** runs at the highest privilege inside the guest. It writes any value to any port, register, queue or descriptor, changes
  memory while a device reads it, and restarts the VM at will.
- **It must not** read or write memory of the host process outside the guest's RAM, run code on the host, reach files other than its disks,
  hang or slow down the host, or affect another VM.
- **It may** break its own VM: hang it, power it off, corrupt its disks, or make its engine end.
- **Out of scope:** bugs in Windows, Hyper-V, the processor or the graphics driver; side channels between processes; whoever already runs
  code on the host as the user.

## What isolates the guest

| Layer | What it gives |
|---|---|
| Windows Hypervisor Platform | The guest's code runs in its own partition. Only the memory the VMM maps is visible to it. |
| Rust | Devices are safe code except for access to guest memory and calls to Windows and OpenGL. An index out of range is a panic, not a write. |
| `GuestMemoryAccess` | Every DMA goes through one function that checks address and length, overflow included. |
| One process per VM | A crash takes one VM with it. A job caps its memory at the guest's RAM plus 8 GiB (1 GiB in the lab). |
| Control pipe | Only the same Windows user can open it, and never from the network. |
| Bounded output | The engine log (16 MiB) and the serial log (256 KiB) stop growing. |
| Sandbox, only for VMs of the lab | The process reaches nothing but its VM. See "Rights of the engine". |

The process of an ordinary VM is **not** a sandbox: it can open every file the user can.

## Attack surface

| Device | What the guest controls | Risk |
|---|---|---|
| virtio-gpu with 3D (`crates/gpu`, `virgl`, `tgsi`) | Shaders, draws and resources that end up in the OpenGL driver of the host | **High** |
| Network (`crates/net`) | Every frame; the parsers of TCP, DNS, DHCP | Medium; by design it reaches the internet |
| xHCI, HDA, AHCI | Rings and descriptor lists in guest memory | Medium |
| virtio-blk, virtio-input, virtio-gpu 2D | Queues and descriptor chains | Medium |
| Bochs VGA, PCI, PIT, RTC, PS/2, serial, fw_cfg, I/O APIC | A few registers | Low |
| Window (`crates/gui`) | Pixels, size and position of the cursor, sound | Low |

`crates/disk` is a tool of the host; the guest does not reach it.

## What was reviewed and fixed (December 2026)

Read in full with this model in mind: `devices`, `gpu`, `virgl`, `tgsi`, `sound`, `disk`. The parts of `net`, `vmm`, `hv` and `engine` that these
touch were read, not audited. No out-of-bounds access to host memory was found. What was found, and fixed:

| Where | Problem |
|---|---|
| virtio queues | A ring that never empties, or a chain as long as the guest liked, held the device for ever. Queues now work in turns of 50 ms and chains have 4096 descriptors at most. |
| virtio-blk | Data of a failed request stayed in the buffer and went into the next one. A single request could ask for gigabytes. |
| virtio-gpu | A request of 21 to 23 bytes panicked the GPU thread and left the screen dead. Many small memory ranges made each row slower than the last. |
| 3D | New buffers and textures could show old GPU memory, perhaps of other programs. After a hung GPU, every query waited one more second. |
| xHCI | One doorbell could walk millions of ring entries with the lock held. Addresses at the end of the address space overflowed. |
| HDA | Tiny buffers made it walk the list without end. A panic in one thread spread to the others through the lock. |
| AHCI | TRIM lists longer than announced were accepted. |
| PIT, PCI, tablet, PS/2 | A flood of interrupts on the host, an overflow with a BAR at the end of the address space, clicks that piled up, and a loop of millions of packets (this one only from the host's own input). |

Each has a regression test, except the wait after a hung GPU, which needs a hung GPU.

**Randomized tests.** `hostile.rs` in `crates/devices`, and tests named `hostile_*` in `sound`, `gpu` and `virgl`, feed garbage to each device with a
fixed seed, and take seconds in `cargo test`. They check that nothing panics, hangs or writes outside. The tests build with overflow checks, which a release
does not have. To run the ones in `devices` for longer:

```
HOSTILE_ROUNDS=12 cargo test -p devices hostile
```

They are random, not guided by coverage: they find careless mistakes, not a bug that needs a precise sequence.

## What remains

- **The engine of an ordinary VM has the user's files, network, registry and processes.** This is the most important one; see "Rights of the engine".
- **3D hands guest shaders to the host's graphics driver**, a large amount of native code nobody here can review. An endless shader makes Windows reset
  the GPU, which affects the whole desktop. Reads of vertices and indices out of range rely on the driver's robust access. Compressed
  textures are not cleared, so they may still show old GPU memory. The text of shaders does not count against any limit, so a guest can
  reach the memory cap and end its own engine.
- **No watchdog.** If a device got stuck, turning the VM off would wait for it. Ending the engine from the Task Manager works.
- **Input from the window** goes through the locks of the devices, on the thread that serves the window.
- **The guest can overwrite its firmware in memory** with DMA. It is loaded again on every reset, so this does not outlive one.
- **`sharpnessvm run`** (the CLI) runs the VM in its own process, without the memory cap of the engine.

## A VM for malware

Leave out everything the analysis does not need. With a `[lab]` section in `vm.toml` ([lab.md](lab.md)) the engine does it by itself, and `analyze_file` uses a disposable copy:

- **3D (`gpu`): always off.** It is the largest attack surface by far.
- **Network: none, or the simulated internet** (`lab-network.md`). Never `host_access`, `lan_access` or port forwards.
- **Sound: off** unless the sample needs it.
- **Nested virtualization: off.**
- **Disks: only a disposable copy** of the system disk. Never one that another VM or the host uses, and do not mount it on the host afterwards.
- Prefer AHCI, xHCI and the plain display. `lab-profile.md` already refuses virtio disks and virtio-gpu, though because they give the VM away, not for security.

Use a Windows account, or better a PC, with nothing of value in it, and keep Windows and its drivers up to date.

## Rights of the engine

What a guest finds if it takes over its engine. The rights are set when the process starts (`launch_windows.rs`, `sandbox_windows.rs`), by `sharpnessvm-engine start`, which has the rights of
the user, never runs anything of a guest and ends at once.

**A VM of the lab** runs in an AppContainer of its own, of the strict kind (LPAC), whose only capability is `hypervisorPlatform`, the one Windows asks for to use the hypervisor. The
launcher opens everything first, with the rights of the user: the pipes, the log, the disks, the firmware, the file of network events. The engine gets those handles, and the
settings as text. It also has a job (one process, a memory limit of the RAM plus 1 GiB, no clipboard nor windows of others) and cannot start programs, make code at run time, call the window
system or load a library that Microsoft did not sign. Before the guest runs, the engine checks that all this is so. If it is not, or if Windows does not let it start that way, the VM **does not start** and says why.

**An ordinary VM** needs the user's sound, graphics driver, network and files, so it gets only what does not get in their way: a job of one process, no clipboard nor windows of others, no
privileges, no starting programs, and the milder mitigations. If Windows refuses that, it starts all the same and `engine.log` has a warning. **This is not a sandbox.**

On Linux there is no sandbox yet: a VM of the lab does not start there.

### What an attacker inside can do

`crates/engine/tests/sandbox.rs` starts a process the way engines are started and tries each of these from inside. It runs with `cargo test -p engine --test sandbox`. *Done* means that the attacker got it.

| Attempt | Lab VM | Ordinary VM |
|---|---|---|
| Read, write or list files of the user | fails | **done** |
| Write in the folder of another VM, or read its disk | fails | **done** |
| Read the settings of its own VM | fails | **done** |
| Connect to the pipe of another VM, or make a pipe | fails | **done** |
| Connect to this PC, listen on a port, send a datagram | fails | **done** |
| The same connection, asking the driver without Winsock | fails | **done** |
| Start a program | fails | fails |
| Open another process of the user, to read it or to change it | fails | **done** |
| Read the clipboard | fails | fails |
| Load the library of the windows | fails | **done** |
| Write a key in the user's registry, or open the `Run` key for writing | fails | **done** |
| Read a file of Windows | **done** | **done** |

An ordinary engine that may open other processes can get around its own limits through them. Its two "fails" stop careless code, not a determined attacker.

### What a taken over engine of the lab still has

- **The kernel of Windows and the hypervisor.** It makes system calls and uses the driver of the hypervisor. A bug there is a way out, and no sandbox of this kind avoids it.
- **What Windows shows to any program**: its own files, some of its registry, and the names of the pipes that exist.
- **Its own VM**: it reads and writes its disks, log and recordings, so none of that is evidence against an attacker that got this far. It can create files in `lab-network/`, and nothing limits
  how much it writes: it can fill the disk of the PC.
- **Its clients.** The app, the tray icon and the MCP server read what it sends, with the rights of the user. They check sizes, names of shared memory and folders, but a bug there would be the next step.
- The processor, for as long as the VM is on, and side channels.

So this makes an escape need a second bug, not impossible. It has been tested by its authors only, and never with real malware.

### What was tried first

Small programs, in December 2026, on Windows 11 build 26300 with an NVIDIA card. They are the reason for the design.

| The process has | Hypervisor | Sound | OpenGL | Sockets | User's files |
|---|---|---|---|---|---|
| Low integrity | works | works | works | work | can be read |
| A token restricted to the usual groups | denied | denied | works | **work** | denied |
| A token without any group, once the VM is made | works until a reset needs a new one | not tried | not tried | **work** if they were used before | denied |
| An AppContainer | denied | works | works | blocked | denied |
| LPAC | denied | denied | denied | blocked | denied |
| **LPAC with `hypervisorPlatform`** | **works, resets too** | denied | denied | blocked | denied |
| A job, mild mitigations and no child processes | works | works | works | work | not limited |

Restricted tokens look strict but leave the network open: the driver of sockets does not look at them. Handing down an open handle of the hypervisor does not work either: the driver only accepts the process that opened it.

Low integrity would suit ordinary VMs, and is not done: saving `vm.toml` from the BIOS setup and opening the disks again after a reset would need a helper with the rights of the user.
