//! What Windows 11 Setup needs in this VM: an ISO with an `autounattend.xml`, attached as a second DVD.
//!
//! The answers are `docs/windows/autounattend.xml`. Setup refuses a PC without TPM and Secure Boot unless
//! its `LabConfig` switches are set, so the ISO is needed even when the user answers the questions.

use i18n::{app::tr, trf};
use std::path::Path;

use anyhow::{Context, Result, ensure};

const ANSWERS: &str = include_str!("../../../docs/windows/autounattend.xml");
const LAB_SETUP: &str = include_str!("../../../docs/windows/lab-setup.cmd");
const DEFAULT_TIME_ZONE: &str = "Montevideo Standard Time";

/// Writes the answers ISO. `unattended`: Setup asks nothing (Spanish ISO, wipes the VM's disk, local
/// administrator `Usuario` without a password). Otherwise it only lifts the TPM and Secure Boot checks.
pub fn write_answers_iso(path: &Path, unattended: bool) -> Result<()> {
    let xml = answers(unattended, &host_time_zone().unwrap_or_else(|| DEFAULT_TIME_ZONE.into()))?;
    std::fs::write(path, iso("ANSWERS", &[("AUTOUNATTEND.XML", xml.as_bytes())])).with_context(|| trf!("escribiendo {}", path.display()))
}

/// Writes the DVD that prepares a Windows for the lab: the helper and a script that installs it.
pub(crate) fn write_lab_iso(path: &Path, helper: &[u8]) -> Result<()> {
    let setup = LAB_SETUP.replace("\r\n", "\n").replace('\n', "\r\n");
    std::fs::write(path, iso("LABTOOLS", &[("HELPER.EXE", helper), ("SETUP.CMD", setup.as_bytes())])).with_context(|| trf!("escribiendo {}", path.display()))
}

fn answers(unattended: bool, time_zone: &str) -> Result<String> {
    if unattended {
        return Ok(ANSWERS.replace(DEFAULT_TIME_ZONE, time_zone));
    }
    let mut xml = ANSWERS.replace(&format!("<TimeZone>{DEFAULT_TIME_ZONE}</TimeZone>"), "");
    for (from, to) in [
        ("<component name=\"Microsoft-Windows-International-Core-WinPE\"", "</component>"),
        ("<DiskConfiguration>", "</DiskConfiguration>"),
        ("<ImageInstall>", "</ImageInstall>"),
        ("<UserData>", "</UserData>"),
        ("<settings pass=\"oobeSystem\">", "</settings>"),
    ] {
        let start = xml.find(from).with_context(|| format!("autounattend.xml sin {from}"))?;
        let end = start + xml[start..].find(to).with_context(|| format!("autounattend.xml sin {to}"))? + to.len();
        xml.replace_range(start..end, "");
    }
    Ok(xml)
}

/// The Windows name of this PC's time zone.
#[cfg(windows)]
fn host_time_zone() -> Option<String> {
    let mut cmd = std::process::Command::new("tzutil");
    cmd.arg("/g");
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); // CREATE_NO_WINDOW
    let name = String::from_utf8(cmd.output().ok()?.stdout).ok()?;
    let name = name.trim().trim_end_matches("_dstoff");
    let plain = |c: char| c.is_ascii_alphanumeric() || " .-+()".contains(c);
    (!name.is_empty() && name.chars().all(plain)).then(|| name.to_string())
}

/// Linux names the zones after cities, with `/etc/localtime` pointing to the one in use.
#[cfg(not(windows))]
fn host_time_zone() -> Option<String> {
    let link = std::fs::read_link("/etc/localtime").ok()?;
    Some(windows_zone(link.to_str()?.split_once("zoneinfo/")?.1).to_string())
}

#[cfg(any(not(windows), test))]
fn windows_zone(city: &str) -> &'static str {
    let city = city.trim_start_matches("posix/");
    WINDOWS_ZONES.iter().find(|(cities, _)| cities.split(' ').any(|c| c == city)).map_or("UTC", |(_, zone)| zone)
}

