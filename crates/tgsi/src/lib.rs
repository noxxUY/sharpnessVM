//! TGSI text (Gallium's shader IR, as sent by the guest's virgl driver) to desktop GLSL.
//!
//! The text is untrusted: every index is range-checked, nothing recurses, and bad input is an `Err`.
#![forbid(unsafe_code)]

mod types;

pub use types::*;

/// A parsed shader.
#[derive(Debug, Clone)]
pub struct Shader {
    stage: Stage,
    info: ShaderInfo,
    local_mem: u32,
}

pub fn parse(_text: &str) -> Result<Shader, Error> {
    Err(Error::Translate("not implemented yet".into()))
}

/// `vrend_convert_shader`.
pub fn translate(_shader: &Shader, _cfg: &ShaderCfg, _key: &ShaderKey) -> Result<Glsl, Error> {
    Err(Error::Translate("not implemented yet".into()))
}

/// `vrend_shader_create_passthrough_tcs`: the control shader GL needs when the guest binds only a TES.
/// `tess_factors` holds the four outer levels, then the two inner ones.
pub fn passthrough_tcs(
    _vertex: &Shader,
    _cfg: &ShaderCfg,
    _key: &ShaderKey,
    _tess_factors: [f32; 6],
    _vertices_per_patch: u8,
) -> Result<Glsl, Error> {
    Err(Error::Translate("not implemented yet".into()))
}

impl Shader {
    pub fn stage(&self) -> Stage {
        self.stage
    }

    /// Info for the default configuration and an empty key, so neighbours' keys can be built before the first
    /// real translation. After `translate`, prefer `Glsl::shader_info`.
    pub fn info(&self) -> &ShaderInfo {
        &self.info
    }

    /// Attaches the transform feedback layout that came with the shader object.
    pub fn with_stream_output(mut self, so: StreamOutputInfo) -> Result<Self, Error> {
        self.info.so_info = so;
        Ok(self)
    }

    /// Bytes of `shared` memory of a compute shader (`req_local_mem`).
    pub fn with_local_mem(mut self, bytes: u32) -> Result<Self, Error> {
        self.local_mem = bytes;
        Ok(self)
    }

    /// `vrend_shader_query_separable_program`.
    pub fn separable_program(&self, _cfg: &ShaderCfg) -> bool {
        false
    }
}
