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
use r_efi::protocols::{device_path, loaded_image, loaded_image_device_path};

pub struct ImageRec {
    pub handle: Handle,
    pub entry: usize,
    pub base: u64,
    pub pages: u64,
    /// rbx, rbp, r12-r15, rsp saved by the trampoline.
    pub ctx: [u64; 7],
    pub exit_status: usize,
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

fn make_handle(parent: Handle, base: u64, size: u64, entry: usize, file: Option<(usize, &str)>, options: &[u16]) -> Handle {
    let h = protocols::new_handle();
    let dp = file.map_or(core::ptr::null_mut(), |(v, p)| devpath::leak(image_device_path(v, p)));
    let file_path = file.map_or(core::ptr::null_mut(), |(_, p)| devpath::leak([devpath::file_path(p), devpath::end()].concat()));
    let opts: &'static mut [u16] = Box::leak(options.to_vec().into_boxed_slice());
    let li = Box::leak(Box::new(loaded_image::Protocol {
        revision: loaded_image::REVISION,
        parent_handle: parent,
        system_table: super::system_table(),
        device_handle: file.map_or(core::ptr::null_mut(), |(v, _)| st().volume_handles[v]),
        file_path,
        reserved: core::ptr::null_mut(),
        load_options_size: (opts.len() * 2) as u32,
        load_options: if opts.is_empty() { core::ptr::null_mut() } else { opts.as_mut_ptr() as *mut c_void },
        image_base: base as *mut c_void,
        image_size: size,
        image_code_type: efi::LOADER_CODE,
        image_data_type: efi::LOADER_DATA,
        unload: None,
    }));
    protocols::install(h, &loaded_image::PROTOCOL_GUID, li as *mut _ as *mut c_void);
    if !dp.is_null() {
        protocols::install(h, &loaded_image_device_path::PROTOCOL_GUID, dp as *mut c_void);
    }
    st().images.push(ImageRec {
        handle: h,
        entry: entry,
        base,
        pages: size.div_ceil(PAGE),
        ctx: [0; 7],
        exit_status: 0,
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
        let whole = esp.read_file(&file).map_err(|_| Status::DEVICE_ERROR)?;
        return load_from_memory(&whole, parent, Some((volume, path)), options);
    }
    let mut head = vec![0u8; (file.size as usize).min(64 * 1024)];
    esp.read_at(&file, 0, &mut head).map_err(|_| Status::DEVICE_ERROR)?;
    let info = pe::parse(&head).map_err(pe_error)?;
    let pages = (info.size_of_image as u64).div_ceil(PAGE);
    let base = memory::map().allocate(AllocKind::AnyPages, T_LOADER_CODE, pages).map_err(|_| Status::OUT_OF_RESOURCES)?;
    let dest = unsafe { core::slice::from_raw_parts_mut(base as *mut u8, (pages * PAGE) as usize) };
    pe::load_with(
        |off, buf| esp.read_at(&file, off as u64, buf).map(|_| ()).map_err(|_| pe::PeError::Truncated),
        &head,
        &info,
        dest,
        base,
    )
    .map_err(pe_error)?;
    Ok(make_handle(parent, base, info.size_of_image as u64, (base + info.entry_rva as u64) as usize, Some((volume, path)), options))
}

fn load_from_memory(src: &[u8], parent: Handle, file: Option<(usize, &str)>, options: &[u16]) -> Result<Handle, Status> {
    allowed(src)?;
    let info = pe::parse(src).map_err(pe_error)?;
    let pages = (info.size_of_image as u64).div_ceil(PAGE);
    let base = memory::map().allocate(AllocKind::AnyPages, T_LOADER_CODE, pages).map_err(|_| Status::OUT_OF_RESOURCES)?;
    let dest = unsafe { core::slice::from_raw_parts_mut(base as *mut u8, (pages * PAGE) as usize) };
    pe::load(src, &info, dest, base).map_err(pe_error)?;
    Ok(make_handle(parent, base, info.size_of_image as u64, (base + info.entry_rva as u64) as usize, file, options))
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
    let file = file.as_ref().map(|(v, p)| (*v, p.as_str()));
    let r = if !src.is_null() {
        load_from_memory(unsafe { core::slice::from_raw_parts(src as *const u8, size) }, parent, file, &[])
    } else if let Some((volume, path)) = file {
        load_from_volume(volume, path, parent, &[])
    } else {
        Err(if dp.is_null() { Status::INVALID_PARAMETER } else { Status::NOT_FOUND })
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
    unsafe {
        if !exit_size.is_null() {
            *exit_size = 0;
        }
        if !exit_data.is_null() {
            *exit_data = core::ptr::null_mut();
        }
    }
    crate::println!("[efi] image returned status {status:#x}");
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
    // The record stays (others are found by index), without its handle or memory.
    let r = &mut st().images[idx];
    let _ = memory::map().free(r.base, r.pages);
    r.handle = core::ptr::null_mut();
    if let Some(rec) = protocols::handle_rec(h) {
        rec.protocols.clear();
    }
    Status::SUCCESS
}

pub fn start(h: Handle) -> Status {
    unsafe { start_image_service(h, core::ptr::null_mut(), core::ptr::null_mut()) }
}
