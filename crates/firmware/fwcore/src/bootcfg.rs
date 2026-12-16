//! Parser for `\sharpnessvm\boot.toml`: a tiny TOML subset
//! (comments, `key = "string" | integer | true/false`, top-level keys and `[[entry]]` tables).
use alloc::string::{String, ToString};
use alloc::vec::Vec;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub title: String,
    pub kernel: String,
    pub initrd: Option<String>,
    pub cmdline: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BootConfig {
    pub timeout_ms: Option<u32>,
    pub default: Option<String>,
    pub entries: Vec<Entry>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ParseError {
    pub line: usize,
    pub msg: &'static str,
}

enum Value {
    Str(String),
    Int(i64),
    Bool(#[allow(dead_code)] bool),
}

fn parse_value(s: &str) -> Result<Value, &'static str> {
    let s = s.trim();
    if let Some(rest) = s.strip_prefix('"') {
        let mut out = String::new();
        let mut it = rest.chars();
        loop {
            match it.next() {
                None => return Err("unterminated string"),
                Some('"') => {
                    let tail: String = it.collect();
                    let t = tail.trim();
                    return if t.is_empty() || t.starts_with('#') { Ok(Value::Str(out)) } else { Err("trailing characters") };
                }
                Some('\\') => match it.next() {
                    Some('\\') => out.push('\\'),
                    Some('"') => out.push('"'),
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    // Lenient: DOS-style paths (single backslashes) keep them.
                    Some(c) => {
                        out.push(char::from(92u8));
                        out.push(c);
                    }
                    None => return Err("unterminated string"),
                },
                Some(c) => out.push(c),
            }
        }
    }
    if let Some(rest) = s.strip_prefix('\'') {
        // Literal string: no escapes.
        let end = rest.find('\'').ok_or("unterminated string")?;
        return Ok(Value::Str(rest[..end].to_string()));
    }
    let bare = s.split('#').next().unwrap_or("").trim();
    match bare {
        "true" => Ok(Value::Bool(true)),
        "false" => Ok(Value::Bool(false)),
        _ => bare.replace('_', "").parse::<i64>().map(Value::Int).map_err(|_| "bad value"),
    }
}

pub fn parse(text: &str) -> Result<BootConfig, ParseError> {
    let mut cfg = BootConfig::default();
    let mut in_entry = false;
    for (i, raw) in text.lines().enumerate() {
        let line = i + 1;
        let err = |msg| ParseError { line, msg };
        let l = raw.trim().trim_start_matches('\u{feff}');
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        if l.starts_with('[') {
            if l.split('#').next().unwrap().trim() == "[[entry]]" {
                cfg.entries.push(Entry::default());
                in_entry = true;
                continue;
            }
            return Err(err("unknown table"));
        }
        let (k, v) = l.split_once('=').ok_or_else(|| err("expected key = value"))?;
        let key = k.trim();
        let val = parse_value(v).map_err(err)?;
        match (in_entry, key, val) {
            (false, "timeout_ms", Value::Int(n)) if (0..=u32::MAX as i64).contains(&n) => cfg.timeout_ms = Some(n as u32),
            (false, "default", Value::Str(s)) => cfg.default = Some(s),
            (true, key, val) => {
                let e = cfg.entries.last_mut().unwrap();
                match (key, val) {
                    ("name", Value::Str(s)) => e.name = s,
                    ("title", Value::Str(s)) => e.title = s,
                    ("kernel", Value::Str(s)) => e.kernel = s,
                    ("initrd", Value::Str(s)) => e.initrd = Some(s),
                    ("cmdline", Value::Str(s)) => e.cmdline = s,
                    ("name" | "title" | "kernel" | "initrd" | "cmdline", _) => return Err(err("expected a string")),
                    _ => {} // unknown keys are ignored
                }
            }
            (false, "timeout_ms" | "default", _) => return Err(err("wrong value type")),
            _ => {}
        }
    }
    for e in &mut cfg.entries {
        if e.title.is_empty() {
            e.title = e.name.clone();
        }
    }
    Ok(cfg)
}

impl BootConfig {
    /// Index of the default entry (by `default = "<name>"`, else the first).
    pub fn default_index(&self) -> usize {
        self.default
            .as_ref()
            .and_then(|d| self.entries.iter().position(|e| &e.name == d))
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
timeout_ms = 3000
default = "alpine"

[[entry]]
name = "alpine"
title = "Alpine Linux (virt)"
kernel = "\\alpine\\vmlinuz-virt"
initrd = "\\alpine\\initramfs-virt"
cmdline = "console=ttyS0 modules=virtio_pci,virtio_blk"  # trailing comment

[[entry]]
name = "other"
kernel = '\other\vmlinuz'
future_key = 7
"#;

    #[test]
    fn parses_sample() {
        let c = parse(SAMPLE).unwrap();
        assert_eq!(c.timeout_ms, Some(3000));
        assert_eq!(c.entries.len(), 2);
        assert_eq!(c.entries[0].kernel, "\\alpine\\vmlinuz-virt");
        assert_eq!(c.entries[0].cmdline, "console=ttyS0 modules=virtio_pci,virtio_blk");
        assert_eq!(c.entries[1].title, "other");
        assert_eq!(c.entries[1].kernel, "\\other\\vmlinuz");
        assert_eq!(c.entries[1].initrd, None);
        assert_eq!(c.default_index(), 0);
    }

    #[test]
    fn single_backslashes_are_kept() {
        let c = parse(r#"[[entry]]
kernel = "lpine\k""#).unwrap();
        assert_eq!(c.entries[0].kernel, r"lpine\k");
    }

    #[test]
    fn errors_have_line_numbers() {
        assert_eq!(parse("timeout_ms = abc").unwrap_err(), ParseError { line: 1, msg: "bad value" });
        assert_eq!(parse("\n[x]").unwrap_err().line, 2);
        assert!(parse("[[entry]]\nname = 5").is_err());
    }
}
