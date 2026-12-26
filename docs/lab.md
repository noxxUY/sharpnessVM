# Malware analysis lab

Runs a program in a VM, records what it does, and turns that into findings and a report for a person or an AI agent. This page is about its core:
`crates/guest-helper` and `crates/lab`. The network is in [lab-network.md](lab-network.md) and the hardware in [lab-profile.md](lab-profile.md).
**It is not connected to the engine, the app or the MCP server yet**: see "What is missing".

## How it works

```
        inside the VM (hostile)              |            on this PC
 sample --> Windows --> ETW --> helper --> COM1 --> engine --> lab::Client --> Analysis --> rules --> report
                                             |                                    ^
                          virtual network, raw disk, firmware variables ----------+
```

There are two kinds of sources, and the report says which one each thing comes from:

- **From inside**, the helper: processes, files, registry, modules, connections, and what starts by itself. It has all the detail, but **a sample with
  administrator rights can blind it or make it lie**.
- **From outside**: the network, the boot sectors and EFI files of the disk, and the firmware variables. The guest cannot change what is
  recorded there.

### The helper

`sharpnessvm-helper.exe COM1` is one file with the C runtime inside, so it runs in a Windows with nothing installed. It must run as administrator:
without it, everything works but the monitoring, which says so. It also takes the path of a device or a pipe, or `-` for its standard input and output.

| Module | What it has |
|---|---|
| `proto` | Frames and messages, shared with the host |
| `decode` | The layouts of the kernel's events |
| `tracker` | Names files and keys, follows the tree of the sample, joins repeated changes |
| `outbox` | The queue towards the host, with its limits |
| `etw`, `persist`, `run`, `port`, `server` | The parts that touch Windows |

**Monitoring** is one ETW session of the system logger, which gives the processes with their command line, with the kernel's Process, File, Registry and
Network providers in it. A process belongs to the sample if it is the sample, if one that belongs started it (also under a false parent), or if
its program is a file that the sample wrote. The others are sent too, marked as background.

A serial port is slow. Equal writes, values and packets of a process within a second go as one event with a count. The queue holds 4 MiB of events of the
sample and 512 KiB of background, and the sample's go first. What does not fit is counted, and the report shows the count.

**What starts by itself**: Run keys, services, drivers, scheduled tasks, startup folders, WMI subscriptions, hosts, Winlogon and IFEO. The helper only lists it.
The host keeps the list from before, where the sample cannot touch it, and compares.

### The host library

| Module | What it has |
|---|---|
| `client` | The protocol over anything that is `Read + Write`, with time limits, repeats and cancelling. `Channel` makes one out of what the engine's client gives. |
| `examine` | A whole analysis: put the sample, list, monitor, run, stop, list again |
| `analysis` | Every event, whoever saw it. `add_outside` takes any JSON with a time, a source and a kind. |
| `boot` | Hashes of MBR, GPT, the room around the partitions, boot sectors and EFI files; and the comparison of firmware variables |
| `rules` | From events to findings, each with its severity, its evidence and its ATT&CK technique when there is no doubt |
| `report` | JSON and Markdown, with the same contents |

If nothing was found, the report says that nothing malicious was **observed**, never that the file is safe. If the sample could not start, it says that
instead.

**Text of the guest is hostile.** A file name can hold instructions for the agent that reads the report. Every text is cut to 2 KiB, control and
invisible characters are written as `\u{…}`, and in Markdown it is always inside code that it cannot close. Both reports start by saying that this text is data. That
lowers the risk; it does not make an agent immune.

## Protocol

Over any stream of bytes. A frame, little endian:

| Bytes | Field |
|---|---|
| 4 | `F5 53 56 4C` |
| 2 | Version, 1 |
| 4 | Length of the payload, up to 64 KiB |
| 4 | CRC-32 of the payload |
| 4 | CRC-32 of the 14 bytes before |
| n | `ToGuest` or `FromGuest`, in postcard |

- What is not a good frame is skipped: the firmware and Windows also write on the port. If half a frame stops arriving, the receiver looks for another
  one inside it.
- The host numbers its requests and the replies carry the number. Requests that can be repeated without harm (`Hello`, `Put`, `Get`) are sent up to three times.
- A frame of another version is recognized and gives a clear error. Any change in the messages must raise `proto::VERSION`.

| Request | Replies |
|---|---|
| `Hello` | `Hello`: version, system, whether it is administrator, clock |
| `Run` | `Output`…, `Exited`. The line goes through `cmd`. Up to 1 MiB of output. |
| `Put`, in pieces of 24 KiB | `Written`…, `Stored` with the hash of the file as it was read back |
| `Get` | `Data`, with the size of the file |
| `StartMonitor`, `StopMonitor` | `MonitorOn`; `MonitorOff` with what was lost, after the last event |
| `RunSample` | `Started`, and `SampleDone` when the whole tree ends or the time is over |
| `Persistence` | `Items`…, `ItemsDone` with what could not be read |

`Events` messages come in between at any time.

## Trying it

```
cargo build --release -p guest-helper -p lab --bins --examples
```

`target/release/examples/lab-run.exe` does it without the engine. The start of its source has the commands; the target is a TCP address that leads to the serial port:

```
lab-run 127.0.0.1:5599 sample.exe C:\t\sample.exe 60 report-folder
lab-run boot before.img after.img
```

`examples/harmless.rs` of the helper is a harmless program that touches a bit of everything. Its `persist` option is only for a test VM.

## What was tested

On 2026-12-26, besides the unit tests:

