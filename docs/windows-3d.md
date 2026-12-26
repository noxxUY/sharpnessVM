# 3D acceleration for Windows 11 guests

Status on 2026-12-26: **not working yet**. The route is chosen, its riskiest assumption is tested, and the device work
is listed below. Windows guests still draw with the CPU. Linux guests keep OpenGL through virgl ([gpu.md](gpu.md)).
This is for normal VMs; malware lab VMs keep 3D off.

## Recommendation

Use UTM's `viogpu3d` driver **unchanged** in the guest, and write the host half for Windows ourselves.

UTM's driver sends Direct3D 11 and 12 calls to the host over a protocol called **Neptune**. On macOS and Linux the host
has to translate them to Metal or Vulkan. Our host is Windows, so it can hand them to the PC's own Direct3D.

- The driver exists for x64 and is signed by Microsoft, so by the signature a stock Windows 11 should accept it: no
  test mode, no certificate to buy.
- Direct3D 11 and 12 are what Windows itself and most Windows programs use. Direct3D 9 comes through D3D9On12.
- The work is in our code, in Rust or C on the host, instead of in a Windows kernel driver.

The price: Neptune is young, has open hangs on x64 Windows 10, and we found nobody running its host side on Windows.

```
guest app -> D3D11/12 runtime -> neptune_umd.dll -> ring in shared memory ----> Neptune host (to write)
                                 viogpu3d.sys -> virtqueue -> crates/gpu  ----> the PC's D3D11/D3D12 -> scanout
```

## What was run and what was only read

| | |
|---|---|
| **Run** | `guest/windows-gpu/loopback`: UTM's real guest encoder and host decoder, compiled with MSVC, against this PC's Direct3D (RTX 3060 Ti, driver 621.40). All checks pass |
| **Run** | Signature check of UTM's x64 v0.6 package. Nothing in it was executed |
| **Run** | `fetch.sh` from an empty directory; `build-driver.ps1` up to its report that the WDK is missing |
| **Read** | The driver, Mesa and virglrenderer sources at the commits below; the pull requests, issues and Microsoft pages |
| **Not done** | Building the driver, loading it in a VM, any frame from a Windows guest |

No VM was started. The driver refuses to start on a device without blob resources and context init, which ours lacks,
so a trial today would only show an error in Device Manager.

### What the loopback proves

Both halves run in one process and exchange the real bytes through memory buffers.

- D3D11: device, textures, views, shaders from DXBC, clear, draw and copy. The pixels are right: red, green, and blue
  where the shader discards. A triangle facing away is culled.
- D3D12: device, descriptor heap, and functions that return structures (the calling convention differs per compiler).
- 92 commands cut short and one naming an unknown object are refused.
- Windows replacements for what Linux does with dma-buf: a D3D11 texture shared between two devices by NT handle, and a
  D3D12 heap opened over a memory section and copied by the GPU.

It does **not** cover the shared-memory ring, fences, events, scanout, a D3D12 draw, DXIL shaders, or speed.

## The options

