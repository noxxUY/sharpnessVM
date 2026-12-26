//! Turns the kernel's events into the ones that are sent: names the files and keys, follows the processes of the sample, and
//! joins repeated changes.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::net::SocketAddr;
use std::sync::Arc;

use crate::proto::{Action, Event, Link, MAX_TEXT, Process, clip};

/// An event as the kernel gives it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Raw {
    Start { pid: u32, parent: u32, creator: u32, name: String, command_line: String },
    /// The other half of `Start`, from another provider: the whole path of the program.
    StartDetail { pid: u32, creator: u32, image: String },
    Running { pid: u32, parent: u32, name: String, command_line: String },
    Exit { pid: u32, code: u32 },
    Module { pid: u32, path: String },
    FileName { key: u64, path: String },
    FileOpen { object: u64, path: String },
    /// An operation that says which open file (`object`) is which file on the disk (`key`). What the cache writes later only has the key.
    FileKey { object: u64, key: u64 },
    FileCreate { pid: u32, object: u64, path: String },
    FileWrite { pid: u32, object: u64, key: u64, offset: u64, bytes: u32 },
    FileDelete { pid: u32, path: String },
    FileRename { pid: u32, object: u64, key: u64, path: String },
    FileLink { pid: u32, path: String },
    KeyOpen { pid: u32, base: u64, object: u64, base_name: String, name: String, created: bool },
    KeyDelete { pid: u32, object: u64, key: String },
    ValueSet { pid: u32, object: u64, key: String, name: String, data: String },
    ValueDelete { pid: u32, object: u64, key: String, name: String },
    Connect { pid: u32, local: SocketAddr, remote: SocketAddr },
    Accept { pid: u32, local: SocketAddr, remote: SocketAddr },
    Send { pid: u32, udp: bool, local: SocketAddr, remote: SocketAddr, bytes: u32 },
}

/// An event ready to be sent, and the process it belongs to.
#[derive(Clone, Debug)]
pub struct Out {
    pub event: Event,
    pub process: Arc<Process>,
}

/// How long a change waits for others like it, and a start for its other half.
const JOIN_US: u64 = 1_000_000;
const HALF_US: u64 = 500_000;
const MAX_NAMES: usize = 100_000;
const MAX_PROCESSES: usize = 16_384;
const MAX_JOINING: usize = 10_000;

/// A map that forgets its older half when it fills up: nothing tells when a name is no longer needed.
struct Names<K>([HashMap<K, String>; 2]);

impl<K: Eq + Hash> Names<K> {
    fn new() -> Self {
        Self([HashMap::new(), HashMap::new()])
    }
    fn set(&mut self, key: K, name: String) {
        if self.0[0].len() >= MAX_NAMES / 2 {
            self.0.swap(0, 1);
            self.0[0].clear();
        }
        self.0[0].insert(key, name);
    }
    fn get(&self, key: &K) -> Option<&String> {
        self.0[0].get(key).or_else(|| self.0[1].get(key)).filter(|n| !n.is_empty())
    }
}

struct Entry {
    process: Arc<Process>,
    alive: bool,
}

struct Half {
    process: Process,
    since: u64,
}

pub struct Tracker {
    /// Beginnings of the kernel's paths and what the user knows them as.
    prefixes: Vec<(String, String)>,
    /// The helper's own process, whose activity is not recorded.
    me: u32,
    next: u32,
    processes: HashMap<u32, Entry>,
    /// Starts that wait for the path of their program, and paths that came before their start.
    halves: HashMap<u32, Half>,
    details: HashMap<u32, (u32, String)>,
    roots: HashSet<u32>,
    objects: Names<u64>,
    file_keys: Names<u64>,
    reg_keys: Names<u64>,
    /// Files written by the sample, in lower case.
    written: HashSet<String>,
    joining: HashMap<(u32, Action), Out>,
    /// File, offset and size of the last write.
    last_write: (u64, u64, u32),
    pub unnamed: u64,
}

