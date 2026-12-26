//! The engine's side: runs one VM and serves its clients.

use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use devices::StopReason;
use devices::display::FbMemory;
use i18n::app::tr;

use crate::machine::{self, Handles};
use crate::pipe::{Listener, Pipe};
use crate::sandbox::Handed;
use crate::proto::{Cursor, Exit, FromEngine, Picture, ToEngine, VERSION};

/// Messages of the engine, in the VM directory.
pub const LOG_FILE: &str = "engine.log";
/// Console output kept for clients that come later.
const SERIAL_LOG: usize = 256 * 1024;
/// The guest writes byte by byte. They go to the clients together, once there are this many or this time has passed.
const SERIAL_BATCH: usize = 4096;
const SERIAL_WAIT: Duration = Duration::from_millis(2);
/// Messages waiting for a client; one that falls further behind is dropped.
const QUEUE: usize = 4096;
/// How often the screen is looked at.
const POLL: Duration = Duration::from_millis(3);
/// Pictures a client may hold at a time: the one it shows, one it is copying and the next.
const MAX_HOLDS: usize = 3;
const PAUSE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a VM waits for its agent to come back (a restarted program reconnects) before it is asked to shut down.
const AGENT_BACK: Duration = Duration::from_secs(60);
/// How long the guest may take to shut down after that.
const SHUTDOWN: Duration = Duration::from_secs(180);

struct Slot {
    id: u64,
    tx: SyncSender<FromEngine>,
    pipe: Arc<Pipe>,
}

#[derive(Default)]
struct State {
    clients: Vec<Slot>,
    next_id: u64,
    serial: VecDeque<u8>,
    /// The client that has the console for itself.
    serial_owner: Option<u64>,
    machine: Option<(u32, Handles)>,
    epochs: u32,
    /// Asked to stop, maybe before there was a machine.
    stop: bool,
    exit: Option<Exit>,
    /// Clients that act for an AI agent.
    agents: u32,
    /// An agent turned the VM on, and since the last one left the user has not touched it.
    agent_owned: bool,
}

impl State {
    fn broadcast(&mut self, m: &FromEngine) {
        self.send_to(m, |_| true);
    }

    fn send_to(&mut self, m: &FromEngine, which: impl Fn(u64) -> bool) {
        self.clients.retain(|c| {
            if !which(c.id) {
                return true;
            }
            let ok = c.tx.try_send(m.clone()).is_ok();
            if !ok {
                c.pipe.shutdown();
            }
            ok
        });
    }
}

/// Everything clients see goes through this lock, so a new one gets the past and the future without gap or overlap.
struct Hub {
    hello: FromEngine,
    state: Mutex<State>,
    /// How many clients want to hear the VM.
    listeners: Arc<AtomicU32>,
    /// Console output that is not in `state` yet. Its lock is always taken before that one.
    pending: Mutex<Vec<u8>>,
    wrote: Condvar,
}

/// What clients without the console see in it.
fn serial_notice() -> FromEngine {
    FromEngine::Serial(format!("\r\n[{}]\r\n", tr("un análisis está usando el puerto serie")).into_bytes())
}

impl Hub {
    fn new(name: &str, dir: &Path) -> Self {
        let hello = FromEngine::Hello { version: VERSION, name: name.into(), dir: dir.to_string_lossy().into_owned() };
        Self { hello, state: Mutex::default(), listeners: Arc::default(), pending: Mutex::default(), wrote: Condvar::new() }
    }

    fn write(&self, bytes: &[u8]) {
        let mut pending = self.pending.lock().unwrap();
        let first = pending.is_empty();
        pending.extend(bytes);
        if pending.len() >= SERIAL_BATCH {
            self.flush(pending);
        } else if first {
            self.wrote.notify_one();
        }
    }

    fn flush(&self, mut pending: MutexGuard<Vec<u8>>) {
        if !pending.is_empty() {
            self.serial(&pending);
            pending.clear();
        }
    }

    /// Sends what is not enough for a batch, for as long as the process lives.
    fn flush_late(&self) {
        loop {
            drop(self.wrote.wait_while(self.pending.lock().unwrap(), |p| p.is_empty()).unwrap());
            thread::sleep(SERIAL_WAIT);
            self.flush(self.pending.lock().unwrap());
        }
    }