/// The zones of the most used cities, from the CLDR table.
#[cfg(any(not(windows), test))]
const WINDOWS_ZONES: &[(&str, &str)] = &[
    ("America/Montevideo", "Montevideo Standard Time"),
    ("America/Argentina/Buenos_Aires America/Buenos_Aires America/Argentina/Cordoba America/Argentina/Mendoza", "Argentina Standard Time"),
    ("America/Sao_Paulo", "E. South America Standard Time"),
    ("America/Bahia", "Bahia Standard Time"),
    ("America/Fortaleza America/Recife America/Belem America/Cayenne", "SA Eastern Standard Time"),
    ("America/Manaus America/La_Paz America/Puerto_Rico America/Santo_Domingo", "SA Western Standard Time"),
    ("America/Santiago", "Pacific SA Standard Time"),
    ("America/Asuncion", "Paraguay Standard Time"),
    ("America/Caracas", "Venezuela Standard Time"),
    ("America/Bogota America/Lima America/Guayaquil America/Panama America/Jamaica", "SA Pacific Standard Time"),
    ("America/Havana", "Cuba Standard Time"),
    ("America/Mexico_City America/Monterrey", "Central Standard Time (Mexico)"),
    ("America/Costa_Rica America/Guatemala America/El_Salvador America/Managua America/Tegucigalpa", "Central America Standard Time"),
    ("America/Tijuana", "Pacific Standard Time (Mexico)"),
    ("America/Cancun", "Eastern Standard Time (Mexico)"),
    ("America/New_York America/Toronto America/Detroit", "Eastern Standard Time"),
    ("America/Chicago America/Winnipeg", "Central Standard Time"),
    ("America/Denver America/Edmonton", "Mountain Standard Time"),
    ("America/Phoenix", "US Mountain Standard Time"),
    ("America/Los_Angeles America/Vancouver", "Pacific Standard Time"),
    ("America/Anchorage", "Alaskan Standard Time"),
    ("Pacific/Honolulu", "Hawaiian Standard Time"),
    ("America/Halifax", "Atlantic Standard Time"),
    ("America/St_Johns", "Newfoundland Standard Time"),
    ("Europe/London Europe/Dublin Europe/Lisbon", "GMT Standard Time"),
    ("Atlantic/Reykjavik Africa/Abidjan Africa/Accra", "Greenwich Standard Time"),
    ("Europe/Madrid Europe/Paris Europe/Brussels Europe/Copenhagen", "Romance Standard Time"),
    ("Europe/Berlin Europe/Rome Europe/Vienna Europe/Zurich Europe/Amsterdam Europe/Stockholm Europe/Oslo", "W. Europe Standard Time"),
    ("Europe/Warsaw Europe/Zagreb Europe/Sarajevo", "Central European Standard Time"),
    ("Europe/Prague Europe/Budapest Europe/Belgrade Europe/Bratislava Europe/Ljubljana", "Central Europe Standard Time"),
    ("Europe/Kiev Europe/Kyiv Europe/Helsinki Europe/Riga Europe/Vilnius Europe/Tallinn Europe/Sofia", "FLE Standard Time"),
    ("Europe/Athens Europe/Bucharest", "GTB Standard Time"),
    ("Europe/Istanbul", "Turkey Standard Time"),
    ("Europe/Moscow", "Russian Standard Time"),
    ("Africa/Cairo", "Egypt Standard Time"),
    ("Africa/Johannesburg", "South Africa Standard Time"),
    ("Africa/Lagos Africa/Algiers", "W. Central Africa Standard Time"),
    ("Africa/Nairobi", "E. Africa Standard Time"),
    ("Africa/Casablanca", "Morocco Standard Time"),
    ("Asia/Jerusalem", "Israel Standard Time"),
    ("Asia/Riyadh", "Arab Standard Time"),
    ("Asia/Dubai", "Arabian Standard Time"),
    ("Asia/Tehran", "Iran Standard Time"),
    ("Asia/Karachi", "Pakistan Standard Time"),
    ("Asia/Kolkata Asia/Calcutta", "India Standard Time"),
    ("Asia/Dhaka", "Bangladesh Standard Time"),
    ("Asia/Bangkok Asia/Jakarta Asia/Ho_Chi_Minh", "SE Asia Standard Time"),
    ("Asia/Shanghai Asia/Hong_Kong", "China Standard Time"),
    ("Asia/Taipei", "Taipei Standard Time"),
    ("Asia/Singapore Asia/Manila Asia/Kuala_Lumpur", "Singapore Standard Time"),
    ("Asia/Tokyo", "Tokyo Standard Time"),
    ("Asia/Seoul", "Korea Standard Time"),
    ("Australia/Perth", "W. Australia Standard Time"),
    ("Australia/Sydney Australia/Melbourne", "AUS Eastern Standard Time"),
    ("Australia/Brisbane", "E. Australia Standard Time"),
    ("Pacific/Auckland", "New Zealand Standard Time"),
    ("Etc/UTC UTC Etc/GMT", "UTC"),
];

