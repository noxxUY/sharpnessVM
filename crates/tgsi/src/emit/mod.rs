//! GLSL emitter: the context, the passes over the shader and the bookkeeping for the renderer.
//!
//! Ported from virglrenderer (src/vrend/vrend_shader.c), Copyright (C) 2014, 2015 Red Hat Inc., MIT licence.

mod inst;
mod decl;
mod exit;
mod header;
mod mem;
mod operand;
mod tex;

use std::fmt::Write as _;

use crate::parse::{Ast, File, ImageDecl, Imm, Item, RetType, Tex};
use crate::*;

/// Appends one indented line (or part of one) to `main`.
macro_rules! body {
    ($self:ident, $($t:tt)*) => {{
        for _ in 0..$self.blocks.len().min(15) {
            $self.main.push('\t');
        }
        let _ = writeln!($self.main, $($t)*);
    }};
}
macro_rules! hdr {
    ($self:ident, $($t:tt)*) => {{ let _ = writeln!($self.hdr, $($t)*); }};
}
pub(crate) use {body, hdr};

/// More than any driver accepts; keeps a hostile shader from eating the host's memory.
const MAX_GLSL: usize = 16 << 20;
const MAX_IO: usize = 64;
const MAX_VARYING: usize = 32;
/// `VREND_MAX_COMBINED_SSBO_BINDING_POINTS`
const MAX_COMBINED_SSBO: u32 = 32;

pub(crate) type Res<T> = Result<T, Error>;

pub(crate) fn fail<T>(msg: impl Into<String>) -> Res<T> {
    Err(Error::Translate(msg.into()))
}

pub(crate) fn bit32(n: u32) -> u32 {
    1u32.checked_shl(n).unwrap_or(0)
}

/// `size` bits from `first`.
fn mask64(first: u32, size: u32) -> u64 {
    let ones = if size >= 64 { u64::MAX } else { (1u64 << size) - 1 };
    ones.checked_shl(first).unwrap_or(0)
}

fn bits(mask: u32) -> impl Iterator<Item = u32> {
    (0..32).filter(move |i| mask >> i & 1 != 0)
}

/// Extensions of GLSL 4.50 that the shader uses.
pub(crate) mod req {
    pub const STENCIL_EXPORT: u32 = 1;
    pub const FBFETCH: u32 = 1 << 1;
    pub const SHADER_CLOCK: u32 = 1 << 2;
    pub const BLEND_EQUATION_ADVANCED: u32 = 1 << 3;
    pub const TEXTURE_SHADOW_LOD: u32 = 1 << 4;
    pub const VS_LAYER: u32 = 1 << 5;
    pub const SHADER_DRAW_PARAMETERS: u32 = 1 << 6;
    pub const SHADER_GROUP_VOTE: u32 = 1 << 7;
    pub const POST_DEPTH_COVERAGE: u32 = 1 << 8;
    pub const ATOMIC_COUNTER_OPS: u32 = 1 << 9;

    /// The names after `GL_`. Drivers have one or the other of the viewport ones.
    pub const TABLE: &[(u32, &str)] = &[
        (STENCIL_EXPORT, "ARB_shader_stencil_export"),
        (FBFETCH, "EXT_shader_framebuffer_fetch"),
        (SHADER_CLOCK, "ARB_shader_clock"),
        (BLEND_EQUATION_ADVANCED, "KHR_blend_equation_advanced"),
        (TEXTURE_SHADOW_LOD, "EXT_texture_shadow_lod"),
        (VS_LAYER, "ARB_shader_viewport_layer_array"),
        (VS_LAYER, "AMD_vertex_shader_layer"),
        (VS_LAYER, "AMD_vertex_shader_viewport_index"),
        (SHADER_DRAW_PARAMETERS, "ARB_shader_draw_parameters"),
        (SHADER_GROUP_VOTE, "ARB_shader_group_vote"),
        (POST_DEPTH_COVERAGE, "ARB_post_depth_coverage"),
        (ATOMIC_COUNTER_OPS, "ARB_shader_atomic_counter_ops"),
    ];
}

