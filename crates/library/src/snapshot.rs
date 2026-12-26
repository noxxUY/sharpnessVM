//! Disk snapshots of a VM: a named copy of every writable disk, taken with the VM off or paused,
//! and copied back on restore (with the VM off).
//!
//! Layout: `<vm dir>/snapshots/<id>/snapshot.toml` plus one `disk<N>.img` per saved disk. The toml
//! is written last, and the directory is called `.new-<id>` until then, so a snapshot interrupted
//! halfway is never listed (and is removed). Copies are sparse: 1 MiB chunks that are all zeros are not written, so an empty 2 GiB disk takes almost no
//! space.
//!
//! Only disks are saved, not RAM: a snapshot taken while the VM runs is what the disk would hold
//! after a power cut at that moment (whatever Linux had not written yet is not in it).

use i18n::{app::tr, trf};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::{Vm, delete_dir, is_leftover, move_patiently, staging_dir, write_atomic};

pub const SNAPSHOTS_DIR: &str = "snapshots";
const INFO_FILE: &str = "snapshot.toml";
/// In the VM directory while the disks are being replaced; holds the id of the snapshot.
const PENDING_FILE: &str = "restore.pending";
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
    ensure!(!name.trim().is_empty(), tr("el nombre del snapshot no puede estar vacío"));
    ensure!(name.chars().count() <= 80, tr("el nombre del snapshot es demasiado largo"));
    ensure!(!name.chars().any(|c| c.is_control()), tr("el nombre del snapshot tiene caracteres no permitidos"));
    Ok(())
}

