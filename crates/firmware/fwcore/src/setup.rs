//! The setup utility: what it offers, how keys move through it and how it looks. The firmware gives it keys and a
//! clock, shows its picture and does what it asks for in [`Action`].

use crate::canvas::{BLACK, Canvas, LINE, OFF, SOFT, WHITE, wrap};
use crate::menukeys::Key;
use crate::password;
use crate::settings::{Bus, Host, Settings};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use i18n::{Lang, firmware::tr, trf};

/// Something that can boot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// `<disk>:<name>`, as kept in the settings.
    pub id: String,
    pub title: String,
    /// The disk it is on.
    pub place: String,
}

/// The entries in the order they are tried, without those turned off. Without an order of the owner, `default` goes first.
pub fn arrange(entries: &[Entry], default: usize, s: &Settings) -> Vec<usize> {
    full_order(entries, default, s).into_iter().filter(|&i| !s.boot_disabled.contains(&entries[i].id)).collect()
}

fn full_order(entries: &[Entry], default: usize, s: &Settings) -> Vec<usize> {
    let mut out: Vec<usize> = Vec::new();
    let listed = s.boot_order.iter().filter_map(|id| entries.iter().position(|e| e.id == *id));
    for i in listed.chain([default]).chain(0..entries.len()) {
        if i < entries.len() && !out.contains(&i) {
            out.push(i);
        }
    }
    out
}

/// What the firmware knows about the machine.
#[derive(Clone, Debug, Default)]
pub struct Info {
    pub version: String,
    pub cpu: String,
    pub amd: bool,
    pub revoked: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Nothing to do but show the picture again.
    None,
    /// Hand the settings to the host and start again.
    Save,
    /// Go on booting with the settings as they were.
    Leave,
    /// Boot this entry now.
    Boot(usize),
    /// Calculate the hash of this entry's program and call [`Setup::trust`].
    Trust(usize),
    Reset,
    PowerOff,
}

const TABS: [&str; 5] = ["Principal", "Avanzado", "Arranque", "Seguridad", "Salir"];
const RESOLUTIONS: [(u32, u32); 9] =
    [(800, 600), (1024, 768), (1280, 720), (1280, 800), (1280, 1024), (1440, 900), (1600, 900), (1920, 1080), (2560, 1440)];
const LOGO_MS: [u32; 6] = [0, 1000, 1500, 3000, 5000, 10_000];
const MENU_MS: [Option<u32>; 7] = [None, Some(0), Some(3000), Some(5000), Some(10_000), Some(30_000), Some(u32::MAX)];
pub const MEMORY_MIN: u64 = 256;
const MAX_PASSWORD: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Id {
    Heading,
    Info,
    Language,
    ClockBase,
    Date,
    Time,
    ClockReset,
    Cpus,
    Virtualization,
    Hyperv,
    Memory,
    Resolution,
    Gpu,
    Net,
    Serial,
    DiskOn(usize),
    DiskBus(usize),
    DiskReadOnly(usize),
    Logo,
    Menu,
    Slot(usize),
    SecureBoot,
    ThirdParty,
    Trust,
    Untrust,
    Password,
    PasswordWhen,
    Save,
    Discard,
    Defaults,
    BootNow(usize),
    Reset,
    PowerOff,
}

