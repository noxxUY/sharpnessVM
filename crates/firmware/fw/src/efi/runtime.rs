//! Runtime Services.
//!
//! They keep working after `SetVirtualAddressMap`, when nothing is at its link address any more: code here reaches its
//! statics RIP-relative (the crate is built as position independent code) and must not touch the heap, print or panic.
//! Calls the linker could not make direct go through the GOT, which `SetVirtualAddressMap` relocates.
use crate::port::{self, Global, outb};
use core::ffi::c_void;
use fwcore::vars::{AUTHENTICATED, VarError, VarStore};
use r_efi::efi::{self, Status};

unsafe extern "efiapi" fn get_time(t: *mut efi::Time, caps: *mut efi::TimeCapabilities) -> Status {
    if t.is_null() {
        return Status::INVALID_PARAMETER;
    }
    let n = crate::time::rtc_now();
    unsafe {
        t.write(efi::Time {
            year: n.year,
            month: n.month,
            day: n.day,
            hour: n.hour,
            minute: n.minute,
            second: n.second,
            pad1: 0,
            nanosecond: 0,
            timezone: efi::UNSPECIFIED_TIMEZONE,
            daylight: 0,
            pad2: 0,
        });
        if !caps.is_null() {
            caps.write(efi::TimeCapabilities { resolution: 1, accuracy: 50_000_000, sets_to_zero: false.into() });
        }
    }
    Status::SUCCESS
}

unsafe extern "efiapi" fn set_time(_: *mut efi::Time) -> Status {
    Status::UNSUPPORTED
}
unsafe extern "efiapi" fn get_wakeup_time(_: *mut efi::Boolean, _: *mut efi::Boolean, _: *mut efi::Time) -> Status {
    Status::UNSUPPORTED
}
unsafe extern "efiapi" fn set_wakeup_time(_: efi::Boolean, _: *mut efi::Time) -> Status {
    Status::UNSUPPORTED
}

unsafe extern "C" {
    static mut __got_start: [u64; 0];
    static mut __got_end: [u64; 0];
}

/// Converts the function pointers of the runtime table to the new virtual addresses.
unsafe extern "efiapi" fn set_virtual_address_map(map_size: usize, desc_size: usize, _ver: u32, map: *mut efi::MemoryDescriptor) -> Status {
    let s = super::st();
    if s.virtual_mode {
        return Status::UNSUPPORTED;
    }
    s.virtual_mode = true;
    let n = if desc_size == 0 { 0 } else { map_size / desc_size };
    let new_map = NewMap { first: map as *const u8, size: desc_size, count: n };
    let convert = |addr: u64| new_map.convert(addr).unwrap_or(addr);
    let resident = RESIDENT.get();
    resident.map = Some(new_map);
    for l in resident.listeners.iter().flatten() {
        unsafe { (l.notify)(l.event, l.ctx) };
    }
    for i in resident.images.iter().flatten() {
        unsafe { i.relocate(convert(i.base)) };
    }
    let rt = unsafe { &mut *super::RUNTIME_SERVICES.get().as_mut_ptr() };
    let fields: [*mut usize; 14] = [
        &mut rt.get_time as *mut _ as *mut usize,
        &mut rt.set_time as *mut _ as *mut usize,
        &mut rt.get_wakeup_time as *mut _ as *mut usize,
        &mut rt.set_wakeup_time as *mut _ as *mut usize,
        &mut rt.set_virtual_address_map as *mut _ as *mut usize,
        &mut rt.convert_pointer as *mut _ as *mut usize,
        &mut rt.get_variable as *mut _ as *mut usize,
        &mut rt.get_next_variable_name as *mut _ as *mut usize,
        &mut rt.set_variable as *mut _ as *mut usize,
        &mut rt.get_next_high_mono_count as *mut _ as *mut usize,
        &mut rt.reset_system as *mut _ as *mut usize,
        &mut rt.update_capsule as *mut _ as *mut usize,
        &mut rt.query_capsule_capabilities as *mut _ as *mut usize,
        &mut rt.query_variable_info as *mut _ as *mut usize,
    ];
    for f in fields {
        unsafe { *f = convert(*f as u64) as usize };
    }
    super::set_crc(&mut rt.hdr, core::mem::size_of::<efi::RuntimeServices>());
    let sys = unsafe { &mut *super::system_table() };
    sys.firmware_vendor = convert(sys.firmware_vendor as u64) as *mut u16;
    sys.runtime_services = convert(sys.runtime_services as u64) as *mut _;
    sys.configuration_table = convert(sys.configuration_table as u64) as *mut _;
    super::set_crc(&mut sys.hdr, core::mem::size_of::<efi::SystemTable>());
    // Last: this function still runs at the old addresses, so nothing may be called through the GOT from here on.
    let (mut entry, end) = (&raw mut __got_start as *mut u64, &raw mut __got_end as *mut u64);
    while entry < end {
        unsafe {
            entry.write_volatile(convert(entry.read_volatile()));
            entry = entry.add(1);
        }
    }
    Status::SUCCESS
}

