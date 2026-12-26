//! The VMs an agent may use, and its connections to the ones that are on.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use devices::StopReason;
use devices::display::Display;
use engine::agent::{self, Claim};
use engine::client::{self, Control, Event, Keyboard, Pointer, Session};
use library::{AgentAccess, AgentConfig, Library, NewVm, Vm};

use crate::lab::{self, Lab, Open, Order, Run};
use crate::picture::Shot;

/// Memory that stays free for this PC when a VM starts.
const SPARE_MEMORY_MIB: u64 = 512;
/// The same for its disk, when one is copied.
const SPARE_DISK: u64 = 5 << 30;
const START_TIMEOUT: Duration = Duration::from_secs(40);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(90);
/// A screen that stands still for this long during a shutdown is waiting for an answer: what the guest shows while it
/// works moves, and at the end it is blank.
const ASKING: Duration = Duration::from_secs(10);

/// What a VM of an agent may reach.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Network {
    Internet,
    Isolated,
}

struct Live {
    session: Session,
    control: Control,
    display: Option<Arc<dyn Display>>,
    keyboard: Keyboard,
    pointer: Option<Pointer>,
}

/// The screen and the hands of a VM that is on.
pub struct Desk {
    display: Arc<dyn Display>,
    pub keyboard: Keyboard,
    pub pointer: Pointer,
}

impl Desk {
    pub fn shot(&self) -> Option<Shot> {
        Shot::take(&*self.display)
    }

    /// The same, giving a machine this session has just connected to a moment to hand over its first picture.
    pub fn first_shot(&self) -> Option<Shot> {
        let limit = Instant::now() + Duration::from_secs(2);
        loop {
            let shot = self.shot();
            if shot.is_some() || Instant::now() >= limit {
                return shot;
            }
            sleep(Duration::from_millis(20));
        }
    }

    pub fn encode(&self, shot: &Shot) -> Result<String> {
        shot.encode(self.display.cursor().as_ref())
    }

    /// Types `text` in parts, and goes on when the last one shows on the screen. Where it does not, as in a password, it
    /// waits a fixed time.
    pub fn type_text(&self, text: &str) {
        /// More than a blinking cursor.
        const TEXT: usize = 60;
        let mut before = self.shot();
        engine::keys::type_text(&self.keyboard, text, || {
            let start = Instant::now();
            loop {
                sleep(Duration::from_millis(40));
                let now = self.shot();
                let shows = matches!((&before, &now), (Some(a), Some(b)) if a.changed(b) > TEXT);
                if shows || start.elapsed() > Duration::from_secs(2) {
                    // The rest of the part is right behind.
                    sleep(Duration::from_millis(60));
                    before = self.shot();
                    return;
                }
            }
        });
    }

    /// Waits until the screen has not changed for `still`, but no longer than `max`. False if it still moves.
    pub fn settle(&self, still: Duration, max: Duration, cancelled: &AtomicBool) -> bool {
        let start = Instant::now();
        let (mut last, mut since) = (self.shot(), Instant::now());
        while start.elapsed() < max && !cancelled.load(Ordering::SeqCst) {
            sleep(Duration::from_millis(100));
            let now = self.shot();
            let same = match (&last, &now) {
                (Some(a), Some(b)) => a.is_like(b),
                (a, b) => a.is_none() && b.is_none(),
            };
            if !same {
                (last, since) = (now, Instant::now());
            } else if since.elapsed() >= still {
                return true;
            }
        }
        false
    }
}

pub struct Vms {
    lib: Library,
    claims: HashMap<String, Claim>,
    live: HashMap<String, Live>,
    pub lab: Lab,
    open: Open,
}

fn how_it_ended(r: Result<StopReason, String>) -> String {
    match r {
        Ok(StopReason::Error(e)) => format!("the VM crashed: {e}"),
        Ok(StopReason::HostRequest) => "its power was cut".into(),
        Ok(_) => "the guest shut down".into(),
        Err(e) => e,
    }
}

fn check_memory(vm: &Vm) -> Result<()> {
    let (need, free) = (vm.config.memory_mib + SPARE_MEMORY_MIB, engine::host::memory_mib().1);
    ensure!(need <= free, "not enough free memory on this PC: \"{}\" has {} MiB and only {free} MiB are free. Stop another VM, or ask the user to close something", vm.config.name, vm.config.memory_mib);
    Ok(())
}

