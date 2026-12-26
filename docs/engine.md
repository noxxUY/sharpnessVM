# The engine

Every running VM lives in its own process, `sharpnessvm-engine run <VM directory>` (`crates/engine`). The app and the
tray icon are clients: closing or killing them does not touch the VM, and a crash takes down one VM only.
The CLI (`sharpnessvm run`) still runs its VM in its own process, without an engine.

The programs must be in the same folder: `cargo build --release -p gui -p engine -p mcp -p guest-helper`.

## Processes

| Process | Lives | Does |
| --- | --- | --- |
| `sharpnessvm-engine start <dir>` | an instant | launches `run` or `run-lab`, and the tray icon, and exits, so the VM has no living parent and survives "end process tree" |
| `sharpnessvm-engine run <dir>` | as long as the VM | the machine and its server. Log in `<dir>/engine.log` |
| `sharpnessvm-engine run-lab <handle> <handle>` | as long as the VM | the same for a VM of the [lab](lab.md), locked in. Only `start` can launch it: what it runs comes through the first handle |
| `sharpnessvm-engine tray` | until 3 s after the last VM ends | the icon next to the clock; one per user. `SHARPNESSVM_NO_TRAY` leaves it out |
| `sharpnessvm-gui` | as long as its windows | one per VM folder: a second one hands its request to the first and exits |

Children inherit no handles, except an engine of the lab, which gets the files and pipes of its VM and nothing else; see "Rights of the engine" in [security.md](security.md). `run` refuses a VM of the lab. And the engine opts out of Windows' power throttling, which would slow a process without windows.

## Protocol

One named pipe per VM, `sharpnessvm-vm-<hash of the directory>`. The first instance flag makes the pipe the lock too: a
VM cannot run twice. Only the current user may open it, and not from the network. Messages are postcard with a length in front
(`proto.rs`); `VERSION` must match on both sides.

- **To the engine:** keys, pointer, console input, "the console is mine" and "I give it back", pause, resume, power button, reset, stop, "I act for an agent", "I am done with picture n".
- **From the engine:** ready (sent again after every guest reset, with a new epoch), paused, console output, screen, cursor, exit.

A client that arrives late gets the last 256 KiB of the console and the current screen. One that stops reading is dropped,
so it cannot hold the VM back.

**Screen.** Pixels do not travel through the pipe. The screen's memory is a named section (`devices::display::Mapping`) that the
client maps too; the message only says which section, where and what size. The client holds a picture until it answers
`ScreenDone`, and at most three are held at a time.

**Console.** The guest writes byte by byte; the engine sends the bytes together once there are 4 KiB or 2 ms have passed. A client can take the console for itself
(`TakeSerial`), as the [lab](lab.md) does to talk to its helper. Until it leaves or gives it back, the others can neither type in it nor see it: they get
a notice, and the log keeps nothing of it.

**Sound.** The VM is heard on this PC only while a client asks for it, and the app does so while the window of the VM is open. A VM that only an agent
uses, or one left on with its window closed, is silent.

**Agents.** [`sharpnessvm-mcp`](mcp.md) is one more client. When the last client that acts for an agent leaves a VM that an agent turned on, the engine
waits a minute, presses the power button and, three minutes later, cuts the power. `agent.rs` keeps two agents out of the same VM.

**Lab.** A VM with a `[lab]` section in its `vm.toml` runs with `Profile::Lab` and the simulated internet or no network. 3D, sound and nested virtualization
are off and COM1 is on, whatever the rest of the file says, and the BIOS setup cannot change its settings. A change of that section counts from the next
time the VM is turned on, not after a reset of the guest. `netlog.rs` writes what its network does to `lab-network.jsonl` and `lab-network/lab-network.pcap` in the folder of the VM, up to 64 MiB each. The second one has a folder because it is the only place where that engine may create a file.

`client.rs` is the way in for other programs: `start`, `attach`, `stop`, `running`. `sharpnessvm-probe` drives a VM from the command line for tests.
