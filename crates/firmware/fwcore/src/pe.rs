//! PE32+ (x86-64) image parsing and loading with base relocations.
use alloc::vec::Vec;

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum PeError {
    Truncated,
    BadSignature,
    NotPe32Plus,
    WrongMachine,
    BadSection,
    BadRelocation,
    BufferTooSmall,
}

#[derive(Debug, Clone, Copy)]
pub struct PeInfo {
    pub image_base: u64,
    pub size_of_image: u32,
    pub size_of_headers: u32,
    pub entry_rva: u32,
    pub subsystem: u16,
    pub section_alignment: u32,
    sections_off: usize,
    nsections: usize,
    reloc_rva: u32,
    reloc_size: u32,
}

fn u16at(b: &[u8], o: usize) -> Result<u16, PeError> {
    b.get(o..o + 2).map(|x| u16::from_le_bytes(x.try_into().unwrap())).ok_or(PeError::Truncated)
}
fn u32at(b: &[u8], o: usize) -> Result<u32, PeError> {
    b.get(o..o + 4).map(|x| u32::from_le_bytes(x.try_into().unwrap())).ok_or(PeError::Truncated)
}
fn u64at(b: &[u8], o: usize) -> Result<u64, PeError> {
    b.get(o..o + 8).map(|x| u64::from_le_bytes(x.try_into().unwrap())).ok_or(PeError::Truncated)
}

pub fn parse(img: &[u8]) -> Result<PeInfo, PeError> {
    if img.get(0..2) != Some(b"MZ") {
        return Err(PeError::BadSignature);
    }
    let pe = u32at(img, 0x3C)? as usize;
    if img.get(pe..pe + 4) != Some(b"PE\0\0") {
        return Err(PeError::BadSignature);
    }
    let coff = pe + 4;
    if u16at(img, coff)? != 0x8664 {
        return Err(PeError::WrongMachine);
    }
    let nsections = u16at(img, coff + 2)? as usize;
    let opt_size = u16at(img, coff + 16)? as usize;
    let opt = coff + 20;
    if u16at(img, opt)? != 0x20B {
        return Err(PeError::NotPe32Plus);
    }
    let ndirs = u32at(img, opt + 108)? as usize;
    let (reloc_rva, reloc_size) = if ndirs > 5 && opt_size >= 112 + 6 * 8 {
        (u32at(img, opt + 112 + 5 * 8)?, u32at(img, opt + 112 + 5 * 8 + 4)?)
    } else {
        (0, 0)
    };
    Ok(PeInfo {
        image_base: u64at(img, opt + 24)?,
        size_of_image: u32at(img, opt + 56)?,
        size_of_headers: u32at(img, opt + 60)?,
        entry_rva: u32at(img, opt + 16)?,
        subsystem: u16at(img, opt + 68)?,
        section_alignment: u32at(img, opt + 32)?,
        sections_off: opt + opt_size,
        nsections,
        reloc_rva,
        reloc_size,
    })
}

/// Where the checksum and, if there is one, the certificate directory entry are: signing changes both.
pub fn signing_fields(img: &[u8]) -> Option<(usize, Option<usize>)> {
    parse(img).ok()?;
    let opt = u32at(img, 0x3C).ok()? as usize + 24;
    let has_entry = u32at(img, opt + 108).ok()? > 4 && u16at(img, opt - 4).ok()? as usize >= 112 + 5 * 8;
    Some((opt + 64, has_entry.then_some(opt + 112 + 4 * 8)))
}

/// Loads an image from a slice (see [`load_with`]).
pub fn load(img: &[u8], info: &PeInfo, dest: &mut [u8], load_base: u64) -> Result<(), PeError> {
    load_with(
        |off, buf| {
            buf.copy_from_slice(img.get(off..off + buf.len()).ok_or(PeError::Truncated)?);
            Ok(())
        },
        img,
        info,
        dest,
        load_base,
    )
}

