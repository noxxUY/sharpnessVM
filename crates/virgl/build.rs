use gl_generator::{Api, Fallbacks, GlobalGenerator, Profile, Registry};
use std::{env, fs::File, path::Path};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let out = Path::new(&env::var("OUT_DIR").unwrap()).join("gl.rs");
    Registry::new(
        Api::Gl,
        (4, 6),
        Profile::Core,
        Fallbacks::None,
        [
            "GL_AMD_seamless_cubemap_per_texture",
            "GL_ATI_texture_mirror_once",
            "GL_EXT_texture_compression_s3tc",
            "GL_EXT_texture_mirror_clamp",
            "GL_EXT_texture_sRGB",
            "GL_EXT_texture_sRGB_decode",
            "GL_KHR_blend_equation_advanced",
            "GL_NVX_gpu_memory_info",
        ],
    )
    .write_bindings(GlobalGenerator, &mut File::create(out).unwrap())
    .unwrap();
}
