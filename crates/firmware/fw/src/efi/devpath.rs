//! Device path construction and comparison.
use alloc::vec::Vec;
use r_efi::efi::Guid;

pub fn node(ty: u8, sub: u8, data: &[u8]) -> Vec<u8> {
    let len = (4 + data.len()) as u16;
    let mut v = alloc::vec![ty, sub];
    v.extend_from_slice(&len.to_le_bytes());
    v.extend_from_slice(data);
    v
}

pub fn end() -> Vec<u8> {
    node(0x7F, 0xFF, &[])
}

/// ACPI `PciRoot(0)`.
pub fn pci_root() -> Vec<u8> {
    let mut d = 0x0A03_41D0u32.to_le_bytes().to_vec(); // PNP0A03
    d.extend_from_slice(&0u32.to_le_bytes());
    node(2, 1, &d)
}

pub fn pci(dev: u8, func: u8) -> Vec<u8> {
    node(1, 1, &[func, dev])
}

pub fn hard_drive(part_number: u32, start: u64, size: u64, sig: [u8; 16]) -> Vec<u8> {
    let mut d = Vec::new();
    d.extend_from_slice(&part_number.to_le_bytes());
    d.extend_from_slice(&start.to_le_bytes());
    d.extend_from_slice(&size.to_le_bytes());
    d.extend_from_slice(&sig);
    d.push(2); // GPT
    d.push(2); // GUID signature
    node(4, 1, &d)
}

pub fn sata(port: u16) -> Vec<u8> {
    let mut d = port.to_le_bytes().to_vec();
    d.extend_from_slice(&0xFFFFu16.to_le_bytes()); // no port multiplier
    d.extend_from_slice(&0u16.to_le_bytes());
    node(3, 18, &d)
}

/// `start` and `size` in CD sectors.
pub fn cdrom(boot_entry: u32, start: u64, size: u64) -> Vec<u8> {
    let mut d = boot_entry.to_le_bytes().to_vec();
    d.extend_from_slice(&start.to_le_bytes());
    d.extend_from_slice(&size.to_le_bytes());
    node(4, 2, &d)
}

pub fn file_path(path: &str) -> Vec<u8> {
    let mut d = Vec::new();
    for u in super::string_to_ucs2(path) {
        d.extend_from_slice(&u.to_le_bytes());
    }
    node(4, 4, &d)
}

pub fn vendor_media(guid: &Guid) -> Vec<u8> {
    node(4, 3, guid.as_bytes())
}

/// Leaks a device path (the firmware never frees them) and returns a stable pointer.
pub fn leak(mut v: Vec<u8>) -> *mut r_efi::protocols::device_path::Protocol {
    v.shrink_to_fit();
    alloc::boxed::Box::leak(v.into_boxed_slice()).as_mut_ptr() as *mut _
}

/// Total size in bytes of the path starting at `p`, including the end node.
pub unsafe fn size(p: *const u8) -> usize {
    let mut o = 0;
    loop {
        let ty = unsafe { *p.add(o) };
        let sub = unsafe { *p.add(o + 1) };
        let len = u16::from_le_bytes(unsafe { [*p.add(o + 2), *p.add(o + 3)] }) as usize;
        o += len.max(4);
        if ty == 0x7F && sub == 0xFF {
            return o;
        }
    }
}

/// If the path at `prefix` (without its end node) is a prefix of `full`, returns its byte length.
pub unsafe fn prefix_len(prefix: *const u8, full: *const u8) -> Option<usize> {
    let total = unsafe { size(prefix) } - 4;
    if total > unsafe { size(full) } - 4 {
        return None;
    }
    let a = unsafe { core::slice::from_raw_parts(prefix, total) };
    let b = unsafe { core::slice::from_raw_parts(full, total) };
    (a == b).then_some(total)
}

/// Extracts the last FilePath media node as a string (the file name part of a boot path).
pub unsafe fn file_path_string(p: *const u8) -> alloc::string::String {
    let mut o = 0;
    let mut out = alloc::string::String::new();
    loop {
        let ty = unsafe { *p.add(o) };
        let sub = unsafe { *p.add(o + 1) };
        let len = u16::from_le_bytes(unsafe { [*p.add(o + 2), *p.add(o + 3)] }) as usize;
        if ty == 0x7F {
            return out;
        }
        if ty == 4 && sub == 4 {
            // A path may be split over several nodes.
            if !out.is_empty() && !out.ends_with('\\') {
                out.push('\\');
            }
            out.push_str(&super::ucs2_to_string(unsafe { p.add(o + 4) } as *const u16));
        }
        o += len.max(4);
    }
}
