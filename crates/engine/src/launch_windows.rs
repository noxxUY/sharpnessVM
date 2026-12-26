use std::ffi::c_void;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, HANDLE, HANDLE_FLAG_INHERIT, HLOCAL, LocalFree, SetHandleInformation, WAIT_OBJECT_0};
use windows::Win32::Security::Authorization::{ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW, SDDL_REVISION_1};
use windows::Win32::Security::Isolation::{CreateAppContainerProfile, DeleteAppContainerProfile};
use windows::Win32::Security::*;
use windows::Win32::Storage::FileSystem::CreateDirectoryW;
use windows::Win32::System::JobObjects::*;
use windows::Win32::System::SystemServices::SE_GROUP_ENABLED;
use windows::Win32::System::Threading::*;
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

pub struct Process(HANDLE);

// A process handle works from any thread.
unsafe impl Send for Process {}

impl Process {
    /// The exit code, or `None` if it still runs after `timeout`.
    pub fn wait(&self, timeout: Duration) -> Option<u32> {
        let mut code = 0;
        unsafe {
            if WaitForSingleObject(self.0, timeout.as_millis() as u32) != WAIT_OBJECT_0 {
                return None;
            }
            GetExitCodeProcess(self.0, &mut code).ok()?;
        }
        Some(code)
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Quotes one argument the way Windows programs take them apart.
fn quote(arg: &str) -> String {
    let mut out = String::from('"');
    let mut slashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => slashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', slashes + 1));
                slashes = 0;
            }
            _ => slashes = 0,
        }
        out.push(c);
    }
    out.extend(std::iter::repeat_n('\\', slashes));
    out.push('"');
    out
}

fn command_line(exe: &Path, args: &[&str]) -> Vec<u16> {
    let line = std::iter::once(exe.to_string_lossy().as_ref()).chain(args.iter().copied()).map(quote).collect::<Vec<_>>().join(" ");
    line.encode_utf16().chain([0]).collect()
}

const APART: PROCESS_CREATION_FLAGS = PROCESS_CREATION_FLAGS(DETACHED_PROCESS.0 | CREATE_NEW_PROCESS_GROUP.0);

/// Some launchers kill their whole job when they end; not every job lets go.
fn out_of_the_job<T>(start: impl Fn(PROCESS_CREATION_FLAGS) -> windows::core::Result<T>) -> io::Result<T> {
    start(CREATE_BREAKAWAY_FROM_JOB).or_else(|_| start(Default::default())).map_err(Into::into)
}

/// Starts `exe` without a console and apart from this process. Unlike `std::process::Command` it hands down no
/// handles: a VM must not keep files or pipes of the window that started it open.
pub fn detached(exe: &Path, args: &[&str]) -> io::Result<Process> {
    let app = HSTRING::from(exe);
    out_of_the_job(|flags| {
        let mut line = command_line(exe, args);
        let startup = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
        let mut info = PROCESS_INFORMATION::default();
        unsafe { CreateProcessW(&app, Some(PWSTR(line.as_mut_ptr())), None, None, false, APART | flags, None, PCWSTR::null(), &startup, &mut info) }?;
        let _ = unsafe { CloseHandle(info.hThread) };
        Ok(Process(info.hProcess))
    })
}

/// What an engine may do on this PC. See "Rights of the engine" in `docs/security.md`.
#[derive(Clone, Copy)]
pub enum Rights<'a> {
    /// The files and the network of the user, but no other programs, no clipboard and no privileges.
    Vm,
    Lab(&'a Lab),
}

/// An engine of the lab lives in an AppContainer of its own: it reaches nothing of this PC but the hypervisor, what Windows shows to
/// any program, and what it is handed.
pub struct Lab {
    name: HSTRING,
    package: PSID,
    /// The most memory it may use, in bytes.
    pub memory: u64,
    pub handles: Vec<OwnedHandle>,
}

impl Lab {
    /// Windows only starts a process in a container that is registered, which makes a folder and some keys. They are there until this
    /// goes, right after the engine starts: it does not need them. `name` says whose they are, one per VM, so if a launcher dies
    /// in between the next one replaces them.
    pub fn new(name: &str, memory: u64) -> io::Result<Self> {
        let name = HSTRING::from(format!("SharpnessVM.Lab.{name}"));
        // SAFETY: plain calls. `drop` frees what they return.
        let package = unsafe {
            let _ = DeleteAppContainerProfile(&name);
            CreateAppContainerProfile(&name, &name, &name, None)
        }?;
        Ok(Self { name, package, memory, handles: vec![] })
    }

    /// Hands down `handle`. The other side finds it under the number this returns.
    pub fn give(&mut self, handle: impl Into<OwnedHandle>) -> io::Result<u64> {
        let handle = handle.into();
        // SAFETY: the handle is open.
        unsafe { SetHandleInformation(HANDLE(handle.as_raw_handle()), HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT) }?;
        let number = handle.as_raw_handle() as u64;
        self.handles.push(handle);
        Ok(number)
    }

