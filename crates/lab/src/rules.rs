//! What the events mean. Each rule is simple and says what was seen, not who the sample is; the technique is there only when
//! there is no doubt about it.

use std::collections::{BTreeMap, HashMap, HashSet};

use guest_helper::proto::{Action, Area, Link};
use serde::Serialize;

use crate::analysis::{Analysis, Change, Kind, Place, Process, Scope, Source};

/// Events cited by a finding; the rest are only counted.
const MAX_EVIDENCE: usize = 20;
const MAX_FINDINGS: usize = 300;
/// Files renamed to one same extension that make it look like ransomware.
const RENAMED: usize = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Low,
    Medium,
    High,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Technique {
    pub id: &'static str,
    pub name: &'static str,
}

#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub rule: &'static str,
    pub title: &'static str,
    pub severity: Severity,
    pub technique: Option<Technique>,
    /// Whether the sample did it, or it was seen without knowing who did.
    pub scope: Scope,
    /// What it was done to. Text of the guest.
    pub target: String,
    /// Ids of the events behind it, and how many there are in all.
    pub evidence: Vec<u32>,
    pub evidence_total: u32,
}

const fn t(id: &'static str, name: &'static str) -> Option<Technique> {
    Some(Technique { id, name })
}

type Hit = (&'static str, &'static str, Severity, Option<Technique>, String);

const RUN_KEYS: Option<Technique> = t("T1547.001", "Registry Run Keys / Startup Folder");
const SERVICE: Option<Technique> = t("T1543.003", "Windows Service");
const TASK: Option<Technique> = t("T1053.005", "Scheduled Task");
const WMI: Option<Technique> = t("T1546.003", "WMI Event Subscription");
const WINLOGON: Option<Technique> = t("T1547.004", "Winlogon Helper DLL");
const IFEO: Option<Technique> = t("T1546.012", "Image File Execution Options Injection");
const DEFENSES: Option<Technique> = t("T1562.001", "Disable or Modify Tools");
const BOOTKIT: Option<Technique> = t("T1542.003", "Bootkit");
const RECOVERY: Option<Technique> = t("T1490", "Inhibit System Recovery");

fn area(area: Area) -> (&'static str, &'static str, Option<Technique>) {
    match area {
        Area::RunKey => ("run-key", "Something starts at logon from a Run key", RUN_KEYS),
        Area::Service => ("service", "A service was added or changed", SERVICE),
        Area::Driver => ("driver", "A driver was added or changed", SERVICE),
        Area::Task => ("task", "A scheduled task was added or changed", TASK),
        Area::Startup => ("startup-folder", "Something was put in a startup folder", RUN_KEYS),
        Area::Wmi => ("wmi", "A WMI event subscription was added or changed", WMI),
        Area::Hosts => ("hosts", "The hosts file was changed", None),
        Area::Winlogon => ("winlogon", "What Winlogon starts was changed", WINLOGON),
        Area::Ifeo => ("ifeo", "A program was set to start in place of another, or when it ends", IFEO),
    }
}

/// `sample`: the sample did it. If not, Windows also does these things by itself, some more than others.
fn persistence(a: Area, sample: bool, new: bool, target: String) -> Hit {
    let (rule, title, technique) = area(a);
    let severity = match (sample, a) {
        (true, _) => Severity::High,
        (_, Area::Service | Area::Driver | Area::Task) if !new => Severity::Low,
        _ => Severity::Medium,
    };
    (rule, title, severity, technique, target)
}

