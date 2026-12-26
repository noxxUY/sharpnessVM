//! Which VMs an AI agent is using. One agent drives a VM at a time.

use std::path::Path;

use crate::pipe::{self, Listener};

fn name(dir: &Path) -> String {
    format!("sharpnessvm-agent-{:016x}", crate::stable_hash(dir))
}

/// The right to drive a VM, for as long as this lives. It ends with its process at the latest.
pub struct Claim(#[allow(dead_code)] Listener);

/// `None` if another agent has it.
pub fn claim(dir: &Path) -> Option<Claim> {
    Listener::new(&name(dir)).ok().map(Claim)
}

pub fn is_claimed(dir: &Path) -> bool {
    pipe::names().contains(&name(dir))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_agent_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let first = claim(dir.path()).unwrap();
        assert!(claim(dir.path()).is_none() && is_claimed(dir.path()));
        drop(first);
        assert!(!is_claimed(dir.path()) && claim(dir.path()).is_some());
    }
}
