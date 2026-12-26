//! Translates the shaders of macOS (AIR: LLVM bitcode with functions of Metal) to SPIR-V for Vulkan.
//!
//! [`metallib`] finds the function in its container, [`bitcode`] and [`module`] read it, [`interface`] says what goes in
//! and out of it, and [`translate`] writes the SPIR-V.

mod bitcode;
mod emit;
mod flow;
pub mod interface;
mod metallib;
mod module;
mod spirv;
pub mod translate;

pub use interface::Stage;
pub use metallib::Shader;
pub use translate::{Binding, Options, Resource, Translated, translate};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// An error with a formatted text.
macro_rules! error {
    ($($t:tt)*) => { $crate::Error(format!($($t)*)) };
}
pub(crate) use error;