    /// Creates the folder `path`, where the engine may create files and nothing else. The user keeps all the rights.
    pub fn create_folder(&self, path: &Path) -> io::Result<()> {
        let user = crate::pipe::user_sid()?;
        // SAFETY: `self.package` is a SID, and what the calls return is freed once.
        unsafe {
            let mut text = PWSTR::null();
            ConvertSidToStringSidW(self.package, &mut text)?;
            let package = text.to_string().map_err(io::Error::other);
            LocalFree(Some(HLOCAL(text.0.cast())));
            // 0x100022: add a file, go through, and wait. Files in it are not for the package, only the handle that creates them.
            let sddl = format!("D:P(A;OICI;FA;;;{user})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;0x100022;;;{})S:(ML;OICI;NW;;;LW)", package?);
            let mut descriptor = PSECURITY_DESCRIPTOR::default();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(&HSTRING::from(sddl), SDDL_REVISION_1, &mut descriptor, None)?;
            let security = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: descriptor.0, bInheritHandle: false.into() };
            let created = CreateDirectoryW(&HSTRING::from(path), Some(&security));
            LocalFree(Some(HLOCAL(descriptor.0)));
            created?;
        }
        Ok(())
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        // SAFETY: it came from `CreateAppContainerProfile`, which asks for this.
        unsafe {
            FreeSid(self.package);
            let _ = DeleteAppContainerProfile(&self.name);
        }
    }
}

/// The capability `hypervisorPlatform`, which Windows asks an AppContainer for before it lets it use the hypervisor.
const HYPERVISOR: PCWSTR = w!("S-1-15-3-1024-1350733694-1533467442-3402045280-1710179238-1008639688-2282869650-3611451526-669908847");

/// What the environment says to an engine of the lab. The user's may have secrets in it.
fn small_environment() -> Vec<u16> {
    let ours = |name: &str| ["SYSTEMROOT", "SYSTEMDRIVE", "LOCALAPPDATA", "RUST_LOG"].contains(&name) || name.starts_with("SHARPNESSVM_");
    let mut vars: Vec<_> = std::env::vars().filter(|(name, _)| ours(&name.to_uppercase())).collect();
    vars.sort_by_key(|(name, _)| name.to_uppercase());
    vars.iter().flat_map(|(name, value)| format!("{name}={value}\0").encode_utf16().collect::<Vec<_>>()).chain([0, 0]).collect()
}

/// Policies for `PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY`, by the bit of `winbase.h` that turns each one on.
const fn policies(bits: &[u32]) -> u64 {
    let (mut all, mut i) = (0, 0);
    while i < bits.len() {
        all |= 1 << bits[i];
        i += 1;
    }
    all
}

/// DEP, SEHOP, heaps that end the process when they break, random addresses, no old extension points, no fonts of others, and no
/// libraries from the network or of low integrity, with the ones of Windows first.
const FOR_ALL: u64 = policies(&[0, 2, 12, 16, 20, 32, 48, 52, 56, 60]);
/// Also: every program image moved, wrong handles end the process, no calls to the window system, no code made at run time, and only
/// libraries that Microsoft signed. Graphics drivers need all of that.
const FOR_LAB: u64 = FOR_ALL | policies(&[8, 24, 28, 36, 44]);

/// The job of an engine. It has no other processes, it cannot reach the clipboard, the desktop or the windows of others, and one of
/// the lab has a limit of memory.
fn job(rights: Rights) -> io::Result<OwnedHandle> {
    // SAFETY: plain calls with local values of the type each class asks for.
    unsafe {
        let owned = OwnedHandle::from_raw_handle(CreateJobObjectW(None, None)?.0);
        let job = HANDLE(owned.as_raw_handle());
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
        limits.BasicLimitInformation.ActiveProcessLimit = 1;
        if let Rights::Lab(lab) = rights {
            limits.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_PROCESS_MEMORY | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
            limits.ProcessMemoryLimit = lab.memory as usize;
        }
        SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size_of_val(&limits) as u32)?;
        let ui = JOB_OBJECT_UILIMIT_DESKTOP
            | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS
            | JOB_OBJECT_UILIMIT_EXITWINDOWS
            | JOB_OBJECT_UILIMIT_GLOBALATOMS
            | JOB_OBJECT_UILIMIT_HANDLES
            | JOB_OBJECT_UILIMIT_READCLIPBOARD
            | JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS
            | JOB_OBJECT_UILIMIT_WRITECLIPBOARD;
        let ui = JOBOBJECT_BASIC_UI_RESTRICTIONS { UIRestrictionsClass: ui };
        SetInformationJobObject(job, JobObjectBasicUIRestrictions, (&raw const ui).cast(), size_of_val(&ui) as u32)?;
        Ok(owned)
    }
}

/// The token of this process without its privileges.
fn unprivileged() -> io::Result<OwnedHandle> {
    let (mut own, mut token) = (HANDLE::default(), HANDLE::default());
    // SAFETY: plain calls with local values, and each handle gets one owner.
    unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_QUERY | TOKEN_ADJUST_DEFAULT, &mut own)?;
        let own = OwnedHandle::from_raw_handle(own.0);
        CreateRestrictedToken(HANDLE(own.as_raw_handle()), DISABLE_MAX_PRIVILEGE, None, None, None, &mut token)?;
        Ok(OwnedHandle::from_raw_handle(token.0))
    }
}

