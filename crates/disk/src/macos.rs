//! Everything a macOS VM starts with: a disk with OpenCore, made for the virtual machine and the same on every PC, and
//! Apple's recovery system, which installs macOS. OpenCore and its two kexts come from their releases, the recovery
//! system from the server Macs get theirs from. Nothing of this is part of SharpnessVM.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use anyhow::{Context, Result, ensure};
use rsa::{BigUint, Pkcs1v15Sign, RsaPublicKey};
use sha2::{Digest, Sha256};

/// `guest/macos/config.py` makes it, for the release of OpenCore below.
const CONFIG: &str = include_str!("macos/config.plist");
/// What stands in `CONFIG` for the values each VM has of its own.
const UUID: &str = "00000000-0000-0000-0000-000000000000";
const ROM: &str = "ESIzRFVm";

const GITHUB: &str = "https://github.com/acidanthera";
const OPENCORE: (&str, &str) = ("OpenCorePkg/releases/download/1.0.8/OpenCore-1.0.8-RELEASE.zip", "2011e8b7216ecb2645d97ea710df965947edd406846e92050b9bc4190be6d27b");
const LILU: (&str, &str) = ("Lilu/releases/download/1.7.2/Lilu-1.7.2-RELEASE.zip", "53967d7dcfaab01023a33df2e969a89522f13d6654a6a56ac4711b62dabf3ab8");
const VIRTUAL_SMC: (&str, &str) = ("VirtualSMC/releases/download/1.3.8/VirtualSMC-1.3.8-RELEASE.zip", "2e29a8aaf91b4eb0bcdf5913ed17e70f5cf76531122acd4132eff7813a54de8b");

const RECOVERY: &str = "https://osrecovery.apple.com";
/// The model whose first recovery system is macOS Sonoma.
const SONOMA_BOARD: &str = "Mac-827FAC58A8FDFA22";

/// Where [`prepare`] is.
pub enum Step {
    OpenCore,
    /// Percent of the recovery system.
    Recovery(u64),
    Unpacking,
}

/// Makes `opencore.img` and `recovery.img` in `dir`. The small downloads stay in `cache`.
pub fn prepare(cache: &Path, dir: &Path, progress: &mut dyn FnMut(Step)) -> Result<()> {
    progress(Step::OpenCore);
    std::fs::create_dir_all(cache)?;
    std::fs::write(dir.join("opencore.img"), opencore_disk(cache)?)?;
    let dmg = dir.join("recovery.dmg");
    download_recovery(&dmg, &mut |percent| progress(Step::Recovery(percent)))?;
    progress(Step::Unpacking);
    unpack_dmg(&dmg, &dir.join("recovery.img"))?;
    std::fs::remove_file(&dmg)?;
    Ok(())
}

