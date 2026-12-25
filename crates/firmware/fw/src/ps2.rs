//! Polled PS/2 keyboard (i8042 at ports 0x60/0x64) for the boot menu.
//!
//! The controller delivers scancode set 1 (translation is on by default in the VMM's model); decoding
//! lives in `fwcore::menukeys`. Nothing is initialised here beyond draining stale bytes: the OS
//! reprograms the controller itself.
use crate::port::*;
use fwcore::menukeys::{Key, Ps2Decoder};

const DATA: u16 = 0x60;
const STATUS: u16 = 0x64;
const OBF: u8 = 0x01;
const AUX: u8 = 0x20;

static DECODER: Global<Option<Ps2Decoder>> = Global::new(None);

/// True if the controller answers like an i8042 (a floating bus reads 0xFF).
pub fn present() -> bool {
    inb(STATUS) != 0xFF
}

/// Throws away whatever the controller buffered before the menu started.
pub fn flush() {
    for _ in 0..64 {
        if inb(STATUS) & OBF == 0 {
            break;
        }
        inb(DATA);
    }
    *DECODER.get() = Some(Ps2Decoder::default());
}

/// Reads at most one pending byte; returns a key if it completed a key press.
pub fn poll() -> Option<Key> {
    let b = read_byte()?;
    DECODER.get().get_or_insert_with(Ps2Decoder::default).feed(b)
}

/// A pending keyboard byte (mouse bytes are dropped).
pub fn read_byte() -> Option<u8> {
    let st = inb(STATUS);
    if st == 0xFF || st & OBF == 0 {
        return None;
    }
    let b = inb(DATA);
    if st & AUX != 0 {
        return None;
    }
    Some(b)
}
