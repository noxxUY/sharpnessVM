//! Drives a VM through its engine, for tests and measurements:
//! `sharpnessvm-probe <VM directory> [until:<console text> | send:<line> | keys:<names with commas> | text | wait:<ms> | shot:<file.bmp> | frames:<ms> | pause | resume | reset | stop]...`
//! It starts the VM if it is off and leaves it as it is at the end.

use std::path::Path;
use std::time::{Duration, Instant};

use engine::client::{self, Event};

/// Scancode (set 1) of a key, and whether it has the `E0` prefix.
fn scancode(name: &str) -> Option<(u8, bool)> {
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
    let keyboard = std::cell::RefCell::new(None);
    let mut poll = |text: &mut String| {
        for e in session.events.try_iter() {
            match e {
                Event::Ready { control: c, input: i, display: d, ps2, .. } => {
                    *keyboard.borrow_mut() = Some(ps2);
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
        (control.clone(), input.clone(), display.clone())
    };
    while poll(&mut text).0.is_none() {
        std::thread::sleep(Duration::from_millis(2));
    }
    for step in &args[1..] {
        let (what, arg) = step.split_once(':').unwrap_or((step, ""));
        let (control, input, display) = poll(&mut text);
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
                    let (code, extended) = scancode(name).unwrap_or_else(|| panic!("what key is {name:?}?"));
                    let ps2 = keyboard.borrow();
                    let ps2 = ps2.as_ref().unwrap();
                    ps2.key(code, extended, true);
                    ps2.key(code, extended, false);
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
            _ => panic!("what is {step:?}?"),
        }
    }
}
