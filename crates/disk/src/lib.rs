use anyhow::Context;
use std::{
    fs::{File, OpenOptions},
    io::{self, Seek},
    path::{Path, PathBuf},
};

mod cache;
use cache::CachedRange;
pub mod macos;
mod sparse;

const ALPINE_ROOT: &str = "https://dl-cdn.alpinelinux.org/alpine";

/// Boots the disk of [`alpine_disk`]. The console goes to the screen (`tty0`) and to COM1; the serial port is listed
/// last so it stays `/dev/console`.
const ALPINE_CMDLINE: &str = "console=tty0 console=ttyS0,115200 modules=loop,squashfs,sd-mod,usb-storage,virtio_pci,virtio_blk quiet alpine_dev=vda1:vfat modloop=/alpine/modloop-virt";

#[derive(serde::Deserialize)]
struct ReleaseRecord {
    flavor: String,
    version: String,
    file: String,
    sha256: String,
}

/// A file of an Alpine release and the hash Alpine publishes for it.
struct Release {
    version: String,
    file: String,
    url: String,
    sha256: String,
}

/// Starts a download. Without the time limits a dead connection would wait forever.
fn get(url: &str) -> anyhow::Result<impl io::Read + use<>> {
    use std::time::Duration;
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    let agent = AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_recv_body(Some(Duration::from_secs(30 * 60)))
            .build()
            .into()
    });
    let response = agent.get(url).call().with_context(|| format!("downloading {url}"))?;
    Ok(response.into_parts().1.into_reader())
}

/// A GET, or a POST of `body`, with a cookie. The body of the answer may take hours: it is for big downloads.
fn request(url: &str, cookie: &str, body: Option<&str>) -> anyhow::Result<ureq::http::Response<ureq::Body>> {
    use std::time::Duration;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_recv_body(Some(Duration::from_secs(12 * 3600)))
        .user_agent("InternetRecovery/1.0")
        .build()
        .into();
    let answer = match body {
        Some(b) => agent.post(url).header("Cookie", cookie).header("Content-Type", "text/plain").send(b),
        None => agent.get(url).header("Cookie", cookie).call(),
    };
    answer.with_context(|| format!("downloading {url}"))
}

/// Text files here are small; the limit is for a server that sends something else.
fn get_text(url: &str) -> anyhow::Result<String> {
    use std::io::Read;
    let mut text = String::new();
    get(url)?.take(4 << 20).read_to_string(&mut text)?;
    Ok(text)
}

/// Finds `flavor` in the list of current releases: `version`, or the latest one.
fn find_release(flavor: &str, extension: &str, version: Option<&str>) -> anyhow::Result<Release> {
    let yaml = get_text(&format!("{ALPINE_ROOT}/latest-stable/releases/x86_64/latest-releases.yaml"))?;
    let releases: Vec<ReleaseRecord> = serde_yaml::from_str(&yaml)?;
    let latest = releases
        .iter()
        .find(|r| r.flavor == flavor)
        .ok_or_else(|| anyhow::anyhow!("latest-releases.yaml has no {flavor} record"))?;
    let version = version.unwrap_or(&latest.version).to_owned();
    anyhow::ensure!(is_release_version(&version), "version must be a full release version such as 3.25.1");
    let record = releases.iter().find(|r| r.flavor == flavor && r.version == version);
    let file = record.map_or_else(|| format!("{flavor}-{version}-x86_64.{extension}"), |r| r.file.clone());
    ensure_file_name(&file)?;
    let branch = version.split('.').take(2).collect::<Vec<_>>().join(".");
    let url = format!("{ALPINE_ROOT}/v{branch}/releases/x86_64/{file}");
    let sha256 = match record {
        Some(r) => r.sha256.clone(),
        None => {
            let sidecar = get_text(&format!("{url}.sha256"))?;
            let sha = sidecar.split_whitespace().next();
            sha.ok_or_else(|| anyhow::anyhow!("empty SHA-256 sidecar for {file}"))?.to_owned()
        }
    };
    Ok(Release { version, file, url, sha256 })
}

fn is_release_version(version: &str) -> bool {
    version.split('.').count() == 3 && version.split('.').all(|n| n.parse::<u32>().is_ok())
}