    fn serial(&self, bytes: &[u8]) {
        let mut s = self.state.lock().unwrap();
        if let Some(owner) = s.serial_owner {
            // Not for the log either: it is a conversation with the helper of the lab, not text.
            return s.send_to(&FromEngine::Serial(bytes.to_vec()), |id| id == owner);
        }
        s.serial.extend(bytes);
        let extra = s.serial.len().saturating_sub(SERIAL_LOG);
        s.serial.drain(..extra);
        s.broadcast(&FromEngine::Serial(bytes.to_vec()));
    }

    fn ready(&self, h: Handles) {
        let mut s = self.state.lock().unwrap();
        if s.stop {
            h.control.request_stop(StopReason::HostRequest);
        }
        s.epochs += 1;
        let epoch = s.epochs;
        s.broadcast(&FromEngine::Ready { epoch, display: h.display.is_some(), pointer: h.pointer.is_some() });
        s.machine = Some((epoch, h));
    }

    fn exited(&self, exit: Exit) {
        self.flush(self.pending.lock().unwrap());
        let mut s = self.state.lock().unwrap();
        s.machine = None;
        s.broadcast(&FromEngine::Exited(exit.clone()));
        s.exit = Some(exit);
    }

    fn attach(&self, pipe: &Arc<Pipe>) -> (u64, SyncSender<FromEngine>, Receiver<FromEngine>) {
        let (tx, rx) = sync_channel(QUEUE);
        let mut s = self.state.lock().unwrap();
        let mut past = vec![self.hello.clone()];
        if let Some((epoch, h)) = &s.machine {
            past.push(FromEngine::Ready { epoch: *epoch, display: h.display.is_some(), pointer: h.pointer.is_some() });
            past.push(FromEngine::Paused(h.control.is_paused()));
        }
        past.push(if s.serial_owner.is_some() { serial_notice() } else { FromEngine::Serial(s.serial.iter().copied().collect()) });
        past.extend(s.exit.clone().map(FromEngine::Exited));
        for m in past {
            let _ = tx.try_send(m);
        }
        s.next_id += 1;
        let id = s.next_id;
        s.clients.push(Slot { id, tx: tx.clone(), pipe: pipe.clone() });
        (id, tx, rx)
    }

    fn detach(&self, id: u64) {
        self.free_serial(id);
        self.state.lock().unwrap().clients.retain(|c| c.id != id);
    }

    fn take_serial(&self, client: u64) -> bool {
        // What was written before is for everybody.
        let pending = self.pending.lock().unwrap();
        self.flush(pending);
        let mut s = self.state.lock().unwrap();
        if s.serial_owner.is_none() {
            s.serial_owner = Some(client);
            s.send_to(&serial_notice(), |id| id != client);
        }
        s.serial_owner == Some(client)
    }

    fn free_serial(&self, client: u64) {
        // The rest of that conversation is not for the others.
        let pending = self.pending.lock().unwrap();
        self.flush(pending);
        let mut s = self.state.lock().unwrap();
        if s.serial_owner == Some(client) {
            s.serial_owner = None;
        }
    }

    fn may_type(&self, client: u64) -> bool {
        self.state.lock().unwrap().serial_owner.is_none_or(|owner| owner == client)
    }

    fn machine(&self) -> Option<(u32, Handles)> {
        self.state.lock().unwrap().machine.clone()
    }

    fn agent_came(&self, owner: bool) {
        let mut s = self.state.lock().unwrap();
        s.agents += 1;
        s.agent_owned |= owner;
    }

    /// Turns the VM off if it was on only for an agent and none comes back.
    fn agent_left(&self) {
        self.state.lock().unwrap().agents -= 1;
        let alone = |for_: Duration| {
            let since = Instant::now();
            while since.elapsed() < for_ {
                thread::sleep(for_.min(Duration::from_millis(200)));
                let s = self.state.lock().unwrap();
                if s.agents > 0 || !s.agent_owned || s.exit.is_some() {
                    return false;
                }
            }
            true
        };
        if !alone(AGENT_BACK) {
            return;
        }
        let Some((_, h)) = self.machine() else { return };
        // Paused by the user, who will want to find it there.
        if h.control.is_paused() {
            return;
        }
        let listens = h.power_button.press();
        log::info!("the agent is gone: turning the VM off (the guest listens to the power button: {listens})");
        if !listens || alone(SHUTDOWN) {
            self.handle(0, ToEngine::Stop, &sync_channel(1).0);
        }
    }

    /// The user's hands on the VM: it is theirs now, whoever turned it on.
    fn user_took_over(&self) {
        let mut s = self.state.lock().unwrap();
        if s.agents == 0 {
            s.agent_owned = false;
        }
    }

