//! Test-image builder (host only): GPT disk with one FAT32 ESP holding the given files.
//! Used by unit tests and by `cargo xtask mkdisk` to make images for the firmware harness.
use crate::crc32::crc32;
use crate::gpt::ESP_TYPE;
use std::vec::Vec;

const SECTOR: usize = 512;
const PART_START: u64 = 2048;

fn put16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes());
}
fn put32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}
fn put64(b: &mut [u8], o: usize, v: u64) {
    b[o..o + 8].copy_from_slice(&v.to_le_bytes());
}

struct Fs {
    img: Vec<u8>, // the partition
    fat_start: usize,
    data_start: usize,
    spc: usize,
    next_free: u32,
    clusters: u32,
}

impl Fs {
    fn cl_off(&self, c: u32) -> usize {
        (self.data_start + (c as usize - 2) * self.spc) * SECTOR
    }
    fn set_fat(&mut self, c: u32, v: u32) {
        let o = self.fat_start * SECTOR + c as usize * 4;
        put32(&mut self.img, o, v);
    }
    fn alloc_chain(&mut self, bytes: usize) -> u32 {
        let n = bytes.div_ceil(self.spc * SECTOR).max(1) as u32;
        let first = self.next_free;
        assert!(first + n <= self.clusters + 2, "test disk too small");
        for i in 0..n {
            let c = first + i;
            self.set_fat(c, if i + 1 == n { 0x0FFF_FFFF } else { c + 1 });
        }
        self.next_free += n;
        first
    }
    fn write_chain(&mut self, first: u32, data: &[u8]) {
        let cb = self.spc * SECTOR;
        for (i, chunk) in data.chunks(cb).enumerate() {
            let o = self.cl_off(first + i as u32);
            self.img[o..o + chunk.len()].copy_from_slice(chunk);
        }
    }
}

fn short_of(n: usize) -> [u8; 11] {
    let mut s = *b"FILE~000   ";
    let t = alloc_u8(n);
    s[5..8].copy_from_slice(&t);
    s
}
fn alloc_u8(n: usize) -> [u8; 3] {
    [b'0' + (n / 100 % 10) as u8, b'0' + (n / 10 % 10) as u8, b'0' + (n % 10) as u8]
}

fn dir_entries(name: &str, serial: usize, is_dir: bool, cluster: u32, size: u32) -> Vec<[u8; 32]> {
    let short = short_of(serial);
    let sum = short.iter().fold(0u8, |s, &b| s.rotate_right(1).wrapping_add(b));
    let units: Vec<u16> = name.encode_utf16().collect();
    let nlfn = units.len().div_ceil(13);
    let mut out = Vec::new();
    for i in (0..nlfn).rev() {
        let mut e = [0u8; 32];
        e[0] = (i + 1) as u8 | if i + 1 == nlfn { 0x40 } else { 0 };
        e[11] = 0x0F;
        e[13] = sum;
        for (k, &o) in [1usize, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30].iter().enumerate() {
            let idx = i * 13 + k;
            let v = if idx < units.len() { units[idx] } else if idx == units.len() { 0 } else { 0xFFFF };
            put16(&mut e, o, v);
        }
        out.push(e);
    }
    let mut e = [0u8; 32];
    e[..11].copy_from_slice(&short);
    e[11] = if is_dir { 0x10 } else { 0x20 };
    put16(&mut e, 20, (cluster >> 16) as u16);
    put16(&mut e, 26, cluster as u16);
    put32(&mut e, 28, size);
    out.push(e);
    out
}

enum Node {
    Dir(Vec<(String, Node)>),
    File(Vec<u8>),
}

fn insert(root: &mut Vec<(String, Node)>, path: &[&str], data: &[u8]) {
    if path.len() == 1 {
        root.push((path[0].to_string(), Node::File(data.to_vec())));
        return;
    }
    let pos = root.iter().position(|(n, _)| n == path[0]);
    let idx = pos.unwrap_or_else(|| {
        root.push((path[0].to_string(), Node::Dir(Vec::new())));
        root.len() - 1
    });
    if let Node::Dir(d) = &mut root[idx].1 {
        insert(d, &path[1..], data);
    }
}

