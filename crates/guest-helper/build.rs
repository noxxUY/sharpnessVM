//! Links the C runtime into the program, so that it runs in a Windows with nothing installed. It is done here and not with
//! `crt-static` because that flag would apply to the whole workspace.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    for lib in ["msvcrt", "msvcrtd", "vcruntime", "vcruntimed", "ucrt", "ucrtd", "libcmtd", "libvcruntimed", "libucrtd"] {
        println!("cargo:rustc-link-arg-bins=/NODEFAULTLIB:{lib}.lib");
    }
    for lib in ["libcmt", "libvcruntime", "libucrt"] {
        println!("cargo:rustc-link-arg-bins=/DEFAULTLIB:{lib}.lib");
    }
}
