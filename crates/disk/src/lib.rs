use std::{
    fs::{File, OpenOptions},
    io,
    path::{Path, PathBuf},
};

#[derive(serde::Deserialize)]
struct ReleaseRecord {
    flavor: String,
    version: String,
    file: String,
    sha256: String,
}

/// Downloads and verifies the official Alpine netboot release archive, caching its boot files.
pub fn fetch_alpine(dest_dir: impl AsRef<Path>, version: Option<&str>) -> anyhow::Result<PathBuf> {
    use sha2::{Digest, Sha256};
    use std::{
        io::Read,
        time::{SystemTime, UNIX_EPOCH},
    };
    const ROOT: &str = "https://dl-cdn.alpinelinux.org/alpine";
    let yaml = ureq::get(&format!(
        "{ROOT}/latest-stable/releases/x86_64/latest-releases.yaml"
    ))
    .call()?
    .body_mut()
    .read_to_string()?;
    let releases: Vec<ReleaseRecord> = serde_yaml::from_str(&yaml)?;
    let latest = releases
        .iter()
        .find(|r| r.flavor == "alpine-netboot")
        .ok_or_else(|| anyhow::anyhow!("latest-releases.yaml has no Alpine netboot record"))?;
    let requested = version.unwrap_or(&latest.version);
    anyhow::ensure!(
        requested.split('.').count() == 3 && requested.split('.').all(|n| n.parse::<u32>().is_ok()),
        "version must be a full release version such as 3.25.1"
    );
    let rec = releases
        .iter()
        .find(|r| r.flavor == "alpine-netboot" && requested == r.version);
    let file_name = rec
        .map(|r| r.file.clone())
        .unwrap_or_else(|| format!("alpine-netboot-{requested}-x86_64.tar.gz"));
    let out = dest_dir.as_ref().join(requested);
    let files = ["vmlinuz-virt", "initramfs-virt", "modloop-virt"];
    let branch = requested.split('.').take(2).collect::<Vec<_>>().join(".");
    let release_dir = format!("{ROOT}/v{branch}/releases/x86_64");
    let archive_url = format!("{release_dir}/{file_name}");
    let expected_sha = if let Some(r) = rec {
        r.sha256.clone()
    } else {
        let mut checksum = ureq::get(&format!("{archive_url}.sha256"))
            .call()?
            .into_parts()
            .1
            .into_reader();
        let mut contents = String::new();
        std::io::Read::read_to_string(&mut checksum, &mut contents)?;
        contents
            .split_whitespace()
            .next()
            .ok_or_else(|| anyhow::anyhow!("empty SHA-256 sidecar for {file_name}"))?
            .to_owned()
    };
    if files.iter().all(|n| out.join(n).is_file())
        && std::fs::read_to_string(out.join(".verified-archive-sha256"))
            .is_ok_and(|sha| sha.trim().eq_ignore_ascii_case(&expected_sha))
    {
        return Ok(out);
    }
    std::fs::create_dir_all(&out)?;
    let _ = std::fs::remove_file(out.join(".verified-archive-sha256"));
    let mut response = ureq::get(&archive_url).call()?.into_parts().1.into_reader();
    let tmp = std::env::temp_dir().join(format!(
        "sharpnessvm-alpine-{}-{}.tar.gz",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    ));
    let result = (|| -> anyhow::Result<()> {
        let mut file = File::create(&tmp)?;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 128 * 1024];
        loop {
            let n = response.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            std::io::Write::write_all(&mut file, &buf[..n])?;
        }
        file.sync_all()?;
        anyhow::ensure!(
            format!("{:x}", hasher.finalize()).eq_ignore_ascii_case(&expected_sha),
            "Alpine netboot archive SHA-256 mismatch"
        );
        let decoder = flate2::read::GzDecoder::new(File::open(&tmp)?);
        let mut archive = tar::Archive::new(decoder);
        let mut found = std::collections::HashSet::new();
        for item in archive.entries()? {
            let mut item = item?;
            let Some(name) = item
                .path()?
                .file_name()
                .and_then(|x| x.to_str())
                .map(str::to_owned)
            else {
                continue;
            };
            if files.contains(&name.as_str()) {
                let mut dest = File::create(out.join(&name))?;
                std::io::copy(&mut item, &mut dest)?;
                dest.sync_all()?;
                found.insert(name);
            }
        }
        for name in files {
            anyhow::ensure!(
                found.contains(name),
                "{} missing from Alpine release archive",
                name
            );
        }
        std::fs::write(out.join(".verified-archive-sha256"), &expected_sha)?;
        Ok(())
    })();
    let _ = std::fs::remove_file(tmp);
    result?;
    Ok(out)
}

