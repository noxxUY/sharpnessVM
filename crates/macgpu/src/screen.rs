//! The display: the page shared with the driver, the modes, and the pictures it presents.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use devices::display::{Display, DisplayMode, FbMemory, PixelFormat, Scanout};
use devices::mem::{GuestMemoryAccess, GuestMemoryExt};

use crate::bytes::{u8_at, u32_at, u64_at};
use crate::task::{PAGE, Record, Task};

/// Windows wider than this make the guest's own driver fail, so no mode is.
const MAX_WIDTH: u32 = 2048;
const MAX_HEIGHT: u32 = 2048;
const OTHER_MODES: [(u32, u32); 5] = [(1920, 1080), (1600, 900), (1440, 900), (1280, 800), (1024, 768)];

const EVENTS: u64 = 0x100;
const EVENTS_ENABLED: u64 = 0x104;
const TO_ACKNOWLEDGE: u64 = 0x200;
const EVENT_PRESENTED: u32 = 2;
const EVENT_CONNECTED: u32 = 4;

/// What the window shows. Every picture gets memory of its own, as [`Display::frame`] asks.
pub struct Screen {
    /// Shown until the driver presents its first picture.
    start: Arc<dyn Display>,
    now: Mutex<Option<(DisplayMode, Arc<FbMemory>)>>,
    generation: AtomicU64,
    frame: AtomicU64,
}

impl Display for Screen {
    fn generation(&self) -> u64 {
        // Both only grow, so any change of either is seen.
        self.generation.load(Ordering::Acquire) + self.start.generation()
    }
    fn scanout(&self) -> Option<Scanout> {
        let now = self.now.lock().unwrap();
        let Some((mode, memory)) = now.as_ref() else {
            let mut s = self.start.scanout()?;
            s.generation = self.generation();
            return Some(s);
        };
        Some(Scanout::new(*mode, self.generation(), memory.clone(), 0))
    }
    fn frame(&self) -> Option<u64> {
        // The plain display does not count its pictures.
        self.now.lock().unwrap().as_ref().map(|_| self.frame.load(Ordering::Acquire))
    }
}

pub struct Port {
    mem: Arc<dyn GuestMemoryAccess>,
    modes: Vec<(u32, u32)>,
    /// Address of the shared page, once the driver named it.
    page: Option<u64>,
    serial: u32,
    connected: bool,
    presents: u64,
    /// Pictures not shown any more and free to be written again.
    spare: Vec<Arc<FbMemory>>,
    pub screen: Arc<Screen>,
}

impl Port {
    pub fn new(mem: Arc<dyn GuestMemoryAccess>, preferred: (u32, u32), start: Arc<dyn Display>) -> Self {
        let first = (preferred.0.min(MAX_WIDTH), preferred.1.min(MAX_HEIGHT));
        let mut modes = vec![first];
        modes.extend(OTHER_MODES.into_iter().filter(|&m| m != first));
        let screen = Arc::new(Screen { start, now: Mutex::new(None), generation: AtomicU64::new(0), frame: AtomicU64::new(0) });
        Self { mem, modes, page: None, serial: 0, connected: false, presents: 0, spare: Vec::new(), screen }
    }

    pub fn reset(&mut self) {
        self.page = None;
        self.connected = false;
        self.presents = 0;
        *self.screen.now.lock().unwrap() = None;
        self.screen.generation.fetch_add(1, Ordering::Release);
    }

    /// The driver gave the shared page: describes the display and reports it. True = interrupt.
    pub fn share(&mut self, page: u64) -> bool {
        let mut b = vec![0u8; PAGE as usize];
        let mut put = |at: usize, v: &[u8]| b[at..at + v.len()].copy_from_slice(v);
        put(0x000, &1u32.to_le_bytes());
        put(0x004, b"SharpnessVM");
        // About 100 dots per inch: pictures are not scaled.
        let mm = |pixels: u32| (pixels * 254 / 1000) as u16;
        let (w, h) = (mm(self.modes[0].0), mm(self.modes[0].1));
        put(0x014, &w.to_le_bytes());
        put(0x016, &h.to_le_bytes());
        // No pointer of the hardware yet: the guest draws its own.
        put(0x01C, &1024u32.to_le_bytes());
        put(0x024, &f32::from(w).to_le_bytes());
        put(0x028, &f32::from(h).to_le_bytes());
        // sRGB: red, green, blue, white.
        for (i, v) in [0.64f32, 0.33, 0.30, 0.60, 0.15, 0.06, 0.3127, 0.3290].iter().enumerate() {
            put(0x02C + 4 * i, &v.to_le_bytes());
        }
        b[0x050] = 1;
        let mut put = |at: usize, v: &[u8]| b[at..at + v.len()].copy_from_slice(v);
        put(0x058, &1u64.to_le_bytes());
        for (at, nits) in [(0x070, 0.0f32), (0x074, 100.0), (0x078, 100.0)] {
            put(at, &nits.to_le_bytes());
        }
        put(0x208, &(self.modes.len() as u16).to_le_bytes());
        for (i, &(w, h)) in self.modes.iter().enumerate() {
            put(0x210 + 16 * i, &(w | h << 16).to_le_bytes());
            put(0x214 + 16 * i, &(60u32 << 16).to_le_bytes());
        }
        for matrix in [0xA10, 0xA40] {
            for i in 0..3 {
                put(matrix + 20 * i, &1f32.to_le_bytes());
            }
        }
        put(0xA74, b"5348564D-0000-4000-8000-000000000001");
        // What the driver enabled before must survive.
        let enabled = self.mem.read_u32(page + EVENTS_ENABLED).unwrap_or(0);
        b[EVENTS_ENABLED as usize..][..4].copy_from_slice(&enabled.to_le_bytes());
        if self.mem.write_bytes(page, &b).is_err() {
            return false;
        }
        self.page = Some(page);
        self.serial += 1;
        self.connected = false;
        let _ = self.mem.write_u32(page + TO_ACKNOWLEDGE, self.serial);
        self.raise(EVENT_CONNECTED)
    }

