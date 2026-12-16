mod fbdemo;
mod keys;
mod runner;
mod terminal;

use gpui::{AppContext as _, Bounds, WindowBounds, WindowOptions, px, size};
use gpui_component::Root;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let args: Vec<String> = std::env::args().collect();
    let fb_demo = args.iter().any(|a| a == "--fb-demo");
    let fb_seconds = args.iter().position(|a| a == "--fb-seconds").and_then(|i| args.get(i + 1)).and_then(|s| s.parse::<u64>().ok());
    gpui_platform::application().run(move |cx| {
        gpui_component::init(cx);
        gpui_component::Theme::change(gpui_component::ThemeMode::Dark, None, cx);
        let bounds = Bounds::centered(None, size(px(1100.0), px(760.0)), cx);
        cx.open_window(
            WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() },
            move |window, cx| {
                let view = cx.new(|cx| fbdemo::FbDemo::new(fb_seconds, cx));
                cx.new(|cx| Root::new(view, window, cx))
            },
        )
        .detach();
        cx.activate(true);
    });
    let _ = fb_demo;
}
