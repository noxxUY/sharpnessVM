//! The GPU thread: executes virtio-gpu commands in order and completes them.

use std::collections::{HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TryRecvError};
use std::time::{Duration, Instant};

use devices::mem::{GuestMemoryAccess, GuestMemoryExt};
use devices::virtio::QueueNotifier;
use devices::virtio::queue::DescChain;
use virgl::{Box3, IoVec, Renderer, ResourceCreate, Transfer};

use crate::Completions;
use crate::proto::{self, Header, Reader};
use crate::screen::Screen;
use crate::soft::Soft;

pub enum Msg {
    Notifier(QueueNotifier),
    Chain { queue: usize, chain: DescChain, epoch: u64 },
    /// Drop all state, then acknowledge.
    Reset(SyncSender<()>),
    Shutdown,
}

pub struct Setup {
    pub mem: Arc<dyn GuestMemoryAccess>,
    pub screen: Arc<Screen>,
    pub done: Completions,
    pub resolution: (u32, u32),
    pub accelerate: bool,
}

#[derive(Default, Clone)]
pub struct WorkerInfo {
    /// Host GL description; `None` without 3D.
    pub accelerator: Option<String>,
    pub capsets: Vec<(u32, u32, u32)>,
}

/// Largest request accepted (command streams and backing lists).
const MAX_REQUEST: usize = 64 << 20;
/// Messages handled before looking at fences and readbacks again.
const BATCH: usize = 64;
/// How long a wait for the host GPU may delay new commands.
const BUSY_WAIT: Duration = Duration::from_micros(100);
const MAX_CURSOR: u32 = 256;
/// Largest side of what the screen shows. Several frames are kept, so textures may be larger than this.
const MAX_SCANOUT: u32 = 8192;
/// Largest list of guest memory ranges: 1 GiB in 4 KiB pages.
const MAX_BACKING: usize = 1 << 18;
const CURSOR_TAG: u64 = 1 << 63;
const READBACKS: usize = 2;

const TARGET_2D: u32 = 2; // PIPE_TEXTURE_2D
const BIND_RENDER_TARGET: u32 = 1 << 1;

enum Backend {
    Gl(Box<Renderer>),
    Soft(Soft),
}

#[derive(Default)]
struct CursorState {
    res: u32,
    size: (u32, u32),
    /// The image still has to be read back.
    dirty: bool,
    tag: u64,
}

struct Worker {
    s: Setup,
    backend: Backend,
    info: WorkerInfo,
    notifier: Option<QueueNotifier>,
    /// Sizes of the live resources.
    resources: HashMap<u32, (u32, u32)>,
    /// Reused snapshot of the most recent guest request.
    request: Vec<u32>,
    /// (resource, width, height) shown on the screen.
    scanout: Option<(u32, u32, u32)>,
    dirty: bool,
    last_show: Option<Instant>,
    frames_in_flight: usize,
    frame_tag: u64,
    cursor: CursorState,
    /// Fenced requests the host GPU has not finished: (our fence, queue, head, response length).
    fenced: VecDeque<(u64, usize, u16, u32)>,
    next_fence: u64,
    /// Resets seen, to match `Msg::Chain::epoch`.
    epoch: u64,
    /// Queues with completions to announce.
    touched: [bool; 2],
    /// The request being executed: (queue, head).
    current: Option<(usize, u16)>,
}

