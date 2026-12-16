use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use disk::{BootDiskSpec, create_boot_disk, fetch_alpine, list_esp};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "sharpnessvm-disk",
    about = "Create and inspect SharpnessVM raw disks"
)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Create {
        #[arg(long, default_value = "2G", value_parser = parse_size)]
        size: u64,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        kernel: Option<PathBuf>,
        #[arg(long)]
        initrd: Option<PathBuf>,
        #[arg(long, default_value = "")]
        cmdline: String,
        #[arg(long, default_value_t = 256)]
        esp_mib: u64,
        #[arg(long)]
        no_linux_partition: bool,
    },
    FetchAlpine {
        #[arg(long)]
        version: Option<String>,
    },
    AlpineImage {
        #[arg(long)]
        out: PathBuf,
        #[arg(long, default_value = "2G", value_parser = parse_size)]
        size: u64,
        #[arg(long)]
        version: Option<String>,
        /// Kernel command line (default: Alpine's diskless init with a serial login).
        #[arg(long)]
        cmdline: Option<String>,
    },
    Ls {
        image: PathBuf,
        path: Option<String>,
    },
}

fn parse_size(input: &str) -> std::result::Result<u64, String> {
    let s = input.trim();
    let (digits, multiplier) = match s.chars().last().map(|c| c.to_ascii_uppercase()) {
        Some('K') => (&s[..s.len() - 1], 1024u64),
        Some('M') => (&s[..s.len() - 1], 1024u64.pow(2)),
        Some('G') => (&s[..s.len() - 1], 1024u64.pow(3)),
        Some('T') => (&s[..s.len() - 1], 1024u64.pow(4)),
        _ => (s, 1),
    };
    digits
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(multiplier))
        .ok_or_else(|| format!("invalid size: {input}"))
}

/// Alpine diskless boot: the initramfs mounts the ESP (vda1), loads the kernel modules
/// from `modloop-virt` on it and starts OpenRC with a login prompt on the serial console.
const ALPINE_CMDLINE: &str = "console=ttyS0,115200 modules=loop,squashfs,sd-mod,vfat,virtio_pci,virtio_blk alpine_dev=vda1:vfat modloop=/alpine/modloop-virt";

fn main() -> Result<()> {
    match Args::parse().command {
        Command::Create {
            size,
            out,
            kernel,
            initrd,
            cmdline,
            esp_mib,
            no_linux_partition,
        } => {
            let mut spec = BootDiskSpec::new(out, size);
            spec.esp_size_bytes = esp_mib
                .checked_mul(1024 * 1024)
                .context("ESP size overflow")?;
            spec.kernel = kernel;
            spec.initrd = initrd;
            spec.cmdline = cmdline;
            spec.linux_partition = !no_linux_partition;
            create_boot_disk(&spec)?;
        }
        Command::FetchAlpine { version } => {
            let dir = fetch_alpine("guest/alpine", version.as_deref())?;
            println!("Alpine netboot files cached in {}", dir.display());
        }
        Command::AlpineImage { out, size, version, cmdline } => {
            let dir = fetch_alpine("guest/alpine", version.as_deref())?;
            let mut spec = BootDiskSpec::new(out, size);
            spec.kernel = Some(dir.join("vmlinuz-virt"));
            spec.initrd = Some(dir.join("initramfs-virt"));
            spec.modloop = Some(dir.join("modloop-virt"));
            spec.cmdline = cmdline.unwrap_or_else(|| ALPINE_CMDLINE.into());
            create_boot_disk(&spec)?;
        }
        Command::Ls { image, path } => {
            for (name, size, dir) in list_esp(image, path.as_deref().unwrap_or(""))? {
                println!(
                    "{}\t{}\t{}",
                    if dir { "<DIR>" } else { "     " },
                    size,
                    name
                );
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_disk_sizes() {
        assert_eq!(parse_size("2G").unwrap(), 2 * 1024u64.pow(3));
        assert_eq!(parse_size("512").unwrap(), 512);
        assert!(parse_size("nope").is_err());
    }
}
