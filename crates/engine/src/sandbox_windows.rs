use std::fs::File;
use std::io::{self, Read, Write};
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use i18n::app::tr;
use library::{Vm, VmConfig};
use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Security::Isolation::GetAppContainerNamedObjectPath;
use windows::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TokenIsAppContainer};
use windows::Win32::System::JobObjects::IsProcessInJob;
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetProcessMitigationPolicy, OpenProcessToken, PROCESS_MITIGATION_POLICY, ProcessChildProcessPolicy, ProcessDynamicCodePolicy,
    ProcessExtensionPointDisablePolicy, ProcessSignaturePolicy, ProcessSystemCallDisablePolicy,
};

use super::Handed;
use crate::launch::{Lab, Rights, confined};
use crate::machine::{self, Firmware};
use crate::pipe::{self, Listener};
use crate::{netlog, server};

/// First argument of an engine that [`start`] starts. Its other two are handles.
pub const RUN_LAB: &str = "run-lab";
/// Programs that can be connected to a lab VM at a time: the app, the tray icon and an agent, with room to spare.
const CLIENTS: usize = 16;
/// On top of the RAM of the VM. An ordinary one gets more, for its graphics driver.
const MEMORY: u64 = 1 << 30;

/// Tells the engine what it is going to run. Files and pipes are numbers of handles.
#[derive(Serialize, Deserialize)]
struct Letter {
    dir: PathBuf,
    /// In JSON: the format of the rest does not take fields that are sometimes left out.
    config: String,
    language: String,
    log: u64,
    pipes: Vec<u64>,
    /// Or why it cannot run, for the engine to tell its clients.
    parts: std::result::Result<Parts, String>,
}

#[derive(Serialize, Deserialize)]
struct Parts {
    firmware: Firmware,
    settings_after_reset: String,
    disks: Vec<Vec<u64>>,
    events: Option<u64>,
}

/// Opens all that `vm` needs, with the rights of the user.
fn open_parts(vm: &mut Vm, lab: &mut Lab) -> Result<Parts> {
    library::snapshot::check_whole(vm)?;
    let mut host = machine::host_limits(false);
    host.name = vm.config.name.clone();
    host.language = library::language::current();
    if std::mem::take(&mut vm.config.boot.enter_setup) {
        vm.save()?;
        host.enter_setup = true;
    }
    machine::harden(&mut vm.config);
    let firmware = Firmware::load(vm, &host)?;
    host.enter_setup = false;
    let settings_after_reset = library::setup::encode(vm, &host)?;
    let disks = machine::open_disk_files(vm)?;
    let disks = disks.into_iter().map(|files| files.into_iter().map(|f| lab.give(f)).collect()).collect::<io::Result<_>>()?;
    let events = match vm.config.lab {
        Some(l) if l.network => {
            let events = netlog::prepare(&vm.dir, |folder| lab.create_folder(folder)).context(tr("No se pudo grabar la red del análisis"))?;
            Some(lab.give(events)?)
        }
        _ => None,
    };
    Ok(Parts { firmware, settings_after_reset, disks, events })
}

/// Both ends of a pipe without a name: the one to read and the one to write.
fn channel() -> io::Result<(OwnedHandle, OwnedHandle)> {
    let (mut read, mut write) = (HANDLE::default(), HANDLE::default());
    // SAFETY: plain call with local values, and each handle gets its only owner.
    unsafe {
        CreatePipe(&mut read, &mut write, None, 0)?;
        Ok((OwnedHandle::from_raw_handle(read.0), OwnedHandle::from_raw_handle(write.0)))
    }
}

/// Starts the engine `exe` for `vm`, one of the lab, and returns once it serves its clients; false if it ended before that. An error means
/// that Windows did not let it start locked in, and then it does not start.
pub fn start(exe: &Path, mut vm: Vm) -> io::Result<bool> {
    let name = crate::vm_pipe(&vm.dir);
    let mut lab = Lab::new(&name[crate::VM_PREFIX.len()..], (vm.config.memory_mib << 20).saturating_add(MEMORY))?;
    // They also keep the VM from running twice.
    let pipes = pipe::instances(&name, CLIENTS)?;
    let pipes = pipes.into_iter().map(|p| lab.give(p)).collect::<io::Result<_>>()?;
    let log_file = vm.dir.join(server::LOG_FILE);
    let log = lab.give(File::create(&log_file)?)?;
    let parts = open_parts(&mut vm, &mut lab).map_err(|e| format!("{e:#}"));
    let config = serde_json::to_string(&vm.config)?;
    let letter = Letter { dir: vm.dir, config, language: library::language::current().code().into(), log, pipes, parts };
    let letter = postcard::to_stdvec(&letter).map_err(io::Error::other)?;

    let ((letter_in, letter_out), (answer_in, answer_out)) = (channel()?, channel()?);
    let args = [lab.give(letter_in)?.to_string(), lab.give(answer_out)?.to_string()];
    let process = confined(exe, &[RUN_LAB, &args[0], &args[1]], Rights::Lab(&lab))?;
    // Closes them here. Otherwise the end of the engine would not be seen, and the VM would have disks and pipes open after it.
    drop(lab);
    // A failure to write is an engine that ended, which the answer shows too.
    let _ = File::from(letter_out).write_all(&letter);
    let up = File::from(answer_in).read(&mut [0])? == 1;
    // Nobody else would tell that it did not even get to its first line, as when a library does not load.
    if !up && std::fs::metadata(&log_file).is_ok_and(|m| m.len() == 0) {
        let code = process.wait(Duration::from_secs(5)).unwrap_or_default();
        return Err(io::Error::other(format!("it ended by itself with code {code:#x}")));
    }
    Ok(up)
}

