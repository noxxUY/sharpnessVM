//! Hardware profile of malware analysis VMs (`docs/lab-profile.md`).
//!
//! Malware that notices a VM often does nothing, and then there is nothing to analyse. This gives the machine the
//! description of a common PC. It is for that lab only: [`check`] refuses a machine that reaches a real network.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Result, anyhow, bail};
use devices::Device;
use devices::pci::{BarSpec, PciFunction, PciIds};
pub use fwcore::identity::Identity;
use fwcore::identity::SEAL;

use crate::{DiskBus, MachineConfig};

/// What the machine says it is.
#[derive(Clone, Debug, Default)]
pub enum Profile {
    /// A SharpnessVM, openly.
    #[default]
    Standard,
    /// The PC described here, for malware analysis without a real network. See [`identity`].
    Lab(Box<Identity>),
}

/// SplitMix64.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let z = (self.0 ^ self.0 >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        let z = (z ^ z >> 27).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ z >> 31
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    /// Without V and X, so that chance never writes "VMW" or "XEN".
    fn code(&mut self, len: usize) -> String {
        (0..len).map(|_| b"0123456789ABCDEFGHJKLMNPRSTUWYZ"[self.below(31)] as char).collect()
    }
}

/// An invented PC. The same seed gives the same one, so an analysis can be repeated; no maker or number is real.
pub fn identity(seed: u64) -> Identity {
    let mut r = Random(seed);
    let (maker, oem) = [("Norvane Computer Co., Ltd.", "NORVAN"), ("Tessaro Electronics Inc.", "TESSAR"), ("Keldmark Technology", "KELDMK")][r.below(3)];
    let (family, line, board) = [("Office Desktop", "D", "MB-A"), ("Home Desktop", "H", "MB-C"), ("Performance Desktop", "P", "MB-X")][r.below(3)];
    let model = 300 + 10 * r.below(60);
    let mut uuid = (u128::from(r.next()) << 64 | u128::from(r.next())).to_be_bytes();
    uuid[7] = uuid[7] & 0x0F | 0x40; // version 4, in the byte order of SMBIOS
    uuid[8] = uuid[8] & 0x3F | 0x80;
    Identity {
        firmware_vendor: "Corvid Firmware Ltd.".into(),
        firmware_version: format!("{}.{:02}", 1 + r.below(4), 1 + r.below(30)),
        firmware_date: format!("{:02}/{:02}/{}", 1 + r.below(12), 1 + r.below(28), 2023 + r.below(3)),
        maker: maker.into(),
        product: format!("{line}{model}"),
        family: family.into(),
        sku: format!("{line}{model}-{}", r.code(4)),
        serial: r.code(10),
        uuid: uuid.iter().map(|b| format!("{b:02x}")).collect(),
        board: format!("{board}{model}"),
        board_version: format!("Rev {}.0", 1 + r.below(3)),
        board_serial: r.code(14),
        chassis_serial: r.code(10),
        memory_maker: "Ardenne Memory".into(),
        memory_part: format!("AM{}-{}", r.code(5), r.code(3)),
        acpi_oem: oem.into(),
        acpi_table: format!("{line}{model}"),
        acpi_creator: "CRVD".into(),
    }
}

/// Numbers of the machine's parts, always the same for the same machine.
fn parts(id: &Identity, part: u64) -> Random {
    Random(id.uuid.bytes().fold(part, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01B3)))
}

pub(crate) fn disk_serial(id: &Identity, index: usize) -> String {
    format!("S{}", parts(id, index as u64).code(14))
}

/// The simulated network as that of a home. What the caller did not leave as it comes is kept.
pub(crate) fn network(id: &Identity, mut net: net::UserNetConfig) -> net::UserNetConfig {
    let usual = net::UserNetConfig::default();
    let mut r = parts(id, 1 << 32);
    let mut mac = |maker: [u8; 3]| {
        let n = r.next().to_le_bytes();
        [maker[0], maker[1], maker[2], n[0], n[1], n[2]]
    };
    let (card, router) = (mac([0x00, 0x1B, 0x21]), mac([0x50, 0xC7, 0xBF])); // Intel, like the card, and a maker of routers
    if net.mac == usual.mac {
        net.mac = card;
    }
    if net.gateway_mac == usual.gateway_mac {
        net.gateway_mac = router;
    }
    // 10.0.2.15 is the address of a VM behind the NAT of QEMU and VirtualBox.
    if (net.guest_ip, net.gateway, net.dns) == (usual.guest_ip, usual.gateway, usual.dns) {
        [net.guest_ip, net.gateway, net.dns] = [34, 1, 2].map(|n| [192, 168, 1, n].into());
    }
    net
}

/// Refuses what must never happen (a real network) and what gives the machine away for certain.
pub(crate) fn check(id: &Identity, cfg: &MachineConfig) -> Result<()> {
    if cfg.net.as_ref().is_some_and(|n| !n.simulated) {
        bail!("the analysis profile only works without a network or with a simulated one, and this VM reaches the internet");
    }
    id.check().map_err(|field| anyhow!("the analysis profile has a wrong {field}"))?;
    if cfg.gpu {
        bail!("the analysis profile cannot have virtio-gpu, which only virtual machines have");
    }
    if cfg.disks.iter().any(|d| d.bus == DiskBus::Virtio) {
        bail!("the analysis profile needs SATA disks: virtio ones only exist in virtual machines");
    }
    weak_points(cfg).iter().for_each(|w| log::warn!("analysis profile: {w}"));
    Ok(())
}