    /// `client` is the id of who sent `m`; no client has 0.
    fn handle(&self, client: u64, m: ToEngine, reply: &SyncSender<FromEngine>) {
        if m == ToEngine::Stop {
            self.state.lock().unwrap().stop = true;
        }
        match m {
            ToEngine::TakeSerial { id } => return drop(reply.try_send(FromEngine::Done { id, ok: self.take_serial(client) })),
            ToEngine::FreeSerial => return self.free_serial(client),
            _ => {}
        }
        let Some((_, h)) = self.machine() else {
            if let ToEngine::Pause { id } | ToEngine::PowerButton { id } = m {
                let _ = reply.try_send(FromEngine::Done { id, ok: false });
            }
            return;
        };
        match m {
            ToEngine::Key { code, extended, down } => h.ps2.key(code, extended, down),
            ToEngine::PointerAbs { x, y } => h.pointer.iter().for_each(|p| p.abs(x, y)),
            ToEngine::PointerButtons(b) => h.pointer.iter().for_each(|p| p.buttons(b)),
            ToEngine::PointerWheel(d) => h.pointer.iter().for_each(|p| p.wheel(d)),
            ToEngine::Serial(b) => {
                if self.may_type(client) {
                    h.input.push(&b);
                }
            }
            ToEngine::Pause { id } => {
                let was = h.control.is_paused();
                let ok = h.control.pause(PAUSE_TIMEOUT);
                if !ok && !was {
                    h.control.resume();
                }
                self.state.lock().unwrap().broadcast(&FromEngine::Paused(h.control.is_paused()));
                let _ = reply.try_send(FromEngine::Done { id, ok });
            }
            ToEngine::PowerButton { id } => {
                let ok = !h.control.is_paused() && h.power_button.press();
                let _ = reply.try_send(FromEngine::Done { id, ok });
            }
            ToEngine::Resume => {
                h.control.resume();
                self.state.lock().unwrap().broadcast(&FromEngine::Paused(false));
            }
            ToEngine::Stop => h.control.request_stop(StopReason::HostRequest),
            ToEngine::Reset => h.control.request_stop(StopReason::Reset),
            ToEngine::Hello { .. } | ToEngine::Agent { .. } | ToEngine::Listen(_) | ToEngine::ScreenDone { .. } | ToEngine::TakeSerial { .. } | ToEngine::FreeSerial => {}
        }
    }
}

struct SerialSink(Arc<Hub>);

impl Write for SerialSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Counts a client from its connection to its end, also if its thread panics.
struct Counted(Arc<AtomicU64>);