const SECTOR: usize = 2048;

/// A read-only ISO 9660 image (interchange level 2) with `files` in its root.
fn iso(label: &str, files: &[(&str, &[u8])]) -> Vec<u8> {
    const PATHS_LE: u32 = 18;
    const ROOT: u32 = 20;
    fn both32(v: u32) -> [u8; 8] {
        let mut b = [0; 8];
        b[..4].copy_from_slice(&v.to_le_bytes());
        b[4..].copy_from_slice(&v.to_be_bytes());
        b
    }
    fn both16(v: u16) -> [u8; 4] {
        let ([a, b], [c, d]) = (v.to_le_bytes(), v.to_be_bytes());
        [a, b, c, d]
    }
    fn record(name: &[u8], sector: u32, len: u32, dir: bool) -> Vec<u8> {
        let mut r = vec![0, 0];
        r.extend(both32(sector));
        r.extend(both32(len));
        r.extend([126, 1, 1, 0, 0, 0, 0]); // 2026-01-01
        r.extend([if dir { 2 } else { 0 }, 0, 0]);
        r.extend(both16(1));
        r.push(name.len() as u8);
        r.extend(name);
        if r.len() % 2 == 1 {
            r.push(0);
        }
        r[0] = r.len() as u8;
        r
    }
    let mut root = [record(&[0], ROOT, SECTOR as u32, true), record(&[1], ROOT, SECTOR as u32, true)].concat();
    let mut next = ROOT + 1;
    let mut data = Vec::new();
    for (name, bytes) in files {
        root.extend(record(format!("{name};1").as_bytes(), next, bytes.len() as u32, false));
        data.extend_from_slice(bytes);
        data.resize(data.len().next_multiple_of(SECTOR), 0);
        next = ROOT + 1 + (data.len() / SECTOR) as u32;
    }
    assert!(root.len() <= SECTOR);

    let mut pvd = vec![0u8; SECTOR];
    pvd[..7].copy_from_slice(b"\x01CD001\x01");
    pvd[8..72].fill(b' ');
    pvd[40..40 + label.len()].copy_from_slice(label.as_bytes());
    pvd[80..88].copy_from_slice(&both32(next));
    for at in [120, 124] {
        pvd[at..at + 4].copy_from_slice(&both16(1));
    }
    pvd[128..132].copy_from_slice(&both16(SECTOR as u16));
    pvd[132..140].copy_from_slice(&both32(10));
    pvd[140..144].copy_from_slice(&PATHS_LE.to_le_bytes());
    pvd[148..152].copy_from_slice(&(PATHS_LE + 1).to_be_bytes());
    pvd[156..190].copy_from_slice(&record(&[0], ROOT, SECTOR as u32, true));
    pvd[190..813].fill(b' ');
    for at in [813, 830, 847, 864] {
        pvd[at..at + 16].fill(b'0');
    }
    pvd[881] = 1;

    let mut out = vec![0u8; 16 * SECTOR];
    let sector = |out: &mut Vec<u8>, bytes: &[u8]| {
        out.extend_from_slice(bytes);
        out.resize(out.len().next_multiple_of(SECTOR), 0);
    };
    sector(&mut out, &pvd);
    sector(&mut out, b"\xFFCD001\x01");
    sector(&mut out, &[&[1, 0][..], &ROOT.to_le_bytes(), &[1, 0, 0, 0]].concat());
    sector(&mut out, &[&[1, 0][..], &ROOT.to_be_bytes(), &[0, 1, 0, 0]].concat());
    sector(&mut out, &root);
    out.extend(data);
    out
}

