//! Device-agnostic view of a guest display, consumed by the GUI.
//!
//! A display device (the Bochs/QEMU "std VGA" in [`crate::bochs`] today, a virtio-gpu
//! scanout later) implements [`Display`]. The GUI polls [`Display::generation`] (a cheap
//! atomic) and, when it changed, asks for the new [`Scanout`]. Pixels are read straight
//! from the guest-visible framebuffer memory: there is no per-frame callback and the guest
//! never exits to the host to draw.

use std::sync::Arc;

use section::Section;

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

/// Zero-initialised memory with a name, so that another process of the same user can map it too.
pub struct Mapping {
    ptr: *mut u8,
    size: usize,
    name: String,
    section: Section,
}

// Plain memory shared with the guest (like RAM): races are the guest's and the viewer's business.
unsafe impl Send for Mapping {}
unsafe impl Sync for Mapping {}

impl Mapping {
    fn create(size: usize) -> std::io::Result<Self> {
        let (section, name) = Section::create(size)?;
        Ok(Self { ptr: section.map(size, true)?, size, name, section })
    }

    /// Maps, read-only, the memory another process created under `name`. Fails if it is smaller than `size`.
    pub fn open(name: &str, size: usize) -> std::io::Result<Self> {
        let section = Section::open(name, size)?;
        Ok(Self { ptr: section.map(size, false)?, size, name: name.to_string(), section })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn size(&self) -> usize {
        self.size
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: from `Section::map`, with this size, and nobody has the pointer without the `Mapping`.
        unsafe { self.section.unmap(self.ptr, self.size) }
    }
}

#[cfg(windows)]
mod section {
    use std::hash::{BuildHasher, RandomState};
    use std::io::Result;
    use std::sync::atomic::{AtomicU64, Ordering};

    use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, INVALID_HANDLE_VALUE};
    use windows::Win32::System::Memory::{
        CreateFileMappingW, FILE_MAP_ALL_ACCESS, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, OpenFileMappingW, PAGE_READWRITE,
        UnmapViewOfFile,
    };
    use windows::core::HSTRING;

    pub struct Section(HANDLE);

    impl Section {
        pub fn create(size: usize) -> Result<(Self, String)> {
            static COUNT: AtomicU64 = AtomicU64::new(0);
            // `RandomState` is seeded by the system: names cannot be guessed and taken beforehand.
            let random = || RandomState::new().hash_one(std::process::id());
            let n = COUNT.fetch_add(1, Ordering::Relaxed);
            let name = format!("Local\\SharpnessVM-{}-{n}-{:016x}{:016x}", std::process::id(), random(), random());
            let len = size as u64;
            let section = unsafe {
                CreateFileMappingW(INVALID_HANDLE_VALUE, None, PAGE_READWRITE, (len >> 32) as u32, len as u32, &HSTRING::from(&name))
            }?;
            let existed = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
            let section = Self(section);
            if existed {
                return Err(std::io::ErrorKind::AlreadyExists.into());
            }
            Ok((section, name))
        }

        pub fn open(name: &str, _size: usize) -> Result<Self> {
            Ok(Self(unsafe { OpenFileMappingW(FILE_MAP_READ.0, false, &HSTRING::from(name)) }?))
        }

        pub fn map(&self, size: usize, write: bool) -> Result<*mut u8> {
            // Fails if the section is smaller than `size`.
            let view = unsafe { MapViewOfFile(self.0, if write { FILE_MAP_ALL_ACCESS } else { FILE_MAP_READ }, 0, 0, size) };
            if view.Value.is_null() {
                return Err(windows::core::Error::from_thread().into());
            }
            Ok(view.Value.cast())
        }

