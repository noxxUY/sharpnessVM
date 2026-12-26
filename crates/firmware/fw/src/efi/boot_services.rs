//! Boot Services table.
use super::{drivers, events, guids, image, protocols, st};
use crate::memory;
use core::ffi::c_void;
use fwcore::memmap::*;
use r_efi::efi::{self, Guid, Handle, Status};

const DESC_SIZE: usize = 48;

fn map_err(e: AllocError) -> Status {
    match e {
        AllocError::OutOfResources => Status::OUT_OF_RESOURCES,
        AllocError::NotFound => Status::NOT_FOUND,
        AllocError::InvalidParameter => Status::INVALID_PARAMETER,
    }
}

unsafe extern "efiapi" fn allocate_pages(kind: u32, ty: u32, pages: usize, addr: *mut u64) -> Status {
    if addr.is_null() {
        return Status::INVALID_PARAMETER;
    }
    let k = match kind {
        0 => AllocKind::AnyPages,
        1 => AllocKind::MaxAddress(unsafe { *addr }),
        2 => AllocKind::Address(unsafe { *addr }),
        _ => return Status::INVALID_PARAMETER,
    };
    if st().trace {
        crate::println!("[efi] AllocatePages kind={kind} type={ty} pages={pages}");
    }
    match memory::map().allocate(k, ty, pages as u64) {
        Ok(a) => {
            unsafe { *addr = a };
            Status::SUCCESS
        }
        Err(e) => map_err(e),
    }
}

unsafe extern "efiapi" fn free_pages(addr: u64, pages: usize) -> Status {
    super::trace("FreePages");
    match memory::map().free(addr, pages as u64) {
        Ok(()) => Status::SUCCESS,
        Err(e) => map_err(e),
    }
}

unsafe extern "efiapi" fn get_memory_map(
    size: *mut usize,
    map: *mut efi::MemoryDescriptor,
    key: *mut usize,
    desc_size: *mut usize,
    desc_ver: *mut u32,
) -> Status {
    super::trace("GetMemoryMap");
    if size.is_null() {
        return Status::INVALID_PARAMETER;
    }
    let m = memory::map();
    // Slack for the allocations the caller makes between this call and the next.
    let need = (m.descs().len() + 8) * DESC_SIZE;
    unsafe {
        if !desc_size.is_null() {
            *desc_size = DESC_SIZE;
        }
        if !desc_ver.is_null() {
            *desc_ver = efi::MEMORY_DESCRIPTOR_VERSION;
        }
        if *size < m.descs().len() * DESC_SIZE || map.is_null() {
            *size = need;
            return Status::BUFFER_TOO_SMALL;
        }
        let runtime_regions = crate::ENABLE_RUNTIME_REGIONS;
        for (i, d) in m.descs().iter().enumerate() {
            // RAM can be mapped in any way (UC, WC, WT, WB).
            let mut attr = if d.attr & ATTR_WB != 0 { d.attr | 0xF } else { d.attr };
            if runtime_regions && (d.ty == T_RT_CODE || d.ty == T_RT_DATA) {
                attr |= efi::MEMORY_RUNTIME;
            }
            let p = (map as *mut u8).add(i * DESC_SIZE) as *mut efi::MemoryDescriptor;
            p.write(efi::MemoryDescriptor {
                r#type: d.ty,
                physical_start: d.start,
                virtual_start: 0,
                number_of_pages: d.pages,
                attribute: attr,
            });
        }
        *size = m.descs().len() * DESC_SIZE;
        if !key.is_null() {
            *key = m.key as usize;
        }
    }
    Status::SUCCESS
}

/// Pool allocation: whole pages with a 16-byte header holding the page count.
pub unsafe fn pool_alloc(ty: u32, size: usize) -> *mut u8 {
    let pages = (size + 16).div_ceil(4096) as u64;
    match memory::map().allocate(AllocKind::AnyPages, ty, pages) {
        Ok(a) => {
            let p = a as *mut u64;
            unsafe {
                p.write(pages);
                p.add(1).write(0x504F_4F4C); // "POOL"
            }
            (a + 16) as *mut u8
        }
        Err(_) => core::ptr::null_mut(),
    }
}

unsafe extern "efiapi" fn allocate_pool(ty: u32, size: usize, out: *mut *mut c_void) -> Status {
    super::trace("AllocatePool");
    if out.is_null() {
        return Status::INVALID_PARAMETER;
    }
    let p = unsafe { pool_alloc(ty, size) };
    if p.is_null() {
        return Status::OUT_OF_RESOURCES;
    }
    unsafe { *out = p as *mut c_void };
    Status::SUCCESS
}

unsafe extern "efiapi" fn free_pool(p: *mut c_void) -> Status {
    super::trace("FreePool");
    if p.is_null() {
        return Status::INVALID_PARAMETER;
    }
    let base = (p as u64) - 16;
    let (pages, magic) = unsafe { ((base as *const u64).read(), (base as *const u64).add(1).read()) };
    if magic != 0x504F_4F4C {
        return Status::INVALID_PARAMETER;
    }
    match memory::map().free(base, pages) {
        Ok(()) => Status::SUCCESS,
        Err(e) => map_err(e),
    }
}

// ---- misc ----

