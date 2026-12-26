//! LoadImage / StartImage / Exit for PE32+ images, with a setjmp-style trampoline.
use super::{devpath, protocols, st};
use crate::memory;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::ffi::c_void;
use fwcore::memmap::*;
use fwcore::pe;
use r_efi::efi::{self, Handle, Status};
use r_efi::protocols::{device_path, file, loaded_image, loaded_image_device_path, simple_file_system};

pub struct ImageRec {
    pub handle: Handle,
    pub entry: usize,
    pub base: u64,
    pub pages: u64,
    /// rbx, rbp, r12-r15, rsp saved by the trampoline.
    pub ctx: [u64; 7],
    /// PE subsystem: application or kind of driver.
    pub subsystem: u16,
}

const BOOT_DRIVER: u16 = 11;
const RUNTIME_DRIVER: u16 = 12;

/// Memory types for the code and data of an image.
fn memory_types(subsystem: u16) -> (u32, u32) {
    match subsystem {
        BOOT_DRIVER => (T_BS_CODE, T_BS_DATA),
        RUNTIME_DRIVER => (T_RT_CODE, T_RT_DATA),
        _ => (T_LOADER_CODE, T_LOADER_DATA),
    }
}

/// Where an image came from.
#[derive(Clone, Copy)]
struct Origin {
    device: Handle,
    /// Full device path.
    path: *mut device_path::Protocol,
    /// The part of `path` after the one of `device`.
    file: *mut device_path::Protocol,
}

const UNKNOWN: Origin = Origin { device: core::ptr::null_mut(), path: core::ptr::null_mut(), file: core::ptr::null_mut() };

impl Origin {
    fn volume(volume: usize, path: &str) -> Self {
        Self {
            device: st().volume_handles[volume],
            path: devpath::leak(image_device_path(volume, path)),
            file: devpath::leak([devpath::file_path(path), devpath::end()].concat()),
        }
    }

    /// From a path a program gives: the device is the closest one with a file system, or just the closest one.
    unsafe fn from_path(dp: *mut device_path::Protocol) -> Self {
        if dp.is_null() {
            return UNKNOWN;
        }
        let full = unsafe { core::slice::from_raw_parts(dp as *const u8, devpath::size(dp as *const u8)) };
        let path = devpath::leak(full.to_vec());
        for guid in [simple_file_system::PROTOCOL_GUID, device_path::PROTOCOL_GUID] {
            let (mut guid, mut rest, mut device) = (guid, path, core::ptr::null_mut());
            if unsafe { protocols::locate_device_path(&mut guid, &mut rest, &mut device) } == Status::SUCCESS {
                return Self { device, path, file: rest };
            }
        }
        Self { device: core::ptr::null_mut(), path, file: path }
    }
}

core::arch::global_asm!(
    r#"
    .text
    .global efi_call_image
// extern "C" fn efi_call_image(entry, handle, systab, ctx: *mut [u64; 7]) -> usize
efi_call_image:
    mov [rcx], rbx
    mov [rcx + 8], rbp
    mov [rcx + 16], r12
    mov [rcx + 24], r13
    mov [rcx + 32], r14
    mov [rcx + 40], r15
    mov [rcx + 48], rsp
    mov rax, rdi
    mov rcx, rsi
    sub rsp, 40
    call rax
    add rsp, 40
    ret

    .global efi_exit_image
// extern "C" fn efi_exit_image(ctx: *const [u64; 7], status) -> !   (returns from efi_call_image)
efi_exit_image:
    mov rbx, [rdi]
    mov rbp, [rdi + 8]
    mov r12, [rdi + 16]
    mov r13, [rdi + 24]
    mov r14, [rdi + 32]
    mov r15, [rdi + 40]
    mov rsp, [rdi + 48]
    mov rax, rsi
    ret
"#
);

unsafe extern "C" {
    fn efi_call_image(entry: usize, handle: usize, systab: usize, ctx: *mut [u64; 7]) -> usize;
    fn efi_exit_image(ctx: *const [u64; 7], status: usize) -> !;
}

