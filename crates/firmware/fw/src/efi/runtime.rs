//! Runtime Services.
use crate::port::{self, outb};
use core::ffi::c_void;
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
    super::unimplemented("SetTime")
}
unsafe extern "efiapi" fn get_wakeup_time(_: *mut efi::Boolean, _: *mut efi::Boolean, _: *mut efi::Time) -> Status {
    super::unimplemented("GetWakeupTime")
}
unsafe extern "efiapi" fn set_wakeup_time(_: efi::Boolean, _: *mut efi::Time) -> Status {
    super::unimplemented("SetWakeupTime")
}

/// Converts the function pointers of the runtime table to the new virtual addresses.
unsafe extern "efiapi" fn set_virtual_address_map(map_size: usize, desc_size: usize, _ver: u32, map: *mut efi::MemoryDescriptor) -> Status {
    let s = super::st();
    if s.virtual_mode {
        return Status::UNSUPPORTED;
    }
    s.virtual_mode = true;
    let n = if desc_size == 0 { 0 } else { map_size / desc_size };
    let convert = |addr: u64| -> u64 {
        for i in 0..n {
            let d = unsafe { &*((map as *const u8).add(i * desc_size) as *const efi::MemoryDescriptor) };
            let end = d.physical_start + d.number_of_pages * 4096;
            if addr >= d.physical_start && addr < end {
                return addr - d.physical_start + d.virtual_start;
            }
        }
        addr
    };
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
    Status::SUCCESS
}

unsafe extern "efiapi" fn convert_pointer(_: usize, p: *mut *mut c_void) -> Status {
    if p.is_null() { Status::INVALID_PARAMETER } else { Status::SUCCESS }
}

unsafe extern "efiapi" fn get_variable(_: *mut u16, _: *mut efi::Guid, _: *mut u32, _: *mut usize, _: *mut c_void) -> Status {
    Status::NOT_FOUND
}
unsafe extern "efiapi" fn get_next_variable_name(_: *mut usize, _: *mut u16, _: *mut efi::Guid) -> Status {
    Status::NOT_FOUND
}
unsafe extern "efiapi" fn set_variable(_: *mut u16, _: *mut efi::Guid, _: u32, _: usize, _: *mut c_void) -> Status {
    Status::UNSUPPORTED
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
    super::unimplemented("UpdateCapsule")
}
unsafe extern "efiapi" fn query_capsule_capabilities(_: *mut *mut efi::CapsuleHeader, _: usize, _: *mut u64, _: *mut u32) -> Status {
    super::unimplemented("QueryCapsuleCapabilities")
}
unsafe extern "efiapi" fn query_variable_info(_: u32, _: *mut u64, _: *mut u64, _: *mut u64) -> Status {
    super::unimplemented("QueryVariableInfo")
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
