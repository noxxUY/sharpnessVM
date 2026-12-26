//! What makes programs start by themselves in this Windows.

use std::os::windows::fs::MetadataExt;
use std::path::Path;

use sha2::{Digest, Sha256};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoSetProxyBlanket, CoUninitialize, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL,
    RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::Registry::{HKEY, HKEY_LOCAL_MACHINE, HKEY_USERS};
use windows::Win32::System::Wmi::{IWbemLocator, WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY, WbemLocator};
use windows::core::BSTR;

use crate::proto::{Area, Item, MAX_TEXT, clip};
use crate::registry::Key;

const MAX_ITEMS: usize = 20_000;
const MAX_FILE: u64 = 16 * 1024 * 1024;
const RUN: [&str; 5] = [
    r"Software\Microsoft\Windows\CurrentVersion\Run",
    r"Software\Microsoft\Windows\CurrentVersion\RunOnce",
    r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer\Run",
    r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run",
    r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\RunOnce",
];
/// The same keys as `.DEFAULT`.
const SYSTEM_USER: &str = "S-1-5-18";
const WINLOGON: &str = r"Software\Microsoft\Windows NT\CurrentVersion\Winlogon";
const IFEO: [&str; 3] = [
    r"Software\Microsoft\Windows NT\CurrentVersion\Image File Execution Options",
    r"Software\WOW6432Node\Microsoft\Windows NT\CurrentVersion\Image File Execution Options",
    r"Software\Microsoft\Windows NT\CurrentVersion\SilentProcessExit",
];

#[derive(Default)]
struct List {
    items: Vec<Item>,
    problems: Vec<String>,
}

impl List {
    fn add(&mut self, area: Area, name: String, value: String) {
        if self.items.len() < MAX_ITEMS {
            self.items.push(Item { area, name: clip(name, MAX_TEXT), value: clip(value, MAX_TEXT) });
        } else if self.items.len() == MAX_ITEMS && self.problems.last().is_none_or(|p| !p.starts_with("too many")) {
            self.problems.push("too many items: the rest was left out".into());
        }
    }

    fn problem(&mut self, what: String) {
        if self.problems.len() < 50 {
            self.problems.push(clip(what, 300));
        }
    }

    fn open(&mut self, root: HKEY, path: &str) -> Option<Key> {
        Key::open(root, path).unwrap_or_else(|e| {
            self.problem(e);
            None
        })
    }

    fn values(&mut self, area: Area, root: HKEY, root_name: &str, path: &str) {
        let Some(key) = self.open(root, path) else { return };
        for (name, value) in key.values() {
            self.add(area, format!(r"{root_name}\{path}\{name}"), value);
        }
    }

    fn services(&mut self) {
        const PATH: &str = r"SYSTEM\CurrentControlSet\Services";
        let Some(services) = self.open(HKEY_LOCAL_MACHINE, PATH) else { return };
        for name in services.keys() {
            let Ok(Some(key)) = services.sub(&name) else { continue };
            let values = key.values();
            let get = |n: &str| values.iter().find(|(k, _)| k.eq_ignore_ascii_case(n)).map(|(_, v)| v.as_str()).unwrap_or_default();
            let kind: u32 = get("Type").parse().unwrap_or(0);
            // Keys without a type are not services, only settings of one.
            if kind == 0 {
                continue;
            }
            let mut value = format!("{} | start {} | type {kind} | as {}", get("ImagePath"), get("Start"), get("ObjectName"));
            let library = key.sub("Parameters").ok().flatten().and_then(|p| p.values().into_iter().find(|(k, _)| k.eq_ignore_ascii_case("ServiceDll")));
            if let Some((_, library)) = library {
                value.push_str(&format!(" | library {library}"));
            }
            self.add(if kind & 0xB != 0 { Area::Driver } else { Area::Service }, name, value);
        }
    }

    /// Every file below a folder, with its hash and what `say` finds in it.
    fn files(&mut self, area: Area, dir: &Path, depth: u32, say: &dyn Fn(&[u8]) -> String) {
        let entries = match std::fs::read_dir(dir) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(e) => return self.problem(format!("{}: {e}", dir.display())),
        };
        for entry in entries.flatten() {
            const REPARSE: u32 = 0x400;
            let (path, Ok(meta)) = (entry.path(), entry.metadata()) else { continue };
            if meta.is_dir() {
                if depth > 0 && meta.file_attributes() & REPARSE == 0 {
                    self.files(area, &path, depth - 1, say);
                }
                continue;
            }
            let value = if meta.len() > MAX_FILE {
                format!("{} bytes", meta.len())
            } else {
                match std::fs::read(&path) {
                    Ok(data) => format!("sha256 {}{}", Sha256::digest(&data).iter().map(|b| format!("{b:02x}")).collect::<String>(), say(&data)),
                    Err(e) => format!("cannot be read: {e}"),
                }
            };
            self.add(area, path.display().to_string(), value);
        }
    }

    fn wmi(&mut self) -> windows::core::Result<()> {
        // SAFETY: COM was started on this thread by `list`; everything here is released before it ends.
        unsafe {
            let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
            let none = BSTR::new();
            let services = locator.ConnectServer(&BSTR::from(r"ROOT\subscription"), &none, &none, &none, 0, &none, None)?;
            // 10 is RPC_C_AUTHN_WINNT.
            CoSetProxyBlanket(&services, 10, 0, None, RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE, None, EOAC_NONE)?;
            for class in ["__EventFilter", "__EventConsumer", "__FilterToConsumerBinding"] {
                let found = services.ExecQuery(
                    &BSTR::from("WQL"),
                    &BSTR::from(format!("SELECT * FROM {class}")),
                    WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                    None,
                )?;
                for i in 0..1000 {
                    let (mut one, mut n) = ([None], 0);
                    found.Next(10_000, &mut one, &mut n).ok()?;
                    let [Some(object)] = one else { break };
                    let text = object.GetObjectText(0)?.to_string();
                    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
                    // Its name, so that a change in one is not taken for another. A binding has none.
                    let name = text.split_once(" Name = \"").and_then(|(_, t)| t.split_once('"')).map(|(n, _)| n.to_owned());
                    self.add(Area::Wmi, format!("{class} {}", name.unwrap_or_else(|| format!("#{i}"))), text);
                }
            }
        }
        Ok(())
    }
}

