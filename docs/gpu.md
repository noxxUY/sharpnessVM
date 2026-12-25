# GPU acceleration: design and contracts

Guest OpenGL runs on the host GPU through **virtio-gpu + virgl**. The guest needs nothing custom: the kernel's
`virtio-gpu` DRM driver and Mesa's `virgl` Gallium driver. Everything on the host is Rust (no virglrenderer DLL);
`virglrenderer` (MIT) is the reference for behaviour, and files that port its logic say so in their header.

```
guest app -> Mesa virgl -> virtio-gpu.ko -> [virtqueue] -> crates/gpu (device, GPU thread)
          -> crates/virgl (command stream -> OpenGL 4.x, WGL) -> crates/tgsi (TGSI -> GLSL)
scanout:  GL texture -> async PBO readback -> devices::display::Scanout -> GPUI
```

| Crate | Owns |
|---|---|
| `crates/tgsi` | Parse TGSI text, emit GLSL for a given shader key. Pure: no GL, no `unsafe` |
| `crates/virgl` | `Renderer`: contexts, resources, command decoder, caps, fences, readback, WGL context. No virtio knowledge |
| `crates/gpu` | virtio-gpu device + VGA boot display in one PCI function (`1af4:1050`, class 03/00), GPU thread |

## `virgl` API (contract)

`Renderer` is `!Send`: one host thread creates it and makes every call (the GL context stays current there).

```rust
pub struct IoVec { pub ptr: *mut u8, pub len: usize }          // guest RAM, valid until detached
pub struct ResourceCreate { pub target: u32, pub format: u32, pub bind: u32, pub width: u32, pub height: u32,
    pub depth: u32, pub array_size: u32, pub last_level: u32, pub nr_samples: u32, pub flags: u32 }
pub struct Box3 { pub x: u32, pub y: u32, pub z: u32, pub w: u32, pub h: u32, pub d: u32 }
pub struct Transfer { pub level: u32, pub stride: u32, pub layer_stride: u32, pub offset: u64, pub region: Box3 }
pub struct Readback { pub res: u32, pub width: u32, pub height: u32, pub tag: u64 }

impl Renderer {
    pub fn new() -> Result<Self, Error>;                       // hidden window + WGL core context, high-performance GPU
    pub fn gl_info(&self) -> &str;                             // "NVIDIA ... / 4.6.0", for logs and the UI
    pub fn capsets(&self) -> Vec<(u32 /*id*/, u32 /*max_version*/, u32 /*size*/)>;  // VIRGL=1, VIRGL2=2
    pub fn capset(&self, id: u32, version: u32) -> Vec<u8>;
    pub fn ctx_create(&mut self, ctx: u32, name: &str) -> Result<(), Error>;
    pub fn ctx_destroy(&mut self, ctx: u32);
    pub fn ctx_attach_resource(&mut self, ctx: u32, res: u32);
    pub fn ctx_detach_resource(&mut self, ctx: u32, res: u32);
    pub fn resource_create(&mut self, res: u32, args: &ResourceCreate) -> Result<(), Error>;
    pub fn resource_unref(&mut self, res: u32);
    pub fn attach_backing(&mut self, res: u32, iov: Vec<IoVec>) -> Result<(), Error>;
    pub fn detach_backing(&mut self, res: u32);
    pub fn transfer_to_host(&mut self, ctx: u32, res: u32, t: &Transfer) -> Result<(), Error>;
    pub fn transfer_from_host(&mut self, ctx: u32, res: u32, t: &Transfer) -> Result<(), Error>;
    pub fn submit(&mut self, ctx: u32, cmds: &[u32]) -> Result<(), Error>;
    pub fn create_fence(&mut self, fence: u64);                // glFenceSync + flush
    pub fn poll_fences(&mut self, wait: std::time::Duration) -> Vec<u64>;   // signalled, in order
    /// Starts an async copy of a colour texture (level 0) to host memory: tightly packed BGRX, row 0 = top.
    pub fn readback_start(&mut self, res: u32, width: u32, height: u32, tag: u64) -> Result<(), Error>;
    /// Hands over finished readbacks, oldest first. Up to 3 may be in flight.
    pub fn readback_poll(&mut self, f: &mut dyn FnMut(&Readback, &[u8]));
    pub fn reset(&mut self);                                   // guest reset: drop every context, resource and fence
}
```

Everything that comes from the guest is untrusted: sizes, offsets, handles and shader text are validated, a bad
command puts that context in an error state (logged once) and never panics, reads out of bounds or hangs the thread.

## `tgsi` API (contract)

Rust counterparts of `vrend_shader.h` (same names in snake_case, without the GLES-only parts):

```rust
pub fn parse(text: &str) -> Result<Shader, Error>;                 // Shader is Clone + Send
impl Shader { pub fn stage(&self) -> Stage; pub fn info(&self) -> &ShaderInfo; }   // vrend_shader_info
pub fn translate(s: &Shader, cfg: &ShaderCfg, key: &ShaderKey) -> Result<Glsl, Error>;
pub struct Glsl { pub source: String, pub info: VariantInfo, /* sampler/ubo/ssbo/image names as in vrend */ }
```
`ShaderCfg` = `vrend_shader_cfg`, `ShaderKey` = `vrend_shader_key` (Eq + Hash), `VariantInfo` = `vrend_variable_shader_info`.

