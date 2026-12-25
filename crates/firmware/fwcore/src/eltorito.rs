//! El Torito: finds the UEFI boot image of a CD/DVD.
use crate::block::{BlockRead, SECTOR};

/// Sectors of 2048 bytes.
pub const CD_SECTOR: usize = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BootImage {
    /// Index in the boot catalog (0 is the default entry), as used in device paths.
    pub entry: u32,
    /// First CD sector.
    pub start: u32,
    /// Length in 512-byte sectors.
    pub sectors: u64,
}

fn read_cd<D: BlockRead + ?Sized>(dev: &mut D, lba: u32) -> Option<[u8; CD_SECTOR]> {
    let mut b = [0u8; CD_SECTOR];
    dev.read(lba as u64 * 4, &mut b).ok()?;
    Some(b)
}

pub fn find_efi_image<D: BlockRead + ?Sized>(dev: &mut D) -> Option<BootImage> {
    let u32le = |b: &[u8], o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
    // Volume descriptors start at sector 16; the boot record normally is the second one.
    let mut catalog = None;
    for lba in 16..32 {
        let d = read_cd(dev, lba)?;
        if &d[1..6] != b"CD001" || d[0] == 255 {
            break;
        }
        if d[0] == 0 && d[7..].starts_with(b"EL TORITO SPECIFICATION") {
            catalog = Some(u32le(&d, 0x47));
            break;
        }
    }
    let cat = read_cd(dev, catalog?)?;
    if cat[0] != 1 || cat[30] != 0x55 || cat[31] != 0xAA {
        return None;
    }
    // The validation entry's platform covers the default entry; section headers (0x90, last one 0x91) cover theirs.
    let (mut platform, mut left, mut index) = (cat[1], 1u16, 0u32);
    for e in cat.chunks_exact(32).skip(1) {
        if left == 0 {
            if e[0] != 0x90 && e[0] != 0x91 {
                break;
            }
            platform = e[1];
            left = u16::from_le_bytes([e[2], e[3]]);
            continue;
        }
        if e[0] == 0x44 {
            continue; // extension of the previous entry
        }
        left -= 1;
        if e[0] == 0x88 && platform == 0xEF && e[1] & 0xF == 0 {
            let start = u32le(e, 8);
            return Some(BootImage { entry: index, start, sectors: image_sectors(dev, start, u16::from_le_bytes([e[6], e[7]])) });
        }
        index += 1;
    }
    None
}

/// The catalog's count is 16 bits and often a dummy 0 or 1: the FAT inside knows its real size.
fn image_sectors<D: BlockRead + ?Sized>(dev: &mut D, start: u32, count: u16) -> u64 {
    let fat = read_cd(dev, start).filter(|b| b[SECTOR - 2..SECTOR] == [0x55, 0xAA]).map_or(0, |b| match u16::from_le_bytes([b[19], b[20]]) {
        0 => u32::from_le_bytes([b[32], b[33], b[34], b[35]]),
        n => n as u32,
    });
    let room = dev.sectors().saturating_sub(start as u64 * 4);
    (fat as u64).max(count as u64).min(room)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::MemDisk;

    #[test]
    fn finds_the_efi_entry_after_the_bios_one() {
        let mut d = vec![0u8; 64 * CD_SECTOR];
        let at = |s: usize| s * CD_SECTOR;
        d[at(16)] = 1;
        d[at(16) + 1..at(16) + 6].copy_from_slice(b"CD001");
        d[at(17) + 1..at(17) + 6].copy_from_slice(b"CD001");
        d[at(17) + 7..at(17) + 30].copy_from_slice(b"EL TORITO SPECIFICATION");
        d[at(17) + 0x47] = 22;
        let c = at(22);
        (d[c], d[c + 30], d[c + 31]) = (1, 0x55, 0xAA);
        (d[c + 32], d[c + 38], d[c + 40]) = (0x88, 8, 30); // BIOS
        (d[c + 64], d[c + 65], d[c + 66]) = (0x91, 0xEF, 1);
        (d[c + 96], d[c + 102], d[c + 104]) = (0x88, 1, 40); // UEFI
        assert_eq!(find_efi_image(&mut MemDisk(d.clone())), Some(BootImage { entry: 1, start: 40, sectors: 1 }));
        let f = at(40);
        (d[f + 19], d[f + 510], d[f + 511]) = (60, 0x55, 0xAA);
        assert_eq!(find_efi_image(&mut MemDisk(d.clone())).unwrap().sectors, 60);
        d[c + 65] = 0;
        assert_eq!(find_efi_image(&mut MemDisk(d)), None);
        assert_eq!(find_efi_image(&mut MemDisk(vec![0; 64 * CD_SECTOR])), None);
    }
}
