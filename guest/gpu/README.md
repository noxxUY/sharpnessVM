# Graphical Alpine guest for virtio-gpu / virgl

`build.sh` makes `vms/alpine-gpu.img`: an installed, persistent Alpine Linux 3.25 that boots straight into a desktop with a
panel, a menu, a terminal and Firefox. It is the guest that `docs/gpu.md` is tested and shown with. It also works with the plain
Bochs display: without 3D, the desktop and OpenGL run in software.

**This is a local test VM with public passwords:** `sharp` / `sharp` (the desktop user, logged in automatically) and `root` / `root`.
Do not forward its ports to a network.

## Build

As root in WSL (Ubuntu 24.04), from Git Bash:

```sh
MSYS_NO_PATHCONV=1 wsl -d Ubuntu-24.04 -u root -- bash /mnt/c/Users/noxx/Desktop/sharpnessd/guest/gpu/build.sh
```

An optional argument is the output file. The VM must be off. The work happens in `/var/tmp/sharpnessvm-gpu` (`WORK=` changes it), which
also caches downloads, packages and the glmark2 build; delete it to start from nothing. Missing WSL tools (`mtools`, `dosfstools`...)
are installed with apt.

- The Alpine minirootfs and the glmark2 source are pinned by SHA-256 in `build.sh`. glmark2 is the upstream tag `2023.01`
  (commit `42e3d8fe3aa88743ef90348138f643f7b04a9237`).
- Packages come from the official `v3.25` `main` and `community` repositories with signature checking on. They are the newest of that branch
  on the day of the build, so two builds can differ in patch versions; `installed-packages.txt` in the work directory is the list for
  the last build.

## Run

```powershell
target\release\sharpnessvm.exe run --disk vms\alpine-gpu.img --mem 2G --cpus 4 --boot-timeout 300
```

Add `--gpu` for virtio-gpu, `--resolution 1280x800` for another screen size. The terminal is the serial console: log in as `root`.

## What is inside

| Part | Choice |
|---|---|
| Disk | GPT: 256 MiB FAT32 ESP mounted on `/boot` (kernel, initramfs, `sharpnessvm/boot.toml`), rest ext4 `/`. `apk upgrade` therefore also updates the kernel that the firmware loads |
| Kernel | `linux-virt`: it ships `virtio-gpu`, `bochs`, `virtio_input` and `evdev` as modules, so `linux-lts` is not needed |
| Graphics | Mesa (`mesa-dri-gallium`, which has `virgl` and `llvmpipe`), eudev, seatd |
| Desktop | labwc (Wayland, wlroots) with XWayland, XFCE panel, menu, desktop, terminal and file manager; Firefox |
| Tests | `mesa-utils`, `mesa-demos`, `kmscube`, glmark2 in `/usr/local/bin` (wayland, drm, gbm and x11, each for OpenGL and OpenGL ES) |
| Keyboard, time | US layout, UTC |

Start: init → agetty logs `sharp` in on tty1 → `~/.profile` → `/usr/local/bin/sharp-desktop` → labwc → `~/.config/labwc/autostart`.
If there is a render node, labwc starts with OpenGL; when that fails (or there is none) it starts with the software renderer
`pixman`. `/etc/default/sharp-desktop` forces one or the other. The log is `/run/user/1000/desktop.log`.

Keys: Ctrl+Alt+T terminal, Win+R run a program, Print saves a screenshot in the home directory, right click on the desktop for a menu.
The menu also has "Shut down", "Restart", "3D benchmark" and "3D information".

## Testing OpenGL from the serial console

As `root`:

```sh
gltest                 # DRM driver, renderer strings, and whether 3D acceleration is on
gltest bench           # the same + a short glmark2 in a desktop window
gltest full            # the same + the complete glmark2
gltest drm             # short glmark2 straight on the screen; stops the desktop and brings it back
gltest kmscube         # 10 seconds of spinning cube, likewise
gltest shot /tmp/s.png # screenshot of the desktop
```

With 3D the renderer string contains `virgl`; without it, `llvmpipe`.

`as-desktop` runs any program inside the desktop session of `sharp`, with the right user, `XDG_RUNTIME_DIR=/run/user/1000`,
`WAYLAND_DISPLAY` and `DISPLAY`:

```sh
as-desktop glxinfo -B
as-desktop es2_info
as-desktop glmark2-es2-wayland -b terrain:duration=10
as-desktop firefox https://get.webgl.org
```

`glmark2-es2-drm` and `kmscube` need the screen for themselves. By hand:

```sh
touch /run/desktop-off; pkill -x labwc   # the desktop stays off while the file exists
glmark2-es2-drm --visual-config red=8:green=8:blue=8:alpha=0
kmscube                                  # Ctrl+C ends it
rm /run/desktop-off
```

The `--visual-config` matters: the screens of `bochs` and `virtio-gpu` have no alpha channel, and glmark2 picks one that has by default.
glmark2 also chooses the largest mode of the monitor, not the current one.
