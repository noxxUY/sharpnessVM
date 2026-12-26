//! Framebuffer prototype: a 1024x768 BGRA buffer written by a background thread at 60 fps and
//! shown through `Window::paint_image`, releasing the previous frame with `drop_image`.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, Context, Corners, IntoElement, ParentElement, Render, RenderImage, SharedString, Styled, Window, canvas, div,
    px, rgb,
};
use image::{Frame, RgbaImage};
use smallvec::SmallVec;


pub const W: u32 = 1024;
pub const H: u32 = 768;

struct Shared {
    /// The "guest framebuffer": BGRA, written by the producer thread.
    pixels: Mutex<Vec<u8>>,
    seq: AtomicU64,
    stop: AtomicBool,
}

#[derive(Default, Clone, Copy)]
struct Window1s {
    shown: u32,
    painted: u32,
    build_ns: u64,
    upload_ns: u64,
    max_paint_ns: u64,
}

pub struct FbDemo {
    shared: Arc<Shared>,
    last_seq: u64,
    current: Option<Arc<RenderImage>>,
    win: Window1s,
    started: Instant,
    last_report: Instant,
    last_cpu: Duration,
    status: SharedString,
    total_shown: u64,
    max_seconds: Option<u64>,
    log: Vec<String>,
    base_ws: Option<usize>,
}

impl Drop for FbDemo {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
    }
}

