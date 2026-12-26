#![windows_subsystem = "windows"]
//! `sharpnessvm-engine run <VM directory>`: runs one VM without a window.
//! `sharpnessvm-engine start <VM directory>`: starts the above and ends as soon as it can be reached.
//! `sharpnessvm-engine tray`: the icon by the clock, for as long as any VM is on.

use std::fs::File;
use std::path::Path;

use engine::{launch, server, tray};
use windows::Win32::System::Threading::{
    GetCurrentProcess, PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
    PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION, PROCESS_POWER_THROTTLING_STATE, ProcessPowerThrottling, SetProcessInformation,
};

/// Windows slows down programs without a window to save power; a VM is not background work.
fn full_speed() {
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

fn log_to(file: Option<File>) {
    let mut log = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"));
    if let Some(f) = file {
        log.target(env_logger::Target::Pipe(Box::new(f)));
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
            let started = launch::engine(Path::new(dir)).unwrap_or(false);
            std::process::exit(if started { 0 } else { 1 });
        }
        ["run", dir] => {
            if engine::is_running(Path::new(dir)) {
                std::process::exit(2); // and leave the log of the other one alone
            }
            log_to(File::create(Path::new(dir).join(server::LOG_FILE)).ok());
            full_speed();
            // There is only one tray: a second one leaves by itself.
            if std::env::var_os("SHARPNESSVM_NO_TRAY").is_none()
                && let Err(e) = std::env::current_exe().and_then(|exe| launch::detached(&exe, &["tray"]))
            {
                log::warn!("no tray icon: {e}");
            }
            server::run(Path::new(dir))
        }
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