/// The memory map the OS passes to `SetVirtualAddressMap`.
#[derive(Clone, Copy)]
struct NewMap {
    first: *const u8,
    size: usize,
    count: usize,
}

impl NewMap {
    fn convert(&self, addr: u64) -> Option<u64> {
        for i in 0..self.count {
            let d = unsafe { &*(self.first.add(i * self.size) as *const efi::MemoryDescriptor) };
            if d.attribute & efi::MEMORY_RUNTIME != 0 && addr >= d.physical_start && addr < d.physical_start + d.number_of_pages * 4096 {
                return Some(addr - d.physical_start + d.virtual_start);
            }
        }
        None
    }
}

#[derive(Clone, Copy)]
struct Listener {
    event: efi::Event,
    notify: efi::EventNotify,
    ctx: *mut c_void,
}

/// A runtime driver in memory, and the pointers in it that move with it.
#[derive(Clone, Copy)]
struct RuntimeImage {
    base: u64,
    /// `(offset in the image, value after loading)`, in runtime memory.
    pointers: *const (u64, u64),
    count: usize,
}

impl RuntimeImage {
    unsafe fn relocate(&self, new_base: u64) {
        for i in 0..self.count {
            unsafe {
                let (offset, value) = self.pointers.add(i).read();
                let at = (self.base + offset) as *mut u64;
                // The driver converted the ones it has changed by itself.
                if at.read_unaligned() == value {
                    at.write_unaligned(value - self.base + new_base);
                }
            }
        }
    }
}

/// What drivers leave behind for the running OS. Not in the heap, which is gone by then.
struct Resident {
    map: Option<NewMap>,
    listeners: [Option<Listener>; 32],
    images: [Option<RuntimeImage>; 16],
}

static RESIDENT: Global<Resident> = Global::new(Resident { map: None, listeners: [None; 32], images: [None; 16] });

/// Calls `notify` when the OS moves the runtime services. False if there is no room.
pub fn on_address_change(event: efi::Event, notify: efi::EventNotify, ctx: *mut c_void) -> bool {
    let Some(slot) = RESIDENT.get().listeners.iter_mut().find(|l| l.is_none()) else { return false };
    *slot = Some(Listener { event, notify, ctx });
    true
}

pub fn forget_address_change(event: efi::Event) {
    RESIDENT.get().listeners.iter_mut().filter(|l| l.is_some_and(|l| l.event == event)).for_each(|l| *l = None);
}

/// Keeps a loaded runtime driver working after the move. False if there is no room.
pub fn keep_image(base: u64, pointers: &[(u64, u64)]) -> bool {
    let Some(slot) = RESIDENT.get().images.iter_mut().find(|i| i.is_none()) else { return false };
    let copy = unsafe { super::boot_services::pool_alloc(efi::RUNTIME_SERVICES_DATA, core::mem::size_of_val(pointers)) } as *mut (u64, u64);
    if copy.is_null() {
        return false;
    }
    unsafe { core::ptr::copy_nonoverlapping(pointers.as_ptr(), copy, pointers.len()) };
    *slot = Some(RuntimeImage { base, pointers: copy, count: pointers.len() });
    true
}

pub fn forget_image(base: u64) {
    RESIDENT.get().images.iter_mut().filter(|i| i.is_some_and(|i| i.base == base)).for_each(|i| *i = None);
}

unsafe extern "efiapi" fn convert_pointer(disposition: usize, p: *mut *mut c_void) -> Status {
    const OPTIONAL: usize = 1;
    if p.is_null() {
        return Status::INVALID_PARAMETER;
    }
    let Some(map) = RESIDENT.get().map else { return Status::UNSUPPORTED };
    let old = unsafe { *p };
    if old.is_null() {
        return if disposition & OPTIONAL != 0 { Status::SUCCESS } else { Status::INVALID_PARAMETER };
    }
    match map.convert(old as u64) {
        Some(new) => {
            unsafe { *p = new as *mut c_void };
            Status::SUCCESS
        }
        None => Status::NOT_FOUND,
    }
}

const STORE: usize = 128 << 10;
/// Largest name in bytes.
const MAX_NAME: usize = 1024;

static VARS: Global<VarStore<STORE>> = Global::new(VarStore::new());