impl Tracker {
    pub fn new(me: u32, volumes: Vec<(String, String)>) -> Self {
        let mut prefixes = volumes;
        for (kernel, known) in [(r"\REGISTRY\MACHINE", "HKLM"), (r"\REGISTRY\USER", "HKU"), (r"\SystemRoot", r"C:\Windows"), (r"\??", "")] {
            prefixes.push((kernel.into(), known.into()));
        }
        Self {
            prefixes,
            me,
            next: 1,
            processes: HashMap::new(),
            halves: HashMap::new(),
            details: HashMap::new(),
            roots: HashSet::new(),
            objects: Names::new(),
            file_keys: Names::new(),
            reg_keys: Names::new(),
            written: HashSet::new(),
            joining: HashMap::new(),
            last_write: (0, 0, 0),
            unnamed: 0,
        }
    }

    /// The process that `pid` is about to be, or already is, is the program to follow.
    pub fn follow(&mut self, pid: u32) {
        self.roots.insert(pid);
    }

    /// Processes of the sample that are running, and whether the start of `root` was seen.
    pub fn running(&self, root: u32) -> (u32, bool) {
        let halves = self.halves.values().filter(|h| h.process.link != Link::Background).count();
        let alive = self.processes.values().filter(|e| e.alive && e.process.link != Link::Background).count();
        ((halves + alive) as u32, !self.roots.contains(&root))
    }

    fn known(&self, path: String) -> String {
        for (kernel, known) in &self.prefixes {
            if let (Some(head), Some(tail)) = (path.get(..kernel.len()), path.get(kernel.len()..)) {
                if head.eq_ignore_ascii_case(kernel) && (tail.is_empty() || tail.starts_with('\\')) {
                    let tail = if known.is_empty() { tail.trim_start_matches('\\') } else { tail };
                    return clip(format!("{known}{tail}"), MAX_TEXT);
                }
            }
        }
        clip(path, MAX_TEXT)
    }

    fn process(&mut self, pid: u32) -> Arc<Process> {
        if let Some(e) = self.processes.get(&pid) {
            return e.process.clone();
        }
        let image = if pid == 4 { "System" } else { "" };
        let id = self.number();
        let process = Process {
            id,
            pid,
            parent_pid: 0,
            parent: None,
            image: image.into(),
            command_line: String::new(),
            started_us: 0,
            link: if self.roots.contains(&pid) { Link::Root } else { Link::Background },
        };
        self.add(process)
    }

    fn number(&mut self) -> u32 {
        self.next += 1;
        self.next - 1
    }

    fn add(&mut self, process: Process) -> Arc<Process> {
        if self.processes.len() >= MAX_PROCESSES {
            self.processes.retain(|_, e| e.alive);
            if self.processes.len() >= MAX_PROCESSES {
                self.processes.clear();
            }
        }
        let process = Arc::new(process);
        self.processes.insert(process.pid, Entry { process: process.clone(), alive: true });
        process
    }

    fn links(&self, pid: u32) -> bool {
        self.processes.get(&pid).is_some_and(|e| e.process.link != Link::Background)
    }

    /// Fills in the path of the program of a process that starts, and says so.
    fn complete(&mut self, pid: u32, detail: Option<(u32, String)>, out: &mut Vec<Out>) {
        let Some(Half { mut process, .. }) = self.halves.remove(&pid) else { return };
        if let Some((creator, image)) = detail {
            process.image = self.known(image);
            if process.link == Link::Background && creator != process.parent_pid && self.links(creator) {
                process.link = Link::Child;
            }
        }
        if process.link == Link::Background && self.written.contains(&process.image.to_lowercase()) {
            process.link = Link::Dropped;
        }
        let time = process.started_us;
        let process = self.add(process);
        out.push(event(time, process, Action::ProcessStart));
    }