        pub unsafe fn unmap(&self, p: *mut u8, _size: usize) {
            // SAFETY: the caller's promise.
            let _ = unsafe { UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: p.cast() }) };
        }
    }

    impl Drop for Section {
        fn drop(&mut self) {
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

#[cfg(target_os = "linux")]
mod section {
    use std::fs::File;
    use std::io::{Error, Result};
    use std::os::fd::{AsRawFd, FromRawFd};

    /// Memory without a file. Its name is the descriptor of this process as `/proc` shows it, which only this user can
    /// open, and which goes away with the process.
    pub struct Section(File);

    impl Section {
        pub fn create(size: usize) -> Result<(Self, String)> {
            // SAFETY: plain system calls. `fd` is new and nobody else has it.
            let file = unsafe {
                let fd = libc::memfd_create(c"SharpnessVM".as_ptr(), libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING);
                if fd < 0 {
                    return Err(Error::last_os_error());
                }
                File::from_raw_fd(fd)
            };
            file.set_len(size as u64)?;
            // Looking at memory that somebody cut short kills the process that looks.
            // SAFETY: plain system call.
            if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_ADD_SEALS, libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_SEAL) } < 0 {
                return Err(Error::last_os_error());
            }
            let name = format!("/proc/{}/fd/{}", std::process::id(), file.as_raw_fd());
            Ok((Self(file), name))
        }

        pub fn open(name: &str, size: usize) -> Result<Self> {
            let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
            let known = name.strip_prefix("/proc/").and_then(|r| r.split_once("/fd/")).is_some_and(|(pid, fd)| number(pid) && number(fd));
            if !known {
                return Err(std::io::ErrorKind::InvalidInput.into());
            }
            let file = File::open(name)?;
            // SAFETY: plain system call. It fails on what is not memory of this kind.
            let seals = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GET_SEALS) };
            if seals < 0 || seals & libc::F_SEAL_SHRINK == 0 || file.metadata()?.len() < size as u64 {
                return Err(std::io::ErrorKind::InvalidData.into());
            }
            Ok(Self(file))
        }

        pub fn map(&self, size: usize, write: bool) -> Result<*mut u8> {
            let access = libc::PROT_READ | if write { libc::PROT_WRITE } else { 0 };
            // SAFETY: a new mapping touches nothing that exists.
            let p = unsafe { libc::mmap(std::ptr::null_mut(), size, access, libc::MAP_SHARED, self.0.as_raw_fd(), 0) };
            if p == libc::MAP_FAILED { Err(Error::last_os_error()) } else { Ok(p.cast()) }
        }

        pub unsafe fn unmap(&self, p: *mut u8, size: usize) {
            // SAFETY: the caller's promise.
            unsafe { libc::munmap(p.cast(), size) };
        }
    }
}

/// Page-aligned, zero-initialised host memory that backs a guest framebuffer. It is mapped into
/// the guest with `Vm::map_memory`, so guest pixel writes never exit to the host.
pub struct FbMemory {
    mapping: Arc<Mapping>,
    on_drop: Option<Box<dyn Fn() + Send + Sync>>,
}

impl FbMemory {
    pub fn new(size: usize) -> Self {
        let mapping = Mapping::create(size).unwrap_or_else(|e| panic!("allocating {size} bytes of video memory: {e}"));
        Self { mapping: Arc::new(mapping), on_drop: None }
    }

    /// Memory of another process, for looking only. `on_drop` runs when nobody looks at it any more.
    pub fn view(mapping: Arc<Mapping>, on_drop: impl Fn() + Send + Sync + 'static) -> Self {
        Self { mapping, on_drop: Some(Box::new(on_drop)) }
    }

    pub fn mapping(&self) -> &Arc<Mapping> {
        &self.mapping
    }

    pub fn as_ptr(&self) -> *mut u8 {
        self.mapping.ptr
    }

    pub fn size(&self) -> usize {
        self.mapping.size
    }

    /// Zeroes `len` bytes starting at `offset` (clamped to the memory size).
    pub fn clear(&self, offset: usize, len: usize) {
        let offset = offset.min(self.size());
        let len = len.min(self.size() - offset);
        unsafe { std::ptr::write_bytes(self.as_ptr().add(offset), 0, len) };
    }
}