unsafe extern "efiapi" fn install_configuration_table(guid: *mut Guid, table: *mut c_void) -> Status {
    super::trace("InstallConfigurationTable");
    if guid.is_null() {
        return Status::INVALID_PARAMETER;
    }
    super::install_config_table(unsafe { *guid }, table)
}

unsafe extern "efiapi" fn exit_boot_services(handle: Handle, key: usize) -> Status {
    let s = st();
    crate::println!("[efi] ExitBootServices(key={key})");
    if key != memory::map().key as usize {
        crate::println!("[efi] ExitBootServices: stale map key (current {})", memory::map().key);
        return Status::INVALID_PARAMETER;
    }
    let _ = handle;
    events::signal_group(&efi::EVENT_GROUP_EXIT_BOOT_SERVICES);
    for v in &s.volumes {
        v.disk.borrow().shut_down();
    }
    s.exited_boot_services = true;
    let sys = unsafe { &mut *super::system_table() };
    sys.boot_services = core::ptr::null_mut();
    sys.con_in = core::ptr::null_mut();
    sys.con_out = core::ptr::null_mut();
    sys.std_err = core::ptr::null_mut();
    sys.console_in_handle = core::ptr::null_mut();
    sys.console_out_handle = core::ptr::null_mut();
    sys.standard_error_handle = core::ptr::null_mut();
    super::set_crc(sys as *mut _ as *mut efi::TableHeader, core::mem::size_of::<efi::SystemTable>());
    Status::SUCCESS
}

unsafe extern "efiapi" fn get_next_monotonic_count(c: *mut u64) -> Status {
    if c.is_null() {
        return Status::INVALID_PARAMETER;
    }
    let s = st();
    s.mono_count += 1;
    unsafe { *c = s.mono_count };
    Status::SUCCESS
}

unsafe extern "efiapi" fn stall(us: usize) -> Status {
    events::stall(us as u64);
    Status::SUCCESS
}

unsafe extern "efiapi" fn set_watchdog_timer(_: usize, _: u64, _: usize, _: *mut u16) -> Status {
    Status::SUCCESS
}

unsafe extern "efiapi" fn calculate_crc32(data: *mut c_void, len: usize, out: *mut u32) -> Status {
    if data.is_null() || out.is_null() {
        return Status::INVALID_PARAMETER;
    }
    unsafe { *out = fwcore::crc32::crc32(core::slice::from_raw_parts(data as *const u8, len)) };
    Status::SUCCESS
}

unsafe extern "efiapi" fn copy_mem(dst: *mut c_void, src: *mut c_void, len: usize) {
    unsafe { core::ptr::copy(src as *const u8, dst as *mut u8, len) }
}
unsafe extern "efiapi" fn set_mem(dst: *mut c_void, len: usize, v: u8) {
    unsafe { core::ptr::write_bytes(dst as *mut u8, v, len) }
}

pub fn init_table() {
    use core::mem::transmute;
    let bs = efi::BootServices {
        hdr: efi::TableHeader {
            signature: efi::BOOT_SERVICES_SIGNATURE,
            revision: efi::BOOT_SERVICES_REVISION,
            header_size: core::mem::size_of::<efi::BootServices>() as u32,
            crc32: 0,
            reserved: 0,
        },
        raise_tpl: events::raise_tpl,
        restore_tpl: events::restore_tpl,
        allocate_pages,
        free_pages,
        get_memory_map,
        allocate_pool,
        free_pool,
        create_event: events::create_event,
        set_timer: events::set_timer,
        wait_for_event: events::wait_for_event,
        signal_event: events::signal_event,
        close_event: events::close_event,
        check_event: events::check_event,
        install_protocol_interface: protocols::install_protocol_interface,
        reinstall_protocol_interface: protocols::reinstall_protocol_interface,
        uninstall_protocol_interface: protocols::uninstall_protocol_interface,
        handle_protocol: protocols::handle_protocol,
        reserved: core::ptr::null_mut(),
        register_protocol_notify: protocols::register_protocol_notify,
        locate_handle: protocols::locate_handle,
        locate_device_path: protocols::locate_device_path,
        install_configuration_table,
        load_image: image::load_image_service,
        start_image: image::start_image_service,
        exit: image::exit_service,
        unload_image: image::unload_image_service,
        exit_boot_services,
        get_next_monotonic_count,
        stall,
        set_watchdog_timer,
        connect_controller: drivers::connect_controller,
        disconnect_controller: drivers::disconnect_controller,
        open_protocol: protocols::open_protocol,
        close_protocol: protocols::close_protocol,
        open_protocol_information: drivers::open_protocol_information,
        protocols_per_handle: protocols::protocols_per_handle,
        locate_handle_buffer: protocols::locate_handle_buffer,
        locate_protocol: protocols::locate_protocol,
        // Variadic: the stubs put the arguments in a list.
        install_multiple_protocol_interfaces: unsafe { transmute(protocols::efi_install_multiple as *const ()) },
        uninstall_multiple_protocol_interfaces: unsafe { transmute(protocols::efi_uninstall_multiple as *const ()) },
        calculate_crc32,
        copy_mem,
        set_mem,
        create_event_ex: events::create_event_ex,
    };
    unsafe { super::BOOT_SERVICES.get().as_mut_ptr().write(bs) };
    super::set_crc(super::BOOT_SERVICES.get().as_mut_ptr() as *mut efi::TableHeader, core::mem::size_of::<efi::BootServices>());
    let _ = guids::eq;
}
