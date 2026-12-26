# SharpnessVM on Linux

The same app, engine, firmware and devices as on Windows, on KVM instead of Windows Hypervisor Platform.

## Build and install

You need an x86-64 PC with virtualization turned on in its BIOS, stable Rust with the `x86_64-unknown-none` target, a C compiler, pkg-config and these development files:

| Distribution | Packages |
|---|---|
| Debian, Ubuntu | `build-essential pkg-config libfontconfig-dev libfreetype-dev libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev` |
| Arch, CachyOS | `base-devel fontconfig freetype2 wayland libxkbcommon libxkbcommon-x11 libxcb` |
| Fedora | `gcc pkgconf fontconfig-devel freetype-devel wayland-devel libxkbcommon-devel libxkbcommon-x11-devel libxcb-devel` |

```sh
rustup target add x86_64-unknown-none
sh packaging/linux/install.sh            # builds, and adds SharpnessVM to your applications
sudo usermod -aG kvm "$USER"             # only if the installer says so; then log in again
```

`install.sh --remove` takes the program away and leaves the machines. To work on the project, build as on Windows: `cargo xtask` in `crates/firmware`, then `cargo build --release -p gui -p engine -p mcp`, and run `target/release/sharpnessvm-gui`.

At run time the app needs a Vulkan or OpenGL driver. Sound uses ALSA's default device (`libasound.so.2`), which PipeWire and PulseAudio provide through their ALSA plugin.

## What each part uses

| Part | Windows | Linux |
|---|---|---|
| Processors and memory | Windows Hypervisor Platform | KVM, with the IOAPIC in our own code |
| Clocks and timers for the guest | Hyper-V enlightenments | Hyper-V enlightenments and kvm-clock |
| Screen shared with the app | Section object | Sealed `memfd` |
| Engine, app and agents talk through | Named pipes | Abstract unix sockets that check the user |
| 3D (virgl) | WGL | EGL without a window |
| Speakers | WASAPI | ALSA |
| Every key for the guest | Keyboard hook | X11: keyboard grab. Wayland: `keyboard-shortcuts-inhibit` |
| Guest's pointer | Win32 cursor | X11 and Wayland cursors |
| Icon by the clock | Notification area | StatusNotifierItem (GNOME needs its AppIndicator extension) |

GNOME asks for permission the first time a machine takes the keyboard. On a desktop without `keyboard-shortcuts-inhibit` the machine gets every key except the combinations that the desktop keeps.

The malware lab needs `sharpnessvm-helper.exe`, a Windows program, next to the others: build it on Windows with `cargo build --release -p guest-helper` and copy it. The lab does not work on Linux yet: its engine has no sandbox there, and without one a VM of the lab does not start (see [security.md](security.md)).

## Tested, and not yet

Everything below ran inside WSL 2 on Windows 11, so KVM was nested and there was no real GPU.

| | |
|---|---|
| Alpine Linux: start, network, disks, pause, restart, turn off | Works |
| XFCE desktop with 3D | Works, drawn by the processor (llvmpipe) |
| Windows 11, installed on the Windows version of SharpnessVM | Starts and reaches the desktop |
| App on X11 (openbox) and Wayland (sway, WSLg) | Works: windows, keyboard, mouse, guest's pointer |
| AI agents (MCP) | Works |
| Sound to a real device | Plays at its pace through PulseAudio; nobody has listened to it yet |
| A PC started with Linux, a real GPU, GNOME and KDE | Not tested |
| The icon by the clock | Not seen working |
