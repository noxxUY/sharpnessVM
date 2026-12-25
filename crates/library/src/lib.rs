//! VM definitions stored under `%USERPROFILE%\SharpnessVM\<name>\vm.toml`.

use std::path::{Path, PathBuf};

pub mod snapshot;

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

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
        Self { name: name.into(), memory_mib: 1024, cpus: 1, disks: vec![], firmware: None, boot_timeout_ms: None, resolution: None, gpu: false }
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
    ensure!(c.memory_mib >= 16, "la memoria mínima es 16 MiB");
    ensure!((1..=64).contains(&c.cpus), "la cantidad de CPUs tiene que estar entre 1 y 64");
    c.resolution()?;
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
    /// Create an Alpine boot disk (downloads Alpine on first use).
    pub alpine_disk: bool,
    pub disk_size_mib: u64,
    /// Screen size, `None` = the default (1024x768).
    pub resolution: Option<(u32, u32)>,
    /// 3D acceleration, see [`VmConfig::gpu`].
    pub gpu: bool,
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
        let text = std::fs::read_to_string(dir.join(VM_FILE))?;
        let config: VmConfig = toml::from_str(&text).with_context(|| format!("{}", dir.display()))?;
        Ok(Vm { dir: dir.to_path_buf(), config })
    }

    pub fn load(&self, name: &str) -> Result<Vm> {
        validate_name(name)?;
        self.load_dir(&self.vm_dir(name))
    }

    pub fn save(&self, vm: &Vm) -> Result<()> {
        vm.save()
    }

    /// Creates the VM directory and `vm.toml`; with `alpine_disk`, also downloads Alpine
    /// (cached) and builds a bootable GPT/FAT disk. `progress` receives status lines.
    pub fn create(&self, opts: NewVm, progress: &mut dyn FnMut(&str)) -> Result<Vm> {
        let mut config = VmConfig::new(opts.name.clone());
        config.memory_mib = opts.memory_mib;
        config.cpus = opts.cpus;
        config.resolution = opts.resolution.map(|(w, h)| format!("{w}x{h}"));
        config.gpu = opts.gpu;
        validate(&config)?;
        let dir = self.vm_dir(&opts.name);
        if dir.exists() {
            bail!("ya existe una VM llamada «{}»", opts.name);
        }
        std::fs::create_dir_all(&dir)?;
        let result = (|| -> Result<Vm> {
            if opts.alpine_disk {
                ensure!(opts.disk_size_mib >= 512, "el disco tiene que ser de al menos 512 MiB");
                progress("Descargando Alpine Linux (si hace falta)…");
                let alpine = disk::fetch_alpine(self.cache_dir(), None)?;
                progress("Creando el disco de arranque…");
                let mut spec = disk::BootDiskSpec::new(dir.join("disk0.img"), opts.disk_size_mib << 20);
                spec.kernel = Some(alpine.join("vmlinuz-virt"));
                spec.initrd = Some(alpine.join("initramfs-virt"));
                spec.modloop = Some(alpine.join("modloop-virt"));
                spec.cmdline = ALPINE_CMDLINE.into();
                disk::create_boot_disk(&spec)?;
                config.disks.push(DiskEntry { path: "disk0.img".into(), read_only: false, bus: DiskBus::Virtio });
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

    /// Deletes the VM directory with all its disks.
    pub fn delete(&self, name: &str) -> Result<()> {
        validate_name(name)?;
        let dir = self.vm_dir(name);
        ensure!(dir.join(VM_FILE).is_file(), "«{name}» no es una VM de SharpnessVM");
        std::fs::remove_dir_all(&dir).with_context(|| format!("borrando {}", dir.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(name: &str) -> NewVm {
        NewVm { name: name.into(), memory_mib: 512, cpus: 2, alpine_disk: false, disk_size_mib: 1024, resolution: None, gpu: false }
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