/// The place that a registry key belongs to, and the name of what is there.
fn registry_area(key: &str, value: &str) -> Option<(Area, String)> {
    let (k, v) = (key.to_lowercase(), value.to_lowercase());
    if [r"\currentversion\run", r"\currentversion\runonce", r"\policies\explorer\run"].iter().any(|e| k.ends_with(e)) {
        return Some((Area::RunKey, format!(r"{key}\{value}")));
    }
    if k.ends_with(r"\currentversion\winlogon") && ["shell", "userinit", "taskman", "vmapplet"].contains(&v.as_str()) {
        return Some((Area::Winlogon, format!(r"{key}\{value}")));
    }
    if (k.contains(r"\image file execution options\") && ["debugger", "verifierdlls"].contains(&v.as_str()))
        || (k.contains(r"\silentprocessexit\") && v == "monitorprocess")
    {
        return Some((Area::Ifeo, format!(r"{key}\{value}")));
    }
    if k.starts_with(r"hklm\system\") && k.contains(r"\services\") && ["imagepath", "servicedll"].contains(&v.as_str()) {
        let at = k.find(r"\services\")? + r"\services\".len();
        return Some((Area::Service, key.get(at..)?.split('\\').next()?.to_owned()));
    }
    None
}

fn on_value(key: &str, name: &str, data: &str) -> Option<Hit> {
    let (k, n) = (key.to_lowercase(), name.to_lowercase());
    let target = || format!(r"{key}\{name} = {data}");
    if k.contains(r"\windows defender") && n.starts_with("disable") && data == "1" {
        return Some(("defender-off", "Windows Defender was turned off, in part or whole", Severity::High, DEFENSES, target()));
    }
    if k.contains(r"\windows defender\exclusions\") {
        return Some(("defender-exclusion", "Something was hidden from Windows Defender", Severity::High, DEFENSES, target()));
    }
    if k.ends_with(r"\policies\system") && n == "enablelua" && data == "0" {
        return Some(("uac-off", "User Account Control was turned off", Severity::High, t("T1548.002", "Bypass User Account Control"), target()));
    }
    None
}

fn program(p: &Process) -> String {
    p.image.rsplit(['\\', '/']).next().unwrap_or_default().to_lowercase()
}

fn on_start(p: &Process) -> Vec<Hit> {
    use Severity::*;
    let line = p.command_line.to_lowercase();
    let has = |words: &[&str]| words.iter().all(|w| line.contains(w));
    let mut hits = Vec::new();
    let mut hit = |rule, title, severity, technique| hits.push((rule, title, severity, technique, p.command_line.clone()));
    if has(&["delete", "shadows"]) || has(&["shadowcopy", "delete"]) || has(&["wbadmin", "delete"]) || has(&["recoveryenabled", "no"]) {
        hit("recovery-off", "Backups or the recovery of Windows were deleted or turned off", High, RECOVERY);
    }
    if has(&["wevtutil", " cl"]) || has(&["clear-eventlog"]) {
        hit("logs-cleared", "The event logs of Windows were cleared", High, t("T1070.001", "Clear Windows Event Logs"));
    }
    if has(&["comsvcs", "minidump"]) || has(&["procdump", "lsass"]) {
        hit("lsass-dump", "The memory that holds the passwords was copied", High, t("T1003.001", "LSASS Memory"));
    }
    if has(&["set-mppreference", "-disable"]) || has(&["mppreference", "-exclusion"]) || has(&["sc", "stop", "windefend"]) {
        hit("defender-off", "Windows Defender was turned off, in part or whole", High, DEFENSES);
    }
    if has(&["netsh", "firewall", "off"]) || has(&["set-netfirewallprofile", "false"]) {
        hit("firewall-off", "The firewall of Windows was turned off", High, t("T1562.004", "Disable or Modify System Firewall"));
    }
    if has(&["net", "user", "/add"]) || has(&["new-localuser"]) {
        hit("new-user", "A user of Windows was created", High, t("T1136.001", "Local Account"));
    }
    if has(&["schtasks", "/create"]) || has(&["register-scheduledtask"]) {
        hit("task-command", "A command to create a scheduled task was run", High, TASK);
    }
    if (line.starts_with("sc ") || line.contains("sc.exe") || line.contains(" sc ")) && has(&[" create "]) || has(&["new-service"]) {
        hit("service-command", "A command to create a service was run", High, SERVICE);
    }
    if matches!(program(p).as_str(), "powershell.exe" | "pwsh.exe") {
        let encoded = line.split_whitespace().any(|w| w.len() >= 2 && w.starts_with(['-', '/']) && ("encodedcommand".starts_with(&w[1..]) || &w[1..] == "ec"));
        if encoded {
            hit("powershell-encoded", "PowerShell ran an encoded command", Medium, t("T1059.001", "PowerShell"));
        } else {
            hit("powershell", "PowerShell was used", Info, t("T1059.001", "PowerShell"));
        }
    }
    if p.link == Link::Dropped {
        hit("dropped-ran", "Another program started a file that the sample wrote", Medium, None);
    }
    hits
}

fn on_change(c: &Change) -> Hit {
    use Severity::*;
    let (new, target) = (c.before.is_none(), c.name.clone());
    match c.place {
        Place::Persistence(a) => {
            let mut hit = persistence(a, false, new, target);
            if c.after.is_none() {
                (hit.0, hit.1, hit.2, hit.3) = ("start-removed", "Something that starts by itself was removed", Info, None);
            }
            hit
        }
        Place::BootSector => ("boot-sector", "The sectors that start the PC were changed", High, BOOTKIT, target),
        // Windows writes its boot settings and their log every time it starts.
        Place::EfiFile => {
            let name = target.to_lowercase();
            if name.contains(r"\bcd") || name.contains(r"\bootstat.dat") {
                ("boot-settings", "The boot settings of Windows were changed, which it also does by itself", Info, None, target)
            } else if name.ends_with(".efi") {
                ("efi-program", "A program that runs before Windows was added or changed", High, BOOTKIT, target)
            } else {
                ("efi-file", "A file of the EFI partition was added or changed", Medium, None, target)
            }
        }
        Place::Variable => {
            let name = target.to_lowercase();
            let is = |n: &str| name == n || name.starts_with(&format!("{n}-"));
            if ["pk", "kek", "db", "dbx", "secureboot", "setupmode"].into_iter().any(is) {
                ("secure-boot", "The keys or the state of Secure Boot were changed", High, t("T1542", "Pre-OS Boot"), target)
            } else if name.starts_with("boot") || name.starts_with("driver") {
                ("boot-order", "What the firmware starts was changed", Medium, t("T1542", "Pre-OS Boot"), target)
            } else {
                ("firmware-variable", "A variable of the firmware was changed", Low, None, target)
            }
        }
    }
}

fn is_program(path: &str) -> bool {
    let path = path.to_lowercase();
    [".exe", ".dll", ".sys", ".scr", ".com", ".efi", ".ocx", ".cpl"].iter().any(|e| path.ends_with(e))
}

/// Whether an address with its port is of this same machine.
pub fn is_local(address: &str) -> bool {
    use std::net::{IpAddr, SocketAddr};
    address.parse::<SocketAddr>().map(|a| a.ip()).or_else(|_| address.parse::<IpAddr>()).is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified())
}

pub struct Findings {
    pub list: Vec<Finding>,
    pub left_out: u32,
}

struct Gather(BTreeMap<(&'static str, String), Finding>, u32);

impl Gather {
    fn add(&mut self, (rule, title, severity, technique, target): Hit, scope: Scope, event: u32) {
        let key = (rule, target.to_lowercase());
        // The sample's own always have room: the limit is for what comes in floods.
        if self.0.len() >= MAX_FINDINGS && !self.0.contains_key(&key) {
            self.1 += 1;
            return;
        }
        let f = self.0.entry(key).or_insert_with(|| Finding { rule, title, severity, technique, scope, target, evidence: Vec::new(), evidence_total: 0 });
        f.severity = f.severity.max(severity);
        if scope == Scope::Sample {
            f.scope = scope;
        }
        f.evidence_total += 1;
        if f.evidence.len() < MAX_EVIDENCE {
            f.evidence.push(event);
        }
    }
}

/// Looks at everything. The analysis must be sorted, for the ids to be the final ones.
pub fn judge(analysis: &Analysis) -> Findings {
    use Severity::*;
    let mut g = Gather(BTreeMap::new(), 0);
    let mut written: HashSet<String> = HashSet::new();
    let mut extensions: HashMap<String, Vec<u32>> = HashMap::new();
    let images: HashSet<String> = analysis.processes.values().filter(|p| p.link != Link::Background).map(|p| p.image.to_lowercase()).collect();
    // In two rounds, so that what the sample did is not left out because of what others did.
    for round in [Scope::Sample, Scope::Machine, Scope::Background] {
        for e in analysis.events.iter().filter(|e| e.scope == round) {
            let sample = e.scope == Scope::Sample;
            let mut add = |hit| g.add(hit, e.scope, e.id);
            let action = match &e.what {
                Kind::Changed { changed } => {
                    add(on_change(changed));
                    continue;
                }
                Kind::Outside { kind, .. } => {
                    if e.source == Source::Network && !kind.starts_with("dns") && kind != "close" {
                        add(("network", "The VM used the network", Info, None, String::new()));
                    }
                    continue;
                }
                Kind::Guest(a) => a,
            };
            match action {
                Action::ValueSet { key, name, data } => {
                    if let Some((a, target)) = registry_area(key, name) {
                        add(persistence(a, sample, true, target));
                    }
                    if let Some(mut hit) = on_value(key, name, data) {
                        if !sample {
                            hit.2 = Medium;
                        }
                        add(hit);
                    }
                }
                Action::ModuleLoad { path } if !sample && written.contains(&path.to_lowercase()) => {
                    add(("dropped-loaded", "Another program loaded a file that the sample wrote", High, None, path.clone()));
                }
                // The rest is normal in other processes.
                _ if !sample => {}
                Action::ProcessStart => {
                    let process = e.process.and_then(|p| analysis.processes.get(&p));
                    process.map(on_start).unwrap_or_default().into_iter().for_each(add);
                }
                Action::FileCreate { path } | Action::FileWrite { path, .. } | Action::FileRename { to: path, .. } => {
                    let lower = path.to_lowercase();
                    if lower.contains(r"\start menu\programs\startup\") {
                        add(persistence(Area::Startup, true, true, path.clone()));
                    }
                    if lower.ends_with(r"\drivers\etc\hosts") {
                        add(persistence(Area::Hosts, true, true, path.clone()));
                    }
                    if lower.contains(r"\system32\tasks\") {
                        add(persistence(Area::Task, true, true, path.clone()));
                    }
                    if is_program(path) {
                        let system = lower.starts_with(r"c:\windows\");
                        let (rule, title) = if system {
                            ("program-in-windows", "A program or library was written in the folder of Windows")
                        } else {
                            ("program-written", "A program or library was written")
                        };
                        add((rule, title, if system { High } else { Low }, None, path.clone()));
                    }
                    if let Action::FileRename { from, .. } = action {
                        let extension = |p: &str| p.rsplit('\\').next().and_then(|n| n.rsplit_once('.')).map(|(_, e)| e.to_owned());
                        if let Some(new) = extension(&lower).filter(|new| extension(&from.to_lowercase()).as_ref() != Some(new) && new != "tmp") {
                            extensions.entry(new).or_default().push(e.id);
                        }
                    }
                    written.insert(lower);
                }
                Action::FileDelete { path } if images.contains(&path.to_lowercase()) => {
                    add(("self-delete", "A program of the sample was deleted", Medium, t("T1070.004", "File Deletion"), path.clone()));
                }
                Action::Connect { remote, .. } | Action::Send { remote, .. } if !is_local(remote) => {
                    add(("network", "The VM used the network", Info, None, String::new()));
                }
                _ => {}
            }
        }
    }
    for (extension, ids) in extensions.into_iter().filter(|(_, ids)| ids.len() >= RENAMED) {
        let hit = || ("mass-rename", "Many files were renamed to the same extension, as ransomware does", High, t("T1486", "Data Encrypted for Impact"), format!(".{extension}"));
        ids.into_iter().for_each(|id| g.add(hit(), Scope::Sample, id));
    }
    let mut list: Vec<Finding> = g.0.into_values().collect();
    list.sort_by_key(|f| (std::cmp::Reverse(f.severity), f.scope != Scope::Sample, f.evidence.first().copied()));
    Findings { list, left_out: g.1 }
}
