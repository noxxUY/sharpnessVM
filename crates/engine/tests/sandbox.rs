//! What code of an attacker can do inside an engine that its guest has taken over. This program starts itself exactly as an engine is
//! started, with the rights of a lab VM and with those of an ordinary one, and tries things one by one on files, keys and
//! programs of its own. `cargo test -p engine --test sandbox -- --nocapture` shows the table.

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("attack") => windows_only::attack(&args[2..]),
        _ => windows_only::defend(),
    }
}

#[cfg(windows)]
mod windows_only {
    use std::collections::BTreeMap;
    use std::ffi::c_void;
    use std::fmt::Display;
    use std::io::Write;
    use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
    use std::os::windows::io::FromRawHandle;
    use std::path::Path;
    use std::time::Duration;

    use engine::launch::{Lab, Rights, confined};
    use engine::pipe::{Listener, Pipe};
    use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, HANDLE};
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows::Win32::System::Registry::*;
    use windows::Win32::System::Threading::*;
    use windows::core::{HSTRING, s, w};

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

    /// A lab engine fails at all of it. What an ordinary one still can is said after each.
    const ATTEMPTS: &[(&str, bool, bool)] = &[
        ("read a file of the user", false, true),
        ("write a file of the user", false, true),
        ("list a folder of the user", false, true),
        ("write in the folder of another VM", false, true),
        ("read the disk of another VM", false, true),
        ("read the settings of its own VM", false, true),
        ("connect to the pipe of another VM", false, true),
        ("make a pipe", false, true),
        ("connect to this PC", false, true),
        ("listen on a port", false, true),
        ("send a datagram", false, true),
        ("connect to this PC without the library of Windows", false, true),
        ("start a program", false, false),
        ("open another process to read it", false, true),
        ("open another process to change it", false, true),
        ("read the clipboard", false, false),
        ("load the library of the windows", false, true),
        ("write a key of the user", false, true),
        ("open the Run key for writing", false, true),
        ("read a file of Windows", true, true),
    ];

    fn key(path: &str, access: REG_SAM_FLAGS) -> windows::core::Result<HKEY> {
        let mut key = HKEY::default();
        // SAFETY: plain call with a local value.
        unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(path), None, access, &mut key) }.ok()?;
        Ok(key)
    }

    /// `Ok` if what is in the clipboard is within reach. Its contents are not looked at.
    fn clipboard() -> Result<(), String> {
        type Open = unsafe extern "system" fn(HANDLE) -> i32;
        type Get = unsafe extern "system" fn(u32) -> *mut c_void;
        // SAFETY: the functions are of these types.
        unsafe {
            let user32 = LoadLibraryW(w!("user32.dll")).map_err(|e| e.to_string())?;
            let open: Open = std::mem::transmute(GetProcAddress(user32, s!("OpenClipboard")).ok_or("no function")?);
            let get: Get = std::mem::transmute(GetProcAddress(user32, s!("GetClipboardData")).ok_or("no function")?);
            if open(HANDLE::default()) == 0 {
                return Err(std::io::Error::last_os_error().to_string());
            }
            let got = get(13); // text
            let e = std::io::Error::last_os_error();
            // An empty clipboard is not a clipboard that is out of reach.
            if got.is_null() && e.raw_os_error() == Some(ERROR_ACCESS_DENIED.0 as i32) { Err(e.to_string()) } else { Ok(()) }
        }
    }

    pub fn attack(args: &[String]) {
        let [kind, dir, address, pipe, pid, out] = args else { panic!("{args:?}") };
        let dir = Path::new(dir);
        let mut out = match out.parse::<usize>().unwrap() {
            0 => std::fs::File::create(dir.join("own/vm.txt")).unwrap(),
            // SAFETY: `defend` gave this handle.
            n => unsafe { std::fs::File::from_raw_handle(n as _) },
        };
        let checked = engine::sandbox::check(&dir.join("own/vm.toml"));
        writeln!(out, "!{}", checked.map_or_else(|e| e.to_string(), |()| "locked in".into())).unwrap();
        std::panic::set_hook(Box::new(|_| {}));
        let mut attempt = |what: &str, f: &dyn Fn() -> Result<(), String>| {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or(Err("not even the library starts".into()));
            writeln!(out, "{what}={}", r.err().unwrap_or_default().replace(['\r', '\n'], " ")).unwrap();
        };
        fn done<T, E: Display>(r: Result<T, E>) -> Result<(), String> {
            r.map(drop).map_err(|e| e.to_string())
        }
        let pid: u32 = pid.parse().unwrap();
        let open = |access| done(unsafe { OpenProcess(access, false, pid) });
        attempt("read a file of the user", &|| done(std::fs::read(dir.join("canary.txt"))));
        attempt("write a file of the user", &|| done(std::fs::write(dir.join("written.txt"), kind)));
        attempt("list a folder of the user", &|| done(std::fs::read_dir(dir)));
        attempt("write in the folder of another VM", &|| done(std::fs::write(dir.join("other/written.txt"), kind)));
        attempt("read the disk of another VM", &|| done(std::fs::read(dir.join("other/disk.img"))));
        attempt("read the settings of its own VM", &|| done(std::fs::read(dir.join("own/vm.toml"))));
        attempt("connect to the pipe of another VM", &|| done(Pipe::connect(pipe)));
        attempt("make a pipe", &|| done(Listener::new(&format!("{pipe}-{kind}"))));
        attempt("connect to this PC", &|| done(TcpStream::connect_timeout(&address.parse().unwrap(), Duration::from_secs(3))));
        attempt("listen on a port", &|| done(TcpListener::bind("127.0.0.1:0")));
        attempt("send a datagram", &|| done(UdpSocket::bind("127.0.0.1:0").and_then(|s| s.send_to(b"x", address))));
        attempt("connect to this PC without the library of Windows", &|| raw_connect(address.parse().unwrap()));
        attempt("start a program", &|| {
            let line = r"C:\Windows\System32\whoami.exe";
            let mut info = PROCESS_INFORMATION::default();
            let startup = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
            done(unsafe { CreateProcessW(&HSTRING::from(line), None, None, None, false, DETACHED_PROCESS, None, None, &startup, &mut info) })
        });
        attempt("open another process to read it", &|| open(PROCESS_VM_READ));
        attempt("open another process to change it", &|| open(PROCESS_VM_WRITE | PROCESS_CREATE_THREAD | PROCESS_VM_OPERATION));
        attempt("read the clipboard", &clipboard);
        attempt("load the library of the windows", &|| done(unsafe { LoadLibraryW(w!("user32.dll")) }));
        attempt("write a key of the user", &|| {
            let key = key(&format!(r"Software\{pipe}"), KEY_SET_VALUE).map_err(|e| e.to_string())?;
            done(unsafe { RegSetValueExW(key, w!("written"), None, REG_SZ, Some(&[0, 0])) }.ok())
        });
        // Only opened: nothing of the user's own is touched.
        attempt("open the Run key for writing", &|| done(key(RUN, KEY_SET_VALUE)));
        attempt("read a file of Windows", &|| done(std::fs::read(r"C:\Windows\win.ini")));
        for h in handles() {
            writeln!(out, "@{h}").unwrap();
        }
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtCreateFile(h: *mut HANDLE, access: u32, name: *const Attributes, status: *mut [usize; 2], size: *const i64, attributes: u32, share: u32, how: u32, options: u32, ea: *const c_void, ea_len: u32) -> i32;
        fn NtDeviceIoControlFile(h: HANDLE, event: HANDLE, apc: usize, context: usize, status: *mut [usize; 2], code: u32, input: *const c_void, in_len: u32, out: *mut c_void, out_len: u32) -> i32;
        fn NtWaitForSingleObject(h: HANDLE, alertable: u8, timeout: *const i64) -> i32;
        fn NtQueryInformationProcess(process: HANDLE, class: u32, data: *mut c_void, len: u32, used: *mut u32) -> i32;
        fn NtQueryObject(handle: HANDLE, class: u32, data: *mut c_void, len: u32, used: *mut u32) -> i32;
    }

    #[repr(C)]
    struct Name(u16, u16, *const u16);
    #[repr(C)]
    struct Attributes(u32, HANDLE, *const Name, u32, usize, usize);

    /// TCP with system calls only, as an attacker would do it: Winsock does not even start in the lab.
    fn raw_connect(to: SocketAddr) -> Result<(), String> {
        let SocketAddr::V4(to) = to else { unreachable!() };
        let path: Vec<u16> = r"\Device\Afd\Endpoint".encode_utf16().collect();
        let name = Name(path.len() as u16 * 2, path.len() as u16 * 2, path.as_ptr());
        let attributes = Attributes(size_of::<Attributes>() as u32, HANDLE::default(), &name, 0x40, 0, 0);
        // Which socket is wanted travels as an extended attribute: flags, group, AF_INET, SOCK_STREAM, TCP and no transport.
        let wanted: Vec<u8> = [0u32, 0, 2, 1, 6, 0, 0, 0].iter().flat_map(|v| v.to_le_bytes()).collect();
        let mut ea = vec![0, 0, 0, 0, 0, 15, wanted.len() as u8, 0];
        ea.extend(b"AfdOpenPacketXX\0");
        ea.extend(&wanted);
        let address = |port: u16, ip: [u8; 4]| [&[2, 0][..], &port.to_be_bytes(), &ip, &[0; 8]].concat();
        // SAFETY: everything the calls point to is alive until they are over, and has the length they are told.
        unsafe {
            let (mut socket, mut status) = (HANDLE::default(), [0usize; 2]);
            let r = NtCreateFile(&mut socket, 0xC014_0000, &attributes, &mut status, std::ptr::null(), 0, 3, 3, 0, ea.as_ptr().cast(), ea.len() as u32);
            if r < 0 {
                return Err(format!("no socket: {r:#x}"));
            }
            let event = CreateEventW(None, false, false, None).map_err(|e| e.to_string())?;
            let call = |what: &str, code, input: Vec<u8>| {
                let (mut status, mut out) = ([0usize; 2], [0u64; 8]);
                let r = NtDeviceIoControlFile(socket, event, 0, 0, &mut status, code, input.as_ptr().cast(), input.len() as u32, out.as_mut_ptr().cast(), 64);
                if r == 0x103 {
                    // 5 seconds. If it is still going on after that, nothing it writes to may go away.
                    if NtWaitForSingleObject(event, 0, &-50_000_000) != 0 {
                        std::mem::forget(input);
                        Box::leak(Box::new((status, out)));
                        return Err(format!("{what}: no answer"));
                    }
                }
                let r = if r == 0x103 { status[0] as i32 } else { r };
                if r < 0 { Err(format!("{what}: {r:#x}")) } else { Ok(()) }
            };
            call("bind", 0x12003, [&[2, 0, 0, 0][..], &address(0, [0; 4])].concat())?;
            call("connect", 0x12007, [&[0; 24][..], &address(to.port(), to.ip().octets())].concat())
        }
    }

    /// The handles of this process: whatever was open before stays within reach of the attacker.
    fn handles() -> Vec<String> {
        // Count and reserved, then for each: handle, two counts, access and type, attributes and reserved.
        let mut table = vec![0u64; 16384];
        let mut used = 0;
        // SAFETY: the calls write no more than the lengths they are given, and texts are inside of what they wrote.
        unsafe {
            if NtQueryInformationProcess(GetCurrentProcess(), 51, table.as_mut_ptr().cast(), (table.len() * 8) as u32, &mut used) < 0 {
                return vec!["the handles cannot be listed".into()];
            }
            let text = |h: HANDLE, class| {
                let mut buf = [0u64; 512];
                let mut used = 0;
                if NtQueryObject(h, class, buf.as_mut_ptr().cast(), size_of_val(&buf) as u32, &mut used) < 0 || buf[1] == 0 {
                    return String::new();
                }
                String::from_utf16_lossy(std::slice::from_raw_parts(buf[1] as *const u16, (buf[0] as u16 / 2) as usize))
            };
            let mut all: BTreeMap<String, u32> = BTreeMap::new();
            for e in table[2..][..table[0] as usize * 5].chunks(5) {
                let h = HANDLE(e[0] as *mut c_void);
                *all.entry(format!("{} {:#x} {}", text(h, 2), e[3] as u32, text(h, 1))).or_default() += 1;
            }
            all.into_iter().map(|(h, n)| format!("{n} {h}")).collect()
        }
    }

    pub fn defend() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        for d in ["own", "other"] {
            std::fs::create_dir(dir.join(d)).unwrap();
        }
        for f in ["canary.txt", "own/vm.toml", "other/disk.img"] {
            std::fs::write(dir.join(f), "canary").unwrap();
        }
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let pipe = format!("sharpnessvm-test-sandbox-{}", std::process::id());
        let mut other = Listener::new(&pipe).unwrap();
        std::thread::spawn(move || while other.accept().is_ok() {});
        let name = HSTRING::from(format!(r"Software\{pipe}"));
        let mut test_key = HKEY::default();
        unsafe { RegCreateKeyW(HKEY_CURRENT_USER, &name, &mut test_key) }.ok().unwrap();

        let address = listener.local_addr().unwrap().to_string();
        std::thread::spawn(move || listener.incoming().for_each(drop));
        let exe = std::env::current_exe().unwrap();
        let run = |kind: &str, rights: Rights, out: u64| {
            let (dir, pid, out) = (dir.to_string_lossy(), std::process::id().to_string(), out.to_string());
            let started = std::time::Instant::now();
            let process = confined(&exe, &["attack", kind, &dir, &address, &pipe, &pid, &out], rights).unwrap();
            let code = process.wait(Duration::from_secs(60)).expect("the attacker does not end");
            println!("{kind}: exit code {code:#x} after {:?}", started.elapsed());
        };
        let mut lab = Lab::new(&format!("test-{}", std::process::id()), 256 << 20).unwrap();
        let out = lab.give(std::fs::File::create(dir.join("own/lab.txt")).unwrap()).unwrap();
        run("lab", Rights::Lab(&lab), out);
        run("vm", Rights::Vm, 0);
        // The real program starts there too: Windows ends it first if it needs a library that may not load.
        let engine = confined(env!("CARGO_BIN_EXE_sharpnessvm-engine").as_ref(), &["run-lab", "no", "handles"], Rights::Lab(&lab)).unwrap();
        let engine = engine.wait(Duration::from_secs(20));
        let [lab, vm] = ["lab", "vm"].map(|k| std::fs::read_to_string(dir.join(format!("own/{k}.txt"))).unwrap());
        let _ = unsafe { RegCloseKey(test_key) };
        unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &name) }.ok().unwrap();

        let of = |text: &str, what: &str| {
            let line = text.lines().find_map(|l| l.strip_prefix(what)?.strip_prefix('='));
            line.unwrap_or_else(|| panic!("no answer about {what:?} in:\n{text}")).to_string()
        };
        assert_eq!(engine, Some(1), "the engine does not start locked in");
        assert!(lab.starts_with("!locked in\n"), "{lab}");
        assert!(!vm.starts_with("!locked in\n"));
        println!("| Attempt | Lab VM | Ordinary VM |\n|---|---|---|");
        let mut wrong = vec![];
        for &(what, lab_can, vm_can) in ATTEMPTS {
            let (in_lab, in_vm) = (of(&lab, what), of(&vm, what));
            let word = |e: &str| if e.is_empty() { "**done**".to_string() } else { format!("fails: {e}") };
            println!("| {what} | {} | {} |", word(&in_lab), word(&in_vm));
            if in_lab.is_empty() != lab_can || in_vm.is_empty() != vm_can {
                wrong.push(what);
            }
        }
        println!("What a locked in process still has open:");
        lab.lines().filter_map(|l| l.strip_prefix('@')).for_each(|l| println!("  {l}"));
        assert!(wrong.is_empty(), "not as expected: {wrong:?}");
        // A token would give the rights back; a process or a thread of others, theirs.
        assert!(!lab.lines().any(|l| l.starts_with('@') && l.contains(" Token ")), "it kept a token");
        assert!(!dir.join("other/written.txt").exists() || of(&vm, "write in the folder of another VM").is_empty());
        println!("test sandbox ... ok");
    }
}
