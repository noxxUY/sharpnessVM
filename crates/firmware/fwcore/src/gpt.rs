//! GUID Partition Table parsing.
use crate::block::{BlockRead, SECTOR};
use crate::crc32::crc32;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// EFI System Partition type GUID C12A7328-F81F-11D2-BA4B-00A0C93EC93B (on-disk byte order).
pub const ESP_TYPE: [u8; 16] = [0x28, 0x73, 0x2a, 0xc1, 0x1f, 0xf8, 0xd2, 0x11, 0xba, 0x4b, 0x00, 0xa0, 0xc9, 0x3e, 0xc9, 0x3b];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GptPart {
    pub index: u32,
    pub type_guid: [u8; 16],
    pub unique_guid: [u8; 16],
    pub first_lba: u64,
    pub last_lba: u64,
    pub name: String,
}

impl GptPart {
    pub fn sectors(&self) -> u64 {
        self.last_lba - self.first_lba + 1
    }
    pub fn is_esp(&self) -> bool {
        self.type_guid == ESP_TYPE
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum GptError {
    Io,
    NoSignature,
    BadHeader,
    BadEntries,
}

fn u32le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64le(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

pub fn read_partitions<D: BlockRead + ?Sized>(dev: &mut D) -> Result<Vec<GptPart>, GptError> {
    let mut h = [0u8; SECTOR];
    dev.read(1, &mut h).map_err(|_| GptError::Io)?;
    if &h[0..8] != b"EFI PART" {
        return Err(GptError::NoSignature);
    }
    let hsize = u32le(&h, 12) as usize;
    if !(92..=SECTOR).contains(&hsize) {
        return Err(GptError::BadHeader);
    }
    let crc = u32le(&h, 16);
    let mut hc = h;
    hc[16..20].fill(0);
    if crc32(&hc[..hsize]) != crc {
        return Err(GptError::BadHeader);
    }
    let lba = u64le(&h, 72);
    let count = u32le(&h, 80) as usize;
    let esize = u32le(&h, 84) as usize;
    if esize < 128 || esize % 8 != 0 || count > 4096 {
        return Err(GptError::BadHeader);
    }
    let bytes = (count * esize).div_ceil(SECTOR) * SECTOR;
    let mut ent = vec![0u8; bytes];
    dev.read(lba, &mut ent).map_err(|_| GptError::Io)?;
    if crc32(&ent[..count * esize]) != u32le(&h, 88) {
        return Err(GptError::BadEntries);
    }
    let mut out = Vec::new();
    for i in 0..count {
        let e = &ent[i * esize..(i + 1) * esize];
        if e[..16].iter().all(|&b| b == 0) {
            continue;
        }
        let (first_lba, last_lba) = (u64le(e, 32), u64le(e, 40));
        if last_lba < first_lba || last_lba == u64::MAX {
            continue;
        }
        let units: Vec<u16> = e[56..128]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&c| c != 0)
            .collect();
        out.push(GptPart {
            index: i as u32,
            type_guid: e[0..16].try_into().unwrap(),
            unique_guid: e[16..32].try_into().unwrap(),
            first_lba,
            last_lba,
            name: char::decode_utf16(units).map(|r| r.unwrap_or('?')).collect(),
        });
    }
    Ok(out)
}