struct Row {
    id: Id,
    label: String,
    value: String,
    help: String,
    enabled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Number { min: u64, max: u64, step: u64 },
    Date,
    Time,
    Password,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Popup {
    List { id: Id, title: String, items: Vec<String>, sel: usize },
    Input { id: Id, title: String, hint: String, field: Field, text: String, first: Option<String>, error: String },
    Ask { text: String, action: Ask, yes: bool },
    Message { title: String, text: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ask {
    Save,
    Discard,
    Defaults,
    Untrust,
    Do(Action),
}

pub struct Setup {
    pub settings: Settings,
    saved: Settings,
    host: Host,
    info: Info,
    entries: Vec<Entry>,
    default: usize,
    salt: [u8; 16],
    tab: usize,
    sel: [usize; TABS.len()],
    popup: Option<Popup>,
    /// Seconds since 1970 as the clock of the machine shows them now.
    clock: i64,
}

fn yes_no(b: bool) -> &'static str {
    if b { tr("Activado") } else { tr("Desactivado") }
}

fn seconds(ms: u32) -> String {
    match (ms / 1000, ms % 1000) {
        (1, 0) => tr("1 segundo").into(),
        (s, 0) => trf!("{} segundos", s),
        (s, r) => trf!("{} segundos", format!("{s}{}{}", i18n::current().decimal(), format!("{r:03}").trim_end_matches('0'))),
    }
}

fn memory_text(mib: u64) -> String {
    if mib % 1024 == 0 { format!("{mib} MB ({} GB)", mib / 1024) } else { format!("{mib} MB") }
}

fn size_text(bytes: u64) -> String {
    let mib = bytes >> 20;
    if mib >= 1024 { format!("{}{}{} GB", mib / 1024, i18n::current().decimal(), mib % 1024 * 10 / 1024) } else { format!("{mib} MB") }
}

/// Days since 1970-01-01 of a date, by the usual formula for the Gregorian calendar.
pub fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let (era, yoe) = (y.div_euclid(400), y.rem_euclid(400));
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

pub fn date(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, doy - (153 * mp + 2) / 5 + 1)
}

/// English speakers do not agree on whether the day or the month comes first.
fn year_first() -> bool {
    i18n::current() == Lang::En
}

fn date_text(clock: i64) -> String {
    let (y, m, d) = date(clock.div_euclid(86_400));
    if year_first() { format!("{y}-{m:02}-{d:02}") } else { format!("{d:02}/{m:02}/{y}") }
}

fn time_text(clock: i64) -> String {
    let t = clock.rem_euclid(86_400);
    format!("{:02}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60)
}

/// Digits typed so far, with separators: `2512` as `25/12/____`.
fn masked(text: &str, mask: &str) -> String {
    let mut digits = text.chars();
    mask.chars().map(|c| if c == '_' { digits.next().unwrap_or('_') } else { c }).collect()
}

fn parse_digits(text: &str, sizes: [usize; 3]) -> Option<[i64; 3]> {
    if text.len() != sizes.iter().sum() {
        return None;
    }
    let (a, rest) = text.split_at(sizes[0]);
    let (b, c) = rest.split_at(sizes[1]);
    Some([a.parse().ok()?, b.parse().ok()?, c.parse().ok()?])
}

impl Setup {
    pub fn new(settings: Settings, host: Host, info: Info, entries: Vec<Entry>, default: usize, salt: [u8; 16]) -> Self {
        let mut s = Self {
            saved: settings.clone(),
            settings,
            host,
            info,
            entries,
            default,
            salt,
            tab: 0,
            sel: [0; TABS.len()],
            popup: None,
            clock: 0,
        };
        for tab in 0..TABS.len() {
            s.tab = tab;
            s.sel[tab] = s.rows().iter().position(|r| r.enabled).unwrap_or(0);
        }
        s.tab = 0;
        s
    }

    pub fn changed(&self) -> bool {
        self.settings != self.saved
    }

    /// `rtc`: the clock of the machine, still with the saved settings. True if the picture has to change.
    pub fn set_clock(&mut self, rtc: i64) -> bool {
        let zone = |s: &Settings| if s.clock_local { self.host.utc_offset } else { 0 } + s.clock_offset;
        let now = rtc + zone(&self.settings) - zone(&self.saved);
        core::mem::replace(&mut self.clock, now) != now
    }

    pub fn message(&mut self, title: &str, text: &str) {
        self.popup = Some(Popup::Message { title: title.into(), text: text.into() });
    }

    /// The answer to [`Action::Trust`].
    pub fn trust(&mut self, entry: usize, hash: Option<[u8; 32]>) {
        let title = &self.entries[entry].title;
        let text = match hash {
            None => trf!("No se pudo leer el programa de arranque de «{}».", title),
            Some(h) if self.settings.trusted.contains(&h) => trf!("Ya confiabas en «{}».", title),
            Some(h) => {
                let text = trf!("Con el arranque seguro activado, «{}» va a poder arrancar mientras no cambie. Falta guardar los cambios.", title);
                self.settings.trusted.push(h);
                text
            }
        };
        self.message(tr("Programas de confianza"), &text);
    }

    fn order(&self) -> Vec<usize> {
        full_order(&self.entries, self.default, &self.settings)
    }

    fn disabled(&self, entry: usize) -> bool {
        self.settings.boot_disabled.contains(&self.entries[entry].id)
    }

    fn rows(&self) -> Vec<Row> {
        let (s, h) = (&self.settings, &self.host);
        let mut out: Vec<Row> = Vec::new();
        let mut add = |id: Id, enabled: bool, label: &str, value: &str, help: &str| {
            out.push(Row { id, label: label.into(), value: value.into(), help: help.into(), enabled });
        };
        let fixed = tr("Este dato es solo informativo.");
        match self.tab {
            0 => {
                add(Id::Heading, false, tr("Equipo"), "", "");
                add(Id::Info, false, tr("Máquina"), &h.name, fixed);
                add(Id::Info, false, tr("Firmware"), &format!("SharpnessVM {}", self.info.version), fixed);
                add(Id::Info, false, tr("Procesador"), &self.info.cpu, fixed);
                add(Id::Info, false, tr("Núcleos"), &self.saved.cpus.to_string(), fixed);
                add(Id::Info, false, tr("Memoria"), &memory_text(self.saved.memory_mib), fixed);
                add(Id::Info, false, tr("Arranque seguro"), yes_no(self.saved.secure_boot), fixed);
                let lang = s.language.map_or_else(|| trf!("Automático ({})", h.language.name()), |l| l.name().into());
                add(Id::Language, true, tr("Idioma"), &lang, tr("El idioma de esta configuración y del menú de arranque.\n\nAutomático usa el de esta PC."));
                add(Id::Heading, false, tr("Fecha y hora"), "", "");
                let base = if s.clock_local { tr("Hora local") } else { "UTC" };
                add(Id::ClockBase, true, tr("Reloj del equipo"), base, tr("En qué hora está el reloj de la máquina.\n\nLinux espera UTC. Windows espera la hora local: con UTC muestra la hora corrida."));
                add(Id::Date, true, tr("Fecha"), &date_text(self.clock), tr("Día, mes y año. La máquina guarda la diferencia con esta PC, así que el reloj sigue andando cuando la apagás."));
                add(Id::Time, true, tr("Hora"), &time_text(self.clock), tr("Hora, minutos y segundos."));
                add(Id::ClockReset, s.clock_offset != 0, tr("Usar la hora de esta PC"), "", tr("Vuelve a poner el reloj en hora con el de esta PC."));
            }
            1 => {
                add(Id::Heading, false, tr("Procesador"), "", "");
                add(Id::Cpus, true, tr("Núcleos"), &s.cpus.to_string(), &trf!("Procesadores que ve la máquina. Esta PC tiene {}.", h.cpus_max));
                let name = if self.info.amd { tr("Virtualización (SVM)") } else { tr("Virtualización (VT-x)") };
                if h.can_virtualize {
                    add(Id::Virtualization, true, name, yes_no(s.virtualization), tr("Permite usar máquinas virtuales dentro de esta: Hyper-V, WSL 2, Docker, KVM.\n\nDejalo desactivado si no lo usás."));
                } else {
                    add(Id::Virtualization, false, name, tr("No disponible"), tr("Esta PC no permite virtualización dentro de una máquina virtual."));
                }
                add(Id::Hyperv, true, tr("Relojes de Hyper-V"), yes_no(s.hyperv), tr("Relojes más rápidos para Windows y Linux. Desactivalos solo si el sistema anda mal con la hora."));
                add(Id::Heading, false, tr("Memoria"), "", "");
                add(Id::Memory, true, tr("Tamaño"), &memory_text(s.memory_mib), &trf!("Memoria RAM de la máquina, hasta {} MB.\n\nWindows 11 necesita 4096 MB.", h.memory_max_mib));
                add(Id::Heading, false, tr("Video"), "", "");
                add(Id::Resolution, true, tr("Resolución"), &format!("{} × {}", s.resolution.0, s.resolution.1), tr("Tamaño de la pantalla al encender. El sistema puede cambiarlo después."));
                add(Id::Gpu, true, tr("Aceleración 3D"), yes_no(s.gpu), tr("Usa la placa de video de esta PC.\n\nSolo para Linux con el controlador virtio-gpu. En Windows tiene que estar desactivada."));
                add(Id::Heading, false, tr("Dispositivos"), "", "");
                let ports = if h.forwards > 0 { format!("\n\n{}", trf!("Puertos abiertos en esta PC: {}. Se cambian en la aplicación.", h.forwards)) } else { String::new() };
                add(Id::Net, true, tr("Placa de red"), yes_no(s.net), &format!("{}{ports}", tr("Conexión a internet a través de esta PC.")));
                add(Id::Serial, true, tr("Puerto serie (COM1)"), yes_no(s.serial), tr("La pestaña Terminal de la aplicación usa este puerto. Si lo desactivás, queda vacía."));
                for (i, d) in s.disks.iter().enumerate() {
                    let dvd = d.bus == Bus::Dvd;
                    add(Id::Heading, false, &format!("{} {}: {} ({})", if dvd { "DVD" } else { tr("Disco") }, i + 1, d.name, size_text(d.size)), "", "");
                    add(Id::DiskOn(i), true, tr("Conectado"), if d.connected { tr("Sí") } else { tr("No") }, tr("Desconectarlo no borra nada: la máquina arranca como si no estuviera."));
                    if !dvd {
                        let bus = if d.bus == Bus::Sata { "SATA" } else { "virtio" };
                        add(Id::DiskBus(i), true, tr("Conexión"), bus, tr("virtio es más rápido, para Linux. SATA funciona con cualquier sistema.\n\nWindows no arranca si le cambiás la conexión a virtio."));
                        add(Id::DiskReadOnly(i), true, tr("Solo lectura"), if d.read_only { tr("Sí") } else { tr("No") }, tr("La máquina puede leer el disco, pero no escribir en él. La mayoría de los sistemas no arranca así."));
                    }
                }
            }
            2 => {
                add(Id::Heading, false, tr("Encendido"), "", "");
                let logo = if s.logo_ms == 0 { tr("Sin logo (arranque rápido)").into() } else { seconds(s.logo_ms) };
                add(Id::Logo, true, tr("Logo de inicio"), &logo, tr("Cuánto espera la máquina a que aprietes F2 o F12 al encender.\n\nCon el arranque rápido no espera. Podés volver a entrar desde la aplicación."));
                add(Id::Menu, true, tr("Menú de arranque"), &menu_text(s.menu_ms), tr("Cuánto espera el menú para elegir otro sistema. Solo aparece si hay más de uno.\n\nAutomático usa lo que diga el disco."));
                add(Id::Heading, false, tr("Orden de arranque"), "", "");
                for (n, i) in self.order().into_iter().enumerate() {
                    let title = &self.entries[i].title;
                    let title = if self.disabled(i) { trf!("{} (desactivado)", title) } else { title.clone() };
                    add(Id::Slot(n), true, &trf!("Opción {}", n + 1), &title, &trf!("Está en {}.\n\nEnter elige qué va en este lugar, o lo desactiva.", self.entries[i].place));
                }
                if self.entries.is_empty() {
                    add(Id::Info, false, tr("No hay nada para arrancar"), "", tr("Ningún disco conectado tiene un sistema UEFI."));
                }
            }
            3 => {
                add(Id::Heading, false, tr("Arranque seguro"), "", "");
                add(Id::SecureBoot, true, tr("Arranque seguro"), yes_no(s.secure_boot), tr("Solo arranca programas firmados por alguien de confianza. Los que no lo están se bloquean.\n\nWindows y la mayoría de las distribuciones de Linux están firmados. Alpine no."));
                let keys = if s.third_party_ca { tr("Windows y terceros") } else { tr("Solo Windows") };
                add(Id::ThirdParty, true, tr("Claves de Microsoft"), keys, tr("A quién se le permite arrancar.\n\nMuchas distribuciones de Linux están firmadas con la clave de Microsoft para terceros. Con «Solo Windows» no arrancan."));
                add(Id::Trust, !self.entries.is_empty(), tr("Confiar en un sistema…"), "", tr("Permite un sistema sin firma. Si su programa de arranque cambia, hay que volver a hacerlo."));
                let n = s.trusted.len();
                add(Id::Untrust, n > 0, tr("Olvidar los de confianza"), &n.to_string(), tr("Borra la lista de programas sin firma que permitiste."));
                add(Id::Info, false, tr("Programas bloqueados"), &self.info.revoked.to_string(), fixed);
                add(Id::Heading, false, tr("Contraseña"), "", "");
                let set = if s.password.is_empty() { tr("Sin contraseña") } else { tr("Puesta") };
                add(Id::Password, true, tr("Contraseña"), set, tr("Protege esta configuración. Dejala vacía para sacarla.\n\nSi te la olvidás, se puede borrar desde la aplicación."));
                let when = if s.password_on_boot { tr("Siempre al encender") } else { tr("Al entrar acá") };
                add(Id::PasswordWhen, !s.password.is_empty(), tr("Pedirla"), when, tr("Puede pedirse solo para entrar a la configuración, o cada vez que se enciende la máquina."));
                add(Id::Heading, false, tr("Módulo de seguridad"), "", "");
                add(Id::Info, false, "TPM 2.0", tr("No disponible"), tr("SharpnessVM todavía no tiene un TPM."));
            }
            _ => {
                add(Id::Heading, false, tr("Salir"), "", "");
                add(Id::Save, true, tr("Guardar los cambios y reiniciar"), "", tr("Los cambios también quedan en la configuración de la máquina en la aplicación."));
                add(Id::Discard, true, tr("Salir sin guardar"), "", tr("Sigue el arranque con la configuración de antes."));
                add(Id::Defaults, true, tr("Restaurar valores"), "", tr("Vuelve a los valores de fábrica. No cambia la memoria, los núcleos, el video, los discos ni la contraseña."));
                if !self.entries.is_empty() {
                    add(Id::Heading, false, tr("Arrancar ahora"), "", "");
                    for (i, e) in self.entries.iter().enumerate() {
                        add(Id::BootNow(i), true, &e.title, "", &trf!("Está en {}.\n\nArranca este sistema solo por esta vez, sin guardar los cambios.", e.place));
                    }
                }
                add(Id::Heading, false, tr("Energía"), "", "");
                add(Id::Reset, true, tr("Reiniciar"), "", tr("Reinicia sin guardar los cambios."));
                add(Id::PowerOff, true, tr("Apagar"), "", tr("Apaga sin guardar los cambios."));
            }
        }
        out
    }

    /// The choices of a row and which one is set.
    fn options(&self, id: Id) -> (Vec<String>, usize) {
        let s = &self.settings;
        let on_off = |b: bool| (vec![tr("Desactivado").into(), tr("Activado").into()], b as usize);
        let no_yes = |b: bool| (vec![tr("No").into(), tr("Sí").into()], b as usize);
        let two = |a: &str, b: &str, second: bool| (vec![a.into(), b.into()], second as usize);
        match id {
            Id::Language => {
                let names = Lang::ALL.iter().map(|l| l.name().to_string());
                ([trf!("Automático ({})", self.host.language.name())].into_iter().chain(names).collect(), s.language.map_or(0, |l| l as usize + 1))
            }
            Id::ClockBase => two("UTC", tr("Hora local"), s.clock_local),
            Id::Virtualization => on_off(s.virtualization),
            Id::Hyperv => on_off(s.hyperv),
            Id::Gpu => on_off(s.gpu),
            Id::Net => on_off(s.net),
            Id::Serial => on_off(s.serial),
            Id::SecureBoot => on_off(s.secure_boot),
            Id::DiskOn(i) => no_yes(s.disks[i].connected),
            Id::DiskReadOnly(i) => no_yes(s.disks[i].read_only),
            Id::DiskBus(i) => two(tr("virtio: más rápido, para Linux"), tr("SATA: para Windows y cualquier sistema"), s.disks[i].bus == Bus::Sata),
            Id::ThirdParty => two(tr("Solo Windows"), tr("Windows y terceros"), s.third_party_ca),
            Id::PasswordWhen => two(tr("Al entrar a la configuración"), tr("Siempre al encender"), s.password_on_boot),
            Id::Resolution => {
                let r = self.resolutions();
                let at = r.iter().position(|r| *r == s.resolution).unwrap_or(0);
                (r.iter().map(|(w, h)| format!("{w} × {h}")).collect(), at)
            }
            Id::Logo => {
                let l = with(&LOGO_MS, s.logo_ms);
                let at = l.iter().position(|m| *m == s.logo_ms).unwrap_or(0);
                (l.iter().map(|m| if *m == 0 { tr("Sin logo (arranque rápido)").into() } else { seconds(*m) }).collect(), at)
            }
            Id::Menu => {
                let l = with(&MENU_MS, s.menu_ms);
                let at = l.iter().position(|m| *m == s.menu_ms).unwrap_or(0);
                (l.iter().map(|m| menu_text(*m)).collect(), at)
            }
            Id::Slot(n) => {
                let current = self.order()[n];
                let mut items: Vec<String> = self.entries.iter().map(|e| format!("{} ({})", e.title, e.place)).collect();
                items.push(tr("Desactivado").into());
                (items, if self.disabled(current) { self.entries.len() } else { current })
            }
            Id::Trust => (self.entries.iter().map(|e| format!("{} ({})", e.title, e.place)).collect(), 0),
            _ => (Vec::new(), 0),
        }
    }

    fn resolutions(&self) -> Vec<(u32, u32)> {
        with(&RESOLUTIONS, self.settings.resolution)
    }

    fn choose(&mut self, id: Id, n: usize) -> Action {
        let on = n == 1;
        let resolution = self.resolutions().get(n).copied();
        let s = &mut self.settings;
        match id {
            Id::Language => {
                s.language = n.checked_sub(1).map(|i| Lang::ALL[i]);
                i18n::set(s.language.unwrap_or(self.host.language));
            }
            Id::ClockBase => s.clock_local = on,
            Id::Virtualization => s.virtualization = on,
            Id::Hyperv => s.hyperv = on,
            Id::Gpu => s.gpu = on,
            Id::Net => s.net = on,
            Id::Serial => s.serial = on,
            Id::SecureBoot => s.secure_boot = on,
            Id::DiskOn(i) => s.disks[i].connected = on,
            Id::DiskReadOnly(i) => s.disks[i].read_only = on,
            Id::DiskBus(i) => s.disks[i].bus = if on { Bus::Sata } else { Bus::Virtio },
            Id::ThirdParty => s.third_party_ca = on,
            Id::PasswordWhen => s.password_on_boot = on,
            Id::Resolution => s.resolution = resolution.unwrap_or(s.resolution),
            Id::Logo => s.logo_ms = with(&LOGO_MS, s.logo_ms)[n],
            Id::Menu => s.menu_ms = with(&MENU_MS, s.menu_ms)[n],
            Id::Slot(slot) => self.set_slot(slot, n),
            Id::Trust => return Action::Trust(n),
            _ => {}
        }
        Action::None
    }

    /// Puts an entry in a place of the boot order, or (`entry` past the last one) turns off what is there.
    fn set_slot(&mut self, slot: usize, entry: usize) {
        let mut order = self.order();
        let current = order[slot];
        if entry < self.entries.len() {
            let from = order.iter().position(|i| *i == entry).unwrap_or(slot);
            order.swap(slot, from);
            let id = self.entries[entry].id.clone();
            self.settings.boot_disabled.retain(|d| *d != id);
        } else if !self.disabled(current) {
            if order.iter().filter(|i| !self.disabled(**i)).count() == 1 {
                return self.message(tr("Orden de arranque"), tr("Tiene que quedar al menos un sistema activado."));
            }
            order.remove(slot);
            order.push(current);
            self.settings.boot_disabled.push(self.entries[current].id.clone());
        }
        // Entries of disks that are not connected now keep their place at the end.
        let mut ids: Vec<String> = order.iter().map(|i| self.entries[*i].id.clone()).collect();
        ids.extend(self.settings.boot_order.iter().filter(|id| self.entries.iter().all(|e| e.id != **id)).cloned());
        self.settings.boot_order = ids;
    }

    fn open(&mut self, id: Id, label: &str) -> Action {
        let input = |title: &str, hint: String, field: Field, text: String| {
            Some(Popup::Input { id, title: title.into(), hint, field, text, first: None, error: String::new() })
        };
        let ask = |text: &str, action: Ask| Some(Popup::Ask { text: text.into(), action, yes: true });
        self.popup = match id {
            Id::Memory => {
                let (min, max) = (MEMORY_MIN, self.host.memory_max_mib.max(self.saved.memory_mib));
                input(tr("Memoria en MB"), trf!("De {} a {}. Las flechas suman o restan 128.", min, max), Field::Number { min, max, step: 128 }, self.settings.memory_mib.to_string())
            }
            Id::Cpus => {
                let max = self.host.cpus_max.max(self.saved.cpus) as u64;
                input(tr("Núcleos"), trf!("De {} a {}.", 1, max), Field::Number { min: 1, max, step: 1 }, self.settings.cpus.to_string())
            }
            Id::Date => input(tr("Fecha"), tr("Día, mes y año, solo los números.").into(), Field::Date, String::new()),
            Id::Time => input(tr("Hora"), tr("Hora, minutos y segundos, solo los números.").into(), Field::Time, String::new()),
            Id::Password => input(tr("Contraseña nueva"), tr("Letras y números. Vacía saca la contraseña.").into(), Field::Password, String::new()),
            Id::ClockReset => {
                self.settings.clock_offset = 0;
                None
            }
            Id::Untrust => ask(tr("¿Olvidar todos los programas de confianza?"), Ask::Untrust),
            Id::Save => return self.key(Key::F10),
            Id::Discard if !self.changed() => return Action::Leave,
            Id::Discard => ask(tr("¿Salir y perder los cambios?"), Ask::Discard),
            Id::Defaults => return self.key(Key::F9),
            Id::BootNow(i) if !self.changed() => return Action::Boot(i),
            Id::BootNow(i) => ask(tr("Hay cambios sin guardar. ¿Arrancar igual y perderlos?"), Ask::Do(Action::Boot(i))),
            Id::Reset => ask(tr("¿Reiniciar la máquina?"), Ask::Do(Action::Reset)),
            Id::PowerOff => ask(tr("¿Apagar la máquina?"), Ask::Do(Action::PowerOff)),
            _ => {
                let (items, sel) = self.options(id);
                Some(Popup::List { id, title: label.trim_end_matches('…').into(), items, sel })
            }
        };
        Action::None
    }

    pub fn key(&mut self, k: Key) -> Action {
        if let Some(p) = self.popup.take() {
            return self.popup_key(p, k);
        }
        let rows = self.rows();
        let sel = self.sel[self.tab].min(rows.len() - 1);
        let step = |from: usize, by: isize| {
            let mut at = from as isize + by;
            while let Some(r) = usize::try_from(at).ok().and_then(|i| rows.get(i)) {
                if r.enabled {
                    return at as usize;
                }
                at += by;
            }
            from
        };
        let mut to = sel;
        match k {
            Key::Left => self.tab = (self.tab + TABS.len() - 1) % TABS.len(),
            Key::Right | Key::Tab => self.tab = (self.tab + 1) % TABS.len(),
            Key::Up => to = step(sel, -1),
            Key::Down => to = step(sel, 1),
            Key::Home => to = rows.iter().position(|r| r.enabled).unwrap_or(0),
            Key::End => to = rows.iter().rposition(|r| r.enabled).unwrap_or(0),
            Key::Enter if rows[sel].enabled => return self.open(rows[sel].id, &rows[sel].label),
            Key::F9 => self.popup = Some(Popup::Ask { text: tr("¿Volver a los valores de fábrica?").into(), action: Ask::Defaults, yes: true }),
            Key::F10 if self.changed() => self.popup = Some(Popup::Ask { text: tr("¿Guardar los cambios y reiniciar?").into(), action: Ask::Save, yes: true }),
            Key::F10 => self.popup = Some(Popup::Ask { text: tr("No hay cambios. ¿Salir y arrancar?").into(), action: Ask::Discard, yes: true }),
            Key::Esc => {
                let text = if self.changed() { tr("¿Salir y perder los cambios?") } else { tr("¿Salir y arrancar?") };
                self.popup = Some(Popup::Ask { text: text.into(), action: Ask::Discard, yes: !self.changed() });
            }
            _ => {}
        }
        if to != sel {
            self.sel[self.tab] = to;
        }
        Action::None
    }

    fn popup_key(&mut self, p: Popup, k: Key) -> Action {
        self.popup = match p {
            Popup::Message { .. } if matches!(k, Key::Enter | Key::Esc) => None,
            Popup::List { id, title, items, mut sel } => {
                match k {
                    Key::Esc => return Action::None,
                    Key::Enter => return self.choose(id, sel),
                    Key::Up => sel = sel.saturating_sub(1),
                    Key::Down => sel = (sel + 1).min(items.len() - 1),
                    Key::Home => sel = 0,
                    Key::End => sel = items.len() - 1,
                    _ => {}
                }
                Some(Popup::List { id, title, items, sel })
            }
            Popup::Ask { text, action, yes } => match k {
                Key::Esc | Key::Char('n' | 'N') => None,
                Key::Enter if !yes => None,
                Key::Enter => return self.confirmed(action),
                Key::Char(c) if tr("Sí").starts_with(c.to_ascii_uppercase()) => return self.confirmed(action),
                Key::Left | Key::Right | Key::Tab => Some(Popup::Ask { text, action, yes: !yes }),
                _ => Some(Popup::Ask { text, action, yes }),
            },
            Popup::Input { id, title, hint, field, mut text, first, mut error } => {
                let room = match field {
                    Field::Number { .. } => 8,
                    Field::Date => 8,
                    Field::Time => 6,
                    Field::Password => MAX_PASSWORD,
                };
                match k {
                    Key::Esc => return Action::None,
                    Key::Backspace => drop(text.pop()),
                    Key::Del => text.clear(),
                    Key::Digit(d) if text.len() < room => text.push((b'0' + d) as char),
                    Key::Char(c) if field == Field::Password && text.len() < room => text.push(c),
                    Key::Up | Key::Down => {
                        if let Field::Number { min, max, step } = field {
                            let v: u64 = text.parse().unwrap_or(min);
                            // To the next multiple, so that odd values meet round ones.
                            let v = if k == Key::Up { (v / step + 1) * step } else { v.div_ceil(step).saturating_sub(1) * step };
                            text = v.clamp(min, max).to_string();
                        }
                    }
                    Key::Enter if field == Field::Password => {
                        match first {
                            None if text.is_empty() => {
                                self.settings.password.clear();
                                self.settings.password_on_boot = false;
                                return Action::None;
                            }
                            None => {
                                self.popup = Some(Popup::Input { id, title: tr("Repetí la contraseña").into(), hint: String::new(), field, text: String::new(), first: Some(text), error });
                                return Action::None;
                            }
                            Some(f) if f == text => {
                                self.settings.password = password::make(&text, self.salt);
                                return Action::None;
                            }
                            Some(_) => return self.open_password_again(id),
                        }
                    }
                    Key::Enter => match self.set_field(id, field, &text) {
                        Ok(()) => return Action::None,
                        Err(e) => error = e,
                    },
                    _ => {}
                }
                if k != Key::Enter {
                    error.clear();
                }
                Some(Popup::Input { id, title, hint, field, text, first, error })
            }
            p => Some(p),
        };
        Action::None
    }

    fn open_password_again(&mut self, id: Id) -> Action {
        self.open(id, "");
        if let Some(Popup::Input { error, .. }) = &mut self.popup {
            *error = tr("No coinciden. Empezá de nuevo.").into();
        }
        Action::None
    }

    fn set_field(&mut self, id: Id, field: Field, text: &str) -> Result<(), String> {
        let shown = self.clock;
        let now = match field {
            Field::Number { min, max, .. } => {
                let v = text.parse().ok().filter(|v| (min..=max).contains(v)).ok_or(trf!("Tiene que ser de {} a {}.", min, max))?;
                match id {
                    Id::Memory if v % 2 != 0 => return Err(tr("Tiene que ser un número par.").into()),
                    Id::Memory => self.settings.memory_mib = v,
                    _ => self.settings.cpus = v as u32,
                }
                return Ok(());
            }
            Field::Date => {
                let [d, m, y] = if year_first() { parse_digits(text, [4, 2, 2]).map(|[y, m, d]| [d, m, y]) } else { parse_digits(text, [2, 2, 4]) }.ok_or(tr("Faltan números."))?;
                if !(1..=12).contains(&m) || !(2000..2100).contains(&y) || d < 1 || date(days(y, m, d)) != (y, m, d) {
                    return Err(tr("Esa fecha no existe.").into());
                }
                days(y, m, d) * 86_400 + shown.rem_euclid(86_400)
            }
            Field::Time => {
                let [h, m, s] = parse_digits(text, [2, 2, 2]).ok_or(tr("Faltan números."))?;
                if h > 23 || m > 59 || s > 59 {
                    return Err(tr("Esa hora no existe.").into());
                }
                shown - shown.rem_euclid(86_400) + h * 3600 + m * 60 + s
            }
            Field::Password => return Ok(()),
        };
        self.settings.clock_offset += now - shown;
        self.clock = now;
        Ok(())
    }

    fn confirmed(&mut self, a: Ask) -> Action {
        match a {
            Ask::Save => return Action::Save,
            Ask::Discard => return Action::Leave,
            Ask::Defaults => self.settings = self.settings.restored(),
            Ask::Untrust => self.settings.trusted.clear(),
            Ask::Do(a) => return a,
        }
        Action::None
    }

    pub fn draw(&self, c: &mut Canvas) {
        c.clear();
        let (font, title, line) = (c.text, c.title, c.text.line);
        let (w, margin) = (c.width, line);
        // Header: mark, name, machine and clock.
        let top = line * 2 / 3;
        c.mark(margin, top + title.line / 8, title.line * 3 / 4, WHITE);
        c.write(title, margin + title.line + line / 6, top, w / 2, "SharpnessVM", WHITE);
        let y = top + (title.line - line) / 2;
        let clock = format!("{}  {}", date_text(self.clock), time_text(self.clock));
        let x = c.write_right(font, w - margin, y, &clock, SOFT);
        c.write_right(font, x.saturating_sub(line), y, &self.host.name, WHITE);
        // Tabs.
        let y = top + title.line + line / 2;
        let tab_h = line * 3 / 2;
        let mut x = margin;
        for (i, t) in TABS.iter().enumerate() {
            let width = font.text_width(tr(t)) + line * 3 / 2;
            let on = i == self.tab;
            if on {
                c.fill(x, y, width, tab_h, WHITE);
            }
            c.write(font, x + line * 3 / 4, y + (tab_h - line) / 2, w, tr(t), if on { BLACK } else { SOFT });
            x += width;
        }
        let body = y + tab_h;
        c.fill(0, body, w, line.div_ceil(12), WHITE);
        // Rows on the left, the explanation of the selected one on the right.
        let (top, bottom) = (body + line * 2 / 3, c.height - line * 2 - line / 3);
        let split = w * 64 / 100;
        c.fill(split, body, 1, c.height - line * 2 - body, LINE);
        let rows = self.rows();
        let sel = self.sel[self.tab].min(rows.len() - 1);
        let row_h = line * 13 / 10;
        let fit = (bottom - top) / row_h;
        // Keep the heading above and some rows around the selected one in sight.
        let first = if rows.len() <= fit || sel < fit * 2 / 3 { 0 } else { (sel - fit * 2 / 3 + 1).min(rows.len() - fit) };
        let label_end = margin + (split - margin) * 48 / 100;
        for (n, r) in rows.iter().enumerate().skip(first).take(fit) {
            let y = top + (n - first) * row_h;
            let ty = y + (row_h - line) / 2;
            if r.id == Id::Heading {
                c.write(font, margin, ty, split - margin, &r.label, SOFT);
                c.fill(margin, y + row_h - 1, split - 2 * margin, 1, LINE);
                continue;
            }
            let on = n == sel && r.enabled;
            if on {
                c.fill(margin, y, split - 2 * margin, row_h, WHITE);
            }
            let color = if on { BLACK } else if r.enabled { WHITE } else if r.id == Id::Info { SOFT } else { OFF };
            let (pad, end) = (line / 2, split - margin - line / 2);
            c.write(font, margin + pad, ty, if r.value.is_empty() { end } else { label_end }, &r.label, color);
            c.write(font, label_end + pad, ty, end, &r.value, color);
        }
        if rows.len() > fit {
            let (x, h) = (split - line / 3, fit * row_h);
            c.fill(x, top, 2, h, LINE);
            c.fill(x - 1, top + h * first / rows.len(), 4, h * fit / rows.len(), WHITE);
        }
        let r = &rows[sel];
        let (x, mut y) = (split + margin, top);
        for l in wrap(title, r.label.trim_end_matches('…'), w - margin - x) {
            c.write(title, x, y, w - margin, &l, WHITE);
            y += title.line;
        }
        y += line / 2;
        for l in wrap(font, &r.help, w - margin - x) {
            c.write(font, x, y, w - margin, &l, SOFT);
            y += line;
        }
        if self.changed() {
            c.write(font, x, bottom - line, w - margin, tr("Hay cambios sin guardar"), WHITE);
        }
        c.keys(&[(tr("Flechas"), tr("Moverse")), (tr("Enter"), tr("Cambiar")), ("F9", tr("Valores de fábrica")), ("F10", tr("Guardar y salir")), ("Esc", tr("Salir"))]);
        if let Some(p) = &self.popup {
            c.dim();
            draw_popup(c, p);
        }
    }

    /// The same for a serial terminal: the whole page, or only the current line.
    pub fn text(&self, whole: bool) -> String {
        let rows = self.rows();
        let sel = self.sel[self.tab].min(rows.len() - 1);
        let line = |r: &Row, on: bool| match r.id {
            Id::Heading => format!("  {}\n", r.label),
            _ => format!("  {} {}{}{}\n", if on { ">" } else { " " }, r.label, if r.value.is_empty() { "" } else { ": " }, r.value),
        };
        match &self.popup {
            Some(Popup::List { title, items, sel, .. }) => format!("  [{title}] {}\n", items[*sel]),
            Some(Popup::Input { title, field, text, error, .. }) => format!("  [{title}] {} {error}\n", shown(*field, text)),
            Some(Popup::Ask { text, yes, .. }) => format!("  {text} [{}]\n", if *yes { tr("Sí") } else { tr("No") }),
            Some(Popup::Message { title, text }) => format!("  {title}: {text}\n"),
            None if whole => {
                let rows: String = rows.iter().enumerate().map(|(i, r)| line(r, i == sel)).collect();
                format!("\n  SharpnessVM setup: {}\n{rows}", tr(TABS[self.tab]))
            }
            None => line(&rows[sel], true),
        }
    }

    /// Changes when [`Self::text`] has a different page to show.
    pub fn page(&self) -> usize {
        self.tab
    }
}

/// `list` with `v` added at the end if it is not there: a value set elsewhere is still a choice.
fn with<T: Copy + PartialEq>(list: &[T], v: T) -> Vec<T> {
    let mut l = list.to_vec();
    if !l.contains(&v) {
        l.push(v);
    }
    l
}

fn menu_text(ms: Option<u32>) -> String {
    match ms {
        None => tr("Automático").into(),
        Some(0) => tr("No mostrarlo").into(),
        Some(u32::MAX) => tr("Esperar siempre").into(),
        Some(ms) => seconds(ms),
    }
}

fn shown(field: Field, text: &str) -> String {
    match field {
        Field::Number { .. } => format!("{text}_"),
        Field::Date => masked(text, if year_first() { "____-__-__" } else { "__/__/____" }),
        Field::Time => masked(text, "__:__:__"),
        Field::Password => format!("{}_", "•".repeat(text.chars().count())),
    }
}

/// A box in the middle; returns where its contents go: left, top, right.
fn draw_box(c: &mut Canvas, inner: usize, height: usize) -> (usize, usize, usize) {
    let pad = c.text.line;
    let w = (inner + 2 * pad).min(c.width - 2 * pad);
    let h = (height + 2 * pad).min(c.height);
    let (x, y) = ((c.width - w) / 2, (c.height - h) / 2);
    c.fill(x, y, w, h, BLACK);
    c.frame(x, y, w, h, 2, WHITE);
    (x + pad, y + pad, x + w - pad)
}

fn draw_popup(c: &mut Canvas, p: &Popup) {
    let (font, big, line) = (c.text, c.title, c.text.line);
    let row_h = line * 13 / 10;
    match p {
        Popup::List { title, items, sel, .. } => {
            let widest = items.iter().map(|i| font.text_width(i)).max().unwrap_or(0) + line;
            let fit = items.len().min((c.height - 6 * line - big.line) / row_h);
            let (x, mut y, end) = draw_box(c, widest.max(big.text_width(title)).max(line * 12), big.line + line / 2 + fit * row_h);
            c.write(big, x, y, end, title, WHITE);
            y += big.line + line / 2;
            let first = (sel + 1).saturating_sub(fit);
            for (n, item) in items.iter().enumerate().skip(first).take(fit) {
                if n == *sel {
                    c.fill(x, y, end - x, row_h, WHITE);
                }
                c.write(font, x + line / 2, y + (row_h - line) / 2, end, item, if n == *sel { BLACK } else { WHITE });
                y += row_h;
            }
        }
        Popup::Input { title, hint, field, text, error, .. } => {
            let width = font.text_width(hint).max(big.text_width(title)).max(line * 16);
            let (x, mut y, end) = draw_box(c, width, big.line + line * 4);
            c.write(big, x, y, end, title, WHITE);
            y += big.line + line / 2;
            c.frame(x, y, end - x, line * 3 / 2, 1, WHITE);
            c.write(font, x + line / 2, y + line / 4, end - line / 4, &shown(*field, text), WHITE);
            y += line * 2;
            let below = if error.is_empty() { (hint, SOFT) } else { (error, WHITE) };
            c.write(font, x, y, end, below.0, below.1);
        }
        Popup::Ask { text, yes, .. } => {
            let button = line * 5;
            let (x, y, end) = draw_box(c, font.text_width(text).max(2 * button + line), line * 3 + line / 2);
            c.write(font, x, y, end, text, WHITE);
            let y = y + line * 2;
            for (n, (label, on)) in [(tr("Sí"), *yes), (tr("No"), !*yes)].into_iter().enumerate() {
                let bx = x + n * (button + line);
                if on {
                    c.fill(bx, y, button, line * 3 / 2, WHITE);
                } else {
                    c.frame(bx, y, button, line * 3 / 2, 1, OFF);
                }
                let tx = bx + (button - font.text_width(label)) / 2;
                c.write(font, tx, y + line / 4, end, label, if on { BLACK } else { WHITE });
            }
        }
        Popup::Message { title, text } => {
            let lines = wrap(font, text, line * 22);
            let (x, mut y, end) = draw_box(c, line * 22, big.line + line / 2 + (lines.len() + 1) * line + line);
            c.write(big, x, y, end, title, WHITE);
            y += big.line + line / 2;
            for l in &lines {
                c.write(font, x, y, end, l, WHITE);
                y += line;
            }
            c.write(font, x, y + line, end, tr("Enter para seguir"), SOFT);
        }
    }
}

/// The screen while the machine turns on. `hints`: it can still be interrupted.
pub fn draw_logo(c: &mut Canvas, hints: bool) {
    c.clear();
    let size = c.height / 6;
    let y = c.height * 2 / 5 - size / 2;
    c.mark((c.width - size) / 2, y, size, WHITE);
    c.write_centered(c.title, y + size + c.title.line, "SharpnessVM", WHITE);
    if hints {
        c.keys(&[("F2", tr("Configuración")), ("F12", tr("Menú de arranque"))]);
    }
}

/// A screen with something to say and the keys that lead out of it.
pub fn draw_notice(c: &mut Canvas, title: &str, text: &str, keys: &[(&str, &str)]) {
    c.clear();
    let (line, big) = (c.text.line, c.title);
    let width = (line * 28).min(c.width - 4 * line);
    let x = (c.width - width) / 2;
    let mut y = c.height / 4;
    c.mark(x, y, line * 2, WHITE);
    y += line * 3;
    for l in wrap(big, title, width) {
        c.write(big, x, y, x + width, &l, WHITE);
        y += big.line;
    }
    y += line / 2;
    for l in wrap(c.text, text, width) {
        c.write(c.text, x, y, x + width, &l, SOFT);
        y += line;
    }
    c.keys(keys);
}

/// Asks for the password: `typed` characters so far.
pub fn draw_password(c: &mut Canvas, typed: usize, error: &str) {
    c.clear();
    let title = tr("Contraseña").into();
    let text = "x".repeat(typed);
    draw_popup(c, &Popup::Input { id: Id::Password, title, hint: tr("Escribila y apretá Enter.").into(), field: Field::Password, text, first: None, error: error.into() });
}

/// The boot menu. `counting`: seconds left, `typed`: a number being typed.
pub fn draw_menu(c: &mut Canvas, items: &[Entry], sel: usize, counting: Option<u64>, typed: Option<usize>, setup: bool) {
    c.clear();
    let (font, big, line) = (c.text, c.title, c.text.line);
    let width = (c.width * 7 / 10).max(line * 24).min(c.width - 2 * line);
    let x = (c.width - width) / 2;
    let row_h = line * 8 / 5;
    let fit = items.len().min((c.height - line * 9 - big.line) / row_h).max(1);
    let mut y = (c.height.saturating_sub(big.line + line * 4 + fit * row_h) * 2 / 5).max(line);
    c.mark(x, y + big.line / 8, big.line * 3 / 4, WHITE);
    c.write(big, x + big.line + line / 6, y, x + width, tr("Menú de arranque"), WHITE);
    y += big.line + line * 2 / 3;
    c.fill(x, y, width, line.div_ceil(12), WHITE);
    y += line * 2 / 3;
    let first = (sel + 1).saturating_sub(fit);
    for (n, e) in items.iter().enumerate().skip(first).take(fit) {
        let on = n == sel;
        if on {
            c.fill(x, y, width, row_h, WHITE);
        }
        let (ty, end) = (y + (row_h - line) / 2, x + width - line / 2);
        let place = c.write_right(font, end, ty, &e.place, if on { BLACK } else { SOFT });
        c.write(font, x + line / 2, ty, place.saturating_sub(line), &format!("{}   {}", n + 1, e.title), if on { BLACK } else { WHITE });
        y += row_h;
    }
    y += line * 2 / 3;
    let status = match (counting, typed) {
        (Some(s), _) => trf!("Arranca solo en {} s. Cualquier tecla lo frena.", s),
        (None, Some(n)) => trf!("Número: {}_", n),
        _ => String::new(),
    };
    c.write(font, x, y, x + width, &status, SOFT);
    let keys = [(tr("Flechas"), tr("Elegir")), (tr("Enter"), tr("Arrancar")), ("F2", tr("Configuración"))];
    c.keys(if setup { &keys } else { &keys[..2] });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Disk;

    fn entry(id: &str, title: &str) -> Entry {
        Entry { id: id.into(), title: title.into(), place: "Disco 1".into() }
    }

    fn setup() -> Setup {
        let disk = |bus, name: &str| Disk { bus, read_only: false, connected: true, size: 64 << 30, name: name.into() };
        let settings = Settings { memory_mib: 4096, cpus: 4, disks: vec![disk(Bus::Sata, "disk0.img"), disk(Bus::Dvd, "Windows11_23H2_ProEduEnterprise_Spanish_x64.iso")], ..Default::default() };
        let host = Host { name: "Windows 11".into(), memory_max_mib: 11904, cpus_max: 12, can_virtualize: true, utc_offset: -10800, ..Default::default() };
        let info = Info { version: "1.0".into(), cpu: "AMD Ryzen 5 7600 6-Core Processor".into(), amd: true, revoked: 443 };
        let mut s = Setup::new(settings, host, info, vec![entry("0:auto", "Windows"), entry("1:auto", "DVD"), entry("0:rescue", "Rescate")], 0, [1; 16]);
        s.set_clock(days(2026, 12, 25) * 86_400 + 15 * 3600);
        s
    }

    fn go(s: &mut Setup, label: &str) {
        for _ in 0..TABS.len() {
            s.key(Key::Home);
            for _ in 0..60 {
                if s.rows()[s.sel[s.tab]].label.starts_with(label) {
                    return;
                }
                s.key(Key::Down);
            }
            s.key(Key::Right);
        }
        panic!("no row {label}");
    }

    fn pick(s: &mut Setup, label: &str, item: usize) -> Action {
        go(s, label);
        s.key(Key::Enter);
        s.key(Key::Home);
        for _ in 0..item {
            s.key(Key::Down);
        }
        s.key(Key::Enter)
    }

    fn type_in(s: &mut Setup, text: &str) {
        for c in text.chars() {
            s.key(c.to_digit(10).map_or(Key::Char(c), |d| Key::Digit(d as u8)));
        }
        s.key(Key::Enter);
    }

    #[test]
    fn every_option_changes_its_setting() {
        let mut s = setup();
        for (label, item) in [
            ("Virtualización", 1), ("Relojes", 0), ("Aceleración", 1), ("Placa de red", 0), ("Puerto serie", 0), ("Arranque seguro", 1),
            ("Claves de", 0), ("Reloj del", 1), ("Logo", 0), ("Menú de", 6), ("Resolución", 7), ("Conexión", 0), ("Solo lectura", 1), ("Conectado", 0),
        ] {
            let before = s.settings.clone();
            assert_eq!(pick(&mut s, label, item), Action::None);
            assert_ne!(s.settings, before, "{label}");
        }
        let v = &s.settings;
        assert!(v.virtualization && !v.hyperv && v.gpu && !v.net && !v.serial && v.secure_boot && !v.third_party_ca && v.clock_local);
        assert_eq!((v.logo_ms, v.menu_ms, v.resolution), (0, Some(u32::MAX), (1920, 1080)));
        assert_eq!(v.disks[0], Disk { bus: Bus::Virtio, read_only: true, connected: false, size: 64 << 30, name: "disk0.img".into() });
        assert_eq!((s.key(Key::F10), s.key(Key::Enter)), (Action::None, Action::Save));
        s.key(Key::F9);
        s.key(Key::Enter);
        assert!(!s.settings.secure_boot && s.settings.memory_mib == 4096 && !s.settings.disks[0].connected);
    }

    #[test]
    fn numbers_have_limits() {
        let mut s = setup();
        go(&mut s, "Tamaño");
        s.key(Key::Enter);
        s.key(Key::Del);
        type_in(&mut s, "999999");
        assert!(matches!(&s.popup, Some(Popup::Input { error, .. }) if error.contains("11904")));
        s.key(Key::Del);
        type_in(&mut s, "2050");
        assert_eq!((s.popup.is_none(), s.settings.memory_mib), (true, 2050));
        s.key(Key::Enter);
        s.key(Key::Up);
        s.key(Key::Enter);
        assert_eq!(s.settings.memory_mib, 2176);
        go(&mut s, "Núcleos");
        s.key(Key::Enter);
        for _ in 0..20 {
            s.key(Key::Up);
        }
        s.key(Key::Enter);
        assert_eq!(s.settings.cpus, 12);
    }

    #[test]
    fn the_clock_keeps_a_difference() {
        assert_eq!((days(1970, 1, 1), days(2025, 12, 15), date(20_437)), (0, 20_437, (2025, 12, 15)));
        let mut s = setup();
        let rtc = s.clock;
        go(&mut s, "Fecha");
        s.key(Key::Enter);
        type_in(&mut s, "30022027");
        assert!(matches!(&s.popup, Some(Popup::Input { error, .. }) if error.contains("no existe")));
        s.key(Key::Del);
        type_in(&mut s, "26122026");
        assert_eq!(s.settings.clock_offset, 86_400);
        s.set_clock(rtc + 5);
        assert_eq!((date_text(s.clock), time_text(s.clock)), ("26/12/2026".into(), "15:00:05".into()));
        go(&mut s, "Hora");
        s.key(Key::Enter);
        type_in(&mut s, "160005");
        assert_eq!(s.settings.clock_offset, 86_400 + 3600);
        pick(&mut s, "Reloj del", 1);
        s.set_clock(rtc);
        assert_eq!(time_text(s.clock), "13:00:00");
        go(&mut s, "Usar la hora");
        s.key(Key::Enter);
        assert_eq!(s.settings.clock_offset, 0);
    }

    #[test]
    fn boot_order() {
        let mut s = setup();
        let ids = |s: &Setup| arrange(&s.entries, s.default, &s.settings);
        assert_eq!(ids(&s), [0, 1, 2]);
        pick(&mut s, "Opción 1", 1);
        assert_eq!(ids(&s), [1, 0, 2]);
        pick(&mut s, "Opción 1", 3);
        assert_eq!(ids(&s), [0, 2]);
        pick(&mut s, "Opción 1", 3);
        pick(&mut s, "Opción 1", 3);
        assert!(matches!(s.popup, Some(Popup::Message { .. })), "one must stay");
        s.key(Key::Enter);
        assert_eq!(ids(&s), [2]);
        pick(&mut s, "Opción 3", 0);
        assert_eq!(ids(&s), [2, 0]);
        // A default of the disk's own comes first while nobody orders otherwise, and unknown entries do no harm.
        assert_eq!(arrange(&s.entries, 2, &Settings::default()), [2, 0, 1]);
        assert_eq!(arrange(&s.entries, 9, &Settings { boot_order: vec!["7:x".into(), "1:auto".into()], ..Default::default() }), [1, 0, 2]);
    }

    #[test]
    fn password_is_asked_twice() {
        let mut s = setup();
        go(&mut s, "Contraseña");
        s.key(Key::Enter);
        type_in(&mut s, "abc1");
        type_in(&mut s, "abc2");
        assert!(s.settings.password.is_empty() && s.popup.is_some());
        type_in(&mut s, "abc1");
        type_in(&mut s, "abc1");
        assert!(password::check(&s.settings.password, "abc1") && s.popup.is_none());
        pick(&mut s, "Pedirla", 1);
        assert!(s.settings.password_on_boot);
        go(&mut s, "Contraseña");
        s.key(Key::Enter);
        s.key(Key::Enter);
        assert!(s.settings.password.is_empty() && !s.settings.password_on_boot);
    }

    #[test]
    fn leaving() {
        let mut s = setup();
        assert_eq!((s.key(Key::Esc), s.key(Key::Enter)), (Action::None, Action::Leave));
        go(&mut s, "DVD");
        assert_eq!(s.key(Key::Enter), Action::Boot(1));
        assert_eq!(pick(&mut s, "Confiar", 1), Action::Trust(1));
        s.trust(1, Some([5; 32]));
        s.key(Key::Enter);
        assert!(s.changed());
        s.key(Key::Esc);
        assert_eq!((s.key(Key::Enter), s.popup.is_none()), (Action::None, true), "losing changes is not the default");
    }

    /// `SETUP_SHOTS=<folder>` writes every screen as a picture to look at.
    #[test]
    fn everything_fits_on_every_screen() {
        let shots = std::env::var_os("SETUP_SHOTS").map(std::path::PathBuf::from);
        for (w, h) in [(640, 480), (800, 600), (1280, 720), (1920, 1080), (2560, 1440)] {
            let mut c = Canvas::new(w, h);
            let save = |c: &Canvas, name: &str| {
                assert!(c.pixels.iter().any(|p| *p == WHITE));
                assert!(c.pixels.iter().all(|p| p >> 16 == p & 255 && p >> 8 & 255 == p & 255), "only black, white and grays");
                if let Some(dir) = &shots {
                    let mut out = format!("P5 {w} {h} 255\n").into_bytes();
                    out.extend(c.pixels.iter().map(|p| *p as u8));
                    std::fs::write(dir.join(format!("{w}-{name}.pgm")), out).unwrap();
                }
            };
            let mut s = setup();
            for tab in 0..TABS.len() {
                s.draw(&mut c);
                save(&c, &format!("tab{tab}"));
                s.key(Key::End);
                s.draw(&mut c);
                save(&c, &format!("tab{tab}-end"));
                s.key(Key::Right);
            }
            for (n, label) in ["Resolución", "Tamaño", "Fecha", "Opción 1", "Apagar"].into_iter().enumerate() {
                go(&mut s, label);
                s.key(Key::Enter);
                s.draw(&mut c);
                save(&c, &format!("popup{n}"));
                s.key(Key::Esc);
            }
            s.message("Título", "Un texto que explica algo con bastante detalle, para que ocupe más de un renglón de la caja.");
            s.draw(&mut c);
            save(&c, "message");
            draw_logo(&mut c, true);
            save(&c, "logo");
            draw_menu(&mut c, &s.entries, 1, Some(5), None, true);
            save(&c, "menu");
            draw_password(&mut c, 5, "");
            save(&c, "password");
            draw_notice(&mut c, "El arranque seguro bloqueó «Alpine Linux»", "No está firmado.", &[("F2", "Configuración"), ("Enter", "Volver a intentar")]);
            save(&c, "notice");
        }
    }
}
