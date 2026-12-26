//! What the firmware shows on the screen and on the serial console while nothing has booted, and the keys for it.
//! The looks and the logic are in `fwcore::setup`.
use crate::console;
use crate::efi::gop;
use crate::port::{Global, inb, outb, outw, rdtsc};
use crate::time::now_us;
use alloc::string::String;
use fwcore::canvas::Canvas;
use fwcore::menukeys::{Key, MenuState, Outcome, SerialDecoder};
use fwcore::settings::{Host, Settings};
use fwcore::setup::{self, Action, Entry, Info, Setup};
use i18n::firmware::tr;

/// Seconds between a lone `ESC` byte and deciding that it was the key.
const ESC_US: u64 = 50_000;

/// The picture and the framebuffer it goes to.
struct Screen {
    canvas: Canvas,
    base: *mut u32,
    /// Pixels (not bytes) per row.
    stride: usize,
}

static SCREEN: Global<Option<Screen>> = Global::new(None);

/// Draws on the screen, if there is one.
fn show(draw: impl FnOnce(&mut Canvas)) {
    let slot = SCREEN.get();
    if slot.is_none() {
        let Some((base, w, h, stride_bytes)) = gop::framebuffer() else { return };
        *slot = Some(Screen { canvas: Canvas::new(w as usize, h as usize), base: base as *mut u32, stride: stride_bytes as usize / 4 });
    }
    let Some(s) = slot else { return };
    draw(&mut s.canvas);
    for (y, row) in s.canvas.pixels.chunks_exact(s.canvas.width).enumerate() {
        unsafe { core::ptr::copy_nonoverlapping(row.as_ptr(), s.base.add(y * s.stride), row.len()) };
    }
}

/// Gives back the memory of the picture before something boots.
pub fn finish() {
    *SCREEN.get() = None;
}

struct Keys {
    ps2: bool,
    serial: SerialDecoder,
    last_byte: u64,
}

impl Keys {
    fn new() -> Self {
        Self { ps2: crate::ps2::present(), serial: SerialDecoder::default(), last_byte: 0 }
    }

    fn poll(&mut self) -> Option<Key> {
        if let Some(k) = if self.ps2 { crate::ps2::poll() } else { None } {
            return Some(k);
        }
        match console::try_getc() {
            Some(c) => {
                self.last_byte = now_us();
                self.serial.feed(c)
            }
            None if self.serial.pending() && now_us() - self.last_byte > ESC_US => self.serial.give_up(),
            None => None,
        }
    }

