//! Bochs/QEMU "std VGA" display (PCI `1234:1111`), dispi interface only.
//!
//! * BAR0: 32 MiB linear framebuffer, backed by host memory that the VMM maps into the guest
//!   (no exits on pixel writes). The mapping follows the BAR through [`PciFunction::bar_moved`].
//! * BAR2: 4 KiB MMIO, laid out like QEMU's `bochs-display`: dispi registers at `0x500`
//!   (register `n` at `0x500 + 2n`), QEMU extended registers at `0x600`, VGA port window at
//!   `0x400` (accepted and ignored: there is no legacy VGA).
//!
//! The stock Linux `bochs` DRM driver and the firmware's GOP use exactly this interface.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::bus::{from_u64, to_u64};
use crate::display::{Display, DisplayMode, FbMemory, MemoryMapper, PixelFormat, Scanout};
use crate::pci::{BarSpec, PciFunction, PciIds};

pub const VENDOR: u16 = 0x1234;
pub const DEVICE: u16 = 0x1111;
/// Holds two 2560x1440x32 frames (or 1920x1080 with room to spare).
pub const VRAM_SIZE: u64 = 32 << 20;
pub const MMIO_SIZE: u64 = 4096;
pub const BAR_FB: u8 = 0;
pub const BAR_MMIO: u8 = 2;
/// Offset of dispi register 0 inside BAR2.
pub const DISPI_BASE: u64 = 0x500;

pub const DISPI_ID0: u16 = 0xB0C0;
pub const DISPI_ID5: u16 = 0xB0C5;
pub const INDEX_ID: u16 = 0;
pub const INDEX_XRES: u16 = 1;
pub const INDEX_YRES: u16 = 2;
pub const INDEX_BPP: u16 = 3;
pub const INDEX_ENABLE: u16 = 4;
pub const INDEX_BANK: u16 = 5;
pub const INDEX_VIRT_WIDTH: u16 = 6;
pub const INDEX_VIRT_HEIGHT: u16 = 7;
pub const INDEX_X_OFFSET: u16 = 8;
pub const INDEX_Y_OFFSET: u16 = 9;
pub const INDEX_VIDEO_MEMORY_64K: u16 = 10;

pub const ENABLED: u16 = 0x01;
pub const GETCAPS: u16 = 0x02;
pub const LFB_ENABLED: u16 = 0x40;
pub const NOCLEARMEM: u16 = 0x80;

const MAX_XRES: u16 = 16000;
const MAX_YRES: u16 = 12000;
const MAX_BPP: u16 = 32;

#[derive(Default)]
struct Regs {
    id: u16,
    xres: u16,
    yres: u16,
    bpp: u16,
    enable: u16,
    bank: u16,
    virt_width: u16,
    virt_height: u16,
    x_offset: u16,
    y_offset: u16,
}

struct Inner {
    regs: Regs,
    /// Mode derived from the registers; `None` when disabled or not showable.
    mode: Option<DisplayMode>,
    /// Byte offset of the visible window (panning) inside video memory.
    offset: usize,
}

struct Shared {
    memory: Arc<FbMemory>,
    /// EDID block read through BAR2 `0x000..0x080`.
    edid: [u8; 128],
    inner: Mutex<Inner>,
    generation: AtomicU64,
}

impl Shared {
    /// Recomputes the scanout from the registers; bumps the generation when it changed.
    fn refresh(&self, inner: &mut Inner) {
        let r = &inner.regs;
        let bytes = (r.bpp as u64).div_ceil(8);
        let stride = r.virt_width as u64 * bytes;
        let fits = |h: u64| stride * h <= self.memory.size() as u64;
        let (mode, offset) = if r.enable & ENABLED != 0 && r.bpp == 32 && r.xres > 0 && r.yres > 0 && fits(r.yres as u64) {
            let offset = r.y_offset as u64 * stride + r.x_offset as u64 * bytes;
            let mode = DisplayMode { width: r.xres as u32, height: r.yres as u32, stride: stride as u32, format: PixelFormat::Bgrx8888 };
            if offset as usize + mode.visible_bytes() <= self.memory.size() { (Some(mode), offset as usize) } else { (None, 0) }
        } else {
            (None, 0)
        };
        if mode != inner.mode {
            self.generation.fetch_add(1, Ordering::Release);
        }
        inner.mode = mode;
        inner.offset = offset;
    }

