# SharpnessVM GUI

`cargo build -p gui --release` produces `target/release/sharpnessvm-gui.exe` (release builds need `fxc.exe`
from the Windows SDK; set `GPUI_FXC_PATH` if it is not found).

VMs live in `%USERPROFILE%\SharpnessVM\<name>\vm.toml` (override the root with `SHARPNESSVM_HOME`).

Debug flags: `--fb-demo [--fb-seconds N]` framebuffer benchmark, `--selftest <vm>` start/type/stop check on the serial console,
`--selftest-screen <vm>` the same through the screen and the PS/2 keyboard (see below), `--selftest-menu <vm>` the firmware boot
menu through the PS/2 keyboard, `--selftest-snapshot <vm>` pause/resume + live snapshot + restore (see below),
`--autostart <vm>`, `--open-dialog`.

## Aceleración 3D

"Aceleración 3D" (`gpu = true` in `vm.toml`) gives the VM a virtio-gpu with OpenGL on the host's GPU (`docs/gpu.md`). It is on by default for
VMs created in the dialog, and can be switched while the VM is off. VMs created before keep their setting (off). The status line shows "3D"
when the host's OpenGL is in use. `--autostart <vm>` opens the program with that VM already running. Screenshot: `docs/screenshots/gui-3d-desktop.png`.

## Pausar y snapshots

- **Pausar / Reanudar:** every vCPU thread parks between exits (`VmControl::pause` waits until all are parked) and the
  guest clocks are frozen with `WHvSuspendPartitionTime`, so the guest does not see the pause as lost time. The CLI does
  the same with Ctrl+A P.
