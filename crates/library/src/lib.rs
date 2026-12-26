//! VM definitions stored under `%USERPROFILE%\SharpnessVM\<name>\vm.toml`.

use std::path::{Path, PathBuf};

pub mod snapshot;
pub mod windows;

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use snapshot::copy_sparse;

pub const VM_FILE: &str = "vm.toml";
pub const FIRMWARE_FILE: &str = "sharpnessvm-fw.bin";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskEntry {
    /// Absolute, or relative to the VM directory.
    pub path: PathBuf,
    #[serde(default)]
    pub read_only: bool,
    /// How the VM sees it. Windows needs `sata` (it has no virtio drivers) and installs from a `cdrom`.
    #[serde(default, skip_serializing_if = "DiskBus::is_default")]
    pub bus: DiskBus,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiskBus {
    #[default]
    Virtio,
    Sata,
    /// A DVD drive; `path` is an ISO image, always read-only.
    Cdrom,
}

impl DiskBus {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmConfig {
    pub name: String,
    pub memory_mib: u64,
    pub cpus: u32,
    #[serde(default)]
    pub disks: Vec<DiskEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firmware: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot_timeout_ms: Option<u32>,
    /// Screen size as `"WIDTHxHEIGHT"`; absent = 1024x768.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<String>,
    /// 3D acceleration (virtio-gpu). The guest needs the `virtio-gpu` driver, so it is off unless asked for.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gpu: bool,
    /// Paravirtual clock and timers of Hyper-V. Only worth turning off for a guest that misbehaves with them.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub enlightenments: bool,
    /// Sound card, heard on this PC.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub sound: bool,
    /// Lets the guest run virtual machines of its own (WSL2, Docker). Not every PC can.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub nested: bool,
    #[serde(default, skip_serializing_if = "NetConfig::is_default")]
    pub net: NetConfig,
}

fn yes() -> bool {
    true
}

fn is_true(b: &bool) -> bool {
    *b
}

/// The network card of the VM: internet through NAT.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetConfig {
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Whether the VM may connect to the programs of this PC.
    #[serde(default = "yes")]
    pub host_access: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forwards: Vec<PortForward>,
}

impl Default for NetConfig {
    fn default() -> Self {
        Self { enabled: true, host_access: true, forwards: vec![] }
    }
}

impl NetConfig {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// TCP connections to `127.0.0.1:host` on this PC reach port `guest` of the VM.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortForward {
    pub host: u16,
    pub guest: u16,
}

impl VmConfig {
    /// The screen size of the VM (default 1024x768).
    pub fn resolution(&self) -> Result<(u32, u32)> {
        match &self.resolution {
            None => Ok(devices::edid::DEFAULT_RESOLUTION),
            Some(s) => {
                let (w, h) = devices::edid::parse_resolution(s).map_err(anyhow::Error::msg)?;
                devices::edid::check_resolution(w, h, devices::bochs::VRAM_SIZE).map_err(anyhow::Error::msg)?;
                Ok((w, h))
            }
        }
    }

    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into(), memory_mib: 1024, cpus: 1, disks: vec![], firmware: None, boot_timeout_ms: None, resolution: None, gpu: false, enlightenments: true, sound: true, nested: false, net: NetConfig::default() }
    }
}

/// A VM definition plus where it lives.
#[derive(Clone, Debug)]
pub struct Vm {
    pub dir: PathBuf,
    pub config: VmConfig,
}

impl Vm {
    pub fn resolve_disk(&self, d: &DiskEntry) -> PathBuf {
        if d.path.is_absolute() { d.path.clone() } else { self.dir.join(&d.path) }
    }

    pub fn firmware_path(&self) -> PathBuf {
        match &self.config.firmware {
            Some(p) if p.is_absolute() => p.clone(),
            Some(p) => self.dir.join(p),
            None => default_firmware_path(),
        }
    }

    pub fn save(&self) -> Result<()> {
        validate(&self.config)?;
        let text = toml::to_string_pretty(&self.config)?;
        write_atomic(&self.dir.join(VM_FILE), text.as_bytes()).with_context(|| format!("guardando en {}", self.dir.display()))
    }
}

