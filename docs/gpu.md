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