fn opencore_disk(cache: &Path) -> Result<Vec<u8>> {
    let release = |(path, sha256): (&str, &str)| -> Result<Vec<u8>> {
        let file = cache.join(path.rsplit('/').next().unwrap());
        let good = |raw: &Vec<u8>| format!("{:x}", Sha256::digest(raw)) == sha256;
        if let Some(raw) = std::fs::read(&file).ok().filter(good) {
            return Ok(raw);
        }
        crate::download_verified(&format!("{GITHUB}/{path}"), sha256, &file)?;
        Ok(std::fs::read(&file)?)
    };
    let (oc, lilu, smc) = (release(OPENCORE)?, release(LILU)?, release(VIRTUAL_SMC)?);
    let id = random();
    let hex: String = id.iter().map(|b| format!("{b:02X}")).collect();
    // A random UUID says so in two places.
    let uuid = format!("{}-{}-4{}-A{}-{}", &hex[..8], &hex[8..12], &hex[13..16], &hex[17..20], &hex[20..]);
    let config = CONFIG.replace(UUID, &uuid).replace(ROM, &base64(&[2, id[1], id[2], id[3], id[4], id[5]]));
    let mut files = vec![
        ("EFI/OC/config.plist".to_string(), config.into_bytes()),
        ("EFI/BOOT/.contentVisibility".into(), b"Disabled".to_vec()), // OpenCore does not list itself
        ("EFI/BOOT/BOOTX64.EFI".into(), unzip(&oc, "X64/EFI/BOOT/BOOTx64.efi")?),
        ("EFI/OC/OpenCore.efi".into(), unzip(&oc, "X64/EFI/OC/OpenCore.efi")?),
    ];
    for name in ["OpenRuntime", "OpenPartitionDxe", "OpenHfsPlus"] {
        files.push((format!("EFI/OC/Drivers/{name}.efi"), unzip(&oc, &format!("X64/EFI/OC/Drivers/{name}.efi"))?));
    }
    for (zip, folder, name) in [(&lilu, "", "Lilu"), (&smc, "Kexts/", "VirtualSMC")] {
        for file in ["Info.plist".to_string(), format!("MacOS/{name}")] {
            let path = format!("{name}.kext/Contents/{file}");
            files.push((format!("EFI/OC/Kexts/{path}"), unzip(zip, &format!("{folder}{path}"))?));
        }
    }
    let files: Vec<_> = files.iter().map(|(path, data)| (path.as_str(), data.as_slice())).collect();
    Ok(fwcore::mkdisk::build_disk(&files, 64))
}

/// From the system's random numbers, which the standard library uses for its hash maps.
fn random() -> [u8; 16] {
    use std::hash::{BuildHasher, Hasher};
    let part = || std::hash::RandomState::new().build_hasher().finish().to_le_bytes();
    let mut out = [0; 16];
    out[..8].copy_from_slice(&part());
    out[8..].copy_from_slice(&part());
    out
}

fn base64(data: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    assert!(data.len() % 3 == 0, "no padding here");
    let group = |c: &[u8]| u32::from_be_bytes([0, c[0], c[1], c[2]]);
    data.chunks(3).flat_map(|c| [18, 12, 6, 0].map(|s| LETTERS[(group(c) >> s & 63) as usize] as char)).collect()
}

fn unbase64(text: &str) -> Option<Vec<u8>> {
    let (mut out, mut bits, mut have) = (vec![], 0u32, 0);
    for c in text.bytes().filter(|c| !c.is_ascii_whitespace() && *c != b'=') {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        (bits, have) = (bits << 6 | u32::from(v), have + 6);
        if have >= 8 {
            have -= 8;
            out.push((bits >> have) as u8);
        }
    }
    Some(out)
}

fn le(raw: &[u8], at: usize, size: usize) -> Option<usize> {
    Some(raw.get(at..at.checked_add(size)?)?.iter().rev().fold(0, |v, b| v << 8 | *b as usize))
}

/// One file of a zip archive in memory.
fn unzip(zip: &[u8], name: &str) -> Result<Vec<u8>> {
    let find = || {
        let end = zip.windows(4).rposition(|w| w == b"PK\x05\x06")?;
        let (count, mut at) = (le(zip, end + 10, 2)?, le(zip, end + 16, 4)?);
        for _ in 0..count {
            let (how, packed, size) = (le(zip, at + 10, 2)?, le(zip, at + 20, 4)?, le(zip, at + 24, 4)?);
            let (n, extra, comment, local) = (le(zip, at + 28, 2)?, le(zip, at + 30, 2)?, le(zip, at + 32, 2)?, le(zip, at + 42, 4)?);
            if zip.get(at + 46..at + 46 + n)? == name.as_bytes() {
                let start = local + 30 + le(zip, local + 26, 2)? + le(zip, local + 28, 2)?;
                return Some((how, zip.get(start..start + packed)?, size));
            }
            at += 46 + n + extra + comment;
        }
        None
    };
    let (how, packed, size) = find().with_context(|| format!("{name} is not in the archive"))?;
    let mut out = Vec::with_capacity(size.min(64 << 20));
    match how {
        0 => out.extend(packed),
        8 => drop(flate2::read::DeflateDecoder::new(packed).read_to_end(&mut out)?),
        _ => anyhow::bail!("{name}: unknown compression {how}"),
    }
    ensure!(out.len() == size, "{name} is damaged");
    Ok(out)
}

