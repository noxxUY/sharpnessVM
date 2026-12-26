//! Block I/O on every volume, and the driver that puts Disk I/O on top of any Block I/O: ours and the ones other drivers
//! bring (OpenCore's disk images). Boot managers with their own file system drivers read the disk through these.
use super::{Open, devpath, protocols, st};
use alloc::boxed::Box;
use alloc::{vec, vec::Vec};
use core::ffi::c_void;
use fwcore::block::{BlockRead, SECTOR};
use r_efi::efi::{self, Boolean, Handle, Status};
use r_efi::protocols::{block_io, device_path, disk_io, driver_binding};

#[repr(C)]
struct BlockObj {
    proto: block_io::Protocol,
    volume: usize,
    media: block_io::Media,
}

#[repr(C)]
struct DiskObj {
    proto: disk_io::Protocol,
    block: *mut block_io::Protocol,
}

unsafe extern "efiapi" fn reset(_: *mut block_io::Protocol, _: Boolean) -> Status {
    Status::SUCCESS
}

enum Dir {
    Read,
    Write,
}

/// `lba` in 512-byte sectors of the volume.
fn transfer(volume: usize, lba: u64, buf: *mut u8, len: usize, dir: Dir) -> Status {
    let v = &st().volumes[volume];
    if lba.checked_add((len / SECTOR) as u64).is_none_or(|e| e > v.sectors) {
        return Status::INVALID_PARAMETER;
    }
    let mut disk = v.disk.borrow_mut();
    let r = match dir {
        Dir::Read => disk.read(v.start + lba, unsafe { core::slice::from_raw_parts_mut(buf, len) }),
        Dir::Write if disk.cdrom => return Status::WRITE_PROTECTED,
        Dir::Write => disk.write(v.start + lba, unsafe { core::slice::from_raw_parts(buf, len) }),
    };
    if r.is_ok() { Status::SUCCESS } else { Status::DEVICE_ERROR }
}

fn blocks(this: *mut block_io::Protocol, lba: u64, size: usize, buf: *mut c_void, dir: Dir) -> Status {
    let me = unsafe { &*(this as *const BlockObj) };
    if st().trace {
        let what = if matches!(dir, Dir::Read) { "ReadBlocks" } else { "WriteBlocks" };
        crate::println!("[efi] {what} volume {} lba {lba:#x} size {size:#x}", me.volume);
    }
    let bs = me.media.block_size as usize;
    if size == 0 {
        return Status::SUCCESS;
    }
    if buf.is_null() || lba > me.media.last_block {
        return Status::INVALID_PARAMETER;
    }
    if size % bs != 0 {
        return Status::BAD_BUFFER_SIZE;
    }
    transfer(me.volume, lba * (bs / SECTOR) as u64, buf as *mut u8, size, dir)
}

unsafe extern "efiapi" fn read_blocks(this: *mut block_io::Protocol, _media: u32, lba: u64, size: usize, buf: *mut c_void) -> Status {
    blocks(this, lba, size, buf, Dir::Read)
}

unsafe extern "efiapi" fn write_blocks(this: *mut block_io::Protocol, _media: u32, lba: u64, size: usize, buf: *mut c_void) -> Status {
    blocks(this, lba, size, buf, Dir::Write)
}

unsafe extern "efiapi" fn flush_blocks(this: *mut block_io::Protocol) -> Status {
    let v = &st().volumes[unsafe { &*(this as *const BlockObj) }.volume];
    let r = v.disk.borrow_mut().flush();
    if r.is_ok() { Status::SUCCESS } else { Status::DEVICE_ERROR }
}