    fn write_reg(&self, index: u16, val: u16) {
        let mut inner = self.inner.lock().unwrap();
        let vram = self.memory.size() as u64;
        let r = &mut inner.regs;
        match index {
            INDEX_ID => {
                if (DISPI_ID0..=DISPI_ID5).contains(&val) {
                    r.id = val;
                }
            }
            INDEX_XRES => {
                if val <= MAX_XRES {
                    r.xres = val;
                    r.virt_width = r.virt_width.max(val);
                }
            }
            INDEX_YRES => {
                if val <= MAX_YRES {
                    r.yres = val;
                }
            }
            INDEX_BPP => {
                if matches!(val, 0 | 4 | 8 | 15 | 16 | 24 | 32) {
                    r.bpp = if val == 0 { 8 } else { val };
                }
            }
            INDEX_BANK => r.bank = val,
            INDEX_VIRT_WIDTH => {
                let bytes = (r.bpp as u64).div_ceil(8).max(1);
                if val >= r.xres && val as u64 * bytes * r.yres as u64 <= vram {
                    r.virt_width = val;
                    let stride = val as u64 * bytes;
                    r.virt_height = (vram / stride.max(1)).min(65535) as u16;
                }
            }
            INDEX_VIRT_HEIGHT => r.virt_height = val,
            INDEX_X_OFFSET => r.x_offset = val,
            INDEX_Y_OFFSET => r.y_offset = val,
            INDEX_ENABLE => {
                let was_enabled = r.enable & ENABLED != 0;
                if val & ENABLED != 0 {
                    let bytes = (r.bpp as u64).div_ceil(8).max(1);
                    if r.xres == 0 || r.yres == 0 || r.xres as u64 * bytes * r.yres as u64 > vram {
                        return; // refuse impossible modes, like QEMU
                    }
                    if !was_enabled {
                        r.virt_width = r.virt_width.max(r.xres);
                        r.x_offset = 0;
                        r.y_offset = 0;
                        r.virt_height = (vram / (r.virt_width as u64 * bytes)).min(65535) as u16;
                    }
                    if val & NOCLEARMEM == 0 {
                        let stride = r.virt_width as u64 * bytes;
                        self.memory.clear(0, (stride * r.yres as u64) as usize);
                    }
                    r.enable = val & (ENABLED | LFB_ENABLED | NOCLEARMEM);
                } else {
                    r.enable = val & GETCAPS;
                }
            }
            _ => {}
        }
        self.refresh(&mut inner);
    }

    fn read_reg(&self, index: u16) -> u16 {
        let inner = self.inner.lock().unwrap();
        let r = &inner.regs;
        let caps = r.enable & GETCAPS != 0;
        match index {
            INDEX_ID => DISPI_ID5,
            INDEX_XRES => if caps { MAX_XRES } else { r.xres },
            INDEX_YRES => if caps { MAX_YRES } else { r.yres },
            INDEX_BPP => if caps { MAX_BPP } else { r.bpp },
            INDEX_ENABLE => r.enable,
            INDEX_BANK => r.bank,
            INDEX_VIRT_WIDTH => r.virt_width,
            INDEX_VIRT_HEIGHT => r.virt_height,
            INDEX_X_OFFSET => r.x_offset,
            INDEX_Y_OFFSET => r.y_offset,
            INDEX_VIDEO_MEMORY_64K => (self.memory.size() >> 16) as u16,
            _ => 0,
        }
    }

