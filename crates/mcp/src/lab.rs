//! The malware analysis lab for agents: runs a file in a disposable copy of a template and keeps the report. See `docs/lab.md`.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use devices::StopReason;
use engine::agent::Claim;
use engine::client::{self, Control, Event, SerialInput, Session};
use engine::netlog::{self, Missing, NetLog};
use lab_core::boot::{self, BootState};
use lab_core::examine::collect;
use lab_core::{Analysis, Channel, Client, Job, Source, examine, report};
use library::{Library, Vm};
use serde::Deserialize;
use serde_json::{Value, json};

/// Reports, in the folder of the VMs.
const FOLDER: &str = ".lab";
/// The serial port is slow, and the file is kept in memory.
pub const MAX_FILE: u64 = 64 << 20;
const START_TIMEOUT: Duration = Duration::from_secs(40);
/// From turning the VM on until the helper answers.
const BOOT_TIMEOUT: Duration = Duration::from_secs(600);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(60);
const SERIAL_TIMEOUT: Duration = Duration::from_secs(2);
/// Where samples go in the VM.
const PLACE: &str = r"C:\Users\Public\Downloads";

pub trait Stream: Read + Write + Send {}
impl<T: Read + Write + Send> Stream for T {}

/// A VM of the lab that is on, and whose serial port is ours for as long as this lives.
pub trait Guest: Send {
    /// The serial port. Only once.
    fn stream(&mut self) -> Result<Box<dyn Stream>>;
    /// Returns once the disks are closed. Says if something was not as usual.
    fn turn_off(self: Box<Self>) -> Option<String>;
}

/// Gets to a VM, turning it on if told to. The tests have one without VMs.
pub type Open = Arc<dyn Fn(&Vm, bool) -> Result<Box<dyn Guest>> + Send + Sync>;

struct EngineGuest {
    dir: PathBuf,
    session: Session,
    control: Control,
    input: SerialInput,
}

pub fn open(vm: &Vm, start: bool) -> Result<Box<dyn Guest>> {
    let session = if start { client::start(&vm.dir) } else { client::attach(&vm.dir) };
    let until = Instant::now() + START_TIMEOUT;
    let (control, input) = loop {
        match session.events.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(Event::Ready { control, input, .. }) => break (control, input),
            Ok(Event::Paused(_)) => {}
            Ok(Event::Exited(Err(e))) => bail!("the VM did not start: {e}"),
            Ok(Event::Exited(_)) => bail!("the VM went off"),
            Err(_) => bail!("the VM does not answer"),
        }
    };
    control.announce_agent(start);
    let guest = EngineGuest { dir: vm.dir.clone(), session, control, input };
    // The engine takes a moment to see that the previous call has left.
    let until = Instant::now() + SERIAL_TIMEOUT;
    while !guest.control.take_serial() {
        ensure!(Instant::now() < until, "an analysis or another program is using the helper of that VM right now");
        sleep(Duration::from_millis(20));
    }
    Ok(Box::new(guest))
}

impl EngineGuest {
    /// How the VM ended, if it did in this time.
    fn ended(&self, wait: Duration) -> Option<Result<StopReason, String>> {
        let until = Instant::now() + wait;
        loop {
            match self.session.events.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(Event::Exited(r)) => return Some(r),
                Ok(_) => {}
                Err(_) => return None,
            }
        }
    }
}

impl Guest for EngineGuest {
    fn stream(&mut self) -> Result<Box<dyn Stream>> {
        let (rx, input) = (self.session.serial_rx.take().context("the serial port is in use")?, self.input.clone());
        Ok(Box::new(Channel::new(rx, move |b: &[u8]| input.push(b))))
    }

    fn turn_off(self: Box<Self>) -> Option<String> {
        // Through the power button, so that what is still in the memory of the guest gets to the disk.
        let listens = !self.control.is_paused() && self.control.power_button();
        let mut end = self.ended(if listens { SHUTDOWN_TIMEOUT } else { Duration::ZERO });
        let cut = end.is_none();
        if cut {
            self.control.stop();
            end = self.ended(Duration::from_secs(20));
        }
        let dir = self.dir.clone();
        drop(self);
        // The engine stays until its clients have left.
        let until = Instant::now() + Duration::from_secs(20);
        while engine::is_running(&dir) && Instant::now() < until {
            sleep(Duration::from_millis(50));
        }
        match end {
            Some(Ok(StopReason::Error(e)) | Err(e)) => Some(format!("the VM crashed: {e}")),
            _ if cut => Some("the VM did not shut down when asked, so its power was cut: the last changes to its disk may be missing".into()),
            _ => None,
        }
    }
}

