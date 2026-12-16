//! Disk snapshots of a VM: a named copy of every writable disk, taken with the VM off or paused,
//! and copied back on restore (with the VM off).
//!
//! Layout: `<vm dir>/snapshots/<id>/snapshot.toml` plus one `disk<N>.img` per saved disk. The toml
//! is written last, so a snapshot interrupted halfway is never listed (and is removed). Copies are
//! sparse: 1 MiB chunks that are all zeros are not written, so an empty 2 GiB disk takes almost no
//! space.
//!
//! Only disks are saved, not RAM: a snapshot taken while the VM runs is what the disk would hold
//! after a power cut at that moment (whatever Linux had not written yet is not in it).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::Vm;

pub const SNAPSHOTS_DIR: &str = "snapshots";
const INFO_FILE: &str = "snapshot.toml";
const CHUNK: usize = 1 << 20;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotDisk {
    /// The disk path as written in `vm.toml` when the snapshot was taken.
    pub source: PathBuf,
    /// File name inside the snapshot directory.
    pub file: String,
    pub size_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    /// Directory name under `snapshots/` (unique, sortable by time).
    #[serde(skip)]
    pub id: String,
    pub name: String,
    /// Local time, RFC 3339.
    pub created: String,
    /// The VM was running (and paused for the copy) when the snapshot was taken.
    #[serde(default)]
    pub taken_while_running: bool,
    pub disks: Vec<SnapshotDisk>,
}

impl Snapshot {
    /// `created` as "16/12/2026 19:30".
    pub fn created_display(&self) -> String {
        chrono::DateTime::parse_from_rfc3339(&self.created)
            .map(|t| t.format("%d/%m/%Y %H:%M").to_string())
            .unwrap_or_else(|_| self.created.clone())
    }
}

pub fn snapshots_dir(vm: &Vm) -> PathBuf {
    vm.dir.join(SNAPSHOTS_DIR)
}

fn validate_snapshot_name(name: &str) -> Result<()> {
    ensure!(!name.trim().is_empty(), "el nombre del snapshot no puede estar vacío");
    ensure!(name.chars().count() <= 80, "el nombre del snapshot es demasiado largo");
    ensure!(!name.chars().any(|c| c.is_control()), "el nombre del snapshot tiene caracteres no permitidos");
    Ok(())
}