    /// 32-bit view of BAR2 at an aligned offset.
    fn read32(&self, off: u64) -> u32 {
        match off {
            o if (DISPI_BASE..DISPI_BASE + 0x20).contains(&o) => {
                let i = ((o - DISPI_BASE) / 2) as u16;
                self.read_reg(i) as u32 | (self.read_reg(i + 1) as u32) << 16
            }
            0x600 => 8,           // QEMU_EXT_REG_SIZE: two extended registers
            0x604 => 0x1e1e1e1e,  // byte order register: little endian
            _ => 0,
        }
    }
}

impl Display for Shared {
    fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    fn scanout(&self) -> Option<Scanout> {
        let inner = self.inner.lock().unwrap();
        let mode = inner.mode?;
        Some(Scanout::new(mode, self.generation.load(Ordering::Acquire), self.memory.clone(), inner.offset))
    }
}

/// The PCI function. Keep the returned [`Display`] for the GUI.
pub struct BochsDisplay {
    shared: Arc<Shared>,
    mapper: Arc<dyn MemoryMapper>,
    mapped_at: Option<u64>,
}

impl BochsDisplay {
    pub fn new(mapper: Arc<dyn MemoryMapper>) -> (Self, Arc<dyn Display>) {
        Self::with_preferred(mapper, crate::edid::DEFAULT_RESOLUTION)
    }

    /// `preferred` is the size the guest's driver should pick (advertised through the EDID).
    pub fn with_preferred(mapper: Arc<dyn MemoryMapper>, preferred: (u32, u32)) -> (Self, Arc<dyn Display>) {
        let shared = Arc::new(Shared {
            memory: Arc::new(FbMemory::new(VRAM_SIZE as usize)),
            edid: crate::edid::generate(preferred.0, preferred.1),
            inner: Mutex::new(Inner { regs: Regs { id: DISPI_ID5, bpp: 32, ..Default::default() }, mode: None, offset: 0 }),
            generation: AtomicU64::new(0),
        });
        (Self { shared: shared.clone(), mapper, mapped_at: None }, shared)
    }

    fn unmap(&mut self) {
        if let Some(gpa) = self.mapped_at.take() {
            if let Err(e) = self.mapper.unmap(gpa, VRAM_SIZE) {
                log::warn!("unmapping video memory at {gpa:#x}: {e}");
            }
        }
    }
}

impl Drop for BochsDisplay {
    fn drop(&mut self) {
        self.unmap();
    }
}

impl PciFunction for BochsDisplay {
    fn ids(&self) -> PciIds {
        PciIds { vendor: VENDOR, device: DEVICE, class: 0x03_00_00, revision: 2, subsystem_vendor: 0x1AF4, subsystem: 0x1100 }
    }

    fn bars(&self) -> Vec<BarSpec> {
        vec![
            BarSpec { index: BAR_FB, size: VRAM_SIZE, is_64bit: false, prefetchable: true },
            BarSpec { index: BAR_MMIO, size: MMIO_SIZE, is_64bit: false, prefetchable: false },
        ]
    }

    fn config_read(&mut self, _offset: u16, data: &mut [u8]) {
        data.fill(0);
    }

    fn config_write(&mut self, _offset: u16, _data: &[u8]) {}

    fn bar_read(&mut self, bar: u8, offset: u64, data: &mut [u8]) {
        if bar != BAR_MMIO {
            // BAR0 is normally mapped as memory and never reaches us; read as zero if it does.
            data.fill(0);
            return;
        }
        if offset < self.shared.edid.len() as u64 {
            for (i, b) in data.iter_mut().enumerate() {
                *b = self.shared.edid.get(offset as usize + i).copied().unwrap_or(0);
            }
            return;
        }
        let v = (self.shared.read32(offset & !3) as u64) >> ((offset & 3) * 8);
        from_u64(v, data);
    }

