//! The other side: starts engines, connects to them and offers the VM as if it ran in this process.

use i18n::{app::tr, trf};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use devices::StopReason;
use devices::display::{self, Display, DisplayMode, FbMemory, Mapping, PixelFormat, Scanout};

use crate::launch;
use crate::pipe::{self, Pipe};
use crate::proto::{FromEngine, Picture, ToEngine, VERSION};

const HELLO_TIMEOUT: Duration = Duration::from_secs(2);
/// A little more than the engine's own limit.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(12);

pub enum Event {
    /// A machine is built and about to run (again after every guest reset), or was already running.
    Ready {
        control: Control,
        input: SerialInput,
        /// The guest screen (None if the machine was built without a display).
        display: Option<Arc<dyn Display>>,
        /// Keyboard of the guest.
        ps2: Keyboard,
        /// Absolute pointer of the guest (present with the display).
        pointer: Option<Pointer>,
    },
    Paused(bool),
    /// The machine stopped (or never started).
    Exited(Result<StopReason, String>),
}

/// The connection to a VM. Dropping it closes the connection, the VM goes on.
pub struct Session {
    pub events: Receiver<Event>,
    /// COM1 output from the guest, beginning with the last part of what it wrote before.
    pub serial_rx: Option<Receiver<Vec<u8>>>,
    link: Arc<Link>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.link.close();
    }
}

/// The pipe of a session, once there is one.
#[derive(Default)]
struct Link {
    pipe: Mutex<Option<Arc<Pipe>>>,
    closed: AtomicBool,
}

impl Link {
    fn set(&self, pipe: Arc<Pipe>) {
        *self.pipe.lock().unwrap() = Some(pipe);
        if self.closed.load(Ordering::SeqCst) {
            self.close();
        }
    }

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        if let Some(p) = self.pipe.lock().unwrap().as_ref() {
            p.shutdown();
        }
    }
}

struct Connection {
    tx: Sender<ToEngine>,
    paused: AtomicBool,
    /// Questions the engine has not answered yet.
    asked: Mutex<HashMap<u32, Sender<bool>>>,
    next_id: AtomicU32,
}

impl Connection {
    /// Never blocks. After the engine is gone it does nothing.
    fn send(&self, m: ToEngine) {
        let _ = self.tx.send(m);
    }

    /// Sends what `question` makes of an id and waits for the answer; no answer is a no.
    fn ask(&self, question: impl Fn(u32) -> ToEngine) -> bool {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = channel();
        self.asked.lock().unwrap().insert(id, tx);
        self.send(question(id));
        let ok = rx.recv_timeout(ANSWER_TIMEOUT).unwrap_or(false);
        self.asked.lock().unwrap().remove(&id);
        ok
    }
}

#[derive(Clone)]
pub struct Control(Arc<Connection>);

impl Control {
    /// Parks the vCPUs. False if that did not work, and then the VM keeps running.
    pub fn pause(&self) -> bool {
        self.0.ask(|id| ToEngine::Pause { id })
    }

    /// Presses the power button, which asks the guest to shut down. False if it does not listen to it.
    pub fn power_button(&self) -> bool {
        self.0.ask(|id| ToEngine::PowerButton { id })
    }

    /// Says that an AI agent is behind this client, see [`ToEngine::Agent`].
    pub fn announce_agent(&self, owner: bool) {
        self.0.send(ToEngine::Agent { owner });
    }

    /// Keeps the console for this client, see [`ToEngine::TakeSerial`]. False if another one has it.
    pub fn take_serial(&self) -> bool {
        self.0.ask(|id| ToEngine::TakeSerial { id })
    }

    pub fn free_serial(&self) {
        self.0.send(ToEngine::FreeSerial);
    }

    /// Whether the user has this VM in front, and so wants to hear it.
    pub fn listen(&self, on: bool) {
        self.0.send(ToEngine::Listen(on));
    }

    pub fn resume(&self) {
        self.0.send(ToEngine::Resume);
    }

    pub fn is_paused(&self) -> bool {
        self.0.paused.load(Ordering::SeqCst)
    }

    /// Cuts the power.
    pub fn stop(&self) {
        self.0.send(ToEngine::Stop);
    }

    /// Presses the reset button.
    pub fn reset(&self) {
        self.0.send(ToEngine::Reset);
    }
}

/// Types into the guest's serial port.
#[derive(Clone)]
pub struct SerialInput(Arc<Connection>);

impl SerialInput {
    pub fn push(&self, bytes: &[u8]) {
        self.0.send(ToEngine::Serial(bytes.to_vec()));
    }
}

/// See [`devices::i8042::Ps2Input`].
#[derive(Clone)]
pub struct Keyboard(Arc<Connection>);

