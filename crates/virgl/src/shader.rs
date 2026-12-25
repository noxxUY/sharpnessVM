//! Shader objects, their variants and linked programs.
//!
//! Ported from virglrenderer (src/vrend/vrend_renderer.c), Copyright (C) 2014-2015 Red Hat Inc., MIT licence.

use crate::gl;
use gl::types::{GLenum, GLint, GLuint};
use std::cell::{Cell, OnceCell, RefCell};
use std::ffi::CString;
use std::rc::Rc;
use tgsi::{Glsl, ShaderInfo, ShaderKey, Stage, StreamOutputInfo};

pub const STAGES: [Stage; 6] =
    [Stage::Vertex, Stage::Fragment, Stage::Geometry, Stage::TessCtrl, Stage::TessEval, Stage::Compute];
pub const VS: usize = 0;
pub const FS: usize = 1;
pub const GS: usize = 2;
pub const TCS: usize = 3;
pub const TES: usize = 4;
pub const CS: usize = 5;

const GL_STAGES: [GLenum; 6] = [
    gl::VERTEX_SHADER,
    gl::FRAGMENT_SHADER,
    gl::GEOMETRY_SHADER,
    gl::TESS_CONTROL_SHADER,
    gl::TESS_EVALUATION_SHADER,
    gl::COMPUTE_SHADER,
];

/// A guest shader with the variants made so far.
pub struct Selector {
    pub stage: usize,
    shader: Option<tgsi::Shader>,
    pub info: RefCell<ShaderInfo>,
    variants: RefCell<Vec<Rc<Variant>>>,
    pub current: RefCell<Option<Rc<Variant>>>,
}

/// One translation of a shader for one key.
pub struct Variant {
    /// Unique for the life of the process, unlike GL names.
    pub uid: u64,
    stage: usize,
    pub key: ShaderKey,
    pub glsl: Glsl,
    /// GL shader name, 0 if it does not compile. Compiled when first linked.
    id: OnceCell<GLuint>,
}

/// More variants than this of one shader means the guest is churning state; the oldest are dropped.
const MAX_VARIANTS: usize = 64;

thread_local! {
    static NEXT_UID: Cell<u64> = const { Cell::new(1) };
}

impl Selector {
    /// A shader that does not parse is kept as a dud: draws that use it are skipped, as GL would after a failed
    /// link, instead of killing the guest's context.
    pub fn new(stage: usize, text: &str, so: StreamOutputInfo, local_mem: u32) -> Self {
        let shader = tgsi::parse(text).and_then(|s| {
            let s = if stage == CS { s.with_local_mem(local_mem)? } else { s };
            if so.outputs.is_empty() { Ok(s) } else { s.with_stream_output(so) }
        });
        let shader = match shader {
            Ok(s) if s.stage() == STAGES[stage] => Some(s),
            Ok(_) => {
                log::error!("virgl: shader stage does not match its text");
                None
            }
            Err(e) => {
                log::error!("virgl: {e}\n{text}");
                None
            }
        };
        let info = shader.as_ref().map(|s| s.info().clone()).unwrap_or_default();
        Selector {
            stage,
            shader,
            info: RefCell::new(info),
            variants: RefCell::default(),
            current: RefCell::default(),
        }
    }

    /// Makes the variant for `key` current. False if the shader cannot be translated.
    pub fn select(&self, key: ShaderKey, cfg: &tgsi::ShaderCfg) -> bool {
        if self.current.borrow().as_ref().is_some_and(|v| v.key == key) {
            return true;
        }
        let Some(shader) = &self.shader else { return false };
        let mut variants = self.variants.borrow_mut();
        let found = variants.iter().find(|v| v.key == key).cloned();
        let v = match found {
            Some(v) => v,
            None => match tgsi::translate(shader, cfg, &key) {
                Ok(glsl) => {
                    let uid = NEXT_UID.with(|n| n.replace(n.get() + 1));
                    let v = Rc::new(Variant { uid, stage: self.stage, key, glsl, id: OnceCell::new() });
                    if variants.len() >= MAX_VARIANTS {
                        variants.remove(0);
                    }
                    variants.push(v.clone());
                    v
                }
                Err(e) => {
                    log::error!("virgl: {e}");
                    *self.current.borrow_mut() = None;
                    return false;
                }
            },
        };
        *self.info.borrow_mut() = v.glsl.shader_info.clone();
        *self.current.borrow_mut() = Some(v);
        true
    }

    pub fn owns(&self, uid: u64) -> bool {
        self.variants.borrow().iter().any(|v| v.uid == uid)
    }
}