/// Names that come from a server or an image must not lead out of the directory they are put in.
fn ensure_file_name(name: &str) -> anyhow::Result<()> {
    let plain = !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', ':']);
    anyhow::ensure!(plain, "invalid file name {name:?}");
    Ok(())
}

/// The version in `cache` (`wanted`, or else the newest) that has `marker`, which is written after everything else.
fn cached_version(cache: &Path, marker: &str, wanted: Option<&str>) -> Option<PathBuf> {
    let number = |v: &str| v.split('.').map(|n| n.parse::<u32>().ok()).collect::<Vec<_>>();
    std::fs::read_dir(cache)
        .ok()?
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|v| is_release_version(v) && wanted.is_none_or(|w| w == v) && cache.join(v).join(marker).is_file())
        .max_by_key(|v| number(v))
        .map(|v| cache.join(v))
}

/// Downloads `url` to `dest`, which only exists afterwards if the hash is right.
fn download_verified(url: &str, sha256: &str, dest: &Path) -> anyhow::Result<()> {
    use sha2::{Digest, Sha256};
    use std::io::{Read, Write};
    let mut body = get(url)?;
    let mut tmp = dest.as_os_str().to_owned();
    tmp.push(".download");
    let tmp = PathBuf::from(tmp);
    let result = (|| -> anyhow::Result<()> {
        let mut file = File::create(&tmp)?;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 128 * 1024];
        loop {
            let n = body.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            file.write_all(&buf[..n])?;
        }
        file.sync_all()?;
        drop(file);
        let right = format!("{:x}", hasher.finalize()).eq_ignore_ascii_case(sha256);
        anyhow::ensure!(right, "SHA-256 mismatch in {url}");
        std::fs::rename(&tmp, dest)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

const ISO_MARKER: &str = ".verified-iso-sha256";
const NETBOOT_MARKER: &str = ".verified-archive-sha256";

fn marker_says(marker: &Path, sha256: &str) -> bool {
    std::fs::read_to_string(marker).is_ok_and(|sha| sha.trim().eq_ignore_ascii_case(sha256))
}

/// Downloads and verifies the official Alpine virt ISO, caching it by full version. Without internet, a cached one.
pub fn fetch_alpine_iso(
    dest_dir: impl AsRef<Path>,
    version: Option<&str>,
) -> anyhow::Result<PathBuf> {
    let cache = dest_dir.as_ref();
    let release = match find_release("alpine-virt", "iso", version) {
        Ok(r) => r,
        Err(e) => {
            let dir = cached_version(cache, ISO_MARKER, version).ok_or(e)?;
            let mut files = std::fs::read_dir(&dir)?.flatten().map(|e| e.path());
            return files.find(|p| p.extension().is_some_and(|x| x == "iso")).context("the cached ISO is gone");
        }
    };
    let out_dir = cache.join(&release.version);
    let (out, marker) = (out_dir.join(&release.file), out_dir.join(ISO_MARKER));
    if out.is_file() && marker_says(&marker, &release.sha256) {
        return Ok(out);
    }
    std::fs::create_dir_all(&out_dir)?;
    let _ = std::fs::remove_file(&marker);
    download_verified(&release.url, &release.sha256, &out)?;
    std::fs::write(&marker, &release.sha256)?;
    Ok(out)
}

#[derive(Clone, Debug)]
struct IsoEntry {
    name: String,
    extent: u32,
    size: u32,
    directory: bool,
}

/// Small ISO9660 reader for the plain ISO9660/Joliet directory structures used by Alpine.
struct Iso9660 {
    file: File,
    joliet: bool,
}

impl Iso9660 {
    fn open(path: &Path) -> anyhow::Result<Self> {
        use std::io::{Read, Seek, SeekFrom};
        let mut file = File::open(path)?;
        let mut primary_root = None;
        let mut joliet_root = None;
        for sector in 16..=64u64 {
            file.seek(SeekFrom::Start(sector * 2048))?;
            let mut pvd = [0u8; 2048];
            file.read_exact(&mut pvd)?;
            if &pvd[1..6] != b"CD001" {
                continue;
            }
            match pvd[0] {
                1 => primary_root = Some(pvd[156..190].to_vec()),
                2 if pvd[88] == b'%'
                    && pvd[89] == b'/'
                    && matches!(pvd[90], b'@'..=b'C' | b'E') =>
                {
                    joliet_root = Some(pvd[156..190].to_vec())
                }
                255 => break,
                _ => {}
            }
        }
        let (root, use_joliet) = if let Some(root) = joliet_root {
            (root, true)
        } else {
            (
                primary_root
                    .ok_or_else(|| anyhow::anyhow!("ISO has no primary volume descriptor"))?,
                false,
            )
        };
        let root = parse_iso_record(&root, use_joliet)?;
        anyhow::ensure!(root.directory, "ISO root record is not a directory");
        Ok(Self {
            file,
            joliet: use_joliet,
        })
    }

    fn children(&mut self, dir: &IsoEntry) -> anyhow::Result<Vec<IsoEntry>> {
        use std::io::{Read, Seek, SeekFrom};
        anyhow::ensure!(dir.directory, "ISO path component is not a directory");
        self.file
            .seek(SeekFrom::Start(u64::from(dir.extent) * 2048))?;
        let mut data = vec![0; dir.size as usize];
        self.file.read_exact(&mut data)?;
        let mut entries = Vec::new();
        let mut offset = 0;
        while offset < data.len() {
            let length = data[offset] as usize;
            if length == 0 {
                offset = ((offset / 2048) + 1) * 2048;
                continue;
            }
            anyhow::ensure!(
                length >= 34 && offset + length <= data.len(),
                "invalid ISO directory record"
            );
            let entry = parse_iso_record(&data[offset..offset + length], self.joliet)?;
            if entry.name != "." && entry.name != ".." {
                entries.push(entry);
            }
            offset += length;
        }
        Ok(entries)
    }

    fn find(&mut self, path: &str) -> anyhow::Result<IsoEntry> {
        let mut dir = parse_iso_record(&self.root_record()?, self.joliet)?;
        for component in path.trim_matches('/').split('/') {
            let children = self.children(&dir)?;
            let next = children
                .iter()
                .find(|entry| {
                    entry
                        .name
                        .split(';')
                        .next()
                        .unwrap_or(&entry.name)
                        .eq_ignore_ascii_case(component)
                })
                .cloned()
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "ISO path not found: /{path} (missing {component}; entries: {})",
                        children
                            .iter()
                            .map(|entry| entry.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                })?;
            dir = next;
        }
        Ok(dir)
    }

    fn root_record(&mut self) -> anyhow::Result<Vec<u8>> {
        use std::io::{Read, Seek, SeekFrom};
        for sector in 16..=64u64 {
            self.file.seek(SeekFrom::Start(sector * 2048))?;
            let mut descriptor = [0u8; 2048];
            self.file.read_exact(&mut descriptor)?;
            if &descriptor[1..6] == b"CD001" {
                let is_joliet = descriptor[0] == 2
                    && descriptor[88] == b'%'
                    && descriptor[89] == b'/'
                    && matches!(descriptor[90], b'@'..=b'C' | b'E');
                if (self.joliet && is_joliet) || (!self.joliet && descriptor[0] == 1) {
                    return Ok(descriptor[156..190].to_vec());
                }
                if descriptor[0] == 255 {
                    break;
                }
            }
        }
        anyhow::bail!("ISO root directory descriptor is missing")
    }

    fn copy_file(&mut self, entry: &IsoEntry, dest: &Path) -> anyhow::Result<()> {
        use std::io::{Read, Seek, SeekFrom, Write};
        anyhow::ensure!(!entry.directory, "ISO source is a directory");
        self.file
            .seek(SeekFrom::Start(u64::from(entry.extent) * 2048))?;
        let mut out = File::create(dest)?;
        let mut remaining = entry.size as u64;
        let mut buf = [0u8; 128 * 1024];
        while remaining > 0 {
            let count = remaining.min(buf.len() as u64) as usize;
            let n = self.file.read(&mut buf[..count])?;
            anyhow::ensure!(n > 0, "unexpected end of ISO file");
            out.write_all(&buf[..n])?;
            remaining -= n as u64;
        }
        out.sync_all()?;
        Ok(())
    }

    fn extract_tree(&mut self, entry: &IsoEntry, host: &Path) -> anyhow::Result<()> {
        if entry.directory {
            std::fs::create_dir_all(host)?;
            for child in self.children(entry)? {
                let name = child.name.split(';').next().unwrap_or(&child.name);
                ensure_file_name(name)?;
                self.extract_tree(&child, &host.join(name))?;
            }
        } else {
            if let Some(parent) = host.parent() {
                std::fs::create_dir_all(parent)?;
            }
            self.copy_file(entry, host)?;
        }
        Ok(())
    }
}

/// A disk with a complete Alpine that starts without internet, from the official ISO (cached in `cache`).
pub fn alpine_disk(cache: impl AsRef<Path>, version: Option<&str>, out: impl Into<PathBuf>, size: u64) -> anyhow::Result<BootDiskSpec> {
    let iso = fetch_alpine_iso(cache, version)?;
    let root = extract_alpine_iso(&iso, iso.with_file_name("iso-root"))?;
    let mut spec = BootDiskSpec::new(out, size);
    spec.kernel = Some(root.join("boot/vmlinuz-virt"));
    spec.initrd = Some(root.join("boot/initramfs-virt"));
    spec.modloop = Some(root.join("boot/modloop-virt"));
    spec.alpine_root = Some(root);
    spec.kernel_esp_path = "\\alpine\\vmlinuz-virt".into();
    spec.initrd_esp_path = "\\alpine\\initramfs-virt".into();
    spec.cmdline = ALPINE_CMDLINE.into();
    Ok(spec)
}

/// Extracts the boot payload, APK repository, and release metadata from an Alpine ISO.
pub fn extract_alpine_iso(
    iso_path: impl AsRef<Path>,
    dest_dir: impl AsRef<Path>,
) -> anyhow::Result<PathBuf> {
    let dest = dest_dir.as_ref();
    // Written last: the files alone do not tell a complete extraction from one that was interrupted.
    let marker = dest.join(".extracted");
    if marker.is_file() {
        return Ok(dest.to_path_buf());
    }
    std::fs::create_dir_all(dest)?;
    let mut iso = Iso9660::open(iso_path.as_ref())?;
    for path in [
        "boot/vmlinuz-virt",
        "boot/initramfs-virt",
        "boot/modloop-virt",
        "apks",
    ] {
        let entry = iso.find(path)?;
        iso.extract_tree(&entry, &dest.join(path))?;
    }
    if let Ok(release) = iso.find(".alpine-release") {
        iso.copy_file(&release, &dest.join(".alpine-release"))?;
    }
    anyhow::ensure!(
        dest.join("apks/x86_64/APKINDEX.tar.gz").is_file(),
        "Alpine ISO APK repository index is missing"
    );
    File::create(&marker)?;
    Ok(dest.to_path_buf())
}

fn parse_iso_record(record: &[u8], joliet: bool) -> anyhow::Result<IsoEntry> {
    anyhow::ensure!(
        record.len() >= 34 && record[0] as usize <= record.len(),
        "invalid ISO record"
    );
    let name_len = record[32] as usize;
    anyhow::ensure!(33 + name_len <= record.len(), "invalid ISO filename record");
    let raw = &record[33..33 + name_len];
    let name = if raw == [0] {
        ".".to_owned()
    } else if raw == [1] {
        "..".to_owned()
    } else if joliet {
        String::from_utf16(
            &raw.chunks_exact(2)
                .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
                .collect::<Vec<_>>(),
        )?
    } else {
        String::from_utf8_lossy(raw).into_owned()
    };
    Ok(IsoEntry {
        name,
        extent: u32::from_le_bytes(record[2..6].try_into().unwrap()),
        size: u32::from_le_bytes(record[10..14].try_into().unwrap()),
        directory: record[25] & 2 != 0,
    })
}

/// Downloads and verifies the official Alpine netboot release archive, caching its boot files. Without internet, cached
/// ones.
pub fn fetch_alpine(dest_dir: impl AsRef<Path>, version: Option<&str>) -> anyhow::Result<PathBuf> {
    const FILES: [&str; 3] = ["vmlinuz-virt", "initramfs-virt", "modloop-virt"];
    let cache = dest_dir.as_ref();
    let release = match find_release("alpine-netboot", "tar.gz", version) {
        Ok(r) => r,
        Err(e) => return cached_version(cache, NETBOOT_MARKER, version).ok_or(e),
    };
    let out = cache.join(&release.version);
    let marker = out.join(NETBOOT_MARKER);
    if FILES.iter().all(|n| out.join(n).is_file()) && marker_says(&marker, &release.sha256) {
        return Ok(out);
    }
    std::fs::create_dir_all(&out)?;
    let _ = std::fs::remove_file(&marker);
    let archive = out.join(&release.file);
    download_verified(&release.url, &release.sha256, &archive)?;
    let result = (|| -> anyhow::Result<()> {
        let mut found = std::collections::HashSet::new();
        for item in tar::Archive::new(flate2::read::GzDecoder::new(File::open(&archive)?)).entries()? {
            let mut item = item?;
            let path = item.path()?.into_owned();
            let Some(name) = FILES.into_iter().find(|n| path.file_name().is_some_and(|f| f == *n)) else { continue };
            let mut dest = File::create(out.join(name))?;
            io::copy(&mut item, &mut dest)?;
            dest.sync_all()?;
            found.insert(name);
        }
        for name in FILES {
            anyhow::ensure!(found.contains(name), "{name} missing from Alpine release archive");
        }
        Ok(())
    })();
    let _ = std::fs::remove_file(&archive);
    result?;
    std::fs::write(&marker, &release.sha256)?;
    Ok(out)
}

/// The EFI System Partition of an image.
fn open_esp(img: &RawImage) -> anyhow::Result<CachedRange> {
    let mut header = [0; 512];
    img.read_at(&mut header, SECTOR)?;
    anyhow::ensure!(
        &header[..8] == b"EFI PART",
        "image has no primary GPT header"
    );
    let entries_lba = u64::from_le_bytes(header[72..80].try_into().unwrap());
    anyhow::ensure!(entries_lba < img.len() / SECTOR, "the GPT does not fit the image");
    let mut entries = vec![0u8; 128 * 128];
    img.read_at(&mut entries, entries_lba * SECTOR)?;
    let entry = entries
        .chunks_exact(128)
        .find(|e| e[..16] == ESP_GUID)
        .ok_or_else(|| anyhow::anyhow!("image has no EFI System Partition"))?;
    let (first, last) = (u64::from_le_bytes(entry[32..40].try_into().unwrap()), u64::from_le_bytes(entry[40..48].try_into().unwrap()));
    anyhow::ensure!(first <= last && last < img.len() / SECTOR, "the EFI System Partition does not fit the image");
    let range = ImageRange {
        file: img.file.try_clone()?,
        start: first * SECTOR,
        len: (last - first + 1) * SECTOR,
        pos: 0,
    };
    Ok(CachedRange::new(range))
}

/// Lists entries in a directory on the EFI System Partition.
pub fn list_esp(
    image_path: impl AsRef<Path>,
    path: &str,
) -> anyhow::Result<Vec<(String, u64, bool)>> {
    let img = RawImage::open(image_path, true)?;
    let fs = fatfs::FileSystem::new(open_esp(&img)?, fatfs::FsOptions::new())?;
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
    let fs = fatfs::FileSystem::new(open_esp(&img)?, fatfs::FsOptions::new())?;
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

/// Writes (or replaces) one file on the ESP of an existing image, creating the parent directories.
pub fn put_esp_file(image_path: impl AsRef<Path>, dest: &str, data: &[u8]) -> anyhow::Result<()> {
    use std::io::Write;
    let img = RawImage::open(image_path, false)?;
    let range = open_esp(&img)?.shared();
    let fs = fatfs::FileSystem::new(range.clone(), fatfs::FsOptions::new())?;
    let normalized = dest.trim_matches('\\');
    let (parent, name) = normalized.rsplit_once('\\').unwrap_or(("", normalized));
    let dir = ensure_dir(&fs.root_dir(), parent)?;
    let mut file = dir.create_file(name)?;
    file.truncate()?;
    file.write_all(data)?;
    file.flush()?;
    drop(file);
    drop(dir);
    fs.unmount()?;
    range.write_back()?;
    img.flush()?;
    Ok(())
}

/// A raw image backed by a file. Positioned I/O makes concurrent worker access safe.
pub struct RawImage {
    file: File,
    len: u64,
    read_only: bool,
}

impl RawImage {
    pub fn open(path: impl AsRef<Path>, read_only: bool) -> io::Result<Self> {
        let mut options = OpenOptions::new();
        options.read(true).write(!read_only);
        // To change an image nobody else may be writing to it, least of all a running VM.
        #[cfg(windows)]
        if !read_only {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_SHARE_READ: u32 = 1;
            options.share_mode(FILE_SHARE_READ);
        }
        let file = options.open(path)?;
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

    pub fn allocated_ranges(&self) -> io::Result<Vec<std::ops::Range<u64>>> {
        sparse::allocated_ranges(&self.file, self.len)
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
    /// A directory containing an `apks` tree and optional `.alpine-release`.
    pub alpine_root: Option<PathBuf>,
    pub kernel_esp_path: String,
    pub initrd_esp_path: String,
    pub cmdline: String,
    pub linux_partition: bool,
    /// More boot menu entries that boot the same kernel and initrd with their own command line.
    pub extra_entries: Vec<ExtraEntry>,
}

/// A boot menu entry added after the main one (same kernel/initrd, different command line).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtraEntry {
    pub name: String,
    pub title: String,
    pub cmdline: String,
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
            alpine_root: None,
            cmdline: String::new(),
            linux_partition: true,
            extra_entries: Vec::new(),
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
    if let Some(root) = &spec.alpine_root {
        anyhow::ensure!(
            root.join("apks/x86_64/APKINDEX.tar.gz").is_file(),
            "Alpine APK repository index missing from {}",
            root.display()
        );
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

    let mut range = CachedRange::new(ImageRange {
        file: img.file.try_clone()?,
        start: esp_first * SECTOR,
        len: spec.esp_size_bytes,
        pos: 0,
    });
    fatfs::format_volume(
        &mut range,
        fatfs::FormatVolumeOptions::new()
            .fat_type(fatfs::FatType::Fat32)
            .volume_label(*b"SHARPNESSVM"),
    )?;
    range.seek(io::SeekFrom::Start(0))?;
    let range = range.shared();
    let fs = fatfs::FileSystem::new(range.clone(), fatfs::FsOptions::new())?;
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
    if let Some(alpine_root) = &spec.alpine_root {
        let apks = alpine_root.join("apks");
        copy_host_tree(&root, "\\apks", &apks)?;
        let release = alpine_root.join(".alpine-release");
        if release.is_file() {
            copy_host_file(&root, "\\.alpine-release", &release)?;
        }
    }
    drop(cfg_dir);
    drop(root);
    fs.unmount()?;
    range.write_back()?;
    img.flush()?;
    Ok(())
}

fn boot_config(spec: &BootDiskSpec) -> String {
    if spec.kernel.is_none() {
        return "timeout_ms = 3000\n".into();
    }
    let mut out = format!(
        "timeout_ms = 3000\ndefault = \"alpine\"\n\n[[entry]]\nname = \"alpine\"\ntitle = \"Alpine Linux (virt)\"\nkernel = \"{}\"\ninitrd = \"{}\"\ncmdline = \"{}\"\n",
        toml_escape(&spec.kernel_esp_path),
        toml_escape(&spec.initrd_esp_path),
        toml_escape(&spec.cmdline)
    );
    for e in &spec.extra_entries {
        out.push_str(&format!(
            "\n[[entry]]\nname = \"{}\"\ntitle = \"{}\"\nkernel = \"{}\"\ninitrd = \"{}\"\ncmdline = \"{}\"\n",
            toml_escape(&e.name),
            toml_escape(&e.title),
            toml_escape(&spec.kernel_esp_path),
            toml_escape(&spec.initrd_esp_path),
            toml_escape(&e.cmdline)
        ));
    }
    out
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

fn copy_host_tree<T: fatfs::ReadWriteSeek>(
    root: &fatfs::Dir<'_, T>,
    dest: &str,
    source: &Path,
) -> anyhow::Result<()> {
    let target = ensure_dir(root, dest)?;
    for item in std::fs::read_dir(source)? {
        let item = item?;
        let name = item.file_name().to_string_lossy().into_owned();
        let path = item.path();
        if path.is_dir() {
            copy_host_tree(
                root,
                &format!("{}\\{}", dest.trim_end_matches('\\'), name),
                &path,
            )?;
        } else {
            let mut input = File::open(path)?;
            let mut output = target.create_file(&name)?;
            io::copy(&mut input, &mut output)?;
            use std::io::Write;
            output.flush()?;
        }
    }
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
            .map_err(|e| io::Error::from_raw_os_error(e.code().0))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iso_record(name: &[u8], extent: u32, size: u32, directory: bool) -> Vec<u8> {
        let len = 33 + name.len() + usize::from(name.len() % 2 == 0);
        let mut record = vec![0; len];
        record[0] = len as u8;
        record[2..6].copy_from_slice(&extent.to_le_bytes());
        record[6..10].copy_from_slice(&extent.to_be_bytes());
        record[10..14].copy_from_slice(&size.to_le_bytes());
        record[14..18].copy_from_slice(&size.to_be_bytes());
        record[25] = if directory { 2 } else { 0 };
        record[28..30].copy_from_slice(&1u16.to_le_bytes());
        record[30..32].copy_from_slice(&1u16.to_be_bytes());
        record[32] = name.len() as u8;
        record[33..33 + name.len()].copy_from_slice(name);
        record
    }

    #[test]
    fn reads_directory_and_file_from_minimal_iso9660_image() {
        use std::io::{Seek, SeekFrom, Write};
        let path = std::env::temp_dir().join(format!("sharpnessvm-iso-{}.iso", std::process::id()));
        let mut bytes = vec![0; 21 * 2048];
        let pvd = &mut bytes[16 * 2048..17 * 2048];
        pvd[0] = 1;
        pvd[1..6].copy_from_slice(b"CD001");
        pvd[6] = 1;
        let root = iso_record(&[0], 19, 2048, true);
        pvd[156..156 + root.len()].copy_from_slice(&root);
        let term = &mut bytes[17 * 2048..18 * 2048];
        term[0] = 255;
        term[1..6].copy_from_slice(b"CD001");
        term[6] = 1;
        let directory = &mut bytes[19 * 2048..20 * 2048];
        let dot = iso_record(&[0], 19, 2048, true);
        let dotdot = iso_record(&[1], 19, 2048, true);
        let file = iso_record(b"HELLO.TXT;1", 20, 5, false);
        let mut offset = 0;
        for record in [&dot, &dotdot, &file] {
            directory[offset..offset + record.len()].copy_from_slice(record);
            offset += record.len();
        }
        bytes[20 * 2048..20 * 2048 + 5].copy_from_slice(b"hello");
        {
            let mut out = File::create(&path).unwrap();
            out.write_all(&bytes).unwrap();
            out.seek(SeekFrom::Start(0)).unwrap();
        }
        let mut iso = Iso9660::open(&path).unwrap();
        let entry = iso.find("hello.txt").unwrap();
        let extracted = path.with_extension("txt");
        iso.copy_file(&entry, &extracted).unwrap();
        assert_eq!(std::fs::read(&extracted).unwrap(), b"hello");
        std::fs::remove_file(path).unwrap();
        std::fs::remove_file(extracted).unwrap();
    }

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
        put_esp_file(&image_path, "\\tools\\startup.nsh", b"echo first").unwrap();
        put_esp_file(&image_path, "\\tools\\startup.nsh", b"echo second, longer").unwrap();
        assert_eq!(
            read_esp_file(&image_path, "\\tools\\startup.nsh").unwrap(),
            b"echo second, longer"
        );
        assert_eq!(
            read_esp_file(&image_path, "\\alpine\\vmlinuz-virt").unwrap(),
            b"kernel fixture"
        );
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
