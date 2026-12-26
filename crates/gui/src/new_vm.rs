//! The "Nueva máquina" dialog.

use i18n::{app::tr, trf};
use std::path::PathBuf;

use gpui::prelude::*;
use gpui::{App, Context, Entity, Styled, Window, div, px};
use gpui_component::button::Button;
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{Input, InputState};
use gpui_component::link::Link;
use gpui_component::tab::{Tab, TabBar};
use gpui_component::{ActiveTheme, Sizable, WindowExt, h_flex, v_flex};
use library::{NewVm, Source, VmConfig};

use crate::form::{Hardware, help, host_cpus, pick_file, reject, row};
use crate::manager::{Manager, footer};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Os {
    Alpine,
    Windows,
    Macos,
    Other,
}

const SYSTEMS: [(Os, &str); 4] = [(Os::Alpine, "Alpine Linux"), (Os::Windows, "Windows 11"), (Os::Macos, "macOS"), (Os::Other, "Otro")];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Start {
    Iso,
    Image,
    Empty,
}

const STARTS: [(Start, &str); 3] = [(Start::Iso, "Instalador (ISO)"), (Start::Image, "Disco existente"), (Start::Empty, "Vacía")];

struct NewVmForm {
    os: Os,
    start: Start,
    base: VmConfig,
    hardware: Hardware,
    /// ISO or disk image.
    file: Option<PathBuf>,
    /// Disk with OpenCore, for macOS.
    opencore: Option<PathBuf>,
    unattended: bool,
    disk_gb: Entity<InputState>,
    /// Names already used.
    taken: Vec<String>,
}

impl NewVmForm {
    fn new(taken: Vec<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (base, disk) = defaults(Os::Alpine, &taken);
        Self {
            os: Os::Alpine,
            start: Start::Iso,
            hardware: Hardware::new(&base, window, cx),
            base,
            file: None,
            opencore: None,
            unattended: true,
            disk_gb: cx.new(|cx| InputState::new(window, cx).default_value(disk)),
            taken,
        }
    }

    fn set_os(&mut self, os: Os, window: &mut Window, cx: &mut Context<Self>) {
        if os == self.os {
            return;
        }
        let typed = self.hardware.name.read(cx).value().to_string();
        let keep = typed != self.base.name;
        let (mut base, disk) = defaults(os, &self.taken);
        if keep {
            base.name = typed;
        }
        self.hardware = Hardware::new(&base, window, cx);
        if keep {
            base.name.clear(); // still the user's own name on the next change
        }
        self.disk_gb.update(cx, |i, cx| i.set_value(disk, window, cx));
        (self.os, self.base, self.file) = (os, base, None);
        cx.notify();
    }

    fn needs_disk(&self) -> bool {
        self.os != Os::Other || self.start == Start::Iso
    }

    fn read(&self, cx: &App) -> Result<NewVm, String> {
        let c = self.hardware.read(&self.base, cx)?;
        if self.taken.iter().any(|n| n.eq_ignore_ascii_case(&c.name)) {
            return Err(trf!("Ya hay una máquina llamada «{}»", c.name));
        }
        let file = |what: &str| self.file.clone().ok_or_else(|| trf!("Elegí {}", what));
        let source = match (self.os, self.start) {
            (Os::Alpine, _) => Source::Alpine,
            (Os::Windows, _) => Source::Windows { iso: file(tr("la ISO de Windows 11"))?, unattended: self.unattended },
            (Os::Macos, _) => Source::Macos {
                opencore: self.opencore.clone().ok_or_else(|| trf!("Elegí {}", tr("el disco con OpenCore")))?,
                recovery: file(tr("la imagen de recuperación de macOS"))?,
            },
            (_, Start::Iso) => Source::Iso(file(tr("la ISO del instalador"))?),
            (_, Start::Image) => Source::Image(file(tr("la imagen de disco"))?),
            (_, Start::Empty) => Source::Empty,
        };
        match &source {
            Source::Windows { iso, .. } | Source::Iso(iso) => library::windows::check_iso(iso).map_err(|e| format!("{e:#}"))?,
            Source::Macos { opencore, recovery } => {
                for p in [opencore, recovery] {
                    library::check_disk_image(p).map_err(|e| format!("{e:#}"))?;
                }
            }
            Source::Image(p) => library::check_disk_image(p).map_err(|e| format!("{e:#}"))?,
            _ => {}
        }
        let disk_size_mib = if self.needs_disk() { parse_gb(&self.disk_gb.read(cx).value())? } else { 0 };
        if self.os == Os::Windows && (c.memory_mib < 4096 || c.cpus < 2) {
            return Err(tr("Windows 11 necesita al menos 4096 MiB de memoria y 2 procesadores").into());
        }
        if self.os == Os::Windows && disk_size_mib < 52 << 10 {
            return Err(tr("Windows 11 necesita un disco de al menos 52 GB").into());
        }
        if self.os == Os::Macos && (c.memory_mib < 4096 || c.cpus < 4) {
            return Err(tr("macOS necesita al menos 4096 MiB de memoria y 4 procesadores").into());
        }
        if self.os == Os::Macos && disk_size_mib < library::MACOS_DISK_MIB {
            return Err(tr("macOS necesita un disco de al menos 48 GB").into());
        }
        let resolution = c.resolution.is_some().then(|| c.resolution()).transpose().map_err(|e| e.to_string())?;
        Ok(NewVm { name: c.name, memory_mib: c.memory_mib, cpus: c.cpus, source, disk_size_mib, resolution, gpu: c.gpu })
    }

