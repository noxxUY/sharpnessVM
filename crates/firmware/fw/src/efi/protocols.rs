//! Handle and protocol database.
use super::{HandleRec, guids, st};
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;
use r_efi::efi::{Guid, Handle, Status};

pub fn new_handle() -> Handle {
    let rec = Box::into_raw(Box::new(HandleRec { protocols: Vec::new() }));
    st().handles.push(rec);
    rec as Handle
}

pub fn handle_rec(h: Handle) -> Option<&'static mut HandleRec> {
    st().handles.iter().find(|&&p| p as Handle == h).map(|&p| unsafe { &mut *p })
}

/// Installs `iface` for `guid` on `h` (no duplicate check; used internally).
pub fn install(h: Handle, guid: &Guid, iface: *mut c_void) {
    handle_rec(h).expect("install on unknown handle").protocols.push((*guid, iface));
}

pub fn find(h: Handle, guid: &Guid) -> Option<*mut c_void> {
    handle_rec(h)?.protocols.iter().find(|(g, _)| guids::eq(g, guid)).map(|&(_, i)| i)
}

pub fn handles_with(guid: &Guid) -> Vec<Handle> {
    st().handles
        .iter()
        .filter(|&&p| unsafe { (*p).protocols.iter().any(|(g, _)| guids::eq(g, guid)) })
        .map(|&p| p as Handle)
        .collect()
}

pub unsafe extern "efiapi" fn install_protocol_interface(
    handle: *mut Handle,
    guid: *mut Guid,
    _ty: u32,
    iface: *mut c_void,
) -> Status {
    super::trace("InstallProtocolInterface");
    if handle.is_null() || guid.is_null() {
        return Status::INVALID_PARAMETER;
    }
    let (h, g) = unsafe { (*handle, *guid) };
    let h = if h.is_null() {
        let n = new_handle();
        unsafe { *handle = n };
        n
    } else {
        h
    };
    let Some(rec) = handle_rec(h) else { return Status::INVALID_PARAMETER };
    if rec.protocols.iter().any(|(x, _)| guids::eq(x, &g)) {
        return Status::INVALID_PARAMETER;
    }
    rec.protocols.push((g, iface));
    Status::SUCCESS
}

pub unsafe extern "efiapi" fn install_multiple(
    handle: *mut Handle,
    g1: *mut c_void,
    i1: *mut c_void,
    g2: *mut c_void,
    i2: *mut c_void,
    g3: *mut c_void,
    i3: *mut c_void,
    g4: *mut c_void,
    i4: *mut c_void,
) -> Status {
    super::trace("InstallMultipleProtocolInterfaces");
    for (g, i) in [(g1, i1), (g2, i2), (g3, i3), (g4, i4)] {
        if g.is_null() {
            break;
        }
        let s = unsafe { install_protocol_interface(handle, g as *mut Guid, 0, i) };
        if s != Status::SUCCESS {
            return s;
        }
    }
    Status::SUCCESS
}

pub unsafe extern "efiapi" fn reinstall_protocol_interface(h: Handle, guid: *mut Guid, old: *mut c_void, new: *mut c_void) -> Status {
    super::trace("ReinstallProtocolInterface");
    let Some(rec) = handle_rec(h) else { return Status::INVALID_PARAMETER };
    let g = unsafe { *guid };
    match rec.protocols.iter_mut().find(|(x, i)| guids::eq(x, &g) && *i == old) {
        Some(e) => {
            e.1 = new;
            Status::SUCCESS
        }
        None => Status::NOT_FOUND,
    }
}

pub unsafe extern "efiapi" fn uninstall_protocol_interface(h: Handle, guid: *mut Guid, iface: *mut c_void) -> Status {
    super::trace("UninstallProtocolInterface");
    let Some(rec) = handle_rec(h) else { return Status::INVALID_PARAMETER };
    let g = unsafe { *guid };
    match rec.protocols.iter().position(|(x, i)| guids::eq(x, &g) && *i == iface) {
        Some(p) => {
            rec.protocols.remove(p);
            Status::SUCCESS
        }
        None => Status::NOT_FOUND,
    }
}

pub unsafe extern "efiapi" fn uninstall_multiple(
    handle: Handle,
    g1: *mut c_void,
    i1: *mut c_void,
    g2: *mut c_void,
    i2: *mut c_void,
    g3: *mut c_void,
    i3: *mut c_void,
    g4: *mut c_void,
    i4: *mut c_void,
) -> Status {
    for (g, i) in [(g1, i1), (g2, i2), (g3, i3), (g4, i4)] {
        if g.is_null() {
            break;
        }
        let s = unsafe { uninstall_protocol_interface(handle, g as *mut Guid, i) };
        if s != Status::SUCCESS {
            return s;
        }
    }
    Status::SUCCESS
}

pub unsafe extern "efiapi" fn handle_protocol(h: Handle, guid: *mut Guid, out: *mut *mut c_void) -> Status {
    if super::st().trace {
        crate::println!("[efi] HandleProtocol {:?}", unsafe { (*guid).as_bytes() });
    }
    if out.is_null() || guid.is_null() {
        return Status::INVALID_PARAMETER;
    }
    if handle_rec(h).is_none() {
        return Status::INVALID_PARAMETER;
    }
    match find(h, unsafe { &*guid }) {
        Some(i) => {
            unsafe { *out = i };
            Status::SUCCESS
        }
        None => {
            unsafe { *out = core::ptr::null_mut() };
            Status::UNSUPPORTED
        }
    }
}