/// The device path of a volume plus `\\path`.
fn image_device_path(volume: usize, path: &str) -> Vec<u8> {
    [st().volumes[volume].path.clone(), devpath::file_path(path), devpath::end()].concat()
}

fn make_handle(parent: Handle, base: u64, info: &pe::PeInfo, from: Origin, options: &[u16]) -> Handle {
    let h = protocols::new_handle();
    let (code, data) = memory_types(info.subsystem);
    let size = info.size_of_image as u64;
    let opts: &'static mut [u16] = Box::leak(options.to_vec().into_boxed_slice());
    let li = Box::leak(Box::new(loaded_image::Protocol {
        revision: loaded_image::REVISION,
        parent_handle: parent,
        system_table: super::system_table(),
        device_handle: from.device,
        file_path: from.file,
        reserved: core::ptr::null_mut(),
        load_options_size: (opts.len() * 2) as u32,
        load_options: if opts.is_empty() { core::ptr::null_mut() } else { opts.as_mut_ptr() as *mut c_void },
        image_base: base as *mut c_void,
        image_size: size,
        image_code_type: code,
        image_data_type: data,
        unload: None,
    }));
    protocols::install(h, &loaded_image::PROTOCOL_GUID, li as *mut _ as *mut c_void);
    // Installed even if there is no path, as the specification asks.
    protocols::install(h, &loaded_image_device_path::PROTOCOL_GUID, from.path as *mut c_void);
    st().images.push(ImageRec {
        handle: h,
        entry: (base + info.entry_rva as u64) as usize,
        base,
        pages: size.div_ceil(PAGE),
        ctx: [0; 7],
        subsystem: info.subsystem,
    });
    h
}

fn pe_error(e: pe::PeError) -> Status {
    crate::println!("[efi] LoadImage: invalid PE image ({e:?})");
    match e {
        pe::PeError::WrongMachine | pe::PeError::NotPe32Plus => Status::UNSUPPORTED,
        _ => Status::LOAD_ERROR,
    }
}

/// Set while Secure Boot is on: every image has to pass.
pub static SECURITY: crate::port::Global<Option<fwcore::settings::Settings>> = crate::port::Global::new(None);

fn allowed(image: &[u8]) -> Result<(), Status> {
    let Some(s) = SECURITY.get() else { return Ok(()) };
    fwcore::secureboot::check(image, s).map(|_| ()).map_err(|why| {
        crate::println!("[efi] LoadImage: refused by Secure Boot ({why:?})");
        Status::SECURITY_VIOLATION
    })
}

/// Loads a PE image from a file on a volume.
pub fn load_from_volume(volume: usize, path: &str, parent: Handle, options: &[u16]) -> Result<Handle, Status> {
    let esp = st().volumes[volume].fs.as_mut().ok_or(Status::NOT_FOUND)?;
    let file = esp.lookup(path).map_err(|_| Status::NOT_FOUND)?;
    if SECURITY.get().is_some() {
        // Checked and loaded from the same copy, whatever happens to the disk.
        let whole = esp.read_file(&file, crate::heap::MAX_PROGRAM).map_err(|_| Status::DEVICE_ERROR)?;
        return load_from_memory(&whole, parent, Origin::volume(volume, path), options);
    }
    let mut head = vec![0u8; (file.size as usize).min(64 * 1024)];
    esp.read_at(&file, 0, &mut head).map_err(|_| Status::DEVICE_ERROR)?;
    let info = pe::parse(&head).map_err(pe_error)?;
    let (base, dest) = room_for(&info)?;
    pe::load_with(
        |off, buf| match esp.read_at(&file, off as u64, buf) {
            Ok(n) if n == buf.len() => Ok(()),
            _ => Err(pe::PeError::Truncated),
        },
        &head,
        &info,
        dest,
        base,
    )
    .map_err(pe_error)?;
    finish(parent, base, dest, &info, Origin::volume(volume, path), options)
}