/// Lists entries in a directory on the EFI System Partition.
pub fn list_esp(
    image_path: impl AsRef<Path>,
    path: &str,
) -> anyhow::Result<Vec<(String, u64, bool)>> {
    let img = RawImage::open(image_path, true)?;
    let mut header = [0; 512];
    img.read_at(&mut header, SECTOR)?;
    anyhow::ensure!(
        &header[..8] == b"EFI PART",
        "image has no primary GPT header"
    );
    let entries_lba = u64::from_le_bytes(header[72..80].try_into().unwrap());
    let mut entries = vec![0u8; 128 * 128];
    img.read_at(&mut entries, entries_lba * SECTOR)?;
    let entry = entries
        .chunks_exact(128)
        .find(|e| e[..16] == ESP_GUID)
        .ok_or_else(|| anyhow::anyhow!("image has no EFI System Partition"))?;
    let start = u64::from_le_bytes(entry[32..40].try_into().unwrap()) * SECTOR;
    let end = u64::from_le_bytes(entry[40..48].try_into().unwrap()) * SECTOR;
    let range = ImageRange {
        file: img.file.try_clone()?,
        start,
        len: end - start + SECTOR,
        pos: 0,
    };
    let fs = fatfs::FileSystem::new(range, fatfs::FsOptions::new())?;
    let mut dir = fs.root_dir();
    for part in path
        .trim_matches('\\')
        .split('\\')
        .filter(|p| !p.is_empty())
    {
        dir = dir.open_dir(part)?;
    }
    let mut entries = Vec::new();
    for item in dir.iter() {
        let item = item?;
        let name = item.file_name();
        if name != "." && name != ".." {
            entries.push((name, item.len(), item.is_dir()));
        }
    }
    Ok(entries)
}

/// Reads one file from the ESP, primarily for diagnostics and round-trip verification.
pub fn read_esp_file(image_path: impl AsRef<Path>, path: &str) -> anyhow::Result<Vec<u8>> {
    let img = RawImage::open(image_path, true)?;
    let mut header = [0; 512];
    img.read_at(&mut header, SECTOR)?;
    anyhow::ensure!(
        &header[..8] == b"EFI PART",
        "image has no primary GPT header"
    );
    let entries_lba = u64::from_le_bytes(header[72..80].try_into().unwrap());
    let mut entries = vec![0u8; 128 * 128];
    img.read_at(&mut entries, entries_lba * SECTOR)?;
    let entry = entries
        .chunks_exact(128)
        .find(|e| e[..16] == ESP_GUID)
        .ok_or_else(|| anyhow::anyhow!("image has no EFI System Partition"))?;
    let start = u64::from_le_bytes(entry[32..40].try_into().unwrap()) * SECTOR;
    let end = u64::from_le_bytes(entry[40..48].try_into().unwrap()) * SECTOR;
    let range = ImageRange {
        file: img.file.try_clone()?,
        start,
        len: end - start + SECTOR,
        pos: 0,
    };
    let fs = fatfs::FileSystem::new(range, fatfs::FsOptions::new())?;
    let normalized = path.trim_matches('\\');
    let (parent, name) = normalized.rsplit_once('\\').unwrap_or(("", normalized));
    let mut dir = fs.root_dir();
    for part in parent.split('\\').filter(|p| !p.is_empty()) {
        dir = dir.open_dir(part)?;
    }
    let mut file = dir.open_file(name)?;
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut file, &mut bytes)?;
    Ok(bytes)
}

/// A raw image backed by a file. Positioned I/O makes concurrent worker access safe.
pub struct RawImage {
    file: File,
    len: u64,
    read_only: bool,
}