/// Component type of a GLSL expression.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Base {
    #[default]
    F,
    I,
    U,
}

impl Base {
    fn vec(self, n: usize) -> &'static str {
        const NAMES: [[&str; 4]; 3] =
            [["float", "vec2", "vec3", "vec4"], ["int", "ivec2", "ivec3", "ivec4"], ["uint", "uvec2", "uvec3", "uvec4"]];
        NAMES[self as usize][n.clamp(1, 4) - 1]
    }

    /// Prefix of sampler and image types.
    fn letter(self) -> &'static str {
        ["", "i", "u"][self as usize]
    }
}

impl From<RetType> for Base {
    fn from(r: RetType) -> Base {
        match r {
            RetType::Sint => Base::I,
            RetType::Uint => Base::U,
            _ => Base::F,
        }
    }
}

/// `struct vrend_shader_io`: an input or output.
///
/// `first..=last` are the registers that refer to it. `size` is the array size of the GLSL declaration, which may
/// be larger because other entries live in the same GLSL array: those have `parent` set and are not declared.
#[derive(Debug, Clone)]
pub(crate) struct Io {
    id: u32,
    name: Semantic,
    sid: u32,
    first: u32,
    last: u32,
    size: u32,
    parent: Option<u32>,
    /// Element of the GLSL array that register `first` is.
    offset: u32,
    array_id: u32,
    interpolate: Interpolate,
    location: InterpLoc,
    glsl: String,
    ty: Base,
    stream: u32,
    invariant: bool,
    precise: bool,
    /// A GLSL built-in (or an expression), so it needs no declaration.
    builtin: bool,
    /// Lives in `gl_in[]`/`gl_out[]`.
    gl_block: bool,
    /// Not a vector: masks select what is written instead of where.
    scalar: bool,
    fbfetch: bool,
}

impl Io {
    fn is_array(&self) -> bool {
        self.size > 1 || self.parent.is_some()
    }

    /// Semantic indices the GLSL declaration covers.
    fn declared_mask(&self) -> u64 {
        match self.parent {
            Some(_) => mask64(self.sid, self.last - self.first + 1),
            None => mask64(self.sid, self.size),
        }
    }
}

struct SysVal {
    first: u32,
    name: Semantic,
    glsl: &'static str,
}

struct TempRange {
    first: u32,
    last: u32,
    array: bool,
    precise: bool,
}

#[derive(Clone, Copy)]
struct Sampler {
    tex: Tex,
    ret: RetType,
}

#[derive(Clone, Copy, Default)]
struct Image {
    decl: ImageDecl,
    coherent: bool,
}

struct AtomicRange {
    buffer: u32,
    offset: u32,
    size: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Block {
    If,
    Else,
    Loop,
}

#[derive(Default, Clone, Copy)]
struct Match {
    inputs: u64,
    outputs: u64,
}

pub(crate) struct Ctx<'a> {
    cfg: &'a ShaderCfg,
    key: &'a ShaderKey,
    stage: Stage,
    is_last_vertex_stage: bool,
    /// Bit per `File`.
    indirect_files: u32,
    dim_indirect_files: u32,

    main: String,
    hdr: String,
    blocks: Vec<Block>,
    in_main: bool,
    main_done: bool,
    req: u32,
    fp64: bool,
    uses_virgl_block: bool,
    reads_drawid: bool,

    inputs: Vec<Io>,
    outputs: Vec<Io>,
    next_io_id: u32,
    sysvals: Vec<SysVal>,
    imms: Vec<Imm>,
    temps: Vec<TempRange>,
    /// Register to index in `temps`, plus one.
    temp_map: Vec<u16>,
    dummy_value: bool,

    samplers: [Sampler; 32],
    samplers_used: u32,
    sampler_arrays: Vec<ResArray>,
    shadow_samp_mask: u32,
    images: [Image; 32],
    images_used: u32,
    image_arrays: Vec<ResArray>,

    ssbo_used: u32,
    ssbo_atomic: u32,
    ssbo_integer: u32,
    ssbo_coherent: u32,
    ssbo_last: i32,
    has_memory: bool,
    integer_memory: bool,
    local_mem: u32,
    atomics: Vec<AtomicRange>,