impl Drop for FbMemory {
    fn drop(&mut self) {
        if let Some(f) = &self.on_drop {
            f();
        }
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

    pub fn memory(&self) -> &Arc<FbMemory> {
        &self.memory
    }

    pub fn offset(&self) -> usize {
        self.offset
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

    /// Copies tightly packed rows while setting the unused byte of every pixel to opaque.
    pub fn copy_opaque(&self) -> Option<Vec<u8>> {
        let m = &self.mode;
        let row = m.width as usize * m.format.bytes_per_pixel() as usize;
        if self.offset + m.visible_bytes() > self.memory.size() || row == 0 {
            return None;
        }
        let len = row * m.height as usize;
        let mut dst: Vec<u8> = Vec::with_capacity(len);
        let base = unsafe { self.memory.as_ptr().add(self.offset) };
        for y in 0..m.height as usize {
            let target = unsafe { dst.as_mut_ptr().add(y * row) };
            unsafe { std::ptr::copy_nonoverlapping(base.add(y * m.stride as usize), target, row) };
            for alpha in (3..row).step_by(4) {
                unsafe { target.add(alpha).write(0xFF) };
            }
        }
        unsafe { dst.set_len(len) };
        Some(dst)
    }

    /// Compares visible BGR bytes, ignoring the unused fourth byte in each pixel.
    pub fn eq_opaque(&self, image: &[u8]) -> bool {
        let m = &self.mode;
        let row = m.width as usize * m.format.bytes_per_pixel() as usize;
        if row == 0 || image.len() != row * m.height as usize || self.offset + m.visible_bytes() > self.memory.size() {
            return false;
        }
        let base = unsafe { self.memory.as_ptr().add(self.offset) };
        (0..m.height as usize).all(|y| {
            let live = unsafe { std::slice::from_raw_parts(base.add(y * m.stride as usize), row) };
            let (live, live_tail) = live.as_chunks::<4>();
            let (image, image_tail) = image[y * row..(y + 1) * row].as_chunks::<4>();
            live_tail == image_tail
                && live.iter().zip(image).all(|(a, b)| {
                    (u32::from_ne_bytes(*a) ^ u32::from_ne_bytes(*b)) & 0x00FF_FFFF == 0
                })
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

#[cfg(test)]
mod tests {
    use super::*;

    fn scanout() -> (Arc<FbMemory>, Scanout) {
        let memory = Arc::new(FbMemory::new(40));
        let mode = DisplayMode { width: 2, height: 2, stride: 12, format: PixelFormat::Bgrx8888 };
        let scan = Scanout::new(mode, 0, memory.clone(), 4);
        (memory, scan)
    }

    #[test]
    fn copy_opaque_removes_stride_and_forces_alpha() {
        let (memory, scan) = scanout();
        unsafe {
            std::ptr::copy_nonoverlapping([1, 2, 3, 4, 5, 6, 7, 8].as_ptr(), memory.as_ptr().add(4), 8);
            std::ptr::copy_nonoverlapping([9, 10, 11, 12, 13, 14, 15, 16].as_ptr(), memory.as_ptr().add(16), 8);
        }
        assert_eq!(scan.copy_opaque().unwrap(), [1, 2, 3, 255, 5, 6, 7, 255, 9, 10, 11, 255, 13, 14, 15, 255]);
    }

    #[test]
    fn eq_opaque_ignores_alpha_and_checks_last_pixel_and_bounds() {
        let (memory, scan) = scanout();
        unsafe {
            std::ptr::copy_nonoverlapping([1, 2, 3, 8, 5, 6, 7, 9].as_ptr(), memory.as_ptr().add(4), 8);
            std::ptr::copy_nonoverlapping([9, 10, 11, 12, 13, 14, 15, 16].as_ptr(), memory.as_ptr().add(16), 8);
        }
        let mut image = vec![1, 2, 3, 255, 5, 6, 7, 255, 9, 10, 11, 255, 13, 14, 15, 255];
        assert!(scan.eq_opaque(&image));
        image[15] = 0;
        assert!(scan.eq_opaque(&image));
        image[12] ^= 1;
        assert!(!scan.eq_opaque(&image));
        assert!(!scan.eq_opaque(&image[..15]));
        let outside = Scanout::new(scan.mode, 0, memory, 30);
        assert!(outside.copy_opaque().is_none());
        assert!(!outside.eq_opaque(&image));
    }
}
