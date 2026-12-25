mod brand;
mod capture;
#[cfg(windows)]
mod cursor;
mod fbdemo;
mod form;
mod keys;
mod manager;
mod new_vm;
mod prefs;
mod prefs_dialog;
mod runner;
mod scancodes;
mod screen;
mod settings;
#[cfg(windows)]
mod hook;
mod hostkeys;
mod terminal;
mod ui;
mod vm_window;

use gpui::{AppContext as _, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px, size};
use gpui_component::Root;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    // A panic must not leave the keyboard hook installed (the hook thread would outlive the UI).
    #[cfg(windows)]
    {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            hook::emergency_unhook();
            previous(info);
        }));
    }
    let args: Vec<String> = std::env::args().collect();
    let fb_demo = args.iter().any(|a| a == "--fb-demo");
    let selftest = args.iter().position(|a| a == "--selftest").and_then(|i| args.get(i + 1)).cloned();
    let selftest_screen = args.iter().position(|a| a == "--selftest-screen").and_then(|i| args.get(i + 1)).cloned();
    let selftest_menu = args.iter().position(|a| a == "--selftest-menu").and_then(|i| args.get(i + 1)).cloned();
    let selftest_snapshot = args.iter().position(|a| a == "--selftest-snapshot").and_then(|i| args.get(i + 1)).cloned();
    let open_dialog = args.iter().any(|a| a == "--open-dialog");
    let autostart = args.iter().position(|a| a == "--autostart").and_then(|i| args.get(i + 1)).cloned();
    let fb_seconds = args.iter().position(|a| a == "--fb-seconds").and_then(|i| args.get(i + 1)).and_then(|s| s.parse::<u64>().ok());
    gpui_platform::application().with_assets(brand::Assets).run(move |cx| {
        gpui_component::init(cx);
        prefs::load(cx);
        brand::init(cx);
        let bounds = Bounds::centered(None, size(px(860.0), px(560.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions { title: Some("SharpnessVM".into()), ..Default::default() }),
                window_min_size: Some(size(px(700.0), px(520.0))),
                ..Default::default()
            },
            move |window, cx| {
                window.observe_window_appearance(|_, cx| brand::system_changed(cx)).detach();
                brand::paint_title_bar(window, cx);
                let view: gpui::AnyView = if fb_demo {
                    cx.new(|cx| fbdemo::FbDemo::new(fb_seconds, cx)).into()
                } else {
                    let m = cx.new(|cx| manager::Manager::new(selftest.clone(), selftest_screen.clone(), selftest_menu.clone(), selftest_snapshot.clone(), cx));
                    if open_dialog {
                        let m = m.clone();
                        window.defer(cx, move |window, cx| m.update(cx, |m, cx| m.open_new_dialog(window, cx)));
                    }
                    if let Some(name) = &autostart {
                        m.update(cx, |m, cx| m.autostart(name, cx));
                    }
                    ui::confirm_quit(&m, window, cx);
                    let list = m.read(cx).list_focus.clone();
                    window.focus(&list, cx);
                    m.into()
                };
                cx.new(|cx| Root::new(view, window, cx))
            },
        )
        .detach();
        cx.activate(true);
    });
}