    num_consts: u32,
    ubo_used: u32,
    ubo_sizes: [u32; 32],
    num_address: u32,

    so: &'a StreamOutputInfo,
    so_names: Vec<Option<String>>,
    /// The output goes through a `tfoutN` variable instead of being captured directly.
    so_write: Vec<bool>,
    clipvertex_so: bool,

    generic: Match,
    texcoord: Match,
    patches_emitted: u64,
    attrib_input_mask: u32,
    fog_input_mask: u32,
    fog_output_mask: u32,
    guest_sent_io_arrays: bool,
    has_input_arrays: bool,
    has_output_arrays: bool,
    has_pervertex: bool,
    color_in_mask: u32,
    color_out_mask: u32,
    has_sample_input: bool,
    has_noperspective: bool,

    num_in_clip_dist: u32,
    num_out_clip_dist: u32,
    num_clip_prop: u32,
    num_cull_prop: u32,
    fs_uses_clipdist: bool,
    has_clipvertex: bool,
    has_psize_in: bool,
    has_psize_out: bool,
    mul_utemp: bool,
    mul_itemp: bool,

    write_all_cbufs: bool,
    fs_lower_left_origin: bool,
    fs_integer_center: bool,
    fs_depth_layout: u32,
    early_depth_stencil: bool,
    blend_equation_advanced: u32,
    separable: bool,
    gs_in_prim: u32,
    gs_out_prim: u32,
    gs_max_vertices: u32,
    gs_invocations: u32,
    tcs_vertices_out: u32,
    tes_prim: u32,
    tes_spacing: u32,
    tes_cw: bool,
    tes_point_mode: bool,
    cs_block: [u32; 3],
}

pub(crate) struct Input<'a> {
    pub ast: &'a Ast,
    pub so: &'a StreamOutputInfo,
    pub local_mem: u32,
}

pub(crate) fn translate(input: &Input, cfg: &ShaderCfg, key: &ShaderKey) -> Res<Glsl> {
    let ast = input.ast;
    let mut c = Ctx::new(ast.stage, input.so, cfg, key);
    c.local_mem = input.local_mem;
    c.separable = separable_program(ast, cfg);
    c.scan(ast);
    for item in &ast.items {
        match item {
            Item::Decl(d) => c.declaration(d)?,
            Item::Imm(i) => c.imms.push(*i),
            Item::Prop(p, v) => c.property(*p, *v)?,
            Item::Inst(i) => {
                if c.main_done {
                    return fail("instruction after END");
                }
                if !c.in_main {
                    c.start_main()?;
                }
                c.instruction(i)?;
                if c.main.len() > MAX_GLSL {
                    return fail("shader is too large");
                }
            }
        }
    }
    if !c.main_done {
        return fail("missing END instruction");
    }
    c.finish()
}

/// `vrend_shader_create_passthrough_tcs`
pub(crate) fn passthrough_tcs(
    vertex: &Ast,
    cfg: &ShaderCfg,
    key: &ShaderKey,
    factors: [f32; 6],
    vertices: u8,
) -> Res<Glsl> {
    if vertex.stage != Stage::Vertex {
        return fail("a pass-through control shader needs a vertex shader");
    }
    if !(1..=32).contains(&vertices) || factors.iter().any(|f| !f.is_finite()) {
        return fail("bad patch size or tessellation level");
    }
    let so = StreamOutputInfo::default();
    let mut c = Ctx::new(Stage::TessCtrl, &so, cfg, key);
    c.tcs_vertices_out = vertices as u32;
    for item in &vertex.items {
        if let Item::Decl(d) = item {
            if d.file == File::Out {
                c.decl_input(d)?;
                c.decl_output(d)?;
            }
        }
    }
    c.collapse_io();
    c.main.push_str("void main(void)\n{\n");
    for i in 0..c.outputs.len() {
        let (Some(input), output) = (c.inputs.iter().find(|x| x.first == c.outputs[i].first), &c.outputs[i]) else {
            continue;
        };
        if output.parent.is_some() {
            continue;
        }
        let (out_name, in_name) = if output.gl_block {
            (
                format!("gl_out[gl_InvocationID].{}", output.glsl),
                format!("gl_in[gl_InvocationID].{}", input.glsl),
            )
        } else {
            (format!("{}[gl_InvocationID]", output.glsl), format!("{}[gl_InvocationID]", input.glsl))
        };
        let elements = if output.name == Semantic::ClipDist { 4 * output.size } else { output.size };
        if output.is_array() || output.name == Semantic::ClipDist {
            for k in 0..elements {
                let _ = writeln!(c.main, "{out_name}[{k}] = {in_name}[{k}];");
            }
        } else {
            let _ = writeln!(c.main, "{out_name} = {in_name};");
        }
    }
    for (i, f) in factors.iter().enumerate() {
        let (name, i) = if i < 4 { ("Outer", i) } else { ("Inner", i - 4) };
        let _ = writeln!(c.main, "gl_TessLevel{name}[{i}] = {f:?};");
    }
    c.main.push_str("}\n");
    c.finish()
}

