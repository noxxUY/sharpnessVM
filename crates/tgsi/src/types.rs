//! Public types, the Rust counterparts of `vrend_shader.h`.
//!
//! Ported from virglrenderer (src/vrend/vrend_shader.h), Copyright (C) 2014 Red Hat Inc., MIT licence.

pub const NUM_CLIP_PLANES: u32 = 8;
pub const POLYGON_STIPPLE_SIZE: u32 = 32;
pub const MAX_SAMPLER_VIEWS: usize = 128;
pub const MAX_SO_OUTPUTS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The text is not valid TGSI.
    #[error("TGSI syntax error on line {line}: {msg}")]
    Parse { line: usize, msg: String },
    /// Valid text that uses something out of range or that has no GLSL counterpart.
    #[error("cannot translate shader: {0}")]
    Translate(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Stage {
    Vertex,
    Fragment,
    Geometry,
    TessCtrl,
    TessEval,
    Compute,
}

impl Stage {
    /// Prefix of every uniform, block and image name of this stage (`vssamp0`, `fsubo1`, `csimg2`...).
    pub fn prefix(self) -> &'static str {
        match self {
            Stage::Vertex => "vs",
            Stage::Fragment => "fs",
            Stage::Geometry => "gs",
            Stage::TessCtrl => "tc",
            Stage::TessEval => "te",
            Stage::Compute => "cs",
        }
    }
}

/// `enum tgsi_semantic`, same order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
#[repr(u8)]
pub enum Semantic {
    #[default]
    Position,
    Color,
    BColor,
    Fog,
    PSize,
    Generic,
    Normal,
    Face,
    EdgeFlag,
    PrimId,
    InstanceId,
    VertexId,
    Stencil,
    ClipDist,
    ClipVertex,
    GridSize,
    BlockId,
    BlockSize,
    ThreadId,
    TexCoord,
    PCoord,
    ViewportIndex,
    Layer,
    CullDist,
    SampleId,
    SamplePos,
    SampleMask,
    InvocationId,
    VertexIdNoBase,
    BaseVertex,
    Patch,
    TessCoord,
    TessOuter,
    TessInner,
    VerticesIn,
    HelperInvocation,
    BaseInstance,
    DrawId,
    WorkDim,
    SubgroupSize,
    SubgroupInvocation,
    SubgroupEqMask,
    SubgroupGeMask,
    SubgroupGtMask,
    SubgroupLeMask,
    SubgroupLtMask,
    CsUserDataAmd,
    ViewportMask,
}

/// `enum tgsi_interpolate_mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum Interpolate {
    #[default]
    Constant,
    Linear,
    Perspective,
    Color,
}

/// `enum tgsi_interpolate_loc`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum InterpLoc {
    #[default]
    Center,
    Centroid,
    Sample,
}

/// `struct vrend_interp_info`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InterpInfo {
    pub semantic_name: Semantic,
    pub semantic_index: u32,
    pub interpolate: Interpolate,
    pub location: InterpLoc,
}

/// `struct vrend_fs_shader_info`. `num_interps` is `interpinfo.len()`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct FsInfo {
    pub glsl_ver: u32,
    pub has_sample_input: bool,
    pub has_noperspective: bool,
    pub interpinfo: Vec<InterpInfo>,
}

/// `struct vrend_shader_io_array`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IoArray {
    pub name: Semantic,
    pub sid: u32,
    pub size: u32,
    pub array_id: u32,
}

/// `struct vrend_array`: `size` consecutive samplers or images declared as one GLSL array.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ResArray {
    pub first: u32,
    pub size: u32,
}

/// `struct pipe_stream_output`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct StreamOutput {
    pub register_index: u32,
    pub start_component: u32,
    pub num_components: u32,
    pub output_buffer: u32,
    pub dst_offset: u32,
    pub stream: u32,
    /// Set by the renderer as in `vrend_create_shader_state`'s caller (partial or swizzled captures).
    pub need_temp: bool,
}

/// `struct pipe_stream_output_info`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct StreamOutputInfo {
    pub stride: [u32; 4],
    pub outputs: Vec<StreamOutput>,
}

