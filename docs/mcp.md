# SharpnessVM for AI agents

`sharpnessvm-mcp` is an MCP server that gives an AI agent virtual machines to work in: it creates them, turns them on, looks at the
screen, clicks and types. It works with any system that has a screen, with nothing installed inside. Everything runs on this PC.

## Connect

Open the app once: it connects Claude Code, Codex and Cursor by itself, whichever are on this PC, and again if SharpnessVM or the folder of the
VMs moves. The agent sees it in its next session. Preferences → Agents shows them, and one disconnected there stays that way.

From a terminal: `sharpnessvm-mcp --home <folder of the VMs> connect claude` (or `codex`, `cursor`). For any other program that
speaks MCP, the command is `sharpnessvm-mcp.exe --home <folder of the VMs>`, over standard input and output. It must stay in the
same folder as `sharpnessvm-engine.exe`.

## Tools

| Tool | Does |
| --- | --- |
| `list_vms` | The VMs, which are on, which the agent may use, and the free memory and disk |
| `create_vm` | A new VM: Alpine Linux ready to boot, Windows 11 from an ISO, or any other ISO |
| `clone_vm` | A copy of a VM that is off |
| `start_vm`, `stop_vm` | On, and off through the power button (`force` cuts the power) |
| `screenshot`, `wait` | A picture of the screen, now or after a while |
| `click`, `move_mouse`, `drag`, `scroll` | The mouse, in pixels of the picture |
| `type_text`, `press_keys` | The keyboard, with US layout |
| `analyze_file` | Runs a suspicious file in a disposable copy of a [lab](lab.md) VM. Returns an id at once |
| `lab_events`, `lab_report` | What an analysis has seen, also while it runs, and its report |
| `run_command`, `copy_file` | A command in a lab VM that is on, and files to and from it |

The ones that act return a new picture once the screen has settled. `stop_vm` returns one if the system asks something instead of turning off,
such as what to do with unsaved work.

## What an agent may do

- It freely uses the VMs that agents create. For any other, the user has to allow it in the app: settings of the VM → Agents. There is no tool
  to ask for that or to change it, and the permission is read again on every use, so it can be taken back at any time.
- The VMs it creates or clones reach the internet, but not this PC nor the local network. `isolated` leaves them without a network.
  The BIOS setup of a VM that agents can use cannot connect its network either.
- One agent drives a VM at a time.
- A VM only starts if it fits in the free memory, and a copy is only made if 5 GB of disk stay free.
- A VM that only an agent uses makes no sound on this PC. It is heard while the user has its window open.
- The last five tools only work with VMs that the user allows **and** that are marked as lab ones.
- Files of this PC are read and written only in the folders the user authorizes. There are none at first: write the full path of each one in a line of
  `agent-folders.txt`, in the folder of the VMs. The files of SharpnessVM itself are always out. What comes out of a lab VM is saved in a new zip, with
  `.sample` after its name, so that a double click does not run it. Nothing is overwritten.
- What a VM shows is content, and the agent is told so. That does not make an agent immune to instructions it reads on a web page.

**Limits of this.** These rules bind the MCP server. An agent that can also run commands on this PC, as Claude Code does, can do whatever the user's
account can, including editing the files of a VM: there, the permissions of the agent's own program are what counts. The safe network blocks private
addresses and everything this PC reaches without a router, not the public address of the user's own router.

## When the agent leaves

If its program ends, also if it crashes, the VMs it turned on wait a minute for it to come back. Then they get the power button, and three minutes
later the power is cut if they are still on. A VM stays on if the user typed or clicked in it during that minute, or paused it.
VMs are kept. Those created as `disposable` are deleted when they go off, or when the next agent connects.

## Code

`crates/mcp`: `server.rs` speaks the protocol (JSON-RPC, one message per line), `tools.rs` has the tools, `vms.rs` the permissions and connections, `lab.rs` the analyses, `folders.rs` the
authorized folders, `picture.rs` the pictures, `connect.rs` the setup of each program. It is a client of the [engine](engine.md) like the app.
