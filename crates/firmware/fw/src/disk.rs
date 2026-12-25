//! Disks (virtio-blk, SATA disks, DVDs), their partitions, and the FAT volumes in them.
use crate::ahci;
use crate::efi::devpath;
use crate::virtio::{self, VirtioBlk};
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::RefCell;
use fwcore::block::{BlockRead, IoError, SubDevice};
use fwcore::eltorito;
use fwcore::fat::Fat;
use fwcore::gpt;

enum Backend {
    Virtio(VirtioBlk),
    Sata(ahci::Drive),
}

pub struct DiskUnit {
    backend: Backend,
    /// Device path without its end node.
    pub path: Vec<u8>,
    pub cdrom: bool,
}

impl DiskUnit {
    /// Logical block size shown to EFI applications.
    pub fn block_size(&self) -> u32 {
        if self.cdrom { 2048 } else { 512 }
    }
    pub fn shut_down(&self) {
        if let Backend::Sata(d) = &self.backend {
            d.shut_down();
        }
    }
}

impl BlockRead for DiskUnit {
    fn sectors(&self) -> u64 {
        match &self.backend {
            Backend::Virtio(d) => d.sectors(),
            Backend::Sata(d) => d.sectors(),
        }
    }
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), IoError> {
        match &mut self.backend {
            Backend::Virtio(d) => d.read(lba, buf),
            Backend::Sata(d) => d.read(lba, buf),
        }
    }
    fn write(&mut self, lba: u64, buf: &[u8]) -> Result<(), IoError> {
        match &mut self.backend {
            Backend::Virtio(d) => d.write(lba, buf),
            Backend::Sata(d) => d.write(lba, buf),
        }
    }
    fn flush(&mut self) -> Result<(), IoError> {
        match &mut self.backend {
            Backend::Virtio(d) => d.flush(),
            Backend::Sata(d) => d.flush(),
        }
    }
}

pub type Disk = Rc<RefCell<DiskUnit>>;
pub type VolumeFs = Fat<SubDevice<Disk>>;

/// A whole disk (`part` is `None`) or one partition of it.
pub struct Volume {
    pub disk: Disk,
    /// In 512-byte sectors of the disk.
    pub start: u64,
    pub sectors: u64,
    pub is_partition: bool,
    pub is_esp: bool,
    /// Full device path without its end node.
    pub path: Vec<u8>,
    pub fs: Option<VolumeFs>,
}

impl Volume {
    fn new(disk: &Disk, start: u64, sectors: u64, node: Option<Vec<u8>>, is_esp: bool) -> Self {
        let mut path = disk.borrow().path.clone();
        let is_partition = node.is_some();
        path.extend(node.into_iter().flatten());
        let fs = Fat::open(SubDevice { dev: disk.clone(), start, len: sectors }).ok();
        Self { disk: disk.clone(), start, sectors, is_partition, is_esp, path, fs }
    }

    pub fn has(&mut self, path: &str) -> bool {
        self.fs.as_mut().is_some_and(|fs| fs.lookup(path).is_ok_and(|e| !e.is_dir))
    }
}

pub fn probe(devs: &[crate::pci::Device]) -> Vec<Disk> {
    let mut disks = Vec::new();
    for d in devs.iter().filter(|d| d.vendor == virtio::VIRTIO_VENDOR && d.device == virtio::VIRTIO_BLK_DEVICE) {
        match VirtioBlk::probe(d) {
            Ok(b) => {
                crate::println!("virtio-blk at {:02x}:{:02x}.{}: {} sectors", d.bdf.bus, d.bdf.dev, d.bdf.func, b.sectors());
                let path = [devpath::pci_root(), devpath::pci(d.bdf.dev, d.bdf.func)].concat();
                disks.push(DiskUnit { backend: Backend::Virtio(b), path, cdrom: false });
            }
            Err(e) => crate::println!("virtio-blk at {:02x}:{:02x}.{} probe failed: {e}", d.bdf.bus, d.bdf.dev, d.bdf.func),
        }
    }
    for d in ahci::probe(devs) {
        let path = [devpath::pci_root(), devpath::pci(d.bdf.dev, d.bdf.func), devpath::sata(d.port as u16)].concat();
        disks.push(DiskUnit { cdrom: d.cdrom, path, backend: Backend::Sata(d) });
    }
    disks.into_iter().map(|d| Rc::new(RefCell::new(d))).collect()
}

/// Every disk followed by its partitions.
pub fn volumes(disks: &[Disk]) -> Vec<Volume> {
    let mut out = Vec::new();
    for (i, d) in disks.iter().enumerate() {
        let sectors = d.borrow().sectors();
        out.push(Volume::new(d, 0, sectors, None, false));
        let mut dev = d.clone();
        if d.borrow().cdrom {
            if let Some(b) = eltorito::find_efi_image(&mut dev) {
                let node = devpath::cdrom(b.entry, b.start as u64, b.sectors.div_ceil(4));
                out.push(Volume::new(d, b.start as u64 * 4, b.sectors, Some(node), true));
            }
            continue;
        }
        match gpt::read_partitions(&mut dev) {
            Ok(parts) => {
                for p in parts {
                    let node = devpath::hard_drive(p.index + 1, p.first_lba, p.sectors(), p.unique_guid);
                    out.push(Volume::new(d, p.first_lba, p.sectors(), Some(node), p.is_esp()));
                }
            }
            Err(gpt::GptError::NoSignature) => {}
            Err(e) => crate::println!("disk {i}: bad GPT ({e:?})"),
        }
    }
    out
}