/// Byte-granular access: a range that does not begin and end with a block goes through a bounce buffer.
fn bytes(this: *mut disk_io::Protocol, offset: u64, size: usize, buf: *mut c_void, dir: Dir) -> Status {
    let block = unsafe { (*(this as *const DiskObj)).block };
    let (io, media) = unsafe { (&*block, &*(*block).media) };
    if size == 0 {
        return Status::SUCCESS;
    }
    if buf.is_null() {
        return Status::INVALID_PARAMETER;
    }
    let bs = media.block_size as usize;
    let (lba, skip) = (offset / bs as u64, (offset % bs as u64) as usize);
    let whole = skip == 0 && size % bs == 0;
    let mut tmp = if whole { vec![] } else { vec![0u8; (skip + size).next_multiple_of(bs)] };
    let (data, len) = if whole { (buf, size) } else { (tmp.as_mut_ptr() as *mut c_void, tmp.len()) };
    if !whole || matches!(dir, Dir::Read) {
        let r = unsafe { (io.read_blocks)(block, media.media_id, lba, len, data) };
        if r != Status::SUCCESS {
            return r;
        }
    }
    match dir {
        Dir::Read => {
            if !whole {
                unsafe { core::ptr::copy_nonoverlapping(tmp.as_ptr().add(skip), buf as *mut u8, size) };
            }
            Status::SUCCESS
        }
        Dir::Write => {
            if !whole {
                unsafe { core::ptr::copy_nonoverlapping(buf as *const u8, tmp.as_mut_ptr().add(skip), size) };
            }
            unsafe { (io.write_blocks)(block, media.media_id, lba, len, data) }
        }
    }
}

unsafe extern "efiapi" fn read_disk(this: *mut disk_io::Protocol, _media: u32, offset: u64, size: usize, buf: *mut c_void) -> Status {
    bytes(this, offset, size, buf, Dir::Read)
}

unsafe extern "efiapi" fn write_disk(this: *mut disk_io::Protocol, _media: u32, offset: u64, size: usize, buf: *mut c_void) -> Status {
    bytes(this, offset, size, buf, Dir::Write)
}

static mut DRIVER: driver_binding::Protocol = driver_binding::Protocol {
    supported: disk_supported,
    start: disk_start,
    stop: disk_stop,
    version: 0x0A,
    image_handle: core::ptr::null_mut(),
    driver_binding_handle: core::ptr::null_mut(),
};

unsafe fn claim(this: *mut driver_binding::Protocol, h: Handle) -> Result<*mut block_io::Protocol, Status> {
    let (mut guid, mut block) = (block_io::PROTOCOL_GUID, core::ptr::null_mut());
    let agent = unsafe { (*this).driver_binding_handle };
    match unsafe { protocols::open_protocol(h, &mut guid, &mut block, agent, h, efi::OPEN_PROTOCOL_BY_DRIVER) } {
        Status::SUCCESS => Ok(block as *mut block_io::Protocol),
        e => Err(e),
    }
}

unsafe fn let_go(this: *mut driver_binding::Protocol, h: Handle) {
    let mut guid = block_io::PROTOCOL_GUID;
    unsafe { protocols::close_protocol(h, &mut guid, (*this).driver_binding_handle, h) };
}

unsafe extern "efiapi" fn disk_supported(this: *mut driver_binding::Protocol, h: Handle, _: *mut device_path::Protocol) -> Status {
    match unsafe { claim(this, h) } {
        Ok(_) => {
            unsafe { let_go(this, h) };
            Status::SUCCESS
        }
        Err(e) => e,
    }
}

unsafe extern "efiapi" fn disk_start(this: *mut driver_binding::Protocol, h: Handle, _: *mut device_path::Protocol) -> Status {
    let block = match unsafe { claim(this, h) } {
        Ok(b) => b,
        Err(e) => return e,
    };
    let disk = Box::into_raw(Box::new(DiskObj { proto: disk_io::Protocol { revision: disk_io::REVISION, read_disk, write_disk }, block }));
    let (mut h2, mut guid) = (h, disk_io::PROTOCOL_GUID);
    let s = unsafe { protocols::install_protocol_interface(&mut h2, &mut guid, 0, disk as *mut c_void) };
    if s != Status::SUCCESS {
        unsafe { let_go(this, h) };
        drop(unsafe { Box::from_raw(disk) });
    }
    s
}

