//! TGSI text (Gallium's shader IR, as sent by the guest's virgl driver) to desktop GLSL.
//!
//! The text is untrusted: every index is range-checked, nothing recurses, and bad input is an `Err`.
#![forbid(unsafe_code)]

mod emit;
mod ops;
mod parse;
mod types;

pub use types::*;

/// A parsed shader.
#[derive(Debug, Clone)]
pub struct Shader {
    ast: parse::Ast,
    info: ShaderInfo,
    local_mem: u32,
}

pub fn parse(text: &str) -> Result<Shader, Error> {
    log::trace!("{text}");
    let shader = Shader { ast: parse::parse_text(text)?, info: ShaderInfo::default(), local_mem: 0 };
    shader.with_info(StreamOutputInfo::default())
}

/// `vrend_convert_shader`.
pub fn translate(shader: &Shader, cfg: &ShaderCfg, key: &ShaderKey) -> Result<Glsl, Error> {
    let input = emit::Input { ast: &shader.ast, so: &shader.info.so_info, local_mem: shader.local_mem };
    let glsl = emit::translate(&input, cfg, key)?;
    log::trace!("{:?}\n{}", shader.stage(), glsl.source);
    Ok(glsl)
}

/// `vrend_shader_create_passthrough_tcs`: the control shader GL needs when the guest binds only a TES.
/// `tess_factors` holds the four outer levels, then the two inner ones.
pub fn passthrough_tcs(
    vertex: &Shader,
    cfg: &ShaderCfg,
    key: &ShaderKey,
    tess_factors: [f32; 6],
    vertices_per_patch: u8,
) -> Result<Glsl, Error> {
    emit::passthrough_tcs(&vertex.ast, cfg, key, tess_factors, vertices_per_patch)
}

impl Shader {
    pub fn stage(&self) -> Stage {
        self.ast.stage
    }

    /// Info for the default configuration and an empty key, so neighbours' keys can be built before the first
    /// real translation. After `translate`, prefer `Glsl::shader_info`.
    pub fn info(&self) -> &ShaderInfo {
        &self.info
    }

    /// Attaches the transform feedback layout that came with the shader object.
    pub fn with_stream_output(self, so: StreamOutputInfo) -> Result<Self, Error> {
        self.with_info(so)
    }

    /// Bytes of `shared` memory of a compute shader (`req_local_mem`).
    pub fn with_local_mem(mut self, bytes: u32) -> Result<Self, Error> {
        self.local_mem = bytes;
        Ok(self)
    }

    /// `vrend_shader_query_separable_program`.
    pub fn separable_program(&self, cfg: &ShaderCfg) -> bool {
        emit::separable_program(&self.ast, cfg)
    }

    fn with_info(mut self, so: StreamOutputInfo) -> Result<Self, Error> {
        self.info.so_info = so;
        self.info = translate(&self, &ShaderCfg::default(), &ShaderKey::default())?.shader_info;
        Ok(self)
    }
}