    fn file_row(&self, label: &'static str, cx: &mut Context<Self>) -> impl IntoElement {
        self.picker("pick-file", label, |f| &mut f.file, &self.file, cx)
    }

    fn picker(&self, id: &'static str, label: &'static str, field: fn(&mut Self) -> &mut Option<PathBuf>, now: &Option<PathBuf>, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (text, color) = match now {
            Some(p) => (p.file_name().unwrap_or_default().to_string_lossy().into_owned(), theme.foreground),
            None => (tr("Ningún archivo elegido").to_string(), theme.muted_foreground),
        };
        row(
            label,
            h_flex()
                .gap_2()
                .items_center()
                .child(div().flex_1().min_w_0().truncate().text_color(color).child(text))
                .child(Button::new(id).label(tr("Elegir archivo…")).small().on_click(cx.listener(move |_, _, _w, cx| pick_file(cx, move |this, path, _| *field(this) = Some(path))))),
        )
    }
}

/// Starting values for each system, and the size of its disk in GB.
fn defaults(os: Os, taken: &[String]) -> (VmConfig, &'static str) {
    let (name, memory_mib, cpus, resolution, gpu, disk) = match os {
        Os::Alpine => ("Alpine", 1024, 2, None, true, "1"),
        Os::Windows => ("Windows 11", 4096, 4, Some("1280x720".to_string()), false, "64"),
        Os::Macos => ("macOS", 4096, 4, None, false, "64"),
        Os::Other => (tr("Máquina"), 2048, 2, None, false, "20"),
    };
    let name = free_name(name, taken);
    (VmConfig { memory_mib, cpus: host_cpus().min(cpus), resolution, gpu, ..VmConfig::new(name) }, disk)
}

/// `name`, or the first of `name 2`, `name 3`... that is not taken.
pub fn free_name(name: &str, taken: &[String]) -> String {
    (1..)
        .map(|i| if i == 1 { name.to_string() } else { format!("{name} {i}") })
        .find(|n| !taken.iter().any(|t| t.eq_ignore_ascii_case(n)))
        .unwrap_or_default()
}

/// A size typed in GB, in MiB.
pub fn parse_gb(text: &str) -> Result<u64, String> {
    match text.trim().replace(',', ".").parse::<f64>() {
        Ok(gb) if (0.1..=8192.0).contains(&gb) => Ok((gb * 1024.0).round() as u64),
        _ => Err(tr("El tamaño del disco tiene que ser un número de GB entre 0,1 y 8192").into()),
    }
}