/// `struct vrend_shader_info`: what the renderer needs to bind the shader and to build its neighbours' keys.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ShaderInfo {
    pub invariant_outputs: [u32; 4],
    pub in_generic_emitted_mask: u64,
    pub in_texcoord_emitted_mask: u64,
    pub out_generic_emitted_mask: u64,
    pub out_texcoord_emitted_mask: u64,
    pub out_patch_emitted_mask: u64,
    pub output_arrays: Vec<IoArray>,
    pub sampler_arrays: Vec<ResArray>,
    pub image_arrays: Vec<ResArray>,
    pub so_info: StreamOutputInfo,
    /// One entry per `so_info.outputs`: the varying name for `glTransformFeedbackVaryings`.
    pub so_names: Vec<Option<String>>,
    /// Per output (sorted by semantic and index): the colour index, or -1 when it is not a colour.
    pub fs_output_layout: Vec<i8>,
    pub samplers_used_mask: u32,
    pub images_used_mask: u32,
    pub image_binding_offset: u32,
    pub image_last_binding: i32,
    pub ubo_used_mask: u32,
    pub ssbo_used_mask: u32,
    pub ssbo_binding_offset: u32,
    pub ssbo_last_binding: i32,
    pub shadow_samp_mask: u32,
    pub attrib_input_mask: u32,
    pub fs_blend_equation_advanced: u32,
    pub fog_input_mask: u32,
    pub fog_output_mask: u32,
    /// Size in vec4 of constant buffer 0 (`<prefix>const0`).
    pub num_consts: u32,
    pub num_inputs: u32,
    pub num_outputs: u32,
    /// `PIPE_PRIM_*`.
    pub gs_out_prim: u32,
    /// `PIPE_PRIM_*`.
    pub tes_prim: u32,
    pub ubo_indirect: bool,
    pub tes_point_mode: bool,
    pub separable_program: bool,
    pub has_input_arrays: bool,
    pub has_output_arrays: bool,
    pub use_pervertex_in: bool,
    pub reads_drawid: bool,
}

impl ShaderInfo {
    /// `vrend_shader_lookup_sampler_array`: first sampler of the array that holds `index`.
    pub fn lookup_sampler_array(&self, index: u32) -> Option<u32> {
        self.sampler_arrays.iter().find(|a| index >= a.first && index - a.first < a.size).map(|a| a.first)
    }
}

/// `struct vrend_variable_shader_info`: depends on the key.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VariantInfo {
    pub fs_info: FsInfo,
    pub num_in_clip: u32,
    pub num_in_cull: u32,
    pub num_out_clip: u32,
    pub num_out_cull: u32,
    pub num_ucp: u32,
    pub legacy_color_bits: u32,
}

/// The `fs` arm of the union in `vrend_shader_key`. Leave it at the default for other stages.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct FsKey {
    pub surface_component_bits: [u8; 8],
    pub coord_replace: u32,
    pub swizzle_output_rgb_to_bgr: u8,
    pub needs_manual_srgb_encode_bitmask: u8,
    pub cbufs_are_a8_bitmask: u8,
    pub cbufs_signed_int_bitmask: u8,
    pub cbufs_unsigned_int_bitmask: u8,
    /// `PIPE_LOGICOP_*`. Desktop GL has real logic ops, so vrend only sets it on GLES.
    pub logicop_func: u8,
    pub logicop_enabled: bool,
    pub prim_is_points: bool,
    pub lower_left_origin: bool,
}

/// The `vs` arm of the union in `vrend_shader_key`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct VsKey {
    pub attrib_signed_int_bitmask: u32,
    pub attrib_unsigned_int_bitmask: u32,
    pub attrib_zyxw_bitmask: u32,
    pub fog_fixup_mask: u32,
}

/// The `gs` arm of the union in `vrend_shader_key`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct GsKey {
    pub emit_clip_distance: bool,
}

/// `struct vrend_shader_key`: everything outside the TGSI that changes the GLSL.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ShaderKey {
    pub out_generic_expected_mask: u64,
    pub out_texcoord_expected_mask: u64,
    pub in_generic_expected_mask: u64,
    pub in_texcoord_expected_mask: u64,
    pub in_patch_expected_mask: u64,
    pub force_invariant_inputs: [u32; 4],
    pub fs_info: FsInfo,
    /// The previous stage's `ShaderInfo::output_arrays`.
    pub in_arrays: Vec<IoArray>,
    pub fs: FsKey,
    pub vs: VsKey,
    pub gs: GsKey,
    /// Bit per sampler view.
    pub sampler_views_lower_swizzle_mask: u128,
    /// Bit per sampler view.
    pub sampler_views_emulated_rect_mask: u128,
    /// Four 3-bit `PIPE_SWIZZLE_*` (X, Y, Z, W, 0, 1), x in the low bits.
    pub tex_swizzle: [u16; MAX_SAMPLER_VIEWS],
    pub ssbo_binding_offset: u8,
    pub image_binding_offset: u8,
    /// `PIPE_FUNC_*`.
    pub alpha_test: u8,
    pub num_in_cull: u8,
    pub num_in_clip: u8,
    pub num_out_cull: u8,
    pub num_out_clip: u8,
    pub pstipple_enabled: bool,
    pub add_alpha_test: bool,
    pub color_two_side: bool,
    pub gs_present: bool,
    pub tcs_present: bool,
    pub tes_present: bool,
    pub flatshade: bool,
    pub require_input_arrays: bool,
    pub require_output_arrays: bool,
    pub use_pervertex_in: bool,
}

