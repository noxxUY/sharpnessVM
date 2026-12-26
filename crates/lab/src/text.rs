//! Text from the guest, made safe to show.

use serde_json::Value;

use crate::proto::{MAX_TEXT, clip};

/// Characters that do not show or that change how the ones around them show.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
            | '\u{fe00}'..='\u{fe0f}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e0fff}')
}

/// One line, of limited length, where what does not show is written as `\u{…}`.
pub fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(MAX_TEXT));
    for c in text.chars() {
        if out.len() > MAX_TEXT {
            break;
        }
        if hidden(c) { out.extend(c.escape_unicode()) } else { out.push(c) }
    }
    clip(out, MAX_TEXT)
}

/// A JSON value from outside with its texts clean, cut at some depth and number of elements.
pub fn clean_json(value: &Value) -> Value {
    fn go(v: &Value, depth: u32, left: &mut u32) -> Value {
        if depth == 0 || *left == 0 {
            return Value::String("…".into());
        }
        *left -= 1;
        match v {
            Value::String(s) => Value::String(clean(s)),
            Value::Array(a) => Value::Array(a.iter().take(64).map(|v| go(v, depth - 1, left)).collect()),
            Value::Object(o) => Value::Object(o.iter().take(64).map(|(k, v)| (clean(k), go(v, depth - 1, left))).collect()),
            _ => v.clone(),
        }
    }
    go(value, 6, &mut 256)
}

/// The text as Markdown code, which nothing inside can end. What is already clean has no line breaks.
pub fn code(text: &str) -> String {
    if text.is_empty() {
        return "(empty)".into();
    }
    let text = clean(text).replace('`', "\\u{60}");
    format!("`{}`", clip(text, 400))
}

/// `2026-12-26T05:09:00.123Z` for microseconds since 1970.
pub fn time(us: u64) -> String {
    let (secs, ms) = (us / 1_000_000, us / 1000 % 1000);
    let (days, s) = ((secs / 86_400) as i64, secs % 86_400);
    // Days to a date, from Howard Hinnant's `civil_from_days`.
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (day, month) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let year = yoe + era * 400 + (month <= 2) as i64;
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{ms:03}Z", s / 3600, s / 60 % 60, s % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_gets_out_of_the_code() {
        assert_eq!(code("a`b\n# Title\u{202e}x"), r"`a\u{60}b\u{a}# Title\u{202e}x`");
        assert_eq!(clean("ñandú 漢字"), "ñandú 漢字");
        assert!(clean(&"\u{202e}".repeat(100_000)).len() <= MAX_TEXT + 3);
        let deep = (0..100).fold(Value::Null, |v, _| serde_json::json!([v, "x".repeat(100)]));
        assert!(clean_json(&deep).to_string().len() < 1000);
        let wide = Value::Array(vec![serde_json::json!([[1, 2], [3, 4]]); 5000]);
        assert!(clean_json(&wide).to_string().len() < 4000);
    }

    #[test]
    fn dates() {
        assert_eq!(time(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(time(951_827_696_789_000), "2000-02-29T12:34:56.789Z");
        time(u64::MAX);
    }
}