fn paint_frame_into(buf: &mut [u8], t: u32) {
    // Moving diagonal gradient plus a bouncing white square: every pixel changes every frame.
    let (w, h) = (W as usize, H as usize);
    let off = t as usize * 3;
    for y in 0..h {
        let row = &mut buf[y * w * 4..(y + 1) * w * 4];
        for (x, px) in row.chunks_exact_mut(4).enumerate() {
            let v = ((x + y + off) & 0xff) as u8;
            px[0] = v; // B
            px[1] = (v ^ 0x80).wrapping_add((y >> 2) as u8); // G
            px[2] = 255 - v; // R
            px[3] = 255;
        }
    }
    let sq = 96usize;
    let bx = bounce(t as usize * 7, w - sq);
    let by = bounce(t as usize * 5, h - sq);
    for y in by..by + sq {
        for x in bx..bx + sq {
            let i = (y * w + x) * 4;
            buf[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
        }
    }
}

fn bounce(t: usize, max: usize) -> usize {
    let p = t % (2 * max);
    if p < max { p } else { 2 * max - p }
}

impl FbDemo {
    pub fn new(max_seconds: Option<u64>, cx: &mut Context<Self>) -> Self {
        let shared = Arc::new(Shared {
            pixels: Mutex::new(vec![0; (W * H * 4) as usize]),
            seq: AtomicU64::new(0),
            stop: AtomicBool::new(false),
        });
        let s = shared.clone();
        std::thread::Builder::new()
            .name("fb-producer".into())
            .spawn(move || {
                let period = Duration::from_nanos(1_000_000_000 / 60);
                let mut next = Instant::now();
                let mut t = 0u32;
                let mut local = vec![0u8; (W * H * 4) as usize];
                while !s.stop.load(Ordering::Relaxed) {
                    paint_frame_into(&mut local, t);
                    s.pixels.lock().unwrap().copy_from_slice(&local);
                    s.seq.fetch_add(1, Ordering::Release);
                    t = t.wrapping_add(1);
                    next += period;
                    let now = Instant::now();
                    if next > now {
                        std::thread::sleep(next - now);
                    } else {
                        next = now;
                    }
                }
            })
            .expect("spawn producer");
        let _ = cx;
        Self {
            shared,
            last_seq: 0,
            current: None,
            win: Window1s::default(),
            started: Instant::now(),
            last_report: Instant::now(),
            last_cpu: process_cpu(),
            status: "midiendo…".into(),
            total_shown: 0,
            max_seconds,
            log: vec![],
            base_ws: None,
        }
    }

    fn paint_image(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let t0 = Instant::now();
        let seq = self.shared.seq.load(Ordering::Acquire);
        let fresh = seq != self.last_seq && seq != 0;
        let mut previous = None;
        if fresh {
            // Copy the guest framebuffer (what a real display device would do on each update).
            let data = self.shared.pixels.lock().unwrap().clone();
            let img = RgbaImage::from_raw(W, H, data).expect("size");
            let img = Arc::new(RenderImage::new(SmallVec::<[Frame; 1]>::from_buf([Frame::new(img)])));
            previous = self.current.replace(img);
            self.last_seq = seq;
        }
        let t1 = Instant::now();
        if let Some(img) = &self.current {
            let _ = window.paint_image(bounds, bounds, Corners::default(), img.clone(), 0, false);
        }
        let t2 = Instant::now();
        if let Some(old) = previous {
            let _ = window.drop_image(old);
        }
        self.win.painted += 1;
        if fresh {
            self.win.shown += 1;
            self.total_shown += 1;
            self.win.build_ns += (t1 - t0).as_nanos() as u64;
            self.win.upload_ns += (t2 - t1).as_nanos() as u64;
        }
        self.win.max_paint_ns = self.win.max_paint_ns.max((t2 - t0).as_nanos() as u64);
        self.report(cx);
    }

    fn report(&mut self, cx: &mut App) {
        let now = Instant::now();
        let dt = now - self.last_report;
        if dt < Duration::from_secs(1) {
            return;
        }
        let w = std::mem::take(&mut self.win);
        let cpu = process_cpu();
        let cpu_delta = cpu.saturating_sub(self.last_cpu);
        self.last_cpu = cpu;
        self.last_report = now;
        let (ws, private) = process_memory();
        let base = *self.base_ws.get_or_insert(ws);
        let secs = dt.as_secs_f64();
        let n = w.shown.max(1) as f64;
        let line = format!(
            "t={:>3}s unique_fps={:>5.1} paints/s={:>5.1} build={:.2}ms paint_image={:.2}ms max_paint={:.2}ms cpu={:.1}% cpu/frame={:.2}ms ws={:.1}MB (+{:.1}) private={:.1}MB",
            self.started.elapsed().as_secs(),
            w.shown as f64 / secs,
            w.painted as f64 / secs,
            w.build_ns as f64 / n / 1e6,
            w.upload_ns as f64 / n / 1e6,
            w.max_paint_ns as f64 / 1e6,
            cpu_delta.as_secs_f64() / secs * 100.0,
            cpu_delta.as_secs_f64() * 1000.0 / w.painted.max(1) as f64,
            ws as f64 / 1048576.0,
            (ws as f64 - base as f64) / 1048576.0,
            private as f64 / 1048576.0,
        );
        println!("{line}");
        self.status = line.clone().into();
        self.log.push(line);
        if let Some(max) = self.max_seconds {
            if self.started.elapsed().as_secs() >= max {
                println!("fb-demo: done, {} unique frames shown in {}s", self.total_shown, max);
                cx.quit();
            }
        }
    }
}

use gpui::Pixels;

impl Render for FbDemo {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Keep the window redrawing every display frame while the demo is open.
        window.request_animation_frame();
        let view = cx.entity();
        div()
            .size_full()
            .bg(rgb(0x000000))
            .flex()
            .flex_col()
            .child(
                div()
                    .px_3()
                    .py_1()
                    .text_size(px(12.0))
                    .text_color(rgb(0xd0d0d0))
                    .child(SharedString::from(format!("Demo de framebuffer {W}x{H} @60 · {}", self.status))),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        // Letterbox to keep the 4:3 aspect ratio.
                        let scale = (bounds.size.width / px(W as f32)).min(bounds.size.height / px(H as f32));
                        let size = gpui::size(px(W as f32) * scale, px(H as f32) * scale);
                        let origin = bounds.origin
                            + gpui::point((bounds.size.width - size.width) / 2.0, (bounds.size.height - size.height) / 2.0);
                        view.update(cx, |v, cx| v.paint_image(Bounds { origin, size }, window, cx));
                    },
                )
                .flex_1()
                .w_full(),
            )
    }
}

#[cfg(windows)]
pub(crate) fn process_memory() -> (usize, usize) {
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
    use windows::Win32::System::Threading::GetCurrentProcess;
    let mut c = PROCESS_MEMORY_COUNTERS_EX::default();
    c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    unsafe {
        let _ = GetProcessMemoryInfo(GetCurrentProcess(), &mut c as *mut _ as *mut _, c.cb);
    }
    (c.WorkingSetSize, c.PrivateUsage)
}

#[cfg(windows)]
pub(crate) fn process_cpu() -> Duration {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe {
        let _ = GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u);
    }
    let ft = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
    Duration::from_nanos((ft(k) + ft(u)) * 100)
}

/// Resident memory, and the part of it that is only of this process.
#[cfg(unix)]
pub(crate) fn process_memory() -> (usize, usize) {
    let text = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let kib = |name: &str| text.lines().find_map(|l| l.strip_prefix(name)?.split_whitespace().next()?.parse::<usize>().ok());
    (kib("VmRSS:").unwrap_or(0) << 10, kib("RssAnon:").unwrap_or(0) << 10)
}

#[cfg(unix)]
pub(crate) fn process_cpu() -> Duration {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `t` outlives the call.
    unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut t) };
    Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
}