    fn bar_write(&mut self, bar: u8, offset: u64, data: &[u8]) {
        if bar != BAR_MMIO || !(DISPI_BASE..DISPI_BASE + 0x20).contains(&offset) {
            return;
        }
        // Registers are 16 bits wide; wider accesses write consecutive registers.
        let value = to_u64(data);
        let first = (offset - DISPI_BASE) / 2;
        if data.len() >= 2 && offset % 2 == 0 {
            for i in 0..(data.len() / 2) as u64 {
                self.shared.write_reg((first + i) as u16, (value >> (16 * i)) as u16);
            }
        }
    }

    fn bar_moved(&mut self, bar: u8, addr: Option<u64>) {
        if bar != BAR_FB {
            return;
        }
        self.unmap();
        if let Some(gpa) = addr {
            match self.mapper.map(gpa, self.shared.memory.as_ptr(), VRAM_SIZE) {
                Ok(()) => self.mapped_at = Some(gpa),
                Err(e) => log::error!("mapping video memory at {gpa:#x}: {e}"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Recorder(Mutex<Vec<(bool, u64)>>);
    impl MemoryMapper for Recorder {
        fn map(&self, gpa: u64, _host: *mut u8, _size: u64) -> Result<(), String> {
            self.0.lock().unwrap().push((true, gpa));
            Ok(())
        }
        fn unmap(&self, gpa: u64, _size: u64) -> Result<(), String> {
            self.0.lock().unwrap().push((false, gpa));
            Ok(())
        }
    }

    fn w(d: &mut BochsDisplay, reg: u16, v: u16) {
        d.bar_write(BAR_MMIO, DISPI_BASE + reg as u64 * 2, &v.to_le_bytes());
    }
    fn r(d: &mut BochsDisplay, reg: u16) -> u16 {
        let mut b = [0u8; 2];
        d.bar_read(BAR_MMIO, DISPI_BASE + reg as u64 * 2, &mut b);
        u16::from_le_bytes(b)
    }

    fn set_mode(d: &mut BochsDisplay, w_: u16, h: u16, flags: u16) {
        w(d, INDEX_ENABLE, 0);
        w(d, INDEX_BPP, 32);
        w(d, INDEX_XRES, w_);
        w(d, INDEX_YRES, h);
        w(d, INDEX_VIRT_WIDTH, w_);
        w(d, INDEX_ENABLE, ENABLED | LFB_ENABLED | flags);
    }

    #[test]
    fn id_and_vram_size() {
        let (mut d, _) = BochsDisplay::new(Arc::new(Recorder::default()));
        assert_eq!(r(&mut d, INDEX_ID), DISPI_ID5);
        assert_eq!(r(&mut d, INDEX_VIDEO_MEMORY_64K), 512);
        let mut b = [0u8; 4];
        d.bar_read(BAR_MMIO, 0x600, &mut b);
        assert_eq!(u32::from_le_bytes(b), 8);
    }

    #[test]
    fn mode_set_and_generation() {
        let (mut d, disp) = BochsDisplay::new(Arc::new(Recorder::default()));
        assert!(disp.scanout().is_none());
        let g0 = disp.generation();
        set_mode(&mut d, 1024, 768, 0);
        let s = disp.scanout().expect("enabled");
        assert_eq!((s.mode.width, s.mode.height, s.mode.stride), (1024, 768, 4096));
        assert!(disp.generation() > g0);
        let g1 = disp.generation();
        // Writing the same registers again does not change the scanout.
        w(&mut d, INDEX_Y_OFFSET, 0);
        assert_eq!(disp.generation(), g1);
        set_mode(&mut d, 800, 600, 0);
        assert_eq!(disp.scanout().unwrap().mode.width, 800);
        assert!(disp.generation() > g1);
        w(&mut d, INDEX_ENABLE, 0);
        assert!(disp.scanout().is_none());
    }

    #[test]
    fn rejects_impossible_modes_and_clears_memory() {
        let (mut d, disp) = BochsDisplay::new(Arc::new(Recorder::default()));
        unsafe { d.shared.memory.as_ptr().write(0xAA) };
        set_mode(&mut d, 1024, 768, NOCLEARMEM);
        assert_eq!(unsafe { d.shared.memory.as_ptr().read() }, 0xAA);
        set_mode(&mut d, 1024, 768, 0);
        assert_eq!(unsafe { d.shared.memory.as_ptr().read() }, 0);
        // 16000 x 12000 x 4 bytes does not fit in the video memory.
        w(&mut d, INDEX_ENABLE, 0);
        w(&mut d, INDEX_XRES, 16000);
        w(&mut d, INDEX_YRES, 12000);
        w(&mut d, INDEX_ENABLE, ENABLED);
        assert!(disp.scanout().is_none());
    }

    #[test]
    fn panning_moves_the_visible_window() {
        let (mut d, disp) = BochsDisplay::new(Arc::new(Recorder::default()));
        w(&mut d, INDEX_ENABLE, 0);
        w(&mut d, INDEX_BPP, 32);
        w(&mut d, INDEX_XRES, 640);
        w(&mut d, INDEX_YRES, 480);
        w(&mut d, INDEX_VIRT_WIDTH, 640);
        w(&mut d, INDEX_ENABLE, ENABLED | LFB_ENABLED);
        unsafe { d.shared.memory.as_ptr().add(480 * 640 * 4).write(7) }; // first pixel of virtual row 480
        w(&mut d, INDEX_Y_OFFSET, 480);
        let mut packed = Vec::new();
        assert!(disp.scanout().unwrap().copy_packed(&mut packed));
        assert_eq!(packed[0], 7);
        assert_eq!(packed.len(), 640 * 480 * 4);
    }

    #[test]
    fn bar_moves_remap_video_memory() {
        let rec = Arc::new(Recorder::default());
        let (mut d, _) = BochsDisplay::new(rec.clone());
        d.bar_moved(BAR_MMIO, Some(0xD000_0000)); // not the framebuffer BAR: ignored
        d.bar_moved(BAR_FB, Some(0xC100_0000));
        d.bar_moved(BAR_FB, Some(0xC200_0000));
        d.bar_moved(BAR_FB, None);
        assert_eq!(
            rec.0.lock().unwrap().as_slice(),
            &[(true, 0xC100_0000), (false, 0xC100_0000), (true, 0xC200_0000), (false, 0xC200_0000)]
        );
    }

    #[test]
    fn edid_is_readable_and_follows_the_preferred_mode() {
        let (mut d, _) = BochsDisplay::with_preferred(Arc::new(Recorder::default()), (1280, 720));
        let mut e = [0u8; 128];
        // Byte-wise, like memcpy_fromio.
        for (i, b) in e.iter_mut().enumerate() {
            let mut x = [0u8];
            d.bar_read(BAR_MMIO, i as u64, &mut x);
            *b = x[0];
        }
        assert_eq!(e, crate::edid::generate(1280, 720));
        // 32-bit reads agree.
        let mut q = [0u8; 4];
        d.bar_read(BAR_MMIO, 54, &mut q);
        assert_eq!(&q[..], &e[54..58]);
        // Past the EDID, the old layout is intact.
        d.bar_read(BAR_MMIO, 0x600, &mut q);
        assert_eq!(u32::from_le_bytes(q), 8);
    }

    #[test]
    fn a_1920x1080_double_buffer_fits() {
        let (mut d, disp) = BochsDisplay::new(Arc::new(Recorder::default()));
        set_mode(&mut d, 1920, 1080, 0);
        assert_eq!(disp.scanout().unwrap().mode.stride, 7680);
        assert!(r(&mut d, INDEX_VIRT_HEIGHT) >= 2 * 1080, "virt height {}", r(&mut d, INDEX_VIRT_HEIGHT));
    }
}