fn room_for(info: &pe::PeInfo) -> Result<(u64, &'static mut [u8]), Status> {
    let pages = (info.size_of_image as u64).div_ceil(PAGE);
    let base = memory::map().allocate(AllocKind::AnyPages, memory_types(info.subsystem).0, pages).map_err(|_| Status::OUT_OF_RESOURCES)?;
    Ok((base, unsafe { core::slice::from_raw_parts_mut(base as *mut u8, (pages * PAGE) as usize) }))
}

fn finish(parent: Handle, base: u64, image: &[u8], info: &pe::PeInfo, from: Origin, options: &[u16]) -> Result<Handle, Status> {
    if info.subsystem == RUNTIME_DRIVER {
        let pointers = pe::pointers(image, info).map_err(pe_error)?;
        if !super::runtime::keep_image(base, &pointers) {
            return Err(Status::OUT_OF_RESOURCES);
        }
    }
    Ok(make_handle(parent, base, info, from, options))
}

fn load_from_memory(src: &[u8], parent: Handle, from: Origin, options: &[u16]) -> Result<Handle, Status> {
    allowed(src)?;
    let info = pe::parse(src).map_err(pe_error)?;
    let (base, dest) = room_for(&info)?;
    pe::load(src, &info, dest, base).map_err(pe_error)?;
    finish(parent, base, dest, &info, from, options)
}

/// Splits a full device path into a volume with a file system and the file path in it.
unsafe fn resolve(dp: *const u8) -> Option<(usize, String)> {
    let volumes = &st().volumes;
    let best = (0..volumes.len()).filter(|&i| volumes[i].fs.is_some()).filter_map(|i| {
        let base = protocols::find(st().volume_handles[i], &device_path::PROTOCOL_GUID)?;
        Some((unsafe { devpath::prefix_len(base as *const u8, dp) }?, i))
    });
    let (len, volume) = best.max()?;
    let path = unsafe { devpath::file_path_string(dp.add(len)) };
    (!path.is_empty()).then_some((volume, path))
}

/// Reads a file from a file system some driver provides (APFS, HFS+).
unsafe fn read_foreign(from: &Origin) -> Option<Vec<u8>> {
    let fs = protocols::find(from.device, &simple_file_system::PROTOCOL_GUID)? as *mut simple_file_system::Protocol;
    let mut name = super::string_to_ucs2(&unsafe { devpath::file_path_string(from.file as *const u8) });
    let ok = |s: Status| (s == Status::SUCCESS).then_some(());
    unsafe {
        let (mut root, mut f) = (core::ptr::null_mut::<file::Protocol>(), core::ptr::null_mut::<file::Protocol>());
        ok(((*fs).open_volume)(fs, &mut root))?;
        let opened = ok(((*root).open)(root, &mut f, name.as_mut_ptr(), file::MODE_READ, 0));
        ((*root).close)(root);
        opened?;
        let mut size = 0u64;
        let sized = ok(((*f).set_position)(f, u64::MAX)).and_then(|_| ok(((*f).get_position)(f, &mut size))).and_then(|_| ok(((*f).set_position)(f, 0)));
        let data = sized.filter(|_| size as usize <= crate::heap::MAX_PROGRAM).and_then(|_| {
            let mut data = vec![0u8; size as usize];
            let mut n = data.len();
            ok(((*f).read)(f, &mut n, data.as_mut_ptr() as *mut c_void))?;
            (n == data.len()).then_some(data)
        });
        ((*f).close)(f);
        data
    }
}

pub unsafe extern "efiapi" fn load_image_service(
    _boot_policy: efi::Boolean,
    parent: Handle,
    dp: *mut device_path::Protocol,
    src: *mut c_void,
    size: usize,
    out: *mut Handle,
) -> Status {
    crate::println!("[efi] LoadImage");
    if out.is_null() {
        return Status::INVALID_PARAMETER;
    }
    let file = if dp.is_null() { None } else { unsafe { resolve(dp as *const u8) } };
    let r = if !src.is_null() {
        let from = unsafe { Origin::from_path(dp) };
        load_from_memory(unsafe { core::slice::from_raw_parts(src as *const u8, size) }, parent, from, &[])
    } else if let Some((volume, path)) = file {
        load_from_volume(volume, &path, parent, &[])
    } else if dp.is_null() {
        Err(Status::INVALID_PARAMETER)
    } else {
        let from = unsafe { Origin::from_path(dp) };
        match unsafe { read_foreign(&from) } {
            Some(data) => load_from_memory(&data, parent, from, &[]),
            None => Err(Status::NOT_FOUND),
        }
    };
    match r {
        Ok(h) => {
            unsafe { *out = h };
            Status::SUCCESS
        }
        Err(e) => e,
    }
}