/// The bytes of a NUL-terminated UTF-16 string, without the NUL.
unsafe fn name_bytes<'a>(p: *const u16) -> Option<&'a [u8]> {
    if p.is_null() {
        return None;
    }
    let mut n = 0;
    while unsafe { p.add(n).read_unaligned() } != 0 {
        n += 1;
        if n * 2 > MAX_NAME {
            return None;
        }
    }
    Some(unsafe { core::slice::from_raw_parts(p as *const u8, n * 2) })
}

fn var_status(e: VarError) -> Status {
    match e {
        VarError::NotFound => Status::NOT_FOUND,
        VarError::TooSmall(_) => Status::BUFFER_TOO_SMALL,
        VarError::Full => Status::OUT_OF_RESOURCES,
        VarError::Invalid => Status::INVALID_PARAMETER,
    }
}

/// Copies byte by byte: `memcpy` would be fine too, this keeps the destination's alignment irrelevant.
unsafe fn copy_out(src: &[u8], dst: *mut u8) {
    for (i, b) in src.iter().enumerate() {
        unsafe { dst.add(i).write_volatile(*b) };
    }
}

unsafe extern "efiapi" fn get_variable(name: *mut u16, guid: *mut efi::Guid, attrs: *mut u32, size: *mut usize, data: *mut c_void) -> Status {
    let (Some(n), false, false) = (unsafe { name_bytes(name) }, guid.is_null(), size.is_null()) else { return Status::INVALID_PARAMETER };
    let g = unsafe { &*(guid as *const [u8; 16]) };
    let Some((a, value)) = VARS.get().get(g, n, super::st().exited_boot_services) else { return Status::NOT_FOUND };
    unsafe {
        if !attrs.is_null() {
            *attrs = a;
        }
        let room = core::mem::replace(&mut *size, value.len());
        if room < value.len() {
            return Status::BUFFER_TOO_SMALL;
        }
        if data.is_null() {
            return Status::INVALID_PARAMETER;
        }
        copy_out(value, data as *mut u8);
    }
    Status::SUCCESS
}

unsafe extern "efiapi" fn get_next_variable_name(size: *mut usize, name: *mut u16, guid: *mut efi::Guid) -> Status {
    let (Some(n), false, false) = (unsafe { name_bytes(name) }, guid.is_null(), size.is_null()) else { return Status::INVALID_PARAMETER };
    let g = unsafe { &*(guid as *const [u8; 16]) };
    match VARS.get().next(g, n, super::st().exited_boot_services) {
        Ok((next_guid, next)) => unsafe {
            let room = core::mem::replace(&mut *size, next.len() + 2);
            if room < next.len() + 2 {
                return Status::BUFFER_TOO_SMALL;
            }
            copy_out(next, name as *mut u8);
            copy_out(&[0, 0], (name as *mut u8).add(next.len()));
            copy_out(next_guid, guid as *mut u8);
            Status::SUCCESS
        },
        Err(e) => var_status(e),
    }
}

unsafe extern "efiapi" fn set_variable(name: *mut u16, guid: *mut efi::Guid, attrs: u32, size: usize, data: *mut c_void) -> Status {
    let (Some(n), false) = (unsafe { name_bytes(name) }, guid.is_null()) else { return Status::INVALID_PARAMETER };
    if size != 0 && data.is_null() {
        return Status::INVALID_PARAMETER;
    }
    if attrs & 0x38 != 0 {
        return Status::UNSUPPORTED; // the keys are changed in the setup, not by the OS
    }
    let key = unsafe { &*(guid as *const [u8; 16]) };
    let global = same(key, super::guids::GLOBAL_VARIABLE.as_bytes());
    if global && (is_name(n, b"SecureBoot") || is_name(n, b"SetupMode")) {
        return Status::WRITE_PROTECTED;
    }
    if VARS.get().get(key, n, false).is_some_and(|(a, _)| a & AUTHENTICATED != 0) {
        return Status::SECURITY_VIOLATION;
    }
    let value: &[u8] = if size == 0 { &[] } else { unsafe { core::slice::from_raw_parts(data as *const u8, size) } };
    let generation = VARS.get().generation;
    match VARS.get().set(unsafe { &*(guid as *const [u8; 16]) }, n, attrs, value, super::st().exited_boot_services) {
        Ok(()) => {
            if VARS.get().generation != generation && outlives_restart(key) {
                let (a, v) = VARS.get().get(key, n, false).unwrap_or((0, &[]));
                if !crate::fwcfg::save_variable(a, key, n, v) {
                    return Status::DEVICE_ERROR;
                }
            }
            // EFI_OS_INDICATIONS_BOOT_TO_FW_UI: "restart into the firmware settings".
            if global && is_name(n, b"OsIndications") && value.first().is_some_and(|b| b & 1 != 0) {
                crate::fwcfg::enter_setup_next();
            }
            Status::SUCCESS
        }
        Err(e) => var_status(e),
    }
}

