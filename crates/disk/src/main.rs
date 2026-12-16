use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use disk::{
    BootDiskSpec, create_boot_disk, extract_alpine_iso, fetch_alpine, fetch_alpine_iso, list_esp,
};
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
        /// Extra boot menu entry with the same kernel and initrd: `NAME;TITLE;CMDLINE` (repeatable).
        #[arg(long = "entry", value_parser = parse_entry)]
        entries: Vec<disk::ExtraEntry>,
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
        /// Use the smaller Alpine netboot payload instead of the offline virt ISO.
        #[arg(long)]
        netboot: bool,
        /// Extra boot menu entry with the same kernel and initrd: `NAME;TITLE;CMDLINE` (repeatable).
        #[arg(long = "entry", value_parser = parse_entry)]
        entries: Vec<disk::ExtraEntry>,
    },
    Ls {
        image: PathBuf,
        path: Option<String>,
    },
    /// Copy a host file into the image's ESP (replaces an existing file).
    Put {
        image: PathBuf,
        /// Host file to copy.
        src: PathBuf,
        /// Destination path on the ESP, e.g. `\startup.nsh`.
        dest: String,
    },
}

fn parse_entry(s: &str) -> std::result::Result<disk::ExtraEntry, String> {
    let mut it = s.splitn(3, ';');
    match (it.next(), it.next(), it.next()) {
        (Some(n), Some(t), Some(c)) if !n.is_empty() => Ok(disk::ExtraEntry { name: n.into(), title: t.into(), cmdline: c.into() }),
        _ => Err(format!("expected NAME;TITLE;CMDLINE, got '{s}'")),
    }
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

/// ISO boot modules plus the ESP boot media used by SharpnessVM. The console goes to the screen
/// (`tty0`) and to COM1; the serial port is listed last so it stays `/dev/console`.
const ALPINE_CMDLINE: &str = "console=tty0 console=ttyS0,115200 modules=loop,squashfs,sd-mod,usb-storage,virtio_pci,virtio_blk quiet alpine_dev=vda1:vfat modloop=/alpine/modloop-virt";
const NETBOOT_CMDLINE: &str = "console=tty0 console=ttyS0,115200 modules=loop,squashfs,sd-mod,vfat,virtio_pci,virtio_blk alpine_dev=vda1:vfat modloop=/alpine/modloop-virt";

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
            entries,
        } => {
            let mut spec = BootDiskSpec::new(out, size);
            spec.esp_size_bytes = esp_mib
                .checked_mul(1024 * 1024)
                .context("ESP size overflow")?;
            spec.kernel = kernel;
            spec.initrd = initrd;
            spec.cmdline = cmdline;
            spec.linux_partition = !no_linux_partition;
            spec.extra_entries = entries;
            create_boot_disk(&spec)?;
        }
        Command::FetchAlpine { version } => {
            let dir = fetch_alpine("guest/alpine", version.as_deref())?;
            println!("Alpine netboot files cached in {}", dir.display());
        }
        Command::AlpineImage {
            out,
            size,
            version,
            cmdline,
            netboot,
            entries,
        } => {
            let mut spec = BootDiskSpec::new(out, size);
            if netboot {
                let dir = fetch_alpine("guest/alpine", version.as_deref())?;
                spec.kernel = Some(dir.join("vmlinuz-virt"));
                spec.initrd = Some(dir.join("initramfs-virt"));
                spec.modloop = Some(dir.join("modloop-virt"));
                spec.cmdline = cmdline.unwrap_or_else(|| NETBOOT_CMDLINE.into());
            } else {
                let iso = fetch_alpine_iso("guest/alpine", version.as_deref())?;
                let version_dir = iso.parent().context("ISO cache has no version directory")?;
                let root = extract_alpine_iso(&iso, version_dir.join("iso-root"))?;
                spec.kernel = Some(root.join("boot/vmlinuz-virt"));
                spec.initrd = Some(root.join("boot/initramfs-virt"));
                spec.modloop = Some(root.join("boot/modloop-virt"));
                spec.alpine_root = Some(root);
                spec.kernel_esp_path = "\\alpine\\vmlinuz-virt".into();
                spec.initrd_esp_path = "\\alpine\\initramfs-virt".into();
                spec.cmdline = cmdline.unwrap_or_else(|| ALPINE_CMDLINE.into());
            }
            spec.extra_entries = entries;
            create_boot_disk(&spec)?;
        }
        Command::Put { image, src, dest } => {
            let data = std::fs::read(&src).with_context(|| format!("reading {}", src.display()))?;
            disk::put_esp_file(&image, &dest, &data)?;
            println!("{} bytes -> {}", data.len(), dest);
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