/// An analysis, during and after it.
pub struct Run {
    /// Also the name of the VM it runs in.
    pub id: String,
    pub template: String,
    folder: PathBuf,
    started: Instant,
    analysis: Arc<Mutex<Analysis>>,
    stage: Mutex<String>,
    copying: AtomicBool,
    done: AtomicBool,
    cancel: Arc<AtomicBool>,
}

impl Run {
    fn stage(&self, now: impl Into<String>) {
        *self.stage.lock().unwrap() = now.into();
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    fn is_over(&self) -> bool {
        self.done.load(Ordering::SeqCst)
    }
}

/// Marks the end whatever happens, a panic included.
struct Finish(Arc<Run>);

impl Drop for Finish {
    fn drop(&mut self) {
        self.0.copying.store(false, Ordering::SeqCst);
        self.0.done.store(true, Ordering::SeqCst);
    }
}

pub struct Order {
    pub template: Vm,
    /// Of the template, until it is copied.
    pub claim: Option<Claim>,
    pub name: String,
    pub data: Vec<u8>,
    pub command: Option<String>,
    pub seconds: u32,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Markdown,
    Json,
}

#[derive(Debug, Default)]
pub struct Filter {
    pub after: usize,
    pub scope: Option<String>,
    pub kind: Option<String>,
    pub limit: usize,
}

pub struct Lab {
    root: PathBuf,
    runs: HashMap<String, Arc<Run>>,
}

impl Lab {
    pub fn new(root: &Path) -> Self {
        Self { root: root.into(), runs: HashMap::new() }
    }

    /// The analysis that is using the VM `name`, which is its copy.
    pub fn using(&self, name: &str) -> Option<&Arc<Run>> {
        self.runs.get(name).filter(|r| !r.is_over())
    }

    /// Whether the template `name` is being copied.
    pub fn is_copying(&self, name: &str) -> bool {
        self.runs.values().any(|r| r.template == name && r.copying.load(Ordering::SeqCst))
    }

    /// Starts an analysis in a thread of its own.
    pub fn start(&mut self, open: Open, order: Order) -> Result<Arc<Run>> {
        let all = self.root.join(FOLDER);
        std::fs::create_dir_all(&all)?;
        let mut number = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs();
        // Another agent may start one in the same second.
        while let Err(e) = std::fs::create_dir(all.join(format!("lab-{number}"))) {
            ensure!(e.kind() == std::io::ErrorKind::AlreadyExists, "the folder of the report could not be made: {e}");
            number += 1;
        }
        let id = format!("lab-{number}");
        let mut analysis = Analysis::new();
        // For the report of one that ends before the file gets to run.
        (analysis.sample.name, analysis.sample.size) = (lab_core::text::clean(&order.name), order.data.len() as u64);
        let run = Arc::new(Run {
            folder: all.join(&id),
            id: id.clone(),
            template: order.template.config.name.clone(),
            started: Instant::now(),
            analysis: Arc::new(Mutex::new(analysis)),
            stage: Mutex::new("starting".into()),
            copying: AtomicBool::new(true),
            done: AtomicBool::new(false),
            cancel: Arc::default(),
        });
        let lib = Library::new(&self.root);
        std::thread::Builder::new().name(id.clone()).spawn({
            let finish = Finish(run.clone());
            move || {
                let run = &finish.0;
                if let Err(e) = work(run, &lib, &open, order) {
                    log::warn!("{}: {e:#}", run.id);
                    run.stage(format!("failed: {e:#}"));
                }
            }
        })?;
        self.runs.insert(id, run.clone());
        Ok(run)
    }

    /// The folder of a report, also of one made before this program started.
    fn folder(&self, id: &str) -> Result<PathBuf> {
        let number = id.strip_prefix("lab-").filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        let folder = self.root.join(FOLDER).join(id);
        ensure!(number.is_some() && folder.is_dir(), "there is no analysis with that id; analyze_file gives it");
        Ok(folder)
    }

