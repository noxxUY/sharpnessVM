//! A harmless program to try the monitoring: `harmless <empty folder> [persist]` writes, renames and deletes files there, makes a key
//! in HKCU and removes it, starts itself once more and connects to itself. With `persist`, only for a test VM, it also leaves a value
//! in the Run key, copies itself and runs the copy.

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::io::Write;
    use std::net::{TcpListener, TcpStream};
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegDeleteTreeW, RegSetKeyValueW};
    use windows::core::{HSTRING, w};

    let args: Vec<String> = std::env::args().collect();
    let dir = std::path::PathBuf::from(args.get(1).ok_or("which folder?")?);
    if args.get(2).is_some_and(|a| a == "child") {
        std::fs::write(dir.join("child.txt"), "from the child")?;
        return Ok(());
    }
    let mut file = std::fs::File::create(dir.join("written.txt"))?;
    for i in 0..200 {
        writeln!(file, "line {i}")?;
    }
    drop(file);
    std::fs::rename(dir.join("written.txt"), dir.join("renamed.txt"))?;
    std::fs::write(dir.join("deleted.txt"), "x")?;
    std::fs::remove_file(dir.join("deleted.txt"))?;

    let set = |key: &str, name, value: &str| {
        let data: Vec<u16> = value.encode_utf16().chain([0]).collect();
        // SAFETY: the data goes with its length, in bytes.
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), name, REG_SZ.0, Some(data.as_ptr().cast()), 2 * data.len() as u32).ok() }
    };
    set(r"Software\SharpnessVM-Harmless", w!("Value"), "hello")?;
    // SAFETY: the name is constant.
    unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, w!(r"Software\SharpnessVM-Harmless")).ok()? };

    let me = std::env::current_exe()?;
    std::process::Command::new(&me).arg(&dir).arg("child").status()?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let mut out = TcpStream::connect(listener.local_addr()?)?;
    out.write_all(b"hello")?;
    if args.get(2).is_some_and(|a| a == "persist") {
        let copy = dir.join("copy.exe");
        std::fs::copy(&me, &copy)?;
        set(r"Software\Microsoft\Windows\CurrentVersion\Run", w!("Harmless"), &copy.display().to_string())?;
        std::process::Command::new(&copy).arg(&dir).arg("child").status()?;
    }
    println!("done");
    Ok(())
}

#[cfg(not(windows))]
fn main() {}
