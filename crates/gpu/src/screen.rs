//! What the viewer sees: the boot framebuffer until the guest's driver sets a scanout, then the
//! frames the GPU thread publishes.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use devices::display::{Cursor, Display, DisplayMode, FbMemory, PixelFormat, Scanout};

enum Source {
    Boot,
    /// The driver owns the screen but shows nothing (scanout disabled, or no frame yet).
    Blank,
    Frame { mode: DisplayMode, memory: Arc<FbMemory> },
}

struct Inner {
    source: Source,
    cursor: Option<Cursor>,
    accelerator: Option<String>,
    /// Frame memory for reuse; an entry is free when nobody else holds it.
    pool: Vec<Arc<FbMemory>>,
}

pub struct Screen {
    boot: Arc<dyn Display>,
    inner: Mutex<Inner>,
    /// Mode changes on our side; added to the boot display's own counter.
    generation: AtomicU64,
    frame: AtomicU64,
    created: Instant,
    asked: AtomicU64,
}

const POOL_MAX: usize = 4;

impl Screen {
    pub fn new(boot: Arc<dyn Display>) -> Self {
        let inner = Inner { source: Source::Boot, cursor: None, accelerator: None, pool: Vec::new() };
        Self {
            boot,
            inner: Mutex::new(inner),
            generation: AtomicU64::new(0),
            frame: AtomicU64::new(0),
            created: Instant::now(),
            asked: AtomicU64::new(0),
        }
    }

    pub fn set_accelerator(&self, a: Option<String>) {
        self.inner.lock().unwrap().accelerator = a;
    }

    /// Back to the boot framebuffer (driver reset).
    pub fn clear(&self) {
        self.replace(Source::Boot);
        self.inner.lock().unwrap().cursor = None;
    }

    pub fn blank(&self) {
        self.replace(Source::Blank);
    }

    fn replace(&self, s: Source) {
        self.inner.lock().unwrap().source = s;
        self.generation.fetch_add(1, Ordering::Release);
        self.frame.fetch_add(1, Ordering::Release);
    }

    /// Publishes a frame; `fill` writes `width * height * 4` bytes of packed BGRX.
    pub fn publish(&self, width: u32, height: u32, fill: impl FnOnce(&mut [u8])) {
        let len = width as usize * height as usize * 4;
        if len == 0 {
            return;
        }
        let memory = {
            let mut i = self.inner.lock().unwrap();
            i.pool.retain(|m| m.size() == len);
            let at = i.pool.iter().position(|m| Arc::strong_count(m) == 1);
            at.map(|p| i.pool.swap_remove(p))
        }
        .unwrap_or_else(|| Arc::new(FbMemory::new(len)));
        // Sole owner here: no viewer can be reading it.
        fill(unsafe { std::slice::from_raw_parts_mut(memory.as_ptr(), len) });
        let mode = DisplayMode { width, height, stride: width * 4, format: PixelFormat::Bgrx8888 };
        let mut i = self.inner.lock().unwrap();
        let same = matches!(&i.source, Source::Frame { mode: m, .. } if *m == mode);
        i.source = Source::Frame { mode, memory: memory.clone() };
        if i.pool.len() < POOL_MAX {
            i.pool.push(memory);
        }
        if !same {
            self.generation.fetch_add(1, Ordering::Release);
        }
        self.frame.fetch_add(1, Ordering::Release);
    }

    pub fn update_cursor(&self, f: impl FnOnce(&mut Cursor)) {
        let mut i = self.inner.lock().unwrap();
        let c = i.cursor.get_or_insert_with(|| Cursor {
            generation: 0,
            width: 0,
            height: 0,
            hot_x: 0,
            hot_y: 0,
            x: 0,
            y: 0,
            pixels: Arc::new(Vec::new()),
        });
        f(c);
    }

    pub fn watched(&self) -> bool {
        let asked = self.asked.load(Ordering::Relaxed);
        if asked == 0 {
            return false;
        }
        let now = self.created.elapsed().as_millis().min(u64::MAX as u128 - 1) as u64 + 1;
        now.saturating_sub(asked) <= 100
    }
}

impl Display for Screen {
    fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire) + self.boot.generation()
    }

    fn scanout(&self) -> Option<Scanout> {
        let i = self.inner.lock().unwrap();
        match &i.source {
            Source::Boot => {
                drop(i);
                self.boot.scanout()
            }
            Source::Blank => None,
            Source::Frame { mode, memory } => Some(Scanout::new(*mode, self.generation(), memory.clone(), 0)),
        }
    }

    fn frame(&self) -> Option<u64> {
        let i = self.inner.lock().unwrap();
        (!matches!(i.source, Source::Boot)).then(|| {
            let now = self.created.elapsed().as_millis().min(u64::MAX as u128 - 1) as u64 + 1;
            self.asked.store(now, Ordering::Relaxed);
            self.frame.load(Ordering::Acquire)
        })
    }

    fn cursor(&self) -> Option<Cursor> {
        self.inner.lock().unwrap().cursor.clone()
    }

    fn accelerator(&self) -> Option<String> {
        self.inner.lock().unwrap().accelerator.clone()
    }
}
