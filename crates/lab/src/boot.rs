//! What runs before Windows, read from outside the VM: the boot sectors and the EFI files of its disk, which must be off, and
//! the variables of its firmware.

use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use fwcore::block::{BlockRead, IoError, SECTOR, SubDevice};
use fwcore::fat::{DirEntry, Fat};
use fwcore::gpt;
use sha2::{Digest, Sha256};

use crate::analysis::{Change, Place, differences};
use crate::text::clean;

const MAX_FILES: usize = 5000;
const MAX_DEPTH: u32 = 16;
/// Most that is read of a disk: a damaged one could send us around in circles.
const MAX_READ: u64 = 2 << 30;
/// Largest file that is read.
const MAX_FILE: u64 = 512 << 20;
const PIECE: usize = 1 << 20;

/// Hashes of what matters for starting. Both maps go from a name to its size and hash.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BootState {
    pub sectors: BTreeMap<String, String>,
    pub efi_files: BTreeMap<String, String>,
    /// What could not be read.
    pub problems: Vec<String>,
}

struct Disk<R> {
    reader: R,
    sectors: u64,
    left: u64,
}

impl<R: Read + Seek> BlockRead for &mut Disk<R> {
    fn sectors(&self) -> u64 {
        self.sectors
    }
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), IoError> {
        let end = lba.checked_add((buf.len() / SECTOR) as u64).ok_or(IoError)?;
        self.left = self.left.checked_sub(buf.len() as u64).ok_or(IoError)?;
        if end > self.sectors {
            return Err(IoError);
        }
        self.reader.seek(SeekFrom::Start(lba * SECTOR as u64)).map_err(|_| IoError)?;
        self.reader.read_exact(buf).map_err(|_| IoError)
    }
}

fn hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect()
}

fn hash(data: &[u8]) -> String {
    format!("{} bytes, sha256 {}", data.len(), hex(&Sha256::digest(data)))
}

/// Reads the raw image of a disk. The VM must be off, or what is on the disk may be half written.
pub fn read_file(path: &Path) -> io::Result<BootState> {
    read(File::open(path)?)
}

pub fn read(mut reader: impl Read + Seek) -> io::Result<BootState> {
    let sectors = reader.seek(SeekFrom::End(0))? / SECTOR as u64;
    let mut disk = Disk { reader, sectors, left: MAX_READ };
    let mut state = BootState::default();
    let mut mbr = [0; SECTOR];
    (&mut disk).read(0, &mut mbr).map_err(|_| io::Error::other("the disk cannot be read"))?;
    state.sectors.insert("MBR, code".into(), hash(&mbr[..440]));
    state.sectors.insert("MBR, partitions".into(), hash(&mbr[440..]));

    let mut esp = None;
    let mut partitions: Vec<(u64, u64)> = Vec::new();
    match gpt::read_partitions(&mut &mut disk) {
        Ok(found) => {
            state.region(&mut disk, "GPT", 1, 33);
            state.region(&mut disk, "GPT, copy", sectors.saturating_sub(33), 33);
            for p in found {
                if p.is_esp() && esp.is_none() {
                    esp = Some((p.first_lba, p.sectors()));
                }
                partitions.push((p.first_lba, p.sectors()));
            }
        }
        Err(e) => {
            if e != gpt::GptError::NoSignature {
                state.problems.push(format!("the GPT is damaged ({e:?})"));
                state.region(&mut disk, "GPT", 1, 33);
            }
            for e in mbr[446..510].chunks_exact(16) {
                let word = |o: usize| u32::from_le_bytes([e[o], e[o + 1], e[o + 2], e[o + 3]]) as u64;
                let (kind, first, count) = (e[4], word(8), word(12));
                if kind != 0 && kind != 0xEE && count != 0 {
                    if kind == 0xEF && esp.is_none() {
                        esp = Some((first, count));
                    }
                    partitions.push((first, count));
                }
            }
        }
    }
    partitions.sort();
    // The room before the first partition and after the last one, where a bootkit can hide.
    let first = partitions.first().map_or(2048, |p| p.0).clamp(34, 2048);
    state.region(&mut disk, "before the first partition", 34, first - 34);
    let last = partitions.iter().map(|p| p.0.saturating_add(p.1)).max().unwrap_or(sectors).min(sectors);
    state.region(&mut disk, "after the last partition", last, sectors.saturating_sub(33).saturating_sub(last).min(65_536));
    for (i, &(start, _)) in partitions.iter().take(128).enumerate() {
        let mut head = [0; SECTOR];
        if (&mut disk).read(start, &mut head).is_err() {
            state.problems.push(format!("partition {} is outside the disk", i + 1));
            continue;
        }
        // NTFS has code in its first 16 sectors. Those of FAT after the first change with normal use.
        let name = format!("partition {}, boot sectors", i + 1);
        if matches!(&head[3..11], b"NTFS    " | b"-FVE-FS-") {
            state.region(&mut disk, &name, start, 16);
            continue;
        }
        // The mark of being in use, which is there or not depending on how the VM was turned off.
        if &head[82..87] == b"FAT32" {
            head[0x41] = 0;
        } else if &head[54..57] == b"FAT" {
            head[0x25] = 0;
        }
        state.sectors.insert(name, hash(&head));
    }
    match esp.filter(|&(start, len)| start.checked_add(len).is_some_and(|end| end <= sectors)) {
        None => state.problems.push("the disk has no EFI partition".into()),
        Some((start, len)) => {
            // Without damage, nothing is read more than a few times.
            let size = len.saturating_mul(SECTOR as u64);
            disk.left = size.saturating_mul(4).min(MAX_READ);
            match Fat::open(SubDevice { dev: &mut disk, start, len }) {
                Err(e) => state.problems.push(format!("the EFI partition cannot be read ({e:?})")),
                Ok(mut fat) => {
                    let root = fat.root();
                    state.files(&mut fat, &root, "", size.min(MAX_FILE), MAX_DEPTH, &mut HashSet::new());
                }
            }
        }
    }
    Ok(state)
}

