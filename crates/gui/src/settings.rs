//! The "Configuración" dialog of a machine.

use i18n::{app::tr, trf};
use std::path::PathBuf;

use gpui::prelude::*;
use gpui::{AnyElement, App, Context, Entity, SharedString, Styled, Window, div, px, svg};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{Input, InputState};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::{ActiveTheme, Disableable, Icon, Sizable, WindowExt, h_flex, v_flex};
use library::{AgentAccess, AgentConfig, BootConfig, DiskBus, DiskEntry, PortForward, SecureBootConfig, Vm, VmConfig};

use i18n::Lang;
use crate::form::{Hardware, help, note, pick_file, reject, row, sections};
use crate::manager::{Manager, footer, human_bytes};
use crate::new_vm::parse_gb;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Section {
    General,
    System,
    Boot,
    Display,
    Storage,
    Network,
    Agents,
    Advanced,
}

const SECTIONS: [Section; 8] = [Section::General, Section::System, Section::Boot, Section::Display, Section::Storage, Section::Network, Section::Agents, Section::Advanced];

const TITLES: [(&str, &str); 8] = [
    ("General", "icons/settings-2.svg"),
    ("Sistema", "icons/cpu.svg"),
    ("Arranque", "icons/power.svg"),
    ("Pantalla", "icons/monitor.svg"),
    ("Almacenamiento", "icons/hard-drive.svg"),
    ("Red", "icons/network.svg"),
    ("Agentes", "icons/bot.svg"),
    ("Avanzado", "icons/wrench.svg"),
];

pub fn bus_label(bus: DiskBus) -> &'static str {
    match bus {
        DiskBus::Virtio => "virtio",
        DiskBus::Sata => "SATA",
        DiskBus::Cdrom => "DVD",
    }
}

struct DiskRow {
    entry: DiskEntry,
    /// Size of a disk that is created when the settings are saved.
    new_mib: Option<u64>,
    info: String,
}

struct SettingsForm {
    section: Section,
    vm: Vm,
    hardware: Hardware,
    gpu: bool,
    boot_menu: Entity<InputState>,
    disks: Vec<DiskRow>,
    new_disk_gb: Entity<InputState>,
    net: bool,
    host_access: bool,
    lan_access: bool,
    agents: AgentConfig,
    forwards: Vec<(Entity<InputState>, Entity<InputState>)>,
    firmware: Option<PathBuf>,
    enlightenments: bool,
    sound: bool,
    virtualization: bool,
    serial: bool,
    local_clock: bool,
    boot: BootConfig,
    secure_boot: SecureBootConfig,
    language: Option<String>,
    /// Why the last chosen file was refused.
    problem: Option<String>,
}

fn port_input(value: Option<u16>, hint: &'static str, window: &mut Window, cx: &mut App) -> Entity<InputState> {
    let value = value.map(|p| p.to_string()).unwrap_or_default();
    cx.new(|cx| InputState::new(window, cx).default_value(value).placeholder(hint))
}

impl SettingsForm {
    fn new(vm: Vm, section: Section, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let c = &vm.config;
        let boot = c.boot_timeout_ms.map(|ms| if ms == u32::MAX { tr("siempre").into() } else { (ms as f64 / 1000.0).to_string() }).unwrap_or_default();
        let disks = c
            .disks
            .iter()
            .map(|d| DiskRow {
                entry: d.clone(),
                new_mib: None,
                info: std::fs::metadata(vm.resolve_disk(d)).map_or(tr("No se encuentra el archivo").into(), |m| human_bytes(m.len())),
            })
            .collect();
        Self {
            section,
            hardware: Hardware::new(c, window, cx),
            gpu: c.gpu,
            boot_menu: cx.new(|cx| InputState::new(window, cx).default_value(boot).placeholder(tr("Predeterminado"))),
            disks,
            new_disk_gb: cx.new(|cx| InputState::new(window, cx).default_value("20")),
            net: c.net.enabled,
            host_access: c.net.host_access,
            lan_access: c.net.lan_access,
            agents: c.agents,
            forwards: c.net.forwards.iter().map(|f| (port_input(Some(f.host), tr("Puerto"), window, cx), port_input(Some(f.guest), tr("Puerto"), window, cx))).collect(),
            firmware: c.firmware.clone(),
            enlightenments: c.enlightenments,
            sound: c.sound,
            virtualization: c.virtualization,
            serial: c.serial,
            local_clock: c.clock.local,
            boot: c.boot.clone(),
            secure_boot: c.secure_boot.clone(),
            language: c.language.clone(),
            problem: None,
            vm,
        }
    }

