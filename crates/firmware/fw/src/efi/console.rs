//! Simple Text Output / Input protocols backed by the serial console.
use crate::console as serial;
use crate::port::Global;
use alloc::boxed::Box;
use core::ffi::c_void;
use r_efi::efi::{Boolean, Event, Status};
use r_efi::protocols::{simple_text_input as sti, simple_text_output as sto};

static MODE: Global<sto::Mode> = Global::new(sto::Mode {
    max_mode: 1,
    mode: 0,
    attribute: 7,
    cursor_column: 0,
    cursor_row: 0,
    cursor_visible: Boolean::TRUE,
});
static LAST_CR: Global<bool> = Global::new(false);
static ESC: Global<[u8; 2]> = Global::new([0; 2]);

unsafe extern "efiapi" fn out_reset(_: *mut sto::Protocol, _: Boolean) -> Status {
    Status::SUCCESS
}

unsafe extern "efiapi" fn out_string(_: *mut sto::Protocol, s: *mut u16) -> Status {
    if s.is_null() {
        return Status::INVALID_PARAMETER;
    }
    let mut i = 0;
    loop {
        let c = unsafe { s.add(i).read_unaligned() };
        if c == 0 {
            break;
        }
        i += 1;
        match c {
            0x0D => {
                serial::putc(b'\r');
                *LAST_CR.get() = true;
                continue;
            }
            0x0A => {
                if !*LAST_CR.get() {
                    serial::putc(b'\r');
                }
                serial::putc(b'\n');
            }
            0x20..=0x7E | 0x09 | 0x08 => serial::putc(c as u8),
            _ => serial::putc(b'?'),
        }
        *LAST_CR.get() = false;
    }
    Status::SUCCESS
}

unsafe extern "efiapi" fn out_test_string(_: *mut sto::Protocol, _: *mut u16) -> Status {
    Status::SUCCESS
}

unsafe extern "efiapi" fn out_query_mode(_: *mut sto::Protocol, mode: usize, cols: *mut usize, rows: *mut usize) -> Status {
    if mode != 0 {
        return Status::UNSUPPORTED;
    }
    unsafe {
        *cols = 80;
        *rows = 25;
    }
    Status::SUCCESS
}

unsafe extern "efiapi" fn out_set_mode(_: *mut sto::Protocol, mode: usize) -> Status {
    if mode == 0 { Status::SUCCESS } else { Status::UNSUPPORTED }
}

unsafe extern "efiapi" fn out_set_attribute(_: *mut sto::Protocol, _: usize) -> Status {
    Status::SUCCESS
}

unsafe extern "efiapi" fn out_clear(_: *mut sto::Protocol) -> Status {
    serial::putc(b'\r');
    serial::putc(b'\n');
    Status::SUCCESS
}

unsafe extern "efiapi" fn out_set_cursor(_: *mut sto::Protocol, _: usize, _: usize) -> Status {
    Status::SUCCESS
}

unsafe extern "efiapi" fn out_enable_cursor(_: *mut sto::Protocol, _: Boolean) -> Status {
    Status::SUCCESS
}

unsafe extern "efiapi" fn in_reset(_: *mut sti::Protocol, _: Boolean) -> Status {
    Status::SUCCESS
}

/// Next key from the serial line: arrow keys arrive as ESC [ A..D.
unsafe extern "efiapi" fn in_read_key(_: *mut sti::Protocol, key: *mut sti::InputKey) -> Status {
    let Some(c) = serial::try_getc() else { return Status::NOT_READY };
    let mut k = sti::InputKey { scan_code: 0, unicode_char: c as u16 };
    if c == 0x1B {
        if serial::key_pending() {
            let b1 = serial::try_getc().unwrap();
            if b1 == b'[' && serial::key_pending() {
                let b2 = serial::try_getc().unwrap();
                k.unicode_char = 0;
                k.scan_code = match b2 {
                    b'A' => 1,
                    b'B' => 2,
                    b'C' => 3,
                    b'D' => 4,
                    _ => 0,
                };
            } else {
                *ESC.get() = [b1, 0];
            }
        } else {
            k.scan_code = 0x17; // plain ESC
            k.unicode_char = 0;
        }
    } else if c == 0x7F {
        k.unicode_char = 8;
    }
    unsafe { key.write(k) };
    Status::SUCCESS
}

/// Returns (ConIn, ConOut) protocol pointers.
pub fn init_protocols() -> (*mut sti::Protocol, *mut sto::Protocol) {
    let out = Box::leak(Box::new(sto::Protocol {
        reset: out_reset,
        output_string: out_string,
        test_string: out_test_string,
        query_mode: out_query_mode,
        set_mode: out_set_mode,
        set_attribute: out_set_attribute,
        clear_screen: out_clear,
        set_cursor_position: out_set_cursor,
        enable_cursor: out_enable_cursor,
        mode: MODE.get() as *mut sto::Mode,
    }));
    // The WaitForKey event is a special event the event code polls the serial port for.
    let ev = super::boot_services::new_event(0x0000_0100, None, core::ptr::null_mut(), true);
    let inp = Box::leak(Box::new(sti::Protocol { reset: in_reset, read_key_stroke: in_read_key, wait_for_key: ev as Event }));
    let _ = core::ptr::null::<c_void>();
    (inp, out)
}
