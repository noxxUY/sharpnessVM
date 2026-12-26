mod console;
mod keys;

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use devices::StopReason;
use hv::whp::Whp;
use vmm::{Machine, MachineConfig};

#[derive(Parser)]
#[command(name = "sharpnessvm", version, about = "SharpnessVM: a Rust virtualizer on Windows Hypervisor Platform")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Boot a VM with the given firmware; COM1 is attached to this terminal.
    Run {
        /// Flat firmware ROM image. Default: `sharpnessvm-fw.bin` next to this executable,
        /// else `crates/firmware/target/sharpnessvm-fw.bin` (development checkout).
        #[arg(long)]
        firmware: Option<PathBuf>,
        /// Guest RAM, e.g. 512M, 2G.
        #[arg(long, default_value = "1G", value_parser = parse_size)]
        mem: u64,
        #[arg(long, default_value_t = 1)]
        cpus: u32,
        /// File that receives the debug console (port 0x402). Default: discarded.
        #[arg(long)]
        debugcon: Option<PathBuf>,
        /// Boot menu timeout passed to the firmware, in milliseconds.
        #[arg(long)]
        boot_timeout: Option<u32>,
        /// Raw disk image attached as virtio-blk (repeatable, in boot order).
        #[arg(long = "disk")]
        disks: Vec<PathBuf>,
        /// Raw disk image attached as a SATA disk (repeatable): for guests without virtio drivers, like Windows.
        #[arg(long = "sata")]
        sata: Vec<PathBuf>,
        /// ISO image in a DVD drive (repeatable). It boots when no disk does.
        #[arg(long = "cdrom", value_name = "ISO")]
        cdroms: Vec<PathBuf>,
        /// Attach disks read-only.
        #[arg(long)]
        read_only: bool,
        /// Use hypervisor doorbells for virtio notifications. Off by default: with one
        /// request in flight, waking a host thread costs more than a vCPU exit.
        #[arg(long)]
        doorbells: bool,
        /// Hide the Hyper-V enlightenments (paravirtual clock and timers) from the guest.
        #[arg(long)]
        no_enlightenments: bool,
        /// Let the guest run virtual machines of its own (WSL2, Docker).
        #[arg(long)]
        nested: bool,
        /// Build the machine macOS expects (see docs/macos.md).
        #[arg(long, conflicts_with = "nested")]
        mac: bool,
        /// File that keeps the UEFI variables. Without it `--mac` keeps them until this program ends, other guests until they restart.
        #[arg(long, value_name = "FILE")]
        nvram: Option<PathBuf>,
        /// Network backend: `user` (NAT in user mode, no admin rights, the default).
        #[arg(long, default_value = "user", value_parser = ["user"])]
        net: String,
        /// Start the VM without a network card.
        #[arg(long)]
        no_net: bool,
        /// Keep the guest from connecting to the programs of this PC.
        #[arg(long)]
        no_host_access: bool,
        /// Start the VM without the std-VGA display (the guest is serial-only).
        #[arg(long)]
        no_display: bool,
        /// Screen size, e.g. 1280x720 (default 1024x768): used by the firmware's GOP and, through the
        /// virtual monitor's EDID, by the guest's display driver.
        #[arg(long, value_name = "WxH", value_parser = parse_resolution)]
        resolution: Option<(u32, u32)>,
        /// Replace the plain display with virtio-gpu: OpenGL of the guest runs on this PC's GPU.
        /// The guest needs the `virtio-gpu` driver (see docs/gpu.md).
        #[arg(long, conflicts_with = "no_display")]
        gpu: bool,
        /// Start the VM without a sound card.
        #[arg(long, conflicts_with = "sound_file")]
        no_sound: bool,
        /// Record what the guest plays in this WAV file instead of playing it on this PC.
        #[arg(long, value_name = "FILE")]
        sound_file: Option<PathBuf>,
        /// Test hook: every second, save the guest's screen to this BMP file and print its frame rate to stderr.
        #[arg(long, hide = true, value_name = "FILE")]
        screenshot: Option<PathBuf>,
        /// Forward a host port to the guest: `tcp:127.0.0.1:2222-:22` (repeatable).
        #[arg(long = "hostfwd", value_parser = parse_hostfwd)]
        hostfwd: Vec<vmm::HostFwd>,
        /// Test hook: after N seconds, keep injecting absolute pointer events (moves, a click, wheel) through virtio-input.
        #[arg(long, hide = true, value_name = "SECONDS")]
        pointer_demo: Option<u64>,
        /// Test hook: type keys on the PS/2 keyboard once the VM runs, e.g. `wait:3000,down,enter`.
        /// Steps: `wait:MS`, `up down left right home end enter esc backspace space tab`, `0`-`9`, `a`-`z`.
        #[arg(long, hide = true, value_name = "STEPS", value_parser = keys::parse)]
        inject_keys: Option<keys::Steps>,
        /// Test hook: run every line of `--inject-keys` steps that gets appended to this file. Adds `win+r` (keys held
        /// together), `move:X:Y` (thousandths of the screen), `click` and `rightclick`.
        #[arg(long, hide = true, value_name = "FILE")]
        remote: Option<PathBuf>,
    },
    /// Check that Windows Hypervisor Platform is usable.
    Check,
}