/// The key Macs check their recovery system with, from their firmware.
const APPLE_KEY: &[u8] = b"C3E748CAD9CD384329E10E25A91E43E1A762FF529ADE578C935BDDF9B13F2179D4855E6FC89E9E29CA12517D17DFA1EDCE0BEBF0EA7B461FFE61D94E2BDF72C196F89ACD3536B644064014DAE25A15DB6BB0852ECBD120916318D1CCDEA3C84C92ED743FC176D0BACA920D3FCF3158AFF731F88CE0623182A8ED67E650515F75745909F07D415F55FC15A35654D118C55A462D37A3ACDA08612F3F3F6571761EFCCBCC299AEE99B3A4FD6212CCFFF5EF37A2C334E871191F7E1C31960E010A54E86FA3F62E6D6905E1CD57732410A3EB0C6B4DEFDABE9F59BF1618758C751CD56CEF851D1C0EAA1C558E37AC108DA9089863D20E2E7E4BF475EC66FE6B3EFDCF";

/// Checks Apple's signature of a chunk list and returns the size and the SHA-256 of every piece of the image.
fn read_chunklist(raw: &[u8]) -> Result<Vec<(usize, [u8; 32])>> {
    let parts = || {
        let good = raw.starts_with(b"CNKL") && le(raw, 4, 4)? == 0x24 && raw.get(8..11)? == [1, 1, 1] && le(raw, 20, 8)? == 0x24;
        let signature = 0x24 + le(raw, 12, 8)?.checked_mul(0x24)?;
        (good && le(raw, 28, 8)? == signature && raw.len() == signature + 256).then(|| raw.split_at(signature))
    };
    let (list, signature) = parts().context("the list of pieces of the recovery system is damaged")?;
    let key = RsaPublicKey::new(BigUint::parse_bytes(APPLE_KEY, 16).unwrap(), 65537u32.into()).expect("a good key");
    let signature: Vec<u8> = signature.iter().rev().copied().collect();
    key.verify(Pkcs1v15Sign::new::<Sha256>(), &Sha256::digest(list), &signature).ok().context("the recovery system is not signed by Apple")?;
    Ok(list[0x24..].chunks(0x24).map(|c| (le(c, 0, 4).unwrap(), c[4..].try_into().unwrap())).collect())
}

/// Downloads the recovery system piece by piece. The transfer is not encrypted: the signature is what makes it safe.
fn download_recovery(dest: &Path, progress: &mut dyn FnMut(u64)) -> Result<()> {
    let hex = |bytes: usize| -> String { (0..bytes.div_ceil(16)).flat_map(|_| random()).map(|b| format!("{b:02X}")).collect::<String>()[..bytes * 2].into() };
    let session = crate::request(&format!("{RECOVERY}/"), "", None)?;
    let cookie = session.headers().get("set-cookie").and_then(|c| c.to_str().ok()?.split(';').next()).unwrap_or("").to_string();
    // Random numbers where a Mac would say which one it is.
    let ask = format!("cid={}\nsn=00000000000000000\nbid={SONOMA_BOARD}\nk={}\nfg={}\nos=default", hex(8), hex(32), hex(32));
    let mut answer = String::new();
    crate::request(&format!("{RECOVERY}/InstallationPayload/RecoveryImage"), &cookie, Some(&ask))?.into_body().into_reader().take(1 << 16).read_to_string(&mut answer)?;
    let field = |name: &str| answer.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix(": ")).with_context(|| format!("Apple's server did not say {name}"));
    let open = |url: &str, token: &str| -> Result<_> { Ok(crate::request(url, &format!("AssetToken={token}"), None)?.into_body().into_reader()) };

    let mut list = vec![];
    open(field("CU")?, field("CT")?)?.take(4 << 20).read_to_end(&mut list)?;
    let pieces = read_chunklist(&list)?;
    let total: usize = pieces.iter().map(|p| p.0).sum::<usize>().max(1);
    let (mut body, mut file, mut done) = (open(field("AU")?, field("AT")?)?, File::create(dest)?, 0);
    let mut buf = vec![];
    for (size, hash) in pieces {
        progress((done * 100 / total) as u64);
        buf.clear();
        body.by_ref().take(size as u64).read_to_end(&mut buf)?;
        ensure!(buf.len() == size && Sha256::digest(&buf)[..] == hash, "the download of the recovery system is damaged");
        file.write_all(&buf)?;
        done += size;
    }
    Ok(())
}