| Option | Gives | State | Signing | Work for us | Risk |
|---|---|---|---|---|---|
| **UTM Neptune** ([viogpu-wddm](https://github.com/utmapp/viogpu-wddm)) | D3D11, D3D12, D3D9 via D3D9On12; Vulkan if the host has Venus. No OpenGL driver ([#27](https://github.com/utmapp/viogpu-wddm/issues/27)) | v0.6, 2026-11-17, x64 and ARM64 | **Microsoft attestation** | Device features, and a Windows host for Neptune (the Unix one is about 12,500 lines plus generated code) | Medium: young, x64 less tested, new host |
| **viogpu3d on virgl** ([PR 943](https://github.com/virtio-win/kvm-guest-drivers-windows/pull/943)) | D3D10-level and OpenGL | Open, called dead by its participants; glitches, Electron windows black | None: test mode or our own | Least on the host (virgl exists), then maintain an abandoned driver and Mesa half | High: dead end |
| **Venus + DXVK/vkd3d in the guest** ([PR 1752](https://github.com/virtio-win/kvm-guest-drivers-windows/pull/1752), [1753](https://github.com/virtio-win/kvm-guest-drivers-windows/pull/1753)) | Vulkan, D3D by translation | Both closed unmerged 2026-12-06; tested on ARM64/macOS only | None | A Venus host on Windows, plus the driver | High |
| **[virtio-drivers-windows-rs](https://github.com/anonymix007/virtio-drivers-windows-rs)** | Venus now, Neptune planned | Active, interface unstable | Test-signed | Venus host | AGPL-3.0, and it refuses contributions made with an LLM |
| **VMware SVGA3D emulation** ([qemu-vmvga](https://github.com/qemus/qemu-vmvga)) | D3D9 and D3D11 | Works in QEMU over DXVK, per its README | Signed by VMware | A whole second GPU device and shader translator | Licence of VMware Tools outside VMware not confirmed |
| **Our own WDDM driver** | Whatever we write | Nothing | EV certificate and Microsoft account | Kernel driver, D3D user-mode driver and host | Highest |

Licences on the chosen route: driver BSD-3-Clause, user-mode driver and host MIT, generated protocol Apache-2.0. All
allow use and redistribution with their notices.

### Known problems of the chosen driver

- [#9](https://github.com/utmapp/viogpu-wddm/issues/9): x64 v0.4 on Windows 10, hangs with bug check 0x133. Open.
- [#14](https://github.com/utmapp/viogpu-wddm/issues/14): x64 v0.5 on Windows 10, the first D3D11 program freezes.
  Open. Neither report is about Windows 11.
- [#28](https://github.com/utmapp/viogpu-wddm/issues/28): bug check 0xD1 on ARM64. Also open: cursor, resume and
  two-adapter reports (#15, #18, #24, #31).
- The installer turns GPU preemption off and changes the GPU timeout mode for the whole guest.

One project, [vDx](https://github.com/gkoha/vDx), reports this driver version on Windows 11 x64 with an RTX 4060 over
Linux/KVM (Time Spy 2,663). That is a single developer's claim, which we did not verify.

## Signing, plainly

Windows 11 x64 loads a kernel driver only if Microsoft signed it, or if that Windows is in test mode.

- **UTM's package as published.** `viogpu3d.cat` is signed by *Microsoft Windows Hardware Compatibility Publisher* with
  the attestation usage, and its files by *Turing Software LLC*. Windows reports all of them valid. Nothing to buy.
  Changing one byte of the driver loses this.
- **A driver we build, on your own VM.** Inside the VM: Secure Boot off, `bcdedit /set testsigning on`, reboot. The
  desktop shows "Test Mode" and that Windows then accepts drivers signed with any test certificate. Free; fine for a
  test VM, not for other people. ([Microsoft](https://learn.microsoft.com/en-us/windows-hardware/drivers/install/the-testsigning-boot-configuration-option))
- **A driver we build, for other people.** An EV code-signing certificate, a Microsoft Hardware Developer Program
  account registered with it, and each version sent to Microsoft.
  [Attestation](https://learn.microsoft.com/en-us/windows-hardware/drivers/dashboard/code-signing-attestation) skips the
  lab tests, but is not a certification, does not cover Windows Server 2016 and later, and is not offered to the public
  through Windows Update. The [full route](https://learn.microsoft.com/en-us/windows-hardware/drivers/dashboard/driver-signing-offerings)
  means passing Microsoft's HLK tests. EV certificates were listed at roughly 290 to 690 dollars a year (search
  summaries, not quotes) and need a hardware token.

## What the host lacks

The PCI identity already matches the driver's INF (`1AF4:1050`, subsystem `1AF4:1100`, revision 01), and so do the MSI-X
vectors. Missing:

| Where | What |
|---|---|
| `crates/devices`, virtio transport | A shared-memory capability (`cfg_type` 8, 24 bytes, id 1) and a large 64-bit prefetchable BAR behind it |
| `crates/gpu`, features | `RESOURCE_UUID` (bit 2), `RESOURCE_BLOB` (3), `CONTEXT_INIT` (4) |
| `crates/gpu`, commands | `RESOURCE_ASSIGN_UUID` 0x010B, `RESOURCE_CREATE_BLOB` 0x010C, `SET_SCANOUT_BLOB` 0x010D, `RESOURCE_MAP_BLOB` 0x0208, `RESOURCE_UNMAP_BLOB` 0x0209, responses 0x1105 and 0x1106 |
| `crates/gpu`, contexts | The capset id in `CTX_CREATE`, and a separate fence order for each of 64 rings |
| `crates/gpu`, capsets | Neptune, id 7, wire format exactly 2 |
| `crates/virgl` | Command 49, `PIPE_RESOURCE_SET_TYPE`. The driver sends it before the copies that draw the GDI part of the desktop. Today it is refused, and that puts the context in error. It must open a texture that Direct3D created |
| New | The Neptune host: contexts, ring thread, object table, map and update, shared textures, events, fences |

**Security.** With this on, a guest chooses calls into the host's graphics driver. The Neptune host should run in its own
low-privilege process, so that a crash or a bug there does not take the VM or the app with it. The loopback's refusal
checks are a start, not a review: the host needs fuzzing before 3D is on by default.

## Steps, and what proves each one

1. **Wire format on Windows.** Proof: the loopback passes. *Done.*
2. **Device: blob resources, context init, shared-memory window.** Proof: unit tests for every new command, including
   bad sizes and overlapping maps; a Linux guest reports the features in `dmesg` and `escritorio-3d` still works.
3. **`SET_TYPE` in virgl** over a Direct3D texture. Proof: a test copies a D3D11 texture to a GL one and compares pixels.
4. **Neptune host process**: ring, events, fences, shared textures. Proof: the loopback runs through the real ring
   between two processes, adds a D3D12 draw with DXIL, and killing the process leaves the VM running.
5. **The driver starts.** In a copy of the Windows 11 VM, with UTM's signed package and no test mode. Proof: no error in
   Device Manager, `dxdiag` shows the driver and feature level, and the desktop draws.
6. **Real programs.** Proof: a D3D11 sample, Edge and an Electron program for an hour with no reset or blue screen, then
   D3D12; CPU use while moving windows compared with today's.
7. **An option in the VM's settings**, off by default, and never available in lab VMs. Proof: a test that a lab VM's
   device does not offer the features.
8. **Later:** OpenGL and Vulkan programs, which need Venus or a translation layer in the guest.

If step 5 fails because of a driver bug, we need to build the driver: test mode for us, and the certificate for others.

## Repeating it

```sh
sh guest/windows-gpu/fetch.sh <new directory>          # pinned sources, about 28 MB
powershell -File guest/windows-gpu/loopback/build.ps1 -Virgl <dir>/virglrenderer -Mesa <dir>/mesa -Out <build dir>
powershell -File guest/windows-gpu/build-driver.ps1 -Source <dir>/viogpu-wddm -Check
```

The scripts install nothing. `build-driver.ps1` is **untested past its check**, because this PC has no driver kit.

| Tool | This PC |
|---|---|
| Visual Studio 2022 with C++ (MSVC 14.44), Windows SDK 10.0.26100, CMake, Ninja, Python | Yes |
| Windows Driver Kit 10.0.26100, for `viogpu3d.sys` | No. As NuGet packages it is about 323 MB to download (WDK 111, SDK 160 and 52); that form is not tried here |
| Meson, bison, flex, for Mesa's Direct3D half | No. Small, but the list comes from reading and may be incomplete |

| Pinned | |
|---|---|
| `utmapp/viogpu-wddm`, `neptune` | `d25bb08c4a9cfb034f4db9ea9e2982a8be02e86b` |
| `utmapp/virglrenderer`, `macos-next` | `dd0652b13e589c4c124ea79123a3adcd85173f4f` |
| `utmapp/mesa`, `neptune` | `68b837cda82b83e4778f60dc40b471b0545ea9c3` |
| `viogpu3d-x64-signed.zip`, v0.6, 1,852,915 bytes | SHA-256 `0e7aa5d17daeba5a8c2d0859c2651e8146fefe358680ca4686a747ae8afdb717`, equal to GitHub's digest |

## What needs the user

- **Now: nothing.** Steps 2 to 4 are our code.
- **Step 5:** free memory and disk for a copy of the Windows VM. This PC had 1 to 3 GB of RAM free and 43 GB of disk, so
  other programs must be closed.
- **Only if we must change the driver:** permission to install the WDK, and to give it to others, the EV certificate and
  a Microsoft account in the name of a person or company.

## Not confirmed

- That the signed package loads in our VM. The signature says it should.
- That the x64 hangs of #9 and #14 are fixed, or absent, on Windows 11.
- Speed. There is no measurement of Neptune on a Windows host.
- How AMD and Intel drivers behave on the host. Only one NVIDIA card was used.
- VMware's terms for its driver outside VMware products, and the size of the EWDK.
