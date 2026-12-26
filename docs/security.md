# Security: a hostile guest

What stands between a program that controls the guest completely (administrator, kernel, its own drivers) and the PC that runs the VM.

**In short:** the devices were reviewed and tested against garbage, and the bugs found are fixed. That is not proof that real malware cannot
escape. Nobody outside the project has audited the code, and the engine still runs with all the rights of the user, so one missed
memory-safety bug in a device would give the guest those rights. Until that changes, do not run dangerous samples on a PC that holds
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
| One process per VM | A crash takes one VM with it. A job caps its memory at the guest's RAM plus 8 GiB. |
| Control pipe | Only the same Windows user can open it, and never from the network. |
| Bounded output | The engine log (16 MiB) and the serial log (256 KiB) stop growing. |

The process itself is **not** a sandbox: it can open every file the user can. See "Dropping privileges".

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

- **The engine has all the user's rights.** This is the most important one; see below.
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

## Dropping privileges (proposal, not implemented)

The goal is that a guest that takes over the engine finds a process that can do nothing but run its VM. In order of value for the effort:

**1. Tighter job.** `limit_memory` in `crates/engine/src/machine.rs` already creates one, with a memory cap only. Add
`JOB_OBJECT_LIMIT_ACTIVE_PROCESS` = 1 (no child processes), `JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION` and the `JOB_OBJECT_UILIMIT_*` restrictions
(clipboard, other windows, desktop settings). First, the tray has to be started elsewhere: `main.rs` starts it from the engine's own process (`"run"`);
the `"start"` branch, which has normal rights and ends at once, is the natural place.

**2. Mitigation policies.** `detached` in `launch.rs` calls `CreateProcessW` with a plain `STARTUPINFOW`. With `STARTUPINFOEXW` and
`PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY` the engine can start without dynamic code, without DLLs from the network or of low integrity, and without child processes.
The ban on dynamic code cannot be used with 3D: graphics drivers compile shaders in the process.

**3. Low integrity.** `launch::engine` would duplicate its token, set the label `S-1-16-4096` and start the engine with `CreateProcessAsUserW`. The
engine could then not write to the user's files, though it could still read them. What breaks, and where:

| Place | Change |
|---|---|
| `machine.rs`, `open_disks` | Disks open for writing: a low label on them, or handles opened by the launcher and passed on. The label is weaker, since any low process could then write to them. |
| `machine.rs`, `build` and `run` | The firmware setup saves `vm.toml` (`setup::save`), and `run` saves and reloads it and opens the disks again when they change. This has to go through a helper with normal rights. |
| `main.rs`, `"run"` | It opens `engine.log`: open it in the launcher and pass the handle. |
| `pipe.rs`, `only_this_user` | Check that the window can still open the pipe and the engine create it; it may need a mandatory label in the descriptor. |
| `devices::display::Mapping` | The same check for the shared memory of the screen. |

`detached` hands down no handles on purpose; passing some needs `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` so that only those go through.

**4. Restricted token.** `CreateRestrictedToken` with `DISABLE_MAX_PRIVILEGE` is cheap and can go with step 3. With restricting SIDs the engine could not even read
the user's files, which is the real sandbox, but then everything in the table has to be opened by a helper, and the network and sound would probably have to
move to another process.

**Not known:** whether the hypervisor API, sound, OpenGL and sockets work with low integrity or a restricted token. Try that first, with a
small program for each, before changing the engine.