pub fn run(s: Setup, rx: Receiver<Msg>, info_tx: SyncSender<WorkerInfo>) {
    let mut info = WorkerInfo::default();
    let backend = match s.accelerate.then(Renderer::new) {
        Some(Ok(r)) => {
            info.accelerator = Some(r.gl_info().to_string());
            info.capsets = r.capsets();
            log::info!("virtio-gpu: 3D on {}", r.gl_info());
            Backend::Gl(Box::new(r))
        }
        Some(Err(e)) => {
            log::warn!("virtio-gpu: no 3D acceleration: {e}");
            Backend::Soft(Soft::default())
        }
        None => Backend::Soft(Soft::default()),
    };
    let _ = info_tx.send(info.clone());
    let mut w = Worker {
        s,
        backend,
        info,
        notifier: None,
        resources: HashMap::new(),
        request: Vec::new(),
        scanout: None,
        dirty: false,
        last_show: None,
        frames_in_flight: 0,
        frame_tag: 0,
        cursor: CursorState::default(),
        fenced: VecDeque::new(),
        next_fence: 1,
        epoch: 0,
        touched: [false; 2],
        current: None,
    };
    if catch_unwind(AssertUnwindSafe(|| w.run(&rx))).is_err() {
        log::error!("virtio-gpu: internal error; the screen stays off until the VM restarts");
        w.refuse_all(&rx);
    }
}

impl Worker {
    /// After a bug in the renderer: the rest of the VM goes on, and gets its requests back instead of waiting forever.
    fn refuse_all(&mut self, rx: &Receiver<Msg>) {
        self.s.screen.blank();
        let unfinished: Vec<_> = self.fenced.drain(..).map(|f| (f.1, f.2)).chain(self.current.take()).collect();
        for (queue, head) in unfinished {
            self.complete(queue, head, 0);
        }
        self.announce();
        while let Ok(msg) = rx.recv() {
            match msg {
                Msg::Shutdown => return,
                Msg::Notifier(n) => self.notifier = Some(n),
                Msg::Reset(ack) => {
                    self.epoch += 1;
                    self.touched = [false; 2];
                    let _ = ack.send(());
                }
                Msg::Chain { queue, chain, epoch } if epoch == self.epoch => self.complete(queue, chain.head, 0),
                Msg::Chain { .. } => {}
            }
            self.announce();
        }
    }

