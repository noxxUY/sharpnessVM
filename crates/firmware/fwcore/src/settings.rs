//! What the setup utility shows and changes, as it travels between the firmware and the host.
//!
//! The host offers it as the fw_cfg file `opt/sharpnessvm/setup` and takes it back, edited, through
//! `opt/sharpnessvm/setup-save` (see `docs/platform.md`). It is text: one `key=value` per line. Both sides are built
//! from this file, but the guest can write anything there, so [`Settings::decode`] accepts nothing it does not know.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::str::FromStr;
use i18n::Lang;

pub const FILE: &str = "opt/sharpnessvm/setup";
pub const SAVE_FILE: &str = "opt/sharpnessvm/setup-save";
/// Longest text either side accepts.
pub const MAX_TEXT: usize = 32 * 1024;
/// What an OS writes to `SAVE_FILE` (through the `OsIndications` variable) to find the setup open after a reset.
pub const ENTER_SETUP: &str = "enter-setup";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bus {
    Virtio,
    Sata,
    Dvd,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Disk {
    pub bus: Bus,
    pub read_only: bool,
    pub connected: bool,
    pub size: u64,
    /// File name, only to show it.
    pub name: String,
}

/// The part that can be changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Of the firmware; `None` = the one of the host.
    pub language: Option<Lang>,
    pub memory_mib: u64,
    pub cpus: u32,
    pub virtualization: bool,
    pub hyperv: bool,
    pub resolution: (u32, u32),
    pub gpu: bool,
    pub net: bool,
    pub serial: bool,
    /// The clock shows the local time of the host instead of UTC.
    pub clock_local: bool,
    /// Seconds the clock is ahead of the host's.
    pub clock_offset: i64,
    /// How long the logo waits for a key; 0 = no logo.
    pub logo_ms: u32,
    /// How long the boot menu waits; `None` = what the disk says, `u32::MAX` = for ever.
    pub menu_ms: Option<u32>,
    /// Boot entries (`<disk>:<name>`), first choice first. Those not listed come after them.
    pub boot_order: Vec<String>,
    pub boot_disabled: Vec<String>,
    pub secure_boot: bool,
    /// Trust what Microsoft signs for others (Linux distributions, for example), not only Windows.
    pub third_party_ca: bool,
    /// SHA-256 of boot programs the owner trusts although nobody signed them.
    pub trusted: Vec<[u8; 32]>,
    /// `salt:hash` as made by [`crate::password`]; empty = none.
    pub password: String,
    pub password_on_boot: bool,
    pub disks: Vec<Disk>,
}

/// What the host tells and the setup only shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    pub name: String,
    /// What the person at this PC reads.
    pub language: Lang,
    pub memory_max_mib: u64,
    pub cpus_max: u32,
    pub can_virtualize: bool,
    /// Seconds the local time of this PC is ahead of UTC.
    pub utc_offset: i64,
    /// Ports of this PC that lead to the VM.
    pub forwards: u32,
    /// Open the setup right away, once.
    pub enter_setup: bool,
    /// Something the user must know, e.g. that the last changes did not work.
    pub notice: String,
}

impl Default for Host {
    fn default() -> Self {
        Self {
            name: String::new(),
            language: Lang::Es,
            memory_max_mib: 0,
            cpus_max: 0,
            can_virtualize: false,
            utc_offset: 0,
            forwards: 0,
            enter_setup: false,
            notice: String::new(),
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: None,
            memory_mib: 1024,
            cpus: 1,
            virtualization: false,
            hyperv: true,
            resolution: (1024, 768),
            gpu: false,
            net: true,
            serial: true,
            clock_local: false,
            clock_offset: 0,
            logo_ms: 1500,
            menu_ms: None,
            boot_order: Vec::new(),
            boot_disabled: Vec::new(),
            secure_boot: false,
            third_party_ca: true,
            trusted: Vec::new(),
            password: String::new(),
            password_on_boot: false,
            disks: Vec::new(),
        }
    }
}