/// Snapshots of `vm`, oldest first. Broken or half-written ones are skipped.
pub fn list(vm: &Vm) -> Vec<Snapshot> {
    let Ok(rd) = std::fs::read_dir(snapshots_dir(vm)) else { return vec![] };
    let mut out: Vec<Snapshot> = rd
        .flatten()
        .filter_map(|e| {
            let text = std::fs::read_to_string(e.path().join(INFO_FILE)).ok()?;
            let mut s: Snapshot = toml::from_str(&text).ok()?;
            s.id = e.file_name().to_string_lossy().into_owned();
            Some(s)
        })
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

fn snapshot_dir(vm: &Vm, id: &str) -> Result<PathBuf> {
    ensure!(!id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'), "snapshot inválido: {id:?}");
    let dir = snapshots_dir(vm).join(id);
    ensure!(dir.join(INFO_FILE).is_file(), "no existe el snapshot {id}");
    Ok(dir)
}

/// Copies every writable disk of `vm` into a new snapshot. The caller makes sure the guest is not
/// writing (VM off, or paused for the whole call). `progress` gets (bytes done, bytes total).
pub fn take(vm: &Vm, name: &str, taken_while_running: bool, progress: &mut dyn FnMut(u64, u64)) -> Result<Snapshot> {
    validate_snapshot_name(name)?;
    let disks: Vec<_> = vm.config.disks.iter().filter(|d| !d.read_only).collect();
    ensure!(!disks.is_empty(), "esta VM no tiene discos que se puedan guardar");
    let now = chrono::Local::now();
    let base = now.format("%Y%m%d-%H%M%S").to_string();
    let root = snapshots_dir(vm);
    std::fs::create_dir_all(&root).with_context(|| format!("creando {}", root.display()))?;
    // unique id, also for several snapshots within one second
    let (id, dir) = (0..)
        .map(|n| if n == 0 { base.clone() } else { format!("{base}-{n}") })
        .map(|id| (id.clone(), root.join(&id)))
        .find(|(_, d)| !d.exists())
        .unwrap();
    std::fs::create_dir(&dir).with_context(|| format!("creando {}", dir.display()))?;
    let result = (|| -> Result<Snapshot> {
        let sources: Vec<PathBuf> = disks.iter().map(|d| vm.resolve_disk(d)).collect();
        let mut total = 0;
        for p in &sources {
            total += std::fs::metadata(p).with_context(|| format!("no se encontró el disco {}", p.display()))?.len();
        }
        let mut done = 0;
        let mut saved = Vec::new();
        for (i, (d, src)) in disks.iter().zip(&sources).enumerate() {
            let file = format!("disk{i}.img");
            let size = copy_sparse(src, &dir.join(&file), &mut |n| progress(done + n, total))?;
            done += size;
            saved.push(SnapshotDisk { source: d.path.clone(), file, size_bytes: size });
        }
        let snap = Snapshot {
            id: id.clone(),
            name: name.trim().to_string(),
            created: now.to_rfc3339(),
            taken_while_running,
            disks: saved,
        };
        std::fs::write(dir.join(INFO_FILE), toml::to_string_pretty(&snap)?)?;
        Ok(snap)
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&dir);
    }
    result
}

/// Puts the disks back as they were in snapshot `id`. The VM must be off: if any of its disks is
/// open anywhere, this fails before anything is replaced.
///
/// Each disk is first copied next to its target (`<disk>.restoring`) and then swapped in with a
/// rename, so a failure halfway leaves every disk either fully old or fully restored.
pub fn restore(vm: &Vm, id: &str, progress: &mut dyn FnMut(u64, u64)) -> Result<()> {
    let dir = snapshot_dir(vm, id)?;
    let snap = list(vm).into_iter().find(|s| s.id == id).context("snapshot ilegible")?;
    let total: u64 = snap.disks.iter().map(|d| d.size_bytes).sum();
    let targets: Vec<PathBuf> = snap
        .disks
        .iter()
        .map(|d| if d.source.is_absolute() { d.source.clone() } else { vm.dir.join(&d.source) })
        .collect();
    // Fail before touching anything if a disk is open anywhere (a running VM, another program).
    for t in &targets {
        if t.exists() {
            let mut o = std::fs::OpenOptions::new();
            o.read(true);
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                o.share_mode(0); // exclusive: fails with a sharing violation if anyone has it open
            }
            o.open(t).with_context(|| format!("el disco {} está en uso (¿la VM está encendida?)", t.display()))?;
        }
    }
    let mut done = 0;
    let mut staged = Vec::new();
    let result = (|| -> Result<()> {
        for (d, t) in snap.disks.iter().zip(&targets) {
            let tmp = sibling(t, "restoring");
            let _ = std::fs::remove_file(&tmp);
            staged.push(tmp.clone());
            copy_sparse(&dir.join(&d.file), &tmp, &mut |n| progress(done + n, total))?;
            done += d.size_bytes;
        }
        for (tmp, t) in staged.iter().zip(&targets) {
            std::fs::rename(tmp, t).with_context(|| format!("reemplazando {}", t.display()))?;
        }
        Ok(())
    })();
    if result.is_err() {
        for tmp in &staged {
            let _ = std::fs::remove_file(tmp);
        }
    }
    result
}

pub fn delete(vm: &Vm, id: &str) -> Result<()> {
    let dir = snapshot_dir(vm, id)?;
    std::fs::remove_dir_all(&dir).with_context(|| format!("borrando {}", dir.display()))
}

/// Disk space the snapshot really uses (sparse files count only their allocated parts on
/// Windows; elsewhere this is the logical size).
pub fn used_bytes(vm: &Vm, snap: &Snapshot) -> u64 {
    let dir = snapshots_dir(vm).join(&snap.id);
    snap.disks.iter().map(|d| allocated_size(&dir.join(&d.file)).unwrap_or(d.size_bytes)).sum()
}

#[cfg(windows)]
fn allocated_size(p: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCompressedFileSizeW(name: *const u16, high: *mut u32) -> u32;
    }
    let w: Vec<u16> = p.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut high = 0u32;
    let low = unsafe { GetCompressedFileSizeW(w.as_ptr(), &mut high) };
    if low == u32::MAX && std::io::Error::last_os_error().raw_os_error() != Some(0) {
        return None;
    }
    Some(((high as u64) << 32) | low as u64)
}