    /// The configuration as filled in and the disks to create for it, or what is wrong.
    fn read(&self, cx: &App) -> Result<(VmConfig, Vec<(PathBuf, u64)>), String> {
        let mut c = self.hardware.read(&self.vm.config, cx)?;
        let boot = self.boot_menu.read(cx).value().trim().replace(',', ".");
        c.boot_timeout_ms = if boot.is_empty() {
            None
        } else if boot == tr("siempre") {
            Some(u32::MAX)
        } else {
            match boot.parse::<f64>() {
                Ok(s) if (0.0..=600.0).contains(&s) => Some((s * 1000.0).round() as u32),
                _ => return Err(tr("El menú de arranque tiene que ser un número de segundos entre 0 y 600, o «siempre»").into()),
            }
        };
        c.gpu = self.gpu;
        c.firmware = self.firmware.clone();
        c.enlightenments = self.enlightenments;
        c.sound = self.sound;
        c.virtualization = self.virtualization;
        c.serial = self.serial;
        c.clock.local = self.local_clock;
        c.boot = self.boot.clone();
        c.secure_boot = self.secure_boot.clone();
        c.language = self.language.clone();
        c.disks = self.disks.iter().map(|d| d.entry.clone()).collect();
        c.net.enabled = self.net;
        c.net.host_access = self.host_access;
        c.net.lan_access = self.lan_access;
        c.agents = self.agents;
        let port = |i: &Entity<InputState>| match i.read(cx).value().trim().parse::<u16>() {
            Ok(p) if p > 0 => Ok(p),
            _ => Err(tr("Los puertos son números de 1 a 65535").to_string()),
        };
        c.net.forwards = self.forwards.iter().map(|(h, g)| Ok(PortForward { host: port(h)?, guest: port(g)? })).collect::<Result<_, String>>()?;
        let new = self.disks.iter().filter_map(|d| Some((d.entry.path.clone(), d.new_mib?))).collect();
        Ok((c, new))
    }

    fn add_new_disk(&mut self, cx: &mut Context<Self>) {
        match parse_gb(&self.new_disk_gb.read(cx).value()) {
            Ok(mib) => {
                let used = |p: &PathBuf| self.vm.dir.join(p).exists() || self.disks.iter().any(|d| &d.entry.path == p);
                let path = (0..).map(|i| PathBuf::from(format!("disk{i}.img"))).find(|p| !used(p)).unwrap();
                // A guest without virtio drivers keeps working with the bus it already uses.
                let bus = self.disks.iter().map(|d| d.entry.bus).find(|b| *b != DiskBus::Cdrom).unwrap_or_default();
                self.disks.push(DiskRow { entry: DiskEntry { path, read_only: false, bus, connected: true }, new_mib: Some(mib), info: trf!("{}, se crea al guardar", human_bytes(mib << 20)) });
                self.problem = None;
            }
            Err(e) => self.problem = Some(e),
        }
        cx.notify();
    }

    fn add_file(&mut self, path: PathBuf, dvd: bool) {
        let ok = if dvd { library::windows::check_iso(&path) } else { library::check_disk_image(&path) };
        if let Err(e) = ok {
            self.problem = Some(format!("{e:#}"));
            return;
        }
        let bus = if dvd { DiskBus::Cdrom } else { DiskBus::Virtio };
        let info = std::fs::metadata(&path).map_or(String::new(), |m| human_bytes(m.len()));
        self.disks.push(DiskRow { entry: DiskEntry { path, read_only: dvd, bus, connected: true }, new_mib: None, info });
        self.problem = None;
    }