/// Like [`detached`], for an engine, without the rights it does not need. It fails if Windows denies any part of that.
pub fn confined(exe: &Path, args: &[&str], rights: Rights) -> io::Result<Process> {
    let (token, job) = (unprivileged()?, job(rights)?);
    let lab = if let Rights::Lab(lab) = rights { Some(lab) } else { None };
    let policy = if lab.is_some() { FOR_LAB } else { FOR_ALL };
    let no_children = 1u32; // PROCESS_CREATION_CHILD_PROCESS_RESTRICTED
    // Without this one an AppContainer sees what is open to every packaged program.
    let less_privileged = 1u32; // PROCESS_CREATION_ALL_APPLICATION_PACKAGES_OPT_OUT
    let mut hypervisor = PSID::default();
    // SAFETY: plain call with a constant. It is a few bytes, and this process ends right away: never freed.
    unsafe { ConvertStringSidToSidW(HYPERVISOR, &mut hypervisor) }?;
    let mut may = [SID_AND_ATTRIBUTES { Sid: hypervisor, Attributes: SE_GROUP_ENABLED as u32 }];
    let container = lab.map(|lab| SECURITY_CAPABILITIES { AppContainerSid: lab.package, Capabilities: may.as_mut_ptr(), CapabilityCount: may.len() as u32, Reserved: 0 });
    let handles: Vec<HANDLE> = lab.iter().flat_map(|lab| &lab.handles).map(|h| HANDLE(h.as_raw_handle())).collect();

    const ATTRIBUTES: u32 = 5;
    let mut size = 0;
    // SAFETY: the first call only asks for the size. The list, and the values it points to, live until the process exists.
    let mut list = unsafe {
        let _ = InitializeProcThreadAttributeList(None, ATTRIBUTES, None, &mut size);
        vec![0u64; size.div_ceil(8)]
    };
    let attributes = LPPROC_THREAD_ATTRIBUTE_LIST(list.as_mut_ptr().cast());
    unsafe {
        InitializeProcThreadAttributeList(Some(attributes), ATTRIBUTES, None, &mut size)?;
        let set = |what: u32, value: *const c_void, len| UpdateProcThreadAttribute(attributes, 0, what as usize, Some(value), len, None, None);
        set(PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY, (&raw const policy).cast(), size_of_val(&policy))?;
        set(PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, (&raw const no_children).cast(), size_of_val(&no_children))?;
        if let Some(container) = &container {
            set(PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, (&raw const *container).cast(), size_of_val(container))?;
            set(PROC_THREAD_ATTRIBUTE_ALL_APPLICATION_PACKAGES_POLICY, (&raw const less_privileged).cast(), size_of_val(&less_privileged))?;
            set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, handles.as_ptr().cast(), size_of_val(&handles[..]))?;
        }
    }
    let mut startup = STARTUPINFOEXW { lpAttributeList: attributes, ..Default::default() };
    startup.StartupInfo.cb = size_of_val(&startup) as u32;
    let environment = lab.map(|_| small_environment());
    let app = HSTRING::from(exe);
    let info = out_of_the_job(|flags| {
        let mut line = command_line(exe, args);
        let mut info = PROCESS_INFORMATION::default();
        let flags = APART | CREATE_SUSPENDED | EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | flags;
        let environment = environment.as_ref().map(|e| e.as_ptr().cast());
        // Its own folder is not always one it may open.
        let directory = if lab.is_some() { w!("C:\\") } else { PCWSTR::null() };
        // SAFETY: everything it points to outlives the call.
        unsafe {
            let token = HANDLE(token.as_raw_handle());
            CreateProcessAsUserW(Some(token), &app, Some(PWSTR(line.as_mut_ptr())), None, None, lab.is_some(), flags, environment, directory, &startup.StartupInfo, &mut info)
        }?;
        Ok(info)
    })?;
    let process = Process(info.hProcess);
    // SAFETY: the handles are open, and the one of the thread gets its only owner.
    let ready = unsafe {
        let thread = OwnedHandle::from_raw_handle(info.hThread.0);
        AssignProcessToJobObject(HANDLE(job.as_raw_handle()), process.0)
            .and_then(|()| if ResumeThread(HANDLE(thread.as_raw_handle())) == u32::MAX { Err(windows::core::Error::from_thread()) } else { Ok(()) })
    };
    if let Err(e) = ready {
        // It has not run yet.
        let _ = unsafe { TerminateProcess(process.0, 1) };
        return Err(e.into());
    }
    Ok(process)
}

#[cfg(test)]
mod tests {
    use super::quote;

    #[test]
    fn arguments_survive_quoting() {
        assert_eq!(quote(r"C:\Mis VMs\a"), r#""C:\Mis VMs\a""#);
        assert_eq!(quote(r"C:\dir\"), r#""C:\dir\\""#);
        assert_eq!(quote(r#"a\"b"#), r#""a\\\"b""#);
    }
}