fn dir_bytes(children: &[(String, Node)], dots: bool) -> usize {
    let n: usize = children.iter().map(|(name, _)| name.encode_utf16().count().div_ceil(13) + 1).sum();
    32 * (n + if dots { 2 } else { 0 })
}

fn write_dir_at(fs: &mut Fs, children: &[(String, Node)], serial: &mut usize, cl: u32, parent: u32, _est: usize) -> u32 {
    let mut raw: Vec<[u8; 32]> = Vec::new();
    let mut dot = [0u8; 32];
    dot[..11].copy_from_slice(b".          ");
    dot[11] = 0x10;
    put16(&mut dot, 26, cl as u16);
    let mut dd = [0u8; 32];
    dd[..11].copy_from_slice(b"..         ");
    dd[11] = 0x10;
    put16(&mut dd, 26, parent as u16);
    raw.push(dot);
    raw.push(dd);
    for (name, node) in children {
        *serial += 1;
        match node {
            Node::File(data) => {
                let c = if data.is_empty() { 0 } else { fs.alloc_chain(data.len()) };
                if c != 0 {
                    fs.write_chain(c, data);
                }
                raw.extend(dir_entries(name, *serial, false, c, data.len() as u32));
            }
            Node::Dir(sub) => {
                let c = fs.alloc_chain(dir_bytes(sub, true));
                let me = write_dir_at(fs, sub, serial, c, cl, 0);
                raw.extend(dir_entries(name, *serial, true, me, 0));
            }
        }
    }
    let bytes: Vec<u8> = raw.iter().flat_map(|e| e.iter().copied()).collect();
    fs.write_chain(cl, &bytes);
    cl
}