/// The connection to the helper of a VM. The serial port is of others again when this is dropped.
pub struct Helper {
    pub client: lab_core::Client<Box<dyn lab::Stream>>,
    _guest: Box<dyn lab::Guest>,
}

impl Vms {
    pub fn new(lib: Library) -> Self {
        let lab = Lab::new(lib.root());
        let this = Self { lib, claims: HashMap::new(), live: HashMap::new(), lab, open: Arc::new(lab::open) };
        // Disposable ones whose agent left before they were off.
        for vm in this.lib.list() {
            if vm.config.agents.disposable && !engine::is_running(&vm.dir) && !agent::is_claimed(&vm.dir) {
                this.dispose(&vm);
            }
        }
        this
    }

    pub fn list(&self) -> Vec<Vm> {
        self.lib.list()
    }

    /// The VM `name` as it is now, if agents may use it. Read every time: the user can take the permission back.
    pub fn get(&self, name: &str) -> Result<Vm> {
        let name = name.trim();
        ensure!(self.lib.list().iter().any(|v| v.config.name == name), "there is no VM called \"{name}\"; list_vms shows the ones there are");
        let vm = self.lib.load(name)?;
        ensure!(
            vm.config.agents.access != AgentAccess::No,
            "the user has not allowed AI agents to use \"{name}\". Ask the user: only they can allow it, in the SharpnessVM app, with the settings of that VM (section \"Agents\"). You can create a VM of your own instead"
        );
        Ok(vm)
    }

    /// The folder of the VMs.
    pub fn root(&self) -> &std::path::Path {
        self.lib.root()
    }

    /// The same as [`Vms::get`], only for VMs of the lab.
    fn get_lab(&self, name: &str) -> Result<Vm> {
        let vm = self.get(name)?;
        ensure!(vm.config.lab.is_some(), "\"{name}\" is not a VM of the malware analysis lab. Ask the user: they make one with `sharpnessvm-mcp lab \"{name}\"` (docs/lab.md)");
        Ok(vm)
    }

    /// Analyzes a file in a copy of the template `name`, in the background. `seconds`: those of the template if not given.
    pub fn analyze(&mut self, name: &str, file: String, data: Vec<u8>, command: Option<String>, seconds: Option<u32>) -> Result<Arc<Run>> {
        let template = self.get_lab(name)?;
        let config = template.config.lab.unwrap_or_default();
        ensure!(config.template, "\"{name}\" is a VM of the lab but not a template. list_vms shows which ones are");
        let seconds = seconds.unwrap_or(config.seconds);
        let max = library::LabConfig::MAX_SECONDS;
        ensure!((1..=max).contains(&seconds), "`seconds` goes from 1 to {max}");
        ensure!(!engine::is_running(&template.dir), "\"{name}\" is on, and it can only be copied while it is off");
        ensure!(!self.lab.is_copying(&template.config.name), "\"{name}\" is being copied for another analysis; try again in a while");
        self.check_space(&template)?;
        check_memory(&template)?;
        let claim = if self.claims.contains_key(&template.config.name) {
            None
        } else {
            Some(agent::claim(&template.dir).with_context(|| format!("another agent is using \"{name}\" right now"))?)
        };
        self.lab.start(self.open.clone(), Order { template, claim, name: file, data, command, seconds })
    }

    /// Gets to the helper of a VM of the lab that is on.
    pub fn helper(&mut self, name: &str, cancelled: &Arc<AtomicBool>) -> Result<Helper> {
        let vm = self.get_lab(name)?;
        ensure!(self.lab.using(&vm.config.name).is_none(), "an analysis is using \"{name}\"; its results come from lab_events and lab_report");
        self.join(&vm)?;
        let mut guest = (self.open)(&vm, false)?;
        let client = lab_core::Client::new(guest.stream()?, |_| {}).cancelled_by(cancelled.clone());
        Ok(Helper { client, _guest: guest })
    }