    fn disk_row(&self, i: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let d = &self.disks[i];
        let theme = cx.theme().clone();
        let dvd = d.entry.bus == DiskBus::Cdrom;
        let missing = d.new_mib.is_none() && !self.vm.resolve_disk(&d.entry).exists();
        let name = d.entry.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let small = |id: &str, icon: &'static str, tip: &'static str| {
            Button::new(SharedString::from(format!("{id}-{i}"))).ghost().xsmall().icon(Icon::empty().path(icon)).tooltip(tip).accessibility_label(format!("{tip}: {name}"))
        };
        let form = cx.entity();
        h_flex()
            .gap_2()
            .py_2()
            .items_center()
            .border_b_1()
            .border_color(theme.border)
            .child(svg().path(if dvd { "icons/disc.svg" } else { "icons/hard-drive.svg" }).size(px(16.0)).flex_none().text_color(theme.muted_foreground))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_sm().truncate().child(name.clone()))
                    .child(div().text_xs().truncate().text_color(if missing { theme.danger } else { theme.muted_foreground }).child(d.info.clone())),
            )
            .child(Checkbox::new(SharedString::from(format!("on-{i}"))).label(tr("Conectado")).small().checked(d.entry.connected).on_click(cx.listener(move |this, on: &bool, _w, cx| {
                this.disks[i].entry.connected = *on;
                cx.notify();
            })))
            .when(!dvd, |r| {
                r.child(Checkbox::new(SharedString::from(format!("ro-{i}"))).label(tr("Solo lectura")).small().checked(d.entry.read_only).disabled(d.new_mib.is_some()).on_click(
                    cx.listener(move |this, on: &bool, _w, cx| {
                        this.disks[i].entry.read_only = *on;
                        cx.notify();
                    }),
                ))
                .child(
                    Button::new(SharedString::from(format!("bus-{i}"))).label(bus_label(d.entry.bus)).xsmall().dropdown_caret(true).dropdown_menu(move |mut menu, _w, cx| {
                        let current = form.read(cx).disks.get(i).map(|d| d.entry.bus);
                        for (bus, label) in [(DiskBus::Virtio, tr("virtio: más rápido, para Linux")), (DiskBus::Sata, tr("SATA: para Windows y cualquier sistema"))] {
                            let form = form.clone();
                            menu = menu.item(PopupMenuItem::new(label).checked(current == Some(bus)).on_click(move |_, _w, cx| {
                                form.update(cx, |f, cx| {
                                    f.disks[i].entry.bus = bus;
                                    cx.notify();
                                })
                            }));
                        }
                        menu
                    }),
                )
            })
            .child(small("up", "icons/arrow-up.svg", tr("Subir")).disabled(i == 0).on_click(cx.listener(move |this, _, _w, cx| {
                this.disks.swap(i, i - 1);
                cx.notify();
            })))
            .child(small("remove", "icons/x.svg", tr("Quitar")).on_click(cx.listener(move |this, _, _w, cx| {
                this.disks.remove(i);
                cx.notify();
            })))
    }

    fn storage(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let rows: Vec<_> = (0..self.disks.len()).map(|i| self.disk_row(i, cx).into_any_element()).collect();
        v_flex()
            .gap_3()
            .child(note(tr("Arranca del primer disco que tenga un sistema, y si no hay, del DVD. Quitar un disco de la lista no borra el archivo."), cx))
            .child(if rows.is_empty() { div().text_sm().child(tr("Esta máquina no tiene discos.")) } else { v_flex().border_t_1().border_color(theme.border).children(rows) })
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .text_sm()
                    .child(tr("Disco nuevo de"))
                    .child(div().w(px(64.0)).child(Input::new(&self.new_disk_gb).small()))
                    .child("GB")
                    .child(Button::new("disk-new").label(tr("Agregar")).small().on_click(cx.listener(|this, _, _w, cx| this.add_new_disk(cx)))),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(Button::new("disk-image").label(tr("Usar una imagen…")).small().on_click(cx.listener(|_, _, _w, cx| pick_file(cx, |this, p, _| this.add_file(p, false)))))
                    .child(Button::new("disk-iso").label(tr("Poner un DVD (ISO)…")).small().on_click(cx.listener(|_, _, _w, cx| pick_file(cx, |this, p, _| this.add_file(p, true))))),
            )
            .children(self.problem.clone().map(|p| div().text_xs().text_color(theme.danger).child(p)))
            .into_any_element()
    }

    fn network(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let mut body = v_flex()
            .gap_3()
            .child(Checkbox::new("net").label(tr("Conectar la máquina a internet")).checked(self.net).on_click(cx.listener(|this, on: &bool, _w, cx| {
                this.net = *on;
                cx.notify();
            })))
            .child(note(tr("Sale por esta PC con NAT. Desde afuera nadie puede entrar a la máquina, salvo por los puertos de abajo."), cx));
        if !self.net {
            return body.into_any_element();
        }
        body = body
            .child(Checkbox::new("host-access").label(tr("Dejar que la máquina use programas de esta PC")).checked(self.host_access).on_click(cx.listener(|this, on: &bool, _w, cx| {
                this.host_access = *on;
                cx.notify();
            })))
            .child(note(tr("Sin marcar, no puede conectarse a nada que corra en esta PC."), cx))
            .child(Checkbox::new("lan-access").label(tr("Dejar que la máquina llegue a los demás equipos de tu red")).checked(self.lan_access).on_click(cx.listener(|this, on: &bool, _w, cx| {
                this.lan_access = *on;
                cx.notify();
            })))
            .child(note(tr("El router, impresoras, otras computadoras. Sin marcar ninguna de las dos, solo le queda internet."), cx));
        body = body.child(div().pt_2().border_t_1().border_color(theme.border).text_sm().child(tr("Puertos abiertos solo para esta PC")));
        if !self.forwards.is_empty() {
            body = body.child(
                h_flex().gap_2().text_xs().text_color(theme.muted_foreground).child(div().w(px(110.0)).child(tr("En esta PC"))).child(div().w(px(16.0))).child(tr("En la máquina")),
            );
        }
        for (i, (host, guest)) in self.forwards.iter().enumerate() {
            body = body.child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().w(px(110.0)).child(Input::new(host).small()))
                    .child(svg().path("icons/arrow-right.svg").size(px(14.0)).text_color(theme.muted_foreground))
                    .child(div().w(px(110.0)).child(Input::new(guest).small()))
                    .child(Button::new(SharedString::from(format!("fwd-{i}"))).ghost().xsmall().icon(Icon::empty().path("icons/x.svg")).tooltip(tr("Quitar")).accessibility_label(tr("Quitar este puerto")).on_click(
                        cx.listener(move |this, _, _w, cx| {
                            this.forwards.remove(i);
                            cx.notify();
                        }),
                    )),
            );
        }
        body.child(h_flex().child(Button::new("fwd-add").label(tr("Agregar un puerto")).small().on_click(cx.listener(|this, _, window, cx| {
            let pair = (port_input(None, tr("Puerto"), window, cx), port_input(None, tr("Puerto"), window, cx));
            this.forwards.push(pair);
            cx.notify();
        }))))
        .child(note(tr("Por ejemplo, 2222 hacia 22 permite entrar por SSH con «ssh -p 2222 usuario@127.0.0.1»."), cx))
        .into_any_element()
    }

    fn agents(&self, cx: &mut Context<Self>) -> AnyElement {
        let allowed = self.agents.access != AgentAccess::No;
        v_flex()
            .gap_3()
            .child(Checkbox::new("agents").label(tr("Dejar que los agentes de IA usen esta máquina")).checked(allowed).on_click(cx.listener(|this, on: &bool, _w, cx| {
                this.agents.access = match (*on, this.vm.config.agents.access) {
                    (false, _) => AgentAccess::No,
                    (true, AgentAccess::Created) => AgentAccess::Created,
                    (true, _) => AgentAccess::Allowed,
                };
                cx.notify();
            })))
            .child(note(tr("Un agente con permiso la enciende y la apaga, ve su pantalla y usa su teclado y su mouse, y puede copiarla. No puede cambiar estos ajustes."), cx))
            .children((self.agents.access == AgentAccess::Created).then(|| note(tr("Esta máquina la creó un agente."), cx)))
            .children(self.agents.disposable.then(|| {
                Checkbox::new("disposable").label(tr("Borrarla cuando se apague")).checked(true).on_click(cx.listener(|this, _: &bool, _w, cx| {
                    this.agents.disposable = false;
                    cx.notify();
                }))
            }))
            .child(note(tr("Los agentes conectados se ven en Preferencias."), cx))
            .into_any_element()
    }

    /// A row with only a box to tick.
    fn check(&self, id: &'static str, title: &'static str, label: &'static str, on: bool, set: fn(&mut Self, bool), cx: &mut Context<Self>) -> impl IntoElement + use<> {
        row(
            tr(title),
            Checkbox::new(id).label(tr(label)).checked(on).on_click(cx.listener(move |this, on: &bool, _w, cx| {
                set(this, *on);
                cx.notify();
            })),
        )
    }

    /// A row with what there is and a button to go back to nothing.
    fn clear(&self, id: &'static str, title: &'static str, text: String, button: &'static str, set: bool, clear: fn(&mut Self), cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let button = set.then(|| {
            Button::new(id).label(tr(button)).small().on_click(cx.listener(move |this, _, _w, cx| {
                clear(this);
                cx.notify();
            }))
        });
        row(tr(title), h_flex().gap_2().items_center().child(div().flex_1().min_w_0().child(text)).children(button))
    }

    /// What the setup utility of the firmware has too.
    fn boot(&self, cx: &mut Context<Self>) -> AnyElement {
        let (b, s) = (&self.boot, &self.secure_boot);
        let name = |code: Option<&str>| code.and_then(Lang::from_code).map_or(tr("El de la aplicación"), Lang::name);
        let (form, current) = (cx.entity(), self.language.clone());
        let language = Button::new("bios-language").label(name(current.as_deref())).small().dropdown_caret(true).dropdown_menu(move |mut menu, _w, _cx| {
            for code in [None].into_iter().chain(Lang::ALL.map(|l| Some(l.code()))) {
                let form = form.clone();
                menu = menu.item(PopupMenuItem::new(name(code)).checked(code == current.as_deref()).on_click(move |_, _w, cx| {
                    form.update(cx, |f, cx| {
                        f.language = code.map(Into::into);
                        cx.notify();
                    })
                }));
            }
            menu
        });
        let ordered = !b.order.is_empty() || !b.disabled.is_empty();
        let password = if b.password.is_empty() { tr("Sin contraseña") } else { tr("Puesta") };
        let order = if ordered { tr("Elegido en la BIOS") } else { tr("El de los discos") };
        v_flex()
            .gap_3()
            .child(self.check("bios", "BIOS", "Abrirla la próxima vez que encienda", b.enter_setup, |f, on| f.boot.enter_setup = on, cx))
            .child(help(tr("También se abre con F2 al encender. Tiene estas mismas opciones y algunas más, como la fecha y el orden de arranque."), cx))
            .child(row(tr("Idioma de la BIOS"), h_flex().child(language)))
            .child(self.clear("password", "Contraseña", password.into(), "Borrar", !b.password.is_empty(), |f| (f.boot.password, f.boot.password_on_boot) = (String::new(), false), cx))
            .child(self.check("logo", "Logo", "Mostrarlo y esperar F2 o F12 al encender", b.logo_ms > 0, |f, on| f.boot.logo_ms = if on { BootConfig::default().logo_ms } else { 0 }, cx))
            .child(row(tr("Menú de arranque"), h_flex().gap_2().items_center().child(div().w(px(130.0)).child(Input::new(&self.boot_menu).small())).child(tr("segundos"))))
            .child(help(tr("Cuánto espera el menú antes de arrancar solo. Con 0 no espera, y con «siempre» espera a que elijas."), cx))
            .child(self.clear("order", "Orden", order.into(), "Restablecer", ordered, |f| (f.boot.order, f.boot.disabled) = (vec![], vec![]), cx))
            .child(self.check("secure-boot", "Arranque seguro", "Solo sistemas firmados", s.enabled, |f, on| f.secure_boot.enabled = on, cx))
            .children(s.enabled.then(|| self.check("third-party", "", "Aceptar los que Microsoft firma para terceros", s.third_party, |f, on| f.secure_boot.third_party = on, cx)))
            .child(help(tr("Windows y la mayoría de las distribuciones de Linux están firmados. Alpine no."), cx))
            .children((!s.trusted.is_empty()).then(|| {
                self.clear("trusted", "De confianza", trf!("Programas sin firma permitidos: {}", s.trusted.len()), "Olvidar", true, |f| f.secure_boot.trusted.clear(), cx)
            }))
            .into_any_element()
    }

    fn body(&self, cx: &mut Context<Self>) -> AnyElement {
        let col = v_flex().gap_3();
        match self.section {
            Section::General => col
                .child(self.hardware.name_row())
                .child(row(tr("Carpeta"), h_flex().gap_2().items_center().child(div().flex_1().min_w_0().truncate().child(self.vm.dir.display().to_string())).child(
                    Button::new("open-dir").label(tr("Abrir")).small().on_click(cx.listener(|this, _, _w, cx| cx.open_with_system(&this.vm.dir))),
                )))
                .child(help(tr("Al cambiar el nombre también cambia el de la carpeta."), cx)),
            Section::System => col
                .child(self.hardware.power_rows(cx))
                .child(self.check("sound", "Sonido", "Escuchar la máquina en esta PC", self.sound, |f, on| f.sound = on, cx))
                .child(self.check("virtualization", "Virtualización", "Permitir máquinas virtuales adentro de esta", self.virtualization, |f, on| f.virtualization = on, cx))
                .child(help(tr("Por ejemplo, KVM en Linux. En Windows, WSL 2 y Docker todavía no funcionan."), cx))
                .child(self.check("clock", "Reloj", "En hora local, como espera Windows", self.local_clock, |f, on| f.local_clock = on, cx))
                .child(help(tr("Linux espera UTC, que es lo de fábrica."), cx)),
            Section::Boot => return self.boot(cx),
            Section::Display => col
                .child(self.hardware.resolution_row())
                .child(help(tr("De 640x480 a 2560x1440."), cx))
                .child(row(
                    tr("Aceleración 3D"),
                    Checkbox::new("gpu").label(tr("Usar la placa de video de esta PC")).checked(self.gpu).on_click(cx.listener(|this, on: &bool, _w, cx| {
                        this.gpu = *on;
                        cx.notify();
                    })),
                ))
                .child(help(tr("Solo para Linux, con el driver virtio-gpu y Mesa. En Windows tiene que estar desactivada."), cx)),
            Section::Storage => return self.storage(cx),
            Section::Network => return self.network(cx),
            Section::Agents => return self.agents(cx),
            Section::Advanced => {
                let firmware = self.firmware.as_ref().map_or(tr("El que viene con SharpnessVM").into(), |p| p.display().to_string());
                col.child(row(
                    tr("Firmware"),
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(div().flex_1().min_w_0().truncate().child(firmware))
                        .when(self.firmware.is_some(), |d| {
                            d.child(Button::new("fw-reset").ghost().label(tr("Restablecer")).small().on_click(cx.listener(|this, _, _w, cx| {
                                this.firmware = None;
                                cx.notify();
                            })))
                        })
                        .child(Button::new("fw-pick").label(tr("Elegir…")).small().on_click(cx.listener(|_, _, _w, cx| pick_file(cx, |this, p, _| this.firmware = Some(p))))),
                ))
                .child(help(tr("Solo para probar otra versión del firmware UEFI."), cx))
                .child(row(
                    tr("Relojes"),
                    Checkbox::new("enlightenments").label(tr("Usar los relojes de Hyper-V")).checked(self.enlightenments).on_click(cx.listener(|this, on: &bool, _w, cx| {
                        this.enlightenments = *on;
                        cx.notify();
                    })),
                ))
                .child(help(tr("Conviene dejarlo activado. Desactivalo solo si el sistema de adentro anda mal con la hora."), cx))
                .child(self.check("serial", "Puerto serie", "Conectar COM1", self.serial, |f, on| f.serial = on, cx))
                .child(help(tr("Lo usa la consola serie de la ventana de la máquina."), cx))
            }
        }
        .into_any_element()
    }
}

impl Render for SettingsForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = self.body(cx);
        let current = SECTIONS.iter().position(|s| *s == self.section).unwrap_or(0);
        sections(&TITLES, current, body, |this: &mut Self, i| this.section = SECTIONS[i], cx)
    }
}

impl Manager {
    pub fn open_settings(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        let Some(vm) = self.selected_vm().cloned() else { return };
        let name = vm.config.name.clone();
        if self.state_of(&name).active() {
            return;
        }
        let form = cx.new(|cx| SettingsForm::new(vm, section, window, cx));
        let this = cx.entity();
        window.open_dialog(cx, move |dialog, _w, _cx| {
            let (ok_form, this, name) = (form.clone(), this.clone(), name.clone());
            dialog.title(trf!("Configuración de {}", name)).w(px(640.0)).margin_top(px(16.0)).child(form.clone()).footer(footer(tr("Guardar"), false)).on_ok(move |_, window, cx| {
                let r = ok_form.read(cx).read(cx).and_then(|(c, new)| this.update(cx, |m, cx| m.apply_settings(&name, c, &new, cx)));
                match r {
                    Ok(()) => true,
                    Err(e) => reject(e, window, cx),
                }
            })
        });
    }
}
