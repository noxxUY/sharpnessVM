//! Handle and protocol database.
use super::{HandleRec, Open, ProtocolRec, drivers, events, guids, st};
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;
use r_efi::efi::{self, Event, Guid, Handle, Status};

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
    handle_rec(h).expect("install on unknown handle").protocols.push(ProtocolRec { guid: *guid, iface, opens: Vec::new() });
    announce(h, guid);
}

pub fn record(h: Handle, guid: &Guid) -> Option<&'static mut ProtocolRec> {
    handle_rec(h)?.protocols.iter_mut().find(|p| guids::eq(&p.guid, guid))
}

pub fn find(h: Handle, guid: &Guid) -> Option<*mut c_void> {
    record(h, guid).map(|p| p.iface)
}

/// Somebody who wants to know about new instances of a protocol. Its address is the key `LocateHandle` takes.
pub struct Registration {
    guid: Guid,
    pub event: Event,
    /// Handles the caller has not asked for yet, oldest first.
    fresh: Vec<Handle>,
}

fn announce(h: Handle, guid: &Guid) {
    let mut events = Vec::new();
    for &r in &st().notifies {
        let r = unsafe { &mut *r };
        if guids::eq(&r.guid, guid) {
            r.fresh.push(h);
            events.push(r.event);
        }
    }
    for e in events {
        unsafe { events::signal_event(e) };
    }
}

pub unsafe extern "efiapi" fn register_protocol_notify(guid: *mut Guid, event: Event, key: *mut *mut c_void) -> Status {
    super::trace("RegisterProtocolNotify");
    if guid.is_null() || event.is_null() || key.is_null() {
        return Status::INVALID_PARAMETER;
    }
    let guid = unsafe { *guid };
    let r = Box::into_raw(Box::new(Registration { guid, event, fresh: handles_with(&guid) }));
    st().notifies.push(r);
    unsafe { *key = r as *mut c_void };
    Status::SUCCESS
}

/// The next new handle for a registration.
fn next_fresh(key: *mut c_void) -> Result<Handle, Status> {
    let r = st().notifies.iter().find(|&&r| r as *mut c_void == key).ok_or(Status::INVALID_PARAMETER)?;
    let r = unsafe { &mut **r };
    while !r.fresh.is_empty() {
        let h = r.fresh.remove(0);
        if find(h, &r.guid).is_some() {
            return Ok(h);
        }
    }
    Err(Status::NOT_FOUND)
}

pub fn handles_with(guid: &Guid) -> Vec<Handle> {
    st().handles
        .iter()
        .filter(|&&p| unsafe { (*p).protocols.iter().any(|x| guids::eq(&x.guid, guid)) })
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
    if handle_rec(h).is_none() || record(h, &g).is_some() {
        return Status::INVALID_PARAMETER;
    }
    install(h, &g, iface);
    Status::SUCCESS
}

// The variadic services: `(Handle, GUID, interface, ..., NULL)`. The stubs spill the register arguments next to the ones on
// the stack, which makes a list of them, and pass its address.
core::arch::global_asm!(
    r#"
    .text
    .macro VARIADIC name, target
    .global \name
\name:
    mov [rsp + 16], rdx
    mov [rsp + 24], r8
    mov [rsp + 32], r9
    lea rdx, [rsp + 16]
    sub rsp, 40
    call \target
    add rsp, 40
    ret
    .endm
    VARIADIC efi_install_multiple, {install}
    VARIADIC efi_uninstall_multiple, {uninstall}
"#,
    install = sym install_list,
    uninstall = sym uninstall_list,
);

unsafe extern "C" {
    pub fn efi_install_multiple();
    pub fn efi_uninstall_multiple();
}

unsafe fn pairs(mut list: *const *mut c_void) -> Vec<(*mut Guid, *mut c_void)> {
    let mut v = Vec::new();
    unsafe {
        while !(*list).is_null() {
            v.push((*list as *mut Guid, *list.add(1)));
            list = list.add(2);
        }
    }
    v
}

