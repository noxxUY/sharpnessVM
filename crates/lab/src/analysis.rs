//! Everything seen in a run, whoever saw it.

use std::collections::{BTreeMap, HashMap};
use std::time::{SystemTime, UNIX_EPOCH};

use guest_helper::proto::{Action, Area, Batch, Item, Link, Totals};
use serde::Serialize;
use serde_json::Value;

use crate::text::{clean, clean_json};

/// Bytes kept of the events of the sample, of the background, and of the outside sources.
const MAX_BYTES: [usize; 3] = [64 << 20, 16 << 20, 32 << 20];
const MAX_PROCESSES: usize = 50_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// The helper inside the VM, which a sample with administrator rights can deceive.
    Guest,
    /// These three are seen from outside the VM.
    Network,
    Disk,
    Firmware,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Sample,
    /// Another process of the VM.
    Background,
    /// Seen in the VM as a whole: nothing says who did it.
    Machine,
}

#[derive(Clone, Debug, Serialize)]
pub struct Event {
    pub id: u32,
    /// Microseconds since 1970 (UTC), in the clock of this PC.
    pub time_us: u64,
    pub last_us: u64,
    pub count: u32,
    pub source: Source,
    pub scope: Scope,
    /// Number of the process in the analysis.
    pub process: Option<u32>,
    pub what: Kind,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Kind {
    Guest(Action),
    /// A difference between before and after.
    Changed { changed: Change },
    /// Something an outside source saw while it ran, as its own JSON.
    Outside { kind: String, data: Value },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    BootSector,
    EfiFile,
    Variable,
    #[serde(untagged)]
    Persistence(Area),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Change {
    pub place: Place,
    pub name: String,
    /// `None` if it was not there.
    pub before: Option<String>,
    pub after: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Process {
    pub id: u32,
    pub pid: u32,
    pub parent_pid: u32,
    pub parent: Option<u32>,
    pub image: String,
    pub command_line: String,
    pub started_us: u64,
    pub link: Link,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Sample {
    pub name: String,
    pub size: u64,
    pub sha256: String,
    pub command: String,
    pub exit_code: Option<i32>,
    pub still_running: u32,
    /// Whether it got to run.
    pub ran: bool,
}

#[derive(Default)]
pub struct Analysis {
    pub sample: Sample,
    pub system: String,
    pub started_us: u64,
    pub ended_us: u64,
    pub processes: BTreeMap<u32, Process>,
    pub events: Vec<Event>,
    pub totals: Totals,
    /// Events that did not fit here.
    pub left_out: u64,
    /// Which sources were compared or listened to.
    pub covered: Vec<Source>,
    /// What went wrong or was not looked at. It may quote the guest.
    pub notes: Vec<String>,
    /// What to add to the guest's clock to have this PC's.
    offset_us: i64,
    bytes: [usize; 3],
}

pub fn now_us() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_micros() as u64)
}

fn clean_action(a: Action) -> Action {
    let c = |s: String| clean(&s);
    match a {
        Action::ProcessStart | Action::ProcessExit { .. } => a,
        Action::ModuleLoad { path } => Action::ModuleLoad { path: c(path) },
        Action::FileCreate { path } => Action::FileCreate { path: c(path) },
        Action::FileWrite { path, bytes } => Action::FileWrite { path: c(path), bytes },
        Action::FileDelete { path } => Action::FileDelete { path: c(path) },
        Action::FileRename { from, to } => Action::FileRename { from: c(from), to: c(to) },
        Action::KeyCreate { key } => Action::KeyCreate { key: c(key) },
        Action::KeyDelete { key } => Action::KeyDelete { key: c(key) },
        Action::ValueSet { key, name, data } => Action::ValueSet { key: c(key), name: c(name), data: c(data) },
        Action::ValueDelete { key, name } => Action::ValueDelete { key: c(key), name: c(name) },
        Action::Connect { protocol, local, remote } => Action::Connect { protocol: c(protocol), local: c(local), remote: c(remote) },
        Action::Accept { protocol, local, remote } => Action::Accept { protocol: c(protocol), local: c(local), remote: c(remote) },
        Action::Send { protocol, local, remote, bytes } => Action::Send { protocol: c(protocol), local: c(local), remote: c(remote), bytes },
    }
}

impl Analysis {
    pub fn new() -> Self {
        Self { started_us: now_us(), ..Self::default() }
    }

    /// Sets the clock of the guest against the one of this PC.
    pub fn set_guest_clock(&mut self, guest_now_us: u64) {
        self.offset_us = (now_us() as i64).saturating_sub(i64::try_from(guest_now_us).unwrap_or(i64::MAX));
    }

    pub fn note(&mut self, note: impl AsRef<str>) {
        if self.notes.len() < 200 {
            self.notes.push(clean(note.as_ref()));
        }
    }

    pub fn cover(&mut self, source: Source) {
        if !self.covered.contains(&source) {
            self.covered.push(source);
        }
    }

    fn push(&mut self, mut event: Event) {
        let (queue, size) = (event.scope as usize, std::mem::size_of::<Event>() + weight(&event.what));
        if self.bytes[queue] + size > MAX_BYTES[queue] {
            self.left_out += 1;
            return;
        }
        self.bytes[queue] += size;
        event.id = self.events.len() as u32 + 1;
        self.events.push(event);
    }

    /// Adds what the helper sent.
    pub fn add_batch(&mut self, batch: Batch) {
        self.totals = batch.totals;
        let shift = |us: u64| us.saturating_add_signed(self.offset_us);
        for p in batch.processes {
            if self.processes.len() >= MAX_PROCESSES {
                self.left_out += 1;
                continue;
            }
            let started_us = if p.started_us == 0 { 0 } else { shift(p.started_us) };
            // The first one stands: a number is never used again.
            self.processes.entry(p.id).or_insert(Process {
                id: p.id,
                pid: p.pid,
                parent_pid: p.parent_pid,
                parent: p.parent,
                image: clean(&p.image),
                command_line: clean(&p.command_line),
                started_us,
                link: p.link,
            });
        }
        let offset = self.offset_us;
        for e in batch.events {
            let shift = |us: u64| us.saturating_add_signed(offset);
            self.push(Event {
                id: 0,
                time_us: shift(e.time_us),
                last_us: shift(e.last_us),
                count: e.count.max(1),
                source: Source::Guest,
                scope: if e.sample { Scope::Sample } else { Scope::Background },
                process: self.processes.contains_key(&e.process).then_some(e.process),
                what: Kind::Guest(clean_action(e.action)),
            });
        }
    }

    /// Adds something an outside source saw, as JSON. The rules and the report look, if they are there, at `kind`, `dst`, `dst_port`,
    /// `name`, `tls.sni` and `http` (`method`, `host`, `path`).
    pub fn add_outside(&mut self, source: Source, time_us: u64, kind: &str, data: &Value) {
        self.cover(source);
        let what = Kind::Outside { kind: clean(kind), data: clean_json(data) };
        self.push(Event { id: 0, time_us, last_us: time_us, count: 1, source, scope: Scope::Machine, process: None, what });
    }

    pub fn add_changes(&mut self, source: Source, changes: Vec<Change>) {
        self.cover(source);
        let time_us = now_us();
        for changed in changes {
            let what = Kind::Changed { changed };
            self.push(Event { id: 0, time_us, last_us: time_us, count: 1, source, scope: Scope::Machine, process: None, what });
        }
    }

    /// In the order they happened; they arrive almost in it.
    pub fn sort(&mut self) {
        self.events.sort_by_key(|e| e.time_us);
        for (i, e) in self.events.iter_mut().enumerate() {
            e.id = i as u32 + 1;
        }
    }

    pub fn event(&self, id: u32) -> Option<&Event> {
        self.events.get((id as usize).checked_sub(1)?).filter(|e| e.id == id)
    }
}

/// About how much memory its texts take.
fn weight(kind: &Kind) -> usize {
    match kind {
        Kind::Guest(a) => match a {
            Action::ProcessStart | Action::ProcessExit { .. } => 0,
            Action::ModuleLoad { path: a } | Action::FileCreate { path: a } | Action::FileWrite { path: a, .. } | Action::FileDelete { path: a } => a.len(),
            Action::KeyCreate { key: a } | Action::KeyDelete { key: a } => a.len(),
            Action::FileRename { from: a, to: b } | Action::ValueDelete { key: a, name: b } => a.len() + b.len(),
            Action::ValueSet { key, name, data } => key.len() + name.len() + data.len(),
            Action::Connect { protocol: a, local: b, remote: c }
            | Action::Accept { protocol: a, local: b, remote: c }
            | Action::Send { protocol: a, local: b, remote: c, .. } => a.len() + b.len() + c.len(),
        },
        Kind::Changed { changed: c } => c.name.len() + c.before.as_ref().map_or(0, String::len) + c.after.as_ref().map_or(0, String::len),
        // The nodes of the value take more than its text.
        Kind::Outside { kind, data } => kind.len() + 4 * data.to_string().len(),
    }
}

/// What is different between two maps of names and values.
pub fn differences(place: impl Fn(&str) -> Place, before: &BTreeMap<String, String>, after: &BTreeMap<String, String>) -> Vec<Change> {
    let gone = before.iter().filter(|(n, _)| !after.contains_key(*n)).map(|(n, v)| (n, Some(v), None));
    let new = after.iter().filter(|(n, v)| before.get(*n) != Some(v)).map(|(n, v)| (n, before.get(n), Some(v)));
    gone.chain(new).map(|(n, b, a)| Change { place: place(n), name: n.clone(), before: b.cloned(), after: a.cloned() }).collect()
}

/// What is different between two lists of the helper.
pub fn compare_items(before: &[Item], after: &[Item]) -> Vec<Change> {
    let mut areas: HashMap<Area, [BTreeMap<String, String>; 2]> = HashMap::new();
    for (side, items) in [before, after].into_iter().enumerate() {
        for i in items {
            areas.entry(i.area).or_default()[side].insert(clean(&i.name), clean(&i.value));
        }
    }
    let mut areas: Vec<_> = areas.into_iter().collect();
    areas.sort_by_key(|a| a.0);
    areas.iter().flat_map(|(area, [b, a])| differences(|_| Place::Persistence(*area), b, a)).collect()
}