    fn wait(&mut self) -> Key {
        loop {
            now_us(); // the timer wraps around if nobody looks
            if let Some(k) = self.poll() {
                return k;
            }
            core::hint::spin_loop();
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Start {
    Normal,
    Setup,
    Menu,
}

/// The logo, for `ms`. F2 and F12 ask for something else, any other key goes on.
pub fn logo(ms: u32) -> Start {
    show(|c| setup::draw_logo(c, true));
    crate::println!("  F2 setup, F12 boot menu");
    let mut keys = Keys::new();
    let end = now_us() + ms as u64 * 1000;
    let start = loop {
        match keys.poll() {
            Some(Key::F2 | Key::Del) => break Start::Setup,
            Some(Key::F12) => break Start::Menu,
            Some(Key::Enter | Key::Esc) => break Start::Normal,
            _ if now_us() >= end => break Start::Normal,
            _ => core::hint::spin_loop(),
        }
    };
    show(|c| setup::draw_logo(c, false));
    start
}

fn menu_text(items: &[Entry], sel: usize, left: Option<u64>) {
    crate::println!();
    crate::println!("  SharpnessVM boot menu");
    crate::println!("  ---------------------");
    for (i, it) in items.iter().enumerate() {
        crate::println!("  {} {}) {}", if i == sel { ">" } else { " " }, i + 1, it.title);
    }
    crate::println!();
    match left {
        Some(s) => crate::println!("  Use arrows or a number + Enter. Booting entry {} in {s} s...", sel + 1),
        None => crate::println!("  Use arrows or a number + Enter."),
    }
}

/// The boot menu. `None` in `timeout_ms` waits for ever. Returns `None` if the setup was asked for.
pub fn menu(items: &[Entry], default: usize, timeout_ms: Option<u32>, has_setup: bool) -> Option<usize> {
    let mut st = MenuState::new(items.len(), default);
    let mut keys = Keys::new();
    let mut end = timeout_ms.map(|ms| now_us() + ms as u64 * 1000);
    let mut shown = timeout_ms.map(|ms| (ms as u64).div_ceil(1000));
    menu_text(items, st.sel, shown);
    show(|c| setup::draw_menu(c, items, st.sel, shown, None, has_setup));
    loop {
        let now = now_us();
        if let Some(e) = end {
            if now >= e {
                crate::println!("  timeout, booting entry {}", st.sel + 1);
                return Some(st.sel);
            }
            let left = Some((e - now).div_ceil(1_000_000));
            if left != shown {
                shown = left;
                crate::println!("  {} s...", left.unwrap_or(0));
                show(|c| setup::draw_menu(c, items, st.sel, shown, None, has_setup));
            }
        }
        let Some(key) = keys.poll() else {
            core::hint::spin_loop();
            continue;
        };
        if key == Key::F2 && has_setup {
            return None;
        }
        let counting = end.take().is_some(); // any key stops the countdown
        shown = None;
        match st.key(key) {
            Outcome::Boot(i) => return Some(i),
            Outcome::Changed => menu_text(items, st.sel, None),
            Outcome::Idle if !counting => continue,
            Outcome::Idle => {}
        }
        show(|c| setup::draw_menu(c, items, st.sel, None, st.typed, has_setup));
    }
}

/// Says something and waits for one of `keys`.
pub fn notice(title: &str, text: &str, hints: &[(&str, &str)], keys: &[Key]) -> Key {
    crate::println!("\n  {title}\n  {text}");
    hints.iter().for_each(|(k, what)| crate::println!("  {k}: {what}"));
    show(|c| setup::draw_notice(c, title, text, hints));
    let mut input = Keys::new();
    loop {
        let k = input.wait();
        if keys.contains(&k) {
            return k;
        }
    }
}

/// Does not return until the password is right; after three tries the machine has to be turned on again.
pub fn ask_password(stored: &str) {
    let mut keys = Keys::new();
    let mut error = "";
    for _ in 0..3 {
        let mut typed = String::new();
        crate::println!("\n  Password:");
        loop {
            show(|c| setup::draw_password(c, typed.chars().count(), error));
            match keys.wait() {
                Key::Enter => break,
                Key::Backspace => drop(typed.pop()),
                Key::Del | Key::Esc => typed.clear(),
                Key::Digit(d) if typed.len() < 64 => typed.push((b'0' + d) as char),
                Key::Char(c) if typed.len() < 64 => typed.push(c),
                _ => {}
            }
        }
        if fwcore::password::check(stored, &typed) {
            return;
        }
        error = tr("No es esa.");
        crate::println!("  wrong password");
    }
    notice(tr("Contraseña incorrecta"), tr("Fueron tres intentos. Reiniciá la máquina para volver a probar."), &[(tr("Enter"), tr("Reiniciar"))], &[Key::Enter]);
    reset()
}

pub fn reset() -> ! {
    outb(0xCF9, 0x06);
    outb(0xCF9, 0x0E);
    crate::port::halt_forever()
}

fn power_off() -> ! {
    outw(0x604, 5 << 10 | 1 << 13);
    crate::port::halt_forever()
}

pub fn cpu_name() -> (String, bool) {
    use core::arch::x86_64::__cpuid;
    let amd = __cpuid(0).ebx.to_le_bytes() == *b"Auth";
    let mut name = alloc::vec::Vec::new();
    for leaf in 0x8000_0002..=0x8000_0004 {
        let r = __cpuid(leaf);
        name.extend([r.eax, r.ebx, r.ecx, r.edx].iter().flat_map(|v| v.to_le_bytes()));
    }
    let name = String::from_utf8_lossy(&name);
    (name.trim_matches(|c| c == '\0' || c == ' ').into(), amd)
}

/// Only has to be different each time; what is kept secret is the password.
fn salt() -> [u8; 16] {
    let mix = |v: u64| (v ^ v >> 29).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    let a = mix(rdtsc() ^ inb(0x40) as u64);
    let b = mix(a ^ rdtsc());
    let mut s = [0; 16];
    s[..8].copy_from_slice(&a.to_le_bytes());
    s[8..].copy_from_slice(&b.to_le_bytes());
    s
}

fn rtc() -> i64 {
    let n = crate::time::rtc_now();
    setup::days(n.year as i64, n.month as i64, n.day as i64) * 86_400 + n.hour as i64 * 3600 + n.minute as i64 * 60 + n.second as i64
}

/// Runs the setup utility. `hash` calculates the hash of an entry's program. Returns the entry to boot now, or `None`
/// to go on as usual.
pub fn setup(settings: &Settings, host: &Host, entries: &[Entry], default: usize, mut hash: impl FnMut(usize) -> Option<[u8; 32]>) -> Option<usize> {
    let (cpu, amd) = cpu_name();
    let info = Info { version: env!("CARGO_PKG_VERSION").into(), cpu, amd, revoked: fwcore::secureboot::revoked_count() };
    let mut s = Setup::new(settings.clone(), host.clone(), info, entries.to_vec(), default, salt());
    s.set_clock(rtc());
    if !host.notice.is_empty() {
        s.message(tr("Aviso"), &host.notice);
    }
    let mut keys = Keys::new();
    let mut looked = now_us();
    crate::print!("{}", s.text(true));
    show(|c| s.draw(c));
    loop {
        let now = now_us();
        if now - looked > 100_000 {
            looked = now;
            if s.set_clock(rtc()) {
                show(|c| s.draw(c));
            }
        }
        let Some(k) = keys.poll() else {
            core::hint::spin_loop();
            continue;
        };
        let page = s.page();
        match s.key(k) {
            Action::None => {}
            Action::Leave => return None,
            Action::Boot(i) => return Some(i),
            Action::Trust(i) => {
                let h = hash(i);
                s.trust(i, h);
            }
            Action::Save => match crate::fwcfg::save_settings(&fwcore::settings::encode(&s.settings, host)) {
                Ok(()) => {
                    crate::println!("  settings saved, starting again");
                    reset()
                }
                Err(e) => s.message(tr("No se pudo guardar"), &e),
            },
            Action::Reset => reset(),
            Action::PowerOff => power_off(),
        }
        show(|c| s.draw(c));
        crate::print!("{}", s.text(page != s.page()));
    }
}