/// `tcp:[hostaddr]:hostport-[guestaddr]:guestport`; the host address defaults to 127.0.0.1.
fn parse_hostfwd(s: &str) -> Result<vmm::HostFwd, String> {
    let bad = || format!("expected tcp:[hostaddr]:hostport-[guestaddr]:guestport, got '{s}'");
    let rest = s.strip_prefix("tcp:").ok_or_else(|| format!("only tcp forwards are supported: '{s}'"))?;
    let (host, guest) = rest.split_once('-').ok_or_else(bad)?;
    let (haddr, hport) = host.rsplit_once(':').ok_or_else(bad)?;
    let (gaddr, gport) = guest.rsplit_once(':').ok_or_else(bad)?;
    let haddr: std::net::IpAddr = if haddr.is_empty() { [127, 0, 0, 1].into() } else { haddr.parse().map_err(|_| bad())? };
    if !gaddr.is_empty() && gaddr != "10.0.2.15" {
        return Err(format!("the guest address must be empty or 10.0.2.15: '{s}'"));
    }
    Ok(vmm::HostFwd {
        host: std::net::SocketAddr::new(haddr, hport.parse().map_err(|_| bad())?),
        guest_port: gport.parse().map_err(|_| bad())?,
    })
}

fn parse_resolution(s: &str) -> Result<(u32, u32), String> {
    let (w, h) = devices::edid::parse_resolution(s)?;
    devices::edid::check_resolution(w, h, devices::bochs::VRAM_SIZE)?;
    Ok((w, h))
}

fn parse_size(s: &str) -> Result<u64, String> {
    let s = s.trim();
    let (num, mult) = match s.chars().last() {
        Some('K' | 'k') => (&s[..s.len() - 1], 1u64 << 10),
        Some('M' | 'm') => (&s[..s.len() - 1], 1 << 20),
        Some('G' | 'g') => (&s[..s.len() - 1], 1 << 30),
        _ => (s, 1),
    };
    let n = num.parse::<u64>().map_err(|e| format!("invalid size `{s}`: {e}"))?;
    n.checked_mul(mult).ok_or_else(|| format!("size `{s}` is too large"))
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).format_timestamp_micros().init();
    let code = match real_main() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            1
        }
    };
    std::process::exit(code);
}