## Device (`crates/gpu`)

- **GPU thread.** vCPUs only pop descriptor chains and send them over a channel; the thread owns the GL context, runs the commands in
  order and completes them through `devices::virtio::QueueNotifier`, which never takes the device lock. A driver reset waits until the
  thread has dropped every guest buffer; chains from before the reset are discarded by epoch.
- **Fences.** A command with `FLAG_FENCE` is completed when the host GPU has executed everything before it.
- **Screen.** `RESOURCE_FLUSH` of the scanout marks it dirty. At most 2 readbacks are in flight and intermediate frames are skipped, so
  a slow viewer never slows the guest down. Finished frames go to immutable buffers; `Display::frame` counts them, so the GUI does not compare pixels.
- **Without OpenGL** the same device works in 2D (`soft.rs`) and does not offer `VIRGL`; Mesa then renders on the CPU.
- **Test hooks.** `sharpnessvm run --gpu --screenshot out.bmp` saves the screen every second and prints the frame rate.

## Shaders: always GLSL 4.50 core

The renderer needs a host with OpenGL 4.5 or later, so `tgsi` always emits `#version 450 core` instead of vrend's per-version output. Only
features outside core GLSL are requested, as `#extension ... : enable`. Interpolation qualifiers go on fragment inputs only, varyings have no
explicit locations, and a missing two-sided colour is copied from the other side. `cargo run -p tgsi --example tgsi2glsl` turns a TGSI
file into GLSL for `glslangValidator`; `RUST_LOG=tgsi=trace` logs both texts of every shader.

`crates/tgsi/tests` translates captured shaders and 15,000 damaged copies of them, which must give an error or a shader, never a panic.

## Checks (2026-12-25, RTX 3060 Ti, Windows 11)

**piglit** through our renderer (Mesa 25.2.8 `virgl` over vtest, GLSL level 450):

| Tests (samples) | Pass | Fail | Skip |
|---|---|---|---|
| glsl-1.50 / gpu_shader5 | 160 | 0 | 0 |
| built-in functions | 130 | 0 | 0 |
| variable-indexing | 400 | 0 | 0 |
| ARB programs and others (144 listed, 10 gave no result) | 133 | 0 | 1 |
| sweep a | 475 | 2 | 2 |
| sweep b | 827 | 4 | 4 |
| glsl-1.10 / 1.20 (`glsl-fs-inline-explosion` left out: it crashes Mesa itself, also with llvmpipe) | 394 | 0 | 0 |
| tessellation, compute, SSBO, images, fp64, atomic counters (133 listed, 27 gave no result) | 102 | 2 | 2 |
| sweep d | 1195 | 3 | 0 |

These are samples of piglit's directories, not the complete suite. Known failures: tessellation with the maximum number of varyings (4, a limit
of the NVIDIA compiler), `glsl-uniform-initializer-4/-8` (fp64), `fs-logic-joined-comparisons-with-nan2`, a missing link error, and a geometry
input limit (Mesa asks for 68, the limit is 64), and `tcs-input-array-dvec4-index-rd` (fp64).

A second run took the first third of piglit's `quick_gl` profile (at GLSL 330) and compared the failures with llvmpipe: 44 tests failed only here.
Since then `point-line-no-cull` was fixed and `arb_clear_texture-rg` passes. Most of the rest use old features that the OpenGL core profile dropped, so the
renderer does not have them: `GL_CLAMP` with linear filtering (17 `texwrap` tests), edge flags and wireframe quads (`point-vertex-id`,
`edgeflag`, `polygon-mode`), line stipple and line smoothing. Not explained yet: `large-float-texture` (multisample), `timestamp-get`,
`clear-color-mismatched-layer-count`, `gs-stream-location-aliasing`, `texture-immutable-levels`, `glsl-bug-110796`.

The guest is offered GLSL 4.50, which Mesa 26.3 reports as OpenGL 4.2; `VIRGL_GLSL_LEVEL` overrides it on the host.

**glmark2-es2-wayland**, 800x600, Alpine desktop in the VM (`guest/gpu`, 4 vCPU, 2 GiB), one run each, at GLSL 330, frames per second:

| Scene | GPU | CPU (llvmpipe) |
|---|---|---|
| build | 3840 | 558 |
| texture | 4789 | 1436 |
| phong | 5314 | 166 |
| desktop | 2040 | 114 |
| jellyfish | 4714 | 229 |
| terrain | 551 | 4 |
| refract | 1758 | 21 |
| shadow | 3810 | 199 |
| **score** | **3351** | **339** |

Absolute numbers move a lot with the load of the host (`build` gave 2200 to 5400 in later runs with other programs open).
What reaches the window is limited to about 60 frames per second. Firefox runs a WebGL 2 page at about 60 fps.

Not tested: a real AMD or Intel GPU, and guests other than Alpine.
