//! `--inject-keys`: a test hook that types on the guest's PS/2 keyboard (scancode set 1).

use std::sync::Arc;
use std::time::Duration;

use devices::VmControl;
use devices::i8042::Ps2Input;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Wait(Duration),
    /// Press and release one key: make code, `E0` prefix.
    Key(u8, bool),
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
            key(t).map(|(c, e)| Step::Key(c, e)).ok_or_else(|| format!("unknown key '{t}'"))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Steps)
}

/// Runs the steps (a short pause between keys so a polling reader sees each one).
pub fn run(steps: Steps, ps2: Ps2Input, control: Arc<VmControl>) {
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
        }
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
        assert!(parse("wait:x").is_err());
        assert!(parse("f13").is_err());
    }
}