/// Replaces `path` with `data`. After a crash or with a full disk the file has either the old contents or the new ones.
pub fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let result = std::fs::File::create(&tmp)
        .and_then(|mut f| {
            f.write_all(data)?;
            f.sync_all()
        })
        .and_then(|()| move_patiently(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// `std::fs::rename`, trying again for a moment: an antivirus that looks at a new file keeps it from being moved.
pub(crate) fn move_patiently(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut tries = 20;
    loop {
        match std::fs::rename(from, to) {
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && tries > 0 => tries -= 1,
            r => return r,
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// Directories that are being built or deleted. They get their real name when complete and lose it first when they go,
/// so a program that dies halfway leaves nothing that looks like a VM or a snapshot.
pub(crate) const NEW: &str = ".new-";
pub(crate) const TRASH: &str = ".trash-";

pub(crate) fn is_leftover(name: &str) -> bool {
    name.starts_with(NEW) || name.starts_with(TRASH)
}

/// An empty directory `.new-<name>` in `root`; one of an earlier attempt that died is replaced.
pub(crate) fn staging_dir(root: &Path, name: &str) -> Result<PathBuf> {
    let dir = root.join(format!("{NEW}{name}"));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).with_context(|| format!("borrando {}", dir.display()))?;
    }
    std::fs::create_dir_all(&dir).with_context(|| format!("creando {}", dir.display()))?;
    Ok(dir)
}

/// Deletes the directory `root/name`: all of it or, if anything in it is open, nothing.
pub(crate) fn delete_dir(root: &Path, name: &str) -> Result<()> {
    let (dir, trash) = (root.join(name), root.join(format!("{TRASH}{name}")));
    if trash.exists() {
        std::fs::remove_dir_all(&trash).with_context(|| format!("borrando {}", trash.display()))?;
    }
    move_patiently(&dir, &trash).with_context(|| format!("{} está en uso", dir.display()))?;
    // What cannot be deleted now goes with `Library::remove_leftovers`.
    let _ = std::fs::remove_dir_all(&trash);
    Ok(())
}

/// `sharpnessvm-fw.bin` next to the executable, else the dev build output of the firmware crate.
pub fn default_firmware_path() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let p = dir.join(FIRMWARE_FILE);
            if p.is_file() {
                return p;
            }
            // `target/debug/` or `target/release/` inside the workspace: look for the dev build.
            for anc in dir.ancestors().skip(1).take(4) {
                let p = anc.join("crates/firmware/target").join(FIRMWARE_FILE);
                if p.is_file() {
                    return p;
                }
            }
        }
    }
    PathBuf::from("crates/firmware/target").join(FIRMWARE_FILE)
}

/// `%USERPROFILE%\SharpnessVM` (override with the `SHARPNESSVM_HOME` environment variable).
pub fn default_root() -> PathBuf {
    if let Some(p) = std::env::var_os("SHARPNESSVM_HOME") {
        return PathBuf::from(p);
    }
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from);
    home.unwrap_or_else(|| PathBuf::from(".")).join("SharpnessVM")
}

fn validate(c: &VmConfig) -> Result<()> {
    validate_name(&c.name)?;
    ensure!(c.memory_mib >= 16, "la memoria mínima es 16 MiB");
    ensure!((1..=64).contains(&c.cpus), "la cantidad de CPUs tiene que estar entre 1 y 64");
    c.resolution()?;
    for (i, f) in c.net.forwards.iter().enumerate() {
        ensure!(f.host != 0 && f.guest != 0, "los puertos van de 1 a 65535");
        ensure!(!c.net.forwards[..i].iter().any(|g| g.host == f.host), "el puerto {} de esta PC está repetido", f.host);
    }
    Ok(())
}

pub fn validate_name(name: &str) -> Result<()> {
    let n = name.trim();
    ensure!(!n.is_empty(), "el nombre no puede estar vacío");
    ensure!(n == name, "el nombre no puede empezar ni terminar con espacios");
    ensure!(name.len() <= 64, "el nombre es demasiado largo");
    ensure!(!name.ends_with('.'), "el nombre no puede terminar en punto");
    let bad = |c: char| c.is_control() || "<>:\"/\\|?*".contains(c);
    ensure!(!name.chars().any(bad), "el nombre tiene caracteres no permitidos (< > : \" / \\ | ? *)");
    let upper = name.to_ascii_uppercase();
    let stem = upper.split('.').next().unwrap_or("");
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&stem)
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.as_bytes()[3].is_ascii_digit());
    ensure!(!reserved, "ese nombre está reservado por Windows");
    Ok(())
}