    /// The driver saw the description number `value`.
    pub fn acknowledge(&mut self, value: u32) {
        self.connected |= value == self.serial;
        log::info!("macgpu: display acknowledged ({value} of {}), connected {}", self.serial, self.connected);
    }

    /// True = the driver wants an interrupt for it.
    fn raise(&self, event: u32) -> bool {
        let Some(page) = self.page else { return false };
        let Some(p) = self.mem.host_ptr(page + EVENTS, 4) else { return false };
        // The driver clears this word at the same time; the page is aligned, so the word is.
        unsafe { std::sync::atomic::AtomicU32::from_ptr(p.cast()) }.fetch_or(event, Ordering::SeqCst);
        self.mem.read_u32(page + EVENTS_ENABLED).is_ok_and(|e| e & event != 0)
    }

    /// Whether an event the driver enabled later is still waiting.
    pub fn waiting(&self) -> bool {
        self.page.is_some_and(|p| {
            self.mem.read_u32(p + EVENTS).unwrap_or(0) & self.mem.read_u32(p + EVENTS_ENABLED).unwrap_or(0) != 0
        })
    }

    /// Shows the surface of `record`, an object of the kernel's task. True = interrupt.
    pub fn present(&mut self, kernel: &Task, reference: u32, record: Option<&Record>) -> bool {
        if reference != 0 && self.show(kernel, record).is_none() {
            log::warn!("macgpu: surface {reference} cannot be shown: {record:02x?}");
        }
        self.presents += 1;
        if let Some(page) = self.page {
            let _ = self.mem.write_bytes(page + 0xF98, &self.presents.to_le_bytes());
            let _ = self.mem.write_u32(page + 0xFA0, reference);
        }
        self.raise(EVENT_PRESENTED)
    }

    fn show(&mut self, kernel: &Task, record: Option<&Record>) -> Option<()> {
        let r = record.filter(|r| r.kind == 4)?;
        let base = u64::from(u32_at(&r.data, 8)) * PAGE;
        let rgba = match &u32_at(&r.data, 0xC).to_le_bytes() {
            b"BGRA" | b"ARGB" => false,
            b"RGBA" | b"ABGR" => true,
            _ => return None,
        };
        let plane = &r.data.get(0x14..0x24)?;
        let (offset, width, height) = (u32_at(plane, 0), u32_at(plane, 4), u32_at(plane, 8));
        let pitch = u32_at(plane, 12) & 0xFF_FFFF;
        if width == 0 || height == 0 || width > MAX_WIDTH || height > MAX_HEIGHT || pitch < width * 4 || u8_at(plane, 15) != 4 {
            return None;
        }
        if u64::from(offset) + u64::from(pitch) * u64::from(height) > u64_at(&r.data, 0) {
            return None;
        }
        let mode = DisplayMode { width, height, stride: width * 4, format: PixelFormat::Bgrx8888 };
        let size = mode.visible_bytes();
        let free = self.spare.iter().position(|m| m.size() == size && Arc::strong_count(m) == 1);
        let mut memory = match free {
            Some(i) => self.spare.swap_remove(i),
            None => {
                self.spare.retain(|m| m.size() == size);
                Arc::new(FbMemory::new(size))
            }
        };
        Arc::get_mut(&mut memory)?;
        // Nobody else has it (checked above), and it is `size` bytes long.
        let pixels = unsafe { std::slice::from_raw_parts_mut(memory.as_ptr(), size) };
        for (y, row) in pixels.chunks_exact_mut(width as usize * 4).enumerate() {
            kernel.read_into(base + u64::from(offset) + y as u64 * u64::from(pitch), row)?;
            if rgba {
                row.chunks_exact_mut(4).for_each(|p| p.swap(0, 2));
            }
        }
        let old = self.screen.now.lock().unwrap().replace((mode, memory));
        if old.as_ref().is_none_or(|o| o.0 != mode) {
            self.screen.generation.fetch_add(1, Ordering::Release);
        }
        self.screen.frame.fetch_add(1, Ordering::Release);
        self.spare.extend(old.map(|o| o.1).filter(|_| self.spare.len() < 4));
        Some(())
    }
}
