//! Capability sets 1 (virgl) and 2 (virgl2), laid out as `struct virgl_caps_v1/v2`.
//!
//! Ported from virglrenderer (src/vrend/vrend_renderer.c), Copyright (C) 2014 Red Hat Inc., MIT licence.

use crate::formats::{Formats, desc, fmt};
use crate::gl;
use gl::types::{GLenum, GLint, GLuint};
use std::collections::HashSet;

pub const MAX_SAMPLERS: u32 = 32;
pub const MAX_SSBO: u32 = 32;
pub const MAX_IMAGES: u32 = 32;

pub fn get_int(what: GLenum) -> i32 {
    let mut v: GLint = 0;
    // SAFETY: only used with single-value parameters; a context is current.
    unsafe { gl::GetIntegerv(what, &mut v) };
    v
}

fn get_uint(what: GLenum) -> u32 {
    get_int(what).max(0) as u32
}

fn get_range(what: GLenum) -> [f32; 2] {
    let mut v = [0f32; 2];
    // SAFETY: only used with parameters of at most two values.
    unsafe { gl::GetFloatv(what, v.as_mut_ptr()) };
    v
}

fn get_indexed(what: GLenum, i: u32) -> u32 {
    let mut v: GLint = 0;
    // SAFETY: single-value indexed parameter.
    unsafe { gl::GetIntegeri_v(what, i, &mut v) };
    v.max(0) as u32
}

/// What the host can do beyond GL 4.5, plus the limits that guest input is checked against.
pub struct Limits {
    pub extensions: HashSet<String>,
    pub renderer: String,
    pub glsl_level: u32,
    pub max_2d: u32,
    pub max_3d: u32,
    pub max_cube: u32,
    pub max_layers: u32,
    pub max_samples: u32,
    pub max_viewports: u32,
    pub max_draw_buffers: u32,
    pub max_attribs: u32,
    pub max_attrib_stride: u32,
    pub max_ubo_size: u32,
    pub max_tbo_size: u32,
    pub max_patch_varyings: u32,
    pub max_patch_vertices: u32,
    pub max_ubo_bindings: u32,
    pub max_texture_units: u32,
    pub max_image_units: u32,
    pub max_abo_bindings: u32,
    pub max_ssbo_bindings: u32,
    pub max_clip_distances: u32,
    pub max_aniso: f32,
    pub ubo_align: u32,
    pub ssbo_align: u32,
    pub tbo_align: u32,
    pub gl_minor: i32,
}

impl Limits {
    pub fn query() -> Self {
        let n = get_uint(gl::NUM_EXTENSIONS);
        let extensions = (0..n)
            // SAFETY: index below NUM_EXTENSIONS.
            .map(|i| unsafe { cstr(gl::GetStringi(gl::EXTENSIONS, i)) })
            .collect::<HashSet<_>>();
        // Lets the test harness try a lower or higher feature level than the default.
        let glsl_level = std::env::var("VIRGL_GLSL_LEVEL").ok().and_then(|v| v.parse().ok()).unwrap_or(GLSL_LEVEL);
        let mut aniso = [1f32; 2];
        // SAFETY: core in 4.6 and an extension everywhere else; an error leaves the default.
        unsafe { gl::GetFloatv(gl::MAX_TEXTURE_MAX_ANISOTROPY, aniso.as_mut_ptr()) };
        Limits {
            // SAFETY: valid string name.
            renderer: unsafe { cstr(gl::GetString(gl::RENDERER)) },
            glsl_level,
            max_2d: get_uint(gl::MAX_TEXTURE_SIZE),
            max_3d: get_uint(gl::MAX_3D_TEXTURE_SIZE),
            max_cube: get_uint(gl::MAX_CUBE_MAP_TEXTURE_SIZE),
            max_layers: get_uint(gl::MAX_ARRAY_TEXTURE_LAYERS),
            max_samples: get_uint(gl::MAX_SAMPLES),
            max_viewports: get_uint(gl::MAX_VIEWPORTS).min(16),
            max_draw_buffers: get_uint(gl::MAX_DRAW_BUFFERS).min(8),
            max_attribs: get_uint(gl::MAX_VERTEX_ATTRIBS).min(32),
            max_attrib_stride: get_uint(gl::MAX_VERTEX_ATTRIB_STRIDE),
            max_ubo_size: get_uint(gl::MAX_UNIFORM_BLOCK_SIZE),
            max_tbo_size: get_uint(gl::MAX_TEXTURE_BUFFER_SIZE),
            max_patch_varyings: get_uint(gl::MAX_TESS_PATCH_COMPONENTS) / 4,
            max_patch_vertices: get_uint(gl::MAX_PATCH_VERTICES),
            max_ubo_bindings: get_uint(gl::MAX_UNIFORM_BUFFER_BINDINGS),
            max_texture_units: get_uint(gl::MAX_COMBINED_TEXTURE_IMAGE_UNITS),
            max_image_units: get_uint(gl::MAX_IMAGE_UNITS),
            max_abo_bindings: get_uint(gl::MAX_ATOMIC_COUNTER_BUFFER_BINDINGS),
            max_ssbo_bindings: get_uint(gl::MAX_SHADER_STORAGE_BUFFER_BINDINGS),
            max_clip_distances: get_uint(gl::MAX_CLIP_DISTANCES).min(8),
            max_aniso: aniso[0].clamp(1.0, 16.0),
            ubo_align: get_uint(gl::UNIFORM_BUFFER_OFFSET_ALIGNMENT).max(1),
            ssbo_align: get_uint(gl::SHADER_STORAGE_BUFFER_OFFSET_ALIGNMENT).max(1),
            tbo_align: get_uint(gl::TEXTURE_BUFFER_OFFSET_ALIGNMENT).max(1),
            gl_minor: get_int(gl::MINOR_VERSION),
            extensions,
        }
    }