/// `vrend_shader_query_separable_program`: varyings are matched by location in separable programs, so only
/// generics and patches that fit 32 locations will do.
pub(crate) fn separable_program(ast: &Ast, cfg: &ShaderCfg) -> bool {
    let mut wanted = false;
    let (mut generic, mut patch) = ([0u32; 2], [0u32; 2]);
    for item in &ast.items {
        match item {
            Item::Prop(parse::Prop::SeparableProgram, v) => wanted = *v != 0,
            Item::Decl(d) if matches!(d.file, File::In | File::Out) => {
                let out = d.file == File::Out;
                if (ast.stage == Stage::Vertex && !out) || (ast.stage == Stage::Fragment && out) {
                    continue;
                }
                let last = d.sid + (d.last - d.first);
                match d.semantic {
                    Semantic::Generic => generic[out as usize] = generic[out as usize].max(last),
                    Semantic::Patch => patch[out as usize] = patch[out as usize].max(last),
                    Semantic::Color
                    | Semantic::BColor
                    | Semantic::ClipVertex
                    | Semantic::TexCoord
                    | Semantic::Fog => return false,
                    _ => {}
                }
            }
            _ => {}
        }
    }
    wanted
        && (0..2).all(|i| generic[i] + patch[i] < MAX_VARYING as u32 && patch[i] < cfg.max_shader_patch_varyings)
}