impl Variant {
    fn compile(&self) -> GLuint {
        *self.id.get_or_init(|| {
            let src = &self.glsl.source;
            // SAFETY: pointer and length describe `src`.
            unsafe {
                let id = gl::CreateShader(GL_STAGES[self.stage]);
                gl::ShaderSource(id, 1, &src.as_ptr().cast(), &(src.len() as GLint));
                gl::CompileShader(id);
                let mut ok = 0;
                gl::GetShaderiv(id, gl::COMPILE_STATUS, &mut ok);
                if ok == 0 {
                    log::error!("virgl: shader does not compile:\n{}\n{src}", info_log(id, false));
                    gl::DeleteShader(id);
                    return 0;
                }
                id
            }
        })
    }
}

impl Drop for Variant {
    fn drop(&mut self) {
        if let Some(&id) = self.id.get() {
            // SAFETY: owned; zero is ignored.
            unsafe { gl::DeleteShader(id) }
        }
    }
}

pub fn info_log(id: GLuint, program: bool) -> String {
    let mut buf = vec![0u8; 8192];
    let mut len = 0;
    let size = buf.len() as GLint;
    // SAFETY: `buf` has `size` bytes.
    unsafe {
        if program {
            gl::GetProgramInfoLog(id, size, &mut len, buf.as_mut_ptr().cast());
        } else {
            gl::GetShaderInfoLog(id, size, &mut len, buf.as_mut_ptr().cast());
        }
    }
    buf.truncate(len.max(0) as usize);
    String::from_utf8_lossy(&buf).into_owned()
}

pub struct SamplerSlot {
    /// Sampler view and sampler state index.
    pub index: u32,
    /// Texture unit.
    pub unit: u32,
    /// Uniforms that emulate the swizzle of a shadow sampler.
    pub shadow: Option<(GLint, GLint)>,
    /// Swizzle last written to `shadow`.
    pub shadow_seen: Cell<Option<[u8; 4]>>,
}

#[derive(Default)]
pub struct StageBindings {
    pub samplers: Vec<SamplerSlot>,
    /// `(constant buffer index, binding point)`
    pub ubos: Vec<(u32, u32)>,
    pub ssbos: Vec<(u32, u32)>,
    /// `(image index, image unit)`
    pub images: Vec<(u32, u32)>,
    pub consts: Option<GLint>,
    pub num_consts: u32,
    /// Version of the constants last uploaded.
    pub consts_seen: Cell<u64>,
}

pub struct Program {
    pub id: GLuint,
    pub stages: [Option<StageBindings>; 6],
    /// Binding point of `VirglBlock`.
    pub sysval_binding: Option<u32>,
    pub reads_drawid: bool,
}

impl Drop for Program {
    fn drop(&mut self) {
        // SAFETY: owned.
        unsafe { gl::DeleteProgram(self.id) }
    }
}

fn uniform(id: GLuint, name: &str) -> Option<GLint> {
    let name = CString::new(name).ok()?;
    // SAFETY: linked program, NUL-terminated name.
    let loc = unsafe { gl::GetUniformLocation(id, name.as_ptr()) };
    (loc >= 0).then_some(loc)
}

fn block(id: GLuint, name: &str) -> Option<GLuint> {
    let name = CString::new(name).ok()?;
    // SAFETY: linked program, NUL-terminated name.
    let i = unsafe { gl::GetUniformBlockIndex(id, name.as_ptr()) };
    (i != gl::INVALID_INDEX).then_some(i)
}

/// `glTransformFeedbackVaryings` list for interleaved buffers. Offsets and strides count dwords.
fn xfb_varyings(info: &ShaderInfo) -> Vec<CString> {
    const MAX: usize = 1024;
    let so = &info.so_info;
    let mut out: Vec<CString> = Vec::new();
    let skip = |out: &mut Vec<CString>, mut n: u32| {
        while n > 0 && out.len() < MAX {
            let k = n.min(4);
            out.push(CString::new(format!("gl_SkipComponents{k}")).unwrap_or_default());
            n -= k;
        }
    };
    let (mut buffer, mut at) = (0, 0);
    for (o, name) in so.outputs.iter().zip(&info.so_names) {
        while buffer < o.output_buffer && out.len() < MAX {
            skip(&mut out, so.stride[buffer as usize & 3].saturating_sub(at));
            out.push(c"gl_NextBuffer".into());
            buffer += 1;
            at = 0;
        }
        skip(&mut out, o.dst_offset.saturating_sub(at));
        at = o.dst_offset + o.num_components;
        match name.as_ref().and_then(|n| CString::new(n.as_str()).ok()) {
            Some(n) => out.push(n),
            None => skip(&mut out, o.num_components),
        }
    }
    skip(&mut out, so.stride[buffer as usize & 3].saturating_sub(at));
    out
}

pub struct UnitLimits {
    pub textures: u32,
    pub ubos: u32,
    pub images: u32,
    pub ssbos: u32,
}

