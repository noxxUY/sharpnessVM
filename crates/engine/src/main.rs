#![windows_subsystem = "windows"]
//! `sharpnessvm-engine run <VM directory>`: runs one VM without a window.
//! `sharpnessvm-engine start <VM directory>`: starts the above and ends as soon as it can be reached.
//! `sharpnessvm-engine tray`: the icon by the clock, for as long as any VM is on.

use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

use engine::{launch, sandbox, server, tray};

/// Windows slows down programs without a window to save power; a VM is not background work.
#[cfg(windows)]
fn full_speed() {
    use windows::Win32::System::Threading::{
        GetCurrentProcess, PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION, PROCESS_POWER_THROTTLING_STATE, ProcessPowerThrottling, SetProcessInformation,
    };
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED | PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
        StateMask: 0,
    };
    let r = unsafe { SetProcessInformation(GetCurrentProcess(), ProcessPowerThrottling, (&raw const state).cast(), size_of_val(&state) as u32) };
    if let Err(e) = r {
        log::warn!("power throttling stays on: {e}");
    }
}

/// A guest that misbehaves on purpose can cause a message per request; the log must not fill the disk of the host.
const MAX_LOG: usize = 16 << 20;

struct CappedLog<W> {
    out: W,
    left: usize,
}

impl<W: Write> CappedLog<W> {
    fn new(out: W, left: usize) -> Self {
        Self { out, left }
    }
}

impl<W: Write> Write for CappedLog<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.left > 0 {
            self.left = self.left.saturating_sub(buf.len());
            self.out.write_all(buf)?;
            if self.left == 0 {
                self.out.write_all(b"[the log is full, nothing more is written]\n")?;
            }
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

fn log_to(file: Option<File>) {
    let mut log = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"));
    if let Some(f) = file {
        log.target(env_logger::Target::Pipe(Box::new(CappedLog::new(f, MAX_LOG))));
    }
    log.init();
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log::error!("{info}");
        previous(info);
    }));
}

fn main() {
    i18n::set(library::language::current());
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["start", dir] => {
            std::process::exit(match launch::engine(Path::new(dir)) {
                Ok(true) => 0,
                Ok(false) => 1,
                Err(e) => {
                    let _ = std::fs::write(Path::new(dir).join(server::LOG_FILE), format!("the engine did not start: {e}\n"));
                    launch::NOT_STARTED as i32
                }
            });
        }
        ["run", dir] => {
            if engine::is_running(Path::new(dir)) {
                std::process::exit(2); // and leave the log of the other one alone
            }
            log_to(File::create(Path::new(dir).join(server::LOG_FILE)).ok());
            #[cfg(windows)]
            full_speed();
            sandbox::log_what_is_missing();
            server::run(Path::new(dir))
        }
        // Only the launcher knows what to say here.
        #[cfg(windows)]
        [sandbox::RUN_LAB, letter, answer] => sandbox::run_lab(letter, answer, |log| {
            log_to(Some(log));
            full_speed();
        }),
        ["tray"] => {
            log_to(None);
            tray::run()
        }
        _ => {
            eprintln!("sharpnessvm-engine start <VM directory> | run <VM directory> | tray");
            std::process::exit(2);
        }
    };
    if let Err(e) = result {
        log::error!("{e:#}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_stops_growing() {
        let mut log = CappedLog::new(Vec::new(), 100);
        for _ in 0..1000 {
            log.write_all(&[b'x'; 30]).unwrap();
        }
        assert!(log.out.starts_with(&[b'x'; 120]));
        assert!(log.out.ends_with(b"nothing more is written]\n") && log.out.len() < 200);
    }
}