impl<'a> Ctx<'a> {
    fn new(stage: Stage, so: &'a StreamOutputInfo, cfg: &'a ShaderCfg, key: &'a ShaderKey) -> Self {
        let is_last_vertex_stage = match stage {
            Stage::Geometry => true,
            Stage::TessEval => !key.gs_present,
            Stage::Vertex => !key.gs_present && !key.tes_present,
            _ => false,
        };
        Ctx {
            cfg,
            key,
            stage,
            is_last_vertex_stage,
            indirect_files: 0,
            dim_indirect_files: 0,
            main: String::with_capacity(4096),
            hdr: String::with_capacity(2048),
            blocks: Vec::new(),
            in_main: false,
            main_done: false,
            req: 0,
            fp64: false,
            uses_virgl_block: false,
            reads_drawid: false,
            inputs: Vec::new(),
            outputs: Vec::new(),
            next_io_id: 0,
            sysvals: Vec::new(),
            imms: Vec::new(),
            temps: Vec::new(),
            temp_map: Vec::new(),
            dummy_value: false,
            samplers: [Sampler { tex: Tex::Buffer, ret: RetType::Unorm }; 32],
            samplers_used: 0,
            sampler_arrays: Vec::new(),
            shadow_samp_mask: 0,
            images: [Image::default(); 32],
            images_used: 0,
            image_arrays: Vec::new(),
            ssbo_used: 0,
            ssbo_atomic: 0,
            ssbo_integer: 0,
            ssbo_coherent: 0,
            ssbo_last: -1,
            has_memory: false,
            integer_memory: false,
            local_mem: 0,
            atomics: Vec::new(),
            num_consts: 0,
            ubo_used: 0,
            ubo_sizes: [0; 32],
            num_address: 0,
            so,
            so_names: vec![None; so.outputs.len()],
            so_write: vec![true; so.outputs.len()],
            clipvertex_so: false,
            generic: Match::default(),
            texcoord: Match::default(),
            patches_emitted: 0,
            attrib_input_mask: 0,
            fog_input_mask: 0,
            fog_output_mask: 0,
            guest_sent_io_arrays: false,
            has_input_arrays: false,
            has_output_arrays: false,
            has_pervertex: false,
            color_in_mask: 0,
            color_out_mask: 0,
            has_sample_input: false,
            has_noperspective: false,
            num_in_clip_dist: 0,
            num_out_clip_dist: 0,
            num_clip_prop: 0,
            num_cull_prop: 0,
            fs_uses_clipdist: false,
            has_clipvertex: false,
            has_psize_in: false,
            has_psize_out: false,
            mul_utemp: false,
            mul_itemp: false,
            write_all_cbufs: false,
            fs_lower_left_origin: false,
            fs_integer_center: false,
            fs_depth_layout: 0,
            early_depth_stencil: false,
            blend_equation_advanced: 0,
            separable: false,
            gs_in_prim: 0,
            gs_out_prim: 0,
            gs_max_vertices: 0,
            gs_invocations: 0,
            tcs_vertices_out: 0,
            tes_prim: 0,
            tes_spacing: 0,
            tes_cw: false,
            tes_point_mode: false,
            cs_block: [1; 3],
        }
    }

    fn is_indirect(&self, f: File) -> bool {
        self.indirect_files & f.bit() != 0
    }