    pub fn has(&self, ext: &str) -> bool {
        self.extensions.contains(ext)
    }
}

/// Feature level offered to the guest. Mesa 26.3 reports OpenGL 4.2 with it.
const GLSL_LEVEL: u32 = 450;

/// # Safety
/// `p` is null or a NUL-terminated string.
pub unsafe fn cstr(p: *const u8) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: the caller's contract.
    unsafe { std::ffi::CStr::from_ptr(p.cast()) }.to_string_lossy().into_owned()
}

type Mask = [u32; 16];

fn set(mask: &mut Mask, format: u32) {
    mask[format as usize / 32] |= 1 << (format % 32);
}

/// Appends dwords in declaration order.
#[derive(Default)]
struct Out(Vec<u32>);

impl Out {
    fn u(&mut self, v: u32) {
        self.0.push(v);
    }
    fn f(&mut self, v: f32) {
        self.0.push(v.to_bits());
    }
    fn all(&mut self, v: &[u32]) {
        self.0.extend_from_slice(v);
    }
    fn range(&mut self, what: GLenum) {
        let r = get_range(what);
        self.f(r[0]);
        self.f(r[1]);
    }
}

fn formats_for_vertices() -> Mask {
    let mut m = Mask::default();
    // The guest only looks at this one; every other vertex format is taken for granted.
    set(&mut m, fmt::R11G11B10_FLOAT);
    m
}