fn real_main() -> Result<i32> {
    match Cli::parse().command {
        Command::Check => {
            Whp::new()?;
            println!("Windows Hypervisor Platform: OK");
            Ok(0)
        }
        Command::Run { firmware, mem, cpus, debugcon, boot_timeout, disks, sata, cdroms, read_only, doorbells, no_enlightenments, nested, mac, nvram, net: _, no_net, no_host_access, no_display, resolution, gpu, no_sound, sound_file, screenshot, hostfwd, pointer_demo, inject_keys, remote } => {
            let virtio = disks.iter().map(|p| (p, vmm::DiskBus::Virtio, read_only, cpus as usize));
            let sata = sata.iter().map(|p| (p, vmm::DiskBus::Sata, read_only, 1));
            let cdroms = cdroms.iter().map(|p| (p, vmm::DiskBus::Cdrom, true, 1));
            let disks = virtio
                .chain(sata)
                .chain(cdroms)
                .map(|(p, bus, read_only, handles)| {
                    let f = devices::virtio::blk::FileBackend::open(p, read_only, handles)
                        .with_context(|| format!("opening disk {}", p.display()))?;
                    Ok(vmm::DiskConfig { backend: std::sync::Arc::new(f), read_only, bus })
                })
                .collect::<Result<Vec<_>>>()?;
            let firmware = match firmware {
                Some(f) => f,
                None => default_firmware()?,
            };
            let rom = std::fs::read(&firmware).with_context(|| format!("reading {}", firmware.display()))?;
            let debugcon_file = match debugcon {
                Some(p) => Some(std::sync::Arc::new(std::sync::Mutex::new(
                    std::fs::File::create(&p).with_context(|| format!("creating {}", p.display()))?,
                ))),
                None => None,
            };
            let nvram = match (nvram, mac) {
                (None, false) => None,
                (path, _) => {
                    let n = devices::nvram::Nvram::open(path).context("reading the UEFI variables")?;
                    Some(std::sync::Arc::new(std::sync::Mutex::new(n)))
                }
            };
            let whp = Whp::new()?;
            let console = console::RawConsole::enable();
            if console.is_raw() {
                eprintln!("[sharpnessvm] console attached to COM1 - Ctrl+A X stops the VM, Ctrl+A P pauses/resumes it");
            }
            // SHARPNESSVM_PIPE_ESCAPES: handle Ctrl+A keys (and Enter as CR) on piped stdin too, for scripted tests
            let target = console::spawn_input_thread(console.is_raw() || std::env::var_os("SHARPNESSVM_PIPE_ESCAPES").is_some());
            let reason = loop {
                let debugcon_out: Option<Box<dyn std::io::Write + Send>> = match &debugcon_file {
                    Some(f) => Some(Box::new(SharedWriter(f.clone()))),
                    None => None,
                };
                let machine = Machine::new(
                    &whp,
                    MachineConfig {
                        mem_bytes: mem,
                        cpus,
                        firmware: rom.clone(),
                        serial_out: Box::new(std::io::stdout()),
                        debugcon_out,
                        boot_timeout_ms: boot_timeout,
                        disks: disks
                            .iter()
                            .map(|d| vmm::DiskConfig { backend: d.backend.clone(), read_only: d.read_only, bus: d.bus })
                            .collect(),
                        doorbells,
                        enlightenments: !no_enlightenments,
                        display: !no_display,
                        resolution,
                        gpu,
                        sound: (!no_sound).then(|| sound_file.clone().map_or(vmm::SoundTarget::Speakers, vmm::SoundTarget::Wav)),
                        net: (!no_net).then(|| vmm::UserNetConfig { hostfwd: hostfwd.clone(), host_access: !no_host_access, ..Default::default() }),
                        setup: vmm::SetupConfig { nested, mac, nvram: nvram.clone(), ..Default::default() },
                    },
                )?;
                if let (Some(path), Some(display)) = (screenshot.clone(), machine.display()) {
                    let control = machine.control();
                    std::thread::spawn(move || screenshot_loop(&path, display, control));
                }
                target.attach(machine.serial_input(), machine.control());
                if let Some(steps) = inject_keys.clone() {
                    let (ps2, control) = (machine.ps2_input(), machine.control());
                    std::thread::spawn(move || keys::run(steps, &ps2, None, &control));
                }
                if let Some(path) = remote.clone() {
                    let (ps2, pointer, control) = (machine.ps2_input(), machine.pointer_input(), machine.control());
                    std::thread::spawn(move || keys::follow(&path, &ps2, pointer.as_ref(), &control));
                }
                if let (Some(delay), Some(pointer)) = (pointer_demo, machine.pointer_input()) {
                    let control = machine.control();
                    std::thread::spawn(move || pointer_demo_loop(delay, pointer, control));
                }
                match machine.run() {
                    StopReason::Reset => eprintln!("\r\n[sharpnessvm] guest reset, rebooting\r"),
                    other => break other,
                }
            };
            drop(console);
            match reason {
                StopReason::PowerOff => {
                    eprintln!("\n[sharpnessvm] guest powered off");
                    Ok(0)
                }
                StopReason::Reset => unreachable!(),
                StopReason::DebugExit(c) => Ok(c),
                StopReason::HostRequest => Ok(0),
                StopReason::Error(e) => bail!("VM stopped: {e}"),
            }
        }
    }
}