/// Snapshots of `vm`, oldest first. Broken or half-written ones are skipped.
pub fn list(vm: &Vm) -> Vec<Snapshot> {
    let Ok(rd) = std::fs::read_dir(snapshots_dir(vm)) else {
        return vec![];
    };
    let mut out: Vec<Snapshot> = rd
        .flatten()
        .filter(|e| !is_leftover(&e.file_name().to_string_lossy()))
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
    ensure!(!id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'), "{}", trf!("snapshot inválido: {}", format!("{:?}", id)));
    let dir = snapshots_dir(vm).join(id);
    ensure!(dir.join(INFO_FILE).is_file(), "{}", trf!("no existe el snapshot {}", id));
    Ok(dir)
}

/// Copies every writable disk of `vm` into a new snapshot. The caller makes sure the guest is not
/// writing (VM off, or paused for the whole call). `progress` gets (bytes done, bytes total).
pub fn take(vm: &Vm, name: &str, taken_while_running: bool, progress: &mut dyn FnMut(u64, u64)) -> Result<Snapshot> {
    validate_snapshot_name(name)?;
    let disks: Vec<_> = vm.config.disks.iter().filter(|d| !d.read_only && d.bus != crate::DiskBus::Cdrom).collect();
    ensure!(!disks.is_empty(), tr("esta VM no tiene discos que se puedan guardar"));
    let now = chrono::Local::now();
    let base = now.format("%Y%m%d-%H%M%S").to_string();
    let root = snapshots_dir(vm);
    std::fs::create_dir_all(&root).with_context(|| trf!("creando {}", root.display()))?;
    // unique id, also for several snapshots within one second
    let (id, dir) = (0..)
        .map(|n| if n == 0 { base.clone() } else { format!("{base}-{n}") })
        .map(|id| (id.clone(), root.join(&id)))
        .find(|(_, d)| !d.exists())
        .unwrap();
    let (staging, busy) = staging_dir(&root, &id)?;
    let result = (|| -> Result<Snapshot> {
        let sources: Vec<PathBuf> = disks.iter().map(|d| vm.resolve_disk(d)).collect();
        let mut total = 0;
        for p in &sources {
            total += std::fs::metadata(p).with_context(|| trf!("no se encontró el disco {}", p.display()))?.len();
        }
        let mut done = 0;
        let mut saved = Vec::new();
        for (i, (d, src)) in disks.iter().zip(&sources).enumerate() {
            let file = format!("disk{i}.img");
            let size = copy_sparse(src, &staging.join(&file), &mut |n| progress(done + n, total))?;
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
        write_atomic(&staging.join(INFO_FILE), toml::to_string_pretty(&snap)?.as_bytes())?;
        drop(busy);
        move_patiently(&staging, &dir).with_context(|| trf!("creando {}", dir.display()))?;
        Ok(snap)
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    result
}

/// Puts the disks back as they were in snapshot `id`. The VM must be off: if any of its disks is
/// open anywhere, this fails before anything is replaced.
///
/// Each disk is first copied next to its target (`<disk>.restoring`) and then swapped in with a
/// rename, so a failure halfway leaves every disk either fully old or fully restored. If that leaves
/// some of each, [`check_whole`] fails until a restore gets to its end.
pub fn restore(vm: &Vm, id: &str, progress: &mut dyn FnMut(u64, u64)) -> Result<()> {
    let dir = snapshot_dir(vm, id)?;
    let snap = list(vm).into_iter().find(|s| s.id == id).context(tr("snapshot ilegible"))?;
    let total: u64 = snap.disks.iter().map(|d| d.size_bytes).sum();
    let targets: Vec<PathBuf> = snap
        .disks
        .iter()
        .map(|d| if d.source.is_absolute() { d.source.clone() } else { vm.dir.join(&d.source) })
        .collect();
    // The list comes from a file next to the VM: it must not reach a disk that belongs to another one by now.
    let own: Vec<PathBuf> = vm.config.disks.iter().filter(|d| d.bus != crate::DiskBus::Cdrom).map(|d| vm.resolve_disk(d)).collect();
    for (d, t) in snap.disks.iter().zip(&targets) {
        ensure!(own.contains(t), "{}", trf!("{} ya no es un disco de esta máquina: agregalo en la configuración para restaurar", t.display()));
        ensure!(Path::new(&d.file).file_name() == Some(d.file.as_ref()), "{}", trf!("snapshot inválido: {}", format!("{:?}", d.file)));
    }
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
            let file = o.open(t);
            #[cfg(unix)]
            let file = file.and_then(|f| Ok(f.try_lock()?)); // a running VM has it locked
            file.with_context(|| trf!("el disco {} está en uso (¿la VM está encendida?)", t.display()))?;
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
        let pending = vm.dir.join(PENDING_FILE);
        write_atomic(&pending, id.as_bytes())?;
        for (i, (tmp, t)) in staged.iter().zip(&targets).enumerate() {
            if let Err(e) = move_patiently(tmp, t) {
                if i == 0 {
                    let _ = std::fs::remove_file(&pending); // all the disks are still the old ones
                }
                return Err(e).with_context(|| trf!("reemplazando {}", t.display()));
            }
        }
        std::fs::remove_file(&pending)?;
        Ok(())
    })();
    if result.is_err() {
        for tmp in &staged {
            let _ = std::fs::remove_file(tmp);
        }
    }
    result
}

/// Fails if a restore ended halfway: some disks are from the snapshot and some are not, and a system that uses several
/// must not start like that.
pub fn check_whole(vm: &Vm) -> Result<()> {
    match std::fs::read_to_string(vm.dir.join(PENDING_FILE)) {
        Ok(id) => bail!("{}", trf!("la restauración del snapshot {} quedó a medias: restauralo de nuevo para que todos los discos sean del mismo momento", id)),
        Err(_) => Ok(()),
    }
}

/// Deletes the copies of a restore that died before it used them.
pub(crate) fn remove_staged(vm: &Vm) {
    for d in vm.config.disks.iter().filter(|d| !d.read_only && d.bus != crate::DiskBus::Cdrom) {
        let _ = std::fs::remove_file(sibling(&vm.resolve_disk(d), "restoring"));
    }
}

pub fn delete(vm: &Vm, id: &str) -> Result<()> {
    snapshot_dir(vm, id)?;
    delete_dir(&snapshots_dir(vm), id)
}

/// Disk space the snapshot really uses (sparse files count only their allocated parts on
/// Windows; elsewhere this is the logical size).
pub fn used_bytes(vm: &Vm, snap: &Snapshot) -> u64 {
    let dir = snapshots_dir(vm).join(&snap.id);
    snap.disks.iter().map(|d| allocated_size(&dir.join(&d.file)).unwrap_or(d.size_bytes)).sum()
}

/// Space the file takes on disk (sparse files take less than their size).
#[cfg(windows)]
pub fn allocated_size(p: &Path) -> Option<u64> {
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
pub fn allocated_size(p: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(p).ok().map(|m| m.blocks() * 512)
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
    let from = disk::RawImage::open(src, true).with_context(|| trf!("abriendo {}", src.display()))?;
    let len = from.len();
    let to = disk::RawImage::create_sparse(dst, len).with_context(|| trf!("creando {}", dst.display()))?;
    let mut buf = vec![0u8; CHUNK];
    let ranges = from.allocated_ranges().with_context(|| trf!("consultando bloques asignados de {}", src.display()))?;
    let mut next_progress = 64 << 20;
    let mut reported = 0;
    let report_until = |limit: u64, progress: &mut dyn FnMut(u64), next: &mut u64, last: &mut u64| {
        while *next <= limit {
            progress(*next);
            *last = *next;
            let Some(value) = next.checked_add(64 << 20) else {
                break;
            };
            *next = value;
        }
    };
    for range in ranges {
        report_until(range.start, progress, &mut next_progress, &mut reported);
        let mut off = range.start;
        while off < range.end {
            let to_boundary = CHUNK as u64 - off % CHUNK as u64;
            let n = (range.end - off).min(CHUNK as u64).min(to_boundary) as usize;
            read_full(&from, &mut buf[..n], off).with_context(|| trf!("leyendo {}", src.display()))?;
            if !is_zero(&buf[..n]) {
                write_full(&to, &buf[..n], off).with_context(|| trf!("escribiendo {}", dst.display()))?;
            }
            off += n as u64;
            report_until(off, progress, &mut next_progress, &mut reported);
        }
    }
    report_until(len, progress, &mut next_progress, &mut reported);
    if len == 0 || reported != len {
        progress(len);
    }
    to.flush()?;
    Ok(len)
}

fn is_zero(bytes: &[u8]) -> bool {
    bytes.chunks(4096).all(|chunk| chunk.iter().fold(0u8, |acc, &b| acc | b) == 0)
}

fn read_full(img: &disk::RawImage, mut buf: &mut [u8], mut off: u64) -> Result<()> {
    while !buf.is_empty() {
        let n = img.read_at(buf, off)?;
        if n == 0 {
            bail!(tr("el archivo terminó antes de lo esperado"));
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
            bail!(tr("no se pudo escribir"));
        }
        buf = &buf[n..];
        off += n as u64;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DiskEntry, Library, NewVm, Source};

    fn vm_with_disks(tmp: &Path) -> Vm {
        let lib = Library::new(tmp);
        let mut vm = lib
            .create(NewVm { name: "v".into(), memory_mib: 256, cpus: 1, source: Source::Empty, disk_size_mib: 1024, resolution: None, gpu: false }, &mut |_| {})
            .unwrap();
        // a relative disk inside the VM dir, an absolute one outside, and a read-only one (not saved)
        disk::RawImage::create_sparse(vm.dir.join("a.img"), 8 << 20).unwrap();
        let outside = tmp.join("outside.img");
        disk::RawImage::create_sparse(&outside, 3 << 20).unwrap();
        disk::RawImage::create_sparse(vm.dir.join("ro.img"), 1 << 20).unwrap();
        vm.config.disks = vec![
            DiskEntry { path: "a.img".into(), read_only: false, bus: Default::default(), connected: true },
            DiskEntry { path: outside, read_only: false, bus: Default::default(), connected: true },
            DiskEntry { path: "ro.img".into(), read_only: true, bus: Default::default(), connected: true },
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
    fn restore_leaves_disks_of_other_vms_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let mut vm = vm_with_disks(tmp.path());
        let outside = tmp.path().join("outside.img");
        poke(&outside, 0, b"mine");
        let s = take(&vm, "x", false, &mut |_, _| {}).unwrap();
        vm.config.disks.remove(1); // and now another VM has it
        poke(&outside, 0, b"hers");
        poke(&vm.dir.join("a.img"), 0, b"new");
        assert!(restore(&vm, &s.id, &mut |_, _| {}).is_err());
        assert_eq!(peek(&outside, 0, 4), b"hers");
        assert_eq!(peek(&vm.dir.join("a.img"), 0, 3), b"new");
    }

    #[test]
    fn a_restore_that_died_halfway_is_noticed_and_can_be_repeated() {
        let tmp = tempfile::tempdir().unwrap();
        let vm = vm_with_disks(tmp.path());
        let s = take(&vm, "x", false, &mut |_, _| {}).unwrap();
        check_whole(&vm).unwrap();
        std::fs::write(vm.dir.join(PENDING_FILE), &s.id).unwrap();
        let staged = sibling(&tmp.path().join("outside.img"), "restoring");
        std::fs::write(&staged, "half").unwrap();
        assert!(check_whole(&vm).unwrap_err().to_string().contains(&s.id));
        restore(&vm, &s.id, &mut |_, _| {}).unwrap();
        check_whole(&vm).unwrap();
        assert!(!staged.exists());
    }

    #[test]
    fn a_half_made_snapshot_is_not_listed_and_goes_away() {
        let tmp = tempfile::tempdir().unwrap();
        let vm = vm_with_disks(tmp.path());
        let s = take(&vm, "x", false, &mut |_, _| {}).unwrap();
        let half = snapshots_dir(&vm).join(".new-20260101-000000");
        std::fs::create_dir(&half).unwrap();
        std::fs::copy(snapshots_dir(&vm).join(&s.id).join(INFO_FILE), half.join(INFO_FILE)).unwrap();
        assert_eq!(list(&vm).len(), 1);
        Library::new(tmp.path()).remove_leftovers();
        assert!(!half.exists());
        assert_eq!(list(&vm).len(), 1);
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
    fn sparse_copy_keeps_unflushed_allocations_and_last_partial_block() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("source.img");
        let dst = tmp.path().join("copy.img");
        let len = (3 * CHUNK + 37) as u64;
        let image = disk::RawImage::create_sparse(&src, len).unwrap();
        image.write_at(b"unflushed data", (CHUNK - 5) as u64).unwrap();
        image.write_at(b"last bytes", len - 10).unwrap();
        let mut progress = Vec::new();
        assert_eq!(copy_sparse(&src, &dst, &mut |n| progress.push(n)).unwrap(), len);
        let mut expected = vec![0; len as usize];
        expected[CHUNK - 5..CHUNK - 5 + 14].copy_from_slice(b"unflushed data");
        expected[len as usize - 10..].copy_from_slice(b"last bytes");
        let copy = disk::RawImage::open(&dst, true).unwrap();
        let mut actual = vec![0; len as usize];
        read_full(&copy, &mut actual, 0).unwrap();
        assert_eq!(actual, expected);
        assert_eq!(progress, [len]);
    }

    #[cfg(windows)]
    #[test]
    fn sparse_copy_keeps_unflushed_compressed_file_data() {
        use std::os::windows::io::AsRawHandle;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn DeviceIoControl(
                device: *mut std::ffi::c_void,
                control: u32,
                input: *const std::ffi::c_void,
                input_len: u32,
                output: *mut std::ffi::c_void,
                output_len: u32,
                returned: *mut u32,
                overlapped: *mut std::ffi::c_void,
            ) -> i32;
        }

        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("compressed.img");
        let dst = tmp.path().join("compressed-copy.img");
        let mut file = std::fs::File::create(&src).unwrap();
        file.set_len(1 << 20).unwrap();
        let format = 1u16;
        let mut returned = 0;
        let ok = unsafe {
            DeviceIoControl(
                file.as_raw_handle() as _,
                639040,
                (&format as *const u16).cast(),
                size_of::<u16>() as u32,
                std::ptr::null_mut(),
                0,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            eprintln!("skipped: this volume does not support NTFS file compression");
            return;
        }
        use std::io::{Seek, SeekFrom, Write};
        file.seek(SeekFrom::Start(512 * 1024)).unwrap();
        file.write_all(b"written without flushing").unwrap();
        drop(file);
        copy_sparse(&src, &dst, &mut |_| {}).unwrap();
        assert_eq!(std::fs::read(&src).unwrap(), std::fs::read(&dst).unwrap());
    }

    #[test]
    fn sparse_copy_reports_holes_and_handles_empty_files() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("holes.img");
        let dst = tmp.path().join("holes-copy.img");
        disk::RawImage::create_sparse(&src, 130 << 20).unwrap();
        let mut progress = Vec::new();
        copy_sparse(&src, &dst, &mut |n| progress.push(n)).unwrap();
        assert_eq!(progress, [64 << 20, 128 << 20, 130 << 20]);

        let empty = tmp.path().join("empty.img");
        let empty_copy = tmp.path().join("empty-copy.img");
        disk::RawImage::create_sparse(&empty, 0).unwrap();
        let mut empty_progress = Vec::new();
        copy_sparse(&empty, &empty_copy, &mut |n| empty_progress.push(n)).unwrap();
        assert_eq!(empty_progress, [0]);
    }

    #[test]
    fn sparse_copy_handles_many_allocated_ranges() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("many.img");
        let dst = tmp.path().join("many-copy.img");
        let image = disk::RawImage::create_sparse(&src, 3 << 20).unwrap();
        for i in 0..300u64 {
            image.write_at(&[i as u8], i * 8192).unwrap();
        }
        copy_sparse(&src, &dst, &mut |_| {}).unwrap();
        let copy = disk::RawImage::open(&dst, true).unwrap();
        for i in 0..300u64 {
            let mut b = [0];
            copy.read_at(&mut b, i * 8192).unwrap();
            assert_eq!(b[0], i as u8);
        }
    }

    #[test]
    fn sparse_copy_reads_non_sparse_sources() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("plain.img");
        let dst = tmp.path().join("plain-copy.img");
        let mut file = std::fs::File::create(&src).unwrap();
        use std::io::{Seek, SeekFrom, Write};
        file.set_len(2 * CHUNK as u64 + 19).unwrap();
        file.seek(SeekFrom::Start(CHUNK as u64 + 17)).unwrap();
        file.write_all(b"ordinary file contents").unwrap();
        drop(file);
        copy_sparse(&src, &dst, &mut |_| {}).unwrap();
        assert_eq!(std::fs::read(&src).unwrap(), std::fs::read(&dst).unwrap());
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
