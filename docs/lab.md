# Malware analysis lab

Runs a program in a VM, records what it does, and turns that into findings and a report for a person or an AI agent. This page is about its core:
`crates/guest-helper` and `crates/lab`. The network is in [lab-network.md](lab-network.md) and the hardware in [lab-profile.md](lab-profile.md).
An AI agent uses it through the [MCP server](mcp.md). The app has no window for it yet.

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

**Not tested**: scheduled tasks and hosts inside a VM; the restart of the VM in the middle; and any real malware.

**From end to end**, on the same day, through `sharpnessvm-mcp` and the real engine. With an Alpine Linux as the template: the copy, the analysis profile with a SATA disk, the exclusive serial port (another client got only the notice), ending early with `stop_vm`, the disk
comparison, the report, and the deletion of the copy. In the template, a DNS query and an HTTP request to a made-up name were answered and recorded. Alpine has no helper,
so no sample ran there.

With an installed Windows 11 Pro 23H2 (build 22631, 2 GB, 4 processors) as the template: the steps of *Using it* by hand, `SETUP.CMD` included; Defender still off and the
helper answering after a restart, as administrator; `run_command`; `copy_file` both ways, with the same hash; and `analyze_file` with the harmless program and a `curl` to a
made-up name. In about a minute it gave the report: the process tree, the files, the Run key with its value (high) and the request `GET http://evil-c2.test/gate.php`, seen from
inside and from outside and attributed to the sample. There were 2,828 events, none reported lost, 147 of them of the sample. The VM shut down when asked, and the copy was deleted.
In that analysis the disk of the copy was a hard link to the one of the template, for lack of space on the PC: a real copy of a disk of Windows (some 14 GB) was not timed.

It also showed that Windows talks a lot on its own: the network section and the indicators of the report have its servers and its multicast mixed with those of
the sample. Look first at what says *by the sample*. The EFI partition changes in every start, and is reported as information.

## Limits

- **The engine is locked in, on Windows.** It reaches neither the files nor the network of the user, and a VM of the lab does not start without that. [security.md](security.md) says what is left to an attacker
  that takes it over. On Linux there is no such sandbox yet, so a VM of the lab does not start.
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

## Using it

**Prepare a template, once.** It has to be a Windows with SATA disks, as `create_vm` and the app make it, with internet until now if it needed to download anything.

1. Shut it down and run `sharpnessvm-mcp --home <folder of the VMs> lab <VM>`. It adds the `[lab]` section to its `vm.toml` and a DVD with the helper.
   From then on that VM has no real network.
2. Turn it on. In Windows Security, turn off **Tamper Protection** and real-time protection by hand: Windows lets no program do it.
3. Run `SETUP.CMD` of the DVD as administrator. It copies the helper to `C:\Windows`, starts it at logon with a scheduled task, makes the user log on alone (its
   account must have no password), keeps Windows from sleeping and turns Defender off with a policy.
4. Restart, check that Defender is still off, and shut down.
5. To let agents use it: settings of the VM → Agents. And write the folder with the samples in `agent-folders.txt` ([mcp.md](mcp.md)).

```toml
[lab]
template = true   # each analysis runs in a copy of this VM
network = true    # the simulated internet; false = no network at all. There is no way to a real one
seconds = 60      # how long a sample is watched, if the analysis does not say it
seed = 1          # which invented PC it says it is
```

**Analyze.** `analyze_file` copies the template without its DVDs, reads the boot state of the copy, turns it on, waits up to 10 minutes for the helper, runs the
sample, presses the power button (and cuts the power after a minute), compares the disk, and deletes the copy, also if something fails. Reports stay in
`.lab/<id>` of the folder of the VMs until somebody deletes them: `report.md`, `report.json`, `events.json`, `network.jsonl` and `network.pcap`. While it runs, `screenshot` with the id shows the VM, and
`stop_vm` ends it early with a report of what it saw.

To look by hand, use `clone_vm` on the template (the copy is of the lab too), `start_vm`, `copy_file` and `run_command`.

If the program of the agent ends in the middle, there is no report. The engine turns the VM off as with any other of an agent, and the next agent that connects deletes the copy.

## What is missing

- **Firmware variables.** `boot::compare_variables` has nobody to give it the variables, and every report says that they were not compared. They live in the
  RAM of the guest (`fw/src/efi/runtime.rs`) and are lost with every reset, so a sample cannot leave anything there for the next start of this VM; comparing them would only show
  the attempt. The reliable way is for the firmware to tell each `SetVariable` to the VMM through a port, and for the VMM to keep the map. Reading them from the guest's memory would trust the guest.
- **TODO: a template that prepares itself.** `windows.rs` could put the helper in the answers ISO and the lines of `docs/windows/lab-setup.cmd` in `FirstLogonCommands`. What is not
  solved is Defender: Tamper Protection ignores the policy, so it would have to be turned off before the first start of Windows. Until then, the steps above.
- **The app** shows a notice in the console while an analysis has it, but has no place to mark a VM as a lab one, authorize folders or read a report.
- **An installed Windows with the engine in its sandbox** has not been run yet, only Alpine. And the sandbox makes an escape harder, not impossible: read
  [security.md](security.md) before using anything dangerous.