/// Options for [`Library::create`].
pub struct NewVm {
    pub name: String,
    pub memory_mib: u64,
    pub cpus: u32,
    pub source: Source,
    /// Size of the new disk; not used by `Source::Image` and `Source::Empty`.
    pub disk_size_mib: u64,
    /// Screen size, `None` = the default (1024x768).
    pub resolution: Option<(u32, u32)>,
    /// 3D acceleration, see [`VmConfig::gpu`].
    pub gpu: bool,
}

/// What a new VM starts with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// A disk with Alpine Linux ready to boot (downloaded the first time).
    Alpine,
    /// An empty SATA disk and the installer of Windows 11, see [`windows::write_answers_iso`].
    Windows { iso: PathBuf, unattended: bool },
    /// An empty disk and an installer.
    Iso(PathBuf),
    /// A raw disk image, used where it is.
    Image(PathBuf),
    /// No disks.
    Empty,
}

/// Refuses the formats of other programs: a disk here is a raw image.
pub fn check_disk_image(path: &Path) -> Result<()> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).with_context(|| format!("no se pudo abrir {}", path.display()))?;
    let mut head = [0; 0x44];
    let n = f.read(&mut head)?;
    let len = f.metadata()?.len();
    let other = [(&b"QFI\xfb"[..], 0, "QCOW2"), (b"vhdxfile", 0, "VHDX"), (b"KDMV", 0, "VMDK"), (b"# Disk Descriptor", 0, "VMDK"), (b"conectix", 0, "VHD"), (b"\x7f\x10\xda\xbe", 0x40, "VDI")];
    if let Some((_, _, format)) = other.iter().find(|(magic, at, _)| n >= at + magic.len() && head[*at..].starts_with(magic)) {
        bail!("{} es un disco {format}; solo se pueden usar imágenes crudas (.img, .raw)", path.display());
    }
    ensure!(len > 0 && len % 512 == 0, "{} no es una imagen de disco", path.display());
    Ok(())
}

pub struct Library {
    root: PathBuf,
}

impl Library {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn default_location() -> Self {
        Self::new(default_root())
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where downloaded Alpine files are cached.
    pub fn cache_dir(&self) -> PathBuf {
        self.root.join(".cache").join("alpine")
    }

    pub fn vm_dir(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    /// All VMs that have a readable `vm.toml`, sorted by name. Broken ones are skipped, see [`Library::broken`].
    pub fn list(&self) -> Vec<Vm> {
        let mut out: Vec<Vm> = self.dirs().filter_map(|d| self.load_dir(&d).ok()).collect();
        out.sort_by_key(|v| v.config.name.to_lowercase());
        out
    }

    /// Directories whose `vm.toml` cannot be used, and why.
    pub fn broken(&self) -> Vec<(String, String)> {
        let name = |d: &Path| d.file_name().unwrap_or_default().to_string_lossy().into_owned();
        self.dirs().filter_map(|d| Some((name(&d), format!("{:#}", self.load_dir(&d).err()?)))).collect()
    }

    fn dirs(&self) -> impl Iterator<Item = PathBuf> {
        let entries = std::fs::read_dir(&self.root).into_iter().flatten().flatten();
        entries.filter(|e| !is_leftover(&e.file_name().to_string_lossy())).map(|e| e.path()).filter(|d| d.join(VM_FILE).is_file())
    }

    /// Deletes what an operation that died halfway left behind. Only for the one program that manages the library, and
    /// before it starts any operation.
    pub fn remove_leftovers(&self) {
        let clean = |dir: &Path| {
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                if is_leftover(&e.file_name().to_string_lossy()) {
                    let _ = std::fs::remove_dir_all(e.path());
                }
            }
        };
        clean(&self.root);
        for vm in self.list() {
            clean(&snapshot::snapshots_dir(&vm));
            snapshot::remove_staged(&vm);
        }
    }

    /// The directory is what identifies a VM: a copy made in Explorer still says the old name inside, and acting on
    /// that name would reach the original.
    fn load_dir(&self, dir: &Path) -> Result<Vm> {
        let text = std::fs::read_to_string(dir.join(VM_FILE))?;
        let mut config: VmConfig = toml::from_str(&text).with_context(|| format!("{}", dir.display()))?;
        config.name = dir.file_name().context("la carpeta de la VM no tiene nombre")?.to_string_lossy().into_owned();
        Ok(Vm { dir: dir.to_path_buf(), config })
    }

