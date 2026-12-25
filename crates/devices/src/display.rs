//! Device-agnostic view of a guest display, consumed by the GUI.
//!
//! A display device (the Bochs/QEMU "std VGA" in [`crate::bochs`] today, a virtio-gpu
//! scanout later) implements [`Display`]. The GUI polls [`Display::generation`] (a cheap
//! atomic) and, when it changed, asks for the new [`Scanout`]. Pixels are read straight
//! from the guest-visible framebuffer memory: there is no per-frame callback and the guest
//! never exits to the host to draw.

use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::sync::Arc;

/// Pixel layouts the host knows how to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    /// 32 bits per pixel, bytes in memory are B, G, R, unused (little-endian `0x00RRGGBB`).
    Bgrx8888,
}

impl PixelFormat {
    pub fn bytes_per_pixel(self) -> u32 {
        4
    }
}

/// The geometry the guest is currently scanning out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayMode {
    pub width: u32,
    pub height: u32,
    /// Bytes between the starts of two consecutive rows.
    pub stride: u32,
    pub format: PixelFormat,
}

impl DisplayMode {
    /// Bytes needed to hold the visible picture (last row only needs `width` pixels).
    pub fn visible_bytes(&self) -> usize {
        if self.height == 0 {
            return 0;
        }
        (self.height as usize - 1) * self.stride as usize + self.width as usize * self.format.bytes_per_pixel() as usize
    }
}

/// Page-aligned, zero-initialised host memory that backs a guest framebuffer. It is mapped into
/// the guest with `Vm::map_memory`, so guest pixel writes never exit to the host.
pub struct FbMemory {
    ptr: *mut u8,
    size: usize,
}

// Plain memory shared with the guest (like RAM): races are the guest's and the viewer's business.
unsafe impl Send for FbMemory {}
unsafe impl Sync for FbMemory {}

impl FbMemory {
    pub fn new(size: usize) -> Self {
        let layout = Layout::from_size_align(size, 4096).expect("framebuffer layout");
        let ptr = unsafe { alloc_zeroed(layout) };
        assert!(!ptr.is_null(), "out of memory allocating {size} bytes of video memory");
        Self { ptr, size }
    }

    pub fn as_ptr(&self) -> *mut u8 {
        self.ptr
    }

    pub fn size(&self) -> usize {
        self.size
    }

    /// Zeroes `len` bytes starting at `offset` (clamped to the memory size).
    pub fn clear(&self, offset: usize, len: usize) {
        let offset = offset.min(self.size);
        let len = len.min(self.size - offset);
        unsafe { std::ptr::write_bytes(self.ptr.add(offset), 0, len) };
    }
}

impl Drop for FbMemory {
    fn drop(&mut self) {
        unsafe { dealloc(self.ptr, Layout::from_size_align(self.size, 4096).unwrap()) };
    }
}

/// What a viewer needs to draw one frame: the mode and where the top-left pixel lives.
/// Keeps the memory alive for as long as it exists.
#[derive(Clone)]
pub struct Scanout {
    pub mode: DisplayMode,
    /// Value of [`Display::generation`] when this scanout was taken.
    pub generation: u64,
    memory: Arc<FbMemory>,
    /// Byte offset of the first visible pixel inside `memory`.
    offset: usize,
}

impl Scanout {
    pub fn new(mode: DisplayMode, generation: u64, memory: Arc<FbMemory>, offset: usize) -> Self {
        Self { mode, generation, memory, offset }
    }

    /// Copies the visible picture into `dst` as tightly packed rows (`width * 4` bytes each,
    /// stride removed). Returns false if the mode does not fit the memory.
    pub fn copy_packed(&self, dst: &mut Vec<u8>) -> bool {
        let m = &self.mode;
        let row = m.width as usize * m.format.bytes_per_pixel() as usize;
        if self.offset + m.visible_bytes() > self.memory.size() || row == 0 {
            return false;
        }
        dst.resize(row * m.height as usize, 0);
        let base = unsafe { self.memory.as_ptr().add(self.offset) };
        if m.stride as usize == row {
            unsafe { std::ptr::copy_nonoverlapping(base, dst.as_mut_ptr(), dst.len()) };
        } else {
            for y in 0..m.height as usize {
                unsafe { std::ptr::copy_nonoverlapping(base.add(y * m.stride as usize), dst.as_mut_ptr().add(y * row), row) };
            }
        }
        true
    }

    /// True if the visible picture equals `packed` (as produced by [`Scanout::copy_packed`]).
    /// Cheaper than copying first: no allocation, and it stops at the first difference.
    pub fn eq_packed(&self, packed: &[u8]) -> bool {
        let m = &self.mode;
        let row = m.width as usize * m.format.bytes_per_pixel() as usize;
        if row == 0 || packed.len() != row * m.height as usize || self.offset + m.visible_bytes() > self.memory.size() {
            return false;
        }
        let base = unsafe { self.memory.as_ptr().add(self.offset) };
        (0..m.height as usize).all(|y| {
            let live = unsafe { std::slice::from_raw_parts(base.add(y * m.stride as usize), row) };
            live == &packed[y * row..(y + 1) * row]
        })
    }

    /// The visible bytes, `stride` apart (read-only view; the guest may be writing concurrently).
    ///
    /// # Safety
    /// The contents are only a snapshot-in-progress: do not rely on them being consistent.
    pub unsafe fn as_slice(&self) -> &[u8] {
        let len = self.mode.visible_bytes().min(self.memory.size().saturating_sub(self.offset));
        unsafe { std::slice::from_raw_parts(self.memory.as_ptr().add(self.offset), len) }
    }
}

/// A guest-visible screen.
pub trait Display: Send + Sync {
    /// Incremented on every mode change, enable and disable. Does not change when only pixels do.
    fn generation(&self) -> u64;
    /// The current scanout, or `None` while the guest has not enabled the display (or uses a
    /// format the host cannot show).
    fn scanout(&self) -> Option<Scanout>;
    /// Sequence number of the last complete frame, for devices that know when the picture changes (a GPU).
    /// Their scanout memory is never written after being handed out. `None`: compare the pixels instead.
    fn frame(&self) -> Option<u64> {
        None
    }
    /// The pointer image when the guest uses a hardware cursor (then it is not part of the picture).
    fn cursor(&self) -> Option<Cursor> {
        None
    }
    /// What draws this screen, for the user ("NVIDIA GeForce ..."); `None` = no 3D acceleration.
    fn accelerator(&self) -> Option<String> {
        None
    }
}

/// Hardware cursor of the guest.
#[derive(Clone)]
pub struct Cursor {
    /// Changes with the image (not with the position).
    pub generation: u64,
    pub width: u32,
    pub height: u32,
    pub hot_x: u32,
    pub hot_y: u32,
    /// Top-left of the image is at `(x - hot_x, y - hot_y)` in guest pixels.
    pub x: i32,
    pub y: i32,
    /// Packed BGRA, premultiplied alpha. Empty: the guest hid the pointer.
    pub pixels: Arc<Vec<u8>>,
}

/// Lets a device that owns host memory expose it as guest-physical memory (and take it back
/// when the OS moves or disables the BAR). Implemented by the VMM on top of `hv::Vm`.
pub trait MemoryMapper: Send + Sync {
    /// Maps `size` bytes of `host` at guest-physical `gpa`, read/write, no execute.
    fn map(&self, gpa: u64, host: *mut u8, size: u64) -> Result<(), String>;
    fn unmap(&self, gpa: u64, size: u64) -> Result<(), String>;
}