    /// Takes an event of the kernel, which happened at `time`, and adds to `out` what there is to send.
    pub fn handle(&mut self, time: u64, raw: Raw, out: &mut Vec<Out>) {
        let (pid, action) = match raw {
            Raw::Start { pid, parent, creator, name, command_line } => {
                // The parent may still be waiting for its own path.
                for p in [parent, creator, pid] {
                    self.complete(p, None, out);
                }
                let link = match self.roots.remove(&pid) {
                    true => Link::Root,
                    false if self.links(parent) || self.links(creator) => Link::Child,
                    false => Link::Background,
                };
                let process = Process {
                    id: self.number(),
                    pid,
                    parent_pid: parent,
                    parent: self.processes.get(&parent).map(|e| e.process.id),
                    image: clip(name, MAX_TEXT),
                    command_line: clip(command_line, MAX_TEXT),
                    started_us: time,
                    link,
                };
                self.halves.insert(pid, Half { process, since: time });
                if let Some(detail) = self.details.remove(&pid) {
                    self.complete(pid, Some(detail), out);
                }
                return;
            }
            Raw::StartDetail { pid, creator, image } => {
                if self.halves.contains_key(&pid) {
                    self.complete(creator, None, out);
                    self.complete(pid, Some((creator, image)), out);
                } else {
                    if self.details.len() >= 1024 {
                        self.details.clear();
                    }
                    self.details.insert(pid, (creator, image));
                }
                return;
            }
            Raw::Running { pid, parent, name, command_line } => {
                if !self.processes.contains_key(&pid) && !self.halves.contains_key(&pid) {
                    let link = if self.roots.remove(&pid) { Link::Root } else { Link::Background };
                    let (id, parent_id) = (self.number(), self.processes.get(&parent).map(|e| e.process.id));
                    let (image, command_line) = (clip(name, MAX_TEXT), clip(command_line, MAX_TEXT));
                    self.add(Process { id, pid, parent_pid: parent, parent: parent_id, image, command_line, started_us: 0, link });
                }
                return;
            }
            Raw::FileName { key, path } => return self.file_keys.set(key, path),
            Raw::FileOpen { object, path } => return self.objects.set(object, path),
            Raw::FileKey { object, key } => return self.learn(object, key),
            Raw::KeyOpen { pid, base, object, base_name, name, created } => {
                let full = if name.starts_with('\\') {
                    name
                } else {
                    let base = if base_name.is_empty() { self.reg_keys.get(&base).cloned().unwrap_or_default() } else { base_name };
                    match (base.is_empty(), name.is_empty()) {
                        (_, true) => base,
                        // Without the base the name says little, but more than nothing.
                        (true, false) => format!(r"?\{name}"),
                        _ => format!(r"{}\{name}", base.trim_end_matches('\\')),
                    }
                };
                self.reg_keys.set(object, full.clone());
                if !created {
                    return;
                }
                (pid, Action::KeyCreate { key: self.known(full) })
            }
            Raw::Exit { pid, code } => {
                self.complete(pid, None, out);
                let process = self.process(pid);
                if let Some(e) = self.processes.get_mut(&pid) {
                    e.alive = false;
                }
                out.push(event(time, process, Action::ProcessExit { code }));
                return;
            }
            Raw::Module { pid, path } => (pid, Action::ModuleLoad { path: self.known(path) }),
            Raw::FileCreate { pid, object, path } => {
                self.objects.set(object, path.clone());
                (pid, Action::FileCreate { path: self.known(path) })
            }
            Raw::FileLink { pid, path } => (pid, Action::FileCreate { path: self.known(path) }),
            Raw::FileWrite { pid, object, key, offset, bytes } => {
                // Windows tries a write the short way first, and tells it again if it has to go the long way.
                let this = (object, offset, bytes);
                if std::mem::replace(&mut self.last_write, this) == this {
                    return;
                }
                self.learn(object, key);
                let path = self.objects.get(&object).or_else(|| self.file_keys.get(&key)).cloned();
                let path = self.name(path);
                (pid, Action::FileWrite { path, bytes: bytes as u64 })
            }
            Raw::FileDelete { pid, path } => (pid, Action::FileDelete { path: self.known(path) }),
            Raw::FileRename { pid, object, key, path } => {
                let from = self.objects.get(&object).or_else(|| self.file_keys.get(&key)).cloned();
                self.objects.set(object, path.clone());
                self.file_keys.set(key, path.clone());
                (pid, Action::FileRename { from: self.name(from), to: self.known(path) })
            }
            Raw::KeyDelete { pid, object, key } => (pid, Action::KeyDelete { key: self.key(object, key) }),
            Raw::ValueSet { pid, object, key, name, data } => {
                (pid, Action::ValueSet { key: self.key(object, key), name: clip(name, MAX_TEXT), data: clip(data, MAX_TEXT) })
            }
            Raw::ValueDelete { pid, object, key, name } => (pid, Action::ValueDelete { key: self.key(object, key), name: clip(name, MAX_TEXT) }),
            Raw::Connect { pid, local, remote } => {
                (pid, Action::Connect { protocol: "tcp".into(), local: local.to_string(), remote: remote.to_string() })
            }
            Raw::Accept { pid, local, remote } => {
                (pid, Action::Accept { protocol: "tcp".into(), local: local.to_string(), remote: remote.to_string() })
            }
            Raw::Send { pid, udp, local, remote, bytes } => {
                let protocol = if udp { "udp" } else { "tcp" };
                (pid, Action::Send { protocol: protocol.into(), local: local.to_string(), remote: remote.to_string(), bytes: bytes as u64 })
            }
        };
        if pid == self.me {
            return;
        }
        self.complete(pid, None, out);
        let process = self.process(pid);
        if process.link != Link::Background && self.written.len() < MAX_NAMES {
            if let Action::FileCreate { path } | Action::FileWrite { path, .. } | Action::FileRename { to: path, .. } = &action {
                self.written.insert(path.to_lowercase());
            }
        }
        self.join(time, process, action, out);
    }