    pub fn load(&self, name: &str) -> Result<Vm> {
        validate_name(name)?;
        self.load_dir(&self.vm_dir(name))
    }

    pub fn save(&self, vm: &Vm) -> Result<()> {
        vm.save()
    }

    /// Creates the VM directory with its disks (see [`Source`]) and `vm.toml`. `progress` receives status lines.
    pub fn create(&self, opts: NewVm, progress: &mut dyn FnMut(&str)) -> Result<Vm> {
        let mut config = VmConfig::new(opts.name.clone());
        config.memory_mib = opts.memory_mib;
        config.cpus = opts.cpus;
        config.resolution = opts.resolution.map(|(w, h)| format!("{w}x{h}"));
        config.gpu = opts.gpu;
        validate(&config)?;
        self.build(&opts.name, |dir| {
            let mut new_disk = |bus| -> Result<()> {
                ensure!((1..=8 << 20).contains(&opts.disk_size_mib), "el disco tiene que ser de entre 1 MiB y 8 TiB");
                progress("Creando el disco…");
                disk::RawImage::create_sparse(dir.join("disk0.img"), opts.disk_size_mib << 20)?;
                config.disks.push(DiskEntry { path: "disk0.img".into(), read_only: false, bus });
                Ok(())
            };
            let dvd = |path: PathBuf| DiskEntry { path, read_only: true, bus: DiskBus::Cdrom };
            match &opts.source {
                Source::Empty => {}
                Source::Alpine => {
                    ensure!(opts.disk_size_mib >= 512, "el disco tiene que ser de al menos 512 MiB");
                    progress("Descargando Alpine Linux (si hace falta)…");
                    let spec = disk::alpine_disk(self.cache_dir(), None, dir.join("disk0.img"), opts.disk_size_mib << 20)?;
                    progress("Creando el disco de arranque…");
                    disk::create_boot_disk(&spec)?;
                    config.disks.push(DiskEntry { path: "disk0.img".into(), read_only: false, bus: DiskBus::Virtio });
                }
                Source::Windows { iso, unattended } => {
                    windows::check_iso(iso)?;
                    ensure!(opts.disk_size_mib >= 52 << 10, "Windows 11 necesita un disco de al menos 52 GB");
                    new_disk(DiskBus::Sata)?;
                    windows::write_answers_iso(&dir.join("respuestas.iso"), *unattended)?;
                    config.disks.push(dvd(iso.clone()));
                    config.disks.push(dvd("respuestas.iso".into()));
                }
                Source::Iso(iso) => {
                    windows::check_iso(iso)?;
                    new_disk(DiskBus::Virtio)?;
                    config.disks.push(dvd(iso.clone()));
                }
                Source::Image(path) => {
                    check_disk_image(path)?;
                    config.disks.push(DiskEntry { path: path.clone(), read_only: false, bus: DiskBus::Virtio });
                }
            }
            Ok(config)
        })
    }

    /// Makes the VM `name`: `fill` puts its files in the directory it gets and returns the configuration.
    fn build(&self, name: &str, fill: impl FnOnce(&Path) -> Result<VmConfig>) -> Result<Vm> {
        let dir = self.vm_dir(name);
        ensure!(!dir.exists(), "ya existe una VM llamada «{name}»");
        let staging = staging_dir(&self.root, name)?;
        let result = fill(&staging).and_then(|config| {
            let mut vm = Vm { dir: staging.clone(), config };
            vm.save()?;
            move_patiently(&staging, &dir).with_context(|| format!("creando {}", dir.display()))?;
            vm.dir = dir;
            Ok(vm)
        });
        if result.is_err() {
            let _ = std::fs::remove_dir_all(&staging);
        }
        result
    }