/// All or nothing.
unsafe extern "efiapi" fn install_list(handle: *mut Handle, list: *const *mut c_void) -> Status {
    super::trace("InstallMultipleProtocolInterfaces");
    let list = unsafe { pairs(list) };
    for (n, &(g, i)) in list.iter().enumerate() {
        let s = unsafe { install_protocol_interface(handle, g, 0, i) };
        if s != Status::SUCCESS {
            for &(g, i) in &list[..n] {
                unsafe { uninstall_protocol_interface(*handle, g, i) };
            }
            return s;
        }
    }
    Status::SUCCESS
}

unsafe extern "efiapi" fn uninstall_list(handle: Handle, list: *const *mut c_void) -> Status {
    super::trace("UninstallMultipleProtocolInterfaces");
    let list = unsafe { pairs(list) };
    for (n, &(g, i)) in list.iter().enumerate() {
        if unsafe { uninstall_protocol_interface(handle, g, i) } != Status::SUCCESS {
            for &(g, i) in &list[..n] {
                let mut h = handle;
                unsafe { install_protocol_interface(&mut h, g, 0, i) };
            }
            return Status::INVALID_PARAMETER;
        }
    }
    Status::SUCCESS
}

pub unsafe extern "efiapi" fn reinstall_protocol_interface(h: Handle, guid: *mut Guid, old: *mut c_void, new: *mut c_void) -> Status {
    super::trace("ReinstallProtocolInterface");
    if guid.is_null() || handle_rec(h).is_none() {
        return Status::INVALID_PARAMETER;
    }
    let g = unsafe { *guid };
    if find(h, &g) != Some(old) {
        return Status::NOT_FOUND;
    }
    if !drivers::release(h, &g) {
        return Status::ACCESS_DENIED;
    }
    let Some(p) = record(h, &g) else { return Status::NOT_FOUND };
    p.iface = new;
    announce(h, &g);
    drivers::connect(h, core::ptr::null_mut(), core::ptr::null_mut(), true);
    Status::SUCCESS
}

