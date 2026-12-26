//! EFI_GRAPHICS_OUTPUT_PROTOCOL on top of the Bochs/QEMU std-VGA display (PCI 1234:1111, 1af4:1050 or 106b:eeee).
//!
//! Enough for the Linux EFI stub to fill `screen_info` (efifb/simpledrm) and for bootloaders
//! that draw with `Blt`. Pixel format is BGRX, 32 bpp, linear framebuffer in one BAR; modes are
//! switched through the dispi registers in another (see `docs/platform.md`).
use super::{devpath, protocols};
use crate::mmio;
use crate::pci::Device;
use crate::port::Global;
use core::ffi::c_void;
use r_efi::efi::Status;
use r_efi::protocols::{device_path, graphics_output as g};

/// Vendor, device, BAR of the framebuffer and BAR of the registers: the plain display, and the start of the virtio-gpu
/// one and of the one for macOS, whose driver wants its own registers in BAR 0.
const DISPLAYS: [(u16, u16, u8, u8); 3] = [(0x1234, 0x1111, 0, 2), (0x1AF4, 0x1050, 0, 2), (0x106B, 0xEEEE, 2, 0)];
const DISPI: u64 = 0x500;

const INDEX_XRES: u64 = 1;
const INDEX_YRES: u64 = 2;
const INDEX_BPP: u64 = 3;
const INDEX_ENABLE: u64 = 4;
const INDEX_VIRT_WIDTH: u64 = 6;
const INDEX_X_OFFSET: u64 = 8;
const INDEX_Y_OFFSET: u64 = 9;
const ENABLED: u16 = 0x01;
const LFB_ENABLED: u16 = 0x40;

/// Built-in modes, 32 bpp. The VM's configured resolution is appended when it is not one of them.
const BASE_MODES: [(u32, u32); 8] =
    [(1024, 768), (800, 600), (640, 480), (1280, 720), (1280, 800), (1280, 1024), (1600, 900), (1920, 1080)];
const MAX_MODES: usize = BASE_MODES.len() + 1;

struct ModeList {
    modes: [(u32, u32); MAX_MODES],
    len: usize,
}

static MODE_LIST: Global<ModeList> = Global::new(ModeList { modes: [(0, 0); MAX_MODES], len: 0 });

fn mode_list() -> &'static [(u32, u32)] {
    let l = MODE_LIST.get();
    &l.modes[..l.len]
}

/// Mode list for a requested resolution: the built-in ones, plus the request if it is new.
/// Returns the list and the index of the requested mode (0 = 1024x768 when nothing is requested).
fn build_modes(requested: Option<(u32, u32)>) -> (ModeList, usize) {
    let mut l = ModeList { modes: [(0, 0); MAX_MODES], len: BASE_MODES.len() };
    l.modes[..BASE_MODES.len()].copy_from_slice(&BASE_MODES);
    let Some(r) = requested else { return (l, 0) };
    match BASE_MODES.iter().position(|m| *m == r) {
        Some(i) => (l, i),
        None => {
            l.modes[l.len] = r;
            l.len += 1;
            let i = l.len - 1;
            (l, i)
        }
    }
}

struct Gop {
    regs: u64,
    fb: u64,
    fb_size: u64,
    bdf: crate::pci::Bdf,
}

static GOP: Global<Option<Gop>> = Global::new(None);
static MODE: Global<g::Mode> = Global::new(g::Mode {
    max_mode: BASE_MODES.len() as u32,
    mode: 0,
    info: core::ptr::null_mut(),
    size_of_info: core::mem::size_of::<g::ModeInformation>(),
    frame_buffer_base: 0,
    frame_buffer_size: 0,
});
static INFO: Global<g::ModeInformation> = Global::new(info_for(1024, 768));
static PROTOCOL: Global<Option<g::Protocol>> = Global::new(None);

const fn info_for(w: u32, h: u32) -> g::ModeInformation {
    g::ModeInformation {
        version: 0,
        horizontal_resolution: w,
        vertical_resolution: h,
        pixel_format: g::PIXEL_BLUE_GREEN_RED_RESERVED_8_BIT_PER_COLOR,
        pixel_information: g::PixelBitmask { red_mask: 0, green_mask: 0, blue_mask: 0, reserved_mask: 0 },
        pixels_per_scan_line: w,
    }
}

fn reg_write(gop: &Gop, index: u64, v: u16) {
    unsafe { mmio::write16(gop.regs + DISPI + index * 2, v) };
}

fn reg_read(gop: &Gop, index: u64) -> u16 {
    unsafe { mmio::read16(gop.regs + DISPI + index * 2) }
}

