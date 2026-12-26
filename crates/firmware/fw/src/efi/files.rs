//! Simple File System on every FAT volume (read-only) and the initrd LoadFile2 protocol.
use super::{devpath, guids, protocols, st};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::c_void;
use fwcore::fat::DirEntry;
use r_efi::efi::{Guid, Handle, Status};
use r_efi::protocols::{device_path, file, load_file2, simple_file_system as sfs};

#[repr(C)]
struct FileObj {
    proto: file::Protocol,
    volume: usize,
    path: String,
    entry: DirEntry,
    pos: u64,
    /// For directories: the listing and the next index.
    listing: Option<Vec<DirEntry>>,
    next: usize,
}

fn norm(base: &str, rel: &str) -> String {
    let mut parts: Vec<&str> = if rel.starts_with(['\\', '/']) { Vec::new() } else { base.split(['\\', '/']).filter(|p| !p.is_empty()).collect() };
    for p in rel.split(['\\', '/']).filter(|p| !p.is_empty()) {
        match p {
            "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(p),
        }
    }
    parts.join("\\")
}

fn new_file(volume: usize, path: String, entry: DirEntry) -> *mut file::Protocol {
    let obj = Box::new(FileObj {
        proto: file::Protocol {
            revision: file::REVISION,
            open: f_open,
            close: f_close,
            delete: f_delete,
            read: f_read,
            write: f_write,
            get_position: f_get_pos,
            set_position: f_set_pos,
            get_info: f_get_info,
            set_info: f_set_info,
            flush: f_flush,
            open_ex: f_open_ex,
            read_ex: f_read_ex,
            write_ex: f_write_ex,
            flush_ex: f_flush_ex,
        },
        volume,
        path,
        entry,
        pos: 0,
        listing: None,
        next: 0,
    });
    Box::into_raw(obj) as *mut file::Protocol
}

unsafe fn obj<'a>(p: *mut file::Protocol) -> &'a mut FileObj {
    unsafe { &mut *(p as *mut FileObj) }
}

/// The file system of a volume that has one.
pub fn volume_fs(volume: usize) -> &'static mut crate::disk::VolumeFs {
    st().volumes[volume].fs.as_mut().expect("volume without a file system")
}

#[repr(C)]
struct FsObj {
    proto: sfs::Protocol,
    volume: usize,
}

unsafe extern "efiapi" fn open_volume(this: *mut sfs::Protocol, out: *mut *mut file::Protocol) -> Status {
    super::trace("OpenVolume");
    let volume = unsafe { &*(this as *const FsObj) }.volume;
    unsafe { *out = new_file(volume, String::new(), volume_fs(volume).root()) };
    Status::SUCCESS
}

unsafe extern "efiapi" fn f_open(this: *mut file::Protocol, out: *mut *mut file::Protocol, name: *mut u16, mode: u64, _attrs: u64) -> Status {
    let me = unsafe { obj(this) };
    let rel = super::ucs2_to_string(name);
    if st().trace {
        crate::println!("[efi] File.Open({rel:?})");
    }
    if mode & (file::MODE_WRITE | file::MODE_CREATE) != 0 {
        return Status::WRITE_PROTECTED;
    }
    let path = norm(&me.path, &rel);
    match volume_fs(me.volume).lookup(&path) {
        Ok(e) => {
            unsafe { *out = new_file(me.volume, path, e) };
            Status::SUCCESS
        }
        Err(_) => Status::NOT_FOUND,
    }
}

unsafe extern "efiapi" fn f_close(this: *mut file::Protocol) -> Status {
    drop(unsafe { Box::from_raw(this as *mut FileObj) });
    Status::SUCCESS
}
unsafe extern "efiapi" fn f_delete(this: *mut file::Protocol) -> Status {
    drop(unsafe { Box::from_raw(this as *mut FileObj) });
    Status::WRITE_PROTECTED
}

