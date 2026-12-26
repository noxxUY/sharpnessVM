//! Embeds the application icon, which the tray shows, and says which libraries of Windows wait until somebody uses them.
fn main() {
    if std::env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return;
    }
    // An engine of the lab may not talk to the window system, not even to load these, which only 3D, sound and the tray use.
    let bins = ["cargo:rustc-link-arg-bins", "cargo:rustc-link-arg-tests"];
    for arg in bins {
        println!("{arg}=delayimp.lib");
        println!("{arg}=/IGNORE:4199"); // some of them are not used by every program
        for dll in ["user32", "gdi32", "opengl32", "ole32", "shell32"] {
            println!("{arg}=/DELAYLOAD:{dll}.dll");
        }
    }
    println!("cargo:rerun-if-changed=../gui/app.rc");
    println!("cargo:rerun-if-changed=../gui/assets/brand/sharpnessvm.ico");
    std::env::set_current_dir("../gui").expect("crates/gui");
    embed_resource::compile("app.rc", embed_resource::NONE).manifest_optional().expect("app.rc");
}
