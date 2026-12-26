//! Tells the programs people use agents with about this server. The app does it by itself when it opens, except for the
//! ones the user disconnected.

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

    pub fn key(self) -> &'static str {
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
        self.entry().is_some()
    }

    /// Whether it would start the server next to this program, with the VMs in `vms`: not so after one of them moved.
    pub fn is_current(self, vms: &Path) -> bool {
        command(vms).is_ok_and(|c| self.entry() == Some(c))
    }

    /// The command its configuration has for this server.
    fn entry(self) -> Option<Vec<String>> {
        let text = |p: PathBuf| std::fs::read_to_string(p).unwrap_or_default();
        let json = |t: String| serde_json::from_str::<Value>(&t).ok().and_then(|v| command_in(&v["mcpServers"][NAME]));
        match self {
            Program::Claude => {
                let dir = std::env::var_os("CLAUDE_CONFIG_DIR").map_or_else(home, PathBuf::from);
                json(text(dir.join(".claude.json")))
            }
            Program::Codex => {
                let dir = std::env::var_os("CODEX_HOME").map_or_else(|| home().join(".codex"), PathBuf::from);
                let all: Value = toml::from_str(&text(dir.join("config.toml"))).ok()?;
                command_in(&all["mcp_servers"][NAME])
            }
            Program::Cursor => json(text(cursor_file())),
        }
    }

    /// Adds this server to the program, for all its projects, with the VMs in `vms`. Replaces an earlier entry.
    pub fn connect(self, vms: &Path) -> Result<()> {
        let command = command(vms)?;
        match self {
            Program::Claude => {
                // It refuses a name that exists. The first one of all has nothing to remove, which is fine.
                let _ = self.run(&["mcp", "remove", "--scope", "user", NAME], &[]);
                self.run(&["mcp", "add", "--scope", "user", NAME, "--"], &command)
            }
            Program::Codex => self.run(&["mcp", "add", NAME, "--"], &command),
            Program::Cursor => change_cursor(Some(&command)),
        }
    }

    /// Takes this server out of the program's configuration.
    pub fn disconnect(self) -> Result<()> {
        match self {
            Program::Claude => self.run(&["mcp", "remove", "--scope", "user", NAME], &[]),
            Program::Codex => self.run(&["mcp", "remove", NAME], &[]),
            Program::Cursor => change_cursor(None),
        }
    }

    fn run(self, args: &[&str], command: &[String]) -> Result<()> {
        let program = find(self.key()).with_context(|| format!("{} is not installed", self.name()))?;
        let mut run = Command::new(program);
        run.args(args).args(command).current_dir(home()).stdin(std::process::Stdio::null());
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut run, 0x0800_0000); // CREATE_NO_WINDOW
        let out = run.output()?;
        if !out.status.success() {
            let said = [out.stderr, out.stdout].map(|b| String::from_utf8_lossy(&b).trim().to_string());
            bail!("{}: {}", self.name(), said.into_iter().find(|s| !s.is_empty()).unwrap_or_else(|| out.status.to_string()));
        }
        Ok(())
    }
}

/// What starts the server next to this program, with the VMs in `vms`.
fn command(vms: &Path) -> Result<Vec<String>> {
    let server = engine::launch::sibling(engine::launch::MCP)?;
    Ok([server.as_os_str(), "--home".as_ref(), std::path::absolute(vms)?.as_os_str()].map(|s| s.to_string_lossy().into_owned()).to_vec())
}

/// The command and its arguments in the entry of a server.
fn command_in(server: &Value) -> Option<Vec<String>> {
    let args = server["args"].as_array().into_iter().flatten();
    std::iter::once(&server["command"]).chain(args).map(|v| v.as_str().map(String::from)).collect()
}

fn cursor_file() -> PathBuf {
    home().join(".cursor").join("mcp.json")
}

fn change_cursor(command: Option<&[String]>) -> Result<()> {
    let path = cursor_file();
    ensure!(path.parent().is_some_and(Path::is_dir), "Cursor is not installed");
    let old = if path.exists() { std::fs::read_to_string(&path)? } else { String::new() };
    let new = with_server(&old, command).with_context(|| path.display().to_string())?;
    Ok(library::write_atomic(&path, new.as_bytes())?)
}

fn home() -> PathBuf {
    library::home_dir().unwrap_or_default()
}

/// The program `name` in the `PATH`.
fn find(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let endings: &[&str] = if cfg!(windows) { &[".exe", ".cmd"] } else { &[""] };
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
    if cfg!(unix) {
        // Programs opened from the desktop do not get what the shell adds to the `PATH`.
        dirs.extend([".local/bin", ".npm-global/bin", ".bun/bin"].map(|d| home().join(d)));
    }
    dirs.iter().flat_map(|d| endings.iter().map(move |e| d.join(format!("{name}{e}")))).find(|p| p.is_file())
}

/// The `mcp.json` of Cursor with this server in it, or without it, and everything else as it was.
fn with_server(old: &str, command: Option<&[String]>) -> Result<String> {
    let mut all: Value = if old.trim().is_empty() { json!({}) } else { serde_json::from_str(old).context("the file is not valid JSON, so it was left alone")? };
    let servers = all.as_object_mut().context("the file has something unexpected, so it was left alone")?.entry("mcpServers").or_insert_with(|| json!({}));
    let servers = servers.as_object_mut().context("the file has something unexpected, so it was left alone")?;
    match command {
        Some(c) => drop(servers.insert(NAME.into(), json!({ "command": c[0], "args": c[1..] }))),
        None => drop(servers.remove(NAME)),
    }
    Ok(serde_json::to_string_pretty(&all)? + "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_keeps_its_other_servers() {
        let command = ["C:\\a b\\x.exe".to_string(), "--home".into(), "C:\\vms".into()];
        let first = with_server("", Some(&command)).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&first).unwrap(), json!({ "mcpServers": { "sharpnessvm": { "command": "C:\\a b\\x.exe", "args": ["--home", "C:\\vms"] } } }));
        let kept: Value = serde_json::from_str(&with_server(r#"{"other": 1, "mcpServers": {"b": {"url": "u"}, "sharpnessvm": {"command": "old"}}}"#, Some(&command)).unwrap()).unwrap();
        assert_eq!((&kept["other"], &kept["mcpServers"]["b"]["url"], &kept["mcpServers"]["sharpnessvm"]["args"][0]), (&json!(1), &json!("u"), &json!("--home")));
        assert!(["{", "[]", r#"{"mcpServers": 3}"#].iter().all(|t| with_server(t, Some(&command)).is_err()));
    }

    #[test]
    fn the_entry_reads_back_and_can_be_taken_out() {
        let command = ["C:\\x.exe".to_string(), "--home".into(), "C:\\vms".into()];
        let on = with_server(r#"{"mcpServers": {"b": {"url": "u"}}}"#, Some(&command)).unwrap();
        let entry = |t: &str| command_in(&serde_json::from_str::<Value>(t).unwrap()["mcpServers"][NAME]);
        assert_eq!(entry(&on), Some(command.to_vec()));
        let off = with_server(&on, None).unwrap();
        assert_eq!((entry(&off), off.contains("\"b\"")), (None, true));
        let codex: Value = toml::from_str("[mcp_servers.sharpnessvm]\ncommand = 'C:\\x.exe'\nargs = [\"--home\", 'C:\\vms']\n").unwrap();
        assert_eq!(command_in(&codex["mcp_servers"][NAME]), Some(command.to_vec()));
    }
}
