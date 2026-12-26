//! Read-only FAT12/16/32 driver (with long file names) on top of a `BlockRead` device.
use crate::block::{BlockRead, SECTOR};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// Largest directory the FAT specification allows.
const MAX_DIRECTORY: usize = 2 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FatError {
    TooBig,
    Io,
    NotFat,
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

pub struct Fat<D: BlockRead> {
    dev: D,
    sectors_per_cluster: u32,
    fat_start: u64,
    data_start: u64,
    /// FAT entry size: 12, 16 or 32 bits.
    bits: u32,
    /// First cluster of the FAT32 root directory; 0 on FAT12/16, whose root has a fixed place.
    root_cluster: u32,
    root_start: u64,
    root_sectors: u64,
    clusters: u32,
    fat_window: Vec<u8>,
    fat_window_start: u64,
}

fn u16le(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn u32le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

impl<D: BlockRead> Fat<D> {
    pub fn open(mut dev: D) -> Result<Self, FatError> {
        let mut bs = [0u8; SECTOR];
        dev.read(0, &mut bs).map_err(|_| FatError::Io)?;
        if bs[510] != 0x55 || bs[511] != 0xAA {
            return Err(FatError::NotFat);
        }
        let bps = u16le(&bs, 11) as u32;
        let spc = bs[13] as u32;
        let reserved = u16le(&bs, 14) as u64;
        let nfats = bs[16] as u64;
        let is_32 = u16le(&bs, 22) == 0;
        let fat_size = if is_32 { u32le(&bs, 36) } else { u16le(&bs, 22) as u32 } as u64;
        let root_cluster = if is_32 { u32le(&bs, 44) } else { 0 };
        let root_sectors = (u16le(&bs, 17) as u64 * 32).div_ceil(SECTOR as u64);
        let bad_root = if is_32 { root_cluster < 2 } else { root_sectors == 0 };
        if bps != 512 || spc == 0 || !spc.is_power_of_two() || reserved == 0 || nfats == 0 || fat_size == 0 || bad_root {
            return Err(FatError::NotFat);
        }
        let total = match u16le(&bs, 19) as u64 {
            0 => u32le(&bs, 32) as u64,
            n => n,
        };
        let root_start = reserved + nfats * fat_size;
        let data_start = root_start + root_sectors;
        if total <= data_start {
            return Err(FatError::Corrupt);
        }
        let clusters = ((total - data_start) / spc as u64) as u32;
        let bits = match clusters {
            _ if is_32 => 32,
            0..4085 => 12,
            _ => 16,
        };
        Ok(Self {
            dev,
            sectors_per_cluster: spc,
            fat_start: reserved,
            data_start,
            bits,
            root_cluster,
            root_start,
            root_sectors,
            clusters,
            fat_window: Vec::new(),
            fat_window_start: 0,
        })
    }

    pub fn cluster_bytes(&self) -> usize {
        self.sectors_per_cluster as usize * SECTOR
    }

    fn cluster_lba(&self, c: u32) -> u64 {
        self.data_start + (c as u64 - 2) * self.sectors_per_cluster as u64
    }

    fn fat_byte(&mut self, off: u64) -> Result<u8, FatError> {
        let sector = self.fat_start + off / SECTOR as u64;
        let cached_sectors = (self.fat_window.len() / SECTOR) as u64;
        let cached = !self.fat_window.is_empty()
            && sector >= self.fat_window_start
            && sector - self.fat_window_start < cached_sectors;
        if !cached {
            self.fat_window.clear();
            self.fat_window_start = 0;
            let relative = sector.checked_sub(self.fat_start).ok_or(FatError::Corrupt)?;
            let start = self.fat_start + relative / 64 * 64;
            let end = self.data_start.min(self.dev.sectors());
            let nsectors = end.saturating_sub(start).min(64);
            if sector < end && nsectors > sector - start {
                self.fat_window.resize(nsectors as usize * SECTOR, 0);
                if self.dev.read(start, &mut self.fat_window).is_ok() {
                    self.fat_window_start = start;
                } else {
                    self.fat_window.clear();
                }
            }
        }
        if self.fat_window.is_empty() {
            let mut b = [0u8; SECTOR];
            self.dev.read(sector, &mut b).map_err(|_| FatError::Io)?;
            self.fat_window.extend_from_slice(&b);
            self.fat_window_start = sector;
        }
        let index = (sector - self.fat_window_start) as usize * SECTOR + (off % SECTOR as u64) as usize;
        Ok(self.fat_window[index])
    }

    fn next_cluster(&mut self, c: u32) -> Result<Option<u32>, FatError> {
        // FAT12 entries may straddle a sector, so entries are read byte by byte.
        let off = c as u64 * self.bits as u64 / 8;
        let mut v = 0;
        for i in 0..(self.bits as u64).div_ceil(8) {
            v |= (self.fat_byte(off + i)? as u32) << (8 * i);
        }
        let v = match self.bits {
            12 => v >> (4 * (c & 1)) & 0xFFF,
            16 => v,
            _ => v & 0x0FFF_FFFF,
        };
        let end = (1u32 << self.bits.min(28)) - 8;
        if v >= end {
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
            // A directory has at most 2 MiB by the FAT specification. A loop would use up the heap well before it
            // has gone over every cluster.
            if cl < 2 || guard > self.clusters + 1 || out.len() >= MAX_DIRECTORY {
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
        let raw = match dir.first_cluster {
            0 if self.root_cluster == 0 => {
                let mut b = vec![0u8; self.root_sectors as usize * SECTOR];
                self.dev.read(self.root_start, &mut b).map_err(|_| FatError::Io)?;
                b
            }
            0 => self.read_chain(self.root_cluster)?,
            c => self.read_chain(c)?,
        };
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

    /// Reads a whole file of at most `max` bytes: the size comes from the disk, which may be damaged, and memory is short.
    pub fn read_file(&mut self, file: &DirEntry, max: usize) -> Result<Vec<u8>, FatError> {
        if file.size as usize > max {
            return Err(FatError::TooBig);
        }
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
    use crate::block::{IoError, MemDisk, Partition};
    use crate::gpt;
    use crate::mkdisk::build_disk;
    use alloc::rc::Rc;
    use core::cell::RefCell;

    struct CountingDisk {
        disk: MemDisk,
        reads: Rc<RefCell<Vec<(u64, usize, bool)>>>,
        fail_large: bool,
    }

    impl BlockRead for CountingDisk {
        fn sectors(&self) -> u64 {
            self.disk.sectors()
        }

        fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), IoError> {
            let large = buf.len() > SECTOR;
            self.reads.borrow_mut().push((lba, buf.len(), large && self.fail_large));
            if large && self.fail_large {
                return Err(IoError);
            }
            self.disk.read(lba, buf)
        }
    }

    fn fat12_disk(fat_sectors: u16) -> Vec<u8> {
        let sectors = 2000usize;
        let mut d = vec![0u8; sectors * SECTOR];
        d[11..13].copy_from_slice(&512u16.to_le_bytes());
        d[13] = 1;
        d[14..16].copy_from_slice(&1u16.to_le_bytes());
        d[16] = 1;
        d[17..19].copy_from_slice(&16u16.to_le_bytes());
        d[19..21].copy_from_slice(&(sectors as u16).to_le_bytes());
        d[22..24].copy_from_slice(&fat_sectors.to_le_bytes());
        d[510..512].copy_from_slice(&[0x55, 0xAA]);
        d
    }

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
        let mut fat = Fat::open(p).unwrap();
        let f = fat.lookup(r"\sharpnessvm\BOOT.TOML").unwrap();
        assert_eq!(fat.read_file(&f, 1 << 24).unwrap(), b"timeout_ms = 1000\n");
        let k = fat.lookup("/alpine/vmlinuz-virt").unwrap();
        assert_eq!(k.size as usize, big.len());
        assert_eq!(fat.read_file(&k, 1 << 24).unwrap(), big);
        // Unaligned partial read.
        let mut buf = vec![0u8; 5000];
        let n = fat.read_at(&k, 1000, &mut buf).unwrap();
        assert_eq!(&buf[..n], &big[1000..6000]);
        let l = fat.lookup("/a-very-long-file-name-that-needs-several-lfn-entries.txt").unwrap();
        assert_eq!(fat.read_file(&l, 1 << 24).unwrap(), b"long");
        assert_eq!(fat.lookup("/nope"), Err(FatError::NotFound));
        let dir = fat.lookup("/EFI/BOOT").unwrap();
        assert!(dir.is_dir);
        assert_eq!(fat.read_dir(&dir).unwrap()[0].name, "BOOTX64.EFI");
    }

    /// A 1.44 MB floppy like the boot image of Windows DVDs, with a file whose clusters are not contiguous.
    fn floppy(chain: &[(usize, u32)]) -> Vec<u8> {
        let mut d = vec![0u8; 2880 * 512];
        d[11..13].copy_from_slice(&512u16.to_le_bytes());
        (d[13], d[14], d[16], d[17], d[22]) = (1, 1, 2, 224, 9);
        d[19..21].copy_from_slice(&2880u16.to_le_bytes());
        (d[510], d[511]) = (0x55, 0xAA);
        for &(c, v) in chain {
            let o = 512 + c * 3 / 2;
            let shift = 4 * (c & 1);
            let old = u16le(&d, o) as u32 & !(0xFFF << shift);
            d[o..o + 2].copy_from_slice(&((old | v << shift) as u16).to_le_bytes());
        }
        d
    }

    #[test]
    fn fat12_floppy() {
        // Entries 340..344 straddle the first FAT sector (byte 510 = entry 340).
        let mut d = floppy(&[(340, 341), (341, 343), (343, 0xFFF)]);
        let root = 19 * 512;
        d[root..root + 11].copy_from_slice(b"BOOT    BIN");
        d[root + 26..root + 28].copy_from_slice(&340u16.to_le_bytes());
        d[root + 28..root + 32].copy_from_slice(&1300u32.to_le_bytes());
        let data = |c: usize| (19 + 14 + c - 2) * 512;
        for (i, c) in [340, 341, 343].into_iter().enumerate() {
            d[data(c)..data(c) + 512].fill(i as u8 + 1);
        }
        let mut fat = Fat::open(MemDisk(d)).unwrap();
        let f = fat.lookup(r"\boot.bin").unwrap();
        let b = fat.read_file(&f, 1 << 24).unwrap();
        assert_eq!((b.len(), b[0], b[511], b[512], b[1023], b[1024], b[1299]), (1300, 1, 1, 2, 2, 3, 3));
    }

    #[test]
    fn damaged_disks_end_in_an_error() {
        let mut fat = Fat::open(MemDisk(floppy(&[(340, 341), (341, 340)]))).unwrap();
        // A directory whose clusters go round in circles.
        let looped = DirEntry { name: String::new(), is_dir: true, size: 0, first_cluster: 340 };
        assert_eq!(fat.read_dir(&looped), Err(FatError::Corrupt));
        assert_eq!(fat.read_dir(&DirEntry { first_cluster: 1, ..looped }), Err(FatError::Corrupt));
        let huge = DirEntry { name: String::new(), is_dir: false, size: u32::MAX, first_cluster: 340 };
        assert_eq!(fat.read_file(&huge, 1 << 20), Err(FatError::TooBig));
    }

    #[test]
    fn rejects_garbage() {
        assert!(Fat::open(MemDisk(vec![0u8; 4096])).is_err());
        let mut d = MemDisk(vec![0u8; 4096]);
        assert_eq!(gpt::read_partitions(&mut d), Err(gpt::GptError::NoSignature));
    }

    #[test]
    fn fat_window_reduces_reads_for_large_file() {
        let (disk, expected) = sample();
        let mut probe = MemDisk(disk.clone());
        let parts = gpt::read_partitions(&mut probe).unwrap();
        let part_start = parts[0].first_lba;
        let boot = &disk[part_start as usize * SECTOR..];
        let reserved = u16le(boot, 14) as u64;
        let nfats = boot[16] as u64;
        let fat_size = if u16le(boot, 22) == 0 { u32le(boot, 36) as u64 } else { u16le(boot, 22) as u64 };
        let root_sectors = (u16le(boot, 17) as u64 * 32).div_ceil(SECTOR as u64);
        let fat_start = part_start + reserved;
        let data_start = part_start + reserved + nfats * fat_size + root_sectors;
        let reads = Rc::new(RefCell::new(Vec::new()));
        let mut dev = CountingDisk { disk: MemDisk(disk), reads: reads.clone(), fail_large: false };
        let p = Partition { start: part_start, len: parts[0].sectors(), dev: &mut dev };
        let mut fat = Fat::open(p).unwrap();
        let file = fat.lookup("/alpine/vmlinuz-virt").unwrap();
        assert_eq!(fat.read_file(&file, 64 << 20).unwrap(), expected);
        let reads = reads.borrow();
        let fat_windows = reads.iter().filter(|(lba, len, _)| *lba >= fat_start && *lba < data_start && *len > SECTOR).count();
        assert!(fat_windows < 20, "expected batched FAT reads, got {fat_windows}");
    }

    #[test]
    fn fat12_entry_can_cross_window_edge() {
        let mut disk = fat12_disk(80);
        disk[SECTOR + 64 * SECTOR - 1] = 0x30;
        let reads = Rc::new(RefCell::new(Vec::new()));
        let dev = CountingDisk { disk: MemDisk(disk), reads: reads.clone(), fail_large: false };
        let mut fat = Fat::open(dev).unwrap();
        assert_eq!(fat.next_cluster(21_845).unwrap(), Some(3));
        let windows = reads.borrow().iter().filter(|(_, len, _)| *len > SECTOR).count();
        assert_eq!(windows, 2);
    }

    #[test]
    fn fat_window_is_clipped_at_data_start() {
        let disk = fat12_disk(5);
        let reads = Rc::new(RefCell::new(Vec::new()));
        let dev = CountingDisk { disk: MemDisk(disk), reads: reads.clone(), fail_large: false };
        let mut fat = Fat::open(dev).unwrap();
        assert_eq!(fat.next_cluster(2).unwrap_err(), FatError::Corrupt);
        let data_start = 1 + 5 + 1;
        let windows = reads.borrow();
        let (lba, len, _) = windows.iter().find(|(_, len, _)| *len > SECTOR).unwrap();
        assert!(*lba + (*len / SECTOR) as u64 <= data_start);
    }

    #[test]
    fn failed_window_read_falls_back_to_one_sector() {
        let mut disk = fat12_disk(80);
        disk[SECTOR + 3] = 3;
        let reads = Rc::new(RefCell::new(Vec::new()));
        let dev = CountingDisk { disk: MemDisk(disk), reads: reads.clone(), fail_large: true };
        let mut fat = Fat::open(dev).unwrap();
        assert_eq!(fat.next_cluster(2).unwrap(), Some(3));
        let reads = reads.borrow();
        assert_eq!(reads.len(), 3); // boot sector, failed window, single-sector fallback
        assert_eq!(reads[2].1, SECTOR);
    }
}