impl Keyboard {
    pub fn key(&self, code: u8, extended: bool, down: bool) {
        self.0.send(ToEngine::Key { code, extended, down });
    }
}

/// See [`devices::virtio::input::PointerInput`].
#[derive(Clone)]
pub struct Pointer(Arc<Connection>);

impl Pointer {
    pub fn abs(&self, x: u32, y: u32) {
        self.0.send(ToEngine::PointerAbs { x, y });
    }
    pub fn buttons(&self, mask: u8) {
        self.0.send(ToEngine::PointerButtons(mask));
    }
    pub fn wheel(&self, delta: i32) {
        self.0.send(ToEngine::PointerWheel(delta));
    }
}

/// The screen of a machine in another process.
#[derive(Default)]
struct RemoteDisplay(Mutex<Shown>);

#[derive(Default)]
struct Shown {
    generation: u64,
    frame: Option<u64>,
    scanout: Option<Scanout>,
    cursor: Option<display::Cursor>,
    accelerator: Option<String>,
}

impl Display for RemoteDisplay {
    fn generation(&self) -> u64 {
        self.0.lock().unwrap().generation
    }
    fn scanout(&self) -> Option<Scanout> {
        self.0.lock().unwrap().scanout.clone()
    }
    fn frame(&self) -> Option<u64> {
        self.0.lock().unwrap().frame
    }
    fn cursor(&self) -> Option<display::Cursor> {
        self.0.lock().unwrap().cursor.clone()
    }
    fn accelerator(&self) -> Option<String> {
        self.0.lock().unwrap().accelerator.clone()
    }
}

/// Sections of the engine that are mapped here. It uses a handful in turns, so they stay mapped.
#[derive(Default)]
struct Sections(Vec<Arc<Mapping>>);

impl Sections {
    const KEEP: usize = 6;

    fn get(&mut self, p: &Picture) -> Option<Arc<Mapping>> {
        // The engine may be in the hands of its guest: nothing outside the section is looked at.
        let end = u64::from(p.height).checked_mul(p.stride.into()).and_then(|n| n.checked_add(p.offset));
        if u64::from(p.stride) < u64::from(p.width) * 4 || end.is_none_or(|end| end > p.size) {
            log::warn!("the engine sent a picture that does not fit in its memory");
            return None;
        }
        let map = match self.0.iter().position(|m| m.name() == p.section && m.size() as u64 == p.size) {
            Some(i) => self.0.remove(i),
            None if !is_screen(&p.section) => {
                log::warn!("the engine offers memory that is not a screen: {:?}", p.section);
                return None;
            }
            None => match Mapping::open(&p.section, p.size as usize) {
                Ok(m) => Arc::new(m),
                Err(e) => {
                    log::warn!("the screen of the VM cannot be read: {e}");
                    return None;
                }
            },
        };
        self.0.insert(0, map.clone());
        self.0.truncate(Self::KEEP);
        Some(map)
    }
}

/// Whether `section` can be the name of a screen, and not of something else that this program may open.
fn is_screen(section: &str) -> bool {
    if cfg!(not(windows)) {
        return true; // `Mapping::open` looks at it
    }
    let name = section.strip_prefix(r"Local\").or_else(|| section.strip_prefix(r"AppContainerNamedObjects\S-1-15-2-")?.split_once('\\').map(|(_, name)| name));
    name.is_some_and(|n| n.starts_with("SharpnessVM-") && !n.contains('\\'))
}

/// Who answers at the other end.
#[derive(Debug, Clone)]
pub struct Info {
    pub name: String,
    pub dir: PathBuf,
}

/// Connects to an engine and checks that it speaks the same language.
fn connect(pipe: &str) -> Result<(Arc<Pipe>, Info)> {
    let p = Pipe::connect(pipe)?;
    p.send(&ToEngine::Hello { version: VERSION })?;
    match p.receive(Some(HELLO_TIMEOUT)).context(tr("la máquina no contesta"))? {
        FromEngine::Hello { version: VERSION, name, dir } => Ok((Arc::new(p), Info { name, dir: dir.into() })),
        _ => bail!(tr("la máquina corre con otra versión de SharpnessVM: apagala desde adentro y volvé a encenderla")),
    }
}

/// Whether `dir` is where the VM behind `pipe` lives. Its engine says so, and it may be in the hands of its guest: with a folder of
/// `\\server`, only looking for it would send the credentials of the user there.
fn is_folder_of(dir: &Path, pipe: &str) -> bool {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        let on_a_drive = matches!(dir.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)));
        if !on_a_drive || !dir.is_absolute() {
            return false;
        }
    }
    crate::vm_pipe(dir) == pipe
}