    fn learn(&mut self, object: u64, key: u64) {
        if let Some(path) = self.objects.get(&object) {
            if self.file_keys.get(&key) != Some(path) {
                self.file_keys.set(key, path.clone());
            }
        }
    }

    fn name(&mut self, path: Option<String>) -> String {
        match path {
            Some(p) => self.known(p),
            None => {
                self.unnamed += 1;
                "(unknown)".into()
            }
        }
    }

    fn key(&mut self, object: u64, key: String) -> String {
        let key = if key.is_empty() { self.reg_keys.get(&object).cloned() } else { Some(key) };
        self.name(key)
    }

    /// Writes, values and packets repeat a lot: the equal ones of a second go as one, with their count.
    fn join(&mut self, time: u64, process: Arc<Process>, action: Action, out: &mut Vec<Out>) {
        let same = match action.clone() {
            Action::FileWrite { path, .. } => Action::FileWrite { path, bytes: 0 },
            Action::Send { protocol, local, remote, .. } => Action::Send { protocol, local, remote, bytes: 0 },
            Action::ValueSet { key, name, .. } => Action::ValueSet { key, name, data: String::new() },
            _ => return out.push(event(time, process, action)),
        };
        if self.joining.len() >= MAX_JOINING {
            self.tick(u64::MAX, out);
        }
        match self.joining.entry((process.id, same)) {
            std::collections::hash_map::Entry::Vacant(v) => {
                v.insert(event(time, process, action));
            }
            std::collections::hash_map::Entry::Occupied(mut o) => {
                let old = &mut o.get_mut().event;
                old.count = old.count.saturating_add(1);
                old.last_us = old.last_us.max(time);
                match (&mut old.action, action) {
                    (Action::FileWrite { bytes, .. }, Action::FileWrite { bytes: more, .. })
                    | (Action::Send { bytes, .. }, Action::Send { bytes: more, .. }) => *bytes = bytes.saturating_add(more),
                    (Action::ValueSet { data, .. }, Action::ValueSet { data: newer, .. }) => *data = newer,
                    _ => {}
                }
            }
        }
    }