/// Copies headers and sections into `dest` (`dest.len() >= size_of_image`, zero-filled by this
/// function) and applies relocations for an image that will run at `load_base`.
/// `read(offset, buf)` reads file bytes; `head` must hold at least the headers (first
/// `size_of_headers` bytes of the file, used to read the section table).
pub fn load_with<R>(mut read: R, head: &[u8], info: &PeInfo, dest: &mut [u8], load_base: u64) -> Result<(), PeError>
where
    R: FnMut(usize, &mut [u8]) -> Result<(), PeError>,
{
    let img = head;
    let total = info.size_of_image as usize;
    if dest.len() < total {
        return Err(PeError::BufferTooSmall);
    }
    let hdr = (info.size_of_headers as usize).min(total);

    let mut ordered = true;
    let mut previous_end = hdr;
    for i in 0..info.nsections {
        if let Some((va, end, _)) = section_range(img, info, i, total)? {
            if va < previous_end {
                ordered = false;
            }
            previous_end = end;
        }
    }

    if !ordered {
        dest[..total].fill(0);
    }
    read(0, &mut dest[..hdr])?;
    if ordered {
        let mut cursor = hdr;
        for i in 0..info.nsections {
            if let Some((va, end, _)) = section_range(img, info, i, total)? {
                dest[cursor..va].fill(0);
                cursor = end;
            }
        }
        dest[cursor..total].fill(0);
    }
    for i in 0..info.nsections {
        let Some((va, end, raw_ptr)) = section_range(img, info, i, total)? else { continue };
        let d = &mut dest[va..end];
        read(raw_ptr, d)?;
    }
    let delta = load_base.wrapping_sub(info.image_base);
    if delta != 0 && info.reloc_size != 0 {
        let start = info.reloc_rva as usize;
        let end = start + info.reloc_size as usize;
        let mut o = start;
        while o + 8 <= end {
            let page = u32at(dest, o)? as usize;
            let bsize = u32at(dest, o + 4)? as usize;
            if bsize < 8 || o + bsize > end {
                return Err(PeError::BadRelocation);
            }
            for e in 0..(bsize - 8) / 2 {
                let ent = u16at(dest, o + 8 + e * 2)?;
                let at = page + (ent & 0xFFF) as usize;
                match ent >> 12 {
                    0 => {}
                    10 => {
                        let v = u64at(dest, at)?.wrapping_add(delta);
                        dest.get_mut(at..at + 8).ok_or(PeError::BadRelocation)?.copy_from_slice(&v.to_le_bytes());
                    }
                    3 => {
                        let v = u32at(dest, at)?.wrapping_add(delta as u32);
                        dest.get_mut(at..at + 4).ok_or(PeError::BadRelocation)?.copy_from_slice(&v.to_le_bytes());
                    }
                    _ => return Err(PeError::BadRelocation),
                }
            }
            o += bsize;
        }
    }
    Ok(())
}

/// The 64-bit pointers of a loaded image that depend on where it is: `(offset, value)`.
pub fn pointers(image: &[u8], info: &PeInfo) -> Result<Vec<(u64, u64)>, PeError> {
    let mut found = Vec::new();
    let mut o = info.reloc_rva as usize;
    let end = o + info.reloc_size as usize;
    while o + 8 <= end {
        let (page, size) = (u32at(image, o)? as usize, u32at(image, o + 4)? as usize);
        if size < 8 || o + size > end {
            return Err(PeError::BadRelocation);
        }
        for e in (o + 8..o + size - 1).step_by(2) {
            let entry = u16at(image, e)?;
            if entry >> 12 == 10 {
                let at = page + (entry & 0xFFF) as usize;
                found.push((at as u64, u64at(image, at)?));
            }
        }
        o += size;
    }
    Ok(found)
}

