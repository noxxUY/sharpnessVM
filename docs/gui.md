# SharpnessVM GUI

`cargo build -p gui --release` produces `target/release/sharpnessvm-gui.exe` (release builds need `fxc.exe`
from the Windows SDK; set `GPUI_FXC_PATH` if it is not found).

VMs live in `%USERPROFILE%\SharpnessVM\<name>\vm.toml` (override the root with `SHARPNESSVM_HOME`).

Debug flags: `--fb-demo [--fb-seconds N]` framebuffer benchmark, `--selftest <vm>` start/type/stop check,
`--autostart <vm>`, `--open-dialog`.

## Framebuffer prototype (1024x768 BGRA, 60 fps producer, `paint_image` + `drop_image`)

Release build, 65 s, 144 Hz display: see `docs/fb-demo-measurements.log`.
- 60 unique frames/s shown; window repaints at the display rate (144/s) reusing the cached atlas tile.
- Per new frame: copy 3 MiB + build `RenderImage` ~0.4 ms, `paint_image` (atlas upload) ~0.25 ms, worst ~3 ms.
- Process CPU ~20 % of one core including the fake-content producer thread (~1.4 ms/frame).
- Working set flat at ~93 MB for the whole minute (no growth), so `drop_image` frees the atlas textures.