fn info_bytes(e: &DirEntry, name: &str) -> Vec<u8> {
    let units = super::string_to_ucs2(name);
    let size = 80 + units.len() * 2;
    let mut v = Vec::with_capacity(size);
    v.extend_from_slice(&(size as u64).to_le_bytes());
    v.extend_from_slice(&(e.size as u64).to_le_bytes());
    v.extend_from_slice(&((e.size as u64).div_ceil(512) * 512).to_le_bytes());
    v.extend_from_slice(&[0u8; 48]); // create / access / modification times
    let attr = if e.is_dir { file::DIRECTORY } else { 0 } | file::READ_ONLY;
    v.extend_from_slice(&attr.to_le_bytes());
    for u in units {
        v.extend_from_slice(&u.to_le_bytes());
    }
    v
}

unsafe extern "efiapi" fn f_read(this: *mut file::Protocol, size: *mut usize, buf: *mut c_void) -> Status {
    let me = unsafe { obj(this) };
    let fs = volume_fs(me.volume);
    if me.entry.is_dir {
        if me.listing.is_none() {
            me.listing = fs.read_dir(&me.entry).ok();
        }
        let Some(list) = me.listing.as_ref() else { return Status::DEVICE_ERROR };
        let Some(e) = list.get(me.next) else {
            unsafe { *size = 0 };
            return Status::SUCCESS;
        };
        let bytes = info_bytes(e, &e.name);
        if unsafe { *size } < bytes.len() {
            unsafe { *size = bytes.len() };
            return Status::BUFFER_TOO_SMALL;
        }
        unsafe {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), buf as *mut u8, bytes.len());
            *size = bytes.len();
        }
        me.next += 1;
        return Status::SUCCESS;
    }
    let want = unsafe { *size };
    let dst = unsafe { core::slice::from_raw_parts_mut(buf as *mut u8, want) };
    match fs.read_at(&me.entry, me.pos, dst) {
        Ok(n) => {
            me.pos += n as u64;
            unsafe { *size = n };
            Status::SUCCESS
        }
        Err(_) => Status::DEVICE_ERROR,
    }
}

unsafe extern "efiapi" fn f_write(_: *mut file::Protocol, _: *mut usize, _: *mut c_void) -> Status {
    Status::WRITE_PROTECTED
}
unsafe extern "efiapi" fn f_get_pos(this: *mut file::Protocol, pos: *mut u64) -> Status {
    unsafe { *pos = obj(this).pos };
    Status::SUCCESS
}
unsafe extern "efiapi" fn f_set_pos(this: *mut file::Protocol, pos: u64) -> Status {
    let me = unsafe { obj(this) };
    if me.entry.is_dir {
        me.next = 0;
        return if pos == 0 { Status::SUCCESS } else { Status::UNSUPPORTED };
    }
    me.pos = if pos == u64::MAX { me.entry.size as u64 } else { pos };
    Status::SUCCESS
}

unsafe extern "efiapi" fn f_get_info(this: *mut file::Protocol, kind: *mut Guid, size: *mut usize, buf: *mut c_void) -> Status {
    let me = unsafe { obj(this) };
    let k = unsafe { *kind };
    let bytes = if guids::eq(&k, &file::INFO_ID) {
        let name = me.path.rsplit(['\\', '/']).next().unwrap_or("").to_string_lossy();
        info_bytes(&me.entry, &name)
    } else if guids::eq(&k, &guids::FILE_SYSTEM_INFO) {
        let v = &st().volumes[me.volume];
        let label = super::string_to_ucs2("");
        let mut b = ((36 + label.len() * 2) as u64).to_le_bytes().to_vec();
        b.extend([1, 0, 0, 0, 0, 0, 0, 0]); // read-only
        b.extend((v.sectors * 512).to_le_bytes());
        b.extend(0u64.to_le_bytes()); // free
        b.extend(512u32.to_le_bytes());
        b.extend(label.iter().flat_map(|u| u.to_le_bytes()));
        b
    } else if guids::eq(&k, &guids::FILE_SYSTEM_LABEL) {
        super::string_to_ucs2("").iter().flat_map(|u| u.to_le_bytes()).collect()
    } else {
        super::trace("File.GetInfo: unsupported info type");
        return Status::UNSUPPORTED;
    };
    unsafe {
        if *size < bytes.len() {
            *size = bytes.len();
            return Status::BUFFER_TOO_SMALL;
        }
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), buf as *mut u8, bytes.len());
        *size = bytes.len();
    }
    Status::SUCCESS
}