impl Render for NewVmForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut form = v_flex().gap_3().child(row(
            tr("Sistema"),
            TabBar::new("os")
                .segmented()
                .small()
                .children(SYSTEMS.map(|(_, label)| Tab::new().label(tr(label))))
                .selected_index(SYSTEMS.iter().position(|(o, _)| *o == self.os).unwrap_or(0))
                .on_click(cx.listener(|this, i: &usize, window, cx| this.set_os(SYSTEMS[*i].0, window, cx))),
        ));
        form = match self.os {
            Os::Alpine => form.child(help(tr("Listo para arrancar. La primera vez se descarga y puede tardar un rato."), cx)),
            Os::Windows => form
                .child(self.file_row(tr("ISO de Windows"), cx))
                .child(
                    h_flex().pl(px(128.0)).mt(px(-6.0)).text_xs().child(
                        Link::new("get-windows").href("https://www.microsoft.com/es-es/software-download/windows11").child(tr("Descargarla del sitio de Microsoft")),
                    ),
                )
                .child(row(
                    tr("Instalación"),
                    Checkbox::new("unattended").label(tr("Automática, sin preguntas")).checked(self.unattended).on_click(cx.listener(|this, on: &bool, _w, cx| {
                        this.unattended = *on;
                        cx.notify();
                    })),
                ))
                .child(help(
                    if self.unattended {
                        tr("Para una ISO en español. Acepta la licencia de Windows por vos y crea el usuario «Usuario», administrador y sin contraseña. Windows queda sin activar.")
                    } else {
                        tr("El instalador te pregunta todo. Solo se saltean los requisitos de TPM y arranque seguro, que esta máquina no tiene.")
                    },
                    cx,
                )),
            Os::Macos => form
                .child(self.picker("pick-opencore", tr("Disco de OpenCore"), |f| &mut f.opencore, &self.opencore, cx))
                .child(self.file_row(tr("Recuperación"), cx))
                .child(help(tr("Experimental y sin aceleración 3D. Las dos imágenes las ponés vos: docs/macos.md explica cómo hacerlas. La licencia de Apple solo permite macOS en computadoras Apple."), cx)),
            Os::Other => {
                let form = form.child(row(
                    tr("Empezar con"),
                    TabBar::new("start")
                        .segmented()
                        .small()
                        .children(STARTS.map(|(_, label)| Tab::new().label(tr(label))))
                        .selected_index(STARTS.iter().position(|(s, _)| *s == self.start).unwrap_or(0))
                        .on_click(cx.listener(|this, i: &usize, _w, cx| {
                            (this.start, this.file) = (STARTS[*i].0, None);
                            cx.notify();
                        })),
                ));
                match self.start {
                    Start::Iso => form.child(self.file_row(tr("Archivo ISO"), cx)),
                    Start::Image => form.child(self.file_row(tr("Imagen"), cx)).child(help(tr("Imagen cruda (.img o .raw). Se usa donde está, sin copiarla."), cx)),
                    Start::Empty => form.child(help(tr("Sin discos. Se agregan después en Configuración."), cx)),
                }
            }
        };
        form = form.child(self.hardware.name_row()).child(self.hardware.power_rows(cx));
        if self.needs_disk() {
            form = form
                .child(row(tr("Disco nuevo"), h_flex().gap_2().items_center().child(div().w(px(80.0)).child(Input::new(&self.disk_gb).small())).child("GB")))
                .child(help(tr("Ocupa en esta PC solo lo que la máquina vaya escribiendo."), cx));
        }
        if self.os == Os::Macos {
            return form; // its driver picks the resolution
        }
        form = form.child(self.hardware.resolution_row());
        if self.os == Os::Windows {
            return form;
        }
        form.child(row(
            tr("Aceleración 3D"),
            Checkbox::new("gpu").label(tr("Usar la placa de video de esta PC")).checked(self.base.gpu).on_click(cx.listener(|this, on: &bool, _w, cx| {
                this.base.gpu = *on;
                cx.notify();
            })),
        ))
    }
}

impl Manager {
    pub fn open_new_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let taken = self.names();
        let form = cx.new(|cx| NewVmForm::new(taken, window, cx));
        let this = cx.entity();
        window.open_dialog(cx, move |dialog, _w, _cx| {
            let (ok_form, this) = (form.clone(), this.clone());
            dialog.title(tr("Nueva máquina virtual")).w(px(520.0)).margin_top(px(16.0)).child(form.clone()).footer(footer(tr("Crear"), false)).on_ok(move |_, window, cx| {
                match ok_form.read(cx).read(cx) {
                    Ok(o) => {
                        this.update(cx, |m, cx| m.create_vm(o, cx));
                        true
                    }
                    Err(e) => reject(e, window, cx),
                }
            })
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_sizes() {
        let taken = ["alpine".to_string(), "Alpine 2".to_string()];
        assert_eq!(free_name("Alpine", &taken), "Alpine 3");
        assert_eq!(free_name("Otra", &taken), "Otra");
        assert_eq!(parse_gb(" 1,5 "), Ok(1536));
        assert!(["", "0", "x", "-3", "99999"].iter().all(|t| parse_gb(t).is_err()));
    }
}
