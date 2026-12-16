//! Serial text boot menu: arrow keys / number + Enter, with a timeout.
use crate::console;
use crate::time::now_us;
use alloc::string::String;
use alloc::vec::Vec;

pub struct Item {
    pub title: String,
}

fn draw(items: &[Item], sel: usize, remaining_ms: Option<u64>) {
    crate::println!();
    crate::println!("  SharpnessVM boot menu");
    crate::println!("  ---------------------");
    for (i, it) in items.iter().enumerate() {
        crate::println!("  {} {}) {}", if i == sel { ">" } else { " " }, i + 1, it.title);
    }
    crate::println!();
    match remaining_ms {
        Some(ms) => crate::println!("  Use arrows or a number + Enter. Booting entry {} in {} s...", sel + 1, ms.div_ceil(1000)),
        None => crate::println!("  Use arrows or a number + Enter."),
    }
}

/// Returns the chosen index. `timeout_ms == 0` selects `default` immediately.
pub fn choose(items: &[Item], default: usize, timeout_ms: u32) -> usize {
    if items.len() <= 1 || timeout_ms == 0 {
        return default.min(items.len().saturating_sub(1));
    }
    let mut sel = default;
    let mut deadline = Some(now_us() + timeout_ms as u64 * 1000);
    let mut last_sec = u64::MAX;
    let mut num: Option<usize> = None;
    let mut esc: Vec<u8> = Vec::new();
    draw(items, sel, deadline.map(|_| timeout_ms as u64));
    loop {
        let now = now_us();
        if let Some(d) = deadline {
            if now >= d {
                crate::println!("  timeout, booting entry {}", sel + 1);
                return sel;
            }
            let secs = (d - now).div_ceil(1_000_000);
            if secs != last_sec && last_sec != u64::MAX {
                crate::println!("  {} s...", secs);
            }
            last_sec = secs;
        }
        let Some(c) = console::try_getc() else {
            core::hint::spin_loop();
            continue;
        };
        deadline = None; // any key cancels the countdown
        if !esc.is_empty() || c == 0x1B {
            esc.push(c);
            if esc.len() >= 3 {
                match esc[2] {
                    b'A' if sel > 0 => sel -= 1,
                    b'B' if sel + 1 < items.len() => sel += 1,
                    _ => {}
                }
                esc.clear();
                draw(items, sel, None);
            }
            continue;
        }
        match c {
            b'\r' | b'\n' => {
                if let Some(n) = num.take() {
                    if (1..=items.len()).contains(&n) {
                        sel = n - 1;
                    }
                }
                return sel;
            }
            b'0'..=b'9' => {
                let n = num.unwrap_or(0) * 10 + (c - b'0') as usize;
                num = Some(n);
                console::putc(c);
                if n >= 1 && n <= items.len() && n * 10 > items.len() {
                    sel = n - 1; // unambiguous: the next digit could not be valid
                }
            }
            0x7F | 0x08 => num = None,
            _ => {}
        }
    }
}
