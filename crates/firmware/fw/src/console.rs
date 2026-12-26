//! COM1 (16550) console, mirrored byte-for-byte on the debug console port 0x402.
use crate::port::*;
use core::fmt;

const COM1: u16 = 0x3F8;
const DEBUGCON: u16 = 0x402;

/// The port may be turned off in the setup: its registers read as 0xFF then.
static PRESENT: Global<bool> = Global::new(false);

pub fn present() -> bool {
    *PRESENT.get()
}
static TX_CREDIT: Global<u8> = Global::new(0);
static DEBUGCON_ON: Global<bool> = Global::new(false);

pub fn init() {
    outb(COM1 + 7, 0x5A); // scratch register
    *PRESENT.get() = inb(COM1 + 7) == 0x5A;
    outb(COM1 + 1, 0x00); // no interrupts
    outb(COM1 + 3, 0x80); // DLAB
    outb(COM1, 0x01); // 115200 baud
    outb(COM1 + 1, 0x00);
    outb(COM1 + 3, 0x03); // 8N1
    outb(COM1 + 2, 0xC7); // FIFO on
    outb(COM1 + 4, 0x03); // DTR|RTS
    *TX_CREDIT.get() = 0;
    *DEBUGCON_ON.get() = inb(DEBUGCON) == 0xE9;
}

pub fn putc(b: u8) {
    if *DEBUGCON_ON.get() {
        outb(DEBUGCON, b);
    }
    if !present() {
        return;
    }
    let credit = TX_CREDIT.get();
    if *credit == 0 {
        // Bounded wait for THRE so a VMM that does not model LSR cannot hang us.
        for _ in 0..20_000 {
            if inb(COM1 + 5) & 0x20 != 0 {
                break;
            }
        }
        *credit = 16;
    }
    *credit -= 1;
    outb(COM1, b);
}

/// Prints one byte, expanding LF to CRLF for serial terminals.
pub fn put_text(b: u8) {
    if b == b'\n' {
        putc(b'\r');
    }
    putc(b);
}

static PUSHBACK: Global<Option<u8>> = Global::new(None);

/// Non-blocking read of one byte from the serial port.
pub fn try_getc() -> Option<u8> {
    if let Some(b) = PUSHBACK.get().take() {
        return Some(b);
    }
    if present() && inb(COM1 + 5) & 0x01 != 0 { Some(inb(COM1)) } else { None }
}

/// True if a byte is waiting (without consuming it).
pub fn key_pending() -> bool {
    if PUSHBACK.get().is_some() {
        return true;
    }
    if present() && inb(COM1 + 5) & 0x01 != 0 {
        *PUSHBACK.get() = Some(inb(COM1));
        return true;
    }
    false
}

pub struct Console;
impl fmt::Write for Console {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for b in s.bytes() {
            put_text(b);
        }
        Ok(())
    }
}

pub fn _print(args: fmt::Arguments) {
    let _ = fmt::Write::write_fmt(&mut Console, args);
}

#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => { $crate::console::_print(format_args!($($arg)*)) };
}
#[macro_export]
macro_rules! println {
    () => { $crate::print!("\n") };
    ($($arg:tt)*) => { $crate::print!("{}\n", format_args!($($arg)*)) };
}
