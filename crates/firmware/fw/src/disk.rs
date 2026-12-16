//! Disk discovery: virtio-blk devices -> GPT -> ESP -> FAT32.
use crate::virtio::VirtioBlk;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::RefCell;
use fwcore::block::{BlockRead, SubDevice};
use fwcore::fat::Fat32;
use fwcore::gpt;

pub type Disk = Rc<RefCell<VirtioBlk>>;
pub type EspFs = Fat32<SubDevice<Disk>>;

pub struct Esp {
    pub fs: EspFs,
    pub disk_index: usize,
    /// First sector and sector count of the ESP on the disk (for the EFI device path).
    pub first_lba: u64,
    pub sectors: u64,
    pub unique_guid: [u8; 16],
    pub partition_number: u32,
}

/// Finds the first FAT32 EFI System Partition (or a bare FAT32 disk) among `disks`.
pub fn find_esp(disks: &[Disk]) -> Option<Esp> {
    for (i, d) in disks.iter().enumerate() {
        let mut dev = d.clone();
        match gpt::read_partitions(&mut dev) {
            Ok(parts) => {
                for p in parts.iter().filter(|p| p.is_esp()) {
                    let sub = SubDevice { dev: d.clone(), start: p.first_lba, len: p.sectors() };
                    match Fat32::open(sub) {
                        Ok(fs) => {
                            return Some(Esp {
                                fs,
                                disk_index: i,
                                first_lba: p.first_lba,
                                sectors: p.sectors(),
                                unique_guid: p.unique_guid,
                                partition_number: p.index + 1,
                            });
                        }
                        Err(e) => crate::println!("disk {i}: ESP is not FAT32 ({e:?})"),
                    }
                }
            }
            Err(gpt::GptError::NoSignature) => {
                // Superfloppy: FAT32 straight on the disk.
                let len = dev.sectors();
                let sub = SubDevice { dev: d.clone(), start: 0, len };
                if let Ok(fs) = Fat32::open(sub) {
                    return Some(Esp { fs, disk_index: i, first_lba: 0, sectors: len, unique_guid: [0; 16], partition_number: 1 });
                }
            }
            Err(e) => crate::println!("disk {i}: bad GPT ({e:?})"),
        }
    }
    None
}

pub fn probe_virtio(devs: &[crate::pci::Device]) -> Vec<Disk> {
    let mut disks = Vec::new();
    for d in devs.iter().filter(|d| d.vendor == crate::virtio::VIRTIO_VENDOR && d.device == crate::virtio::VIRTIO_BLK_DEVICE) {
        match VirtioBlk::probe(d) {
            Ok(b) => {
                crate::println!("virtio-blk at {:02x}:{:02x}.{}: {} sectors", d.bdf.bus, d.bdf.dev, d.bdf.func, b.sectors());
                disks.push(Rc::new(RefCell::new(b)));
            }
            Err(e) => crate::println!("virtio-blk at {:02x}:{:02x}.{} probe failed: {e}", d.bdf.bus, d.bdf.dev, d.bdf.func),
        }
    }
    disks
}
