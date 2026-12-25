//! Block I/O and Disk I/O protocols, one pair per volume. Boot managers with their own file system drivers (Windows)
//! read the disk through these.
use super::{devpath, protocols, st};
use alloc::boxed::Box;
use alloc::vec;
use core::ffi::c_void;
use fwcore::block::{BlockRead, SECTOR};
use r_efi::efi::{Boolean, Handle, Status};
use r_efi::protocols::{block_io, device_path, disk_io};

#[repr(C)]
struct BlockObj {
    proto: block_io::Protocol,
    volume: usize,
    media: block_io::Media,
}

#[repr(C)]
struct DiskObj {
    proto: disk_io::Protocol,
    volume: usize,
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

/// Byte-granular access: whole sectors go through a bounce buffer when the range is not aligned.
fn bytes(this: *mut disk_io::Protocol, offset: u64, size: usize, buf: *mut c_void, dir: Dir) -> Status {
    let me = unsafe { &*(this as *const DiskObj) };
    if size == 0 {
        return Status::SUCCESS;
    }
    if buf.is_null() {
        return Status::INVALID_PARAMETER;
    }
    let s = SECTOR as u64;
    let (lba, skip) = (offset / s, (offset % s) as usize);
    if skip == 0 && size % SECTOR == 0 {
        return transfer(me.volume, lba, buf as *mut u8, size, dir);
    }
    let mut tmp = vec![0u8; (skip + size).next_multiple_of(SECTOR)];
    let r = transfer(me.volume, lba, tmp.as_mut_ptr(), tmp.len(), Dir::Read);
    if r != Status::SUCCESS {
        return r;
    }
    match dir {
        Dir::Read => {
            unsafe { core::ptr::copy_nonoverlapping(tmp.as_ptr().add(skip), buf as *mut u8, size) };
            Status::SUCCESS
        }
        Dir::Write => {
            unsafe { core::ptr::copy_nonoverlapping(buf as *const u8, tmp.as_mut_ptr().add(skip), size) };
            transfer(me.volume, lba, tmp.as_mut_ptr(), tmp.len(), Dir::Write)
        }
    }
}

unsafe extern "efiapi" fn read_disk(this: *mut disk_io::Protocol, _media: u32, offset: u64, size: usize, buf: *mut c_void) -> Status {
    bytes(this, offset, size, buf, Dir::Read)
}

unsafe extern "efiapi" fn write_disk(this: *mut disk_io::Protocol, _media: u32, offset: u64, size: usize, buf: *mut c_void) -> Status {
    bytes(this, offset, size, buf, Dir::Write)
}

/// Creates one handle per volume: device path, Block I/O, Disk I/O and, on FAT volumes, Simple File System.
pub fn install_volumes() {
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
        let has_fs = v.fs.is_some();
        let h: Handle = protocols::new_handle();
        st().volume_handles.push(h);
        let b = Box::leak(Box::new(BlockObj {
            proto: block_io::Protocol { revision: 0x0002_0001, media: core::ptr::null(), reset, read_blocks, write_blocks, flush_blocks },
            volume: i,
            media,
        }));
        b.proto.media = &b.media;
        let d = Box::leak(Box::new(DiskObj { proto: disk_io::Protocol { revision: disk_io::REVISION, read_disk, write_disk }, volume: i }));
        protocols::install(h, &device_path::PROTOCOL_GUID, path as *mut c_void);
        protocols::install(h, &block_io::PROTOCOL_GUID, b as *mut _ as *mut c_void);
        protocols::install(h, &disk_io::PROTOCOL_GUID, d as *mut _ as *mut c_void);
        if has_fs {
            super::files::install_file_system(h, i);
        }
    }
}
