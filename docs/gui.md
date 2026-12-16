# SharpnessVM GUI

`cargo build -p gui --release` produces `target/release/sharpnessvm-gui.exe` (release builds need `fxc.exe`
from the Windows SDK; set `GPUI_FXC_PATH` if it is not found).

VMs live in `%USERPROFILE%\SharpnessVM\<name>\vm.toml` (override the root with `SHARPNESSVM_HOME`).

Debug flags: `--fb-demo [--fb-seconds N]` framebuffer benchmark, `--selftest <vm>` start/type/stop check on the serial console,
`--selftest-screen <vm>` the same through the screen and the PS/2 keyboard (see below), `--autostart <vm>`, `--open-dialog`.

## Pantalla (guest screen + keyboard)

A running VM has two tabs: **Pantalla** (the Bochs/std-VGA framebuffer, see `docs/platform.md`) and **Consola** (COM1).
- `screen.rs` polls the `devices::display::Display` every 16 ms **only while the tab is visible**. The live framebuffer is
  compared in place first; a new `RenderImage` is built and uploaded (`paint_image` + `drop_image`, as in `fbdemo.rs`)
  only when pixels changed, and the picture follows mode switches (letterboxed, any size).
- Click the screen to capture the keyboard; keys go to the guest's i8042 as set 1 scancodes (`scancodes.rs`). Printable keys
  are matched by the character they produce, so a Spanish/Latin American host layout types the right characters into the
  guest's US keymap. Shift/Ctrl/Alt are tracked from modifier changes; everything is released when the view loses focus.
- **Mouse without capture**: the host cursor over the picture drives the guest's virtio-input absolute tablet (see
  `docs/platform.md`). `screen.rs` remembers the rectangle where `paint` drew the (letterboxed) picture, converts the position
  inside it to `0..32767` and sends `abs`; positions over the black bars are ignored. Left/right/middle buttons and the wheel
  (one notch per line, pixel deltas at 40 px) are forwarded; left click still focuses the screen for the keyboard. A button
  release is always forwarded, even after dragging out of the picture, so nothing sticks. The PS/2 mouse is untouched. A guest
  reset re-attaches the new tablet through `ScreenView::attach`, like the display and the PS/2 input.
- Not wired: host keys Windows reserves (Alt+Tab, Win...).
- `--selftest-screen <vm>`: boots the VM, waits for the login prompt on COM1 and for pixels on the screen, types `root`
  and an `echo PS2_OK_$((6*7)) > /dev/ttyS0` through the PS/2 keyboard, expects `PS2_OK_42` on the serial console, saves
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