impl Program {
    /// Links the given variants and assigns texture units, image units and uniform buffer bindings.
    pub fn link(shaders: &[Option<Rc<Variant>>; 6], dual_src: bool, limits: &UnitLimits) -> Option<Self> {
        // SAFETY: GL calls on objects of our own with NUL-terminated names.
        unsafe {
            let id = gl::CreateProgram();
            let mut p = Program { id, stages: Default::default(), sysval_binding: None, reads_drawid: false };
            for v in shaders.iter().flatten() {
                match v.compile() {
                    0 => return None,
                    s => gl::AttachShader(id, s),
                }
            }
            if let Some(last) = [GS, TES, VS].iter().find_map(|&s| shaders[s].as_ref()) {
                let names = xfb_varyings(&last.glsl.shader_info);
                if !last.glsl.shader_info.so_info.outputs.is_empty() {
                    let ptrs: Vec<_> = names.iter().map(|n| n.as_ptr()).collect();
                    gl::TransformFeedbackVaryings(id, ptrs.len() as GLint, ptrs.as_ptr(), gl::INTERLEAVED_ATTRIBS);
                }
            }
            if let Some(fs) = &shaders[FS] {
                let info = &fs.glsl.shader_info;
                if info.num_outputs > 1 && dual_src {
                    gl::BindFragDataLocationIndexed(id, 0, 0, c"fsout_c0".as_ptr());
                    gl::BindFragDataLocationIndexed(id, 0, 1, c"fsout_c1".as_ptr());
                } else {
                    for &c in info.fs_output_layout.iter().filter(|c| (0..8).contains(*c)) {
                        let name = CString::new(format!("fsout_c{c}")).ok()?;
                        gl::BindFragDataLocationIndexed(id, c as GLuint, 0, name.as_ptr());
                    }
                }
            }
            if let Some(vs) = &shaders[VS] {
                for i in (0..32).filter(|i| vs.glsl.shader_info.attrib_input_mask >> i & 1 != 0) {
                    let name = CString::new(format!("in_{i}")).ok()?;
                    gl::BindAttribLocation(id, i, name.as_ptr());
                }
            }
            gl::LinkProgram(id);
            let mut ok = 0;
            gl::GetProgramiv(id, gl::LINK_STATUS, &mut ok);
            if ok == 0 {
                log::error!("virgl: program does not link:\n{}", info_log(id, true));
                for v in shaders.iter().flatten() {
                    log::error!("{}", v.glsl.source);
                }
                return None;
            }
            p.assign(shaders, limits).then_some(p)
        }
    }

    fn assign(&mut self, shaders: &[Option<Rc<Variant>>; 6], limits: &UnitLimits) -> bool {
        let id = self.id;
        let (mut unit, mut ubo, mut image) = (0, 0, 0);
        let mut needs_block = false;
        for (stage, v) in shaders.iter().enumerate() {
            let Some(v) = v else { continue };
            let g = &v.glsl;
            let mut b = StageBindings::default();
            for s in &g.samplers {
                let shadow = match (&s.shadow_mask, &s.shadow_add) {
                    (Some(m), Some(a)) => uniform(id, m).zip(uniform(id, a)),
                    _ => None,
                };
                // Unused samplers are optimized out.
                if let Some(loc) = uniform(id, &s.name) {
                    // SAFETY: `loc` is an int-like uniform of this program.
                    unsafe { gl::ProgramUniform1i(id, loc, unit as GLint) };
                    b.samplers.push(SamplerSlot { index: s.index, unit, shadow, shadow_seen: Cell::new(None) });
                    unit += 1;
                }
            }
            for (i, name) in &g.ubos {
                if let Some(loc) = block(id, name) {
                    // SAFETY: valid block index.
                    unsafe { gl::UniformBlockBinding(id, loc, ubo) };
                    b.ubos.push((*i, ubo));
                    ubo += 1;
                }
            }
            for (i, name) in &g.images {
                if let Some(loc) = uniform(id, name) {
                    // SAFETY: as for samplers.
                    unsafe { gl::ProgramUniform1i(id, loc, image as GLint) };
                    b.images.push((*i, image));
                    image += 1;
                }
            }
            b.ssbos.clone_from(&g.ssbos);
            if b.ssbos.iter().any(|&(_, at)| at >= limits.ssbos) {
                log::error!("virgl: too many shader buffers");
                return false;
            }
            b.consts = g.consts.as_ref().and_then(|n| uniform(id, n));
            b.num_consts = g.shader_info.num_consts;
            needs_block |= g.uses_virgl_block;
            self.reads_drawid |= g.shader_info.reads_drawid;
            self.stages[stage] = Some(b);
        }
        if needs_block && let Some(loc) = block(id, "VirglBlock") {
            // SAFETY: valid block index.
            unsafe { gl::UniformBlockBinding(id, loc, ubo) };
            self.sysval_binding = Some(ubo);
            ubo += 1;
        }
        if unit > limits.textures || ubo > limits.ubos || image > limits.images {
            log::error!("virgl: program uses {unit} textures, {ubo} uniform buffers, {image} images");
            return false;
        }
        true
    }
}