/// The VMs that are on, whatever program started them. `known` ones (by pipe name) are not asked again.
pub fn running(known: &mut HashMap<String, Info>) {
    let names = pipe::names();
    known.retain(|n, _| names.contains(n));
    for n in names.into_iter().filter(|n| n.starts_with(crate::VM_PREFIX)) {
        if !known.contains_key(&n)
            && let Ok((_, info)) = connect(&n)
            && is_folder_of(&info.dir, &n)
        {
            known.insert(n, info);
        }
    }
}

/// Cuts the power of the VM in `dir`.
pub fn stop(dir: &Path) -> Result<()> {
    let (pipe, _) = connect(&crate::vm_pipe(dir))?;
    pipe.send(&ToEngine::Stop)?;
    // Leaving right away could lose the message.
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until && !matches!(pipe.receive::<FromEngine>(Some(Duration::from_secs(5)))?, FromEngine::Exited(_)) {}
    Ok(())
}

/// Starts the VM in `dir`, or connects to it if it is on already.
pub fn start(dir: &Path) -> Session {
    open(dir, true)
}

/// Connects to the VM in `dir`, which is on.
pub fn attach(dir: &Path) -> Session {
    open(dir, false)
}

fn open(dir: &Path, may_start: bool) -> Session {
    let (events, ev_rx) = channel();
    let (serial, ser_rx) = channel();
    let link = Arc::new(Link::default());
    let session = Session { events: ev_rx, serial_rx: Some(ser_rx), link: link.clone() };
    let dir = dir.to_path_buf();
    thread::Builder::new()
        .name("vm-client".into())
        .spawn(move || {
            let end = reach(&dir, may_start).map_err(|e| format!("{e:#}")).and_then(|pipe| {
                link.set(pipe.clone());
                follow(&pipe, &events, &serial)
            });
            let _ = events.send(Event::Exited(end));
        })
        .expect("spawn the VM client thread");
    session
}

/// The pipe of the VM in `dir`, starting its engine if needed.
fn reach(dir: &Path, may_start: bool) -> Result<Arc<Pipe>> {
    let name = crate::vm_pipe(dir);
    if !may_start {
        return Ok(connect(&name)?.0);
    }
    // An engine whose VM just ended is still there for a moment. One whose VM runs is what we want.
    let until = Instant::now() + Duration::from_secs(5);
    while pipe::names().contains(&name) {
        match just_ended(&name).and_then(|ended| if ended { Ok(None) } else { connect(&name).map(Some) }) {
            Ok(Some((pipe, _))) => return Ok(pipe),
            Err(e) if pipe::names().contains(&name) => return Err(e),
            _ => {} // on its way out, or gone since the last look
        }
        if Instant::now() > until {
            bail!(tr("la máquina anterior no termina de cerrarse"));
        }
        thread::sleep(Duration::from_millis(20));
    }
    let starter = launch::detached(&launch::sibling(launch::ENGINE)?, &["start", &dir.to_string_lossy()]).context(tr("no se pudo iniciar el motor"))?;
    let log = dir.join(crate::server::LOG_FILE);
    match starter.wait(Duration::from_secs(25)) {
        Some(0) => {}
        Some(launch::NOT_STARTED) => bail!("{}", trf!("el motor no se pudo iniciar con los permisos que le tocan, así que la máquina no se enciende (ver {})", log.display())),
        _ => bail!("{}", trf!("el motor se cerró al empezar (ver {})", log.display())),
    }
    Ok(connect(&name)?.0)
}

/// True if the engine only waits for its clients to leave.
fn just_ended(name: &str) -> Result<bool> {
    let (pipe, _) = connect(name)?;
    loop {
        match pipe.receive(Some(Duration::from_millis(200))) {
            // Sent last to a new client, right after the console log.
            Ok(FromEngine::Exited(_)) => return Ok(true),
            Ok(FromEngine::Ready { .. }) | Err(_) => return Ok(false),
            Ok(_) => {}
        }
    }
}

