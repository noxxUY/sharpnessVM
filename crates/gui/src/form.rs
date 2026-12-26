//! Pieces shared by the dialogs: rows, the hardware fields, file pickers.

use i18n::{app::tr, trf};
use std::path::PathBuf;

use gpui::prelude::*;
use gpui::{Anchor, AnyElement, App, Context, Div, Entity, FontWeight, PathPromptOptions, SharedString, Styled, Window, div, px, svg};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputState};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::notification::Notification;
use gpui_component::slider::{Slider, SliderState};
use gpui_component::{ActiveTheme, Selectable, Sizable, WindowExt, h_flex, v_flex};
use library::VmConfig;

use crate::manager::human_bytes;

const RESOLUTIONS: [&str; 7] = ["800x600", "1024x768", "1280x720", "1280x1024", "1600x900", "1920x1080", "2560x1440"];
const MEMORY_STEP: u64 = 128;

/// Total and free memory of this PC in MiB.
fn host_memory_mib() -> (u64, u64) {
    #[cfg(windows)]
    {
        use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        // SAFETY: `m` is a valid MEMORYSTATUSEX with its length set.
        if unsafe { GlobalMemoryStatusEx(&mut m) }.is_ok() {
            return (m.ullTotalPhys >> 20, m.ullAvailPhys >> 20);
        }
    }
    (8192, 4096)
}

pub fn host_cpus() -> u32 {
    std::thread::available_parallelism().map_or(4, |n| n.get() as u32)
}

pub fn row(label: impl Into<SharedString>, field: impl IntoElement) -> Div {
    h_flex()
        .gap_3()
        .items_center()
        .text_sm()
        .child(div().w(px(116.0)).flex_none().child(label.into()))
        .child(div().flex_1().min_w_0().child(field))
}

/// Explanation under a field, aligned with it.
pub fn help(text: impl Into<SharedString>, cx: &App) -> Div {
    div().pl(px(128.0)).mt(px(-6.0)).text_xs().text_color(cx.theme().muted_foreground).child(text.into())
}

/// Explanation of a whole section.
pub fn note(text: impl Into<SharedString>, cx: &App) -> Div {
    div().text_xs().text_color(cx.theme().muted_foreground).child(text.into())
}

pub fn heading(text: &'static str) -> Div {
    div().font_weight(FontWeight::SEMIBOLD).child(text)
}

/// A dialog with sections: the list on the left, the current one on the right.
pub fn sections<T: Render>(
    items: &[(&'static str, &'static str)],
    current: usize,
    body: AnyElement,
    pick: fn(&mut T, usize),
    cx: &mut Context<T>,
) -> AnyElement {
    let mut nav = v_flex().w(px(150.0)).h_full().flex_none().gap(px(2.0)).pr_3().border_r_1().border_color(cx.theme().border);
    for (i, (title, icon)) in items.iter().copied().enumerate() {
        let title = tr(title);
        nav = nav.child(
            Button::new(title).ghost().small().w_full().selected(i == current).accessibility_label(title)
                .child(h_flex().w_full().gap_2().items_center().child(svg().path(icon).size(px(14.0)).flex_none().text_color(cx.theme().foreground)).child(title))
                .on_click(cx.listener(move |this, _, _w, cx| {
                    pick(this, i);
                    cx.notify();
                })),
        );
    }
    h_flex()
        .h(px(350.0))
        .items_start()
        .child(nav)
        .child(
            div().id("section").flex_1().min_w_0().h_full().overflow_y_scroll().pl_4().pr_1()
                .child(v_flex().gap_3().child(heading(tr(items[current].0))).child(body)),
        )
        .into_any_element()
}

/// Asks for a file and hands it to `then`.
pub fn pick_file<T: 'static>(cx: &mut Context<T>, then: impl FnOnce(&mut T, PathBuf, &mut Context<T>) + 'static) {
    let chosen = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: None });
    cx.spawn(async move |this, cx| {
        if let Ok(Ok(Some(paths))) = chosen.await {
            if let Some(path) = paths.into_iter().next() {
                let _ = this.update(cx, |t, cx| {
                    then(t, path, cx);
                    cx.notify();
                });
            }
        }
    })
    .detach();
}

/// Shows what is wrong, below the dialog, which stays open.
pub fn reject(msg: String, window: &mut Window, cx: &mut App) -> bool {
    window.push_notification(Notification::error(msg).title(tr("Revisá los datos")).placement(Anchor::BottomRight), cx);
    false
}