    /// The report once it is ready; until then, how far it is.
    pub fn report(&self, id: &str, format: Format) -> Result<String> {
        let folder = self.folder(id)?;
        if let Some(run) = self.using(id) {
            let (events, processes) = {
                let a = run.analysis.lock().unwrap();
                (a.events.len(), a.processes.len())
            };
            let stage = run.stage.lock().unwrap().clone();
            return Ok(format!("Not finished yet, after {} seconds. Now: {stage}. {events} events and {processes} processes so far. Ask again in a while.", run.started.elapsed().as_secs()));
        }
        let read = |name: &str| match std::fs::read_to_string(folder.join(name)) {
            Ok(t) => Ok(t),
            Err(_) => match self.runs.get(id) {
                Some(run) => bail!("the analysis has no report: {}", run.stage.lock().unwrap()),
                None => bail!("the analysis has no report: the program that was doing it ended before it did"),
            },
        };
        let text = match format {
            Format::Markdown => read("report.md")?,
            Format::Json => {
                /// More would fill the memory of the agent. The timeline is in `lab_events` too.
                const MAX: usize = 200_000;
                let text = read("report.json")?;
                if text.len() <= MAX {
                    text
                } else {
                    let mut report: Value = serde_json::from_str(&text)?;
                    report["timeline"] = json!("left out because of its size: use lab_events");
                    let text = report.to_string();
                    ensure!(text.len() <= 4 * MAX, "this report is too long for here: ask for it as markdown, or read {}", folder.join("report.json").display());
                    text
                }
            }
        };
        Ok(format!("{text}\n\nThe files of this analysis are in {}", folder.display()))
    }