impl Default for ShaderKey {
    fn default() -> Self {
        ShaderKey {
            out_generic_expected_mask: 0,
            out_texcoord_expected_mask: 0,
            in_generic_expected_mask: 0,
            in_texcoord_expected_mask: 0,
            in_patch_expected_mask: 0,
            force_invariant_inputs: [0; 4],
            fs_info: FsInfo::default(),
            in_arrays: Vec::new(),
            fs: FsKey::default(),
            vs: VsKey::default(),
            gs: GsKey::default(),
            sampler_views_lower_swizzle_mask: 0,
            sampler_views_emulated_rect_mask: 0,
            tex_swizzle: [0; MAX_SAMPLER_VIEWS],
            ssbo_binding_offset: 0,
            image_binding_offset: 0,
            alpha_test: 0,
            num_in_cull: 0,
            num_in_clip: 0,
            num_out_cull: 0,
            num_out_clip: 0,
            pstipple_enabled: false,
            add_alpha_test: false,
            color_two_side: false,
            gs_present: false,
            tcs_present: false,
            tes_present: false,
            flatshade: false,
            require_input_arrays: false,
            require_output_arrays: false,
            use_pervertex_in: false,
        }
    }
}

impl ShaderKey {
    /// `vrend_shader_needs_alpha_func`: whether the shader reads `alpha_ref_val`.
    pub fn needs_alpha_func(&self) -> bool {
        // PIPE_FUNC_LESS..=PIPE_FUNC_GEQUAL
        self.add_alpha_test && (1..=6).contains(&self.alpha_test)
    }
}

/// `struct vrend_shader_cfg` without the GLES-only fields.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ShaderCfg {
    pub glsl_version: u32,
    pub max_draw_buffers: u32,
    pub max_shader_patch_varyings: u32,
    pub use_core_profile: bool,
    pub use_explicit_locations: bool,
    pub has_arrays_of_arrays: bool,
    pub has_gpu_shader5: bool,
    pub has_es31_compat: bool,
    pub has_conservative_depth: bool,
    pub use_integer: bool,
    pub has_dual_src_blend: bool,
    pub has_fbfetch_coherent: bool,
    pub has_cull_distance: bool,
    pub has_texture_shadow_lod: bool,
    pub has_vs_layer: bool,
    pub has_vs_viewport_index: bool,
}

impl Default for ShaderCfg {
    /// A GL 4.6 core profile without vendor extensions.
    fn default() -> Self {
        ShaderCfg {
            glsl_version: 460,
            max_draw_buffers: 8,
            max_shader_patch_varyings: 32,
            use_core_profile: true,
            use_explicit_locations: true,
            has_arrays_of_arrays: true,
            has_gpu_shader5: true,
            has_es31_compat: true,
            has_conservative_depth: true,
            use_integer: true,
            has_dual_src_blend: true,
            has_fbfetch_coherent: false,
            has_cull_distance: true,
            has_texture_shadow_lod: false,
            has_vs_layer: false,
            has_vs_viewport_index: false,
        }
    }
}

/// A sampler uniform and, for shadow samplers, the uniforms that emulate `GL_DEPTH_TEXTURE_MODE`/swizzle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SamplerName {
    pub index: u32,
    pub name: String,
    pub shadow_mask: Option<String>,
    pub shadow_add: Option<String>,
}

/// Result of a translation. The name lists are what `vrend_renderer.c` looks up when it links a program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Glsl {
    pub source: String,
    pub info: VariantInfo,
    /// vrend refreshes the selector's `vrend_shader_info` with every translated variant; this is that refresh.
    pub shader_info: ShaderInfo,
    /// In ascending index order, one per bit of `samplers_used_mask`.
    pub samplers: Vec<SamplerName>,
    /// `(constant buffer index, block name)`, ascending.
    pub ubos: Vec<(u32, String)>,
    /// `(slot, GL binding point)`. Bindings are written in the GLSL as `layout(binding=N)`.
    pub ssbos: Vec<(u32, u32)>,
    /// `(image index, uniform name)`, ascending.
    pub images: Vec<(u32, String)>,
    /// Name of the `uvec4[]` uniform with constant buffer 0, if the shader has one.
    pub consts: Option<String>,
    /// Whether the shader declares the `VirglBlock` uniform block (`struct sysval_uniform_block`).
    pub uses_virgl_block: bool,
}