#[cfg(not(windows))]
fn allocated_size(p: &Path) -> Option<u64> {
    std::fs::metadata(p).ok().map(|m| m.len())
}

fn sibling(p: &Path, ext: &str) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(".");
    s.push(ext);
    PathBuf::from(s)
}

/// Copies `src` to a new sparse file `dst` (must not exist), skipping all-zero chunks.
/// Returns the size; `progress` gets the bytes copied so far.
pub fn copy_sparse(src: &Path, dst: &Path, progress: &mut dyn FnMut(u64)) -> Result<u64> {
    let from = disk::RawImage::open(src, true).with_context(|| format!("abriendo {}", src.display()))?;
    let len = from.len();
    let to = disk::RawImage::create_sparse(dst, len).with_context(|| format!("creando {}", dst.display()))?;
    let mut buf = vec![0u8; CHUNK];
    let mut off = 0u64;
    while off < len {
        let n = (len - off).min(CHUNK as u64) as usize;
        read_full(&from, &mut buf[..n], off).with_context(|| format!("leyendo {}", src.display()))?;
        if buf[..n].iter().any(|&b| b != 0) {
            write_full(&to, &buf[..n], off).with_context(|| format!("escribiendo {}", dst.display()))?;
        }
        off += n as u64;
        if off % (64 << 20) == 0 || off == len {
            progress(off);
        }
    }
    to.flush()?;
    Ok(len)
}

fn read_full(img: &disk::RawImage, mut buf: &mut [u8], mut off: u64) -> Result<()> {
    while !buf.is_empty() {
        let n = img.read_at(buf, off)?;
        if n == 0 {
            bail!("el archivo terminó antes de lo esperado");
        }
        buf = &mut buf[n..];
        off += n as u64;
    }
    Ok(())
}

