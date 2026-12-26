//! QEMU-compatible fw_cfg client (legacy I/O interface, no DMA).
use crate::port::*;
use alloc::string::String;
use alloc::vec::Vec;
use fwcore::identity::{self, Identity};
use fwcore::settings::{self, Host, Settings};
use i18n::firmware::tr;

const SEL: u16 = 0x510;
const DATA: u16 = 0x511;

pub const FW_CFG_SIGNATURE: u16 = 0x0000;
pub const FW_CFG_NB_CPUS: u16 = 0x0005;
pub const FW_CFG_FILE_DIR: u16 = 0x0019;

static FILES: Global<Option<Vec<File>>> = Global::new(None);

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

fn read_files() -> Vec<File> {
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

fn cached_files() -> &'static Vec<File> {
    if FILES.get().is_none() {
        *FILES.get() = Some(read_files());
    }
    FILES.get().as_ref().unwrap()
}

pub fn files() -> Vec<File> {
    cached_files().clone()
}

pub fn find(name: &str) -> Option<File> {
    cached_files().iter().find(|f| f.name == name).cloned()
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

/// Where settings are saved; 0 = this machine has no place for them. The runtime services use it too.
static SAVE: Global<u16> = Global::new(0);

/// The settings of the machine, if the host lets the firmware change them.
pub fn settings() -> Option<(Settings, Host)> {
    let text = read_file(&find(settings::FILE)?);
    *SAVE.get() = find(settings::SAVE_FILE)?.select;
    match settings::decode(core::str::from_utf8(&text).ok()?) {
        Ok(s) => Some(s),
        Err(e) => {
            crate::println!("settings of the machine: {e}");
            None
        }
    }
}

/// Selecting the item starts over, writing adds to it, and the first read hands it to the host, which answers with a
/// length (u32, little endian) and that many bytes: nothing, or what is wrong.
pub fn save_settings(text: &str) -> Result<(), String> {
    if *SAVE.get() == 0 {
        return Err(tr("Esta máquina no guarda ajustes.").into());
    }
    select(*SAVE.get());
    text.bytes().for_each(|b| outb(DATA, b));
    let mut len = [0; 4];
    read_bytes(&mut len);
    let mut answer = alloc::vec![0; u32::from_le_bytes(len).min(4096) as usize];
    read_bytes(&mut answer);
    if answer.is_empty() { Ok(()) } else { Err(String::from_utf8_lossy(&answer).into_owned()) }
}

/// What the machine says it is, if it is a malware analysis VM.
pub fn identity() -> Option<Identity> {
    let text = read_file(&find(identity::FILE)?);
    let id = Identity::decode(core::str::from_utf8(&text).unwrap_or("")).unwrap_or_else(|field| panic!("identity: wrong {field}"));
    *SEALS.get() = true;
    Some(id)
}

/// A malware analysis VM takes this interface away before the operating system starts.
static SEALS: Global<bool> = Global::new(false);

pub fn seals() -> bool {
    *SEALS.get()
}

pub fn seal() {
    if *SEALS.get() {
        *SAVE.get() = 0;
        select(identity::SEAL);
    }
}

/// Asks the host to open the setup after the next reset. Also called by the runtime services: no heap, no printing.
pub fn enter_setup_next() {
    let item = *SAVE.get();
    if item != 0 {
        select(item);
        settings::ENTER_SETUP.bytes().for_each(|b| outb(DATA, b));
        inb(DATA);
    }
}