fn program(gop: &Gop, w: u32, h: u32) {
    reg_write(gop, INDEX_ENABLE, 0);
    reg_write(gop, INDEX_BPP, 32);
    reg_write(gop, INDEX_XRES, w as u16);
    reg_write(gop, INDEX_YRES, h as u16);
    reg_write(gop, INDEX_VIRT_WIDTH, w as u16);
    reg_write(gop, INDEX_X_OFFSET, 0);
    reg_write(gop, INDEX_Y_OFFSET, 0);
    reg_write(gop, INDEX_ENABLE, ENABLED | LFB_ENABLED); // also clears the screen
}

fn apply(gop: &Gop, mode: u32) {
    let (w, h) = mode_list()[mode as usize];
    program(gop, w, h);
    *INFO.get() = info_for(w, h);
    let m = MODE.get();
    m.mode = mode;
    m.info = INFO.get();
    m.frame_buffer_base = gop.fb;
    m.frame_buffer_size = (w as u64 * h as u64 * 4).min(gop.fb_size) as usize;
    m.max_mode = mode_list().len() as u32;
}

unsafe extern "efiapi" fn query_mode(_: *mut g::Protocol, mode: u32, size: *mut usize, info: *mut *mut g::ModeInformation) -> Status {
    super::trace("GOP.QueryMode");
    if size.is_null() || info.is_null() || mode as usize >= mode_list().len() {
        return Status::INVALID_PARAMETER;
    }
    let p = unsafe { super::boot_services::pool_alloc(r_efi::efi::BOOT_SERVICES_DATA, core::mem::size_of::<g::ModeInformation>()) };
    if p.is_null() {
        return Status::OUT_OF_RESOURCES;
    }
    let (w, h) = mode_list()[mode as usize];
    unsafe {
        (p as *mut g::ModeInformation).write(info_for(w, h));
        *size = core::mem::size_of::<g::ModeInformation>();
        *info = p as *mut g::ModeInformation;
    }
    Status::SUCCESS
}

unsafe extern "efiapi" fn set_mode(_: *mut g::Protocol, mode: u32) -> Status {
    super::trace("GOP.SetMode");
    if mode as usize >= mode_list().len() {
        return Status::UNSUPPORTED;
    }
    let Some(gop) = GOP.get().as_ref() else { return Status::DEVICE_ERROR };
    apply(gop, mode);
    Status::SUCCESS
}

unsafe extern "efiapi" fn blt(
    _: *mut g::Protocol,
    buffer: *mut g::BltPixel,
    op: g::BltOperation,
    sx: usize,
    sy: usize,
    dx: usize,
    dy: usize,
    width: usize,
    height: usize,
    delta: usize,
) -> Status {
    let Some(gop) = GOP.get().as_ref() else { return Status::DEVICE_ERROR };
    let info = INFO.get();
    let (sw, sh) = (info.horizontal_resolution as usize, info.vertical_resolution as usize);
    let stride = info.pixels_per_scan_line as usize * 4;
    let fb = gop.fb as *mut u8;
    if op >= g::BLT_OPERATION_MAX {
        return Status::INVALID_PARAMETER;
    }
    if width == 0 || height == 0 {
        return Status::SUCCESS;
    }
    // Rectangle checks: the screen side is the destination for fill/buffer-to-video/video-to-video
    // and the source for video-to-buffer.
    let in_screen = |x: usize, y: usize| x.checked_add(width).is_some_and(|e| e <= sw) && y.checked_add(height).is_some_and(|e| e <= sh);
    let buf_stride = if delta == 0 { width * 4 } else { delta };
    match op {
        g::BLT_VIDEO_FILL => {
            if buffer.is_null() || !in_screen(dx, dy) {
                return Status::INVALID_PARAMETER;
            }
            let px = unsafe { (buffer as *const u32).read_unaligned() };
            for y in 0..height {
                let row = unsafe { fb.add((dy + y) * stride + dx * 4) as *mut u32 };
                for x in 0..width {
                    unsafe { row.add(x).write(px) };
                }
            }
        }
        g::BLT_VIDEO_TO_BLT_BUFFER => {
            if buffer.is_null() || !in_screen(sx, sy) {
                return Status::INVALID_PARAMETER;
            }
            for y in 0..height {
                unsafe {
                    let src = fb.add((sy + y) * stride + sx * 4);
                    let dst = (buffer as *mut u8).add((dy + y) * buf_stride + dx * 4);
                    core::ptr::copy_nonoverlapping(src, dst, width * 4);
                }
            }
        }
        g::BLT_BUFFER_TO_VIDEO => {
            if buffer.is_null() || !in_screen(dx, dy) {
                return Status::INVALID_PARAMETER;
            }
            for y in 0..height {
                unsafe {
                    let src = (buffer as *const u8).add((sy + y) * buf_stride + sx * 4);
                    let dst = fb.add((dy + y) * stride + dx * 4);
                    core::ptr::copy_nonoverlapping(src, dst, width * 4);
                }
            }
        }
        _ => {
            if !in_screen(sx, sy) || !in_screen(dx, dy) {
                return Status::INVALID_PARAMETER;
            }
            // Rows may overlap: copy bottom-up when moving down.
            for i in 0..height {
                let y = if dy > sy { height - 1 - i } else { i };
                unsafe {
                    let src = fb.add((sy + y) * stride + sx * 4);
                    let dst = fb.add((dy + y) * stride + dx * 4);
                    core::ptr::copy(src, dst, width * 4);
                }
            }
        }
    }
    Status::SUCCESS
}

