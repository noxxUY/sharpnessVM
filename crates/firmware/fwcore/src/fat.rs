//! Read-only FAT32 driver (with long file names) on top of a `BlockRead` device.
use crate::block::{BlockRead, SECTOR};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FatError {
    Io,
    NotFat32,
    NotFound,
    NotADirectory,
    IsADirectory,
    Corrupt,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u32,
    pub first_cluster: u32,
}

pub struct Fat32<D: BlockRead> {
    dev: D,
    sectors_per_cluster: u32,
    fat_start: u64,
    data_start: u64,
    root_cluster: u32,
    clusters: u32,
    fat_cache: Option<(u64, [u8; SECTOR])>,
}

fn u16le(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn u32le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

const EOC: u32 = 0x0FFF_FFF8;

impl<D: BlockRead> Fat32<D> {
    pub fn open(mut dev: D) -> Result<Self, FatError> {
        let mut bs = [0u8; SECTOR];
        dev.read(0, &mut bs).map_err(|_| FatError::Io)?;
        if bs[510] != 0x55 || bs[511] != 0xAA {
            return Err(FatError::NotFat32);
        }
        let bps = u16le(&bs, 11) as u32;
        let spc = bs[13] as u32;
        let reserved = u16le(&bs, 14) as u64;
        let nfats = bs[16] as u64;
        let fat16_size = u16le(&bs, 22);
        let fat_size = u32le(&bs, 36) as u64;
        let root_cluster = u32le(&bs, 44);
        if bps != 512 || spc == 0 || !spc.is_power_of_two() || fat16_size != 0 || fat_size == 0 || root_cluster < 2 {
            return Err(FatError::NotFat32);
        }
        let total = match u16le(&bs, 19) as u64 {
            0 => u32le(&bs, 32) as u64,
            n => n,
        };
        let data_start = reserved + nfats * fat_size;
        if total <= data_start {
            return Err(FatError::Corrupt);
        }
        let clusters = ((total - data_start) / spc as u64) as u32;
        Ok(Self { dev, sectors_per_cluster: spc, fat_start: reserved, data_start, root_cluster, clusters, fat_cache: None })
    }

    pub fn cluster_bytes(&self) -> usize {
        self.sectors_per_cluster as usize * SECTOR
    }

    fn cluster_lba(&self, c: u32) -> u64 {
        self.data_start + (c as u64 - 2) * self.sectors_per_cluster as u64
    }

    fn next_cluster(&mut self, c: u32) -> Result<Option<u32>, FatError> {
        let off = c as u64 * 4;
        let sector = self.fat_start + off / SECTOR as u64;
        let need = match &self.fat_cache {
            Some((s, _)) => *s != sector,
            None => true,
        };
        if need {
            let mut b = [0u8; SECTOR];
            self.dev.read(sector, &mut b).map_err(|_| FatError::Io)?;
            self.fat_cache = Some((sector, b));
        }
        let b = &self.fat_cache.as_ref().unwrap().1;
        let v = u32le(b, (off % SECTOR as u64) as usize) & 0x0FFF_FFFF;
        if v >= EOC {
            Ok(None)
        } else if v < 2 || v >= self.clusters + 2 {
            Err(FatError::Corrupt)
        } else {
            Ok(Some(v))
        }
    }

    /// Reads a whole directory chain into a byte vector.
    fn read_chain(&mut self, first: u32) -> Result<Vec<u8>, FatError> {
        let mut out = Vec::new();
        let cb = self.cluster_bytes();
        let mut c = Some(first);
        let mut guard = 0u32;
        while let Some(cl) = c {
            guard += 1;
            if guard > self.clusters + 1 {
                return Err(FatError::Corrupt);
            }
            let at = out.len();
            out.resize(at + cb, 0);
            let lba = self.cluster_lba(cl);
            self.dev.read(lba, &mut out[at..]).map_err(|_| FatError::Io)?;
            c = self.next_cluster(cl)?;
        }
        Ok(out)
    }

    pub fn root(&self) -> DirEntry {
        DirEntry { name: String::new(), is_dir: true, size: 0, first_cluster: self.root_cluster }
    }

    pub fn read_dir(&mut self, dir: &DirEntry) -> Result<Vec<DirEntry>, FatError> {
        if !dir.is_dir {
            return Err(FatError::NotADirectory);
        }
        let first = if dir.first_cluster == 0 { self.root_cluster } else { dir.first_cluster };
        let raw = self.read_chain(first)?;
        let mut out = Vec::new();
        let mut lfn: Vec<(u8, u8, [u16; 13])> = Vec::new();
        for e in raw.chunks_exact(32) {
            if e[0] == 0 {
                break;
            }
            if e[0] == 0xE5 {
                lfn.clear();
                continue;
            }
            let attr = e[11];
            if attr == 0x0F {
                let mut u = [0u16; 13];
                for (k, &o) in [1usize, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30].iter().enumerate() {
                    u[k] = u16le(e, o);
                }
                lfn.push((e[0], e[13], u));
                continue;
            }
            if attr & 0x08 != 0 {
                lfn.clear();
                continue; // volume label
            }
            let name = if !lfn.is_empty() && lfn.iter().all(|l| l.1 == lfn_checksum(&e[0..11])) {
                let mut parts = lfn.clone();
                parts.sort_by_key(|l| l.0 & 0x1F);
                let units: Vec<u16> = parts.iter().flat_map(|l| l.2.iter().copied()).take_while(|&c| c != 0 && c != 0xFFFF).collect();
                char::decode_utf16(units).map(|r| r.unwrap_or('?')).collect()
            } else {
                short_name(&e[0..11])
            };
            lfn.clear();
            if name == "." || name == ".." {
                continue;
            }
            out.push(DirEntry {
                name,
                is_dir: attr & 0x10 != 0,
                size: u32le(e, 28),
                first_cluster: (u16le(e, 20) as u32) << 16 | u16le(e, 26) as u32,
            });
        }
        Ok(out)
    }

    /// Resolves an absolute path (separators `/` or `\`), case-insensitively.
    pub fn lookup(&mut self, path: &str) -> Result<DirEntry, FatError> {
        let mut cur = self.root();
        for part in path.split(['/', '\\']).filter(|p| !p.is_empty()) {
            let list = self.read_dir(&cur)?;
            cur = list.into_iter().find(|e| e.name.eq_ignore_ascii_case(part)).ok_or(FatError::NotFound)?;
        }
        Ok(cur)
    }

    /// Reads up to `buf.len()` bytes of `file` starting at `offset`. Returns the byte count.
    pub fn read_at(&mut self, file: &DirEntry, offset: u64, buf: &mut [u8]) -> Result<usize, FatError> {
        if file.is_dir {
            return Err(FatError::IsADirectory);
        }
        let size = file.size as u64;
        if offset >= size || buf.is_empty() {
            return Ok(0);
        }
        let total = (buf.len() as u64).min(size - offset) as usize;
        let cb = self.cluster_bytes() as u64;
        let mut cl = file.first_cluster;
        if cl < 2 {
            return Err(FatError::Corrupt);
        }
        for _ in 0..offset / cb {
            cl = self.next_cluster(cl)?.ok_or(FatError::Corrupt)?;
        }
        let mut in_off = (offset % cb) as usize;
        let mut done = 0usize;
        let mut tmp: Vec<u8> = Vec::new();
        while done < total {
            let remaining = total - done;
            if in_off == 0 && remaining as u64 >= cb {
                // Extend the run while clusters are physically contiguous.
                let mut run = 1u64;
                let mut last = cl;
                let mut next = self.next_cluster(cl)?;
                while let Some(n) = next {
                    if n == last + 1 && (run + 1) * cb <= remaining as u64 {
                        run += 1;
                        last = n;
                        next = self.next_cluster(n)?;
                    } else {
                        break;
                    }
                }
                let bytes = (run * cb) as usize;
                let lba = self.cluster_lba(cl);
                self.dev.read(lba, &mut buf[done..done + bytes]).map_err(|_| FatError::Io)?;
                done += bytes;
                if done < total {
                    cl = next.ok_or(FatError::Corrupt)?;
                }
            } else {
                tmp.resize(cb as usize, 0);
                let lba = self.cluster_lba(cl);
                self.dev.read(lba, &mut tmp).map_err(|_| FatError::Io)?;
                let n = (cb as usize - in_off).min(remaining);
                buf[done..done + n].copy_from_slice(&tmp[in_off..in_off + n]);
                done += n;
                in_off = 0;
                if done < total {
                    cl = self.next_cluster(cl)?.ok_or(FatError::Corrupt)?;
                }
            }
        }
        Ok(total)
    }

    pub fn read_file(&mut self, file: &DirEntry) -> Result<Vec<u8>, FatError> {
        let mut v = vec![0u8; file.size as usize];
        let n = self.read_at(file, 0, &mut v)?;
        v.truncate(n);
        Ok(v)
    }

    pub fn into_inner(self) -> D {
        self.dev
    }
}

fn lfn_checksum(short: &[u8]) -> u8 {
    short.iter().fold(0u8, |s, &b| s.rotate_right(1).wrapping_add(b))
}

fn short_name(n: &[u8]) -> String {
    let mut first = n[0];
    if first == 0x05 {
        first = 0xE5;
    }
    let base: String = core::iter::once(first).chain(n[1..8].iter().copied()).map(|b| b as char).collect();
    let ext: String = n[8..11].iter().map(|&b| b as char).collect();
    let (base, ext) = (base.trim_end(), ext.trim_end());
    let mut s = String::from(base);
    if !ext.is_empty() {
        s.push('.');
        s.push_str(ext);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::{MemDisk, Partition};
    use crate::gpt;
    use crate::mkdisk::build_disk;

    fn sample() -> (Vec<u8>, Vec<u8>) {
        let big: Vec<u8> = (0..3_000_000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
        let disk = build_disk(
            &[
                ("/sharpnessvm/boot.toml", b"timeout_ms = 1000\n"),
                ("/alpine/vmlinuz-virt", &big),
                ("/EFI/BOOT/BOOTX64.EFI", b"MZ"),
                ("/a-very-long-file-name-that-needs-several-lfn-entries.txt", b"long"),
            ],
            48,
        );
        (disk, big)
    }

    #[test]
    fn gpt_and_fat_roundtrip() {
        let (disk, big) = sample();
        let mut dev = MemDisk(disk);
        let parts = gpt::read_partitions(&mut dev).unwrap();
        assert_eq!(parts.len(), 1);
        assert!(parts[0].is_esp());
        assert_eq!(parts[0].name, "EFI System");
        let p = Partition { start: parts[0].first_lba, len: parts[0].sectors(), dev: &mut dev };
        let mut fat = Fat32::open(p).unwrap();
        let f = fat.lookup(r"\sharpnessvm\BOOT.TOML").unwrap();
        assert_eq!(fat.read_file(&f).unwrap(), b"timeout_ms = 1000\n");
        let k = fat.lookup("/alpine/vmlinuz-virt").unwrap();
        assert_eq!(k.size as usize, big.len());
        assert_eq!(fat.read_file(&k).unwrap(), big);
        // Unaligned partial read.
        let mut buf = vec![0u8; 5000];
        let n = fat.read_at(&k, 1000, &mut buf).unwrap();
        assert_eq!(&buf[..n], &big[1000..6000]);
        let l = fat.lookup("/a-very-long-file-name-that-needs-several-lfn-entries.txt").unwrap();
        assert_eq!(fat.read_file(&l).unwrap(), b"long");
        assert_eq!(fat.lookup("/nope"), Err(FatError::NotFound));
        let dir = fat.lookup("/EFI/BOOT").unwrap();
        assert!(dir.is_dir);
        assert_eq!(fat.read_dir(&dir).unwrap()[0].name, "BOOTX64.EFI");
    }

    #[test]
    fn rejects_garbage() {
        assert!(Fat32::open(MemDisk(vec![0u8; 4096])).is_err());
        let mut d = MemDisk(vec![0u8; 4096]);
        assert_eq!(gpt::read_partitions(&mut d), Err(gpt::GptError::NoSignature));
    }
}
