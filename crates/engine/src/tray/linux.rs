//! The icon as the panels of Linux show it (StatusNotifierItem). GNOME needs an extension for that; Ubuntu brings it.

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};
use i18n::app::tr;
use ksni::blocking::TrayMethods;
use ksni::menu::{MenuItem, StandardItem, Submenu};

use super::{Watch, open_app, stop, warning};
use crate::client::Info;
use crate::launch;
use crate::pipe::Listener;

struct Icon {
    vms: Vec<Info>,
    tip: String,
}

fn item(label: &str, action: impl Fn(&Icon) + Send + 'static) -> MenuItem<Icon> {
    // "_" would underline the next letter.
    let label = label.replace('_', "__");
    StandardItem { label, activate: Box::new(move |icon: &mut Icon, _| action(icon)), ..Default::default() }.into()
}

/// The way to stop `vms`: there is no window to ask in, so the question is a menu inside the menu.
fn stopping(label: &str, vms: Vec<Info>) -> MenuItem<Icon> {
    let note = |text: &str| StandardItem { label: text.into(), enabled: false, ..Default::default() }.into();
    let mut submenu: Vec<_> = warning(&vms).unwrap_or_default().lines().filter(|l| !l.is_empty()).map(note).collect();
    submenu.push(MenuItem::Separator);
    submenu.push(item(tr("Detener"), move |_| {
        // It waits for the VMs, and the panel for us.
        let vms = vms.clone();
        std::thread::spawn(move || stop(&vms));
    }));
    Submenu { label: label.into(), submenu, ..Default::default() }.into()
}

impl ksni::Tray for Icon {
    fn id(&self) -> String {
        "sharpnessvm".into()
    }

    fn title(&self) -> String {
        self.tip.clone()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        [16, 32, 64].into_iter().filter_map(|size| picture(include_bytes!("../../../gui/assets/brand/sharpnessvm.ico"), size)).collect()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip { title: self.tip.clone(), ..Default::default() }
    }

    fn activate(&mut self, _x: i32, _y: i32, _token: Option<String>) {
        open_app(self.vms.first(), self.vms.len() == 1);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut menu: Vec<MenuItem<Self>> = Vec::new();
        for vm in &self.vms {
            let shown = vm.clone();
            let submenu = vec![item(tr("Mostrar"), move |_| open_app(Some(&shown), true)), stopping(tr("Detener…"), vec![vm.clone()])];
            menu.push(Submenu { label: vm.name.replace('_', "__"), submenu, ..Default::default() }.into());
        }
        if !self.vms.is_empty() {
            menu.push(MenuItem::Separator);
        }
        menu.push(item(tr("Abrir SharpnessVM"), |icon| open_app(icon.vms.first(), false)));
        if self.vms.len() > 1 {
            menu.push(stopping(tr("Detener todas…"), self.vms.clone()));
        }
        menu
    }
}

/// The picture of `size` pixels in an `.ico` file whose pictures are 32-bit bitmaps, as ARGB from the top.
fn picture(ico: &[u8], size: u8) -> Option<ksni::Icon> {
    let entry = ico.get(6..)?.chunks_exact(16).take(usize::from(u16::from_le_bytes([ico[4], ico[5]]))).find(|e| e[0] == size)?;
    let start = u32::from_le_bytes(entry[12..16].try_into().unwrap()) as usize;
    let n = usize::from(size);
    // Behind the header, from the bottom row up, as BGRA.
    let pixels = ico.get(start + 40..)?.get(..n * n * 4)?;
    let data = pixels.chunks_exact(n * 4).rev().flat_map(|row| row.chunks_exact(4)).flat_map(|p| [p[3], p[2], p[1], p[0]]).collect();
    Some(ksni::Icon { width: size.into(), height: size.into(), data })
}

/// Shows the icon until no VM is on. Returns at once if another process shows it.
pub fn run() -> Result<()> {
    let Ok(_only_one) = Listener::new("sharpnessvm-tray") else { return Ok(()) };
    let mut watch = Watch::default();
    let Some(mut seen) = watch.look() else { return Ok(()) };
    let icon = Icon { vms: watch.sorted(), tip: seen.tip.clone() };
    let icon = icon.spawn().context("this desktop shows no tray icons")?;
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let Some(now) = watch.look() else { break };
        if now.tip != seen.tip {
            let (vms, tip) = (watch.sorted(), now.tip.clone());
            icon.update(|i| (i.vms, i.tip) = (vms, tip));
        }
        if let Some((title, text)) = &now.note {
            let _ = launch::detached(Path::new("notify-send"), &["--app-name=SharpnessVM", "--", title, text]);
        }
        seen = now;
    }
    icon.shutdown().wait();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_icon_has_its_pictures() {
        let icon = Icon { vms: vec![], tip: String::new() };
        let sizes: Vec<_> = ksni::Tray::icon_pixmap(&icon).iter().map(|i| (i.width, i.data.len())).collect();
        assert_eq!(sizes, [(16, 16 * 16 * 4), (32, 32 * 32 * 4), (64, 64 * 64 * 4)]);
    }
}