/// Hidden test hook (`--pointer-demo`): walks the pointer across the screen, clicks and scrolls, once a second.
fn pointer_demo_loop(delay: u64, pointer: devices::virtio::input::PointerInput, control: std::sync::Arc<devices::VmControl>) {
    std::thread::sleep(std::time::Duration::from_secs(delay));
    let mut step = 0u32;
    while !control.is_stopped() {
        step += 1;
        pointer.abs(step * 1000 % 32768, step * 3000 % 32768);
        pointer.buttons(1);
        pointer.buttons(0);
        pointer.wheel(1);
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}

/// Hidden test hook (`--screenshot`).
fn screenshot_loop(path: &std::path::Path, display: std::sync::Arc<dyn devices::display::Display>, control: std::sync::Arc<devices::VmControl>) {
    eprintln!("[sharpnessvm] screen: {}", display.accelerator().unwrap_or_else(|| "no 3D acceleration".into()));
    let (mut last, mut pixels) = (display.frame(), Vec::new());
    while !control.is_stopped() {
        std::thread::sleep(std::time::Duration::from_secs(1));
        let now = display.frame();
        let Some(scan) = display.scanout() else { continue };
        if let (Some(a), Some(b)) = (last, now) {
            if a != b {
                eprintln!("[sharpnessvm] {} frames/s at {}x{}", b - a, scan.mode.width, scan.mode.height);
            }
        }
        last = now;
        if scan.copy_packed(&mut pixels) {
            let _ = std::fs::write(path, bmp(scan.mode.width, scan.mode.height, &pixels));
        }
    }
}

/// A 32-bit top-down BMP of packed BGRX rows.
fn bmp(width: u32, height: u32, pixels: &[u8]) -> Vec<u8> {
    let mut b = b"BM".to_vec();
    for v in [54 + pixels.len() as u32, 0, 54, 40, width, (height as i32).wrapping_neg() as u32, 1 | 32 << 16, 0, pixels.len() as u32, 0, 0, 0, 0] {
        b.extend(v.to_le_bytes());
    }
    b.extend(pixels);
    b
}

/// Lets every machine incarnation (after guest resets) append to the same file.
struct SharedWriter(std::sync::Arc<std::sync::Mutex<std::fs::File>>);

impl std::io::Write for SharedWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.lock().unwrap().flush()
    }
}

fn default_firmware() -> Result<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())) {
        candidates.push(dir.join("sharpnessvm-fw.bin"));
    }
    candidates.push(PathBuf::from("crates/firmware/target/sharpnessvm-fw.bin"));
    candidates
        .into_iter()
        .find(|p| p.is_file())
        .context("firmware not found: pass --firmware, or build it with `cargo xtask` in crates/firmware")
}
