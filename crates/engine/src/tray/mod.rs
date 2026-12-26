//! The icon by the clock: shows that VMs are on while no window does, and leads back to them.

use i18n::{app::tr, trf};
use std::collections::HashMap;
use std::path::Path;

use crate::client::{self, Info};
use crate::{app, launch};

#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(not(windows), path = "linux.rs")]
mod os;

pub use os::run;

/// Seconds without a VM before the icon goes away: a VM being restarted should not make it blink.
const LINGER: u32 = 3;

/// Follows the VMs that are on.
#[derive(Default)]
struct Watch {
    vms: HashMap<String, Info>,
    empty_for: u32,
    /// The app was open at the last look.
    app_open: bool,
    /// The note about VMs going on in the background was shown.
    told: bool,
}

struct Seen {
    tip: String,
    /// Title and text of a note to show once.
    note: Option<(&'static str, String)>,
}

impl Watch {
    /// By name, so the menu keeps its order.
    fn sorted(&self) -> Vec<Info> {
        let mut v: Vec<Info> = self.vms.values().cloned().collect();
        v.sort_by_key(|i| i.name.to_lowercase());
        v
    }

    /// To call every second. `None` when the icon has to go.
    fn look(&mut self) -> Option<Seen> {
        client::running(&mut self.vms);
        self.empty_for = if self.vms.is_empty() { self.empty_for + 1 } else { 0 };
        if self.empty_for > LINGER {
            return None;
        }
        let vms = self.sorted();
        let open = vms.iter().filter_map(|v| v.dir.parent()).any(app::is_open);
        let note = (self.app_open && !open && !vms.is_empty() && !self.told).then(|| {
            self.told = true;
            let text = match &vms[..] {
                [one] => trf!("«{}» quedó encendida. Tocá este ícono para verla o detenerla.", one.name),
                many => trf!("Quedaron {} máquinas encendidas. Tocá este ícono para verlas o detenerlas.", many.len()),
            };
            (tr("SharpnessVM sigue funcionando"), text)
        });
        self.app_open = open;
        Some(Seen { tip: tip_for(&vms), note })
    }
}

fn tip_for(vms: &[Info]) -> String {
    match vms {
        [] => "SharpnessVM".into(),
        [one] => trf!("SharpnessVM: {} encendida", one.name),
        many => trf!("SharpnessVM: {} máquinas encendidas", many.len()),
    }
}

/// Opens the app on the library of `vm`, or asks the one that is open.
fn open_app(vm: Option<&Info>, show: bool) {
    let library = vm.and_then(|v| v.dir.parent()).map_or_else(library::default_root, Path::to_path_buf);
    let request = match vm {
        Some(v) if show => app::Request::Show(v.name.clone()),
        _ => app::Request::Open,
    };
    if app::tell(&library, &request) {
        return;
    }
    let library = library.to_string_lossy();
    let mut args = vec!["--home", &library];
    if let app::Request::Show(n) = &request {
        args.extend(["--show", n]);
    }
    if let Err(e) = launch::sibling(launch::APP).and_then(|exe| launch::detached(&exe, &args)) {
        log::error!("the app did not open: {e}");
    }
}

/// What to ask before stopping `vms`.
fn warning(vms: &[Info]) -> Option<String> {
    let text = match vms {
        [] => return None,
        [one] => trf!("¿Detener «{}»?", one.name),
        many => trf!("¿Detener las {} máquinas encendidas?", many.len()),
    };
    Some(format!("{text}\n\n{}", tr("Es como cortar la luz: se pierde lo que no se guardó. Si podés, apagá desde adentro.")))
}

fn stop(vms: &[Info]) {
    for vm in vms {
        if let Err(e) = client::stop(&vm.dir) {
            log::error!("{} did not stop: {e:#}", vm.name);
        }
    }
}