/// The firmware makes the variables of these two at every start, from the settings of the machine.
fn outlives_restart(guid: &[u8; 16]) -> bool {
    !same(guid, super::guids::GLOBAL_VARIABLE.as_bytes()) && !same(guid, super::guids::IMAGE_SECURITY.as_bytes())
}

/// Brings back the variables of the last time.
pub fn restore() {
    let raw = crate::fwcfg::variables();
    let (mut rest, mut count) = (&raw[..], 0);
    while let Some((record, next)) = fwcore::vars::saved(rest) {
        rest = next;
        if record.attrs & AUTHENTICATED == 0 && outlives_restart(record.guid) {
            match VARS.get().set(record.guid, record.name, record.attrs, record.data, false) {
                Ok(()) => count += 1,
                Err(e) => crate::println!("a saved variable is lost: {e:?}"),
            }
        }
    }
    if count > 0 {
        crate::println!("{count} UEFI variables from the last time");
    }
}

/// Byte by byte, like the rest of what runs after the OS moved this code.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x == y)
}

/// Whether a UTF-16 name is this ASCII one.
fn is_name(name: &[u8], ascii: &[u8]) -> bool {
    name.len() == 2 * ascii.len() && name.chunks_exact(2).zip(ascii).all(|(u, a)| u[0] == *a && u[1] == 0)
}

/// Sets a variable from the firmware itself, before the OS starts.
pub fn define(name: &str, attrs: u32, data: &[u8]) {
    define_in(&super::guids::GLOBAL_VARIABLE, name, attrs, data);
}

pub fn define_in(guid: &efi::Guid, name: &str, attrs: u32, data: &[u8]) {
    let name: alloc::vec::Vec<u8> = name.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    if let Err(e) = VARS.get().set(guid.as_bytes(), &name, attrs, data, false) {
        crate::println!("variable store: {e:?}");
    }
}

unsafe extern "efiapi" fn get_next_high_mono_count(c: *mut u32) -> Status {
    if c.is_null() {
        return Status::INVALID_PARAMETER;
    }
    let s = super::st();
    s.mono_count += 1;
    unsafe { *c = (s.mono_count >> 32) as u32 };
    Status::SUCCESS
}

/// 0 = cold, 1 = warm, 2 = shutdown, 3 = platform specific.
unsafe extern "efiapi" fn reset_system(kind: u32, _status: Status, _size: usize, _data: *mut c_void) {
    match kind {
        2 => {
            // ACPI S5: SLP_TYP=5, SLP_EN on PM1a_CNT (0x604).
            port::outw(0x604, 5 << 10 | 1 << 13);
            port::outb(0x501, 0); // debug exit if the VMM lacks ACPI poweroff
        }
        _ => {
            outb(0xCF9, 0x06);
            outb(0xCF9, 0x0E);
        }
    }
    port::halt_forever()
}

unsafe extern "efiapi" fn update_capsule(_: *mut *mut efi::CapsuleHeader, _: usize, _: u64) -> Status {
    Status::UNSUPPORTED
}
unsafe extern "efiapi" fn query_capsule_capabilities(_: *mut *mut efi::CapsuleHeader, _: usize, _: *mut u64, _: *mut u32) -> Status {
    Status::UNSUPPORTED
}
unsafe extern "efiapi" fn query_variable_info(_: u32, max: *mut u64, free: *mut u64, largest: *mut u64) -> Status {
    if max.is_null() || free.is_null() || largest.is_null() {
        return Status::INVALID_PARAMETER;
    }
    let left = VARS.get().free() as u64;
    unsafe {
        *max = STORE as u64;
        *free = left;
        *largest = left.saturating_sub(MAX_NAME as u64);
    }
    Status::SUCCESS
}

pub fn init_table() {
    let rt = efi::RuntimeServices {
        hdr: efi::TableHeader {
            signature: efi::RUNTIME_SERVICES_SIGNATURE,
            revision: efi::RUNTIME_SERVICES_REVISION,
            header_size: core::mem::size_of::<efi::RuntimeServices>() as u32,
            crc32: 0,
            reserved: 0,
        },
        get_time,
        set_time,
        get_wakeup_time,
        set_wakeup_time,
        set_virtual_address_map,
        convert_pointer,
        get_variable,
        get_next_variable_name,
        set_variable,
        get_next_high_mono_count,
        reset_system,
        update_capsule,
        query_capsule_capabilities,
        query_variable_info,
    };
    unsafe { super::RUNTIME_SERVICES.get().as_mut_ptr().write(rt) };
    super::set_crc(super::RUNTIME_SERVICES.get().as_mut_ptr() as *mut efi::TableHeader, core::mem::size_of::<efi::RuntimeServices>());
}
