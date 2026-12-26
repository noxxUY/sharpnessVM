//! Drives a VM through its engine, for tests and measurements:
//! `sharpnessvm-probe <VM directory> [until:<console text> | send:<line> | keys:<names with commas> | text | wait:<ms> | shot:<file.bmp> | type:<text> | chord:<scancodes in hex, e0 first if extended, joined by +> | click:<x>,<y in thousandths> | frames:<ms> | pause | resume | reset | stop]...`
//! It starts the VM if it is off and leaves it as it is at the end.

use std::path::Path;
use std::time::{Duration, Instant};

use engine::client::{self, Event};

/// Scancode (set 1) of a key, and whether it has the `E0` prefix.
fn named_key(name: &str) -> Option<(u8, bool)> {
    const ROWS: [(&str, u8); 4] = [("1234567890", 0x02), ("qwertyuiop", 0x10), ("asdfghjkl", 0x1E), ("zxcvbnm", 0x2C)];
    Some(match name {
        "esc" => (0x01, false),
        "backspace" => (0x0E, false),
        "enter" => (0x1C, false),
        "f2" => (0x3C, false),
        "f9" => (0x43, false),
        "f10" => (0x44, false),
        "f12" => (0x58, false),
        "home" => (0x47, true),
        "up" => (0x48, true),
        "left" => (0x4B, true),
        "right" => (0x4D, true),
        "end" => (0x4F, true),
        "down" => (0x50, true),
        "del" => (0x53, true),
        _ => ROWS.iter().find_map(|(row, first)| Some((first + row.find(name)? as u8, false)))?,
    })
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let t0 = Instant::now();
    let mut session = client::start(Path::new(&args[0]));
    let serial = session.serial_rx.take().unwrap();
    let mut text = String::new();
    let (mut control, mut input, mut display) = (None, None, None);
    let mut hands = None;
    let mut poll = |text: &mut String| {
        for e in session.events.try_iter() {
            match e {
                Event::Ready { control: c, input: i, display: d, ps2, pointer } => {
                    hands = Some((ps2, pointer));
                    println!("{:>7.2?} ready", t0.elapsed());
                    (control, input, display) = (Some(c), Some(i), d);
                }
                Event::Paused(p) => println!("{:>7.2?} paused: {p}", t0.elapsed()),
                Event::Exited(r) => {
                    println!("{:>7.2?} ended: {r:?}", t0.elapsed());
                    std::process::exit(0);
                }
            }
        }
        serial.try_iter().for_each(|b| text.push_str(&String::from_utf8_lossy(&b)));
        (control.clone(), input.clone(), display.clone(), hands.clone())
    };
    while poll(&mut text).0.is_none() {
        std::thread::sleep(Duration::from_millis(2));
    }
    for step in &args[1..] {
        let (what, arg) = step.split_once(':').unwrap_or((step, ""));
        let (control, input, display, hands) = poll(&mut text);
        let (keyboard, pointer) = hands.unwrap();
        let (control, display) = (control.unwrap(), display.unwrap());
        match what {
            "until" => {
                let since = Instant::now();
                while !text.contains(arg) {
                    poll(&mut text);
                    if since.elapsed() > Duration::from_secs(60) {
                        println!("{:>7.2?} no {arg:?}; the console ends with:\n{}", t0.elapsed(), &text[text.floor_char_boundary(text.len().saturating_sub(1500))..]);
                        std::process::exit(1);
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
                let at = text.find(arg).unwrap();
                println!("{:>7.2?} {}", t0.elapsed(), text[at..].lines().next().unwrap_or_default());
                text.drain(..at + arg.len());
            }
            "send" => input.unwrap().push(format!("{arg}\r").as_bytes()),
            "keys" => {
                for name in arg.split(',') {
                    let (code, extended) = named_key(name).unwrap_or_else(|| panic!("what key is {name:?}?"));
                    keyboard.key(code, extended, true);
                    keyboard.key(code, extended, false);
                    std::thread::sleep(Duration::from_millis(40));
                }
            }
            "text" => println!("{}", std::mem::take(&mut text)),
            "wait" => std::thread::sleep(Duration::from_millis(arg.parse().unwrap())),
            "pause" => println!("{:>7.2?} pause: {}", t0.elapsed(), control.pause()),
            "resume" => control.resume(),
            "reset" => control.reset(),
            "stop" => {
                control.stop();
                loop {
                    poll(&mut text);
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
            "frames" => {
                let until = Instant::now() + Duration::from_millis(arg.parse().unwrap());
                let (mut last, mut n, mut buf) = (display.frame(), 0, Vec::new());
                while Instant::now() < until {
                    if display.frame() != last {
                        last = display.frame();
                        n += 1;
                        display.scanout().iter().for_each(|s| assert!(s.copy_packed(&mut buf)));
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                println!("{:>7.2?} {n} frames in {arg} ms, drawn by {:?}", t0.elapsed(), display.accelerator());
            }
            "shot" => {
                let mut px = Vec::new();
                let Some(s) = display.scanout().filter(|s| s.copy_packed(&mut px)) else {
                    println!("{:>7.2?} no picture", t0.elapsed());
                    continue;
                };
                // BMP, 32 bits, top row first.
                let mut out = b"BM".to_vec();
                for v in [54 + px.len() as u32, 0, 54, 40, s.mode.width, (s.mode.height as i32).wrapping_neg() as u32, 1 | 32 << 16, 0, 0, 0, 0, 0, 0] {
                    out.extend(v.to_le_bytes());
                }
                out.extend(px);
                std::fs::write(arg, out).unwrap();
                println!("{:>7.2?} {arg}", t0.elapsed());
            }
            "type" => {
                for c in arg.chars() {
                    let (code, shift) = scancode(c).unwrap_or_else(|| panic!("no key for {c:?}"));
                    if shift {
                        keyboard.key(0x2A, false, true);
                    }
                    press(&keyboard, &[(code, false)]);
                    if shift {
                        keyboard.key(0x2A, false, false);
                    }
                }
            }
            "chord" => {
                let key = |k: &str| u16::from_str_radix(k, 16).map(|v| (v as u8, v >> 8 == 0xE0)).unwrap();
                press(&keyboard, &arg.split('+').map(key).collect::<Vec<_>>());
            }
            "click" => {
                let (x, y) = arg.split_once(',').unwrap();
                let at = |v: &str| v.parse::<u32>().unwrap() * 32767 / 1000;
                let pointer = pointer.expect("no pointer");
                pointer.abs(at(x), at(y));
                std::thread::sleep(Duration::from_millis(100));
                pointer.buttons(1);
                std::thread::sleep(Duration::from_millis(60));
                pointer.buttons(0);
            }
            _ => panic!("what is {step:?}?"),
        }
    }
}

fn press(keyboard: &client::Keyboard, keys: &[(u8, bool)]) {
    for (code, extended) in keys {
        keyboard.key(*code, *extended, true);
    }
    std::thread::sleep(Duration::from_millis(30));
    for (code, extended) in keys.iter().rev() {
        keyboard.key(*code, *extended, false);
    }
    std::thread::sleep(Duration::from_millis(30));
}

/// Set 1 scancode of a character on a US keyboard, and whether it needs Shift.
fn scancode(c: char) -> Option<(u8, bool)> {
    const ROWS: [(u8, &str, &str); 4] = [
        (0x02, "1234567890-=", "!@#$%^&*()_+"),
        (0x10, "qwertyuiop[]", "QWERTYUIOP{}"),
        (0x1E, "asdfghjkl;'`", "ASDFGHJKL:\"~"),
        (0x2B, "\\zxcvbnm,./", "|ZXCVBNM<>?"),
    ];
    match c {
        ' ' => return Some((0x39, false)),
        '\n' => return Some((0x1C, false)),
        _ => {}
    }
    ROWS.iter().find_map(|(first, plain, shifted)| {
        let find = |row: &str| row.chars().position(|x| x == c).map(|i| first + i as u8);
        find(plain).map(|k| (k, false)).or_else(|| find(shifted).map(|k| (k, true)))
    })
}
