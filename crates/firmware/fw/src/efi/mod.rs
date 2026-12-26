//! UEFI environment: what the Linux EFI stub, GRUB and the Windows boot manager need.
//!
//! Every Boot/Runtime Service that is not implemented logs `[efi] UNIMPLEMENTED: <name>` on the
//! serial console and returns `EFI_UNSUPPORTED`. Add `sharpnessvm.efi_trace` to a boot entry's
//! cmdline to log every service call.
use crate::port::Global;
use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::c_void;
use r_efi::efi::{self, Guid, Handle, Status};

pub mod block;
pub mod boot_services;
pub mod console;
pub mod devpath;
pub mod files;
pub mod gop;
pub mod guids;
pub mod image;
pub mod protocols;
pub mod runtime;

pub struct HandleRec {
    pub protocols: Vec<(Guid, *mut c_void)>,
}

pub struct EventRec {
    pub ty: u32,
    pub notify: Option<efi::EventNotify>,
    pub ctx: *mut c_void,
    pub signaled: bool,
    pub deadline_us: Option<u64>,
    pub period_us: u64,
    pub is_key: bool,
}

pub struct State {
    pub handles: Vec<*mut HandleRec>,
    pub events: Vec<*mut EventRec>,
    pub images: Vec<image::ImageRec>,
    pub run_stack: Vec<usize>,
    pub mono_count: u64,
    pub exited_boot_services: bool,
    pub trace: bool,
    pub virtual_mode: bool,
    pub volumes: Vec<crate::disk::Volume>,
    /// Handle of each volume, same order.
    pub volume_handles: Vec<Handle>,
    /// Volume and file.
    pub initrd: Option<(usize, fwcore::fat::DirEntry)>,
    pub conf_tables: [efi::ConfigurationTable; 8],
    pub conf_count: usize,
    pub con_out_handle: Handle,
}

pub static STATE: Global<Option<State>> = Global::new(None);

pub fn st() -> &'static mut State {
    STATE.get().as_mut().expect("EFI state not initialised")
}

pub static SYSTEM_TABLE: Global<core::mem::MaybeUninit<efi::SystemTable>> = Global::new(core::mem::MaybeUninit::uninit());
pub static BOOT_SERVICES: Global<core::mem::MaybeUninit<efi::BootServices>> = Global::new(core::mem::MaybeUninit::uninit());
pub static RUNTIME_SERVICES: Global<core::mem::MaybeUninit<efi::RuntimeServices>> = Global::new(core::mem::MaybeUninit::uninit());
/// Another name for the maker of the firmware. Next to the system table, so it moves with it.
pub fn set_vendor(name: &str) {
    static NAME: Global<[u16; 64]> = Global::new([0; 64]);
    NAME.get().iter_mut().zip(name.bytes().take(63)).for_each(|(o, b)| *o = b as u16);
    let sys = unsafe { &mut *system_table() };
    sys.firmware_vendor = NAME.get().as_mut_ptr();
    set_crc(sys as *mut _ as *mut efi::TableHeader, core::mem::size_of::<efi::SystemTable>());
}

static FW_VENDOR: [u16; 12] = {
    let s = b"SharpnessVM\0";
    let mut v = [0u16; 12];
    let mut i = 0;
    while i < 12 {
        v[i] = s[i] as u16;
        i += 1;
    }
    v
};

pub fn system_table() -> *mut efi::SystemTable {
    SYSTEM_TABLE.get().as_mut_ptr()
}

/// Logs a service that is not implemented and returns UNSUPPORTED.
pub fn unimplemented(name: &str) -> Status {
    crate::println!("[efi] UNIMPLEMENTED: {name}");
    Status::UNSUPPORTED
}

pub fn trace(name: &str) {
    if st().trace {
        crate::println!("[efi] {name}");
    }
}

pub fn ucs2_to_string(p: *const u16) -> String {
    let mut units = Vec::new();
    if !p.is_null() {
        let mut i = 0;
        loop {
            let c = unsafe { p.add(i).read_unaligned() };
            if c == 0 || i > 4096 {
                break;
            }
            units.push(c);
            i += 1;
        }
    }
    char::decode_utf16(units).map(|r| r.unwrap_or('?')).collect()
}

pub fn string_to_ucs2(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

pub fn set_crc(hdr: *mut efi::TableHeader, size: usize) {
    unsafe {
        (*hdr).crc32 = 0;
        let bytes = core::slice::from_raw_parts(hdr as *const u8, size);
        (*hdr).crc32 = fwcore::crc32::crc32(bytes);
    }
}

pub fn install_config_table(guid: Guid, table: *mut c_void) {
    let s = st();
    if let Some(e) = s.conf_tables[..s.conf_count].iter_mut().find(|e| guids::eq(&e.vendor_guid, &guid)) {
        e.vendor_table = table;
    } else {
        assert!(s.conf_count < s.conf_tables.len());
        s.conf_tables[s.conf_count] = efi::ConfigurationTable { vendor_guid: guid, vendor_table: table };
        s.conf_count += 1;
    }
    let sys = unsafe { &mut *system_table() };
    sys.number_of_table_entries = s.conf_count;
    sys.configuration_table = s.conf_tables.as_mut_ptr();
}

/// Builds the system table, boot/runtime services and the console handles.
pub fn init(volumes: Vec<crate::disk::Volume>, trace: bool, rsdp: u64) {
    *STATE.get() = Some(State {
        handles: Vec::new(),
        events: Vec::new(),
        images: Vec::new(),
        run_stack: Vec::new(),
        mono_count: 0,
        exited_boot_services: false,
        trace,
        virtual_mode: false,
        volumes,
        volume_handles: Vec::new(),
        initrd: None,
        conf_tables: [efi::ConfigurationTable {
            vendor_guid: Guid::from_fields(0, 0, 0, 0, 0, &[0; 6]),
            vendor_table: core::ptr::null_mut(),
        }; 8],
        conf_count: 0,
        con_out_handle: core::ptr::null_mut(),
    });
    boot_services::init_table();
    runtime::init_table();
    let (con_in, con_out) = console::init_protocols();
    let console_handle = protocols::new_handle();
    protocols::install(console_handle, &r_efi::protocols::simple_text_input::PROTOCOL_GUID, con_in as *mut c_void);
    protocols::install(console_handle, &r_efi::protocols::simple_text_output::PROTOCOL_GUID, con_out as *mut c_void);
    st().con_out_handle = console_handle;
    unsafe {
        let sys = system_table();
        sys.write(efi::SystemTable {
            hdr: efi::TableHeader {
                signature: efi::SYSTEM_TABLE_SIGNATURE,
                revision: efi::SYSTEM_TABLE_REVISION_2_70,
                header_size: core::mem::size_of::<efi::SystemTable>() as u32,
                crc32: 0,
                reserved: 0,
            },
            firmware_vendor: FW_VENDOR.as_ptr() as *mut u16,
            firmware_revision: 0x0001_0000,
            console_in_handle: console_handle,
            con_in,
            console_out_handle: console_handle,
            con_out,
            standard_error_handle: console_handle,
            std_err: con_out,
            runtime_services: RUNTIME_SERVICES.get().as_mut_ptr(),
            boot_services: BOOT_SERVICES.get().as_mut_ptr(),
            number_of_table_entries: 0,
            configuration_table: core::ptr::null_mut(),
        });
    }
    install_config_table(efi::ACPI_20_TABLE_GUID, rsdp as *mut c_void);
    set_crc(system_table() as *mut efi::TableHeader, core::mem::size_of::<efi::SystemTable>());
}