fn v1(l: &Limits, formats: &Formats, max_version: u32, max_samples: u32) -> Out {
    let glsl = l.glsl_level;
    let (mut sampler, mut render, zs) = (Mask::default(), Mask::default(), Mask::default());
    for f in formats.iter() {
        if f.sample {
            set(&mut sampler, f.format);
        }
        if f.render {
            set(&mut render, f.format);
        }
    }
    // Stencil views of packed depth/stencil textures (ARB_stencil_texturing).
    for f in [fmt::X24S8_UINT, fmt::S8X24_UINT, fmt::X32_S8X24_UINT] {
        set(&mut sampler, f);
    }

    let bit = |on: bool, n: u32| u32::from(on) << n;
    let bset = [
        (true, 0),        // indep_blend_enable
        (true, 1),        // indep_blend_func
        (true, 2),        // cube_map_array
        (l.has("GL_ARB_shader_stencil_export"), 3),
        (true, 4),        // conditional_render
        (true, 5),        // start_instance
        (true, 6),        // primitive_restart
        (true, 7),        // blend_eq_sep
        (true, 8),        // instanceid
        (true, 9),        // vertex_element_instance_divisor
        (true, 10),       // seamless_cube_map
        (true, 11),       // occlusion_query
        (true, 12),       // timer_query
        (true, 13),       // streamout_pause_resume
        (true, 14),       // texture_multisample
        (true, 15),       // fragment_coord_conventions
        (true, 16),       // depth_clip_disable
        (l.has("GL_ARB_seamless_cubemap_per_texture") || l.has("GL_AMD_seamless_cubemap_per_texture"), 17),
        (true, 18),       // ubo
        (true, 21),       // mirror_clamp
        (true, 22),       // texture_query_lod
        (glsl >= 400, 23), // fp64
        (glsl >= 400, 24), // tessellation
        (glsl >= 400, 25), // indirect draw
        (glsl >= 400, 26), // sample shading
        (true, 27),       // cull distance
        (true, 28),       // conditional_render_inverted
        (true, 29),       // derivative_control
        (l.gl_minor >= 6 || l.has("GL_ARB_polygon_offset_clamp"), 30),
        (l.gl_minor >= 6 || l.has("GL_ARB_transform_feedback_overflow_query"), 31),
    ]
    .into_iter()
    .fold(0, |acc, (on, n)| acc | bit(on, n));

    // Points to triangle fans, the adjacency primitives, and patches. Quads and polygons do not exist in core GL.
    let prim_mask = 0x7f | 0xf << 10 | bit(glsl >= 400, 14);

    let mut o = Out::default();
    o.u(max_version);
    o.all(&sampler);
    o.all(&render);
    o.all(&zs);
    o.all(&formats_for_vertices());
    o.u(bset);
    o.u(glsl);
    o.u(l.max_layers);
    o.u(get_uint(gl::MAX_TRANSFORM_FEEDBACK_BUFFERS).min(4));
    o.u(get_uint(gl::MAX_DUAL_SOURCE_DRAW_BUFFERS));
    o.u(l.max_draw_buffers);
    o.u(max_samples);
    o.u(prim_mask);
    o.u(l.max_tbo_size);
    o.u(get_uint(gl::MAX_VERTEX_UNIFORM_BLOCKS).min(32));
    o.u(l.max_viewports);
    o.u(4); // max_texture_gather_components
    o
}

/// Sample positions for 2, 4, 8 and 16 samples, a byte each: x in the high nibble, y in the low one.
fn sample_locations(max_samples: u32) -> [u32; 8] {
    let mut out = [0u32; 8];
    for (samples, first) in [(2u32, 0usize), (4, 1), (8, 2), (16, 4)] {
        if samples > max_samples {
            break;
        }
        // SAFETY: objects of our own, deleted below.
        unsafe {
            let (mut tex, mut fb): (GLuint, GLuint) = (0, 0);
            gl::CreateTextures(gl::TEXTURE_2D_MULTISAMPLE, 1, &mut tex);
            gl::TextureStorage2DMultisample(tex, samples as i32, gl::RGBA8, 16, 16, gl::TRUE);
            gl::CreateFramebuffers(1, &mut fb);
            gl::NamedFramebufferTexture(fb, gl::COLOR_ATTACHMENT0, tex, 0);
            gl::BindFramebuffer(gl::FRAMEBUFFER, fb);
            for i in 0..samples as usize {
                let mut p = [0f32; 2];
                gl::GetMultisamplefv(gl::SAMPLE_POSITION, i as u32, p.as_mut_ptr());
                let q = |v: f32| (v * 16.0).clamp(0.0, 15.0) as u32;
                out[first + i / 4] |= (q(p[0]) << 4 | q(p[1])) << (8 * (i % 4));
            }
            gl::BindFramebuffer(gl::FRAMEBUFFER, 0);
            gl::DeleteFramebuffers(1, &fb);
            gl::DeleteTextures(1, &tex);
        }
    }
    out
}