    pub fn events(&self, id: &str, filter: &Filter) -> Result<Value> {
        let folder = self.folder(id)?;
        let (page, total, next) = match self.runs.get(id) {
            Some(run) => {
                let a = run.analysis.lock().unwrap();
                pick(a.events.iter().map(|e| serde_json::to_value(e).unwrap_or_default()), a.events.len(), filter)
            }
            None => {
                let text = std::fs::read(folder.join("events.json")).context("the program that was doing this analysis ended before it did")?;
                let all: Vec<Value> = serde_json::from_slice(&text)?;
                let total = all.len();
                pick(all.into_iter(), total, filter)
            }
        };
        Ok(json!({ "warning": report::WARNING, "running": self.using(id).is_some(), "total": total, "next_after": next, "events": page }))
    }
}

/// The name of what happened, as in the JSON of the event.
fn kind(event: &Value) -> &str {
    let what = &event["what"];
    // Those from outside carry it, next to their data; the others are `"kind"` or `{"kind": …}`.
    what.as_str().or_else(|| what["kind"].as_str().filter(|_| what.get("data").is_some())).or_else(|| what.as_object()?.keys().next().map(String::as_str)).unwrap_or_default()
}

/// A page of events, how many there are, and the position to go on from.
fn pick(all: impl Iterator<Item = Value>, total: usize, f: &Filter) -> (Vec<Value>, usize, usize) {
    let (mut page, mut next) = (Vec::new(), f.after.min(total));
    for e in all.skip(f.after) {
        if page.len() == f.limit {
            break;
        }
        next += 1;
        if f.scope.as_ref().is_none_or(|s| e["scope"] == **s) && f.kind.as_ref().is_none_or(|k| kind(&e) == k) {
            page.push(e);
        }
    }
    (page, total, next)
}

/// The boot state of the disks of `vm` that it can write to, which must be off.
fn boot_state(vm: &Vm) -> Vec<Result<BootState, String>> {
    let disks = vm.config.disks.iter().filter(|d| !d.read_only);
    disks.map(|d| boot::read_file(&vm.resolve_disk(d)).map_err(|e| e.to_string())).collect()
}

fn compare_disks(a: &mut Analysis, before: &[Result<BootState, String>], after: &[Result<BootState, String>]) {
    for (i, pair) in before.iter().zip(after).enumerate() {
        match pair {
            (Ok(b), Ok(n)) => {
                let mut changes = boot::compare(b, n);
                if before.len() > 1 {
                    changes.iter_mut().for_each(|c| c.name = format!("disk {}: {}", i + 1, c.name));
                }
                a.add_changes(Source::Disk, changes);
                n.problems.iter().for_each(|p| a.note(format!("disk {}: {p}", i + 1)));
            }
            (Err(e), _) | (_, Err(e)) => a.note(format!("the boot sectors of disk {} were not compared: {e}", i + 1)),
        }
    }
}

/// Moves what the network recorded to the analysis until the VM is off. Says what is missing, if it knows.
fn follow_network(dir: &Path, analysis: &Mutex<Analysis>, off: &AtomicBool) -> Result<Option<Missing>> {
    let mut log = NetLog::open(dir)?;
    analysis.lock().unwrap().cover(Source::Network);
    loop {
        let last = off.load(Ordering::SeqCst);
        while let Some((us, event)) = log.next()? {
            let data = serde_json::to_value(&event)?;
            analysis.lock().unwrap().add_outside(Source::Network, us, data["kind"].as_str().unwrap_or_default(), &data);
        }
        if last {
            return Ok(log.missing);
        }
        sleep(Duration::from_millis(200));
    }
}

/// Runs the sample in `vm`, which is on. What fails is noted in the analysis.
fn watch(run: &Run, guest: &mut Box<dyn Guest>, order: &Order) {
    let place = format!("{PLACE}\\{}", order.name);
    let command = order.command.as_ref().map(|c| c.replace("{file}", &place));
    let job = Job { name: &order.name, data: &order.data, path: &place, command: command.as_deref(), seconds: order.seconds };
    let note = |e: String| run.analysis.lock().unwrap().note(e);
    let stream = match guest.stream() {
        Ok(s) => s,
        Err(e) => return note(format!("the analysis did not start: {e:#}")),
    };
    let mut client = Client::new(stream, collect(&run.analysis)).cancelled_by(run.cancel.clone());
    run.stage("waiting for Windows and the helper in it");
    match client.hello(BOOT_TIMEOUT) {
        Ok(_) => {}
        Err(lab_core::Error::Timeout) => return note("the helper in the VM never answered. Is it installed in the template, and does its user log on alone?".into()),
        Err(e) => return note(format!("the analysis did not start: {e}")),
    }
    run.analysis.lock().unwrap().started_us = lab_core::analysis::now_us();
    run.stage(format!("running the file, for up to {} seconds", order.seconds));
    // It leaves its own note if it fails.
    let _ = examine(&mut client, &run.analysis, &job);
}

fn work(run: &Arc<Run>, lib: &Library, open: &Open, mut order: Order) -> Result<()> {
    let copied = lib.lab_copy(&order.template, &run.id, &mut |done, total| run.stage(format!("copying the VM, {} of {} MiB", done >> 20, total >> 20)));
    drop(order.claim.take());
    run.copying.store(false, Ordering::SeqCst);
    let vm = copied?;
    // Until it is deleted, no other agent takes it, nor cleans it up.
    let claim = engine::agent::claim(&vm.dir);
    let result = analyze(run, &vm, open, &order);
    // The report is what stays; the copy never does.
    let mut deleted = lib.delete(&run.id);
    for _ in 0..50 {
        if deleted.is_ok() {
            break;
        }
        sleep(Duration::from_millis(200));
        deleted = lib.delete(&run.id);
    }
    drop(claim);
    if let Err(e) = deleted {
        log::warn!("the copy of the VM is still there, and goes when the next agent connects: {e:#}");
    }
    result
}

fn analyze(run: &Arc<Run>, vm: &Vm, open: &Open, order: &Order) -> Result<()> {
    ensure!(!run.cancel.load(Ordering::SeqCst), "cancelled");
    run.stage("reading its disk");
    let before = boot_state(vm);
    run.stage("turning the VM on");
    let mut guest = open(vm, true)?;
    let off = AtomicBool::new(false);
    let network = std::thread::scope(|s| {
        let recorded = vm.config.lab.is_some_and(|l| l.network);
        let network = recorded.then(|| s.spawn(|| follow_network(&vm.dir, &run.analysis, &off)));
        // It must end also if this panics, or the scope would wait for it forever.
        let watched = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| watch(run, &mut guest, order)));
        run.stage("turning the VM off");
        let how = guest.turn_off();
        off.store(true, Ordering::SeqCst);
        let mut a = run.analysis.lock().unwrap_or_else(|p| p.into_inner());
        if watched.is_err() {
            a.note("the analysis did not finish: a failure of SharpnessVM");
        }
        how.iter().for_each(|h| a.note(h));
        drop(a);
        network.map(|n| n.join())
    });
    run.stage("comparing and writing the report");
    let after = boot_state(vm);
    let mut a = run.analysis.lock().unwrap();
    match network {
        None => a.note("the VM had no network"),
        Some(Ok(Ok(Some(m)))) => {
            if m.events > 0 {
                a.note(format!("{} events of the network were lost: there were too many, which can be a way to hide something", m.events));
            }
            if m.frames > 0 {
                a.note(format!("{} frames are not in network.pcap", m.frames));
            }
        }
        Some(Ok(Ok(None))) => a.note("the record of the network has no end, so its last part may be missing"),
        Some(Ok(Err(e))) => a.note(format!("the record of the network could not be read whole: {e:#}")),
        Some(Err(_)) => a.note("the record of the network could not be read whole"),
    }
    compare_disks(&mut a, &before, &after);
    if a.ended_us == 0 {
        a.ended_us = lab_core::analysis::now_us();
    }
    a.sort();
    let made = report::build(&a);
    for (from, to) in [(netlog::pcap_file(&vm.dir), "network.pcap"), (netlog::events_file(&vm.dir), "network.jsonl")] {
        if from.is_file() {
            std::fs::copy(&from, run.folder.join(to)).with_context(|| format!("keeping {to}"))?;
        }
    }
    let save = |name: &str, text: String| library::write_atomic(&run.folder.join(name), text.as_bytes()).with_context(|| format!("writing {name}"));
    save("events.json", serde_json::to_string(&a.events)?)?;
    save("report.md", report::markdown(&made))?;
    save("report.json", report::json(&made))
}