/// Takes a handle that came with this process.
fn take(number: u64) -> OwnedHandle {
    // SAFETY: the launcher names each one once, and nobody else in this process knows about them.
    unsafe { OwnedHandle::from_raw_handle(number as _) }
}

/// The engine of a VM of the lab, from its first moment to its end. `begin` gets the file for the log.
pub fn run_lab(letter: &str, answer: &str, begin: impl FnOnce(File)) -> Result<()> {
    let (letter, answer) = (take(letter.parse()?), take(answer.parse()?));
    let mut text = Vec::new();
    File::from(letter).read_to_end(&mut text)?;
    let letter: Letter = postcard::from_bytes(&text)?;
    begin(File::from(take(letter.log)));
    if let Some(language) = i18n::Lang::from_code(&letter.language) {
        i18n::set(language);
    }
    let vm = Vm { dir: letter.dir, config: serde_json::from_str::<VmConfig>(&letter.config)? };
    let listeners = letter.pipes.into_iter().map(|p| Listener::of(take(p))).collect::<io::Result<_>>()?;
    let handed = letter.parts.map_err(|e| anyhow!(e)).map(|p| Handed {
        firmware: p.firmware,
        settings_after_reset: Some(p.settings_after_reset),
        disks: p.disks.into_iter().map(|files| files.into_iter().map(|f| File::from(take(f))).collect()).collect(),
        events: p.events.map(|e| File::from(take(e))),
    });
    // Before anything of the guest runs.
    let handed = match check(&vm.dir.join(library::VM_FILE)) {
        Ok(()) => handed,
        Err(e) => Err(e.context(tr("el motor no está encerrado, y sin eso una máquina del laboratorio no se enciende"))),
    };
    File::from(answer).write_all(&[1])?;
    server::run_lab(&vm, listeners, handed)
}

/// Fails unless this process is locked in. `forbidden` is a file of the user that exists.
pub fn check(forbidden: &Path) -> Result<()> {
    if !in_container()? {
        bail!("this process is not in an AppContainer");
    }
    let mut in_job = false.into();
    // SAFETY: plain call with a local value.
    unsafe { IsProcessInJob(GetCurrentProcess(), None, &mut in_job) }?;
    if !in_job.as_bool() {
        bail!("this process has no job");
    }
    let policies = [
        (ProcessSystemCallDisablePolicy, "call the window system"),
        (ProcessChildProcessPolicy, "start programs"),
        (ProcessDynamicCodePolicy, "make new code"),
        (ProcessSignaturePolicy, "load libraries of anybody"),
    ];
    for (policy, what) in policies {
        if !is_on(policy) {
            bail!("this process may {what}");
        }
    }
    match File::open(forbidden) {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Ok(()),
        r => bail!("this process may look for files of the user: {r:?}"),
    }
}

fn in_container() -> io::Result<bool> {
    let (mut token, mut yes, mut len) = (HANDLE::default(), 0u32, 0);
    // SAFETY: plain calls with local values, and the handle gets its only owner.
    unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let _token = OwnedHandle::from_raw_handle(token.0);
        GetTokenInformation(token, TokenIsAppContainer, Some((&raw mut yes).cast()), size_of_val(&yes) as u32, &mut len)?;
    }
    Ok(yes != 0)
}

/// Whether the first flag of `policy`, the one that forbids, is on for this process.
fn is_on(policy: PROCESS_MITIGATION_POLICY) -> bool {
    let mut flags = 0u32;
    // SAFETY: all the policies that are asked for are one u32.
    unsafe { GetProcessMitigationPolicy(GetCurrentProcess(), policy, (&raw mut flags).cast(), size_of_val(&flags)) }.is_ok() && flags & 1 != 0
}

/// An ordinary VM runs all the same if Windows did not take from its engine what the launcher asked for.
pub fn log_what_is_missing() {
    if !is_on(ProcessChildProcessPolicy) || !is_on(ProcessExtensionPointDisablePolicy) {
        log::warn!("this process has more rights than it needs: Windows did not let it start with less");
    }
}

/// The name under which other programs find memory that this one calls `name`: an AppContainer has its names in a place of its own.
pub fn public_name(name: &str) -> String {
    static PLACE: OnceLock<Option<String>> = OnceLock::new();
    let place = PLACE.get_or_init(|| {
        if !in_container().unwrap_or(false) {
            return None;
        }
        let (mut path, mut len) = ([0u16; 256], 0);
        // SAFETY: it writes no more than the length of `path`.
        unsafe { GetAppContainerNamedObjectPath(None, None, Some(&mut path), &mut len) }.inspect_err(|e| log::error!("the screen has no name for others: {e}")).ok()?;
        Some(String::from_utf16_lossy(path.split(|c| *c == 0).next()?))
    });
    match (place, name.strip_prefix(r"Local\")) {
        (Some(place), Some(own)) => format!(r"{place}\{own}"),
        _ => name.into(),
    }
}