impl RawImage {
    pub fn open(path: impl AsRef<Path>, read_only: bool) -> io::Result<Self> {
        let file = OpenOptions::new().read(true).write(!read_only).open(path)?;
        let len = file.metadata()?.len();
        Ok(Self {
            file,
            len,
            read_only,
        })
    }

    pub fn create_sparse(path: impl AsRef<Path>, len: u64) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(path)?;
        #[cfg(windows)]
        set_sparse(&file)?;
        file.set_len(len)?;
        let len = file.metadata()?.len();
        Ok(Self {
            file,
            len,
            read_only: false,
        })
    }

    pub fn len(&self) -> u64 {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        let available = self.len.saturating_sub(offset).min(buf.len() as u64) as usize;
        positioned_read(&self.file, &mut buf[..available], offset)
    }

    pub fn write_at(&self, buf: &[u8], offset: u64) -> io::Result<usize> {
        if self.read_only {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "image is read-only",
            ));
        }
        let available = self.len.saturating_sub(offset).min(buf.len() as u64) as usize;
        positioned_write(&self.file, &buf[..available], offset)
    }

    pub fn flush(&self) -> io::Result<()> {
        self.file.sync_all()
    }
}

/// Inputs for a GPT boot disk. Kernel and initrd are copied to the requested ESP paths.
#[derive(Clone, Debug)]
pub struct BootDiskSpec {
    pub path: PathBuf,
    pub size_bytes: u64,
    pub esp_size_bytes: u64,
    pub kernel: Option<PathBuf>,
    pub initrd: Option<PathBuf>,
    pub modloop: Option<PathBuf>,
    pub kernel_esp_path: String,
    pub initrd_esp_path: String,
    pub cmdline: String,
    pub linux_partition: bool,
}

impl BootDiskSpec {
    pub fn new(path: impl Into<PathBuf>, size_bytes: u64) -> Self {
        Self {
            path: path.into(),
            size_bytes,
            esp_size_bytes: 256 * 1024 * 1024,
            kernel: None,
            initrd: None,
            kernel_esp_path: "\\alpine\\vmlinuz-virt".into(),
            initrd_esp_path: "\\alpine\\initramfs-virt".into(),
            modloop: None,
            cmdline: String::new(),
            linux_partition: true,
        }
    }
}

