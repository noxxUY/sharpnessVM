//! Builds the firmware ELF and converts it into the flat ROM image.
//!
//! Usage (from crates/firmware): `cargo xtask [--debug]`
use std::path::PathBuf;
use std::process::Command;

const ROM_SIZE: usize = 2 * 1024 * 1024;
const ROM_BASE: u64 = 0x1_0000_0000 - ROM_SIZE as u64;

fn u16le(b: &[u8], o: usize) -> u16 { u16::from_le_bytes(b[o..o + 2].try_into().unwrap()) }
fn u32le(b: &[u8], o: usize) -> u32 { u32::from_le_bytes(b[o..o + 4].try_into().unwrap()) }
fn u64le(b: &[u8], o: usize) -> u64 { u64::from_le_bytes(b[o..o + 8].try_into().unwrap()) }

/// `cargo xtask mkdisk <out.img> <size_mib> <host_file>=<esp_path> ...`
fn mkdisk(args: &[String]) {
    let out = &args[0];
    let mib: usize = args[1].parse().expect("size in MiB");
    let owned: Vec<(String, Vec<u8>)> = args[2..]
        .iter()
        .map(|a| {
            let (src, dst) = a.split_once('=').expect("expected host_file=esp_path");
            (dst.to_string(), std::fs::read(src).unwrap_or_else(|e| panic!("{src}: {e}")))
        })
        .collect();
    let files: Vec<(&str, &[u8])> = owned.iter().map(|(d, b)| (d.as_str(), b.as_slice())).collect();
    std::fs::write(out, fwcore::mkdisk::build_disk(&files, mib)).unwrap();
    println!("wrote {out} ({mib} MiB, {} files)", files.len());
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.first().map(String::as_str) == Some("mkdisk") {
        return mkdisk(&argv[1..]);
    }
    let debug = std::env::args().any(|a| a == "--debug");
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf();
    let mut cmd = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    cmd.current_dir(&root).args(["build", "-p", "sharpnessvm-fw", "--target", "x86_64-unknown-none"]);
    if !debug {
        cmd.arg("--release");
    }
    // Shortcuts someone set for the other crates must not change what goes into the ROM.
    for (name, _) in std::env::vars().filter(|(n, _)| n.starts_with("CARGO_PROFILE_") || n.ends_with("RUSTFLAGS")) {
        cmd.env_remove(name);
    }
    assert!(cmd.status().expect("failed to run cargo").success(), "firmware build failed");
    let profile = if debug { "debug" } else { "release" };
    let elf_path = root.join("target/x86_64-unknown-none").join(profile).join("sharpnessvm-fw");
    let elf = std::fs::read(&elf_path).unwrap_or_else(|e| panic!("{}: {e}", elf_path.display()));
    assert!(&elf[0..4] == b"\x7fELF" && elf[4] == 2, "not an ELF64 file");

    let phoff = u64le(&elf, 0x20) as usize;
    let phentsize = u16le(&elf, 0x36) as usize;
    let phnum = u16le(&elf, 0x38) as usize;
    let mut rom = vec![0xFFu8; ROM_SIZE];
    let mut used = 0usize;
    for i in 0..phnum {
        let ph = phoff + i * phentsize;
        if u32le(&elf, ph) != 1 {
            continue; // PT_LOAD only
        }
        let off = u64le(&elf, ph + 8) as usize;
        let paddr = u64le(&elf, ph + 0x18);
        let filesz = u64le(&elf, ph + 0x20) as usize;
        if filesz == 0 {
            continue;
        }
        assert!(
            paddr >= ROM_BASE && paddr + filesz as u64 <= ROM_BASE + ROM_SIZE as u64,
            "segment at {paddr:#x} (+{filesz:#x}) is outside the ROM window"
        );
        let ro = (paddr - ROM_BASE) as usize;
        rom[ro..ro + filesz].copy_from_slice(&elf[off..off + filesz]);
        println!("segment paddr={paddr:#x} size={filesz:#x}");
        if ro + filesz < ROM_SIZE - 0x400 {
            used = used.max(ro + filesz);
        }
    }
    assert!(rom[ROM_SIZE - 16] == 0xE9, "reset vector is not a near jmp");
    let out = root.join("target/sharpnessvm-fw.bin");
    std::fs::create_dir_all(out.parent().unwrap()).unwrap();
    std::fs::write(&out, &rom).unwrap();
    println!("payload {used:#x} bytes; wrote {} ({} KiB)", out.display(), ROM_SIZE / 1024);
}