    /// Saves `vm` under a new name, moving its directory. Disks given by absolute path stay where they are.
    pub fn rename(&self, vm: &Vm, name: &str) -> Result<Vm> {
        validate_name(name)?;
        let dir = self.vm_dir(name);
        // Changing only upper/lower case is the same directory on Windows.
        ensure!(!dir.exists() || name.eq_ignore_ascii_case(&vm.config.name), "ya existe una VM llamada «{name}»");
        let mut new = Vm { dir: vm.dir.clone(), config: vm.config.clone() };
        new.config.name = name.to_string();
        validate(&new.config)?;
        std::fs::rename(&vm.dir, &dir).with_context(|| format!("renombrando {}", vm.dir.display()))?;
        new.dir = dir;
        if let Err(e) = new.save() {
            let _ = std::fs::rename(&new.dir, &vm.dir);
            return Err(e);
        }
        Ok(new)
    }

    /// Copies `vm` (which must be off) under a new name. Its own disks are copied, wherever they are; DVDs and
    /// read-only disks outside its directory are shared. Snapshots stay with the original.
    pub fn duplicate(&self, vm: &Vm, name: &str, progress: &mut dyn FnMut(u64, u64)) -> Result<Vm> {
        validate_name(name)?;
        self.build(name, |dir| {
            let mut config = VmConfig { name: name.to_string(), ..vm.config.clone() };
            let mut copies = Vec::new();
            for (i, d) in vm.config.disks.iter().enumerate() {
                let src = vm.resolve_disk(d);
                if d.path.is_absolute() && (d.read_only || d.bus == DiskBus::Cdrom) {
                    continue;
                }
                let ext = src.extension().map_or("img".into(), |e| e.to_string_lossy().into_owned());
                let file = PathBuf::from(format!("disk{i}.{ext}"));
                let len = std::fs::metadata(&src).with_context(|| format!("no se encontró el disco {}", src.display()))?.len();
                config.disks[i].path = file.clone();
                copies.push((src, dir.join(file), len));
            }
            let total = copies.iter().map(|c| c.2).sum();
            let mut done = 0;
            for (src, dst, len) in copies {
                copy_sparse(&src, &dst, &mut |n| progress(done + n, total))?;
                done += len;
            }
            Ok(config)
        })
    }

    /// Adds an empty disk file of `mib` MiB to the VM's directory (not to its configuration).
    pub fn new_disk_file(vm: &Vm, file: &Path, mib: u64) -> Result<()> {
        disk::RawImage::create_sparse(vm.dir.join(file), mib << 20).with_context(|| format!("creando {}", file.display()))?;
        Ok(())
    }

    /// Deletes the VM directory with all its disks. Fails, without deleting anything, while the VM runs.
    pub fn delete(&self, name: &str) -> Result<()> {
        validate_name(name)?;
        let dir = self.vm_dir(name);
        ensure!(dir.join(VM_FILE).is_file(), "«{name}» no es una VM de SharpnessVM");
        delete_dir(&self.root, name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(name: &str) -> NewVm {
        NewVm { name: name.into(), memory_mib: 512, cpus: 2, source: Source::Empty, disk_size_mib: 1024, resolution: None, gpu: false }
    }

    #[test]
    fn create_list_load_delete() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = Library::new(tmp.path());
        assert!(lib.list().is_empty());
        lib.create(opts("beta"), &mut |_| {}).unwrap();
        lib.create(opts("Alfa"), &mut |_| {}).unwrap();
        let names: Vec<_> = lib.list().into_iter().map(|v| v.config.name).collect();
        assert_eq!(names, ["Alfa", "beta"]);
        let mut vm = lib.load("beta").unwrap();
        assert_eq!((vm.config.memory_mib, vm.config.cpus), (512, 2));
        vm.config.memory_mib = 2048;
        vm.config.disks.push(DiskEntry { path: "d.img".into(), read_only: true, bus: DiskBus::Cdrom });
        lib.save(&vm).unwrap();
        let again = lib.load("beta").unwrap();
        assert_eq!(again.config, vm.config);
        assert_eq!(again.resolve_disk(&again.config.disks[0]), tmp.path().join("beta").join("d.img"));
        lib.delete("beta").unwrap();
        assert_eq!(lib.list().len(), 1);
    }

    #[test]
    fn a_copied_folder_is_a_vm_of_its_own() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = Library::new(tmp.path());
        let a = lib.create(opts("a"), &mut |_| {}).unwrap();
        let copy = lib.vm_dir("a - copia");
        std::fs::create_dir(&copy).unwrap();
        std::fs::copy(a.dir.join(VM_FILE), copy.join(VM_FILE)).unwrap();
        let names: Vec<_> = lib.list().into_iter().map(|v| v.config.name).collect();
        assert_eq!(names, ["a", "a - copia"]);
        lib.delete("a - copia").unwrap();
        assert!(a.dir.is_dir() && !copy.exists());
    }