const SECTOR: u64 = 512;
const ESP_GUID: [u8; 16] = [
    0x28, 0x73, 0x2a, 0xc1, 0x1f, 0xf8, 0xd2, 0x11, 0xba, 0x4b, 0x00, 0xa0, 0xc9, 0x3e, 0xc9, 0x3b,
];
const LINUX_GUID: [u8; 16] = [
    0xaf, 0x3d, 0xc6, 0x0f, 0x83, 0x84, 0x72, 0x47, 0x8e, 0x79, 0x3d, 0x69, 0xd8, 0x47, 0x7d, 0xe4,
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Partition {
    pub name: String,
    pub first_lba: u64,
    pub last_lba: u64,
    pub type_guid: [u8; 16],
}

/// Creates a sparse raw disk with a protective MBR, GPT, and FAT32 EFI System Partition.
pub fn create_boot_disk(spec: &BootDiskSpec) -> anyhow::Result<()> {
    anyhow::ensure!(
        spec.size_bytes >= 64 * 1024 * 1024,
        "disk must be at least 64 MiB"
    );
    anyhow::ensure!(
        spec.esp_size_bytes >= 64 * 1024 * 1024,
        "ESP must be at least 64 MiB for FAT32"
    );
    anyhow::ensure!(
        spec.esp_size_bytes % SECTOR == 0 && spec.size_bytes % SECTOR == 0,
        "disk and ESP sizes must be multiples of 512 bytes"
    );
    anyhow::ensure!(
        spec.kernel.is_some() == spec.initrd.is_some(),
        "kernel and initrd must be provided together"
    );
    if let Some(p) = &spec.kernel {
        anyhow::ensure!(p.is_file(), "kernel does not exist: {}", p.display());
    }
    if let Some(p) = &spec.initrd {
        anyhow::ensure!(p.is_file(), "initrd does not exist: {}", p.display());
    }
    if let Some(p) = &spec.modloop {
        anyhow::ensure!(p.is_file(), "modloop does not exist: {}", p.display());
    }
    if let Some(parent) = spec.path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let img = RawImage::create_sparse(&spec.path, spec.size_bytes)?;
    let total_lbas = spec.size_bytes / SECTOR;
    let esp_first = 2048u64;
    let esp_sectors = spec.esp_size_bytes / SECTOR;
    let esp_last = esp_first + esp_sectors - 1;
    anyhow::ensure!(esp_last < total_lbas - 34, "ESP does not fit in image");
    let parts = if spec.linux_partition {
        vec![
            Partition {
                name: "EFI System".into(),
                first_lba: esp_first,
                last_lba: esp_last,
                type_guid: ESP_GUID,
            },
            Partition {
                name: "Linux filesystem".into(),
                first_lba: ((esp_last + 1 + 2047) / 2048) * 2048,
                last_lba: total_lbas - 34,
                type_guid: LINUX_GUID,
            },
        ]
    } else {
        vec![Partition {
            name: "EFI System".into(),
            first_lba: esp_first,
            last_lba: esp_last,
            type_guid: ESP_GUID,
        }]
    };
    anyhow::ensure!(
        parts.iter().all(|p| p.first_lba <= p.last_lba),
        "disk is too small for requested partitions"
    );
    write_gpt(&img, total_lbas, &parts)?;

    let mut range = ImageRange {
        file: img.file.try_clone()?,
        start: esp_first * SECTOR,
        len: spec.esp_size_bytes,
        pos: 0,
    };
    fatfs::format_volume(
        &mut range,
        fatfs::FormatVolumeOptions::new()
            .fat_type(fatfs::FatType::Fat32)
            .volume_label(*b"SHARPNESSVM"),
    )?;
    range.pos = 0;
    let fs = fatfs::FileSystem::new(range, fatfs::FsOptions::new())?;
    let root = fs.root_dir();
    let config = boot_config(spec);
    let cfg_dir = ensure_dir(&root, "sharpnessvm")?;
    write_fat_file(&cfg_dir, "boot.toml", config.as_bytes())?;
    if let (Some(kernel), Some(initrd)) = (&spec.kernel, &spec.initrd) {
        copy_host_file(&root, &spec.kernel_esp_path, kernel)?;
        copy_host_file(&root, &spec.initrd_esp_path, initrd)?;
        copy_host_file(&root, "\\EFI\\BOOT\\BOOTX64.EFI", kernel)?;
    }
    if let Some(modloop) = &spec.modloop {
        copy_host_file(&root, "\\alpine\\modloop-virt", modloop)?;
        // Alpine's initramfs (nlplug-findfs) only accepts a device as boot media if it
        // finds a `.boot_repository` marker; an empty `apks` repository satisfies it.
        let apks = ensure_dir(&root, "apks")?;
        apks.create_file(".boot_repository")?;
    }
    drop(cfg_dir);
    drop(root);
    drop(fs);
    img.flush()?;
    Ok(())
}

fn boot_config(spec: &BootDiskSpec) -> String {
    if spec.kernel.is_none() {
        return "timeout_ms = 3000\n".into();
    }
    format!(
        "timeout_ms = 3000\ndefault = \"alpine\"\n\n[[entry]]\nname = \"alpine\"\ntitle = \"Alpine Linux (virt)\"\nkernel = \"{}\"\ninitrd = \"{}\"\ncmdline = \"{}\"\n",
        toml_escape(&spec.kernel_esp_path),
        toml_escape(&spec.initrd_esp_path),
        toml_escape(&spec.cmdline)
    )
}
fn toml_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn ensure_dir<'a, T: fatfs::ReadWriteSeek>(
    root: &fatfs::Dir<'a, T>,
    path: &str,
) -> anyhow::Result<fatfs::Dir<'a, T>> {
    let mut dir = root.clone();
    for part in path
        .trim_matches('\\')
        .split('\\')
        .filter(|p| !p.is_empty())
    {
        dir = match dir.open_dir(part) {
            Ok(d) => d,
            Err(_) => dir.create_dir(part)?,
        };
    }
    Ok(dir)
}
fn write_fat_file<T: fatfs::ReadWriteSeek>(
    dir: &fatfs::Dir<'_, T>,
    name: &str,
    data: &[u8],
) -> anyhow::Result<()> {
    use std::io::Write;
    let mut f = dir.create_file(name)?;
    f.write_all(data)?;
    f.flush()?;
    Ok(())
}
fn copy_host_file<T: fatfs::ReadWriteSeek>(
    root: &fatfs::Dir<'_, T>,
    dest: &str,
    src: &Path,
) -> anyhow::Result<()> {
    use std::io::Write;
    let normalized = dest.trim_matches('\\');
    let (parent, name) = normalized.rsplit_once('\\').unwrap_or(("", normalized));
    let dir = ensure_dir(root, parent)?;
    let mut input = File::open(src)?;
    let mut output = dir.create_file(name)?;
    io::copy(&mut input, &mut output)?;
    output.flush()?;
    Ok(())
}

