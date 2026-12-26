# SharpnessVM for agents: plan

Agreed with the user on 2026-12-25. Follows `PLAN.md` (the first week).

**Goal:** the VM made for agents. An AI agent creates virtual machines and uses their desktop like a person does, through a built-in MCP server. The user watches it live, can take control, and everything can be undone.

MCP servers already exist for VirtualBox, Hyper-V, QEMU and Parallels, so having MCP is not enough to stand out. What is ours is the combination: a screen map for agents, going back with the programs still open, shared control and GPU, on our own virtualizer.

## The user's decisions

| Topic | Decision |
|---|---|
| Audience | Developers who use agents (Claude Code, Codex, Cursor) |
| Priority | The agent uses a full desktop |
| Guests | Linux and Windows from the first version |
| Interaction | Screen, keyboard and mouse, plus a helper installed in the guest. Without the helper, it still works through the screen |
| What the agent sees | A picture plus a list of numbered elements that the user does not see |
| When the window closes | The VMs keep running in the background, with a tray icon |
| Control | Live. If the user touches the mouse or the keyboard, the agent stops until control is given back |
| Access to VMs | Free for those the agent creates; with the user's permission for the others |
| Permissions inside | Administrator in the VMs it created |
| Where VMs come from | Templates that are cloned. Linux: Debian with a light desktop. Windows: built on the user's PC from their ISO, not distributed. The user's own ISO is accepted too |
| When it finishes | The VM is turned off and kept, with a notice and easy cleanup. The agent can ask for a disposable one |
| Going back | With the whole state, RAM included. On by default in agent VMs, with 3D optional. Both together, later |
| Network | Per VM: safe internet (default, with no access to the PC or the local network), local network, or isolated |
| Files | Only through folders the user authorizes |
| Record | Timeline with actions and screenshots, only on the PC, and it can be deleted |
| 3D in Windows | After the MCP and before publishing |
| Release | Open source and free. No date: the user decides |
| Final demo | The agent tests an app on Linux and Windows, finds a bug, goes back and leaves a report with screenshots |

## Technical decisions

- The engine is a separate process. The window, the command line and the MCP server are its clients.
- Everything is local: the MCP server is not exposed to the internet or the network.
- Only the user can widen permissions (network, folders, other VMs). The agent has no tool to do it.
- While the user has control, the agent receives neither screen nor keys, and the timeline does not store them either.
- A single agent drives each VM at a time.
- Free RAM is checked before starting a VM. If there is not enough, the agent gets a clear error.
- The content of the VM (screen, text, files) is not trusted by the engine or by the permissions.
- The map comes from the guest's accessibility (UI Automation on Windows, AT-SPI on Linux). Where it is missing, the text is read from the picture. The marks are drawn only on the copy the agent receives.
- A "Connect agent" button sets up Claude Code, Codex or Cursor.
- Few tools: create, clone, turn on, turn off, look, click, type, run commands, copy files, save a point and go back.

## Stages

| Stage | What is done | It is ready when |
|---|---|---|
| 0. Stable base | Stable Windows and pending changes saved | Windows starts, is used and shuts down without blue screens, and Linux still works |
| 1. Separate engine | VMs in the background and a tray icon. Small trial of saving and restoring RAM | The window is closed, the VM goes on, and it reopens where it was. We know whether stage 6 is viable |
| 2. Basic MCP ([done](mcp.md)) | Create, turn on, look, click and type, with permissions and a safe network | Claude Code opens a program on Linux and on Windows using only the screen |
| 3. Templates and helper | Fast clones, commands and authorized folders | The agent clones a VM, installs an app and returns a file |
| 4. Map for agents | Numbered elements and a notice of what changed | It completes the same tasks with fewer mistakes than with the picture alone |
| 5. Live view | The agent's cursor, taking control, and the timeline | The user touches the mouse, the agent stops, and it continues when control is given back |
| 6. Going back | Save and restore everything, RAM included | It returns with the same programs open, on Linux and Windows |
| 7. Full demo | The final demo from end to end | It works several times in a row, without help |
| 8. 3D in Windows | Adapt a driver (starting point: viogpu3d) and solve the signing | A 3D app uses the host's card from Windows |
| 9. Release | Installer, security review, documentation and license | The user decides the date |

## Risks

1. **RAM (stage 6):** the exact state of vCPUs, clocks, interrupts and devices has to be saved. That is why it is tried in stage 1. Result: it is viable with Linux and with Windows 11; saving the state of the devices is still missing ([details](ram-state.md)).
2. **3D in Windows (stage 8):** viogpu3d is experimental and the versions found are for ARM64. Distributing it needs Microsoft's signature, which requires an EV certificate. If that fails, the user chooses between waiting and publishing without it.
3. **RAM of the development PC:** about 15 GB. If Linux and Windows do not fit at the same time, the demo tries them one by one.

## Outside this plan

GPU passthrough and hiding that it is a VM (separate requests, in T-16), Vulkan in the guest, remote or cloud use, and other host systems.