impl Settings {
    /// Factory values for everything but what makes this machine what it is: its size, disks, screen and password.
    pub fn restored(&self) -> Self {
        Self {
            language: self.language,
            memory_mib: self.memory_mib,
            cpus: self.cpus,
            resolution: self.resolution,
            gpu: self.gpu,
            password: self.password.clone(),
            password_on_boot: self.password_on_boot,
            disks: self.disks.clone(),
            ..Self::default()
        }
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex<const N: usize>(s: &str) -> Option<[u8; N]> {
    let mut out = [0; N];
    if s.len() != 2 * N || !s.is_ascii() {
        return None;
    }
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}

/// A value must not start a new line, whatever a file or a boot entry is called.
fn clean(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

fn flag(b: bool) -> &'static str {
    if b { "1" } else { "0" }
}

pub fn encode(s: &Settings, h: &Host) -> String {
    let mut out = String::new();
    let mut put = |k: &str, v: &str| {
        out.push_str(k);
        out.push('=');
        out.push_str(&clean(v));
        out.push('\n');
    };
    put("name", &h.name);
    put("host-language", h.language.code());
    put("memory-max", &h.memory_max_mib.to_string());
    put("cpus-max", &h.cpus_max.to_string());
    put("can-virtualize", flag(h.can_virtualize));
    put("utc-offset", &h.utc_offset.to_string());
    put("forwards", &h.forwards.to_string());
    put("enter-setup", flag(h.enter_setup));
    put("notice", &h.notice);
    put("language", s.language.map_or("auto", Lang::code));
    put("memory", &s.memory_mib.to_string());
    put("cpus", &s.cpus.to_string());
    put("virtualization", flag(s.virtualization));
    put("hyperv", flag(s.hyperv));
    put("resolution", &format!("{}x{}", s.resolution.0, s.resolution.1));
    put("gpu", flag(s.gpu));
    put("net", flag(s.net));
    put("serial", flag(s.serial));
    put("clock-local", flag(s.clock_local));
    put("clock-offset", &s.clock_offset.to_string());
    put("logo", &s.logo_ms.to_string());
    put("menu", &s.menu_ms.map_or("auto".into(), |m| m.to_string()));
    s.boot_order.iter().for_each(|e| put("boot", e));
    s.boot_disabled.iter().for_each(|e| put("boot-off", e));
    put("secure-boot", flag(s.secure_boot));
    put("third-party", flag(s.third_party_ca));
    s.trusted.iter().for_each(|t| put("trusted", &hex(t)));
    put("password", &s.password);
    put("password-on-boot", flag(s.password_on_boot));
    for d in &s.disks {
        let bus = match d.bus {
            Bus::Virtio => "virtio",
            Bus::Sata => "sata",
            Bus::Dvd => "dvd",
        };
        put("disk", &format!("{bus},{},{},{},{}", flag(d.read_only), flag(d.connected), d.size, d.name));
    }
    out
}

/// Reads what [`encode`] wrote. Unknown keys and values that make no sense are errors that name the line.
pub fn decode(text: &str) -> Result<(Settings, Host), String> {
    let (mut s, mut h) = (Settings::default(), Host::default());
    for line in text.lines() {
        apply(&mut s, &mut h, line).ok_or_else(|| format!("línea inválida: {}", clean(line)))?;
    }
    Ok((s, h))
}

fn apply(s: &mut Settings, h: &mut Host, line: &str) -> Option<()> {
    let (k, v) = line.split_once('=')?;
    fn num<T: FromStr>(v: &str) -> Option<T> {
        v.parse().ok()
    }
    let flag = |v: &str| match v {
        "0" => Some(false),
        "1" => Some(true),
        _ => None,
    };
    match k {
        "name" => h.name = v.into(),
        "host-language" => h.language = Lang::from_code(v)?,
        "memory-max" => h.memory_max_mib = num(v)?,
        "cpus-max" => h.cpus_max = num(v)?,
        "can-virtualize" => h.can_virtualize = flag(v)?,
        "utc-offset" => h.utc_offset = num(v)?,
        "forwards" => h.forwards = num(v)?,
        "enter-setup" => h.enter_setup = flag(v)?,
        "notice" => h.notice = v.into(),
        "language" => s.language = if v == "auto" { None } else { Some(Lang::from_code(v)?) },
        "memory" => s.memory_mib = num(v)?,
        "cpus" => s.cpus = num(v)?,
        "virtualization" => s.virtualization = flag(v)?,
        "hyperv" => s.hyperv = flag(v)?,
        "resolution" => {
            let (x, y) = v.split_once('x')?;
            s.resolution = (num(x)?, num(y)?);
        }
        "gpu" => s.gpu = flag(v)?,
        "net" => s.net = flag(v)?,
        "serial" => s.serial = flag(v)?,
        "clock-local" => s.clock_local = flag(v)?,
        "clock-offset" => s.clock_offset = num(v)?,
        "logo" => s.logo_ms = num(v)?,
        "menu" => s.menu_ms = if v == "auto" { None } else { Some(num(v)?) },
        "boot" => s.boot_order.push(v.into()),
        "boot-off" => s.boot_disabled.push(v.into()),
        "secure-boot" => s.secure_boot = flag(v)?,
        "third-party" => s.third_party_ca = flag(v)?,
        "trusted" => s.trusted.push(unhex(v)?),
        "password" => s.password = v.into(),
        "password-on-boot" => s.password_on_boot = flag(v)?,
        "disk" => {
            let mut f = v.splitn(5, ',');
            let bus = match f.next()? {
                "virtio" => Bus::Virtio,
                "sata" => Bus::Sata,
                "dvd" => Bus::Dvd,
                _ => return None,
            };
            s.disks.push(Disk { bus, read_only: flag(f.next()?)?, connected: flag(f.next()?)?, size: num(f.next()?)?, name: f.next()?.into() });
        }
        _ => return None,
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn sample() -> (Settings, Host) {
        let s = Settings {
            memory_mib: 4096,
            language: Some(Lang::De),
            menu_ms: Some(u32::MAX),
            clock_offset: -3600,
            boot_order: vec!["1:Windows".into(), "0:a=b".into()],
            boot_disabled: vec!["2:auto".into()],
            trusted: vec![[0xAB; 32]],
            password: "00ff:1234".into(),
            secure_boot: true,
            disks: vec![Disk { bus: Bus::Sata, read_only: true, connected: false, size: 7, name: "a, b=c.img".into() }],
            ..Default::default()
        };
        (s, Host { name: "Mi VM".into(), cpus_max: 12, notice: "hola".into(), ..Default::default() })
    }

    #[test]
    fn round_trip() {
        let (s, h) = sample();
        assert_eq!(decode(&encode(&s, &h)), Ok((s, h)));
    }

    #[test]
    fn names_cannot_smuggle_lines_in() {
        let (mut s, h) = sample();
        s.disks[0].name = "x\nsecure-boot=0".into();
        let (back, _) = decode(&encode(&s, &h)).unwrap();
        assert!(back.secure_boot);
        assert_eq!(back.disks[0].name, "x secure-boot=0");
    }

    #[test]
    fn nonsense_is_refused() {
        for bad in ["memory", "memory=-1", "gpu=yes", "firmware=C:/x", "trusted=zz", "disk=nvme,0,0,1,x", "resolution=12", "cpus=99999999999", "language=xx"] {
            assert!(decode(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn restoring_keeps_the_machine() {
        let (s, _) = sample();
        let r = s.restored();
        assert_eq!((r.memory_mib, &r.password, &r.disks), (s.memory_mib, &s.password, &s.disks));
        assert!(!r.secure_boot && r.boot_order.is_empty() && r.clock_offset == 0);
    }
}