/// What programs that look for a VM would still notice in the size of the machine.
pub(crate) fn weak_points(cfg: &MachineConfig) -> Vec<String> {
    let mut out = Vec::new();
    if cfg.cpus < 4 {
        out.push(format!("{} processors are few for a PC, use 4 or more", cfg.cpus));
    }
    if cfg.mem_bytes < 4 << 30 {
        out.push(format!("{} MiB of memory are few for a PC, use 4 GiB or more", cfg.mem_bytes >> 20));
    }
    if let Some(d) = cfg.disks.iter().filter(|d| d.bus == DiskBus::Sata).find(|d| d.backend.len() < 100 << 30) {
        out.push(format!("a disk of {} GiB is small for a PC, use 100 GiB or more", d.backend.len() >> 30));
    }
    if cfg.display && cfg.resolution.is_none_or(|(w, h)| w < 1280 || h < 720) {
        out.push("the screen is small for a PC, use 1920x1080".into());
    }
    out
}

/// A PCI function with the ids of a common card instead of those of QEMU's devices.
pub(crate) struct Relabeled(Box<dyn PciFunction>);

impl Relabeled {
    pub fn wrap(function: Box<dyn PciFunction>) -> Box<dyn PciFunction> {
        Box::new(Self(function))
    }
}

fn relabel(ids: PciIds) -> PciIds {
    let (vendor, device) = match (ids.vendor, ids.device) {
        (0x1234, 0x1111) => (0x10DE, 0x1C82), // display: no driver in Windows' box, so it uses the firmware's framebuffer
        (0x1B36, 0x000D) => (0x1B21, 0x1242), // xHCI: the driver goes by the class
        other => other,
    };
    PciIds { vendor, device, subsystem_vendor: vendor, subsystem: device, ..ids }
}

impl PciFunction for Relabeled {
    fn ids(&self) -> PciIds {
        relabel(self.0.ids())
    }
    fn bars(&self) -> Vec<BarSpec> {
        self.0.bars()
    }
    fn capabilities_pointer(&self) -> u8 {
        self.0.capabilities_pointer()
    }
    fn config_read(&mut self, offset: u16, data: &mut [u8]) {
        self.0.config_read(offset, data)
    }
    fn config_write(&mut self, offset: u16, data: &[u8]) {
        self.0.config_write(offset, data)
    }
    fn bar_read(&mut self, bar: u8, offset: u64, data: &mut [u8]) {
        self.0.bar_read(bar, offset, data)
    }
    fn bar_write(&mut self, bar: u8, offset: u64, data: &[u8]) {
        self.0.bar_write(bar, offset, data)
    }
    fn bar_moved(&mut self, bar: u8, addr: Option<u64>) {
        self.0.bar_moved(bar, addr)
    }
}

/// A port that only the firmware uses. It is gone, like in a PC, once the firmware writes [`SEAL`] to fw_cfg's selector.
pub(crate) struct FirmwareOnly<D> {
    pub device: D,
    pub sealed: Arc<AtomicBool>,
    /// This is fw_cfg.
    pub selector: bool,
}

impl<D: Device> Device for FirmwareOnly<D> {
    fn read(&mut self, offset: u64, data: &mut [u8]) {
        if self.sealed.load(Ordering::Relaxed) {
            data.fill(0xFF);
        } else {
            self.device.read(offset, data);
        }
    }
    fn write(&mut self, offset: u64, data: &[u8]) {
        if self.sealed.load(Ordering::Relaxed) {
            return;
        }
        if self.selector && offset == 0 && data == SEAL.to_le_bytes() {
            self.sealed.store(true, Ordering::Relaxed);
        } else {
            self.device.write(offset, data);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invented_pcs() {
        assert_eq!(identity(7), identity(7));
        assert_ne!(identity(7).uuid, identity(8).uuid);
        for seed in 0..500 {
            let id = identity(seed);
            id.check().unwrap();
            assert_eq!(Identity::decode(&id.encode()), Ok(id.clone()));
            // What al-khaser and pafish look for in the SMBIOS and ACPI tables and in the disk names.
            let text = format!("{}{}", id.encode(), disk_serial(&id, 0)).to_lowercase();
            for bad in ["qemu", "virtio", "vmware", "vbox", "virtual", "xen", "innotek", "bochs", "bxpc", "a m i", "sharp", "parallels", "vmw"] {
                assert!(!text.contains(bad), "{bad} in {text}");
            }
            assert_ne!(id.serial, "0");
            assert_ne!(disk_serial(&id, 0), disk_serial(&id, 1));
        }
    }

    #[test]
    fn network_of_a_home() {
        let usual = net::UserNetConfig::default();
        let n = network(&identity(1), usual.clone());
        assert_eq!((n.mac[..3].to_vec(), n.guest_ip.octets()), (vec![0x00, 0x1B, 0x21], [192, 168, 1, 34]));
        assert!(n.gateway_mac != usual.gateway_mac && n.gateway.octets()[..3] == n.dns.octets()[..3]);
        assert_eq!(n.mac, network(&identity(1), usual.clone()).mac);
        assert_ne!(n.mac, network(&identity(2), usual.clone()).mac);
        let own = net::UserNetConfig { mac: [2, 0, 0, 0, 0, 9], guest_ip: [172, 16, 0, 9].into(), ..usual };
        let kept = network(&identity(1), own.clone());
        assert_eq!((kept.mac, kept.guest_ip, kept.gateway), (own.mac, own.guest_ip, own.gateway));
    }
}
