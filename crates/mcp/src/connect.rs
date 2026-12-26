//! Tells the programs people use agents with about this server. Only on the user's request.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

const NAME: &str = "sharpnessvm";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Program {
    Claude,
    Codex,
    Cursor,
}

impl Program {
    pub const ALL: [Program; 3] = [Program::Claude, Program::Codex, Program::Cursor];

    pub fn name(self) -> &'static str {
        ["Claude Code", "Codex", "Cursor"][self as usize]
    }

    fn key(self) -> &'static str {
        ["claude", "codex", "cursor"][self as usize]
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.key() == key)
    }

    pub fn is_installed(self) -> bool {
        match self {
            Program::Cursor => home().join(".cursor").is_dir(),
            _ => find(self.key()).is_some(),
        }
    }

    /// Whether its configuration names this server.
    pub fn is_connected(self) -> bool {
        let text = |p: PathBuf| std::fs::read_to_string(p).unwrap_or_default();
        let listed = |json: String| serde_json::from_str::<Value>(&json).is_ok_and(|v| v["mcpServers"][NAME].is_object());
        match self {
            Program::Claude => {
                let dir = std::env::var_os("CLAUDE_CONFIG_DIR").map_or_else(home, PathBuf::from);
                listed(text(dir.join(".claude.json")))
            }
            Program::Codex => {
                let dir = std::env::var_os("CODEX_HOME").map_or_else(|| home().join(".codex"), PathBuf::from);
                text(dir.join("config.toml")).lines().any(|l| l.trim() == format!("[mcp_servers.{NAME}]"))
            }
            Program::Cursor => listed(text(home().join(".cursor").join("mcp.json"))),
        }
    }

    /// Adds this server to the program, for all its projects, with the VMs in `vms`. Replaces an earlier entry.
    pub fn connect(self, vms: &Path) -> Result<()> {
        let server = engine::launch::sibling("sharpnessvm-mcp.exe")?;
        let vms = std::path::absolute(vms)?;
        let command = [server.to_string_lossy().into_owned(), "--home".into(), vms.to_string_lossy().into_owned()];
        match self {
            Program::Claude => {
                // It refuses a name that exists. The first one of all has nothing to remove, which is fine.
                let _ = self.run(&["mcp", "remove", "--scope", "user", NAME], &[]);
                self.run(&["mcp", "add", "--scope", "user", NAME, "--"], &command)
            }
            Program::Codex => self.run(&["mcp", "add", NAME, "--"], &command),
            Program::Cursor => {
                let dir = home().join(".cursor");
                ensure!(dir.is_dir(), "Cursor is not installed");
                let path = dir.join("mcp.json");
                let old = if path.exists() { std::fs::read_to_string(&path)? } else { String::new() };
                let new = with_server(&old, &command).with_context(|| path.display().to_string())?;
                Ok(library::write_atomic(&path, new.as_bytes())?)
            }
        }
    }

    fn run(self, args: &[&str], command: &[String]) -> Result<()> {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let program = find(self.key()).with_context(|| format!("{} is not installed", self.name()))?;
        let out = Command::new(program).args(args).args(command).current_dir(home()).stdin(std::process::Stdio::null()).creation_flags(CREATE_NO_WINDOW).output()?;
        if !out.status.success() {
            let said = [out.stderr, out.stdout].map(|b| String::from_utf8_lossy(&b).trim().to_string());
            bail!("{}: {}", self.name(), said.into_iter().find(|s| !s.is_empty()).unwrap_or_else(|| out.status.to_string()));
        }
        Ok(())
    }
}

fn home() -> PathBuf {
    std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default()
}

/// The program `name` in the `PATH`.
fn find(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).flat_map(|d| ["exe", "cmd"].map(|e| d.join(format!("{name}.{e}")))).find(|p| p.is_file())
}

/// The `mcp.json` of Cursor with this server in it and everything else as it was.
fn with_server(old: &str, command: &[String]) -> Result<String> {
    let mut all: Value = if old.trim().is_empty() { json!({}) } else { serde_json::from_str(old).context("the file is not valid JSON, so it was left alone")? };
    let servers = all.as_object_mut().context("the file has something unexpected, so it was left alone")?.entry("mcpServers").or_insert_with(|| json!({}));
    let servers = servers.as_object_mut().context("the file has something unexpected, so it was left alone")?;
    servers.insert(NAME.into(), json!({ "command": command[0], "args": command[1..] }));
    Ok(serde_json::to_string_pretty(&all)? + "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_keeps_its_other_servers() {
        let command = ["C:\\a b\\x.exe".to_string(), "--home".into(), "C:\\vms".into()];
        let first = with_server("", &command).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&first).unwrap(), json!({ "mcpServers": { "sharpnessvm": { "command": "C:\\a b\\x.exe", "args": ["--home", "C:\\vms"] } } }));
        let kept: Value = serde_json::from_str(&with_server(r#"{"other": 1, "mcpServers": {"b": {"url": "u"}, "sharpnessvm": {"command": "old"}}}"#, &command).unwrap()).unwrap();
        assert_eq!((&kept["other"], &kept["mcpServers"]["b"]["url"], &kept["mcpServers"]["sharpnessvm"]["args"][0]), (&json!(1), &json!("u"), &json!("--home")));
        assert!(["{", "[]", r#"{"mcpServers": 3}"#].iter().all(|t| with_server(t, &command).is_err()));
    }
}