trait Lossy {
    fn to_string_lossy(&self) -> String;
}
impl Lossy for str {
    fn to_string_lossy(&self) -> String {
        String::from(self)
    }
}

unsafe extern "efiapi" fn f_set_info(_: *mut file::Protocol, _: *mut Guid, _: usize, _: *mut c_void) -> Status {
    Status::WRITE_PROTECTED
}
unsafe extern "efiapi" fn f_flush(_: *mut file::Protocol) -> Status {
    Status::SUCCESS
}
unsafe extern "efiapi" fn f_open_ex(_: *mut file::Protocol, _: *mut *mut file::Protocol, _: *mut u16, _: u64, _: u64, _: *mut file::IoToken) -> Status {
    super::unimplemented("File.OpenEx")
}
unsafe extern "efiapi" fn f_read_ex(_: *mut file::Protocol, _: *mut file::IoToken) -> Status {
    super::unimplemented("File.ReadEx")
}
unsafe extern "efiapi" fn f_write_ex(_: *mut file::Protocol, _: *mut file::IoToken) -> Status {
    super::unimplemented("File.WriteEx")
}
unsafe extern "efiapi" fn f_flush_ex(_: *mut file::Protocol, _: *mut file::IoToken) -> Status {
    super::unimplemented("File.FlushEx")
}

pub fn install_file_system(h: Handle, volume: usize) {
    let fs = Box::leak(Box::new(FsObj { proto: sfs::Protocol { revision: sfs::REVISION, open_volume }, volume }));
    protocols::install(h, &sfs::PROTOCOL_GUID, fs as *mut _ as *mut c_void);
}

// ---- initrd via LoadFile2 ----

unsafe extern "efiapi" fn initrd_load_file(_: *mut load_file2::Protocol, _path: *mut device_path::Protocol, boot_policy: r_efi::efi::Boolean, size: *mut usize, buf: *mut c_void) -> Status {
    super::trace("LoadFile2(initrd)");
    if bool::from(boot_policy) {
        return Status::UNSUPPORTED;
    }
    let s = st();
    let Some((volume, entry)) = s.initrd.clone() else { return Status::NOT_FOUND };
    if size.is_null() {
        return Status::INVALID_PARAMETER;
    }
    let total = entry.size as usize;
    unsafe {
        if buf.is_null() || *size < total {
            *size = total;
            return Status::BUFFER_TOO_SMALL;
        }
    }
    let dst = unsafe { core::slice::from_raw_parts_mut(buf as *mut u8, total) };
    match volume_fs(volume).read_at(&entry, 0, dst) {
        Ok(n) if n == total => {
            unsafe { *size = total };
            Status::SUCCESS
        }
        _ => Status::DEVICE_ERROR,
    }
}

/// Publishes `entry` as the Linux initrd (LINUX_EFI_INITRD_MEDIA_GUID + LoadFile2).
pub fn install_initrd(volume: usize, entry: DirEntry) {
    st().initrd = Some((volume, entry));
    let h = protocols::new_handle();
    let mut dp = devpath::vendor_media(&guids::LINUX_EFI_INITRD_MEDIA);
    dp.extend(devpath::end());
    protocols::install(h, &device_path::PROTOCOL_GUID, devpath::leak(dp) as *mut c_void);
    let lf = Box::leak(Box::new(load_file2::Protocol { load_file: initrd_load_file }));
    protocols::install(h, &load_file2::PROTOCOL_GUID, lf as *mut _ as *mut c_void);
}