    fn run(&mut self, rx: &Receiver<Msg>) {
        loop {
            let first = if self.busy() {
                match rx.try_recv() {
                    Err(TryRecvError::Empty) => {
                        self.poll(BUSY_WAIT);
                        // Without fences nothing above blocks: sleep here until the readback may be ready.
                        let nap = if self.fenced.is_empty() { Duration::from_micros(300) } else { Duration::ZERO };
                        rx.recv_timeout(nap)
                    }
                    other => other.map_err(|_| RecvTimeoutError::Disconnected),
                }
            } else if self.dirty {
                rx.recv_timeout(self.show_wait())
            } else {
                rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
            };
            match first {
                Ok(m) => {
                    if !self.handle(m) || !rx.try_iter().take(BATCH).all(|m| self.handle(m)) {
                        return;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            self.poll(Duration::ZERO);
        }
    }

    /// Returns false when the device is gone.
    fn handle(&mut self, msg: Msg) -> bool {
        match msg {
            Msg::Shutdown => return false,
            Msg::Notifier(n) => self.notifier = Some(n),
            Msg::Reset(ack) => {
                self.reset();
                self.epoch += 1;
                let _ = ack.send(());
            }
            // Chains queued before the last reset must not touch guest memory.
            Msg::Chain { queue, chain, epoch } if epoch == self.epoch => self.chain(queue, &chain),
            Msg::Chain { .. } => {}
        }
        true
    }

    fn busy(&self) -> bool {
        !self.fenced.is_empty()
            || self.frames_in_flight > 0
            || (self.dirty && self.show_wait().is_zero())
            || self.cursor.dirty
            || self.cursor.tag != 0
    }

    fn show_wait(&self) -> Duration {
        if self.s.screen.watched() {
            return Duration::ZERO;
        }
        self.last_show.map_or(Duration::ZERO, |last| Duration::from_millis(200).saturating_sub(last.elapsed()))
    }

    fn reset(&mut self) {
        match &mut self.backend {
            Backend::Gl(r) => r.reset(),
            b => *b = Backend::Soft(Soft::default()),
        }
        self.resources.clear();
        self.scanout = None;
        self.dirty = false;
        self.last_show = None;
        self.frames_in_flight = 0;
        self.cursor = CursorState::default();
        self.fenced.clear();
        self.touched = [false; 2];
    }

    fn complete(&mut self, queue: usize, head: u16, len: u32) {
        self.s.done[queue].lock().unwrap().push((head, len));
        self.touched[queue] = true;
    }

    /// Collects finished GPU work, refreshes the screen, and interrupts the guest for what completed.
    fn poll(&mut self, wait: Duration) {
        if !self.fenced.is_empty() {
            let signalled = match &mut self.backend {
                Backend::Gl(r) => r.poll_fences(wait).into_iter().max(),
                Backend::Soft(_) => Some(u64::MAX),
            };
            if let Some(last) = signalled {
                while let Some(&(f, queue, head, len)) = self.fenced.front() {
                    if f > last {
                        break;
                    }
                    self.fenced.pop_front();
                    self.complete(queue, head, len);
                }
            }
        }
        self.refresh_screen();
        self.announce();
    }

    fn announce(&mut self) {
        for q in 0..self.touched.len() {
            if std::mem::take(&mut self.touched[q]) {
                if let Some(n) = &self.notifier {
                    n.notify(q);
                }
            }
        }
    }

    fn refresh_screen(&mut self) {
        let screen = self.s.screen.clone();
        let show = self.show_wait().is_zero();
        match &mut self.backend {
            Backend::Soft(soft) => {
                if self.dirty && show {
                    self.dirty = false;
                    if let Some((res, w, h)) = self.scanout {
                        screen.publish(w, h, |out| soft.read(res, w, h, out));
                        self.last_show = Some(Instant::now());
                    }
                }
                if std::mem::take(&mut self.cursor.dirty) {
                    let (w, h) = self.cursor.size;
                    let mut px = vec![0; w as usize * h as usize * 4];
                    soft.read(self.cursor.res, w, h, &mut px);
                    set_cursor_image(&screen, w, h, px);
                }
            }
            Backend::Gl(r) => {
                let (scanout, cursor, frames) = (self.scanout, &mut self.cursor, &mut self.frames_in_flight);
                r.readback_poll(&mut |rb, data| {
                    let len = rb.width as usize * rb.height as usize * 4;
                    let Some(data) = data.get(..len) else { return };
                    if rb.tag & CURSOR_TAG != 0 {
                        if rb.tag == cursor.tag {
                            cursor.tag = 0;
                            set_cursor_image(&screen, rb.width, rb.height, data.to_vec());
                        }
                        return;
                    }
                    *frames = frames.saturating_sub(1);
                    if scanout.is_some_and(|(_, w, h)| (w, h) == (rb.width, rb.height)) {
                        screen.publish(rb.width, rb.height, |out| out.copy_from_slice(data));
                    }
                });
                if self.cursor.dirty {
                    self.frame_tag += 1;
                    let (w, h) = self.cursor.size;
                    let tag = CURSOR_TAG | self.frame_tag;
                    if r.readback_start(self.cursor.res, w, h, tag).is_ok() {
                        self.cursor.dirty = false;
                        self.cursor.tag = tag;
                    } else if self.frames_in_flight == 0 {
                        self.cursor.dirty = false; // not a matter of waiting for a free slot
                    }
                }
                if let (true, Some((res, w, h))) = (self.dirty && show && self.frames_in_flight < READBACKS, self.scanout) {
                    self.frame_tag += 1;
                    match r.readback_start(res, w, h, self.frame_tag) {
                        Ok(()) => {
                            self.frames_in_flight += 1;
                            self.dirty = false;
                            self.last_show = Some(Instant::now());
                        }
                        Err(e) if self.frames_in_flight == 0 && self.cursor.tag == 0 => {
                            log::warn!("virtio-gpu: cannot show resource {res}: {e}");
                            self.dirty = false;
                        }
                        Err(_) => {}
                    }
                }
            }
        }
    }

    fn chain(&mut self, queue: usize, chain: &DescChain) {
        self.current = Some((queue, chain.head));
        self.execute(queue, chain);
        self.current = None;
    }

    fn execute(&mut self, queue: usize, chain: &DescChain) {
        let mut request = std::mem::take(&mut self.request);
        let Some(total) = self.read_request(chain, &mut request) else {
            log::warn!("virtio-gpu: malformed request");
            self.recycle_request(request);
            return self.complete(queue, chain.head, 0);
        };
        let words = request.as_slice();
        let bytes = unsafe { std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), words.len() * 4) };
        let request_bytes = &bytes[..total];
        let Some(hdr) = Header::parse(request_bytes) else {
            log::warn!("virtio-gpu: malformed request");
            self.recycle_request(request);
            return self.complete(queue, chain.head, 0);
        };
        let response = if queue == 1 {
            self.cursor_command(&hdr, request_bytes)
        } else {
            self.command(&hdr, request_bytes, words)
        };
        let response = match response {
            Ok(r) => r,
            Err(code) => {
                log::debug!("virtio-gpu: command {:#x} (ctx {}) failed: {code:#x}", hdr.ty, hdr.ctx_id);
                hdr.response(code)
            }
        };
        let len = self.write_response(chain, &response);
        let fence = hdr.flags & proto::FLAG_FENCE != 0;
        match &mut self.backend {
            Backend::Gl(r) if fence => {
                let f = self.next_fence;
                self.next_fence += 1;
                r.create_fence(f);
                self.fenced.push_back((f, queue, chain.head, len));
            }
            _ => self.complete(queue, chain.head, len),
        }
        self.recycle_request(request);
    }

    fn read_request(&self, chain: &DescChain, buf: &mut Vec<u32>) -> Option<usize> {
        let total: usize = chain.descs.iter().filter(|d| !d.write).map(|d| d.len as usize).sum();
        if total > MAX_REQUEST {
            return None;
        }
        buf.resize(total.div_ceil(4), 0);
        let bytes = unsafe { std::slice::from_raw_parts_mut(buf.as_mut_ptr().cast::<u8>(), buf.len() * 4) };
        let bytes = &mut bytes[..total];
        let mut at = 0;
        for d in chain.descs.iter().filter(|d| !d.write) {
            self.s.mem.read_bytes(d.addr, &mut bytes[at..at + d.len as usize]).ok()?;
            at += d.len as usize;
        }
        Some(total)
    }

    fn recycle_request(&mut self, mut request: Vec<u32>) {
        if request.capacity() <= (1 << 20) / std::mem::size_of::<u32>() {
            request.clear();
            self.request = request;
        }
    }

    fn write_response(&self, chain: &DescChain, mut data: &[u8]) -> u32 {
        let mut written = 0;
        for d in chain.descs.iter().filter(|d| d.write) {
            let n = data.len().min(d.len as usize);
            if n == 0 || self.s.mem.write_bytes(d.addr, &data[..n]).is_err() {
                break;
            }
            data = &data[n..];
            written += n as u32;
        }
        written
    }

    fn gl(&mut self) -> Result<&mut Renderer, u32> {
        match &mut self.backend {
            Backend::Gl(r) => Ok(r),
            Backend::Soft(_) => Err(proto::RESP_ERR_UNSPEC),
        }
    }

    fn create_resource(&mut self, id: u32, args: &ResourceCreate) -> Result<(), u32> {
        if id == 0 || self.resources.contains_key(&id) {
            return Err(proto::RESP_ERR_INVALID_RESOURCE_ID);
        }
        match &mut self.backend {
            Backend::Gl(r) => r.resource_create(id, args).map_err(|e| {
                log::warn!("virtio-gpu: creating resource {id} {args:?}: {e}");
                proto::RESP_ERR_UNSPEC
            })?,
            Backend::Soft(s) => s.create(id, args.format, args.width, args.height)?,
        }
        self.resources.insert(id, (args.width, args.height));
        Ok(())
    }

    fn size_of(&self, id: u32) -> Result<(u32, u32), u32> {
        self.resources.get(&id).copied().ok_or(proto::RESP_ERR_INVALID_RESOURCE_ID)
    }

    fn command(&mut self, hdr: &Header, req: &[u8], request_words: &[u32]) -> Result<Vec<u8>, u32> {
        let body = Reader(&req[proto::HDR_LEN..]);
        let bad = proto::RESP_ERR_INVALID_PARAMETER;
        let ok = || Ok(hdr.response(proto::RESP_OK_NODATA));
        match hdr.ty {
            proto::CMD_GET_DISPLAY_INFO => {
                let mut r = hdr.response(proto::RESP_OK_DISPLAY_INFO);
                let (w, h) = self.s.resolution;
                for v in [0, 0, w, h, 1, 0] {
                    r.extend(v.to_le_bytes());
                }
                r.resize(proto::HDR_LEN + proto::MAX_SCANOUTS * 24, 0);
                Ok(r)
            }
            proto::CMD_GET_EDID => {
                if body.u32(0) != Some(0) {
                    return Err(proto::RESP_ERR_INVALID_SCANOUT_ID);
                }
                let edid = devices::edid::generate(self.s.resolution.0, self.s.resolution.1);
                let mut r = hdr.response(proto::RESP_OK_EDID);
                r.extend((edid.len() as u32).to_le_bytes());
                r.extend([0; 4]);
                r.extend(edid);
                r.resize(proto::HDR_LEN + 8 + 1024, 0);
                Ok(r)
            }
            proto::CMD_RESOURCE_CREATE_2D => {
                let [id, format, width, height] = body.array(0).ok_or(bad)?;
                // Guests also use these from 3D contexts (dumb buffers), so they are ordinary textures.
                let args = ResourceCreate {
                    target: TARGET_2D,
                    format,
                    bind: BIND_RENDER_TARGET,
                    width,
                    height,
                    depth: 1,
                    array_size: 1,
                    last_level: 0,
                    nr_samples: 0,
                    flags: 1, // Y_0_TOP
                };
                proto::bgr_offsets(format).ok_or(bad)?;
                self.create_resource(id, &args)?;
                ok()
            }
            proto::CMD_RESOURCE_CREATE_3D => {
                self.gl()?;
                let [id, target, format, bind, width, height, depth, array_size, last_level, nr_samples, flags] = body.array(0).ok_or(bad)?;
                let args = ResourceCreate { target, format, bind, width, height, depth, array_size, last_level, nr_samples, flags };
                self.create_resource(id, &args)?;
                ok()
            }
            proto::CMD_RESOURCE_UNREF => {
                let id = body.u32(0).ok_or(bad)?;
                self.size_of(id)?;
                self.resources.remove(&id);
                if self.scanout.is_some_and(|s| s.0 == id) {
                    self.scanout = None;
                    self.dirty = false;
                    self.s.screen.blank();
                }
                if self.cursor.res == id {
                    self.cursor = CursorState::default();
                }
                match &mut self.backend {
                    Backend::Gl(r) => r.resource_unref(id),
                    Backend::Soft(s) => s.unref(id),
                }
                ok()
            }
            proto::CMD_SET_SCANOUT => {
                let [x, y, w, h, scanout, res] = body.array(0).ok_or(bad)?;
                if scanout != 0 {
                    return Err(proto::RESP_ERR_INVALID_SCANOUT_ID);
                }
                if res == 0 {
                    self.scanout = None;
                    self.dirty = false;
                    self.last_show = None;
                    self.s.screen.blank();
                    return ok();
                }
                let (rw, rh) = self.size_of(res)?;
                let fits = |a: u32, len: u32, max: u32| len > 0 && a.checked_add(len).is_some_and(|e| e <= max);
                if !fits(x, w, rw) || !fits(y, h, rh) || w > MAX_SCANOUT || h > MAX_SCANOUT {
                    return Err(bad);
                }
                if (x, y) != (0, 0) {
                    log::warn!("virtio-gpu: scanout offset {x},{y} is not supported, showing the top-left corner");
                }
                self.scanout = Some((res, w, h));
                self.dirty = true;
                self.last_show = None;
                ok()
            }
            proto::CMD_RESOURCE_FLUSH => {
                let res = body.u32(16).ok_or(bad)?;
                self.size_of(res)?;
                self.dirty |= self.scanout.is_some_and(|s| s.0 == res);
                ok()
            }
            proto::CMD_TRANSFER_TO_HOST_2D => {
                let rect @ [x, y, w, h] = body.array(0).ok_or(bad)?;
                let (offset, id) = (body.u64(16).ok_or(bad)?, body.u32(24).ok_or(bad)?);
                self.size_of(id)?;
                match &mut self.backend {
                    Backend::Gl(r) => {
                        let t = Transfer { level: 0, stride: 0, layer_stride: 0, offset, region: Box3 { x, y, z: 0, w, h, d: 1 } };
                        r.transfer_to_host(0, id, &t).map_err(|_| proto::RESP_ERR_UNSPEC)?;
                    }
                    Backend::Soft(s) => s.transfer(id, rect, offset)?,
                }
                ok()
            }
            proto::CMD_RESOURCE_ATTACH_BACKING => {
                let [id, n] = body.array(0).ok_or(bad)?;
                self.size_of(id)?;
                let entries = body.0.get(8..).and_then(|b| b.get(..(n as usize).checked_mul(16)?)).ok_or(bad)?;
                if n as usize > MAX_BACKING {
                    return Err(proto::RESP_ERR_OUT_OF_MEMORY);
                }
                let mut iov = Vec::with_capacity(n as usize);
                for e in entries.chunks_exact(16).map(Reader) {
                    let (addr, len) = (e.u64(0).ok_or(bad)?, e.u32(8).ok_or(bad)? as usize);
                    let ptr = self.s.mem.host_ptr(addr, len).ok_or(bad)?;
                    iov.push(IoVec { ptr, len });
                }
                match &mut self.backend {
                    Backend::Gl(r) => r.attach_backing(id, iov).map_err(|_| proto::RESP_ERR_UNSPEC)?,
                    Backend::Soft(s) => s.attach(id, iov)?,
                }
                ok()
            }
            proto::CMD_RESOURCE_DETACH_BACKING => {
                let id = body.u32(0).ok_or(bad)?;
                self.size_of(id)?;
                match &mut self.backend {
                    Backend::Gl(r) => r.detach_backing(id),
                    Backend::Soft(s) => s.detach(id),
                }
                ok()
            }
            proto::CMD_GET_CAPSET_INFO => {
                let i = body.u32(0).ok_or(bad)? as usize;
                let (id, version, size) = *self.info.capsets.get(i).ok_or(bad)?;
                let mut r = hdr.response(proto::RESP_OK_CAPSET_INFO);
                for v in [id, version, size, 0] {
                    r.extend(v.to_le_bytes());
                }
                Ok(r)
            }
            proto::CMD_GET_CAPSET => {
                let [id, version] = body.array(0).ok_or(bad)?;
                if !self.info.capsets.iter().any(|c| c.0 == id && version <= c.1) {
                    return Err(bad);
                }
                let mut r = hdr.response(proto::RESP_OK_CAPSET);
                r.extend(self.gl()?.capset(id, version));
                Ok(r)
            }
            proto::CMD_CTX_CREATE => {
                let name = req.get(proto::HDR_LEN + 8..).unwrap_or(&[]);
                let n = (body.u32(0).ok_or(bad)? as usize).min(64).min(name.len());
                let name = String::from_utf8_lossy(&name[..n]).trim_end_matches('\0').to_string();
                self.gl()?.ctx_create(hdr.ctx_id, &name).map_err(|e| {
                    log::warn!("virtio-gpu: context {} ({name}): {e}", hdr.ctx_id);
                    proto::RESP_ERR_UNSPEC
                })?;
                ok()
            }
            proto::CMD_CTX_DESTROY => {
                self.gl()?.ctx_destroy(hdr.ctx_id);
                ok()
            }
            proto::CMD_CTX_ATTACH_RESOURCE | proto::CMD_CTX_DETACH_RESOURCE => {
                let id = body.u32(0).ok_or(bad)?;
                let gl = self.gl()?;
                if hdr.ty == proto::CMD_CTX_ATTACH_RESOURCE {
                    gl.ctx_attach_resource(hdr.ctx_id, id);
                } else {
                    gl.ctx_detach_resource(hdr.ctx_id, id);
                }
                ok()
            }
            proto::CMD_TRANSFER_TO_HOST_3D | proto::CMD_TRANSFER_FROM_HOST_3D => {
                let [x, y, z, w, h, d] = body.array(0).ok_or(bad)?;
                let offset = body.u64(24).ok_or(bad)?;
                let [id, level, stride, layer_stride] = body.array(32).ok_or(bad)?;
                let t = Transfer { level, stride, layer_stride, offset, region: Box3 { x, y, z, w, h, d } };
                let gl = self.gl()?;
                let r = if hdr.ty == proto::CMD_TRANSFER_TO_HOST_3D {
                    gl.transfer_to_host(hdr.ctx_id, id, &t)
                } else {
                    gl.transfer_from_host(hdr.ctx_id, id, &t)
                };
                r.map_err(|_| proto::RESP_ERR_UNSPEC)?;
                ok()
            }
            proto::CMD_SUBMIT_3D => {
                let size = body.u32(0).ok_or(bad)? as usize;
                body.0.get(8..).and_then(|b| b.get(..size)).ok_or(bad)?;
                let words = request_words.get(8..8 + size / 4).ok_or(bad)?;
                self.gl()?.submit(hdr.ctx_id, &words).map_err(|_| proto::RESP_ERR_UNSPEC)?;
                ok()
            }
            other => {
                log::debug!("virtio-gpu: unknown command {other:#x}");
                Err(proto::RESP_ERR_UNSPEC)
            }
        }
    }

    fn cursor_command(&mut self, hdr: &Header, req: &[u8]) -> Result<Vec<u8>, u32> {
        let bad = proto::RESP_ERR_INVALID_PARAMETER;
        let [scanout, x, y, _, res, hot_x, hot_y] = Reader(&req[proto::HDR_LEN..]).array(0).ok_or(bad)?;
        if scanout != 0 {
            return Err(proto::RESP_ERR_INVALID_SCANOUT_ID);
        }
        // Positions are signed: the image may hang off the top or left edge.
        let at = (x as i32, y as i32);
        match hdr.ty {
            proto::CMD_MOVE_CURSOR => self.s.screen.update_cursor(|c| (c.x, c.y) = at),
            proto::CMD_UPDATE_CURSOR => {
                if res == 0 {
                    self.cursor = CursorState::default();
                    self.s.screen.update_cursor(|c| {
                        c.pixels = Arc::new(Vec::new());
                        c.generation += 1;
                    });
                } else {
                    let (w, h) = self.size_of(res)?;
                    if w > MAX_CURSOR || h > MAX_CURSOR {
                        return Err(bad);
                    }
                    self.cursor = CursorState { res, size: (w, h), dirty: true, tag: 0 };
                }
                self.s.screen.update_cursor(|c| {
                    (c.x, c.y) = at;
                    (c.hot_x, c.hot_y) = (hot_x, hot_y);
                });
            }
            _ => return Err(proto::RESP_ERR_UNSPEC),
        }
        Ok(hdr.response(proto::RESP_OK_NODATA))
    }
}

fn set_cursor_image(screen: &Screen, w: u32, h: u32, pixels: Vec<u8>) {
    screen.update_cursor(|c| {
        (c.width, c.height) = (w, h);
        c.pixels = Arc::new(pixels);
        c.generation += 1;
    });
}