fn be(raw: &[u8], at: usize, size: usize) -> Result<u64> {
    let bytes = raw.get(at..at + size).context("the disk image is damaged")?;
    Ok(bytes.iter().fold(0, |v, b| v << 8 | u64::from(*b)))
}

/// Turns an Apple disk image (UDIF, compressed with zlib) into a raw sparse disk. Its contents were checked before.
fn unpack_dmg(src: &Path, dest: &Path) -> Result<()> {
    let mut src = File::open(src)?;
    let mut tail = [0; 512];
    src.seek(SeekFrom::End(-512))?;
    src.read_exact(&mut tail)?;
    ensure!(tail.starts_with(b"koly"), "not an Apple disk image");
    let (data_at, xml_at, xml_len, sectors) = (be(&tail, 24, 8)?, be(&tail, 216, 8)?, be(&tail, 224, 8)?, be(&tail, 492, 8)?);
    ensure!(sectors < 1 << 26, "the disk image is too big"); // 32 GB
    let mut xml = String::new();
    src.seek(SeekFrom::Start(xml_at))?;
    (&mut src).take(xml_len.min(16 << 20)).read_to_string(&mut xml)?;
    let tables = xml.split_once("<key>blkx</key>").and_then(|(_, rest)| rest.split_once("</array>")).context("the disk image has no parts")?.0;

    crate::RawImage::create_sparse(dest, sectors * 512)?;
    let mut out = std::fs::OpenOptions::new().write(true).open(dest)?;
    let (mut packed, mut plain) = (vec![], vec![]);
    for part in tables.split("<data>").skip(1) {
        let table = unbase64(part.split("</data>").next().unwrap()).context("the disk image is damaged")?;
        let (first, base) = (be(&table, 8, 8)?, be(&table, 24, 8)?);
        for i in 0..be(&table, 200, 4)? as usize {
            let run = 204 + 40 * i;
            let (how, start, count, at, len) = (be(&table, run, 4)?, be(&table, run + 8, 8)?, be(&table, run + 16, 8)?, be(&table, run + 24, 8)?, be(&table, run + 32, 8)?);
            let zlib = match how {
                0 | 2 | 0x7FFF_FFFE | 0xFFFF_FFFF => continue, // zeros, nothing, a comment, the end
                1 => false,
                0x8000_0005 => true,
                _ => anyhow::bail!("the disk image has an unknown compression ({how:#x})"),
            };
            let place = first.checked_add(start).filter(|p| p.checked_add(count).is_some_and(|end| end <= sectors));
            let place = place.context("the disk image is damaged")?;
            ensure!(count <= 1 << 17 && len <= 1 << 26, "the disk image is damaged");
            packed.clear();
            src.seek(SeekFrom::Start(data_at + base + at))?;
            (&mut src).take(len).read_to_end(&mut packed)?;
            let data = if zlib {
                plain.clear();
                flate2::read::ZlibDecoder::new(&packed[..]).take(count * 512).read_to_end(&mut plain)?;
                &plain
            } else {
                &packed
            };
            ensure!(data.len() as u64 <= count * 512, "the disk image is damaged");
            if data.iter().any(|b| *b != 0) {
                out.seek(SeekFrom::Start(place * 512))?;
                out.write_all(data)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_formats() {
        assert_eq!((base64(b"\x11\x22\x33\x44\x55\x66").as_str(), unbase64("aG9s\nYQ==").unwrap().as_slice()), (ROM, &b"hola"[..]));
        assert!(unbase64("a*").is_none());
        assert!(CONFIG.contains(UUID) && CONFIG.contains(ROM));
        // An archive with the stored file "a" = "xyz".
        let entry = |central: bool| {
            let mut e = if central { b"PK\x01\x02\0\0".to_vec() } else { b"PK\x03\x04".to_vec() };
            e.extend([0; 12]); // version, flags, method, time, date
            e.extend([0; 2]);
            e.resize(if central { 20 } else { 18 }, 0);
            e.extend([3, 0, 0, 0, 3, 0, 0, 0, 1, 0]);
            e.resize(if central { 46 } else { 30 }, 0);
            e.push(b'a');
            e
        };
        let mut zip = [entry(false), b"xyz".to_vec()].concat();
        let start = zip.len() as u8;
        zip.extend(entry(true));
        zip.extend(b"PK\x05\x06\0\0\0\0\x01\0\x01\0\0\0\0\0");
        zip.extend([start, 0, 0, 0, 0, 0]);
        assert_eq!(unzip(&zip, "a").unwrap(), b"xyz");
        assert!(unzip(&zip, "b").is_err() && unzip(b"", "a").is_err());
    }

    #[test]
    fn unsigned_lists_are_refused() {
        let mut list = b"CNKL\x24\0\0\0\x01\x01\x01\0\x01\0\0\0\0\0\0\0\x24\0\0\0\0\0\0\0\x48\0\0\0\0\0\0\0".to_vec();
        list.extend([0; 0x24 + 256]);
        assert!(read_chunklist(&list).unwrap_err().to_string().contains("signed"));
        assert!(read_chunklist(&list[..100]).unwrap_err().to_string().contains("damaged"));
    }

    #[test]
    fn unpacks_a_disk_image() {
        let dir = std::env::temp_dir().join(format!("sharpnessvm-dmg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut z = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::default());
        z.write_all(&[7; 1024]).unwrap();
        let z = z.finish().unwrap();
        let mut table = vec![0; 204];
        table[203] = 2;
        for (how, start, count, len) in [(0x8000_0005u32, 1u64, 2u64, z.len() as u64), (0xFFFF_FFFF, 3, 0, 0)] {
            table.extend([how.to_be_bytes(), [0; 4]].concat());
            [start, count, 0, len].iter().for_each(|v| table.extend(v.to_be_bytes()));
        }
        table.resize(table.len().next_multiple_of(3), 0);
        let make = |sectors: u64| {
            let xml = format!("<key>blkx</key><array><data>{}</data></array>", base64(&table));
            let mut tail = [0; 512];
            tail[..4].copy_from_slice(b"koly");
            tail[216..224].copy_from_slice(&(z.len() as u64).to_be_bytes());
            tail[224..232].copy_from_slice(&(xml.len() as u64).to_be_bytes());
            tail[492..500].copy_from_slice(&sectors.to_be_bytes());
            std::fs::write(dir.join("a.dmg"), [&z[..], xml.as_bytes(), &tail].concat()).unwrap();
            unpack_dmg(&dir.join("a.dmg"), &dir.join("a.img"))
        };
        make(4).unwrap();
        assert_eq!(std::fs::read(dir.join("a.img")).unwrap(), [vec![0; 512], vec![7; 1024], vec![0; 512]].concat());
        assert!(make(2).is_err()); // a run past the end
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Downloads some 800 MB: `cargo test -p disk --release -- --ignored macos`.
    #[test]
    #[ignore]
    fn macos_from_the_real_servers() {
        let dir = std::env::temp_dir().join("sharpnessvm-macos-test");
        std::fs::create_dir_all(&dir).unwrap();
        prepare(&dir.join("cache"), &dir, &mut |_| {}).unwrap();
        assert!(std::fs::metadata(dir.join("recovery.img")).unwrap().len() > 2 << 30);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