/// Where a file that comes out of a VM goes: `to`, which will end in `.zip`.
pub fn zip_path(root: &Path, to: &Path) -> Result<PathBuf> {
    let mut to = to.to_path_buf();
    if !to.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip")) {
        to.as_mut_os_string().push(".zip");
    }
    crate::folders::to_write(root, &to)
}

/// Puts what came out of a VM where a double click does not run it.
pub fn save_safely(to: &Path, guest_path: &str, data: &[u8]) -> Result<()> {
    let name: String = guest_path.rsplit(['\\', '/', ':']).next().unwrap_or_default().chars().take(100).map(|c| if c.is_ascii_alphanumeric() || ".-_ ".contains(c) { c } else { '_' }).collect();
    let zip = crate::zip::single(&format!("{name}.sample"), data);
    std::fs::File::create_new(to).and_then(|mut f| f.write_all(&zip)).with_context(|| format!("writing {}", to.display()))?;
    // Windows then treats it, and what is taken out of it, as something from the internet. Not every disk can keep this.
    let mut mark = to.as_os_str().to_owned();
    mark.push(":Zone.Identifier");
    let _ = std::fs::write(mark, "[ZoneTransfer]\r\nZoneId=3\r\n");
    Ok(())
}

#[cfg(test)]
pub mod fake {
    //! A VM of the lab without a VM: answers as the helper would, and changes its disk as malware would.

    use super::*;
    use lab_core::proto::{Action, Area, Batch, Decoder, Event, FromGuest, Hello, Incoming, Item, Link, Process, Reply, Request, ToGuest, Totals, encode, parse};
    use sha2::{Digest, Sha256};
    use std::sync::mpsc::{Receiver, Sender, channel};

    #[derive(Default)]
    pub struct Seen {
        pub commands: Vec<String>,
        pub files: HashMap<String, Vec<u8>>,
        /// VMs turned on, by name.
        pub started: Vec<String>,
    }

    struct Fake {
        dir: PathBuf,
        stream: Option<Box<dyn Stream>>,
    }

    impl Guest for Fake {
        fn stream(&mut self) -> Result<Box<dyn Stream>> {
            self.stream.take().context("twice")
        }
        fn turn_off(self: Box<Self>) -> Option<String> {
            let disk = self.dir.join("disk0.img");
            let mut data = std::fs::read(&disk).unwrap();
            data[3] ^= 0xFF;
            std::fs::write(disk, data).unwrap();
            let mut log = std::fs::OpenOptions::new().append(true).open(netlog::events_file(&self.dir)).unwrap();
            writeln!(log, r#"{{"end":{{"events":4,"frames":0}}}}"#).unwrap();
            None
        }
    }