    /// Gives what has waited enough at `now`. `u64::MAX` gives everything.
    pub fn tick(&mut self, now: u64, out: &mut Vec<Out>) {
        let start = out.len();
        let late: Vec<u32> = self.halves.iter().filter(|(_, h)| now.saturating_sub(h.since) >= HALF_US).map(|(&pid, _)| pid).collect();
        for pid in late {
            self.complete(pid, None, out);
        }
        out.extend(self.joining.extract_if(|_, o| now.saturating_sub(o.event.time_us) >= JOIN_US).map(|(_, o)| o));
        out[start..].sort_by_key(|o| o.event.time_us);
    }
}

fn event(time: u64, process: Arc<Process>, action: Action) -> Out {
    let sample = process.link != Link::Background;
    Out { event: Event { time_us: time, last_us: time, count: 1, process: process.id, sample, action }, process }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = r"\Device\HarddiskVolume3\t\s.exe";

    fn start(pid: u32, parent: u32, creator: u32) -> Raw {
        Raw::Start { pid, parent, creator, name: "p.exe".into(), command_line: format!("p {pid}") }
    }

    fn run(t: &mut Tracker, raws: Vec<Raw>) -> Vec<Out> {
        let mut out = Vec::new();
        for (i, r) in raws.into_iter().enumerate() {
            t.handle(i as u64, r, &mut out);
        }
        t.tick(u64::MAX, &mut out);
        out
    }

    fn tracker() -> Tracker {
        let mut t = Tracker::new(99, vec![(r"\Device\HarddiskVolume3".into(), "C:".into())]);
        t.follow(10);
        t
    }

    #[test]
    fn follows_the_tree_of_the_sample() {
        let mut t = tracker();
        let detail = |pid, creator, image: &str| Raw::StartDetail { pid, creator, image: image.into() };
        let out = run(
            &mut t,
            vec![
                Raw::Running { pid: 1, parent: 0, name: "explorer.exe".into(), command_line: String::new() },
                start(10, 99, 99),
                detail(10, 99, EXE),
                // The path before the start, and a child of a child.
                detail(11, 10, EXE),
                start(11, 10, 10),
                start(12, 11, 11),
                // A false parent: who created it counts.
                start(13, 1, 1),
                detail(13, 12, EXE),
                start(14, 1, 1),
                // A file of the sample started by somebody else.
                Raw::FileCreate { pid: 11, object: 5, path: r"\Device\HarddiskVolume3\new.exe".into() },
                start(15, 1, 1),
                detail(15, 1, r"\Device\HarddiskVolume3\NEW.exe"),
                Raw::Exit { pid: 10, code: 3 },
            ],
        );
        let mut links: Vec<_> = out.iter().filter(|o| o.event.action == Action::ProcessStart).map(|o| (o.process.pid, o.process.link)).collect();
        links.sort_by_key(|l| l.0);
        assert_eq!(links, [(10, Link::Root), (11, Link::Child), (12, Link::Child), (13, Link::Child), (14, Link::Background), (15, Link::Dropped)]);
        assert_eq!(out[0].process.image, r"C:\t\s.exe");
        let child = out.iter().find(|o| o.process.pid == 11).unwrap();
        assert_eq!(child.process.parent, Some(out[0].process.id));
        assert!(out.iter().any(|o| o.event.action == Action::ProcessExit { code: 3 } && o.event.sample));
        assert_eq!(t.running(10), (4, true));
    }

    #[test]
    fn a_pid_used_again_is_another_process() {
        let mut t = tracker();
        let out = run(&mut t, vec![start(10, 1, 1), Raw::Exit { pid: 10, code: 0 }, start(10, 1, 1)]);
        assert_eq!(out.len(), 3);
        assert_ne!(out[0].process.id, out[2].process.id);
        assert!(!out[2].event.sample);
    }

    #[test]
    fn names_files_and_joins_writes() {
        let mut t = tracker();
        let write = |object, key, offset| Raw::FileWrite { pid: 10, object, key, offset, bytes: 100 };
        let out = run(
            &mut t,
            vec![
                Raw::FileOpen { object: 5, path: r"\Device\HarddiskVolume3\a".into() },
                Raw::FileName { key: 6, path: r"\Device\HarddiskVolume33\b".into() },
                write(5, 0, 0),
                write(5, 0, 0),
                write(5, 0, 100),
                write(1, 6, 0),
                write(1, 1, 100),
                Raw::FileOpen { object: 8, path: r"\Device\HarddiskVolume3\c".into() },
                Raw::FileKey { object: 8, key: 9 },
                write(2, 9, 0),
                Raw::FileRename { pid: 10, object: 5, key: 7, path: r"\Device\HarddiskVolume3\a.locked".into() },
                Raw::FileWrite { pid: 99, object: 5, key: 0, offset: 0, bytes: 1 },
            ],
        );
        let actions: Vec<_> = out.iter().map(|o| (o.event.count, o.event.action.clone())).collect();
        assert_eq!(actions[0], (1, Action::FileRename { from: r"C:\a".into(), to: r"C:\a.locked".into() }));
        assert_eq!(actions[1], (2, Action::FileWrite { path: r"C:\a".into(), bytes: 200 }));
        assert_eq!(actions[2], (1, Action::FileWrite { path: r"\Device\HarddiskVolume33\b".into(), bytes: 100 }));
        assert_eq!(actions[3], (1, Action::FileWrite { path: "(unknown)".into(), bytes: 100 }));
        assert_eq!(actions[4], (1, Action::FileWrite { path: r"C:\c".into(), bytes: 100 }));
        assert_eq!((actions.len(), t.unnamed), (5, 1));
    }

    #[test]
    fn names_registry_keys() {
        let mut t = tracker();
        let open = |base, object, base_name: &str, name: &str, created| Raw::KeyOpen {
            pid: 10,
            base,
            object,
            base_name: base_name.into(),
            name: name.into(),
            created,
        };
        let set = |object, key: &str, data: &str| Raw::ValueSet { pid: 10, object, key: key.into(), name: "v".into(), data: data.into() };
        let out = run(
            &mut t,
            vec![
                open(0, 1, "", r"\REGISTRY\MACHINE\Software", false),
                open(1, 2, "", "X", true),
                set(2, "", "a"),
                set(2, "", "b"),
                Raw::ValueDelete { pid: 10, object: 7, key: r"\Registry\User\S-1".into(), name: "v".into() },
            ],
        );
        let actions: Vec<_> = out.iter().map(|o| o.event.action.clone()).collect();
        assert_eq!(actions[0], Action::KeyCreate { key: r"HKLM\Software\X".into() });
        assert_eq!(actions[1], Action::ValueDelete { key: r"HKU\S-1".into(), name: "v".into() });
        assert_eq!(actions[2], Action::ValueSet { key: r"HKLM\Software\X".into(), name: "v".into(), data: "b".into() });
        assert_eq!(out[2].event.count, 2);
    }

    #[test]
    fn memory_stays_bounded() {
        let mut t = tracker();
        let mut out = Vec::new();
        for i in 0..150_000u32 {
            t.handle(0, Raw::FileOpen { object: i as u64, path: "x".into() }, &mut out);
            t.handle(0, Raw::FileWrite { pid: i, object: i as u64, key: 0, offset: 0, bytes: 1 }, &mut out);
            t.handle(0, Raw::StartDetail { pid: i, creator: 0, image: "x".into() }, &mut out);
            out.clear();
        }
        assert!(t.objects.0.iter().map(HashMap::len).sum::<usize>() <= MAX_NAMES);
        assert!(t.processes.len() <= MAX_PROCESSES && t.joining.len() <= MAX_JOINING && t.details.len() <= 1024);
    }
}
