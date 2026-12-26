//! VM definitions stored under `%USERPROFILE%\SharpnessVM\<name>\vm.toml`.

use i18n::{app::tr, trf};
use std::path::{Path, PathBuf};

pub mod language;
pub mod setup;
pub mod snapshot;
pub mod windows;

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use snapshot::copy_sparse;

pub const VM_FILE: &str = "vm.toml";
pub const FIRMWARE_FILE: &str = "sharpnessvm-fw.bin";
pub const ALPINE_CMDLINE: &str =
    "console=tty0 console=ttyS0,115200 rdinit=/bin/sh modules=loop,squashfs,sd-mod,usb-storage,virtio_pci,virtio_blk";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskEntry {
    /// Absolute, or relative to the VM directory.
    pub path: PathBuf,
    #[serde(default)]
    pub read_only: bool,
    /// How the VM sees it. Windows needs `sata` (it has no virtio drivers) and installs from a `cdrom`.
    #[serde(default, skip_serializing_if = "DiskBus::is_default")]
    pub bus: DiskBus,
    /// Off = the VM starts as if the disk were not there.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub connected: bool,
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
    /// Of the firmware, as a code such as `es`. Without it, the one of the app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Lets the guest run virtual machines of its own. Not every PC can.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub virtualization: bool,
    /// The serial port COM1, which the console of the app uses.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub serial: bool,
    #[serde(default, skip_serializing_if = "NetConfig::is_default")]
    pub net: NetConfig,
    #[serde(default, skip_serializing_if = "BootConfig::is_default")]
    pub boot: BootConfig,
    #[serde(default, skip_serializing_if = "SecureBootConfig::is_default")]
    pub secure_boot: SecureBootConfig,
    #[serde(default, skip_serializing_if = "ClockConfig::is_default")]
    pub clock: ClockConfig,
}

/// What happens between turning on and starting an operating system. Set in the firmware's setup utility too.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BootConfig {
    /// How long the logo waits for F2 or F12; 0 = no logo.
    pub logo_ms: u32,
    /// Boot entries, first choice first, as `<number of the disk, from 0>:<name>`.
    pub order: Vec<String>,
    pub disabled: Vec<String>,
    /// Of the setup utility: a salt and a hash. Remove it to get in without one.
    pub password: String,
    pub password_on_boot: bool,
    /// Open the setup utility the next time, once.
    pub enter_setup: bool,
}

impl Default for BootConfig {
    fn default() -> Self {
        Self { logo_ms: 1500, order: vec![], disabled: vec![], password: String::new(), password_on_boot: false, enter_setup: false }
    }
}