pub unsafe extern "efiapi" fn open_protocol(
    h: Handle,
    guid: *mut Guid,
    out: *mut *mut c_void,
    _agent: Handle,
    _controller: Handle,
    attrs: u32,
) -> Status {
    if st().trace && !guid.is_null() {
        crate::println!("[efi] OpenProtocol {:02x?}", unsafe { (*guid).as_bytes() });
    }
    if guid.is_null() {
        return Status::INVALID_PARAMETER;
    }
    if handle_rec(h).is_none() {
        return Status::INVALID_PARAMETER;
    }
    let found = find(h, unsafe { &*guid });
    match found {
        Some(i) => {
            if !out.is_null() && attrs != 4 {
                unsafe { *out = i };
            }
            Status::SUCCESS
        }
        None => {
            if st().trace {
                crate::println!("[efi] OpenProtocol: no {:02x?}", unsafe { (*guid).as_bytes() });
            }
            if !out.is_null() {
                unsafe { *out = core::ptr::null_mut() };
            }
            Status::UNSUPPORTED
        }
    }
}

pub unsafe extern "efiapi" fn close_protocol(_h: Handle, _g: *mut Guid, _a: Handle, _c: Handle) -> Status {
    super::trace("CloseProtocol");
    Status::SUCCESS
}

pub unsafe extern "efiapi" fn protocols_per_handle(h: Handle, buf: *mut *mut *mut Guid, count: *mut usize) -> Status {
    super::trace("ProtocolsPerHandle");
    let Some(rec) = handle_rec(h) else { return Status::INVALID_PARAMETER };
    let mut v: Vec<*mut Guid> = rec.protocols.iter().map(|(g, _)| g as *const Guid as *mut Guid).collect();
    let p = unsafe { super::boot_services::pool_alloc(r_efi::efi::BOOT_SERVICES_DATA, v.len() * 8 + 8) };
    if p.is_null() {
        return Status::OUT_OF_RESOURCES;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(v.as_mut_ptr(), p as *mut *mut Guid, v.len());
        *buf = p as *mut *mut Guid;
        *count = v.len();
    }
    Status::SUCCESS
}

fn matching(search: u32, guid: *mut Guid) -> Result<Vec<Handle>, Status> {
    match search {
        0 => Ok(st().handles.iter().map(|&p| p as Handle).collect()), // AllHandles
        1 => Ok(Vec::new()),                                           // ByRegisterNotify (unsupported)
        2 => {
            if guid.is_null() {
                return Err(Status::INVALID_PARAMETER);
            }
            Ok(handles_with(unsafe { &*guid }))
        }
        _ => Err(Status::INVALID_PARAMETER),
    }
}

pub unsafe extern "efiapi" fn locate_handle(search: u32, guid: *mut Guid, _key: *mut c_void, size: *mut usize, buf: *mut Handle) -> Status {
    super::trace("LocateHandle");
    let hs = match matching(search, guid) {
        Ok(h) => h,
        Err(e) => return e,
    };
    if hs.is_empty() {
        return Status::NOT_FOUND;
    }
    let need = hs.len() * core::mem::size_of::<Handle>();
    unsafe {
        if *size < need || buf.is_null() {
            *size = need;
            return Status::BUFFER_TOO_SMALL;
        }
        core::ptr::copy_nonoverlapping(hs.as_ptr(), buf, hs.len());
        *size = need;
    }
    Status::SUCCESS
}

pub unsafe extern "efiapi" fn locate_handle_buffer(search: u32, guid: *mut Guid, _key: *mut c_void, count: *mut usize, buf: *mut *mut Handle) -> Status {
    super::trace("LocateHandleBuffer");
    let hs = match matching(search, guid) {
        Ok(h) => h,
        Err(e) => return e,
    };
    if hs.is_empty() {
        unsafe {
            *count = 0;
            *buf = core::ptr::null_mut();
        }
        return Status::NOT_FOUND;
    }
    let p = unsafe { super::boot_services::pool_alloc(r_efi::efi::BOOT_SERVICES_DATA, hs.len() * 8) };
    if p.is_null() {
        return Status::OUT_OF_RESOURCES;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(hs.as_ptr(), p as *mut Handle, hs.len());
        *buf = p as *mut Handle;
        *count = hs.len();
    }
    Status::SUCCESS
}

pub unsafe extern "efiapi" fn locate_protocol(guid: *mut Guid, _registration: *mut c_void, out: *mut *mut c_void) -> Status {
    if st().trace {
        crate::println!("[efi] LocateProtocol {:02x?}", unsafe { (*guid).as_bytes() });
    }
    if guid.is_null() || out.is_null() {
        return Status::INVALID_PARAMETER;
    }
    for h in handles_with(unsafe { &*guid }) {
        if let Some(i) = find(h, unsafe { &*guid }) {
            unsafe { *out = i };
            return Status::SUCCESS;
        }
    }
    unsafe { *out = core::ptr::null_mut() };
    Status::NOT_FOUND
}

pub unsafe extern "efiapi" fn locate_device_path(guid: *mut Guid, dp: *mut *mut r_efi::protocols::device_path::Protocol, out: *mut Handle) -> Status {
    super::trace("LocateDevicePath");
    if guid.is_null() || dp.is_null() || out.is_null() {
        return Status::INVALID_PARAMETER;
    }
    let want = unsafe { *dp } as *const u8;
    let mut best: Option<(usize, Handle)> = None;
    for h in handles_with(unsafe { &*guid }) {
        let Some(p) = find(h, &r_efi::protocols::device_path::PROTOCOL_GUID) else { continue };
        if let Some(n) = unsafe { super::devpath::prefix_len(p as *const u8, want) } {
            if best.map_or(true, |(b, _)| n > b) {
                best = Some((n, h));
            }
        }
    }
    match best {
        Some((n, h)) => unsafe {
            *out = h;
            *dp = want.add(n) as *mut _;
            Status::SUCCESS
        },
        None => Status::NOT_FOUND,
    }
}