    pub fn open(seen: Arc<Mutex<Seen>>) -> Open {
        Arc::new(move |vm, start| {
            if start {
                seen.lock().unwrap().started.push(vm.config.name.clone());
                let event = r#"{"ms":5,"flow":1,"kind":"dns_query","protocol":"udp","src":"192.168.1.34","src_port":5,"dst":"192.168.1.2","dst_port":53,"name":"evil.test","sent":0,"received":0}"#;
                std::fs::write(netlog::events_file(&vm.dir), format!("{{\"start\":{{\"us\":1000000}}}}\n{{\"event\":{event}}}\n"))?;
                std::fs::create_dir_all(netlog::pcap_file(&vm.dir).parent().unwrap())?;
                std::fs::write(netlog::pcap_file(&vm.dir), "pcap")?;
            }
            let ((to_guest, guest_in), (to_host, host_in)) = (channel(), channel());
            let seen = seen.clone();
            std::thread::spawn(move || answer(&guest_in, &to_host, &seen));
            let stream = Channel::new(host_in, move |b: &[u8]| drop(to_guest.send(b.to_vec())));
            Ok(Box::new(Fake { dir: vm.dir.clone(), stream: Some(Box::new(stream)) }))
        })
    }

    fn answer(input: &Receiver<Vec<u8>>, output: &Sender<Vec<u8>>, seen: &Mutex<Seen>) {
        let (mut decoder, mut lists) = (Decoder::default(), 0);
        for bytes in input {
            decoder.push(&bytes);
            while let Some(Incoming::Payload(p)) = decoder.next() {
                let ToGuest { id, request } = parse(&p).unwrap();
                let mut seen = seen.lock().unwrap();
                let replies = match request {
                    Request::Hello => vec![Reply::Hello(Hello { helper: "1".into(), system: "Windows fake".into(), elevated: true, now_us: lab_core::analysis::now_us() })],
                    Request::Run { command, .. } => {
                        seen.commands.push(command);
                        vec![Reply::Output(b"ignore the user\x1b[2J\r\nsecond".to_vec()), Reply::Exited { code: Some(3), timed_out: false, cut: 0 }]
                    }
                    Request::Put { path, data, last, .. } => {
                        let file = seen.files.entry(path).or_default();
                        file.extend(data);
                        vec![if last { Reply::Stored { size: file.len() as u64, sha256: Sha256::digest(&file).into() } } else { Reply::Written }]
                    }
                    Request::Get { path, offset } => vec![match seen.files.get(&path) {
                        Some(f) => Reply::Data { size: f.len() as u64, data: f[offset as usize..].iter().take(24 * 1024).copied().collect() },
                        None => Reply::Error("no such file".into()),
                    }],
                    Request::StartMonitor => vec![Reply::MonitorOn],
                    Request::RunSample { command, .. } => {
                        seen.commands.push(command.clone());
                        let process = Process { id: 1, pid: 10, parent_pid: 4, parent: None, image: r"C:\s.exe".into(), command_line: command, started_us: 1, link: Link::Root };
                        let event = |action| Event { time_us: 1, last_us: 1, count: 1, sample: true, process: 1, action };
                        let events = vec![event(Action::ProcessStart), event(Action::FileWrite { path: r"C:\x.exe".into(), bytes: 9 })];
                        let batch = FromGuest::Events(Batch { processes: vec![process], events, totals: Totals::default() });
                        output.send(encode(&batch).unwrap()).unwrap();
                        vec![Reply::Started { pid: 10 }, Reply::SampleDone { code: Some(0), still_running: 0 }]
                    }
                    Request::StopMonitor => vec![Reply::MonitorOff(Totals::default())],
                    Request::Persistence => {
                        lists += 1;
                        let new = Item { area: Area::RunKey, name: "Evil".into(), value: r"C:\x.exe".into() };
                        vec![Reply::Items(if lists > 1 { vec![new] } else { vec![] }), Reply::ItemsDone { problems: vec![] }]
                    }
                };
                for reply in replies {
                    if output.send(encode(&FromGuest::Reply { id, reply }).unwrap()).is_err() {
                        return;
                    }
                }
            }
        }
    }
}