    #[test]
    fn what_a_killed_program_leaves_is_not_a_vm() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = Library::new(tmp.path());
        let a = lib.create(opts("a"), &mut |_| {}).unwrap();
        for name in [".new-b", ".trash-c"] {
            std::fs::create_dir(tmp.path().join(name)).unwrap();
            std::fs::copy(a.dir.join(VM_FILE), tmp.path().join(name).join(VM_FILE)).unwrap();
        }
        assert_eq!(lib.list().len(), 1);
        assert!(lib.broken().is_empty());
        lib.create(opts("b"), &mut |_| {}).unwrap();
        lib.remove_leftovers();
        let left: Vec<_> = std::fs::read_dir(tmp.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left, ["a", "b"]);
    }

    #[test]
    fn a_vm_in_use_is_not_deleted() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = Library::new(tmp.path());
        let a = lib.create(opts("a"), &mut |_| {}).unwrap();
        std::fs::write(a.dir.join("disk0.img"), "x").unwrap();
        // The engine always has its log open, even if all the disks are elsewhere.
        let log = std::fs::File::create(a.dir.join("engine.log")).unwrap();
        assert!(lib.delete("a").is_err());
        assert!(a.dir.join("disk0.img").is_file() && lib.load("a").is_ok());
        drop(log);
        lib.delete("a").unwrap();
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_failed_save_keeps_the_old_file() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("f.toml");
        write_atomic(&file, b"old").unwrap();
        // Something that cannot be replaced by a file, in the way of the temporary one.
        std::fs::create_dir(tmp.path().join("f.toml.tmp")).unwrap();
        assert!(write_atomic(&file, b"new").is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"old");
        std::fs::remove_dir(tmp.path().join("f.toml.tmp")).unwrap();
        write_atomic(&file, b"new").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"new");
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 1);
    }

    #[test]
    fn rename_moves_the_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = Library::new(tmp.path());
        let a = lib.create(opts("a"), &mut |_| {}).unwrap();
        lib.create(opts("b"), &mut |_| {}).unwrap();
        std::fs::write(a.dir.join("disk0.img"), "x").unwrap();
        assert!(lib.rename(&a, "b").is_err() && lib.rename(&a, "CON").is_err());
        let c = lib.rename(&a, "c").unwrap();
        assert!(c.dir.join("disk0.img").is_file() && !a.dir.exists());
        assert_eq!(lib.load("c").unwrap().config.name, "c");
        assert_eq!(lib.rename(&c, "C").unwrap().config.name, "C");
        assert_eq!(lib.list().len(), 2);
    }

    #[test]
    fn rejects_duplicates_and_bad_names() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = Library::new(tmp.path());
        lib.create(opts("x"), &mut |_| {}).unwrap();
        assert!(lib.create(opts("x"), &mut |_| {}).is_err());
        for bad in ["", " a", "a/b", "..", "CON", "com1", "a:b", "a."] {
            assert!(lib.create(opts(bad), &mut |_| {}).is_err(), "{bad:?}");
        }
        assert!(lib.delete("..").is_err());
        assert!(lib.delete("nope").is_err());
    }

    #[test]
    fn sources_and_duplicate() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = Library::new(tmp.path().join("lib"));
        let iso = tmp.path().join("w.iso");
        assert!(lib.create(NewVm { source: Source::Iso(iso.clone()), ..opts("no") }, &mut |_| {}).is_err());
        assert!(lib.list().is_empty() && !lib.vm_dir("no").exists());
        windows::write_answers_iso(&iso, false).unwrap();
        let windows = Source::Windows { iso: iso.clone(), unattended: true };
        assert!(lib.create(NewVm { source: windows.clone(), ..opts("chico") }, &mut |_| {}).is_err());
        let w = lib.create(NewVm { source: windows, disk_size_mib: 64 << 10, ..opts("w") }, &mut |_| {}).unwrap();
        let buses: Vec<_> = w.config.disks.iter().map(|d| d.bus).collect();
        assert_eq!(buses, [DiskBus::Sata, DiskBus::Cdrom, DiskBus::Cdrom]);
        assert!(w.dir.join("respuestas.iso").is_file());

        let img = tmp.path().join("d.img");
        std::fs::write(&img, [b"QFI\xfb".as_slice(), &[0; 508]].concat()).unwrap();
        assert!(check_disk_image(&img).unwrap_err().to_string().contains("QCOW2"));
        std::fs::write(&img, [7; 1024]).unwrap();
        let mut a = lib.create(NewVm { source: Source::Image(img.clone()), ..opts("a") }, &mut |_| {}).unwrap();
        a.config.disks.push(DiskEntry { path: iso.clone(), read_only: true, bus: DiskBus::Cdrom });
        // Files from before the setting existed allow it, as always.
        assert!(toml::from_str::<NetConfig>("enabled = true").unwrap().host_access);
        a.config.net.host_access = false;
        a.config.net.forwards = vec![PortForward { host: 2222, guest: 22 }];
        a.config.enlightenments = false;
        a.config.sound = false;
        a.config.nested = true;
        a.save().unwrap();
        assert_eq!(lib.load("a").unwrap().config, a.config);
        let b = lib.duplicate(&a, "b", &mut |_, _| {}).unwrap();
        assert_eq!(b.config.disks[0].path, PathBuf::from("disk0.img"));
        assert_eq!(std::fs::read(b.dir.join("disk0.img")).unwrap(), [7; 1024]);
        assert_eq!(b.config.disks[1].path, iso);
        assert_eq!(lib.load("b").unwrap().config, b.config);
        assert!(lib.duplicate(&a, "b", &mut |_, _| {}).is_err());
        a.config.net.forwards.push(PortForward { host: 2222, guest: 80 });
        assert!(a.save().is_err());
    }

    #[test]
    fn broken_toml_is_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = Library::new(tmp.path());
        std::fs::create_dir(tmp.path().join("bad")).unwrap();
        std::fs::write(tmp.path().join("bad").join(VM_FILE), "not = [valid").unwrap();
        lib.create(opts("ok"), &mut |_| {}).unwrap();
        assert_eq!(lib.list().len(), 1);
        assert_eq!(lib.broken().len(), 1);
        assert_eq!(lib.broken()[0].0, "bad");
    }

    #[test]
    fn firmware_override() {
        let mut vm = Vm { dir: "C:/vms/a".into(), config: VmConfig::new("a") };
        vm.config.firmware = Some("fw.bin".into());
        assert_eq!(vm.firmware_path(), PathBuf::from("C:/vms/a/fw.bin"));
    }

    #[test]
    fn resolution_default_roundtrip_and_validation() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = Library::new(tmp.path());
        let vm = lib.create(opts("def"), &mut |_| {}).unwrap();
        assert_eq!(vm.config.resolution().unwrap(), (1024, 768));
        // The default is not written to vm.toml (old files stay valid and new ones stay small).
        assert!(!std::fs::read_to_string(tmp.path().join("def").join(VM_FILE)).unwrap().contains("resolution"));
        let mut o = opts("wide");
        o.resolution = Some((1920, 1080));
        let vm = lib.create(o, &mut |_| {}).unwrap();
        assert_eq!(vm.config.resolution.as_deref(), Some("1920x1080"));
        assert_eq!(lib.load("wide").unwrap().config.resolution().unwrap(), (1920, 1080));
        // 3D acceleration: old files have no such key, and the default does not add it.
        assert!(!vm.config.gpu && !std::fs::read_to_string(tmp.path().join("wide").join(VM_FILE)).unwrap().contains("gpu"));
        let mut o = opts("fast");
        o.gpu = true;
        lib.create(o, &mut |_| {}).unwrap();
        assert!(lib.load("fast").unwrap().config.gpu);
        let mut bad = opts("bad");
        bad.resolution = Some((100, 100));
        assert!(lib.create(bad, &mut |_| {}).is_err());
        // A hand-edited vm.toml with garbage is rejected on save, not silently used.
        let mut vm = lib.load("wide").unwrap();
        vm.config.resolution = Some("big".into());
        assert!(lib.save(&vm).is_err());
        vm.config.resolution = Some("1280 x 720".into());
        assert_eq!(vm.config.resolution().unwrap(), (1280, 720));
    }
}