    /// Connects to a VM that has to be on, as [`Vms::desk`] does.
    #[cfg(not(test))]
    fn join(&mut self, vm: &Vm) -> Result<()> {
        let name = &vm.config.name;
        ensure!(engine::is_running(&vm.dir), "\"{name}\" is off; turn it on with start_vm");
        self.start(name).map(drop)
    }

    /// The fake VMs of the tests have no engine.
    #[cfg(test)]
    fn join(&mut self, _: &Vm) -> Result<()> {
        Ok(())
    }

    #[cfg(test)]
    pub fn with_fake(lib: Library, open: Open) -> Self {
        Self { open, ..Self::new(lib) }
    }

    fn claim(&mut self, vm: &Vm) -> Result<()> {
        let name = &vm.config.name;
        // The analysis has it, in this same program: looking at its screen does no harm.
        if self.lab.using(name).is_some() {
            return Ok(());
        }
        if !self.claims.contains_key(name) {
            let claim = agent::claim(&vm.dir).with_context(|| format!("another agent is using \"{name}\" right now"))?;
            self.claims.insert(name.clone(), claim);
        }
        Ok(())
    }

    /// Hands over what `create` made: only the internet, and no way to this PC or its network.
    fn adopt(&mut self, mut vm: Vm, network: Network, disposable: bool) -> Result<Vm> {
        self.claim(&vm)?;
        let net = &mut vm.config.net;
        net.enabled &= network == Network::Internet;
        (net.host_access, net.lan_access) = (false, false);
        net.forwards.clear();
        vm.config.agents = AgentConfig { access: AgentAccess::Created, disposable };
        vm.save()?;
        Ok(vm)
    }

    fn check_new_name(&self, name: &str) -> Result<()> {
        library::validate_name(name)?;
        ensure!(!self.lib.vm_dir(name).exists(), "there is already a VM called \"{name}\"");
        Ok(())
    }

    pub fn create(&mut self, new: NewVm, network: Network, disposable: bool, progress: &mut dyn FnMut(&str)) -> Result<Vm> {
        self.check_new_name(&new.name)?;
        let limit = engine::host::memory_mib().0 * 3 / 4;
        ensure!(new.memory_mib <= limit, "this PC can give a VM at most {limit} MiB of memory");
        let vm = self.lib.create(new, progress)?;
        self.adopt(vm, network, disposable)
    }

    pub fn duplicate(&mut self, from: &str, name: &str, network: Network, disposable: bool, progress: &mut dyn FnMut(u64, u64)) -> Result<Vm> {
        let source = self.get(from)?;
        self.check_new_name(name)?;
        ensure!(!engine::is_running(&source.dir), "\"{from}\" is on; its disks can only be copied while it is off");
        ensure!(self.lab.using(&source.config.name).is_none(), "an analysis is using \"{from}\"");
        let mine = self.claims.contains_key(&source.config.name);
        self.claim(&source)?;
        let result = (|| {
            self.check_space(&source)?;
            self.lib.duplicate(&source, name, progress)
        })();
        if !mine {
            self.claims.remove(&source.config.name);
        }
        self.adopt(result?, network, disposable)
    }

    fn check_space(&self, source: &Vm) -> Result<()> {
        let used: u64 = source.config.disks.iter().filter_map(|d| library::snapshot::allocated_size(&source.resolve_disk(d))).sum();
        let free = engine::host::free_disk(self.lib.root()).unwrap_or(u64::MAX);
        ensure!(used + SPARE_DISK <= free, "not enough free disk space on this PC: the copy needs {} GB and there are {} GB left", used >> 30, free >> 30);
        Ok(())
    }

    /// Turns the VM on, or connects to it if it is on. True if it was off.
    pub fn start(&mut self, name: &str) -> Result<bool> {
        let vm = self.get(name)?;
        self.catch_up(&vm);
        if self.live.contains_key(&vm.config.name) {
            return Ok(false);
        }
        let was_on = engine::is_running(&vm.dir);
        ensure!(was_on || self.lab.using(&vm.config.name).is_none(), "\"{name}\" is the copy of an analysis, which turns it on and off by itself");
        ensure!(!self.lab.is_copying(&vm.config.name), "\"{name}\" is being copied for an analysis; try again in a while");
        let mine = self.claims.contains_key(&vm.config.name);
        self.claim(&vm)?;
        let result = (|| {
            if !was_on {
                check_memory(&vm)?;
            }
            self.connect(&vm, was_on)
        })();
        if result.is_err() && !mine {
            self.claims.remove(&vm.config.name);
        }
        result.map(|()| !was_on)
    }