/// Name, memory, processors and resolution, in both the new machine and the settings.
pub struct Hardware {
    pub name: Entity<InputState>,
    memory: Entity<SliderState>,
    cpus: Entity<SliderState>,
    resolution: Entity<InputState>,
}

impl Hardware {
    pub fn new<T: 'static>(c: &VmConfig, window: &mut Window, cx: &mut Context<T>) -> Self {
        // Leave memory for Windows, but never cut what the VM already has.
        let max_mem = (host_memory_mib().0 * 3 / 4 / MEMORY_STEP * MEMORY_STEP).max(c.memory_mib).max(1024);
        let slider = |min: u64, max: u64, v: u64| SliderState::new().min(min as f32).max(max as f32).step(min as f32).default_value(v as f32);
        let memory = cx.new(|_| slider(MEMORY_STEP, max_mem, c.memory_mib));
        let cpus = cx.new(|_| slider(1, host_cpus().max(c.cpus).max(2) as u64, c.cpus as u64));
        for s in [&memory, &cpus] {
            cx.observe(s, |_, _, cx| cx.notify()).detach();
        }
        let resolution = c.resolution.clone().unwrap_or_else(|| "1024x768".into());
        Self {
            name: cx.new(|cx| InputState::new(window, cx).default_value(c.name.clone()).placeholder(tr("Nombre de la máquina"))),
            memory,
            cpus,
            resolution: cx.new(|cx| InputState::new(window, cx).default_value(resolution).placeholder("1024x768")),
        }
    }

    /// `base` with these fields as filled in, or what is wrong with them.
    pub fn read(&self, base: &VmConfig, cx: &App) -> Result<VmConfig, String> {
        let name = self.name.read(cx).value().trim().to_string();
        library::validate_name(&name).map_err(|e| e.to_string())?;
        // The slider snaps to its steps: a value it did not move stays as it was.
        let picked = |s: &Entity<SliderState>, old: u64| {
            let v = s.read(cx).value().end();
            if (v - old as f32).abs() < 0.5 { old } else { v.round() as u64 }
        };
        let text = self.resolution.read(cx).value().trim().to_string();
        let resolution = if text.is_empty() {
            None
        } else {
            let (w, h) = devices::edid::parse_resolution(&text)?;
            devices::edid::check_resolution(w, h, devices::bochs::VRAM_SIZE)?;
            Some(format!("{w}x{h}"))
        };
        Ok(VmConfig {
            name,
            memory_mib: picked(&self.memory, base.memory_mib),
            cpus: picked(&self.cpus, base.cpus as u64) as u32,
            resolution,
            ..base.clone()
        })
    }

    pub fn name_row(&self) -> Div {
        row(tr("Nombre"), Input::new(&self.name).small())
    }

    fn slider_row(&self, label: &'static str, state: &Entity<SliderState>, value: String) -> Div {
        row(
            label,
            h_flex()
                .gap_4()
                .items_center()
                .child(div().flex_1().child(Slider::new(state).accessibility_label(label)))
                .child(div().w(px(68.0)).text_right().child(value)),
        )
    }

    pub fn power_rows(&self, cx: &App) -> Div {
        let mem = self.memory.read(cx).value().end().round() as u64;
        let cpus = self.cpus.read(cx).value().end().round() as u64;
        let free = host_memory_mib().1;
        let memory = if mem > free {
            trf!("Ahora hay {} libres en esta PC: con esta memoria puede no arrancar.", human_bytes(free << 20))
        } else {
            trf!("Ahora hay {} libres en esta PC.", human_bytes(free << 20))
        };
        v_flex()
            .gap_3()
            .child(self.slider_row(tr("Memoria"), &self.memory, format!("{mem} MiB")))
            .child(help(memory, cx))
            .child(self.slider_row(tr("Procesadores"), &self.cpus, cpus.to_string()))
    }

    pub fn resolution_row(&self) -> Div {
        let input = self.resolution.clone();
        let presets = Button::new("presets").label(tr("Elegir")).small().dropdown_caret(true).dropdown_menu(move |mut menu, _w, _cx| {
            for r in RESOLUTIONS {
                let input = input.clone();
                menu = menu.item(PopupMenuItem::new(r).on_click(move |_, window, cx| input.update(cx, |i, cx| i.set_value(r, window, cx))));
            }
            menu
        });
        row(tr("Resolución"), h_flex().gap_2().child(div().flex_1().child(Input::new(&self.resolution).small())).child(presets))
    }
}
