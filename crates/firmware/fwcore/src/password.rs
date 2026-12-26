//! The password of the setup utility: kept as `salt:hash`, never as text.

use crate::settings::{hex, unhex};
use alloc::format;
use alloc::string::String;
use sha2::{Digest, Sha256};

/// Makes guessing from a copy of `vm.toml` slower; typing it once is still instant.
const ROUNDS: u32 = 20_000;

fn digest(salt: &[u8; 16], text: &str) -> [u8; 32] {
    let mut h: [u8; 32] = Sha256::new().chain_update(salt).chain_update(text.as_bytes()).finalize().into();
    for _ in 1..ROUNDS {
        h = Sha256::new().chain_update(h).chain_update(salt).chain_update(text.as_bytes()).finalize().into();
    }
    h
}

pub fn make(text: &str, salt: [u8; 16]) -> String {
    format!("{}:{}", hex(&salt), hex(&digest(&salt, text)))
}

/// Whether `stored` looks like something [`make`] made.
pub fn is_valid(stored: &str) -> bool {
    stored.split_once(':').is_some_and(|(s, h)| unhex::<16>(s).is_some() && unhex::<32>(h).is_some())
}

pub fn check(stored: &str, text: &str) -> bool {
    let Some((s, h)) = stored.split_once(':') else { return false };
    let (Some(salt), Some(want)) = (unhex::<16>(s), unhex::<32>(h)) else { return false };
    digest(&salt, text).iter().zip(want).fold(0, |d, (a, b)| d | (a ^ b)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_right_one_opens() {
        let p = make("abc 123", [7; 16]);
        assert!(is_valid(&p) && check(&p, "abc 123"));
        assert!(!check(&p, "abc 12") && !check("", "") && !check("zz:zz", "") && !is_valid("abc"));
        assert_ne!(p, make("abc 123", [8; 16]));
    }
}