/// Refuses files that are clearly not what they are used for.
pub fn check_iso(path: &Path) -> Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).with_context(|| trf!("no se pudo abrir {}", path.display()))?;
    let mut id = [0; 6];
    let ok = f.seek(SeekFrom::Start(16 * SECTOR as u64)).is_ok() && f.read_exact(&mut id).is_ok();
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    // Programs that download in pieces leave holes where a piece is missing.
    let len = f.metadata()?.len();
    ensure!(!has_holes(&f, path, len), "{}", trf!("«{}» está incompleta: hay que volver a descargarla", name));
    ensure!(ok && matches!(&id[1..], b"CD001" | b"BEA01"), "{}", trf!("«{}» no es una imagen ISO", name));
    Ok(())
}

/// Whether part of the file was never written.
fn has_holes(f: &std::fs::File, path: &Path, len: u64) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const SPARSE: u32 = 0x200;
        if !f.metadata().is_ok_and(|m| m.file_attributes() & SPARSE != 0) {
            return false;
        }
    }
    #[cfg(not(windows))]
    let _ = f;
    crate::snapshot::allocated_size(path).is_some_and(|used| used < len / 100 * 99)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Library, Vm, VmConfig};

    #[test]
    fn linux_time_zones_have_a_windows_name() {
        assert_eq!(windows_zone("America/Montevideo"), DEFAULT_TIME_ZONE);
        assert_eq!((windows_zone("Europe/Madrid"), windows_zone("Mars/Olympus")), ("Romance Standard Time", "UTC"));
    }

    #[test]
    fn manual_answers_keep_only_the_checks_and_the_clock() {
        let xml = answers(false, "UTC").unwrap();
        for kept in ["BypassTPMCheck", "BypassSecureBootCheck", "RealTimeIsUniversal", "BypassNRO"] {
            assert!(xml.contains(kept), "{kept}");
        }
        for cut in ["WillWipeDisk", "AcceptEula", "LocalAccount", "UILanguage", "TimeZone>", "/IMAGE/INDEX"] {
            assert!(!xml.contains(cut), "{cut}");
        }
        for tag in ["settings", "component", "RunSynchronous", "unattend"] {
            assert_eq!(xml.matches(&format!("<{tag}")).count(), xml.matches(&format!("</{tag}")).count(), "{tag}");
        }
        assert!(answers(true, "Tokyo Standard Time").unwrap().contains("<TimeZone>Tokyo Standard Time<"));
    }

    #[test]
    fn the_iso_is_recognized_and_holds_the_file() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("a.iso");
        write_answers_iso(&p, true).unwrap();
        check_iso(&p).unwrap();
        let b = std::fs::read(&p).unwrap();
        let root = &b[20 * SECTOR..21 * SECTOR];
        let rec = &root[68..];
        assert_eq!(&rec[33..33 + rec[32] as usize], b"AUTOUNATTEND.XML;1");
        let at = u32::from_le_bytes(rec[2..6].try_into().unwrap()) as usize * SECTOR;
        assert!(b[at..].starts_with(b"<?xml"));
        std::fs::write(&p, vec![0; 40000]).unwrap();
        assert!(check_iso(&p).is_err());
    }

    #[test]
    fn refuses_what_is_not_a_whole_iso() {
        let dir = std::env::temp_dir().join(format!("svm-iso-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.iso");
        write_answers_iso(&file, false).unwrap();
        check_iso(&file).unwrap();
        std::fs::write(&file, vec![0; 64 << 10]).unwrap();
        assert!(check_iso(&file).unwrap_err().to_string().contains("no es una imagen"));
        std::fs::remove_file(&file).unwrap();
        let vm = Vm { dir: dir.clone(), config: VmConfig::new("x") };
        Library::new_disk_file(&vm, Path::new("b.iso"), 64).unwrap();
        assert!(check_iso(&dir.join("b.iso")).unwrap_err().to_string().contains("incompleta"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
