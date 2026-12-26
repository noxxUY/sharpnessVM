//! VMs of the malware analysis lab: the `[lab]` section of `vm.toml`. See `docs/lab.md`.

use i18n::{app::tr, trf};
use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::{DiskBus, DiskEntry, Vm};

const TOOLS: &str = "lab-tools.iso";

/// Having this section is what makes a VM one of the lab. Then the engine gives it the hardware profile of an ordinary PC and,
/// whatever the rest of the file says, no real network, 3D, sound or nested virtualization.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LabConfig {
    /// It is prepared for analyses, and each one runs in a copy of it.
    pub template: bool,
    /// The simulated internet, recorded. Without it the VM has no network at all.
    pub network: bool,
    /// How long a sample is watched, if the analysis does not say it.
    pub seconds: u32,
    /// Which invented PC the VM says it is.
    pub seed: u32,
}

impl Default for LabConfig {
    fn default() -> Self {
        Self { template: false, network: true, seconds: 60, seed: 0 }
    }
}

impl LabConfig {
    pub const MAX_SECONDS: u32 = 3600;

    pub(crate) fn check(&self) -> Result<()> {
        ensure!((1..=Self::MAX_SECONDS).contains(&self.seconds), "{}", trf!("el tiempo de un análisis va de 1 a {} segundos", Self::MAX_SECONDS));
        Ok(())
    }
}

/// Makes `vm`, which must be off, a template of the lab, and gives it a DVD with `helper` and the script that installs it.
pub fn prepare(vm: &mut Vm, helper: &Path) -> Result<()> {
    ensure!(vm.config.disks.iter().all(|d| d.bus != DiskBus::Virtio), tr("una máquina del laboratorio necesita discos SATA"));
    let helper = std::fs::read(helper).with_context(|| trf!("no se pudo abrir {}", helper.display()))?;
    crate::windows::write_lab_iso(&vm.dir.join(TOOLS), &helper)?;
    if !vm.config.disks.iter().any(|d| d.path == Path::new(TOOLS)) {
        vm.config.disks.push(DiskEntry { path: TOOLS.into(), read_only: true, bus: DiskBus::Cdrom, connected: true });
    }
    let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_secs() as u32);
    let lab = vm.config.lab.get_or_insert(LabConfig { seed, ..Default::default() });
    lab.template = true;
    vm.save()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AgentAccess, Library, NewVm, Source, VM_FILE, VmConfig};

    fn vm(lib: &Library, name: &str) -> Vm {
        lib.create(NewVm { name: name.into(), memory_mib: 512, cpus: 1, source: Source::Empty, disk_size_mib: 1, resolution: None, gpu: false }, &mut |_| {}).unwrap()
    }

    #[test]
    fn the_section_survives_the_file_and_is_absent_by_default() {
        // As it was written before there was a lab.
        let old = "name = \"a\"\nmemory_mib = 1024\ncpus = 1\ndisks = []\n\n[agents]\naccess = \"allowed\"\n";
        let config: VmConfig = toml::from_str(old).unwrap();
        assert_eq!(config.lab, None);
        assert_eq!(toml::to_string_pretty(&config).unwrap(), old);

        let tmp = tempfile::tempdir().unwrap();
        let lib = Library::new(tmp.path());
        let mut a = vm(&lib, "a");
        assert!(!std::fs::read_to_string(a.dir.join(VM_FILE)).unwrap().contains("lab"));
        a.config.lab = Some(LabConfig { template: true, network: false, seconds: 90, seed: u32::MAX });
        a.save().unwrap();
        assert_eq!(lib.load("a").unwrap().config, a.config);
        assert_eq!(toml::from_str::<VmConfig>(&format!("{old}[lab]\n")).unwrap().lab, Some(LabConfig::default()));
        for seconds in [0, LabConfig::MAX_SECONDS + 1] {
            a.config.lab = Some(LabConfig { seconds, ..Default::default() });
            assert!(a.save().is_err());
        }
    }

    #[test]
    fn a_template_and_its_copies() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = Library::new(tmp.path());
        let mut a = vm(&lib, "a");
        assert!(lib.lab_copy(&a, "b", &mut |_, _| {}).is_err(), "not a VM of the lab");
        let helper = tmp.path().join("helper.exe");
        std::fs::write(&helper, b"MZ helper").unwrap();
        let disk = |path: &str, bus| DiskEntry { path: path.into(), read_only: false, bus, connected: true };
        a.config.disks = vec![disk("d.img", DiskBus::Virtio)];
        assert!(prepare(&mut a, &helper).is_err());
        a.config.disks = vec![disk(if cfg!(windows) { "C:/iso/w.iso" } else { "/iso/w.iso" }, DiskBus::Cdrom), disk("d.img", DiskBus::Sata)];
        a.config.boot.order = vec!["0:dvd".into(), "1:Windows".into()];
        std::fs::write(a.dir.join("d.img"), [7; 1024]).unwrap();
        prepare(&mut a, &helper).unwrap();
        prepare(&mut a, &helper).unwrap();
        assert_eq!(a.config.disks.len(), 3, "the DVD of the tools goes in once");
        crate::windows::check_iso(&a.dir.join(TOOLS)).unwrap();
        assert!(lib.load("a").unwrap().config.lab.unwrap().template);

        let b = lib.lab_copy(&a, "b", &mut |_, _| {}).unwrap().config;
        assert_eq!((b.disks.len(), b.disks[0].bus, b.boot.order), (1, DiskBus::Sata, vec!["0:Windows".to_string()]));
        assert_eq!((b.agents.access, b.agents.disposable), (AgentAccess::Created, true));
        let (la, lb) = (a.config.lab.unwrap(), b.lab.unwrap());
        assert_eq!((lb.template, lb.seed), (false, la.seed));
        // An ordinary copy cannot leave the lab either.
        assert_eq!(lib.duplicate(&a, "c", &mut |_, _| {}).unwrap().config.lab, a.config.lab);
    }
}
