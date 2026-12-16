//! QEMU-compatible fw_cfg client (legacy I/O interface, no DMA).
use crate::port::*;
use alloc::string::String;
use alloc::vec::Vec;

const SEL: u16 = 0x510;
const DATA: u16 = 0x511;

pub const FW_CFG_SIGNATURE: u16 = 0x0000;
pub const FW_CFG_NB_CPUS: u16 = 0x0005;
pub const FW_CFG_FILE_DIR: u16 = 0x0019;

pub fn select(sel: u16) {
    outw(SEL, sel);
}

pub fn read_bytes(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        *b = inb(DATA);
    }
}

pub fn read_u32_be() -> u32 {
    let mut b = [0u8; 4];
    read_bytes(&mut b);
    u32::from_be_bytes(b)
}

pub fn present() -> bool {
    select(FW_CFG_SIGNATURE);
    let mut s = [0u8; 4];
    read_bytes(&mut s);
    &s == b"QEMU"
}

#[derive(Clone, Debug)]
pub struct File {
    pub name: String,
    pub size: u32,
    pub select: u16,
}

pub fn files() -> Vec<File> {
    let mut v = Vec::new();
    select(FW_CFG_FILE_DIR);
    let count = read_u32_be();
    for _ in 0..count.min(1024) {
        let mut e = [0u8; 64];
        read_bytes(&mut e);
        let size = u32::from_be_bytes(e[0..4].try_into().unwrap());
        let sel = u16::from_be_bytes(e[4..6].try_into().unwrap());
        let n = e[8..64].iter().position(|&c| c == 0).unwrap_or(56);
        v.push(File { name: String::from_utf8_lossy(&e[8..8 + n]).into_owned(), size, select: sel });
    }
    v
}

pub fn find(name: &str) -> Option<File> {
    files().into_iter().find(|f| f.name == name)
}

pub fn read_file(f: &File) -> Vec<u8> {
    select(f.select);
    let mut v = alloc::vec![0u8; f.size as usize];
    read_bytes(&mut v);
    v
}

pub fn read_u16_item(sel: u16) -> u16 {
    select(sel);
    let mut b = [0u8; 2];
    read_bytes(&mut b);
    u16::from_le_bytes(b)
}