/// Turns the engine's messages into events until the VM ends.
fn follow(pipe: &Arc<Pipe>, events: &Sender<Event>, serial: &Sender<Vec<u8>>) -> Result<StopReason, String> {
    let (tx, rx) = channel::<ToEngine>();
    thread::spawn({
        let pipe = pipe.clone();
        move || {
            for m in rx {
                if pipe.send(&m).is_err() {
                    break;
                }
            }
        }
    });
    let conn = Arc::new(Connection { tx, paused: AtomicBool::new(false), asked: Mutex::default(), next_id: AtomicU32::new(0) });
    let mut current: Option<(u32, Arc<RemoteDisplay>)> = None;
    let mut sections = Sections::default();
    loop {
        let message = pipe.receive::<FromEngine>(None).map_err(|e| trf!("el motor de la máquina se cerró de golpe ({})", e));
        let of = |epoch| current.as_ref().filter(|(e, _)| *e == epoch).map(|(_, d)| d.0.lock().unwrap());
        match message? {
            FromEngine::Ready { epoch, display, pointer } => {
                let screen = Arc::new(RemoteDisplay::default());
                current = Some((epoch, screen.clone()));
                conn.paused.store(false, Ordering::SeqCst);
                let _ = events.send(Event::Ready {
                    control: Control(conn.clone()),
                    input: SerialInput(conn.clone()),
                    display: display.then_some(screen as Arc<dyn Display>),
                    ps2: Keyboard(conn.clone()),
                    pointer: pointer.then(|| Pointer(conn.clone())),
                });
            }
            FromEngine::Paused(p) => {
                conn.paused.store(p, Ordering::SeqCst);
                let _ = events.send(Event::Paused(p));
            }
            FromEngine::Done { id, ok } => {
                if let Some(tx) = conn.asked.lock().unwrap().remove(&id) {
                    let _ = tx.send(ok);
                }
            }
            FromEngine::Serial(b) => {
                let _ = serial.send(b);
            }
            FromEngine::Screen { epoch, generation, frame, picture } => {
                let scanout = picture.and_then(|p| {
                    let (tx, hold) = (conn.tx.clone(), p.hold);
                    let done = move || drop(tx.send(ToEngine::ScreenDone { hold }));
                    let Some(map) = sections.get(&p) else {
                        done();
                        return None;
                    };
                    let mode = DisplayMode { width: p.width, height: p.height, stride: p.stride, format: PixelFormat::Bgrx8888 };
                    Some(Scanout::new(mode, generation, Arc::new(FbMemory::view(map, done)), p.offset as usize))
                });
                if let Some(mut s) = of(epoch) {
                    (s.generation, s.frame, s.scanout) = (generation, frame, scanout);
                }
            }
            FromEngine::Cursor { epoch, cursor } => {
                if let Some(mut s) = of(epoch) {
                    // Empty is a hidden pointer.
                    let fits = |c: &crate::proto::Cursor| c.pixels.is_empty() || c.width.max(c.height) <= 1024 && c.pixels.len() == (c.width * c.height * 4) as usize;
                    s.cursor = cursor.filter(fits).map(|c| display::Cursor {
                        generation: c.generation,
                        width: c.width,
                        height: c.height,
                        hot_x: c.hot_x,
                        hot_y: c.hot_y,
                        x: c.x,
                        y: c.y,
                        pixels: Arc::new(c.pixels),
                    });
                }
            }
            FromEngine::CursorMoved { epoch, x, y } => {
                if let Some(mut s) = of(epoch)
                    && let Some(c) = &mut s.cursor
                {
                    (c.x, c.y) = (x, y);
                }
            }
            FromEngine::Accelerator { epoch, name } => {
                if let Some(mut s) = of(epoch) {
                    s.accelerator = name;
                }
            }
            FromEngine::Exited(e) => {
                pipe.shutdown();
                return e.into();
            }
            FromEngine::Hello { .. } => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hostile_engine_does_not_choose_a_folder() {
        let dir = std::env::temp_dir();
        assert!(is_folder_of(&dir, &crate::vm_pipe(&dir)));
        assert!(!is_folder_of(&dir, &crate::vm_pipe(&dir.join("other"))));
        if cfg!(windows) {
            for bad in [r"\\server\share\vm", r"\\?\UNC\server\share\vm", r"\\.\pipe\x", "//server/share/vm", "vm", "C:vm", ""] {
                // Without asking for the name of its pipe, which would look for it.
                assert!(!is_folder_of(Path::new(bad), "x"), "{bad}");
            }
        }
    }

    #[test]
    fn a_picture_of_a_hostile_engine_is_not_looked_at() {
        let picture = |section: &str, offset, width, height, stride| Picture { hold: 1, section: section.into(), size: 4096, offset, width, height, stride };
        let memory = devices::display::FbMemory::new(4096);
        let name = memory.mapping().name();
        let mut s = Sections::default();
        assert!(s.get(&picture(name, 0, 32, 32, 128)).is_some());
        for (offset, width, height, stride) in [(1, 32, 32, 128), (u64::MAX - 100, 32, 1, 128), (0, 32, 32, 64), (0, u32::MAX, 1, 12), (0, 1, u32::MAX, u32::MAX)] {
            assert!(s.get(&picture(name, offset, width, height, stride)).is_none(), "{offset} {width}x{height} {stride}");
        }
        if cfg!(windows) {
            assert!(is_screen(r"AppContainerNamedObjects\S-1-15-2-1-2\SharpnessVM-1"));
            for other in [r"Local\Other", r"Global\SharpnessVM-1", r"AppContainerNamedObjects\S-1-15-2-1\Other", r"Local\SharpnessVM-\x", "SharpnessVM-1"] {
                assert!(!is_screen(other), "{other}");
            }
        }
    }
}