/// The program of a scheduled task, from its XML.
fn task_command(data: &[u8]) -> String {
    let text = if data.starts_with(&[0xFF, 0xFE]) {
        String::from_utf16_lossy(&data[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>())
    } else {
        String::from_utf8_lossy(data).into_owned()
    };
    let tag = |name: &str| Some(text.split_once(&format!("<{name}>"))?.1.split_once("</")?.0.to_owned());
    match (tag("Command"), tag("Arguments")) {
        (Some(c), Some(a)) => format!(" | {c} {a}"),
        (Some(c), None) => format!(" | {c}"),
        _ => String::new(),
    }
}

/// Everything found, and what could not be read.
pub fn list() -> (Vec<Item>, Vec<String>) {
    let mut l = List::default();
    let windows = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let mut roots = vec![(HKEY_LOCAL_MACHINE, "HKLM".to_owned(), String::new())];
    match Key::open(HKEY_USERS, "") {
        Ok(Some(users)) => roots.extend(users.keys().into_iter().filter(|u| !u.ends_with("_Classes") && u != SYSTEM_USER).map(|u| (HKEY_USERS, "HKU".to_owned(), format!(r"{u}\")))),
        Ok(None) => {}
        Err(e) => l.problem(e),
    }
    for (root, name, user) in &roots {
        for path in RUN {
            l.values(Area::RunKey, *root, name, &format!("{user}{path}"));
        }
        // Only what starts programs: the rest changes in every logon.
        let path = format!("{user}{WINLOGON}");
        if let Some(key) = l.open(*root, &path) {
            for (value, data) in key.values() {
                if ["shell", "userinit", "taskman", "vmapplet", "appsetup", "gpextensions"].contains(&value.to_lowercase().as_str()) {
                    l.add(Area::Winlogon, format!(r"{name}\{path}\{value}"), data);
                }
            }
            for sub in key.sub("Notify").ok().flatten().map(|k| k.keys()).unwrap_or_default() {
                l.add(Area::Winlogon, format!(r"{name}\{path}\Notify\{sub}"), String::new());
            }
        }
    }
    for path in IFEO {
        let Some(key) = l.open(HKEY_LOCAL_MACHINE, path) else { continue };
        for program in key.keys() {
            for (value, data) in key.sub(&program).ok().flatten().map(|k| k.values()).unwrap_or_default() {
                if ["debugger", "globalflag", "verifierdlls", "monitorprocess", "reportingmode"].contains(&value.to_lowercase().as_str()) {
                    l.add(Area::Ifeo, format!(r"HKLM\{path}\{program}\{value}"), data);
                }
            }
        }
    }
    l.services();
    l.files(Area::Task, &Path::new(&windows).join(r"System32\Tasks"), 12, &task_command);
    let plain = |_: &[u8]| String::new();
    const STARTUP: &str = r"Microsoft\Windows\Start Menu\Programs\Startup";
    if let Some(data) = std::env::var_os("ProgramData") {
        l.files(Area::Startup, &Path::new(&data).join(STARTUP), 3, &plain);
    }
    let users = Path::new(&windows).with_file_name("Users");
    for user in std::fs::read_dir(users).into_iter().flatten().flatten() {
        let dir = user.path().join(r"AppData\Roaming").join(STARTUP);
        // Folders of other users cannot be read without administrator, and some of them are only links.
        if dir.is_dir() {
            l.files(Area::Startup, &dir, 3, &plain);
        }
    }
    let hosts = Path::new(&windows).join(r"System32\drivers\etc\hosts");
    match std::fs::read(&hosts) {
        Ok(data) => {
            let text = String::from_utf8_lossy(&data[..data.len().min(1024 * 1024)]).into_owned();
            for (i, line) in text.lines().map(str::trim).filter(|t| !t.is_empty() && !t.starts_with('#')).enumerate() {
                l.add(Area::Hosts, format!("line {}", i + 1), line.to_owned());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => l.problem(format!("hosts: {e}")),
    }
    // SAFETY: started and stopped on this same thread, around the only use of COM.
    unsafe {
        let started = CoInitializeEx(None, COINIT_MULTITHREADED);
        if let Err(e) = l.wmi() {
            l.problem(format!("WMI subscriptions: {e}"));
        }
        if started.is_ok() {
            CoUninitialize();
        }
    }
    (l.items, l.problems)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_of_a_task() {
        let xml = "<Exec><Command>a.exe</Command><Arguments>-x</Arguments></Exec>";
        let wide: Vec<u8> = [0xFF, 0xFE].into_iter().chain(xml.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        assert_eq!(task_command(&wide), " | a.exe -x");
        assert_eq!(task_command(b"<Task/>"), "");
    }

    #[test]
    fn lists_this_windows() {
        let (items, _) = list();
        for area in [Area::Service, Area::Driver, Area::Winlogon] {
            assert!(items.iter().any(|i| i.area == area), "{area:?}");
        }
    }
}