impl Drop for Counted {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Runs the VM in `dir` until it stops. Fails right away if it already has an engine.
pub fn run(dir: &Path) -> Result<()> {
    let dir = std::path::absolute(dir)?;
    // First of all: whoever started this process waits for the pipe, and hears about any later error over it.
    let listener = Listener::new(&crate::vm_pipe(&dir)).context("the VM is already running")?;
    let root = dir.parent().context("the VM directory has no parent")?;
    let run = |hub: &Arc<Hub>, name: &str| {
        let vm = library::Library::new(root).load(name)?;
        machine::run(&vm, &hub.listeners, || Box::new(SerialSink(hub.clone())), |h| hub.ready(h))
    };
    serve_while(&dir, vec![listener], run)
}

/// Runs a VM of the lab until it stops. `listeners` and `handed` come from the launcher, and an error of it instead of `handed` goes
/// to the clients.
pub fn run_lab(vm: &library::Vm, listeners: Vec<Listener>, handed: Result<Handed>) -> Result<()> {
    serve_while(&vm.dir, listeners, |hub, _| machine::run_lab(vm, handed?, || Box::new(SerialSink(hub.clone())), |h| hub.ready(h)))
}

/// Serves the clients that come through `listeners` for as long as `run`, which gets the name of the VM too, runs it.
fn serve_while(dir: &Path, listeners: Vec<Listener>, run: impl FnOnce(&Arc<Hub>, &str) -> Result<StopReason>) -> Result<()> {
    let name = dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let hub = Arc::new(Hub::new(&name, dir));
    thread::Builder::new().name("serial".into()).spawn({
        let hub = hub.clone();
        move || hub.flush_late()
    })?;
    let (now, ever) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicBool::new(false)));
    for mut listener in listeners {
        let (hub, now, ever) = (hub.clone(), now.clone(), ever.clone());
        thread::Builder::new().name("clients".into()).spawn(move || {
            loop {
                match listener.accept() {
                    Ok(pipe) => {
                        now.fetch_add(1, Ordering::SeqCst);
                        ever.store(true, Ordering::SeqCst);
                        let (hub, counted) = (hub.clone(), Counted(now.clone()));
                        thread::spawn(move || {
                            serve(&hub, Arc::new(pipe));
                            drop(counted);
                        });
                    }
                    Err(e) => {
                        log::warn!("a client could not connect: {e}");
                        thread::sleep(Duration::from_millis(100));
                    }
                }
            }
        })?;
    }
    let result = run(&hub, &name);
    log::info!("the VM ended: {result:?}");
    hub.exited(result.map_err(|e| format!("{e:#}")).into());
    // Clients leave when they hear it. One that never came (a very fast failure) gets some time to do so.
    let since = Instant::now();
    while since.elapsed() < Duration::from_secs(if ever.load(Ordering::SeqCst) { 3 } else { 10 })
        && (now.load(Ordering::SeqCst) > 0 || !ever.load(Ordering::SeqCst))
    {
        thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

/// Talks to one client until it leaves.
fn serve(hub: &Arc<Hub>, pipe: Arc<Pipe>) {
    let (id, tx, rx) = hub.attach(&pipe);
    let writer = thread::spawn({
        let pipe = pipe.clone();
        move || {
            for m in rx {
                if pipe.send(&m).is_err() {
                    pipe.shutdown();
                    break;
                }
            }
        }
    });
    let hello = pipe.receive::<ToEngine>(Some(Duration::from_secs(5)));
    if matches!(hello, Ok(ToEngine::Hello { version: VERSION })) {
        let gone = Arc::new(AtomicBool::new(false));
        let holds = Arc::new(Mutex::new(HashMap::new()));
        let screen = thread::spawn({
            let (hub, tx, gone, holds) = (hub.clone(), tx.clone(), gone.clone(), holds.clone());
            move || watch_screen(&hub, &tx, &gone, &holds)
        });
        let (mut agent, mut listens) = (false, false);
        while let Ok(m) = pipe.receive::<ToEngine>(None) {
            match m {
                ToEngine::Agent { owner } => {
                    if !std::mem::replace(&mut agent, true) {
                        hub.agent_came(owner);
                    }
                }
                ToEngine::Listen(on) => match (std::mem::replace(&mut listens, on), on) {
                    (false, true) => drop(hub.listeners.fetch_add(1, Ordering::Relaxed)),
                    (true, false) => drop(hub.listeners.fetch_sub(1, Ordering::Relaxed)),
                    _ => {}
                },
                ToEngine::ScreenDone { hold } => drop(holds.lock().unwrap().remove(&hold)),
                m => {
                    if !agent && matches!(m, ToEngine::Key { .. } | ToEngine::PointerButtons(_) | ToEngine::Serial(_)) {
                        hub.user_took_over();
                    }
                    hub.handle(id, m, &tx)
                }
            }
        }
        if listens {
            hub.listeners.fetch_sub(1, Ordering::Relaxed);
        }
        gone.store(true, Ordering::SeqCst);
        let _ = screen.join();
        if agent {
            let hub = hub.clone();
            thread::spawn(move || hub.agent_left());
        }
    }
    hub.detach(id);
    drop(tx);
    pipe.shutdown();
    let _ = writer.join();
}

/// Tells a client about every change of the screen until it leaves.
fn watch_screen(hub: &Hub, tx: &SyncSender<FromEngine>, gone: &AtomicBool, holds: &Mutex<HashMap<u64, Arc<FbMemory>>>) {
    let mut seen_epoch = 0;
    let mut last = None;
    let mut cursor: Option<(u64, i32, i32)> = None;
    let mut accelerator = None;
    let mut next_hold = 0;
    while !gone.load(Ordering::SeqCst) {
        thread::sleep(POLL);
        let Some((epoch, display)) = hub.machine().and_then(|(e, h)| Some((e, h.display?))) else { continue };
        if epoch != seen_epoch {
            (seen_epoch, last, cursor, accelerator) = (epoch, None, None, None);
        }
        // Read before the picture: if a newer one comes in between, the next round sends it again.
        let now = (display.generation(), display.frame());
        if last != Some(now) && holds.lock().unwrap().len() < MAX_HOLDS {
            let picture = display.scanout().map(|s| {
                next_hold += 1;
                holds.lock().unwrap().insert(next_hold, s.memory().clone());
                let map = s.memory().mapping();
                Picture {
                    hold: next_hold,
                    section: crate::sandbox::public_name(map.name()),
                    size: map.size() as u64,
                    offset: s.offset() as u64,
                    width: s.mode.width,
                    height: s.mode.height,
                    stride: s.mode.stride,
                }
            });
            let hold = picture.as_ref().map(|p| p.hold);
            if tx.try_send(FromEngine::Screen { epoch, generation: now.0, frame: now.1, picture }).is_ok() {
                last = Some(now);
            } else if let Some(h) = hold {
                holds.lock().unwrap().remove(&h);
            }
        }
        let c = display.cursor();
        let at = c.as_ref().map(|c| (c.generation, c.x, c.y));
        if at != cursor {
            let message = match (&c, cursor) {
                (Some(c), Some((generation, ..))) if generation == c.generation => FromEngine::CursorMoved { epoch, x: c.x, y: c.y },
                _ => FromEngine::Cursor {
                    epoch,
                    cursor: c.map(|c| Cursor {
                        generation: c.generation,
                        width: c.width,
                        height: c.height,
                        hot_x: c.hot_x,
                        hot_y: c.hot_y,
                        x: c.x,
                        y: c.y,
                        pixels: c.pixels.to_vec(),
                    }),
                },
            };
            if tx.try_send(message).is_ok() {
                cursor = at;
            }
        }
        let name = display.accelerator();
        if name != accelerator && tx.try_send(FromEngine::Accelerator { epoch, name: name.clone() }).is_ok() {
            accelerator = name;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_hub(name: &str) -> (Arc<Hub>, crate::pipe::Pipe, thread::JoinHandle<()>) {
        let pipe = format!("sharpnessvm-test-{name}-{}", std::process::id());
        let mut l = Listener::new(&pipe).unwrap();
        let hub = Arc::new(Hub::new("prueba", Path::new("C:\\x")));
        hub.serial(b"antes ");
        let client = Pipe::connect(&pipe).unwrap();
        let server = l.accept().unwrap();
        let t = thread::spawn({
            let hub = hub.clone();
            move || serve(&hub, Arc::new(server))
        });
        (hub, client, t)
    }

    #[test]
    fn a_late_client_gets_the_past_and_the_end() {
        let (hub, c, t) = test_hub("late");
        c.send(&ToEngine::Hello { version: VERSION }).unwrap();
        assert!(matches!(c.receive(None).unwrap(), FromEngine::Hello { name, .. } if name == "prueba"));
        assert_eq!(c.receive::<FromEngine>(None).unwrap(), FromEngine::Serial(b"antes ".to_vec()));
        hub.serial(b"despues");
        assert_eq!(c.receive::<FromEngine>(None).unwrap(), FromEngine::Serial(b"despues".to_vec()));
        c.send(&ToEngine::Pause { id: 7 }).unwrap();
        assert_eq!(c.receive::<FromEngine>(None).unwrap(), FromEngine::Done { id: 7, ok: false }, "there is no machine to pause");
        hub.exited(Exit::PowerOff);
        assert_eq!(c.receive::<FromEngine>(None).unwrap(), FromEngine::Exited(Exit::PowerOff));
        drop(c);
        t.join().unwrap();
        assert!(hub.state.lock().unwrap().clients.is_empty());
    }

    #[test]
    fn who_listens_is_counted_once_and_until_it_leaves() {
        let (hub, c, t) = test_hub("listen");
        c.send(&ToEngine::Hello { version: VERSION }).unwrap();
        let mut id = 0;
        // The answer to a question tells that what was sent before has been handled.
        let mut after = |m: ToEngine| {
            id += 1;
            c.send(&m).unwrap();
            c.send(&ToEngine::Pause { id }).unwrap();
            while !matches!(c.receive::<FromEngine>(None).unwrap(), FromEngine::Done { .. }) {}
            hub.listeners.load(Ordering::Relaxed)
        };
        assert_eq!([true, true, false, false, true].map(|on| after(ToEngine::Listen(on))), [1, 1, 0, 0, 1]);
        drop(c);
        t.join().unwrap();
        assert_eq!(hub.listeners.load(Ordering::Relaxed), 0);
    }

    /// The next console output a client gets, as text.
    fn console(c: &crate::pipe::Pipe) -> String {
        loop {
            if let FromEngine::Serial(b) = c.receive(Some(Duration::from_secs(5))).unwrap() {
                return String::from_utf8(b).unwrap();
            }
        }
    }

    #[test]
    fn bytes_of_the_console_travel_together_and_in_order() {
        let (hub, c, t) = test_hub("batch");
        c.send(&ToEngine::Hello { version: VERSION }).unwrap();
        assert_eq!(console(&c), "antes ");
        // Nobody flushes yet: only a full batch goes.
        let sent: String = (0..SERIAL_BATCH + 10).map(|i| (b'a' + (i % 26) as u8) as char).collect();
        let mut sink = SerialSink(hub.clone());
        sent.bytes().for_each(|b| sink.write_all(&[b]).unwrap());
        assert_eq!(console(&c), sent[..SERIAL_BATCH]);
        thread::spawn({
            let hub = hub.clone();
            move || hub.flush_late()
        });
        assert_eq!(console(&c), sent[SERIAL_BATCH..]);
        // A few bytes do not wait for more.
        sink.write_all(b"login:").unwrap();
        assert_eq!(console(&c), "login:");
        // The end comes after everything that was written.
        sink.write_all(b"bye").unwrap();
        hub.exited(Exit::PowerOff);
        assert_eq!(console(&c), "bye");
        drop(c);
        t.join().unwrap();
    }

    #[test]
    fn an_analysis_has_the_console_for_itself() {
        let (hub, user, t) = test_hub("owner");
        user.send(&ToEngine::Hello { version: VERSION }).unwrap();
        assert_eq!(console(&user), "antes ");
        let hello = hub.state.lock().unwrap().clients[0].id;
        let (tx, rx) = sync_channel(QUEUE);
        let lab = hello + 1;
        let notice = |m: FromEngine| matches!(m, FromEngine::Serial(b) if std::str::from_utf8(&b).unwrap().contains("análisis"));

        assert!(hub.may_type(hello));
        hub.handle(lab, ToEngine::TakeSerial { id: 1 }, &tx);
        assert_eq!(rx.recv().unwrap(), FromEngine::Done { id: 1, ok: true });
        assert!(hub.may_type(lab) && !hub.may_type(hello));
        assert!(notice(user.receive(None).unwrap()));
        user.send(&ToEngine::TakeSerial { id: 2 }).unwrap();
        assert_eq!(user.receive::<FromEngine>(None).unwrap(), FromEngine::Done { id: 2, ok: false });
        // Giving back what one does not have changes nothing.
        user.send(&ToEngine::FreeSerial).unwrap();
        user.send(&ToEngine::Pause { id: 3 }).unwrap();
        assert_eq!(user.receive::<FromEngine>(None).unwrap(), FromEngine::Done { id: 3, ok: false });
        assert!(!hub.may_type(hello));

        // Its conversation reaches neither the others, nor the log, nor who comes later.
        hub.write(b"secret");
        let pipe = format!("sharpnessvm-test-owner2-{}", std::process::id());
        let mut l = Listener::new(&pipe).unwrap();
        let _late = Pipe::connect(&pipe).unwrap();
        let (_, _, past) = hub.attach(&Arc::new(l.accept().unwrap()));
        assert!(notice(past.try_iter().last().unwrap()));
        hub.detach(lab);
        assert!(hub.may_type(hello));
        hub.serial(b"after");
        assert_eq!(console(&user), "after");
        assert_eq!(hub.state.lock().unwrap().serial, b"antes after");
        drop(user);
        t.join().unwrap();
    }

    #[test]
    fn another_version_is_turned_away() {
        let (_hub, c, t) = test_hub("version");
        c.send(&ToEngine::Hello { version: VERSION + 1 }).unwrap();
        t.join().unwrap();
        while c.receive::<FromEngine>(Some(Duration::from_secs(1))).is_ok() {}
    }

    #[test]
    fn a_client_that_does_not_read_is_dropped_and_the_log_stays_small() {
        let (hub, _c, t) = test_hub("stuck");
        while hub.state.lock().unwrap().clients.is_empty() {
            thread::yield_now();
        }
        for _ in 0..QUEUE * 2 {
            hub.serial(&[b'x'; 1000]);
        }
        assert!(hub.state.lock().unwrap().clients.is_empty());
        assert_eq!(hub.state.lock().unwrap().serial.len(), SERIAL_LOG);
        t.join().unwrap();
    }
}
