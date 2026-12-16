use std::io::Read;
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
        /// Flat firmware ROM image (e.g. crates/firmware/target/sharpnessvm-fw.bin).
        #[arg(long)]
        firmware: PathBuf,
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
        /// Attach disks read-only.
        #[arg(long)]
        read_only: bool,
    },
    /// Check that Windows Hypervisor Platform is usable.
    Check,
}

fn parse_size(s: &str) -> Result<u64, String> {
    let s = s.trim();
    let (num, mult) = match s.chars().last() {
        Some('K' | 'k') => (&s[..s.len() - 1], 1u64 << 10),
        Some('M' | 'm') => (&s[..s.len() - 1], 1 << 20),
        Some('G' | 'g') => (&s[..s.len() - 1], 1 << 30),
        _ => (s, 1),
    };
    num.parse::<u64>().map(|n| n * mult).map_err(|e| format!("invalid size `{s}`: {e}"))
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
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
        Command::Run { firmware, mem, cpus, debugcon, boot_timeout, disks, read_only } => {
            let disks = disks
                .iter()
                .map(|p| {
                    let f = std::fs::OpenOptions::new()
                        .read(true)
                        .write(!read_only)
                        .open(p)
                        .with_context(|| format!("opening disk {}", p.display()))?;
                    Ok(vmm::DiskConfig { backend: std::sync::Arc::new(f), read_only })
                })
                .collect::<Result<Vec<_>>>()?;
            let rom = std::fs::read(&firmware).with_context(|| format!("reading {}", firmware.display()))?;
            let debugcon_out: Box<dyn std::io::Write + Send> = match debugcon {
                Some(p) => Box::new(std::fs::File::create(&p).with_context(|| format!("creating {}", p.display()))?),
                None => Box::new(std::io::sink()),
            };
            let whp = Whp::new()?;
            let machine = Machine::new(
                &whp,
                MachineConfig {
                    mem_bytes: mem,
                    cpus,
                    firmware: rom,
                    serial_out: Box::new(std::io::stdout()),
                    debugcon_out,
                    boot_timeout_ms: boot_timeout,
                    disks,
                },
            )?;
            let input = machine.serial_input();
            std::thread::spawn(move || {
                let mut buf = [0u8; 256];
                let mut stdin = std::io::stdin();
                while let Ok(n) = stdin.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    input.push(&buf[..n]);
                }
            });
            match machine.run() {
                StopReason::PowerOff => {
                    eprintln!("\n[sharpnessvm] guest powered off");
                    Ok(0)
                }
                StopReason::Reset => {
                    eprintln!("\n[sharpnessvm] guest requested reset (reboot not implemented yet)");
                    Ok(0)
                }
                StopReason::DebugExit(c) => Ok(c),
                StopReason::HostRequest => Ok(0),
                StopReason::Error(e) => bail!("VM stopped: {e}"),
            }
        }
    }
}