impl BootConfig {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Boot only programs signed by somebody trusted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SecureBootConfig {
    pub enabled: bool,
    /// Trust what Microsoft signs for others (most Linux distributions), not only Windows.
    pub third_party: bool,
    /// SHA-256 of unsigned programs that may boot anyway.
    pub trusted: Vec<String>,
}

impl Default for SecureBootConfig {
    fn default() -> Self {
        Self { enabled: false, third_party: true, trusted: vec![] }
    }
}

impl SecureBootConfig {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// The clock of the VM, relative to the one of this PC.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClockConfig {
    /// Local time instead of UTC: what Windows expects.
    pub local: bool,
    pub offset_s: i64,
}

impl ClockConfig {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forwards: Vec<PortForward>,
}

impl Default for NetConfig {
    fn default() -> Self {
        Self { enabled: true, forwards: vec![] }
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
        Self { name: name.into(), memory_mib: 1024, cpus: 1, disks: vec![], firmware: None, boot_timeout_ms: None, resolution: None, gpu: false, enlightenments: true, language: None, virtualization: false, serial: true, net: NetConfig::default(), boot: BootConfig::default(), secure_boot: SecureBootConfig::default(), clock: ClockConfig::default() }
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

    /// The same VM as its file is now.
    pub fn reload(&self) -> Result<Vm> {
        Vm::load(&self.dir)
    }

    fn load(dir: &Path) -> Result<Vm> {
        let text = std::fs::read_to_string(dir.join(VM_FILE))?;
        let config: VmConfig = toml::from_str(&text).with_context(|| format!("{}", dir.display()))?;
        Ok(Vm { dir: dir.to_path_buf(), config })
    }

    /// After a change of the list of disks (`old` is the one before). The boot order names them by number, so it follows them to their new places.
    pub fn renumber_boot_order(&mut self, old: &[DiskEntry]) {
        let disks = &self.config.disks;
        let follow = |id: &String| {
            let (n, name) = id.split_once(':')?;
            let path = &old.get(n.parse::<usize>().ok()?)?.path;
            Some(format!("{}:{name}", disks.iter().position(|d| d.path == *path)?))
        };
        for list in [&mut self.config.boot.order, &mut self.config.boot.disabled] {
            *list = list.iter().filter_map(follow).collect();
        }
    }

    pub fn save(&self) -> Result<()> {
        validate(&self.config)?;
        let text = toml::to_string_pretty(&self.config)?;
        std::fs::write(self.dir.join(VM_FILE), text).with_context(|| format!("writing {}", self.dir.display()))
    }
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
    ensure!(c.memory_mib >= 16, tr("la memoria mínima es 16 MiB"));
    ensure!((1..=64).contains(&c.cpus), tr("la cantidad de CPUs tiene que estar entre 1 y 64"));
    c.resolution()?;
    for (i, f) in c.net.forwards.iter().enumerate() {
        ensure!(f.host != 0 && f.guest != 0, tr("los puertos van de 1 a 65535"));
        ensure!(!c.net.forwards[..i].iter().any(|g| g.host == f.host), "{}", trf!("el puerto {} de esta PC está repetido", f.host));
    }
    Ok(())
}

pub fn validate_name(name: &str) -> Result<()> {
    let n = name.trim();
    ensure!(!n.is_empty(), tr("el nombre no puede estar vacío"));
    ensure!(n == name, tr("el nombre no puede empezar ni terminar con espacios"));
    ensure!(name.len() <= 64, tr("el nombre es demasiado largo"));
    ensure!(!name.ends_with('.'), tr("el nombre no puede terminar en punto"));
    let bad = |c: char| c.is_control() || "<>:\"/\\|?*".contains(c);
    ensure!(!name.chars().any(bad), tr("el nombre tiene caracteres no permitidos (< > : \" / \\ | ? *)"));
    let upper = name.to_ascii_uppercase();
    let stem = upper.split('.').next().unwrap_or("");
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&stem)
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.as_bytes()[3].is_ascii_digit());
    ensure!(!reserved, tr("ese nombre está reservado por Windows"));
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
    let mut f = std::fs::File::open(path).with_context(|| trf!("no se pudo abrir {}", path.display()))?;
    let mut head = [0; 0x44];
    let n = f.read(&mut head)?;
    let len = f.metadata()?.len();
    let other = [(&b"QFI\xfb"[..], 0, "QCOW2"), (b"vhdxfile", 0, "VHDX"), (b"KDMV", 0, "VMDK"), (b"# Disk Descriptor", 0, "VMDK"), (b"conectix", 0, "VHD"), (b"\x7f\x10\xda\xbe", 0x40, "VDI")];
    if let Some((_, _, format)) = other.iter().find(|(magic, at, _)| n >= at + magic.len() && head[*at..].starts_with(magic)) {
        bail!("{}", trf!("{} es un disco {}; solo se pueden usar imágenes crudas (.img, .raw)", path.display(), format));
    }
    ensure!(len > 0 && len % 512 == 0, "{}", trf!("{} no es una imagen de disco", path.display()));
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