/// The linear framebuffer of the current mode: `(base address, width, height, bytes per row)`.
/// Used by the boot menu to draw before (and after) the protocol exists. BGRX, 32 bpp.
pub fn framebuffer() -> Option<(u64, u32, u32, u32)> {
    let gop = GOP.get().as_ref()?;
    let info = INFO.get();
    Some((gop.fb, info.horizontal_resolution, info.vertical_resolution, info.pixels_per_scan_line * 4))
}

/// Finds the display among the enumerated PCI devices and sets the requested mode (default
/// 1024x768). Does nothing (and returns false) without a display. The protocol is published later by
/// [`install_protocol`], once the EFI tables exist; the boot menu can already draw into [`framebuffer`].
pub fn init(devs: &[Device], requested: Option<(u32, u32)>) -> bool {
    let known = |d: &Device| DISPLAYS.iter().find(|k| (k.0, k.1) == (d.vendor, d.device)).map(|k| (k.2, k.3));
    let Some((d, (memory, registers))) = devs.iter().find_map(|d| Some((d, known(d)?))) else {
        crate::println!("gop: no display device, serial only");
        return false;
    };
    let (Some(fb), Some(regs)) = (d.bar(memory), d.bar(registers)) else {
        crate::println!("gop: display without BAR0/BAR2, ignoring it");
        return false;
    };
    let gop = Gop { regs: regs.addr, fb: fb.addr, fb_size: fb.size, bdf: d.bdf };
    if reg_read(&gop, 0) & 0xFFF0 != 0xB0C0 {
        crate::println!("gop: unexpected dispi id {:#x}", reg_read(&gop, 0));
        return false;
    }
    let (list, mut index) = build_modes(requested);
    // The mode must fit in the video memory.
    let fits = |(w, h): (u32, u32)| w as u64 * h as u64 * 4 <= fb.size;
    if !fits(list.modes[index]) {
        crate::println!("gop: {}x{} does not fit in {} MiB of video memory, using 1024x768", list.modes[index].0, list.modes[index].1, fb.size >> 20);
        index = 0;
    }
    *MODE_LIST.get() = list;
    crate::paging::cache_framebuffer(gop.fb, gop.fb_size);
    apply(&gop, index as u32);
    let (w, h) = mode_list()[index];
    crate::println!("gop: {}x{} BGRX framebuffer at {:#x} ({} MiB), {} modes", w, h, gop.fb, gop.fb_size >> 20, mode_list().len());
    *GOP.get() = Some(gop);
    true
}

/// Publishes EFI_GRAPHICS_OUTPUT_PROTOCOL on the console handle (no-op without a display).
/// The handle also gets the display's device path: the Windows boot manager ignores displays without one.
pub fn install_protocol() {
    let Some(gop) = GOP.get().as_ref() else { return };
    let path = [
        devpath::pci_root(),
        devpath::pci(gop.bdf.dev, gop.bdf.func),
        devpath::node(2, 3, &0x8001_0100u32.to_le_bytes()), // ACPI _ADR: first display output
        devpath::end(),
    ];
    protocols::install(super::st().con_out_handle, &device_path::PROTOCOL_GUID, devpath::leak(path.concat()) as *mut c_void);
    let proto = PROTOCOL.get().insert(g::Protocol { query_mode, set_mode, blt, mode: MODE.get() as *mut g::Mode });
    protocols::install(super::st().con_out_handle, &g::PROTOCOL_GUID, proto as *mut g::Protocol as *mut c_void);
}