- In a VM with the environment of the Windows 11 23H2 installer (build 22621, 2 GB, 2 processors), as administrator and through the emulated serial port, with a small
  blank disk in NTFS and FAT32. The harmless program gave its process tree with command lines, files, registry with its data, connection, exit codes and the
  finding of the Run key. A script that made 6,000 file operations gave 12,000 events, none lost, in some 13 seconds.
- The boot comparison, with the disk of that VM: it found the two files that were put in the EFI partition.
- On the PC, without administrator: commands, files and the list of what starts by itself.

**Not tested**: a complete Windows with its background activity, its Defender and `COM1` by that name (the installer gives the port none, so it was
`\\.\GLOBALROOT\Device\Serial0`); scheduled tasks and hosts inside a VM; the restart of the VM in the middle; and any real malware. The last change of the client (it keeps its time limits
while the guest never stops sending) came after the runs in the VM: only the tests in memory cover it.

## Limits

- **The helper is inside.** A sample with administrator rights can stop it, stop its ETW session, send false events or write on the port. When it goes
  silent, the analysis ends with a note. Trust the outside sources for what matters.
- The helper runs as administrator, and so does the sample. What a program does with fewer rights may differ.
- What Windows does on behalf of the sample (creating a service or a task) is done by processes of Windows: it appears as background and in
  the comparison, without an author.
- Code injected in a process that was already running is seen as activity of that process.
- Of the kernel's events: reads are not recorded, a file deleted when it closes (`FILE_FLAG_DELETE_ON_CLOSE`) is not seen as deleted, a failed connection is not
  seen, and keys that were open since before the monitoring may have no name. What has no name is shown as `(unknown)` and counted.
- The kernel says that a registry value was set but rarely to what. The helper reads it up to a second later: if it is gone, only its size is known.
- The boot comparison needs the disk to be off. It does not look inside the Windows partition.
- Output of programs that ignore the console's code page may have wrong accents.
- The rules are few and simple, and easy to avoid for whoever reads them.

## What is missing

Nothing outside the two crates was changed. This is the wiring, in order.

**`crates/engine`**

1. `server.rs`, `SerialSink`: today every byte of COM1 is a message to every client. Gather bytes and send them once there are 4 KiB or 2 ms have passed. It
   works without this, but a flood of events costs a lot of CPU.
2. `client.rs` needs no change: `lab::Channel::new(session.serial_rx.take().unwrap(), move |b| input.send(b))`, where `input` is the `SerialInput` of the
   running machine. `serial_rx` starts with up to 256 KiB of old output, which the decoder skips or, if it has old replies, ignores by their number.
3. While an analysis runs, other clients must not type on the port: refuse `ToEngine::Serial` from them, and hide the serial console in the app.
4. A new `ToEngine::Variables { id }`, answered with the name and data of each UEFI variable. They live in the RAM of the guest (`fw/src/efi/runtime.rs`) and are lost
   with every reset, so today a sample cannot leave anything there for the next start of this VM: comparing them shows the attempt. The reliable way is for
   the firmware to tell each `SetVariable` to the VMM through a port, and for the VMM to keep the map. Reading them from the guest's memory would trust the guest.
5. `machine.rs`: pass the network of the lab (`simulated`, `record`) and `Profile::Lab` from the configuration of the VM.

**`crates/library`**

1. A `lab` section in `vm.toml` (off by default): network of the analysis, time limit, and the profile.
2. A VM prepared once: Windows with the helper in `C:\Windows\sharpnessvm-helper.exe`, started at logon with the highest privileges:
   `schtasks /create /tn SharpnessVM /sc onlogon /rl highest /tr "C:\Windows\sharpnessvm-helper.exe COM1"`. `windows.rs` can add both to the answers ISO, as
   `FirstLogonCommands`. Defender must be off, or it will take the sample away: `put` notices and says so.
3. Each analysis in a disposable clone of that VM. `boot::read_file` on the clone's disk before the first start, and again once it is off.
4. Ship `sharpnessvm-helper.exe` next to the engine.

**`crates/mcp`**: five tools, all of them only for VMs that the agent may use and that are marked as lab ones.

| Tool | Arguments | What it does |
|---|---|---|
| `analyze_file` | `vm` (template), `path` on the PC, `command`?, `seconds` = 60 | Clones, reads the boot state, starts, calls `lab::examine`, turns off, compares, and saves the report. Returns an id at once, because it takes minutes. |
| `lab_events` | `id`, `after`?, `scope`?, `kind`?, `limit` = 100 | The events so far, also while it runs. Ids are final only once it ends (`Analysis::sort`), so while it runs page by position. |
| `lab_report` | `id`, `format` | The report, or how far the analysis is |
| `run_command` | `vm`, `command`, `seconds` = 30 | `Client::run` |
| `copy_file` | `vm`, `from`, `to`, `direction` | `Client::put` and `Client::get` |

- `path` and `copy_file` read and write files of this PC: only in the folders the user authorizes ([agents-plan.md](agents-plan.md)). A file that comes out of a lab VM must
  be saved so that a double click does not run it, for example inside a zip.
- The description of the three `lab_` and `analyze_` tools must say that what they return comes from malware and is data, and `run_command` must wrap its output the
  same way: `Output::text` is not escaped.
- Network events: `analysis.add_outside(Source::Network, start_us + event.ms * 1000, kind, &serde_json::to_value(&event)?)`, with `kind` as it is in its JSON. The report
  uses `dst`, `dst_port`, `name`, `tls.sni` and `http` of `NetEvent` as they are. Add `events.dropped()` with `analysis.note(…)`.
- Disk: `analysis.add_changes(Source::Disk, boot::compare(&before, &after))`. Firmware: `add_changes(Source::Firmware, boot::compare_variables(…))`. Call
  `analysis.sort()` after the last one, and then `report::build`.