/// Builds a whole disk image of `total_mib` MiB (>= 40).
pub fn build_disk(files: &[(&str, &[u8])], total_mib: usize) -> Vec<u8> {
    let total_sectors = total_mib * 1024 * 1024 / SECTOR;
    let part_sectors = total_sectors - PART_START as usize - 64;
    let spc = 1usize;
    let reserved = 32usize;
    let fat_sectors = (part_sectors / 128) + 8;
    let data_start = reserved + 2 * fat_sectors;
    let clusters = ((part_sectors - data_start) / spc) as u32;
    assert!(clusters >= 65525, "FAT32 needs >= 65525 clusters; use a bigger disk");

    let mut img = vec![0u8; part_sectors * SECTOR];
    // BPB
    img[0..3].copy_from_slice(&[0xEB, 0x58, 0x90]);
    img[3..11].copy_from_slice(b"SHARPVM ");
    put16(&mut img, 11, 512);
    img[13] = spc as u8;
    put16(&mut img, 14, reserved as u16);
    img[16] = 2;
    img[21] = 0xF8;
    put32(&mut img, 32, part_sectors as u32);
    put32(&mut img, 36, fat_sectors as u32);
    put32(&mut img, 44, 2);
    put16(&mut img, 48, 1);
    put16(&mut img, 50, 6);
    img[66] = 0x29;
    put32(&mut img, 67, 0x1234_5678);
    img[71..82].copy_from_slice(b"SHARPNESSVM");
    img[82..90].copy_from_slice(b"FAT32   ");
    img[510] = 0x55;
    img[511] = 0xAA;

    let mut fs = Fs { img, fat_start: reserved, data_start, spc, next_free: 3, clusters };
    fs.set_fat(0, 0x0FFF_FFF8);
    fs.set_fat(1, 0x0FFF_FFFF);
    fs.set_fat(2, 0x0FFF_FFFF); // root directory cluster

    let mut tree = Vec::new();
    for (path, data) in files {
        let parts: Vec<&str> = path.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
        insert(&mut tree, &parts, data);
    }
    let mut serial = 0usize;
    // Root: clusters are allocated on demand; make room for many entries.
    let root_chain_len = dir_bytes(&tree, false);
    let extra = root_chain_len.div_ceil(spc * SECTOR);
    // Root occupies cluster 2 plus following free clusters (contiguous).
    for i in 1..extra as u32 {
        fs.set_fat(2 + i - 1, 2 + i);
        fs.set_fat(2 + i, 0x0FFF_FFFF);
    }
    fs.next_free = 2 + extra.max(1) as u32;
    write_dir_at_root(&mut fs, &tree, &mut serial);

    // Whole disk
    let mut disk = vec![0u8; total_sectors * SECTOR];
    // Protective MBR
    disk[446 + 4] = 0xEE;
    put32(&mut disk, 446 + 8, 1);
    put32(&mut disk, 446 + 12, (total_sectors - 1) as u32);
    disk[510] = 0x55;
    disk[511] = 0xAA;
    let po = PART_START as usize * SECTOR;
    disk[po..po + fs.img.len()].copy_from_slice(&fs.img);

    // GPT: 128 entries x 128 bytes = 32 sectors at LBA 2, backup at the end.
    let mut ents = vec![0u8; 128 * 128];
    ents[0..16].copy_from_slice(&ESP_TYPE);
    ents[16..32].copy_from_slice(&[0x11; 16]);
    put64(&mut ents, 32, PART_START);
    put64(&mut ents, 40, PART_START + part_sectors as u64 - 1);
    for (i, u) in "EFI System".encode_utf16().enumerate() {
        put16(&mut ents, 56 + i * 2, u);
    }
    let ecrc = crc32(&ents);
    let last = total_sectors as u64 - 1;
    let backup_ents_lba = last - 32;
    let mk_header = |my: u64, alt: u64, ents_lba: u64| {
        let mut h = [0u8; SECTOR];
        h[0..8].copy_from_slice(b"EFI PART");
        put32(&mut h, 8, 0x0001_0000);
        put32(&mut h, 12, 92);
        put64(&mut h, 24, my);
        put64(&mut h, 32, alt);
        put64(&mut h, 40, 34);
        put64(&mut h, 48, last - 33);
        h[56..72].copy_from_slice(&[0x22; 16]);
        put64(&mut h, 72, ents_lba);
        put32(&mut h, 80, 128);
        put32(&mut h, 84, 128);
        put32(&mut h, 88, ecrc);
        let c = crc32(&h[..92]);
        put32(&mut h, 16, c);
        h
    };
    disk[SECTOR..2 * SECTOR].copy_from_slice(&mk_header(1, last, 2));
    disk[2 * SECTOR..2 * SECTOR + ents.len()].copy_from_slice(&ents);
    let bo = backup_ents_lba as usize * SECTOR;
    disk[bo..bo + ents.len()].copy_from_slice(&ents);
    let hb = mk_header(last, 1, backup_ents_lba);
    disk[last as usize * SECTOR..(last as usize + 1) * SECTOR].copy_from_slice(&hb);
    disk
}

fn write_dir_at_root(fs: &mut Fs, tree: &[(String, Node)], serial: &mut usize) {
    // Root has no "." / ".." entries.
    let mut raw: Vec<[u8; 32]> = Vec::new();
    for (name, node) in tree {
        *serial += 1;
        match node {
            Node::File(data) => {
                let c = if data.is_empty() { 0 } else { fs.alloc_chain(data.len()) };
                if c != 0 {
                    fs.write_chain(c, data);
                }
                raw.extend(dir_entries(name, *serial, false, c, data.len() as u32));
            }
            Node::Dir(sub) => {
                let c = fs.alloc_chain(dir_bytes(sub, true));
                let me = write_dir_at(fs, sub, serial, c, 0, 0);
                raw.extend(dir_entries(name, *serial, true, me, 0));
            }
        }
    }
    let bytes: Vec<u8> = raw.iter().flat_map(|e| e.iter().copied()).collect();
    fs.write_chain(2, &bytes);
}