    /// First pass (`iter_decls`, `analyze_instruction`, `tgsi_scan_shader`): facts the second needs up front.
    fn scan(&mut self, ast: &Ast) {
        let mut clipdist = Vec::new();
        for item in &ast.items {
            match item {
                Item::Decl(d) if d.semantic == Semantic::Fog && d.file == File::In => {
                    self.fog_input_mask |= bit32(d.sid);
                }
                Item::Decl(d) if d.semantic == Semantic::Fog && d.file == File::Out => {
                    self.fog_output_mask |= bit32(d.sid);
                }
                Item::Decl(d) if d.semantic == Semantic::ClipDist && d.file == File::In => {
                    clipdist.push((d.first, d.last));
                }
                Item::Inst(i) => {
                    for r in i.dst.iter().map(|d| &d.reg).chain(i.src.iter().map(|s| &s.reg)) {
                        if r.indirect.is_some() {
                            self.indirect_files |= r.file.bit();
                        }
                        if r.dim.is_some_and(|d| d.indirect.is_some()) {
                            self.dim_indirect_files |= r.file.bit();
                        }
                        self.fs_uses_clipdist |= self.stage == Stage::Fragment
                            && r.file == File::In
                            && clipdist.iter().any(|c| (c.0 as i32..=c.1 as i32).contains(&r.index));
                    }
                    if matches!(i.op, ops::Op::Atomimin | ops::Op::Atomimax) {
                        match i.src[0].reg.file {
                            File::Buffer => self.ssbo_integer |= bit32(i.src[0].reg.index.max(0) as u32),
                            File::Memory => self.integer_memory = true,
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn finish(mut self) -> Res<Glsl> {
        if self.stage == Stage::Fragment {
            self.outputs.sort_by_key(|o| (o.name, o.sid));
        }
        self.emit_ios()?;
        if self.uses_virgl_block {
            self.hdr.push_str(
                "layout (std140) uniform VirglBlock {\n\tvec4 clipp[8];\n\tuint stipple_pattern[32];\n\
                 \tfloat winsys_adjust_y;\n\tfloat alpha_ref_val;\n\tbool clip_plane_enabled;\n\
                 \tint drawid_base;\n};\n",
            );
        }
        let mut source = self.version_and_extensions();
        source.reserve(self.hdr.len() + self.main.len());
        source.push_str(&self.hdr);
        source.push_str(&self.main);
        if source.len() > MAX_GLSL {
            return fail("shader is too large");
        }

        let shader_info = self.shader_info();
        Ok(Glsl {
            source,
            samplers: self.sampler_names(),
            ubos: self.ubo_names(),
            ssbos: bits(self.ssbo_used).map(|i| (i, self.ssbo_binding(i))).collect(),
            images: self.image_names(),
            consts: (self.num_consts > 0).then(|| format!("{}const0", self.stage.prefix())),
            uses_virgl_block: self.uses_virgl_block,
            info: self.variant_info(),
            shader_info,
        })
    }

    fn sampler_names(&self) -> Vec<SamplerName> {
        let p = self.stage.prefix();
        bits(self.samplers_used)
            .map(|index| {
                let array = find_array(&self.sampler_arrays, index as i32);
                let first = array.map_or(index, |a| a.first);
                let shadow = self.shadow_samp_mask & bit32(first) != 0;
                SamplerName {
                    index,
                    name: match array {
                        Some(a) => format!("{p}samp{}[{}]", a.first, index - a.first),
                        None => format!("{p}samp{index}"),
                    },
                    shadow_mask: shadow.then(|| format!("{p}shadmask{first}")),
                    shadow_add: shadow.then(|| format!("{p}shadadd{first}")),
                }
            })
            .collect()
    }

    fn image_names(&self) -> Vec<(u32, String)> {
        let p = self.stage.prefix();
        bits(self.images_used)
            .map(|i| match find_array(&self.image_arrays, i as i32) {
                Some(a) => (i, format!("{p}img{}[{}]", a.first, i - a.first)),
                None => (i, format!("{p}img{i}")),
            })
            .collect()
    }

    fn ubo_names(&self) -> Vec<(u32, String)> {
        let p = self.stage.prefix();
        let indirect = self.dim_indirect_files & File::Const.bit() != 0;
        bits(self.ubo_used)
            .map(|i| (i, if indirect { format!("{p}ubo[{}]", i - 1) } else { format!("{p}ubo{i}") }))
            .collect()
    }

    fn ssbo_first(&self) -> u32 {
        if self.ssbo_used == 0 {
            0
        } else {
            self.ssbo_used.trailing_zeros()
        }
    }

    fn ssbo_binding(&self, index: u32) -> u32 {
        index + self.key.ssbo_binding_offset as u32 - self.ssbo_first()
    }

    /// `(clip, cull)` as the guest declared them, or as the neighbouring stage uses them.
    fn clip_cull(&self, clip: u8, cull: u8) -> (u32, u32) {
        if self.num_clip_prop + self.num_cull_prop > 0 {
            (self.num_clip_prop, self.num_cull_prop)
        } else {
            (clip as u32, cull as u32)
        }
    }

    /// `fill_var_sinfo`
    fn variant_info(&self) -> VariantInfo {
        let (num_in_clip, num_in_cull) = self.clip_cull(self.key.num_in_clip, self.key.num_in_cull);
        let (num_out_clip, num_out_cull) = self.clip_cull(self.key.num_out_clip, self.key.num_out_cull);
        VariantInfo {
            fs_info: FsInfo {
                glsl_ver: 450,
                has_sample_input: self.has_sample_input,
                has_noperspective: self.has_noperspective,
                // Only fragment inputs carry interpolation qualifiers, so nobody else has to know them.
                interpinfo: Vec::new(),
            },
            num_in_clip,
            num_in_cull,
            num_out_clip,
            num_out_cull,
            num_ucp: if self.is_last_vertex_stage { NUM_CLIP_PLANES } else { 0 },
            legacy_color_bits: self.color_out_mask,
        }
    }

    /// `fill_sinfo`
    fn shader_info(&self) -> ShaderInfo {
        let mut invariant_outputs = [0u32; 4];
        for o in self.outputs.iter().filter(|o| o.invariant) {
            let slot = varying_slot(o.name, o.sid);
            invariant_outputs[slot as usize / 32] |= 1 << (slot % 32);
        }
        let image_last = if self.images_used == 0 { -1 } else { 31 - self.images_used.leading_zeros() as i32 };
        ShaderInfo {
            invariant_outputs,
            in_generic_emitted_mask: self.generic.inputs,
            in_texcoord_emitted_mask: self.texcoord.inputs,
            out_generic_emitted_mask: self.generic.outputs,
            out_texcoord_emitted_mask: self.texcoord.outputs,
            out_patch_emitted_mask: self.patches_emitted,
            output_arrays: if self.guest_sent_io_arrays {
                self.outputs
                    .iter()
                    .filter(|o| o.array_id > 0 && o.parent.is_none())
                    .map(|o| IoArray { name: o.name, sid: o.sid, size: o.size - 1, array_id: o.array_id })
                    .collect()
            } else {
                Vec::new()
            },
            sampler_arrays: self.sampler_arrays.clone(),
            image_arrays: self.image_arrays.clone(),
            so_info: self.so.clone(),
            so_names: self.so_names.clone(),
            fs_output_layout: if self.stage == Stage::Fragment {
                self.outputs
                    .iter()
                    .map(|o| if o.name == Semantic::Color { o.sid.min(127) as i8 } else { -1 })
                    .collect()
            } else {
                Vec::new()
            },
            samplers_used_mask: self.samplers_used,
            images_used_mask: self.images_used,
            image_binding_offset: self.key.image_binding_offset as u32,
            image_last_binding: self.key.image_binding_offset as i32 + image_last,
            ubo_used_mask: self.ubo_used,
            ssbo_used_mask: self.ssbo_used >> self.ssbo_first(),
            ssbo_binding_offset: self.key.ssbo_binding_offset as u32,
            ssbo_last_binding: self.key.ssbo_binding_offset as i32 + self.ssbo_last - self.ssbo_first() as i32,
            shadow_samp_mask: self.shadow_samp_mask,
            attrib_input_mask: self.attrib_input_mask,
            fs_blend_equation_advanced: self.blend_equation_advanced,
            fog_input_mask: self.fog_input_mask,
            fog_output_mask: self.fog_output_mask,
            num_consts: self.num_consts,
            num_inputs: self.inputs.len() as u32,
            num_outputs: self.outputs.len() as u32,
            gs_out_prim: self.gs_out_prim,
            tes_prim: self.tes_prim,
            ubo_indirect: self.dim_indirect_files & File::Const.bit() != 0,
            tes_point_mode: self.tes_point_mode,
            separable_program: self.separable,
            has_input_arrays: self.has_input_arrays,
            has_output_arrays: self.has_output_arrays,
            use_pervertex_in: self.has_pervertex,
            reads_drawid: self.reads_drawid,
        }
    }
}

fn find_array(arrays: &[ResArray], index: i32) -> Option<ResArray> {
    let index = u32::try_from(index).ok()?;
    arrays.iter().copied().find(|a| index >= a.first && index - a.first < a.size)
}

/// `varying_bit_from_semantic_and_index`: Mesa's `gl_varying_slot`, used to agree on invariance between stages.
fn varying_slot(name: Semantic, sid: u32) -> u32 {
    match name {
        Semantic::Position => 0,
        Semantic::Color => 1 + sid.min(1),
        Semantic::Fog => 3,
        Semantic::TexCoord => 4 + if sid < 8 { sid } else { 0 },
        Semantic::PSize => 12,
        Semantic::BColor => 13 + sid.min(1),
        Semantic::EdgeFlag => 15,
        Semantic::ClipVertex => 16,
        Semantic::ClipDist => 17 + sid.min(1),
        Semantic::PrimId => 21,
        Semantic::Layer => 22,
        Semantic::ViewportIndex => 23,
        Semantic::Face => 24,
        Semantic::PCoord => 25,
        Semantic::TessOuter => 26,
        Semantic::TessInner => 27,
        Semantic::Generic => 32 + if sid < 32 { sid } else { 0 },
        Semantic::Patch => 72 + if sid < 32 { sid } else { 0 },
        _ => 0,
    }
}