pub unsafe extern "efiapi" fn uninstall_protocol_interface(h: Handle, guid: *mut Guid, iface: *mut c_void) -> Status {
    super::trace("UninstallProtocolInterface");
    if guid.is_null() || handle_rec(h).is_none() {
        return Status::INVALID_PARAMETER;
    }
    let g = unsafe { *guid };
    if find(h, &g) != Some(iface) {
        return Status::NOT_FOUND;
    }
    if !drivers::release(h, &g) {
        return Status::ACCESS_DENIED;
    }
    let Some(rec) = handle_rec(h) else { return Status::SUCCESS };
    rec.protocols.retain(|p| !guids::eq(&p.guid, &g));
    if rec.protocols.is_empty() {
        // A handle is as alive as its protocols. The record leaks, so that its address is not used again.
        st().handles.retain(|&p| p as Handle != h);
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
    agent: Handle,
    controller: Handle,
    attrs: u32,
) -> Status {
    if st().trace && !guid.is_null() {
        crate::println!("[efi] OpenProtocol {:02x?}", unsafe { (*guid).as_bytes() });
    }
    if guid.is_null() {
        return Status::INVALID_PARAMETER;
    }
    if handle_rec(h).is_none() || (out.is_null() && attrs != efi::OPEN_PROTOCOL_TEST_PROTOCOL) {
        return Status::INVALID_PARAMETER;
    }
    let g = unsafe { *guid };
    let found = find(h, &g);
    match found {
        Some(i) => {
            let r = track(h, &g, Open { agent, controller, attributes: attrs });
            if !out.is_null() && attrs != efi::OPEN_PROTOCOL_TEST_PROTOCOL && (r == Status::SUCCESS || r == Status::ALREADY_STARTED) {
                unsafe { *out = i };
            }
            r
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

/// Records an open that others have to know about, or refuses it.
fn track(h: Handle, guid: &Guid, open: Open) -> Status {
    const LASTING: u32 = efi::OPEN_PROTOCOL_BY_CHILD_CONTROLLER | efi::OPEN_PROTOCOL_BY_DRIVER | efi::OPEN_PROTOCOL_EXCLUSIVE;
    const OWNING: u32 = efi::OPEN_PROTOCOL_BY_DRIVER | efi::OPEN_PROTOCOL_EXCLUSIVE;
    if open.attributes & LASTING == 0 {
        return Status::SUCCESS;
    }
    if open.attributes & OWNING != 0 {
        let Some(p) = record(h, guid) else { return Status::UNSUPPORTED };
        if p.opens.contains(&open) {
            return Status::ALREADY_STARTED;
        }
        let taken = |p: &ProtocolRec, by: u32| p.opens.iter().any(|o| o.attributes & by != 0);
        if taken(p, efi::OPEN_PROTOCOL_EXCLUSIVE) {
            return Status::ACCESS_DENIED;
        }
        if taken(p, efi::OPEN_PROTOCOL_BY_DRIVER) && (open.attributes & efi::OPEN_PROTOCOL_EXCLUSIVE == 0 || !drivers::release(h, guid)) {
            return Status::ACCESS_DENIED;
        }
    }
    let Some(p) = record(h, guid) else { return Status::UNSUPPORTED };
    if !p.opens.contains(&open) {
        p.opens.push(open);
    }
    Status::SUCCESS
}

pub unsafe extern "efiapi" fn close_protocol(h: Handle, guid: *mut Guid, agent: Handle, controller: Handle) -> Status {
    super::trace("CloseProtocol");
    if guid.is_null() {
        return Status::INVALID_PARAMETER;
    }
    // Opens that nobody has to know about are not recorded, so there is no telling a wrong call from one of those.
    if let Some(p) = record(h, unsafe { &*guid }) {
        p.opens.retain(|o| o.agent != agent || o.controller != controller);
    }
    Status::SUCCESS
}

pub unsafe extern "efiapi" fn protocols_per_handle(h: Handle, buf: *mut *mut *mut Guid, count: *mut usize) -> Status {
    super::trace("ProtocolsPerHandle");
    let Some(rec) = handle_rec(h) else { return Status::INVALID_PARAMETER };
    let mut v: Vec<*mut Guid> = rec.protocols.iter().map(|p| &p.guid as *const Guid as *mut Guid).collect();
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

fn matching(search: u32, guid: *mut Guid, key: *mut c_void) -> Result<Vec<Handle>, Status> {
    match search {
        0 => Ok(st().handles.iter().map(|&p| p as Handle).collect()), // AllHandles
        1 => next_fresh(key).map(|h| alloc::vec![h]),                  // ByRegisterNotify
        2 => {
            if guid.is_null() {
                return Err(Status::INVALID_PARAMETER);
            }
            Ok(handles_with(unsafe { &*guid }))
        }
        _ => Err(Status::INVALID_PARAMETER),
    }
}

pub unsafe extern "efiapi" fn locate_handle(search: u32, guid: *mut Guid, key: *mut c_void, size: *mut usize, buf: *mut Handle) -> Status {
    super::trace("LocateHandle");
    let hs = match matching(search, guid, key) {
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
            if let Some(&r) = st().notifies.iter().find(|&&r| search == 1 && r as *mut c_void == key) {
                (*r).fresh.insert(0, hs[0]); // the caller comes back for it with a buffer
            }
            return Status::BUFFER_TOO_SMALL;
        }
        core::ptr::copy_nonoverlapping(hs.as_ptr(), buf, hs.len());
        *size = need;
    }
    Status::SUCCESS
}

pub unsafe extern "efiapi" fn locate_handle_buffer(search: u32, guid: *mut Guid, key: *mut c_void, count: *mut usize, buf: *mut *mut Handle) -> Status {
    super::trace("LocateHandleBuffer");
    let hs = match matching(search, guid, key) {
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

pub unsafe extern "efiapi" fn locate_protocol(guid: *mut Guid, registration: *mut c_void, out: *mut *mut c_void) -> Status {
    if st().trace {
        crate::println!("[efi] LocateProtocol {:02x?}", unsafe { (*guid).as_bytes() });
    }
    if guid.is_null() || out.is_null() {
        return Status::INVALID_PARAMETER;
    }
    let handles = if registration.is_null() { handles_with(unsafe { &*guid }) } else { next_fresh(registration).into_iter().collect() };
    for h in handles {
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