fn image_index(h: Handle) -> Option<usize> {
    st().images.iter().position(|i| i.handle == h)
}

pub unsafe extern "efiapi" fn start_image_service(h: Handle, exit_size: *mut usize, exit_data: *mut *mut u16) -> Status {
    let Some(idx) = image_index(h) else { return Status::INVALID_PARAMETER };
    let (entry, base) = {
        let r = &st().images[idx];
        (r.entry, r.base)
    };
    crate::println!("[efi] StartImage: image at {base:#x}, entry {entry:#x}");
    st().run_stack.push(idx);
    let ctx = &mut st().images[idx].ctx as *mut [u64; 7];
    let status = unsafe { efi_call_image(entry, h as usize, super::system_table() as usize, ctx) };
    st().run_stack.pop();
    st().tpl = efi::TPL_APPLICATION;
    let failed = Status::from_usize(status) != Status::SUCCESS;
    unsafe {
        if !exit_size.is_null() {
            *exit_size = 0;
        }
        if !exit_data.is_null() {
            *exit_data = core::ptr::null_mut();
        }
    }
    crate::println!("[efi] image returned status {status:#x}");
    // A driver that does not want to stay leaves; the programs of the past keep their memory.
    if failed && matches!(st().images[idx].subsystem, BOOT_DRIVER | RUNTIME_DRIVER) {
        unload(idx);
    }
    Status::from_usize(status)
}

pub unsafe extern "efiapi" fn exit_service(h: Handle, status: Status, _size: usize, _data: *mut u16) -> Status {
    crate::println!("[efi] Exit(status={:#x})", status.as_usize());
    let Some(idx) = image_index(h) else { return Status::INVALID_PARAMETER };
    if !st().run_stack.contains(&idx) {
        return Status::INVALID_PARAMETER;
    }
    let ctx = &st().images[idx].ctx as *const [u64; 7];
    unsafe { efi_exit_image(ctx, status.as_usize()) }
}

pub unsafe extern "efiapi" fn unload_image_service(h: Handle) -> Status {
    let Some(idx) = image_index(h) else { return Status::INVALID_PARAMETER };
    if st().run_stack.contains(&idx) {
        return Status::ACCESS_DENIED;
    }
    let li = protocols::find(h, &loaded_image::PROTOCOL_GUID).map(|p| p as *mut loaded_image::Protocol);
    if let Some(f) = li.and_then(|li| unsafe { (*li).unload }) {
        let s = unsafe { f(h) };
        if s != Status::SUCCESS {
            return s;
        }
    }
    unload(idx);
    Status::SUCCESS
}

/// The record stays (others are found by index), without its handle or memory.
fn unload(idx: usize) {
    let r = &mut st().images[idx];
    let _ = memory::map().free(r.base, r.pages);
    let h = core::mem::replace(&mut r.handle, core::ptr::null_mut());
    super::runtime::forget_image(r.base);
    super::drivers::forget_agent(h);
    if let Some(rec) = protocols::handle_rec(h) {
        rec.protocols.retain(|p| ![loaded_image::PROTOCOL_GUID, loaded_image_device_path::PROTOCOL_GUID].iter().any(|g| super::guids::eq(g, &p.guid)));
        if rec.protocols.is_empty() {
            st().handles.retain(|&p| p as Handle != h);
        }
    }
}

pub fn start(h: Handle) -> Status {
    unsafe { start_image_service(h, core::ptr::null_mut(), core::ptr::null_mut()) }
}
