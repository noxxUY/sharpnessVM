//! The app: the list of machines and a window for each one that is on.
#![windows_subsystem = "windows"]

mod brand;
mod capture;
#[cfg(windows)]
mod cursor;
mod cursor_image;
mod fbdemo;
mod form;
#[cfg(not(windows))]
mod host_linux;
mod keys;
mod manager;
mod new_vm;
mod prefs;
mod prefs_dialog;
mod scancodes;
mod screen;
mod settings;
#[cfg(windows)]
mod hook;
mod hostkeys;
mod terminal;
mod ui;
mod vm_window;

use engine::app::{self, Request};
use gpui::{App, AppContext as _, Bounds, Entity, TitlebarOptions, WindowBounds, WindowOptions, px, size};
use gpui_component::Root;

/// Brings the main window to the front, opening it if it was closed.
fn show_main(manager: Entity<manager::Manager>, cx: &mut App) {
    cx.defer(move |cx| match manager.read(cx).window {
        Some(w) => {
            let _ = w.update(cx, |_, window, _| window.activate_window());
        }
        None => open_main(manager, false, cx),
    });
}

fn main_window(cx: &App) -> WindowOptions {
    let bounds = Bounds::centered(None, size(px(860.0), px(560.0)), cx);
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions { title: Some("SharpnessVM".into()), ..Default::default() }),
        window_min_size: Some(size(px(700.0), px(520.0))),
        app_id: Some(brand::APP_ID.into()),
        ..Default::default()
    }
}

fn open_main(manager: Entity<manager::Manager>, new_dialog: bool, cx: &mut App) {
    cx.open_window(main_window(cx), move |window, cx| {
        window.observe_window_appearance(|_, cx| brand::system_changed(cx)).detach();
        brand::paint_title_bar(window, cx);
        if new_dialog {
            let m = manager.clone();
            window.defer(cx, move |window, cx| m.update(cx, |m, cx| m.open_new_dialog(window, cx)));
        }
        ui::confirm_quit(&manager, window, cx);
        let handle = window.window_handle();
        let list = manager.update(cx, |m, _| {
            m.window = Some(handle);
            m.hidden = false;
            m.list_focus.clone()
        });
        window.focus(&list, cx);
        let watched = manager.downgrade();
        window
            .observe_window_visibility(move |visibility, _, cx| {
                let _ = watched.update(cx, |m, _| m.hidden = !visibility.is_visible());
            })
            .detach();
        let view = manager.clone();
        cx.new(|cx| {
            cx.on_release(move |_: &mut Root, cx| {
                manager.update(cx, |m, _| {
                    m.window = m.window.filter(|w| *w != handle);
                    m.hidden = m.window.is_none();
                });
            })
            .detach();
            Root::new(view, window, cx)
        })
    })
    .detach();
}

/// Messages go to the console this was started from, if there is one: a windowed program gets none by itself.
#[cfg(windows)]
fn use_parent_console() {
    use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE};
    unsafe {
        if GetStdHandle(STD_OUTPUT_HANDLE).map_or(true, |h| h.0.is_null()) {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

fn main() {
    #[cfg(windows)]
    use_parent_console();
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
    // The tray icon says which library its machines are in.
    if let Some(home) = args.iter().position(|a| a == "--home").and_then(|i| args.get(i + 1)).map(std::path::Path::new)
        && home != library::default_root()
    {
        // SAFETY: no other thread has started yet.
        unsafe { std::env::set_var("SHARPNESSVM_HOME", home) };
    }
    i18n::set(library::language::current());
    let fb_demo = args.iter().any(|a| a == "--fb-demo");
    let selftest = args.iter().position(|a| a == "--selftest").and_then(|i| args.get(i + 1)).cloned();
    let selftest_screen = args.iter().position(|a| a == "--selftest-screen").and_then(|i| args.get(i + 1)).cloned();
    let selftest_menu = args.iter().position(|a| a == "--selftest-menu").and_then(|i| args.get(i + 1)).cloned();
    let selftest_snapshot = args.iter().position(|a| a == "--selftest-snapshot").and_then(|i| args.get(i + 1)).cloned();
    let open_dialog = args.iter().any(|a| a == "--open-dialog");
    let autostart = args.iter().position(|a| a == "--autostart").and_then(|i| args.get(i + 1)).cloned();
    let show = args.iter().position(|a| a == "--show").and_then(|i| args.get(i + 1)).cloned();
    let fb_seconds = args.iter().position(|a| a == "--fb-seconds").and_then(|i| args.get(i + 1)).and_then(|s| s.parse::<u64>().ok());
    let testing = selftest.is_some() || selftest_screen.is_some() || selftest_menu.is_some() || selftest_snapshot.is_some();
    // One program per library: a later one passes its request on.
    let request = autostart.map(Request::Start).or(show.map(Request::Show)).unwrap_or(Request::Open);
    let home = library::default_root();
    let _ = std::fs::create_dir_all(&home);
    let mut requests = None;
    if !fb_demo && !testing {
        if app::tell(&home, &request) {
            return;
        }
        match app::serve(&home) {
            Ok(rx) => {
                requests = Some(rx);
                library::Library::new(&home).remove_leftovers();
            }
            Err(e) => log::warn!("other programs cannot reach this one: {e}"),
        }
    }
    gpui_platform::application().with_assets(brand::Assets).run(move |cx| {
        gpui_component::init(cx);
        prefs::load(cx);
        brand::init(cx);
        // Tab is for the guest, not for walking the buttons of its window.
        cx.bind_keys(["tab", "shift-tab"].map(|k| gpui::KeyBinding::new(k, gpui::NoAction, Some("GuestScreen"))));
        if fb_demo {
            cx.open_window(main_window(cx), move |window, cx| {
                let view = cx.new(|cx| fbdemo::FbDemo::new(fb_seconds, cx));
                cx.new(|cx| Root::new(view, window, cx))
            })
            .detach();
        } else {
            let m = cx.new(|cx| manager::Manager::new(selftest, selftest_screen, selftest_menu, selftest_snapshot, requests, cx));
            // From the tray icon: only the window of that machine.
            let only_vm = matches!(&request, Request::Show(name) if m.read(cx).state_of(name).active());
            if !only_vm {
                open_main(m.clone(), open_dialog, cx);
            }
            if request != Request::Open {
                m.update(cx, |m, cx| m.serve(request, cx));
            }
        }
        cx.activate(true);
    });
}