unsafe extern "efiapi" fn disk_stop(this: *mut driver_binding::Protocol, h: Handle, _: usize, _: *mut Handle) -> Status {
    let mut guid = disk_io::PROTOCOL_GUID;
    let Some(disk) = protocols::find(h, &guid) else { return Status::DEVICE_ERROR };
    let s = unsafe { protocols::uninstall_protocol_interface(h, &mut guid, disk) };
    if s == Status::SUCCESS {
        drop(unsafe { Box::from_raw(disk as *mut DiskObj) });
        unsafe { let_go(this, h) };
    }
    s
}

/// Handles for the PCI bus and the disk controllers, with nothing but their device paths. OpenCore walks a path one
/// device at a time to repair the ones macOS writes for its installer.
fn install_buses() {
    let mut done: Vec<Vec<u8>> = Vec::new();
    for v in &st().volumes {
        let mut at = 0;
        // ACPI and hardware nodes: what comes before the disk.
        while let Some(&[1 | 2, _, low, high]) = v.path.get(at..at + 4) {
            at += u16::from_le_bytes([low, high]).max(4) as usize;
            let Some(bus) = v.path.get(..at) else { break };
            // A virtio disk is the controller itself, and has its handle already.
            if !done.iter().any(|d| d == bus) && !st().volumes.iter().any(|v| v.path == bus) {
                done.push(bus.to_vec());
                protocols::install(protocols::new_handle(), &device_path::PROTOCOL_GUID, devpath::leak([bus, &devpath::end()].concat()) as *mut c_void);
            }
        }
    }
}

/// Creates one handle per volume: device path, Block I/O, Disk I/O and, on FAT volumes, Simple File System.
pub fn install_volumes() {
    let driver = protocols::new_handle();
    let binding = &raw mut DRIVER;
    unsafe { ((*binding).image_handle, (*binding).driver_binding_handle) = (driver, driver) };
    protocols::install(driver, &driver_binding::PROTOCOL_GUID, binding as *mut c_void);
    install_buses();
    for i in 0..st().volumes.len() {
        let v = &st().volumes[i];
        let (cdrom, block_size) = (v.disk.borrow().cdrom, v.disk.borrow().block_size());
        let media = block_io::Media {
            media_id: 1,
            removable_media: cdrom,
            media_present: true,
            logical_partition: v.is_partition,
            read_only: cdrom,
            write_caching: false,
            block_size,
            io_align: 2,
            last_block: (v.sectors / (block_size as u64 / 512)).saturating_sub(1),
            lowest_aligned_lba: 0,
            logical_blocks_per_physical_block: 1,
            optimal_transfer_length_granularity: 0,
        };
        let path = devpath::leak([v.path.clone(), devpath::end()].concat());
        let (has_fs, is_partition) = (v.fs.is_some(), v.is_partition);
        let h: Handle = protocols::new_handle();
        st().volume_handles.push(h);
        let b = Box::leak(Box::new(BlockObj {
            proto: block_io::Protocol { revision: 0x0002_0001, media: core::ptr::null(), reset, read_blocks, write_blocks, flush_blocks },
            volume: i,
            media,
        }));
        b.proto.media = &b.media;
        protocols::install(h, &device_path::PROTOCOL_GUID, path as *mut c_void);
        protocols::install(h, &block_io::PROTOCOL_GUID, b as *mut _ as *mut c_void);
        let s = unsafe { disk_start(binding, h, core::ptr::null_mut()) };
        assert!(s == Status::SUCCESS, "no Disk I/O on volume {i}");
        if !is_partition {
            // The partitions already have their handles: keep partition drivers from adding them again.
            if let Some(p) = protocols::record(h, &disk_io::PROTOCOL_GUID) {
                p.opens.push(Open { agent: driver, controller: h, attributes: efi::OPEN_PROTOCOL_BY_DRIVER });
            }
        }
        if has_fs {
            super::files::install_file_system(h, i);
        }
    }
}