    /// All VMs that have a readable `vm.toml`, sorted by name. Broken ones are skipped.
    pub fn list(&self) -> Vec<Vm> {
        let Ok(rd) = std::fs::read_dir(&self.root) else { return vec![] };
        let mut out: Vec<Vm> = rd
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| self.load_dir(&e.path()).ok())
            .collect();
        out.sort_by_key(|v| v.config.name.to_lowercase());
        out
    }

    fn load_dir(&self, dir: &Path) -> Result<Vm> {
        Vm::load(dir)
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
        let dir = self.vm_dir(&opts.name);
        if dir.exists() {
            bail!("{}", trf!("ya existe una VM llamada «{}»", opts.name));
        }
        std::fs::create_dir_all(&dir)?;
        let result = (|| -> Result<Vm> {
            let mut new_disk = |bus| -> Result<()> {
                ensure!((1..=8 << 20).contains(&opts.disk_size_mib), tr("el disco tiene que ser de entre 1 MiB y 8 TiB"));
                progress(tr("Creando el disco…"));
                disk::RawImage::create_sparse(dir.join("disk0.img"), opts.disk_size_mib << 20)?;
                config.disks.push(DiskEntry { path: "disk0.img".into(), read_only: false, bus, connected: true });
                Ok(())
            };
            let dvd = |path: PathBuf| DiskEntry { path, read_only: true, bus: DiskBus::Cdrom, connected: true };
            match &opts.source {
                Source::Empty => {}
                Source::Alpine => {
                    ensure!(opts.disk_size_mib >= 512, tr("el disco tiene que ser de al menos 512 MiB"));
                    progress(tr("Descargando Alpine Linux (si hace falta)…"));
                    let alpine = disk::fetch_alpine(self.cache_dir(), None)?;
                    progress(tr("Creando el disco de arranque…"));
                    let mut spec = disk::BootDiskSpec::new(dir.join("disk0.img"), opts.disk_size_mib << 20);
                    spec.kernel = Some(alpine.join("vmlinuz-virt"));
                    spec.initrd = Some(alpine.join("initramfs-virt"));
                    spec.modloop = Some(alpine.join("modloop-virt"));
                    spec.cmdline = ALPINE_CMDLINE.into();
                    disk::create_boot_disk(&spec)?;
                    config.disks.push(DiskEntry { path: "disk0.img".into(), read_only: false, bus: DiskBus::Virtio, connected: true });
                }
                Source::Windows { iso, unattended } => {
                    windows::check_iso(iso)?;
                    ensure!(opts.disk_size_mib >= 52 << 10, tr("Windows 11 necesita un disco de al menos 52 GB"));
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
                    config.disks.push(DiskEntry { path: path.clone(), read_only: false, bus: DiskBus::Virtio, connected: true });
                }
            }
            let vm = Vm { dir: dir.clone(), config };
            vm.save()?;
            Ok(vm)
        })();
        if result.is_err() {
            let _ = std::fs::remove_dir_all(&dir);
        }
        result
    }

    /// Saves `vm` under a new name, moving its directory. Disks given by absolute path stay where they are.
    pub fn rename(&self, vm: &Vm, name: &str) -> Result<Vm> {
        validate_name(name)?;
        let dir = self.vm_dir(name);
        // Changing only upper/lower case is the same directory on Windows.
        ensure!(!dir.exists() || name.eq_ignore_ascii_case(&vm.config.name), "{}", trf!("ya existe una VM llamada «{}»", name));
        let mut new = Vm { dir: vm.dir.clone(), config: vm.config.clone() };
        new.config.name = name.to_string();
        validate(&new.config)?;
        std::fs::rename(&vm.dir, &dir).with_context(|| trf!("renombrando {}", vm.dir.display()))?;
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
        let dir = self.vm_dir(name);
        ensure!(!dir.exists(), "{}", trf!("ya existe una VM llamada «{}»", name));
        let mut new = Vm { dir: dir.clone(), config: VmConfig { name: name.to_string(), ..vm.config.clone() } };
        std::fs::create_dir_all(&dir)?;
        let result = (|| -> Result<()> {
            let mut copies = Vec::new();
            for (i, d) in vm.config.disks.iter().enumerate() {
                let src = vm.resolve_disk(d);
                if d.path.is_absolute() && (d.read_only || d.bus == DiskBus::Cdrom) {
                    continue;
                }
                let ext = src.extension().map_or("img".into(), |e| e.to_string_lossy().into_owned());
                let file = PathBuf::from(format!("disk{i}.{ext}"));
                let len = std::fs::metadata(&src).with_context(|| trf!("no se encontró el disco {}", src.display()))?.len();
                new.config.disks[i].path = file.clone();
                copies.push((src, dir.join(file), len));
            }
            let total = copies.iter().map(|c| c.2).sum();
            let mut done = 0;
            for (src, dst, len) in copies {
                copy_sparse(&src, &dst, &mut |n| progress(done + n, total))?;
                done += len;
            }
            new.save()
        })();
        if let Err(e) = result {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(e);
        }
        Ok(new)
    }

    /// Adds an empty disk file of `mib` MiB to the VM's directory (not to its configuration).
    pub fn new_disk_file(vm: &Vm, file: &Path, mib: u64) -> Result<()> {
        disk::RawImage::create_sparse(vm.dir.join(file), mib << 20).with_context(|| trf!("creando {}", file.display()))?;
        Ok(())
    }

    /// Deletes the VM directory with all its disks.
    pub fn delete(&self, name: &str) -> Result<()> {
        validate_name(name)?;
        let dir = self.vm_dir(name);
        ensure!(dir.join(VM_FILE).is_file(), "{}", trf!("«{}» no es una VM de SharpnessVM", name));
        std::fs::remove_dir_all(&dir).with_context(|| trf!("borrando {}", dir.display()))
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
        vm.config.disks.push(DiskEntry { path: "d.img".into(), read_only: true, bus: DiskBus::Cdrom, connected: true });
        lib.save(&vm).unwrap();
        let again = lib.load("beta").unwrap();
        assert_eq!(again.config, vm.config);
        assert_eq!(again.resolve_disk(&again.config.disks[0]), tmp.path().join("beta").join("d.img"));
        lib.delete("beta").unwrap();
        assert_eq!(lib.list().len(), 1);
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
        a.config.disks.push(DiskEntry { path: iso.clone(), read_only: true, bus: DiskBus::Cdrom, connected: true });
        a.config.net.forwards = vec![PortForward { host: 2222, guest: 22 }];
        a.config.enlightenments = false;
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