fn write_gpt(img: &RawImage, total_lbas: u64, parts: &[Partition]) -> anyhow::Result<()> {
    let mut mbr = [0u8; 512];
    mbr[446 + 4] = 0xee;
    mbr[446 + 8..446 + 12].copy_from_slice(&1u32.to_le_bytes());
    mbr[446 + 12..446 + 16]
        .copy_from_slice(&((total_lbas - 1).min(u32::MAX as u64) as u32).to_le_bytes());
    mbr[510..512].copy_from_slice(&[0x55, 0xaa]);
    positioned_write_all(img, &mbr, 0)?;

    let mut entries = vec![0u8; 128 * 128];
    for (i, p) in parts.iter().enumerate() {
        let e = &mut entries[i * 128..(i + 1) * 128];
        e[..16].copy_from_slice(&p.type_guid);
        let unique = guid_for_partition(i);
        e[16..32].copy_from_slice(&unique);
        e[32..40].copy_from_slice(&p.first_lba.to_le_bytes());
        e[40..48].copy_from_slice(&p.last_lba.to_le_bytes());
        for (n, c) in p.name.encode_utf16().take(36).enumerate() {
            e[56 + n * 2..58 + n * 2].copy_from_slice(&c.to_le_bytes());
        }
    }
    positioned_write_all(img, &entries, 2 * SECTOR)?;
    let entries_crc = crc32fast::hash(&entries);
    let disk_guid = [
        0x53, 0x68, 0x61, 0x72, 0x70, 0x6e, 0x65, 0x73, 0x73, 0x56, 0x4d, 0x00, 0x00, 0x00, 0x00,
        0x01,
    ];
    let mut header = [0u8; 512];
    header[..8].copy_from_slice(b"EFI PART");
    header[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
    header[12..16].copy_from_slice(&92u32.to_le_bytes());
    header[24..32].copy_from_slice(&1u64.to_le_bytes());
    header[32..40].copy_from_slice(&(total_lbas - 1).to_le_bytes());
    header[40..48].copy_from_slice(&34u64.to_le_bytes());
    header[48..56].copy_from_slice(&(total_lbas - 34).to_le_bytes());
    header[56..72].copy_from_slice(&disk_guid);
    header[72..80].copy_from_slice(&2u64.to_le_bytes());
    header[80..84].copy_from_slice(&128u32.to_le_bytes());
    header[84..88].copy_from_slice(&128u32.to_le_bytes());
    header[88..92].copy_from_slice(&entries_crc.to_le_bytes());
    let crc = crc32fast::hash(&header[..92]);
    header[16..20].copy_from_slice(&crc.to_le_bytes());
    positioned_write_all(img, &header, SECTOR)?;
    // Backup entries and header make this a valid GPT even after a truncated primary header.
    positioned_write_all(img, &entries, (total_lbas - 33) * SECTOR)?;
    let mut backup = header;
    backup[24..32].copy_from_slice(&(total_lbas - 1).to_le_bytes());
    backup[32..40].copy_from_slice(&1u64.to_le_bytes());
    backup[72..80].copy_from_slice(&(total_lbas - 33).to_le_bytes());
    backup[16..20].fill(0);
    let crc = crc32fast::hash(&backup[..92]);
    backup[16..20].copy_from_slice(&crc.to_le_bytes());
    positioned_write_all(img, &backup, (total_lbas - 1) * SECTOR)?;
    Ok(())
}
fn guid_for_partition(index: usize) -> [u8; 16] {
    let mut b = [0u8; 16];
    b[..4].copy_from_slice(&((index as u32) + 1).to_le_bytes());
    b[4..].copy_from_slice(b"SHARPNESSVM!");
    b
}
fn positioned_write_all(img: &RawImage, mut data: &[u8], mut off: u64) -> io::Result<()> {
    while !data.is_empty() {
        let n = img.write_at(data, off)?;
        if n == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        off += n as u64;
        data = &data[n..];
    }
    Ok(())
}

struct ImageRange {
    file: File,
    start: u64,
    len: u64,
    pos: u64,
}
impl io::Read for ImageRange {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let available = self.len.saturating_sub(self.pos).min(b.len() as u64) as usize;
        let n = positioned_read(&self.file, &mut b[..available], self.start + self.pos)?;
        self.pos += n as u64;
        Ok(n)
    }
}
impl io::Write for ImageRange {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if self.pos >= self.len {
            return Ok(0);
        }
        let n = positioned_write(
            &self.file,
            &b[..b.len().min((self.len - self.pos) as usize)],
            self.start + self.pos,
        )?;
        self.pos += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.sync_all()
    }
}
impl io::Seek for ImageRange {
    fn seek(&mut self, from: io::SeekFrom) -> io::Result<u64> {
        let p = match from {
            io::SeekFrom::Start(n) => n as i128,
            io::SeekFrom::End(n) => self.len as i128 + n as i128,
            io::SeekFrom::Current(n) => self.pos as i128 + n as i128,
        };
        if p < 0 || p > self.len as i128 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.pos = p as u64;
        Ok(self.pos)
    }
}