    fn connect(&mut self, vm: &Vm, was_on: bool) -> Result<()> {
        let session = if was_on { client::attach(&vm.dir) } else { client::start(&vm.dir) };
        let until = Instant::now() + START_TIMEOUT;
        loop {
            match session.events.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(Event::Ready { control, display, ps2, pointer, .. }) => {
                    control.announce_agent(!was_on);
                    self.live.insert(vm.config.name.clone(), Live { session, control, display, keyboard: ps2, pointer });
                    return Ok(());
                }
                Ok(Event::Paused(_)) => {}
                Ok(Event::Exited(r)) => bail!("it did not start: {}", how_it_ended(r)),
                Err(_) => bail!("it did not start in time"),
            }
        }
    }

    /// Takes in what happened to the VM since the last time. If it went off, says how.
    fn catch_up(&mut self, vm: &Vm) -> Option<String> {
        let live = self.live.get_mut(&vm.config.name)?;
        // Nobody reads the console here, and it must not pile up.
        live.session.serial_rx.iter().for_each(|s| s.try_iter().for_each(drop));
        let mut ended = None;
        while let Ok(e) = live.session.events.try_recv() {
            match e {
                Event::Ready { control, display, ps2, pointer, .. } => (live.control, live.display, live.keyboard, live.pointer) = (control, display, ps2, pointer),
                Event::Paused(_) => {}
                Event::Exited(r) => ended = Some(how_it_ended(r)),
            }
        }
        if ended.is_some() {
            self.went_off(vm);
        }
        ended
    }

    fn went_off(&mut self, vm: &Vm) {
        self.live.remove(&vm.config.name);
        // The engine stays until its clients have left.
        let until = Instant::now() + Duration::from_secs(5);
        while engine::is_running(&vm.dir) && Instant::now() < until {
            sleep(Duration::from_millis(50));
        }
        self.claims.remove(&vm.config.name);
        // An analysis still has to read the disk of its copy, and deletes it itself.
        if vm.config.agents.disposable && self.lab.using(&vm.config.name).is_none() {
            self.dispose(vm);
        }
    }

    fn dispose(&self, vm: &Vm) {
        if vm.config.agents.access == AgentAccess::Created {
            if let Err(e) = self.lib.delete(&vm.config.name) {
                log::warn!("{e:#}");
            }
        }
    }

    /// The screen and the hands of a VM that is on.
    pub fn desk(&mut self, name: &str) -> Result<Desk> {
        let vm = self.get(name)?;
        if let Some(how) = self.catch_up(&vm) {
            bail!("\"{name}\" is off now: {how}");
        }
        if !self.live.contains_key(&vm.config.name) {
            ensure!(engine::is_running(&vm.dir), "\"{name}\" is off; turn it on with start_vm");
            self.start(name)?;
        }
        let live = &self.live[&vm.config.name];
        ensure!(!live.control.is_paused(), "the user paused \"{name}\". Wait until they resume it");
        Ok(Desk {
            display: live.display.clone().context("this VM has no screen")?,
            keyboard: live.keyboard.clone(),
            pointer: live.pointer.clone().context("this VM has no pointer")?,
        })
    }

    /// Asks the guest to shut down and waits for it, or cuts the power. Says how it went; `Err` in the inner result if it
    /// is still on.
    pub fn stop(&mut self, name: &str, force: bool, cancelled: &AtomicBool) -> Result<Result<String, String>> {
        let vm = self.get(name)?;
        if let Some(run) = self.lab.using(&vm.config.name) {
            run.cancel();
            return Ok(Ok(format!("The analysis {} was told to end now. It turns its VM off, deletes it, and makes a report of what it saw.", run.id)));
        }
        if let Some(how) = self.catch_up(&vm) {
            return Ok(Ok(format!("\"{name}\" was off already: {how}.")));
        }
        if !engine::is_running(&vm.dir) {
            return Ok(Ok(format!("\"{name}\" is off already.")));
        }
        self.start(name)?;
        let control = self.live[&vm.config.name].control.clone();
        if force {
            control.stop();
        } else {
            ensure!(!control.is_paused(), "the user paused \"{name}\". Wait until they resume it");
            ensure!(control.power_button(), "the operating system of \"{name}\" does not react to the power button (or none is running yet). Shut it down from inside, or cut the power with force: true, which loses unsaved work");
        }
        let display = self.live[&vm.config.name].display.clone();
        let (mut last, mut since) = (None::<Shot>, Instant::now());
        let until = Instant::now() + SHUTDOWN_TIMEOUT;
        while Instant::now() < until && !cancelled.load(Ordering::SeqCst) {
            if let Some(how) = self.catch_up(&vm) {
                let gone = if vm.config.agents.disposable { " It was disposable, so it was deleted." } else { "" };
                return Ok(Ok(format!("\"{name}\" is off: {how}.{gone}")));
            }
            let now = display.as_ref().and_then(|d| Shot::take(&**d));
            match (&last, &now) {
                (Some(a), Some(b)) if a.changed(b) == 0 => {
                    if since.elapsed() > ASKING && !b.is_blank() {
                        return Ok(Err(format!("\"{name}\" was asked to shut down and is still on, and its screen stands still. It may be asking what to do with unsaved work: answer it there, soon, because Windows gives up after a minute")));
                    }
                }
                _ => (last, since) = (now, Instant::now()),
            }
            sleep(Duration::from_millis(100));
        }
        Ok(Err(format!("\"{name}\" was asked to shut down but is still on. It may be asking something or installing updates")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use library::Source;

    fn new(name: &str) -> NewVm {
        NewVm { name: name.into(), memory_mib: 512, cpus: 1, source: Source::Empty, disk_size_mib: 1024, resolution: None, gpu: false }
    }

    #[test]
    fn an_agent_gets_its_own_vms_and_nothing_else() {
        let tmp = tempfile::tempdir().unwrap();
        let mut theirs = Library::new(tmp.path()).create(new("suya"), &mut |_| {}).unwrap();
        let mut vms = Vms::new(Library::new(tmp.path()));
        for e in [vms.get("suya").err(), vms.start("suya").err(), vms.desk("suya").err(), vms.duplicate("suya", "copia", Network::Internet, false, &mut |_, _| {}).err()] {
            assert!(e.unwrap().to_string().contains("not allowed"));
        }
        assert!(vms.get("..").unwrap_err().to_string().contains("there is no VM"));

        let mine = vms.create(new("mia"), Network::Internet, false, &mut |_| {}).unwrap();
        let c = vms.get("mia").unwrap().config;
        assert_eq!((c.net.enabled, c.net.host_access, c.net.lan_access, c.agents.access), (true, false, false, AgentAccess::Created));
        assert!(vms.create(new("mia"), Network::Internet, false, &mut |_| {}).is_err());
        assert!(agent::claim(&mine.dir).is_none());

        // The copy of a VM of the user is as closed as one made from nothing, and never more open than the original.
        theirs.config.agents.access = AgentAccess::Allowed;
        theirs.config.net.forwards = vec![library::PortForward { host: 2222, guest: 22 }];
        theirs.config.net.enabled = false;
        theirs.save().unwrap();
        let c = vms.duplicate("suya", "copia", Network::Internet, true, &mut |_, _| {}).unwrap().config;
        assert_eq!((c.net.enabled, c.net.host_access, c.net.lan_access, c.net.forwards.len(), c.agents.disposable), (false, false, false, 0, true));
        assert_eq!(vms.get("suya").unwrap().config, theirs.config);
        assert!(agent::claim(&theirs.dir).is_some(), "copying it is over");

        // Another agent comes: the disposable one is still in use. Once this one is gone, it goes too.
        let other = Vms::new(Library::new(tmp.path()));
        assert_eq!(other.list().len(), 3);
        drop(vms);
        let names: Vec<_> = Vms::new(Library::new(tmp.path())).list().into_iter().map(|v| v.config.name).collect();
        assert_eq!(names, ["mia", "suya"]);
    }
}