fn write_full(img: &disk::RawImage, mut buf: &[u8], mut off: u64) -> Result<()> {
    while !buf.is_empty() {
        let n = img.write_at(buf, off)?;
        if n == 0 {
            bail!("no se pudo escribir");
        }
        buf = &buf[n..];
        off += n as u64;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DiskEntry, Library, NewVm};

    fn vm_with_disks(tmp: &Path) -> Vm {
        let lib = Library::new(tmp);
        let mut vm = lib
            .create(NewVm { name: "v".into(), memory_mib: 256, cpus: 1, alpine_disk: false, disk_size_mib: 1024, resolution: None }, &mut |_| {})
            .unwrap();
        // a relative disk inside the VM dir, an absolute one outside, and a read-only one (not saved)
        disk::RawImage::create_sparse(vm.dir.join("a.img"), 8 << 20).unwrap();
        let outside = tmp.join("outside.img");
        disk::RawImage::create_sparse(&outside, 3 << 20).unwrap();
        disk::RawImage::create_sparse(vm.dir.join("ro.img"), 1 << 20).unwrap();
        vm.config.disks = vec![
            DiskEntry { path: "a.img".into(), read_only: false },
            DiskEntry { path: outside, read_only: false },
            DiskEntry { path: "ro.img".into(), read_only: true },
        ];
        vm.save().unwrap();
        vm
    }

    fn poke(p: &Path, off: u64, data: &[u8]) {
        let img = disk::RawImage::open(p, false).unwrap();
        write_full(&img, data, off).unwrap();
    }

    fn peek(p: &Path, off: u64, n: usize) -> Vec<u8> {
        let img = disk::RawImage::open(p, true).unwrap();
        let mut b = vec![0; n];
        read_full(&img, &mut b, off).unwrap();
        b
    }

    #[test]
    fn take_change_restore() {
        let tmp = tempfile::tempdir().unwrap();
        let vm = vm_with_disks(tmp.path());
        let a = vm.dir.join("a.img");
        let o = tmp.path().join("outside.img");
        poke(&a, 5 << 20, b"before");
        poke(&o, 100, b"outside-before");

        let mut last = (0, 0);
        let s = take(&vm, "  limpio  ", false, &mut |d, t| last = (d, t)).unwrap();
        assert_eq!(s.name, "limpio");
        assert_eq!(s.disks.len(), 2, "read-only disks are not saved");
        assert_eq!(last, ((8 + 3) << 20, (8 + 3) << 20));

        poke(&a, 5 << 20, b"AFTER!");
        poke(&a, 7 << 20, b"new data");
        poke(&o, 100, b"outside-AFTER!");
        let s2 = take(&vm, "cambiado", true, &mut |_, _| {}).unwrap();

        let listed = list(&vm);
        assert_eq!(listed.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["limpio", "cambiado"]);
        assert!(listed[1].taken_while_running);

        restore(&vm, &s.id, &mut |_, _| {}).unwrap();
        assert_eq!(peek(&a, 5 << 20, 6), b"before");
        assert_eq!(peek(&a, 7 << 20, 8), vec![0; 8], "data written after the snapshot is gone");
        assert_eq!(peek(&o, 100, 14), b"outside-before");
        assert_eq!(std::fs::metadata(&a).unwrap().len(), 8 << 20);
        assert!(!sibling(&a, "restoring").exists());

        restore(&vm, &s2.id, &mut |_, _| {}).unwrap();
        assert_eq!(peek(&a, 7 << 20, 8), b"new data");

        delete(&vm, &s.id).unwrap();
        assert_eq!(list(&vm).len(), 1);
        assert!(delete(&vm, &s.id).is_err());
        assert!(delete(&vm, "..").is_err());
        assert!(restore(&vm, "nope", &mut |_, _| {}).is_err());
    }

    #[test]
    fn sparse_copy_uses_little_space() {
        let tmp = tempfile::tempdir().unwrap();
        let vm = vm_with_disks(tmp.path());
        poke(&vm.dir.join("a.img"), 0, &[1u8; 4096]);
        let s = take(&vm, "x", false, &mut |_, _| {}).unwrap();
        let used = used_bytes(&vm, &s);
        assert!(used < 4 << 20, "snapshot of 11 MiB of mostly zeros uses {used} bytes");
    }

    #[test]
    fn restore_refuses_a_disk_in_use_and_changes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let vm = vm_with_disks(tmp.path());
        let a = vm.dir.join("a.img");
        poke(&a, 0, b"old");
        let s = take(&vm, "x", false, &mut |_, _| {}).unwrap();
        poke(&a, 0, b"new");
        // the disk opened exactly like a running VM opens it
        #[cfg(windows)]
        {
            let busy = devices::virtio::blk::FileBackend::open(&a, false, 2).unwrap();
            assert!(restore(&vm, &s.id, &mut |_, _| {}).is_err());
            // and a snapshot can still be taken while it is open (the VM paused)
            take(&vm, "while open", true, &mut |_, _| {}).unwrap();
            drop(busy);
            assert_eq!(peek(&a, 0, 3), b"new");
        }
        restore(&vm, &s.id, &mut |_, _| {}).unwrap();
        assert_eq!(peek(&a, 0, 3), b"old");
    }

    #[test]
    fn names_are_checked_and_failed_snapshots_leave_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let mut vm = vm_with_disks(tmp.path());
        assert!(take(&vm, "   ", false, &mut |_, _| {}).is_err());
        assert!(take(&vm, "a\nb", false, &mut |_, _| {}).is_err());
        vm.config.disks[0].path = "missing.img".into();
        assert!(take(&vm, "x", false, &mut |_, _| {}).is_err());
        assert!(list(&vm).is_empty());
        assert_eq!(std::fs::read_dir(snapshots_dir(&vm)).unwrap().count(), 0);
    }
}