impl BootState {
    fn region<R: Read + Seek>(&mut self, mut disk: &mut Disk<R>, name: &str, lba: u64, count: u64) {
        if count == 0 {
            return;
        }
        let mut data = vec![0; count as usize * SECTOR];
        match disk.read(lba, &mut data) {
            Ok(()) => {
                self.sectors.insert(name.into(), hash(&data));
            }
            Err(_) => self.problems.push(format!("{name}: cannot be read")),
        }
    }

    fn problem(&mut self, what: String) {
        if self.problems.len() < 50 {
            self.problems.push(what);
        }
    }

    fn files<D: BlockRead>(&mut self, fat: &mut Fat<D>, dir: &DirEntry, path: &str, max: u64, depth: u32, seen: &mut HashSet<u32>) {
        let entries = match fat.read_dir(dir) {
            Ok(e) => e,
            Err(e) => return self.problem(format!("EFI partition, {}\\: {e:?}", clean(path))),
        };
        for entry in entries {
            if self.efi_files.len() >= MAX_FILES || seen.len() >= MAX_FILES {
                return self.problem("the EFI partition has too many files: the rest was left out".into());
            }
            let name = format!("{path}\\{}", entry.name);
            if entry.is_dir {
                // Each folder once: a damaged one can contain itself.
                if depth == 0 || !seen.insert(entry.first_cluster) {
                    self.problem(format!("EFI partition, {}: a folder that repeats or is too deep", clean(&name)));
                } else {
                    self.files(fat, &entry, &name, max, depth - 1, seen);
                }
                continue;
            }
            if entry.size as u64 > max {
                self.efi_files.insert(clean(&name), format!("{} bytes, too big to be read", entry.size));
                continue;
            }
            let (mut sha, mut offset, mut piece) = (Sha256::new(), 0u64, vec![0; PIECE.min(entry.size as usize)]);
            let value = loop {
                match fat.read_at(&entry, offset, &mut piece) {
                    Ok(0) => break format!("{offset} bytes, sha256 {}", hex(&sha.finalize())),
                    Ok(n) => {
                        sha.update(&piece[..n]);
                        offset += n as u64;
                    }
                    Err(e) => break format!("{} bytes, cannot be read ({e:?})", entry.size),
                }
            };
            self.efi_files.insert(clean(&name), value);
        }
    }
}

pub fn compare(before: &BootState, after: &BootState) -> Vec<Change> {
    let mut changes = differences(|_| Place::BootSector, &before.sectors, &after.sectors);
    changes.extend(differences(|_| Place::EfiFile, &before.efi_files, &after.efi_files));
    changes
}