#[cfg(windows)]
fn positioned_read(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    use std::os::windows::fs::FileExt;
    file.seek_read(buf, offset)
}
#[cfg(windows)]
fn positioned_write(file: &File, buf: &[u8], offset: u64) -> io::Result<usize> {
    use std::os::windows::fs::FileExt;
    file.seek_write(buf, offset)
}
#[cfg(unix)]
fn positioned_read(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    use std::os::unix::fs::FileExt;
    file.read_at(buf, offset)
}
#[cfg(unix)]
fn positioned_write(file: &File, buf: &[u8], offset: u64) -> io::Result<usize> {
    use std::os::unix::fs::FileExt;
    file.write_at(buf, offset)
}
#[cfg(not(any(windows, unix)))]
fn positioned_read(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = file.try_clone()?;
    f.seek(SeekFrom::Start(offset))?;
    f.read(buf)
}
#[cfg(not(any(windows, unix)))]
fn positioned_write(file: &File, buf: &[u8], offset: u64) -> io::Result<usize> {
    use std::io::{Seek, SeekFrom, Write};
    let mut f = file.try_clone()?;
    f.seek(SeekFrom::Start(offset))?;
    f.write(buf)
}

#[cfg(windows)]
fn set_sparse(file: &File) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::System::{IO::DeviceIoControl, Ioctl::FSCTL_SET_SPARSE};
    let handle = windows::Win32::Foundation::HANDLE(file.as_raw_handle() as _);
    unsafe {
        DeviceIoControl(handle, FSCTL_SET_SPARSE, None, 0, None, 0, None, None)
            .map_err(|e| io::Error::from_raw_os_error(e.code().0 as i32))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn positioned_io_and_read_only() {
        let path = std::env::temp_dir().join(format!("sharpnessvm-raw-{}.img", std::process::id()));
        let image = RawImage::create_sparse(&path, 4096).unwrap();
        assert_eq!(image.len(), 4096);
        image.write_at(b"test", 1024).unwrap();
        assert_eq!(image.write_at(b"x", 4096).unwrap(), 0);
        assert_eq!(image.len(), 4096);
        let mut data = [0; 4];
        image.read_at(&mut data, 1024).unwrap();
        assert_eq!(&data, b"test");
        drop(image);
        let image = RawImage::open(&path, true).unwrap();
        assert!(image.write_at(b"x", 0).is_err());
        drop(image);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn creates_gpt_fat32_and_round_trips_boot_files() {
        let dir =
            std::env::temp_dir().join(format!("sharpnessvm-disk-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let image_path = dir.join("boot.img");
        let kernel = dir.join("vmlinuz");
        let initrd = dir.join("initramfs");
        std::fs::write(&kernel, b"kernel fixture").unwrap();
        std::fs::write(&initrd, b"initrd fixture").unwrap();
        let mut spec = BootDiskSpec::new(&image_path, 160 * 1024 * 1024);
        spec.esp_size_bytes = 64 * 1024 * 1024;
        spec.kernel = Some(kernel);
        spec.initrd = Some(initrd);
        spec.cmdline = "console=ttyS0,115200 rdinit=/bin/sh".into();
        create_boot_disk(&spec).unwrap();
        assert_eq!(
            read_esp_file(&image_path, "\\alpine\\vmlinuz-virt").unwrap(),
            b"kernel fixture"
        );
        assert_eq!(
            read_esp_file(&image_path, "\\alpine\\initramfs-virt").unwrap(),
            b"initrd fixture"
        );
        assert_eq!(
            read_esp_file(&image_path, "\\EFI\\BOOT\\BOOTX64.EFI").unwrap(),
            b"kernel fixture"
        );
        let config =
            String::from_utf8(read_esp_file(&image_path, "\\sharpnessvm\\boot.toml").unwrap())
                .unwrap();
        assert!(config.contains("kernel = \"\\\\alpine\\\\vmlinuz-virt\""));
        assert!(config.contains("cmdline = \"console=ttyS0,115200 rdinit=/bin/sh\""));
        let img = RawImage::open(&image_path, true).unwrap();
        let mut mbr = [0u8; 512];
        img.read_at(&mut mbr, 0).unwrap();
        assert_eq!(&mbr[510..512], &[0x55, 0xaa]);
        assert_eq!(mbr[450], 0xee);
        let mut header = [0u8; 512];
        img.read_at(&mut header, 512).unwrap();
        assert_eq!(&header[..8], b"EFI PART");
        let names: Vec<_> = list_esp(&image_path, "\\alpine")
            .unwrap()
            .into_iter()
            .map(|e| e.0)
            .collect();
        assert!(names.contains(&"vmlinuz-virt".to_string()));
        assert!(names.contains(&"initramfs-virt".to_string()));
        drop(img);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn windows_image_is_marked_sparse_and_unallocated() {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::System::{
            IO::DeviceIoControl,
            Ioctl::{FILE_ALLOCATED_RANGE_BUFFER, FSCTL_QUERY_ALLOCATED_RANGES},
        };
        let path =
            std::env::temp_dir().join(format!("sharpnessvm-sparse-{}.img", std::process::id()));
        let image = RawImage::create_sparse(&path, 1024 * 1024 * 1024).unwrap();
        assert_eq!(image.len(), 1024 * 1024 * 1024);
        let input = FILE_ALLOCATED_RANGE_BUFFER {
            FileOffset: 0,
            Length: image.len() as i64,
        };
        let mut output = [FILE_ALLOCATED_RANGE_BUFFER::default(); 8];
        let mut returned = 0;
        let handle = windows::Win32::Foundation::HANDLE(image.file.as_raw_handle() as _);
        let result = unsafe {
            DeviceIoControl(
                handle,
                FSCTL_QUERY_ALLOCATED_RANGES,
                Some(&input as *const _ as _),
                std::mem::size_of_val(&input) as u32,
                Some(output.as_mut_ptr() as _),
                std::mem::size_of_val(&output) as u32,
                Some(&mut returned),
                None,
            )
        };
        assert!(
            result.is_ok(),
            "sparse image has allocated ranges: {result:?}"
        );
        assert_eq!(
            returned, 0,
            "new sparse image should have no allocated extents"
        );
        drop(image);
        std::fs::remove_file(path).unwrap();
    }
}