fn v2(l: &Limits, formats: &Formats) -> Out {
    let glsl = l.glsl_level;
    let compute = glsl >= 430;
    let atomics = glsl >= 420;
    // 16 is the most the sample position table can describe.
    let max_samples = l.max_samples.min(16);
    let mut o = v1(l, formats, 2, max_samples);

    o.range(0x846D); // GL_ALIASED_POINT_SIZE_RANGE, absent from the core profile's registry entry
    o.range(gl::POINT_SIZE_RANGE);
    o.range(gl::ALIASED_LINE_WIDTH_RANGE);
    o.range(gl::SMOOTH_LINE_WIDTH_RANGE);
    o.f(get_range(gl::MAX_TEXTURE_LOD_BIAS)[0]);
    o.u(get_uint(gl::MAX_GEOMETRY_OUTPUT_VERTICES));
    o.u(get_uint(gl::MAX_GEOMETRY_TOTAL_OUTPUT_COMPONENTS));
    o.u(get_uint(gl::MAX_VERTEX_OUTPUT_COMPONENTS) / 4);
    o.u(l.max_attribs);
    o.u(l.max_patch_varyings);
    for p in [
        gl::MIN_PROGRAM_TEXEL_OFFSET,
        gl::MAX_PROGRAM_TEXEL_OFFSET,
        gl::MIN_PROGRAM_TEXTURE_GATHER_OFFSET,
        gl::MAX_PROGRAM_TEXTURE_GATHER_OFFSET,
    ] {
        o.u(get_int(p) as u32);
    }
    o.u(l.tbo_align);
    o.u(l.ubo_align);
    o.u(l.ssbo_align);

    let on = |c: bool, n: u32| u32::from(c) << n;
    o.u(on(true, 0) // TGSI invariant
        | on(true, 1) // texture view
        | on(true, 2) // set min samples
        | on(true, 3) // copy image
        | on(true, 4) // TGSI precise
        | on(true, 5) // textureSamples()
        | on(glsl >= 420, 6) // memory barrier
        | on(compute, 7)
        | on(true, 8) // framebuffer without attachments
        | on(true, 9) // robust buffer access
        | on(true, 12) // texture barrier
        | on(true, 13) // TGSI components
        | on(true, 14) // guest may init log
        | on(true, 15) // sRGB write control
        | on(true, 16) // query buffer objects
        | on(true, 17) // transfer3d in the command stream
        | on(true, 18) // mixed colour formats in a framebuffer
        | on(true, 20) // command args binding
        | on(glsl >= 400, 21) // multi draw indirect
        | on(glsl >= 400 && l.gl_minor >= 6, 22) // indirect parameters
        | on(true, 23) // transform feedback 3
        | on(true, 25) // indirect input addressing
        | on(true, 26) // copy transfer
        | on(true, 27) // clip halfz
        | on(true, 30)); // clear texture
    o.all(&sample_locations(max_samples));
    o.u(l.max_attrib_stride);

    let stage = |on: bool, p: GLenum, max: u32| if on { get_uint(p).min(max) } else { 0 };
    let ssbos = [
        gl::MAX_VERTEX_SHADER_STORAGE_BLOCKS,
        gl::MAX_FRAGMENT_SHADER_STORAGE_BLOCKS,
        gl::MAX_GEOMETRY_SHADER_STORAGE_BLOCKS,
        gl::MAX_TESS_CONTROL_SHADER_STORAGE_BLOCKS,
        gl::MAX_TESS_EVALUATION_SHADER_STORAGE_BLOCKS,
        gl::MAX_COMPUTE_SHADER_STORAGE_BLOCKS,
    ]
    .map(|p| stage(compute, p, MAX_SSBO));
    o.u(ssbos[1]);
    o.u(ssbos[0]);
    o.u(stage(atomics, gl::MAX_FRAGMENT_IMAGE_UNIFORMS, MAX_IMAGES));
    o.u(stage(atomics, gl::MAX_VERTEX_IMAGE_UNIFORMS, MAX_IMAGES));
    o.u(stage(atomics, gl::MAX_IMAGE_SAMPLES, 16));
    if compute {
        o.u(get_uint(gl::MAX_COMPUTE_WORK_GROUP_INVOCATIONS));
        o.u(get_uint(gl::MAX_COMPUTE_SHARED_MEMORY_SIZE));
        (0..3).for_each(|i| o.u(get_indexed(gl::MAX_COMPUTE_WORK_GROUP_COUNT, i)));
        (0..3).for_each(|i| o.u(get_indexed(gl::MAX_COMPUTE_WORK_GROUP_SIZE, i)));
    } else {
        o.all(&[0; 8]);
    }
    o.u(l.max_2d);
    o.u(l.max_3d);
    o.u(l.max_cube);
    o.u(stage(compute, gl::MAX_COMBINED_SHADER_STORAGE_BLOCKS, MAX_SSBO));
    for p in [
        gl::MAX_VERTEX_ATOMIC_COUNTERS,
        gl::MAX_FRAGMENT_ATOMIC_COUNTERS,
        gl::MAX_GEOMETRY_ATOMIC_COUNTERS,
        gl::MAX_TESS_CONTROL_ATOMIC_COUNTERS,
        gl::MAX_TESS_EVALUATION_ATOMIC_COUNTERS,
        gl::MAX_COMPUTE_ATOMIC_COUNTERS,
        gl::MAX_VERTEX_ATOMIC_COUNTER_BUFFERS,
        gl::MAX_FRAGMENT_ATOMIC_COUNTER_BUFFERS,
        gl::MAX_GEOMETRY_ATOMIC_COUNTER_BUFFERS,
        gl::MAX_TESS_CONTROL_ATOMIC_COUNTER_BUFFERS,
        gl::MAX_TESS_EVALUATION_ATOMIC_COUNTER_BUFFERS,
        gl::MAX_COMPUTE_ATOMIC_COUNTER_BUFFERS,
        gl::MAX_COMBINED_ATOMIC_COUNTERS,
        gl::MAX_COMBINED_ATOMIC_COUNTER_BUFFERS,
    ] {
        o.u(stage(atomics, p, u32::MAX));
    }
    o.u(23); // host_feature_check_version

    let (mut readback, mut multisample, mut scanout) = (Mask::default(), Mask::default(), Mask::default());
    set(&mut multisample, fmt::NONE);
    for f in formats.iter() {
        set(&mut readback, f.format);
        if f.multisample {
            set(&mut multisample, f.format);
        }
        if f.render && desc(f.format).is_some_and(|d| d.block_bytes == 4 && !d.is_zs() && !d.is_int()) {
            set(&mut scanout, f.format);
        }
    }
    o.all(&readback);
    o.all(&scanout);
    let vidmem = if l.has("GL_NVX_gpu_memory_info") {
        get_uint(gl::GPU_MEMORY_INFO_DEDICATED_VIDMEM_NVX) / 1024
    } else {
        0
    };
    o.u(on(vidmem != 0, 2) // video memory
        | on(vidmem != 0, 3) // memory info
        | on(true, 4) // string marker
        | on(true, 7) // copy transfer in both directions
        | on(l.has("GL_ARB_shader_viewport_layer_array") || l.has("GL_AMD_vertex_shader_layer"), 11)
        | on(l.has("GL_ARB_shader_viewport_layer_array") || l.has("GL_AMD_vertex_shader_viewport_index"), 12)
        | on(l.gl_minor >= 6 || l.has("GL_ARB_pipeline_statistics_query"), 13)
        | on(l.gl_minor >= 6 || l.has("GL_ARB_shader_draw_parameters"), 14)
        | on(l.gl_minor >= 6 || l.has("GL_ARB_shader_group_vote"), 15)
        | on(true, 16) // mirror clamp to edge
        | on(l.has("GL_EXT_texture_mirror_clamp"), 17));
    o.u(vidmem);
    let mut name = [0u8; 64];
    let n = l.renderer.len().min(63);
    name[..n].copy_from_slice(&l.renderer.as_bytes()[..n]);
    name.as_chunks::<4>().0.iter().for_each(|c| o.u(u32::from_le_bytes([c[0], c[1], c[2], c[3]])));
    o.f(l.max_aniso);
    o.u(MAX_SAMPLERS);
    o.all(&multisample);
    for p in [
        gl::MAX_VERTEX_UNIFORM_COMPONENTS,
        gl::MAX_FRAGMENT_UNIFORM_COMPONENTS,
        gl::MAX_GEOMETRY_UNIFORM_COMPONENTS,
        gl::MAX_TESS_CONTROL_UNIFORM_COMPONENTS,
        gl::MAX_TESS_EVALUATION_UNIFORM_COMPONENTS,
        gl::MAX_COMPUTE_UNIFORM_COMPONENTS,
    ] {
        o.u(get_uint(p) * 4);
    }
    o.u(0); // num_video_caps
    o.all(&[0; 32 * 4]);
    o.u(l.max_ubo_size);
    o.u(get_uint(gl::MAX_TESS_CONTROL_TOTAL_OUTPUT_COMPONENTS) / 4);
    o.u(get_uint(gl::MAX_TESS_EVALUATION_OUTPUT_COMPONENTS) / 4);
    o.all(&ssbos);
    o
}

/// Both capsets as bytes, `[v1, v2]`.
pub fn build(l: &Limits, formats: &Formats) -> [Vec<u8>; 2] {
    let bytes = |o: Out| o.0.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
    [bytes(v1(l, formats, 1, l.max_samples.min(16))), bytes(v2(l, formats))]
}
