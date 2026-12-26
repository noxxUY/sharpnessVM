//! Embeds the application icon, which the tray shows.
fn main() {
    if std::env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return;
    }
    println!("cargo:rerun-if-changed=../gui/app.rc");
    println!("cargo:rerun-if-changed=../gui/assets/brand/sharpnessvm.ico");
    std::env::set_current_dir("../gui").expect("crates/gui");
    embed_resource::compile("app.rc", embed_resource::NONE).manifest_optional().expect("app.rc");
}