/// Compares the UEFI variables, given by name (with their GUID, if wanted: `BootOrder-8be4df61-…`).
pub fn compare_variables(before: &BTreeMap<String, Vec<u8>>, after: &BTreeMap<String, Vec<u8>>) -> Vec<Change> {
    let texts = |vars: &BTreeMap<String, Vec<u8>>| -> BTreeMap<String, String> {
        vars.iter().take(MAX_FILES).map(|(n, v)| (clean(n), if v.len() <= 64 { format!("hex {}", hex(v)) } else { hash(v) })).collect()
    };
    differences(|_| Place::Variable, &texts(before), &texts(after))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// Offsets, in sectors, of the parts of the disk below.
    const PART: usize = 64;
    const FAT: usize = PART + 1;
    const ROOT: usize = FAT + 8;
    const DATA: usize = ROOT + 1;

    fn entry(name: &[u8; 11], attr: u8, cluster: u16, size: u32) -> [u8; 32] {
        let mut e = [0; 32];
        e[..11].copy_from_slice(name);
        e[11] = attr;
        e[26..28].copy_from_slice(&cluster.to_le_bytes());
        e[28..].copy_from_slice(&size.to_le_bytes());
        e
    }

    /// An MBR disk with an EFI partition in FAT12: `\EFI\BOOT.EFI`, and `\EFI\LOOP`, which is `\EFI` again if `looped`.
    fn disk(content: &[u8], looped: bool) -> Vec<u8> {
        let mut d = vec![0u8; 2200 * SECTOR];
        let mut put = |sector: usize, offset: usize, data: &[u8]| d[sector * SECTOR + offset..][..data.len()].copy_from_slice(data);
        put(0, 450, &[0xEF, 0, 0, 0]);
        put(0, 454, &(PART as u32).to_le_bytes());
        put(0, 458, &2000u32.to_le_bytes());
        put(0, 510, &[0x55, 0xAA]);
        put(PART, 11, &[0, 2, 1, 1, 0, 1, 16, 0, 0xD0, 7, 0xF8, 8, 0]);
        put(PART, 510, &[0x55, 0xAA]);
        put(FAT, 0, &[0xF8, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x0F]);
        put(ROOT, 0, &entry(b"EFI        ", 0x10, 2, 0));
        put(DATA, 0, &entry(b"BOOT    EFI", 0, 3, content.len() as u32));
        if looped {
            put(DATA, 32, &entry(b"LOOP       ", 0x10, 2, 0));
        }
        put(DATA + 1, 0, content);
        d
    }

    #[test]
    fn finds_a_changed_sector_and_a_changed_file() {
        let before = read(Cursor::new(disk(b"good", false))).unwrap();
        assert_eq!(before.problems, Vec::<String>::new());
        assert_eq!(before.efi_files[r"\EFI\BOOT.EFI"], hash(b"good"));
        let mut changed = disk(b"evil", false);
        changed[10] = 1;
        changed[40 * SECTOR] = 1;
        let changes = compare(&before, &read(Cursor::new(changed)).unwrap());
        let names: Vec<_> = changes.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["MBR, code", "before the first partition", r"\EFI\BOOT.EFI"]);
    }

    #[test]
    fn a_folder_inside_itself_ends() {
        let state = read(Cursor::new(disk(b"x", true))).unwrap();
        assert!(!state.problems.is_empty() && state.efi_files.len() < 5);
    }

    #[test]
    fn damaged_disks_never_panic() {
        let mut seed = 0xB007_5EED_u64;
        let mut random = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as usize
        };
        let good = disk(b"content", true);
        for _ in 0..150 {
            let mut d = good.clone();
            for _ in 0..1 + random() % 8 {
                let sector = [0, PART, FAT, ROOT, DATA][random() % 5];
                d[sector * SECTOR + random() % 64 + if sector == 0 { 446 } else { 0 }] = random() as u8;
            }
            // The two marks, or nothing would be read past them.
            d[510..512].copy_from_slice(&[0x55, 0xAA]);
            if random() % 8 == 0 {
                d.truncate(random() % d.len());
            }
            let _ = read(Cursor::new(d));
        }
    }

    #[test]
    fn variables() {
        let map = |v: &[(&str, &[u8])]| v.iter().map(|(n, d)| (n.to_string(), d.to_vec())).collect::<BTreeMap<_, _>>();
        let changes = compare_variables(&map(&[("A", &[1]), ("B", &[2])]), &map(&[("A", &[3]), ("C", &[0; 100])]));
        assert_eq!(changes.len(), 3);
        assert_eq!((changes[1].before.as_deref(), changes[1].after.as_deref()), (Some("hex 01"), Some("hex 03")));
    }
}