fn section_range(img: &[u8], info: &PeInfo, i: usize, total: usize) -> Result<Option<(usize, usize, usize)>, PeError> {
    let s = info.sections_off + i * 40;
    let vsize = u32at(img, s + 8)? as usize;
    let va = u32at(img, s + 12)? as usize;
    let raw_size = u32at(img, s + 16)? as usize;
    let raw_ptr = u32at(img, s + 20)? as usize;
    let n = raw_size.min(if vsize == 0 { raw_size } else { vsize });
    if n == 0 {
        return Ok(None);
    }
    let end = va.checked_add(n).filter(|&end| end <= total).ok_or(PeError::BadSection)?;
    Ok(Some((va, end, raw_ptr)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn put(b: &mut [u8], o: usize, v: &[u8]) {
        b[o..o + v.len()].copy_from_slice(v);
    }

    /// One section at RVA 0x1000 holding a pointer to ImageBase+0x1008 plus a .reloc block.
    fn sample() -> Vec<u8> {
        let mut f = vec![0u8; 0x400];
        put(&mut f, 0, b"MZ");
        put(&mut f, 0x3C, &0x40u32.to_le_bytes());
        put(&mut f, 0x40, b"PE\0\0");
        put(&mut f, 0x44, &0x8664u16.to_le_bytes());
        put(&mut f, 0x46, &1u16.to_le_bytes()); // sections
        put(&mut f, 0x54, &240u16.to_le_bytes()); // optional header size
        let opt = 0x58;
        put(&mut f, opt, &0x20Bu16.to_le_bytes());
        put(&mut f, opt + 16, &0x1000u32.to_le_bytes()); // entry
        put(&mut f, opt + 24, &0x1000_0000u64.to_le_bytes()); // image base
        put(&mut f, opt + 32, &0x1000u32.to_le_bytes());
        put(&mut f, opt + 56, &0x3000u32.to_le_bytes()); // size of image
        put(&mut f, opt + 60, &0x200u32.to_le_bytes()); // size of headers
        put(&mut f, opt + 68, &10u16.to_le_bytes()); // EFI application
        put(&mut f, opt + 108, &16u32.to_le_bytes());
        put(&mut f, opt + 112 + 5 * 8, &0x2000u32.to_le_bytes());
        put(&mut f, opt + 112 + 5 * 8 + 4, &12u32.to_le_bytes());
        let sec = opt + 240;
        put(&mut f, sec, b".text\0\0\0");
        put(&mut f, sec + 8, &0x1000u32.to_le_bytes()); // vsize
        put(&mut f, sec + 12, &0x1000u32.to_le_bytes()); // va
        put(&mut f, sec + 16, &0x100u32.to_le_bytes()); // raw size
        put(&mut f, sec + 20, &0x200u32.to_le_bytes()); // raw ptr
        // Section content: u64 pointer at +8 -> 0x10001008 (absolute).
        put(&mut f, 0x200 + 8, &0x1000_1008u64.to_le_bytes());
        // Second section (.reloc) at RVA 0x2000.
        f.extend(vec![0u8; 0x100]);
        put(&mut f, 0x46, &2u16.to_le_bytes());
        let sec2 = sec + 40;
        put(&mut f, sec2, b".reloc\0\0");
        put(&mut f, sec2 + 8, &0x100u32.to_le_bytes());
        put(&mut f, sec2 + 12, &0x2000u32.to_le_bytes());
        put(&mut f, sec2 + 16, &0x100u32.to_le_bytes());
        put(&mut f, sec2 + 20, &0x400u32.to_le_bytes());
        // Block: page 0x1000, size 12, one DIR64 at offset 8, one padding entry.
        put(&mut f, 0x400, &0x1000u32.to_le_bytes());
        put(&mut f, 0x404, &12u32.to_le_bytes());
        put(&mut f, 0x408, &((10u16 << 12) | 8).to_le_bytes());
        f
    }

    #[test]
    fn parse_and_relocate() {
        let img = sample();
        let info = parse(&img).unwrap();
        assert_eq!(info.entry_rva, 0x1000);
        assert_eq!(info.subsystem, 10);
        let mut mem = vec![0xAAu8; 0x3000];
        load(&img, &info, &mut mem, 0x4000_0000).unwrap();
        let v = u64::from_le_bytes(mem[0x1008..0x1010].try_into().unwrap());
        assert_eq!(v, 0x4000_1008);
        assert_eq!(pointers(&mem, &info).unwrap(), [(0x1008, 0x4000_1008)]);
        assert_eq!(&mem[..2], b"MZ");
        assert_eq!(mem[0x1100], 0, "bss tail must be zeroed");
        // Loading at the preferred base leaves the pointer untouched.
        load(&img, &info, &mut mem, 0x1000_0000).unwrap();
        assert_eq!(u64::from_le_bytes(mem[0x1008..0x1010].try_into().unwrap()), 0x1000_1008);
    }

    #[test]
    fn rejects_bad_images() {
        assert_eq!(parse(b"ZM").unwrap_err(), PeError::BadSignature);
        let mut img = sample();
        img[0x44] = 0x4c; // i386
        assert_eq!(parse(&img).unwrap_err(), PeError::WrongMachine);
        let img = sample();
        let info = parse(&img).unwrap();
        assert_eq!(load(&img, &info, &mut vec![0u8; 16], 0).unwrap_err(), PeError::BufferTooSmall);
    }

    fn old_load_result(img: &[u8], info: &PeInfo) -> Vec<u8> {
        let total = info.size_of_image as usize;
        let mut dest = vec![0u8; total];
        let hdr = (info.size_of_headers as usize).min(total);
        dest[..hdr].copy_from_slice(&img[..hdr]);
        for i in 0..info.nsections {
            let s = info.sections_off + i * 40;
            let vsize = u32at(img, s + 8).unwrap() as usize;
            let va = u32at(img, s + 12).unwrap() as usize;
            let raw_size = u32at(img, s + 16).unwrap() as usize;
            let raw_ptr = u32at(img, s + 20).unwrap() as usize;
            let n = raw_size.min(if vsize == 0 { raw_size } else { vsize });
            if n != 0 {
                dest[va..va + n].copy_from_slice(&img[raw_ptr..raw_ptr + n]);
            }
        }
        dest
    }

    #[test]
    fn optimized_zeroing_matches_full_clear_for_all_section_orders() {
        for second_va in [0x2000u32, 0x1080, 0x800] {
            let mut img = sample();
            let info = parse(&img).unwrap();
            put(&mut img, info.sections_off + 40 + 12, &second_va.to_le_bytes());
            let info = parse(&img).unwrap();
            let expected = old_load_result(&img, &info);
            let mut dest = vec![0xAA; info.size_of_image as usize];
            load(&img, &info, &mut dest, info.image_base).unwrap();
            assert_eq!(dest, expected, "second section VA {second_va:#x}");
        }
    }
}
