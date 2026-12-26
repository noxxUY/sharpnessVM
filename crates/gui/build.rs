//! Embeds the application icon. GPUI uses icon resource 1 for the window and the taskbar.
fn main() {
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=assets/brand/sharpnessvm.ico");
    embed_resource::compile("app.rc", embed_resource::NONE).manifest_optional().expect("app.rc");
}