- **Snapshot:** a named copy of every writable disk under `<vm>\snapshots\<id>\` (`library::snapshot`). Copies are sparse
  (all-zero 1 MiB chunks are skipped). A running VM is paused for the copy and resumed after it; only disks are saved,
  not RAM, so a live snapshot is what the disk holds after a power cut at that moment.
- **Restaurar:** only with the VM off. Each disk is copied to `<disk>.restoring` and renamed over the original. A running
  VM opens its disks without `FILE_SHARE_DELETE`, and restore first tries an exclusive open of every disk, so it refuses
  disks in use before changing anything.
- `--selftest-snapshot <vm>` (the VM needs a writable data disk as its second disk): logs in on COM1, writes `SNAP_MARK_A`
  to `/dev/vdb`, pauses and resumes, takes a live snapshot, writes `SNAP_MARK_B`, stops, restores and checks that the
  data disk starts with `SNAP_MARK_A` again. Screenshot: `docs/screenshots/gui-snapshots.png`.

## Pantalla (guest screen + keyboard)

A running VM has two tabs: **Pantalla** (the Bochs/std-VGA framebuffer, see `docs/platform.md`) and **Consola** (COM1).
- `screen.rs` polls the `devices::display::Display` every 16 ms **only while the tab is visible**. The live framebuffer is
  compared in place first; a new `RenderImage` is built and uploaded (`paint_image` + `drop_image`, as in `fbdemo.rs`)
  only when pixels changed, and the picture follows mode switches (letterboxed, any size).
- **Keyboard capture** (like VirtualBox). Click the screen: while it has keyboard focus, its tab is showing and this program's window
  is in the foreground, a Windows low-level keyboard hook (`WH_KEYBOARD_LL`, `hook.rs`, on its own thread with its own message loop)
  swallows every key and sends it to the guest's i8042 with its **hardware scancode** (`KBDLLHOOKSTRUCT.scanCode`, `E0` for extended
  keys; set 1). That includes Alt+Tab, the Windows keys, Ctrl+Esc, Alt+Esc and Alt+F4: they go to the guest while captured. Ctrl+Alt+Del
  is handled by Windows below the hook and cannot be captured. **Right Ctrl is the host key**: pressed and released on its own it drops
  keyboard focus (releases the capture) and is never sent to the guest; used together with another key it only drops that key.
  The hook is removed (and every key the guest holds is released) when focus is lost, the tab changes, another program comes to the
  foreground, the VM stops or resets, and in `Drop`/the panic hook; Windows also removes it if the process dies. The status line
  says "teclado y teclas del sistema capturados · Ctrl derecho para soltar". The decisions (which keys are swallowed, the host key,
  releases of keys that were down before the capture) are in `hostkeys.rs`, without Win32, and unit-tested. Because the guest gets
  physical keys, the guest's own keymap decides the characters (the host keyboard is US, layout 0409).
- Fallback without the hook (install failed, status says so): keys from GPUI go to the guest as set 1 scancodes by name
  (`scancodes.rs`); printable keys are matched by the character they produce, so a Spanish/Latin American host layout still types the
  right characters into a US-keymap guest. This path also types the self-tests' text. Shift/Ctrl/Alt are tracked from modifier changes;
  everything is released when the view loses focus.
- **Resolution**: the picture follows mode switches of any size (the guest may switch at run time). Each new mode replaces the picture
  and the old `RenderImage` goes to `drop_image` on the next paint, so images do not pile up in the atlas. The pointer mapping uses the
  rectangle where the last paint drew the (letterboxed) picture, so it stays right across mode changes. The size the VM starts in is
  the `resolution` of `vm.toml` (see `docs/platform.md`).
- **Mouse without capture**: the host cursor over the picture drives the guest's virtio-input absolute tablet (see
  `docs/platform.md`). `screen.rs` remembers the rectangle where `paint` drew the (letterboxed) picture, converts the position
  inside it to `0..32767` and sends `abs`; positions over the black bars are ignored. Left/right/middle buttons and the wheel
  (one notch per line, pixel deltas at 40 px) are forwarded; left click still focuses the screen for the keyboard. A button
  release is always forwarded, even after dragging out of the picture, so nothing sticks. The PS/2 mouse is untouched. A guest
  reset re-attaches the new tablet through `ScreenView::attach`, like the display and the PS/2 input.
- `--selftest-menu <vm>`: for a VM whose disk has several boot entries and a long `boot_timeout_ms` (build one with
  `sharpnessvm-disk alpine-image ... --entry "second;Title;cmdline"`; `create ... --entry` does the same for a kernel/initrd disk). Waits for the menu on COM1 and for pixels on the screen, saves
  `docs/screenshots/gui-boot-menu-1.png` / `guest-boot-menu-1.png`, presses Down through the screen's PS/2 path, waits for the selection to move
  to entry 2, saves `...-2.png`, presses Enter and expects the kernel's command line to be the second entry's (`MENU_OK`). The test disk's second entry adds
  `video=Virtual-1:1024x768` while the VM is configured for 1280x720, so the menu (firmware) is 1280x720 and Linux then switches the screen
  to 1024x768: the test checks that the view follows that run-time mode switch (`MODE_SWITCH_OK`) and saves `...-mode-switch.png`.
- `--selftest-screen <vm>`: boots the VM, waits for the login prompt on COM1 and for pixels on the screen, types `root`
  and an `echo PS2_OK_$((6*7)) > /dev/ttyS0` through the PS/2 keyboard, expects `PS2_OK_42` on the serial console (the screen must be in the VM's configured resolution), saves
  `docs/screenshots/gui-pantalla.png` (this window, via `PrintWindow`) and `guest-screen.png` (framebuffer), then makes the
  guest scroll its console for 8 s and prints fps and per-frame costs. Before that it checks the mouse path: the guest
  reads 5 events from `/dev/input/event1` and reports them on COM1; the test moves the pointer to the centre of the painted
  picture and clicks through the same functions the mouse handlers call, and expects `ABS_X`/`ABS_Y` = 16383/16384 and `BTN_LEFT` down
  (`POINTER_OK`). It does not touch the real cursor.


## Framebuffer prototype (1024x768 BGRA, 60 fps producer, `paint_image` + `drop_image`)

Release build, 65 s, 144 Hz display: see `docs/fb-demo-measurements.log`.
- 60 unique frames/s shown; window repaints at the display rate (144/s) reusing the cached atlas tile.
- Per new frame: copy 3 MiB + build `RenderImage` ~0.4 ms, `paint_image` (atlas upload) ~0.25 ms, worst ~3 ms.
- Process CPU ~20 % of one core including the fake-content producer thread (~1.4 ms/frame).
- Working set flat at ~93 MB for the whole minute (no growth), so `drop_image` frees the atlas textures.

### Measurements (release, `--selftest-screen`, 1024x768, 2 vCPU, guest scrolling its console in a loop)

- 8 s run: 242 unique frames shown ≈ 30 fps (the guest's own scroll rate with a software framebuffer console; the
  GUI polls at 60 Hz and showed every change it saw). Static prompt: 0 frames built, the timer only does a compare.
- GUI cost per new frame: compare + copy + build ≈ 0.6 ms, `paint_image` ≈ 0.18 ms.
- Whole process CPU ≈ 80 % of one core during the loop, which is dominated by the busy vCPU threads (the VM runs in-process).
- Disk check (guest `dd iflag=direct`, 4 vCPU): 4 parallel 4K readers ≈ 12.3k IOPS and 1 GiB sequential 1 MiB reads ≈ 0.6 s,
  identical with and without the display (`--no-display`).
