//! `--inject-keys`: a test hook that types on the guest's PS/2 keyboard (scancode set 1).

use std::time::Duration;

use devices::VmControl;
use devices::i8042::Ps2Input;
use devices::virtio::input::{ABS_MAX, PointerInput};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Wait(Duration),
    /// Press and release one key: make code, `E0` prefix.
    Key(u8, bool),
    /// Several keys held together, e.g. `win+r`.
    Chord(Vec<(u8, bool)>),
    /// Pointer position in thousandths of the screen.
    Move(u32, u32),
    Click(u8),
}

fn key(name: &str) -> Option<(u8, bool)> {
    Some(match name {
        "esc" => (0x01, false),
        "backspace" => (0x0E, false),
        "tab" => (0x0F, false),
        "enter" => (0x1C, false),
        "space" => (0x39, false),
        "up" => (0x48, true),
        "down" => (0x50, true),
        "left" => (0x4B, true),
        "right" => (0x4D, true),
        "home" => (0x47, true),
        "end" => (0x4F, true),
        "win" => (0x5B, true),
        "ctrl" => (0x1D, false),
        "alt" => (0x38, false),
        "shift" => (0x2A, false),
        "del" => (0x53, true),
        "f4" => (0x3E, false),
        "minus" => (0x0C, false),
        "comma" => (0x33, false),
        "dot" => (0x34, false),
        "slash" => (0x35, false),
        "backslash" => (0x2B, false),
        "semicolon" => (0x27, false),
        "quote" => (0x28, false),
        "0" => (0x0B, false),
        d if d.len() == 1 && d.as_bytes()[0].is_ascii_digit() => (0x02 + (d.as_bytes()[0] - b'1'), false),
        l if l.len() == 1 && l.as_bytes()[0].is_ascii_lowercase() => {
            // Letters on a US keyboard: three rows.
            const ROWS: [(&str, u8); 3] = [("qwertyuiop", 0x10), ("asdfghjkl", 0x1E), ("zxcvbnm", 0x2C)];
            let c = l.chars().next()?;
            let (row, base) = ROWS.iter().find(|(r, _)| r.contains(c)).map(|(r, b)| (r, *b))?;
            (base + row.find(c)? as u8, false)
        }
        _ => return None,
    })
}

/// The steps of one `--inject-keys` value (a newtype: clap would read a bare `Vec` as repeated values).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Steps(pub Vec<Step>);

pub fn parse(spec: &str) -> Result<Steps, String> {
    spec.split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(|t| {
            if let Some(ms) = t.strip_prefix("wait:") {
                return ms.parse::<u64>().map(|ms| Step::Wait(Duration::from_millis(ms))).map_err(|_| format!("bad wait step '{t}'"));
            }
            if let Some(at) = t.strip_prefix("move:") {
                let xy = at.split_once(':').and_then(|(x, y)| Some((x.parse().ok()?, y.parse().ok()?)));
                return xy.map(|(x, y)| Step::Move(x, y)).ok_or_else(|| format!("bad move step '{t}'"));
            }
            match t {
                "click" => return Ok(Step::Click(1)),
                "rightclick" => return Ok(Step::Click(2)),
                _ if t.contains('+') => {
                    let keys: Option<Vec<_>> = t.split('+').map(key).collect();
                    return keys.map(Step::Chord).ok_or_else(|| format!("unknown key in '{t}'"));
                }
                _ => {}
            }
            key(t).map(|(c, e)| Step::Key(c, e)).ok_or_else(|| format!("unknown key '{t}'"))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Steps)
}

/// Runs the steps (a short pause between keys so a polling reader sees each one).
pub fn run(steps: Steps, ps2: &Ps2Input, pointer: Option<&PointerInput>, control: &VmControl) {
    for step in steps.0 {
        if control.is_stopped() {
            return;
        }
        match step {
            Step::Wait(d) => std::thread::sleep(d),
            Step::Key(code, extended) => {
                ps2.key(code, extended, true);
                std::thread::sleep(Duration::from_millis(40));
                ps2.key(code, extended, false);
                std::thread::sleep(Duration::from_millis(160));
            }
            Step::Chord(keys) => {
                keys.iter().for_each(|&(code, extended)| ps2.key(code, extended, true));
                std::thread::sleep(Duration::from_millis(60));
                keys.iter().rev().for_each(|&(code, extended)| ps2.key(code, extended, false));
                std::thread::sleep(Duration::from_millis(160));
            }
            Step::Move(x, y) => {
                if let Some(p) = pointer {
                    p.abs(x * ABS_MAX / 1000, y * ABS_MAX / 1000);
                }
            }
            Step::Click(button) => {
                if let Some(p) = pointer {
                    std::thread::sleep(Duration::from_millis(100));
                    p.buttons(button);
                    std::thread::sleep(Duration::from_millis(60));
                    p.buttons(0);
                    std::thread::sleep(Duration::from_millis(160));
                }
            }
        }
    }
}

/// `--remote`: runs every line of steps that gets appended to a file, until the VM ends.
pub fn follow(path: &std::path::Path, ps2: &Ps2Input, pointer: Option<&PointerInput>, control: &VmControl) {
    let lines = || std::fs::read_to_string(path).unwrap_or_default();
    let mut done = lines().len();
    while !control.is_stopped() {
        std::thread::sleep(Duration::from_millis(200));
        let text = lines();
        let Some(end) = text.get(done..).and_then(|new| new.rfind('\n')).map(|i| done + i + 1) else { continue };
        for line in text[done..end].lines() {
            match parse(line) {
                Ok(steps) => run(steps, ps2, pointer, control),
                Err(e) => eprintln!("[sharpnessvm] remote: {e}"),
            }
        }
        done = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_waits_and_keys() {
        let s = parse("wait:1500, down,enter ,2,a,z,m").unwrap();
        assert_eq!(
            s.0,
            [
                Step::Wait(Duration::from_millis(1500)),
                Step::Key(0x50, true),
                Step::Key(0x1C, false),
                Step::Key(0x03, false),
                Step::Key(0x1E, false),
                Step::Key(0x2C, false),
                Step::Key(0x32, false),
            ]
        );
        assert_eq!(parse("0").unwrap().0, [Step::Key(0x0B, false)]);
        let win_r = Step::Chord(vec![(0x5B, true), (0x13, false)]);
        assert_eq!(parse("win+r,move:500:20,click").unwrap().0, [win_r, Step::Move(500, 20), Step::Click(1)]);
        assert!(parse("win+f13").is_err() && parse("move:5").is_err());
        assert!(parse("wait:x").is_err());
        assert!(parse("f13").is_err());
    }
}
