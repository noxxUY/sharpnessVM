//! Format descriptions and their GL counterparts. The GL table and the view classes are ported from virglrenderer
//! (src/vrend/vrend_formats.c), Copyright (C) 2014 Red Hat Inc., MIT licence.

mod table;

use crate::gl;
use gl::types::{GLenum, GLint, GLuint};
pub use table::{DESCS, fmt};

pub const FORMAT_MAX: usize = 482;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Colorspace {
    Rgb,
    Srgb,
    Zs,
    Yuv,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Void,
    Unsigned,
    Signed,
    Float,
    Fixed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    Plain,
    Other,
    Subsampled,
    Planar,
    Compressed,
}

#[derive(Clone, Copy, Debug)]
pub struct Channel {
    pub kind: Kind,
    pub bits: u8,
    pub normalized: bool,
    pub pure_int: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Desc {
    pub format: u32,
    pub name: &'static str,
    pub block_w: u32,
    pub block_h: u32,
    pub block_bytes: u32,
    pub layout: Layout,
    pub nr_channels: u8,
    pub channels: [Channel; 4],
    pub swizzle: [u8; 4],
    pub colorspace: Colorspace,
}

const NC: Channel = c(Kind::Void, 0, false, false);

const fn c(kind: Kind, bits: u8, normalized: bool, pure_int: bool) -> Channel {
    Channel { kind, bits, normalized, pure_int }
}

#[allow(clippy::too_many_arguments)]
const fn f(
    format: u32,
    name: &'static str,
    block_w: u32,
    block_h: u32,
    block_bytes: u32,
    layout: Layout,
    nr_channels: u8,
    channels: [Channel; 4],
    swizzle: [u8; 4],
    colorspace: Colorspace,
) -> Desc {
    Desc { format, name, block_w, block_h, block_bytes, layout, nr_channels, channels, swizzle, colorspace }
}

impl Desc {
    pub fn is_compressed(&self) -> bool {
        self.layout == Layout::Compressed
    }
    pub fn is_srgb(&self) -> bool {
        self.colorspace == Colorspace::Srgb
    }
    pub fn is_zs(&self) -> bool {
        self.colorspace == Colorspace::Zs
    }
    pub fn has_depth(&self) -> bool {
        self.is_zs() && self.swizzle[0] != 6
    }
    pub fn has_stencil(&self) -> bool {
        self.is_zs() && self.swizzle[1] != 6
    }
    fn pure(&self, kind: Kind) -> bool {
        !self.is_zs() && self.channels.iter().any(|c| c.pure_int && c.kind == kind)
    }
    pub fn is_uint(&self) -> bool {
        self.pure(Kind::Unsigned)
    }
    pub fn is_sint(&self) -> bool {
        self.pure(Kind::Signed)
    }
    pub fn is_int(&self) -> bool {
        self.is_uint() || self.is_sint()
    }
    pub fn has_alpha(&self) -> bool {
        !self.is_zs() && self.swizzle[3] < 4
    }
    pub fn blocks(&self, w: u32, h: u32) -> (u32, u32) {
        (w.div_ceil(self.block_w.max(1)), h.div_ceil(self.block_h.max(1)))
    }
}

/// Swizzle codes as in `enum pipe_swizzle`.
type Swizzle = [u8; 4];
pub const NO: Swizzle = [0, 1, 2, 3];
const RRR1: Swizzle = [0, 0, 0, 5];
const RGB1: Swizzle = [0, 1, 2, 5];
const OOOR: Swizzle = [4, 4, 4, 0];

const VC_RGTC1_RED: u16 = 1000;
const VC_RGTC2_RG: u16 = 1001;
const VC_BPTC_UNORM: u16 = 1002;
const VC_BPTC_FLOAT: u16 = 1003;
const VC_DXT1_RGB: u16 = 1004;
const VC_DXT1_RGBA: u16 = 1005;
const VC_DXT3_RGBA: u16 = 1006;
const VC_DXT5_RGBA: u16 = 1007;

#[derive(Clone, Copy, Debug)]
pub struct GlFormat {
    pub format: u32,
    pub internal: GLenum,
    pub glformat: GLenum,
    pub gltype: GLenum,
    /// Applied on top of the sampler view's own swizzle.
    pub swizzle: Swizzle,
    /// GL texture view compatibility class; 0 = only with itself.
    pub view_class: u16,
    pub sample: bool,
    pub render: bool,
    pub multisample: bool,
    pub rect: bool,
}

const fn g(format: u32, internal: GLenum, glformat: GLenum, gltype: GLenum, swizzle: Swizzle, view_class: u16) -> GlFormat {
    GlFormat {
        format,
        internal,
        glformat,
        gltype,
        swizzle,
        view_class,
        sample: false,
        render: false,
        multisample: false,
        rect: false,
    }
}

#[rustfmt::skip]
const GL_FORMATS: &[GlFormat] = &[
    // base_rgba_formats
    g(fmt::R8G8B8X8_UNORM, gl::RGBA8, gl::RGBA, gl::UNSIGNED_BYTE, RGB1, 32),
    g(fmt::R8G8B8A8_UNORM, gl::RGBA8, gl::RGBA, gl::UNSIGNED_BYTE, NO, 32),
    g(fmt::A8R8G8B8_UNORM, gl::RGBA8, gl::BGRA, gl::UNSIGNED_INT_8_8_8_8, NO, 32),
    g(fmt::X8R8G8B8_UNORM, gl::RGBA8, gl::BGRA, gl::UNSIGNED_INT_8_8_8_8, NO, 32),
    g(fmt::A8B8G8R8_UNORM, gl::RGBA8, gl::RGBA, gl::UNSIGNED_INT_8_8_8_8, NO, 32),
    g(fmt::B4G4R4X4_UNORM, gl::RGBA4, gl::BGRA, gl::UNSIGNED_SHORT_4_4_4_4_REV, RGB1, 0),
    g(fmt::A4B4G4R4_UNORM, gl::RGBA4, gl::RGBA, gl::UNSIGNED_SHORT_4_4_4_4, NO, 0),
    g(fmt::B5G5R5X1_UNORM, gl::RGB5_A1, gl::BGRA, gl::UNSIGNED_SHORT_1_5_5_5_REV, RGB1, 0),
    g(fmt::B5G6R5_UNORM, gl::RGB565, gl::RGB, gl::UNSIGNED_SHORT_5_6_5, NO, 0),
    g(fmt::B2G3R3_UNORM, gl::R3_G3_B2, gl::RGB, gl::UNSIGNED_BYTE_3_3_2, NO, 0),
    g(fmt::R16G16B16X16_UNORM, gl::RGBA16, gl::RGBA, gl::UNSIGNED_SHORT, RGB1, 64),
    g(fmt::R16G16B16A16_UNORM, gl::RGBA16, gl::RGBA, gl::UNSIGNED_SHORT, NO, 64),
    // base_depth_formats
    g(fmt::Z16_UNORM, gl::DEPTH_COMPONENT16, gl::DEPTH_COMPONENT, gl::UNSIGNED_SHORT, NO, 0),
    g(fmt::S8_UINT_Z24_UNORM, gl::DEPTH24_STENCIL8, gl::DEPTH_STENCIL, gl::UNSIGNED_INT_24_8, NO, 0),
    g(fmt::Z24X8_UNORM, gl::DEPTH_COMPONENT24, gl::DEPTH_COMPONENT, gl::UNSIGNED_INT, NO, 0),
    g(fmt::Z32_FLOAT, gl::DEPTH_COMPONENT32F, gl::DEPTH_COMPONENT, gl::FLOAT, NO, 0),
    g(fmt::Z32_FLOAT_S8X24_UINT, gl::DEPTH32F_STENCIL8, gl::DEPTH_STENCIL, gl::FLOAT_32_UNSIGNED_INT_24_8_REV, NO, 0),
    // float_base_formats
    g(fmt::R16G16B16A16_FLOAT, gl::RGBA16F, gl::RGBA, gl::HALF_FLOAT, NO, 64),
    g(fmt::R32G32B32A32_FLOAT, gl::RGBA32F, gl::RGBA, gl::FLOAT, NO, 128),
    // la_formats_fallback
    g(fmt::A8_UNORM, gl::R8, gl::RED, gl::UNSIGNED_BYTE, OOOR, 0),
    g(fmt::L8_UNORM, gl::R8, gl::RED, gl::UNSIGNED_BYTE, RRR1, 0),
    g(fmt::A16_UNORM, gl::R16, gl::RED, gl::UNSIGNED_SHORT, OOOR, 0),
    g(fmt::L16_UNORM, gl::R16, gl::RED, gl::UNSIGNED_SHORT, RRR1, 0),
    g(fmt::A8_UINT, gl::R8UI, gl::RED_INTEGER, gl::UNSIGNED_BYTE, OOOR, 0),
    g(fmt::L8_UINT, gl::R8UI, gl::RED_INTEGER, gl::UNSIGNED_BYTE, RRR1, 0),
    g(fmt::A8_SINT, gl::R8I, gl::RED_INTEGER, gl::BYTE, OOOR, 0),
    g(fmt::L8_SINT, gl::R8I, gl::RED_INTEGER, gl::BYTE, RRR1, 0),
    g(fmt::A16_UINT, gl::R16UI, gl::RED_INTEGER, gl::UNSIGNED_SHORT, OOOR, 0),
    g(fmt::L16_UINT, gl::R16UI, gl::RED_INTEGER, gl::UNSIGNED_SHORT, RRR1, 0),
    g(fmt::A16_SINT, gl::R16I, gl::RED_INTEGER, gl::SHORT, OOOR, 0),
    g(fmt::L16_SINT, gl::R16I, gl::RED_INTEGER, gl::SHORT, RRR1, 0),
    g(fmt::A32_UINT, gl::R32UI, gl::RED_INTEGER, gl::UNSIGNED_INT, OOOR, 0),
    g(fmt::L32_UINT, gl::R32UI, gl::RED_INTEGER, gl::UNSIGNED_INT, RRR1, 0),
    g(fmt::A32_SINT, gl::R32I, gl::RED_INTEGER, gl::INT, OOOR, 0),
    g(fmt::L32_SINT, gl::R32I, gl::RED_INTEGER, gl::INT, RRR1, 0),
    g(fmt::L16_FLOAT, gl::R16F, gl::RED, gl::HALF_FLOAT, RRR1, 0),
    g(fmt::L32_FLOAT, gl::R32F, gl::RED, gl::FLOAT, RRR1, 0),
    // float_3comp_formats
    g(fmt::R16G16B16X16_FLOAT, gl::RGBA16F, gl::RGBA, gl::HALF_FLOAT, RGB1, 64),
    g(fmt::R32G32B32_FLOAT, gl::RGB32F, gl::RGB, gl::FLOAT, NO, 96),
    // integer_base_formats
    g(fmt::R8G8B8A8_UINT, gl::RGBA8UI, gl::RGBA_INTEGER, gl::UNSIGNED_BYTE, NO, 32),
    g(fmt::R8G8B8A8_SINT, gl::RGBA8I, gl::RGBA_INTEGER, gl::BYTE, NO, 32),
    g(fmt::R16G16B16A16_UINT, gl::RGBA16UI, gl::RGBA_INTEGER, gl::UNSIGNED_SHORT, NO, 64),
    g(fmt::R16G16B16A16_SINT, gl::RGBA16I, gl::RGBA_INTEGER, gl::SHORT, NO, 64),
    g(fmt::R32G32B32A32_UINT, gl::RGBA32UI, gl::RGBA_INTEGER, gl::UNSIGNED_INT, NO, 128),
    g(fmt::R32G32B32A32_SINT, gl::RGBA32I, gl::RGBA_INTEGER, gl::INT, NO, 128),
    // integer_3comp_formats
    g(fmt::R8G8B8X8_UINT, gl::RGBA8UI, gl::RGBA_INTEGER, gl::UNSIGNED_BYTE, RGB1, 32),
    g(fmt::R8G8B8X8_SINT, gl::RGBA8I, gl::RGBA_INTEGER, gl::BYTE, RGB1, 32),
    g(fmt::R16G16B16X16_UINT, gl::RGBA16UI, gl::RGBA_INTEGER, gl::UNSIGNED_SHORT, RGB1, 64),
    g(fmt::R16G16B16X16_SINT, gl::RGBA16I, gl::RGBA_INTEGER, gl::SHORT, RGB1, 64),
    g(fmt::R32G32B32_UINT, gl::RGB32UI, gl::RGB_INTEGER, gl::UNSIGNED_INT, NO, 96),
    g(fmt::R32G32B32_SINT, gl::RGB32I, gl::RGB_INTEGER, gl::INT, NO, 96),
    // rg_base_formats
    g(fmt::R8_UNORM, gl::R8, gl::RED, gl::UNSIGNED_BYTE, NO, 8),
    g(fmt::R8G8_UNORM, gl::RG8, gl::RG, gl::UNSIGNED_BYTE, NO, 16),
    g(fmt::R16_UNORM, gl::R16, gl::RED, gl::UNSIGNED_SHORT, NO, 16),
    g(fmt::R16G16_UNORM, gl::RG16, gl::RG, gl::UNSIGNED_SHORT, NO, 32),
    // integer_rg_formats
    g(fmt::R8_UINT, gl::R8UI, gl::RED_INTEGER, gl::UNSIGNED_BYTE, NO, 8),
    g(fmt::R8G8_UINT, gl::RG8UI, gl::RG_INTEGER, gl::UNSIGNED_BYTE, NO, 16),
    g(fmt::R8_SINT, gl::R8I, gl::RED_INTEGER, gl::BYTE, NO, 8),
    g(fmt::R8G8_SINT, gl::RG8I, gl::RG_INTEGER, gl::BYTE, NO, 16),
    g(fmt::R16_UINT, gl::R16UI, gl::RED_INTEGER, gl::UNSIGNED_SHORT, NO, 16),
    g(fmt::R16G16_UINT, gl::RG16UI, gl::RG_INTEGER, gl::UNSIGNED_SHORT, NO, 32),
    g(fmt::R16_SINT, gl::R16I, gl::RED_INTEGER, gl::SHORT, NO, 16),
    g(fmt::R16G16_SINT, gl::RG16I, gl::RG_INTEGER, gl::SHORT, NO, 32),
    g(fmt::R32_UINT, gl::R32UI, gl::RED_INTEGER, gl::UNSIGNED_INT, NO, 32),
    g(fmt::R32G32_UINT, gl::RG32UI, gl::RG_INTEGER, gl::UNSIGNED_INT, NO, 64),
    g(fmt::R32_SINT, gl::R32I, gl::RED_INTEGER, gl::INT, NO, 32),
    g(fmt::R32G32_SINT, gl::RG32I, gl::RG_INTEGER, gl::INT, NO, 64),
    // float_rg_formats
    g(fmt::R16_FLOAT, gl::R16F, gl::RED, gl::HALF_FLOAT, NO, 16),
    g(fmt::R16G16_FLOAT, gl::RG16F, gl::RG, gl::HALF_FLOAT, NO, 32),
    g(fmt::R32_FLOAT, gl::R32F, gl::RED, gl::FLOAT, NO, 32),
    g(fmt::R32G32_FLOAT, gl::RG32F, gl::RG, gl::FLOAT, NO, 64),
    // snorm_formats
    g(fmt::R8_SNORM, gl::R8_SNORM, gl::RED, gl::BYTE, NO, 8),
    g(fmt::R8G8_SNORM, gl::RG8_SNORM, gl::RG, gl::BYTE, NO, 16),
    g(fmt::R8G8B8A8_SNORM, gl::RGBA8_SNORM, gl::RGBA, gl::BYTE, NO, 32),
    g(fmt::R8G8B8X8_SNORM, gl::RGBA8_SNORM, gl::RGBA, gl::BYTE, RGB1, 32),
    g(fmt::R16_SNORM, gl::R16_SNORM, gl::RED, gl::SHORT, NO, 16),
    g(fmt::R16G16_SNORM, gl::RG16_SNORM, gl::RG, gl::SHORT, NO, 32),
    g(fmt::R16G16B16A16_SNORM, gl::RGBA16_SNORM, gl::RGBA, gl::SHORT, NO, 64),
    g(fmt::R16G16B16X16_SNORM, gl::RGBA16_SNORM, gl::RGBA, gl::SHORT, RGB1, 64),
    // snorm_la_formats
    g(fmt::L8_SNORM, gl::R8_SNORM, gl::RED, gl::BYTE, RRR1, 0),
    g(fmt::L16_SNORM, gl::R16_SNORM, gl::RED, gl::SHORT, RRR1, 0),
    // dxtn_formats
    g(fmt::DXT1_RGB, gl::COMPRESSED_RGB_S3TC_DXT1_EXT, gl::RGB, gl::UNSIGNED_BYTE, NO, VC_DXT1_RGB),
    g(fmt::DXT1_RGBA, gl::COMPRESSED_RGBA_S3TC_DXT1_EXT, gl::RGBA, gl::UNSIGNED_BYTE, NO, VC_DXT1_RGBA),
    g(fmt::DXT3_RGBA, gl::COMPRESSED_RGBA_S3TC_DXT3_EXT, gl::RGBA, gl::UNSIGNED_BYTE, NO, VC_DXT3_RGBA),
    g(fmt::DXT5_RGBA, gl::COMPRESSED_RGBA_S3TC_DXT5_EXT, gl::RGBA, gl::UNSIGNED_BYTE, NO, VC_DXT5_RGBA),
    // dxtn_srgb_formats
    g(fmt::DXT1_SRGB, gl::COMPRESSED_SRGB_S3TC_DXT1_EXT, gl::RGB, gl::UNSIGNED_BYTE, NO, VC_DXT1_RGB),
    g(fmt::DXT1_SRGBA, gl::COMPRESSED_SRGB_ALPHA_S3TC_DXT1_EXT, gl::RGBA, gl::UNSIGNED_BYTE, NO, VC_DXT1_RGBA),
    g(fmt::DXT3_SRGBA, gl::COMPRESSED_SRGB_ALPHA_S3TC_DXT3_EXT, gl::RGBA, gl::UNSIGNED_BYTE, NO, VC_DXT3_RGBA),
    g(fmt::DXT5_SRGBA, gl::COMPRESSED_SRGB_ALPHA_S3TC_DXT5_EXT, gl::RGBA, gl::UNSIGNED_BYTE, NO, VC_DXT5_RGBA),
    // rgtc_formats
    g(fmt::RGTC1_UNORM, gl::COMPRESSED_RED_RGTC1, gl::RED, gl::UNSIGNED_BYTE, NO, VC_RGTC1_RED),
    g(fmt::RGTC1_SNORM, gl::COMPRESSED_SIGNED_RED_RGTC1, gl::RED, gl::BYTE, NO, VC_RGTC1_RED),
    g(fmt::RGTC2_UNORM, gl::COMPRESSED_RG_RGTC2, gl::RG, gl::UNSIGNED_BYTE, NO, VC_RGTC2_RG),
    g(fmt::RGTC2_SNORM, gl::COMPRESSED_SIGNED_RG_RGTC2, gl::RG, gl::BYTE, NO, VC_RGTC2_RG),
    // bptc_formats
    g(fmt::BPTC_RGBA_UNORM, gl::COMPRESSED_RGBA_BPTC_UNORM, gl::RGBA, gl::UNSIGNED_BYTE, NO, VC_BPTC_UNORM),
    g(fmt::BPTC_SRGBA, gl::COMPRESSED_SRGB_ALPHA_BPTC_UNORM, gl::RGBA, gl::UNSIGNED_BYTE, NO, VC_BPTC_UNORM),
    g(fmt::BPTC_RGB_FLOAT, gl::COMPRESSED_RGB_BPTC_SIGNED_FLOAT, gl::RGB, gl::UNSIGNED_BYTE, NO, VC_BPTC_FLOAT),
    g(fmt::BPTC_RGB_UFLOAT, gl::COMPRESSED_RGB_BPTC_UNSIGNED_FLOAT, gl::RGB, gl::UNSIGNED_BYTE, NO, VC_BPTC_FLOAT),
    // srgb_formats
    g(fmt::R8G8B8X8_SRGB, gl::SRGB8_ALPHA8, gl::RGBA, gl::UNSIGNED_BYTE, RGB1, 32),
    g(fmt::R8G8B8A8_SRGB, gl::SRGB8_ALPHA8, gl::RGBA, gl::UNSIGNED_BYTE, NO, 32),
    g(fmt::L8_SRGB, gl::SR8_EXT, gl::RED, gl::UNSIGNED_BYTE, RRR1, 8),
    g(fmt::R8_SRGB, gl::SR8_EXT, gl::RED, gl::UNSIGNED_BYTE, NO, 8),
    g(fmt::R8G8_SRGB, gl::SRG8_EXT, gl::RG, gl::UNSIGNED_BYTE, NO, 16),
    // bit10_formats
    g(fmt::B10G10R10A2_UINT, gl::RGB10_A2UI, gl::BGRA_INTEGER, gl::UNSIGNED_INT_2_10_10_10_REV, NO, 32),
    g(fmt::R10G10B10X2_UNORM, gl::RGB10_A2, gl::RGBA, gl::UNSIGNED_INT_2_10_10_10_REV, RGB1, 32),
    g(fmt::R10G10B10A2_UNORM, gl::RGB10_A2, gl::RGBA, gl::UNSIGNED_INT_2_10_10_10_REV, NO, 32),
    g(fmt::R10G10B10A2_UINT, gl::RGB10_A2UI, gl::RGBA_INTEGER, gl::UNSIGNED_INT_2_10_10_10_REV, NO, 32),
    // packed_float_formats
    g(fmt::R11G11B10_FLOAT, gl::R11F_G11F_B10F, gl::RGB, gl::UNSIGNED_INT_10F_11F_11F_REV, NO, 32),
    // exponent_float_formats
    g(fmt::R9G9B9E5_FLOAT, gl::RGB9_E5, gl::RGB, gl::UNSIGNED_INT_5_9_9_9_REV, NO, 32),
    // gl_z32_format
    g(fmt::Z32_UNORM, gl::DEPTH_COMPONENT32, gl::DEPTH_COMPONENT, gl::UNSIGNED_INT, NO, 0),
    // gl_base_rgba_formats
    g(fmt::B4G4R4A4_UNORM, gl::RGBA4, gl::BGRA, gl::UNSIGNED_SHORT_4_4_4_4_REV, NO, 0),
    g(fmt::B5G5R5A1_UNORM, gl::RGB5_A1, gl::BGRA, gl::UNSIGNED_SHORT_1_5_5_5_REV, NO, 0),
    // gl_bgra_formats
    g(fmt::B8G8R8X8_UNORM, gl::RGBA8, gl::BGRA, gl::UNSIGNED_BYTE, RGB1, 32),
    g(fmt::B8G8R8A8_UNORM, gl::RGBA8, gl::BGRA, gl::UNSIGNED_BYTE, NO, 32),
    g(fmt::B8G8R8X8_SRGB, gl::SRGB8_ALPHA8, gl::BGRA, gl::UNSIGNED_BYTE, RGB1, 32),
    g(fmt::B8G8R8A8_SRGB, gl::SRGB8_ALPHA8, gl::BGRA, gl::UNSIGNED_BYTE, NO, 32),
    // gl_bit10_formats
    g(fmt::B10G10R10X2_UNORM, gl::RGB10_A2, gl::BGRA, gl::UNSIGNED_INT_2_10_10_10_REV, RGB1, 32),
    g(fmt::B10G10R10A2_UNORM, gl::RGB10_A2, gl::BGRA, gl::UNSIGNED_INT_2_10_10_10_REV, NO, 32),
    g(fmt::S8_UINT, gl::STENCIL_INDEX8, gl::STENCIL_INDEX, gl::UNSIGNED_BYTE, NO, 0),
];

pub fn desc(format: u32) -> Option<&'static Desc> {
    // The table is sorted by format number but has holes.
    DESCS.binary_search_by_key(&format, |d| d.format).ok().map(|i| &DESCS[i])
}

/// A8/A16 live in the red channel of an R8/R16 texture because the core profile has no alpha textures.
pub fn is_emulated_alpha(format: u32) -> bool {
    matches!(format, fmt::A8_UNORM | fmt::A16_UNORM)
}

pub struct Formats {
    table: Vec<Option<GlFormat>>,
}

impl Formats {
    /// Tries every format on the current context.
    pub fn probe() -> Self {
        let mut table = vec![None; FORMAT_MAX];
        for f in GL_FORMATS {
            let slot = &mut table[f.format as usize];
            if slot.is_none() {
                *slot = probe_one(*f);
            }
        }
        Formats { table }
    }

    pub fn get(&self, format: u32) -> Option<&GlFormat> {
        self.table.get(format as usize)?.as_ref()
    }

    pub fn iter(&self) -> impl Iterator<Item = &GlFormat> {
        self.table.iter().flatten()
    }
}

fn no_error() -> bool {
    // SAFETY: a context is current. The loop is bounded because a lost context reports errors forever.
    unsafe {
        let ok = gl::GetError() == gl::NO_ERROR;
        for _ in 0..8 {
            if gl::GetError() == gl::NO_ERROR {
                break;
            }
        }
        ok
    }
}

fn probe_one(mut f: GlFormat) -> Option<GlFormat> {
    let d = desc(f.format)?;
    no_error();
    // SAFETY: only creates and deletes objects of its own.
    unsafe {
        let storage = |target, samples: GLint| {
            let mut tex: GLuint = 0;
            gl::CreateTextures(target, 1, &mut tex);
            if samples > 0 {
                gl::TextureStorage2DMultisample(tex, samples, f.internal, 32, 32, gl::TRUE);
            } else {
                gl::TextureStorage2D(tex, 1, f.internal, 32, 32);
            }
            let ok = no_error();
            if !ok {
                gl::DeleteTextures(1, &tex);
            }
            ok.then_some(tex)
        };
        let tex = storage(gl::TEXTURE_2D, 0)?;
        if let Some(t) = storage(gl::TEXTURE_RECTANGLE, 0) {
            f.rect = true;
            gl::DeleteTextures(1, &t);
        }
        if !d.is_compressed() {
            if let Some(t) = storage(gl::TEXTURE_2D_MULTISAMPLE, 2) {
                f.multisample = true;
                gl::DeleteTextures(1, &t);
            }
            let mut fb = 0;
            gl::CreateFramebuffers(1, &mut fb);
            gl::NamedFramebufferTexture(fb, attachment(d), tex, 0);
            if d.is_zs() {
                gl::NamedFramebufferDrawBuffer(fb, gl::NONE);
            }
            f.render = gl::CheckNamedFramebufferStatus(fb, gl::FRAMEBUFFER) == gl::FRAMEBUFFER_COMPLETE;
            gl::DeleteFramebuffers(1, &fb);
        }
        gl::DeleteTextures(1, &tex);
        f.sample = true;
        no_error();
    }
    Some(f)
}

/// Framebuffer attachment point for a texture of this format.
pub fn attachment(d: &Desc) -> GLenum {
    match (d.has_depth(), d.has_stencil()) {
        (true, true) => gl::DEPTH_STENCIL_ATTACHMENT,
        (true, false) => gl::DEPTH_ATTACHMENT,
        (false, true) => gl::STENCIL_ATTACHMENT,
        (false, false) => gl::COLOR_ATTACHMENT0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GL reads and writes this many bytes per texel of the guest's memory, whatever we checked.
    #[test]
    fn gl_and_the_guest_agree_on_the_size_of_a_texel() {
        for f in GL_FORMATS {
            let d = desc(f.format).unwrap();
            if d.is_compressed() {
                continue; // sent with its size
            }
            let channels = match f.glformat {
                gl::RED | gl::RED_INTEGER | gl::DEPTH_COMPONENT | gl::STENCIL_INDEX => 1,
                gl::RG | gl::RG_INTEGER => 2,
                gl::RGB | gl::RGB_INTEGER => 3,
                gl::RGBA | gl::RGBA_INTEGER | gl::BGRA | gl::BGRA_INTEGER => 4,
                gl::DEPTH_STENCIL => 0, // always a packed type
                other => panic!("{}: format {other:#x}", d.name),
            };
            let bytes = match f.gltype {
                gl::UNSIGNED_BYTE | gl::BYTE => channels,
                gl::UNSIGNED_SHORT | gl::SHORT | gl::HALF_FLOAT => 2 * channels,
                gl::UNSIGNED_INT | gl::INT | gl::FLOAT => 4 * channels,
                gl::UNSIGNED_SHORT_5_6_5
                | gl::UNSIGNED_SHORT_5_6_5_REV
                | gl::UNSIGNED_SHORT_4_4_4_4
                | gl::UNSIGNED_SHORT_4_4_4_4_REV
                | gl::UNSIGNED_SHORT_5_5_5_1
                | gl::UNSIGNED_SHORT_1_5_5_5_REV => 2,
                gl::UNSIGNED_BYTE_3_3_2 | gl::UNSIGNED_BYTE_2_3_3_REV => 1,
                gl::UNSIGNED_INT_8_8_8_8
                | gl::UNSIGNED_INT_8_8_8_8_REV
                | gl::UNSIGNED_INT_10_10_10_2
                | gl::UNSIGNED_INT_2_10_10_10_REV
                | gl::UNSIGNED_INT_10F_11F_11F_REV
                | gl::UNSIGNED_INT_5_9_9_9_REV
                | gl::UNSIGNED_INT_24_8 => 4,
                gl::FLOAT_32_UNSIGNED_INT_24_8_REV => 8,
                other => panic!("{}: type {other:#x}", d.name),
            };
            assert_eq!(bytes, d.block_bytes, "{}", d.name);
        }
    }

    #[test]
    fn table_is_sorted_and_complete() {
        assert!(DESCS.windows(2).all(|w| w[0].format < w[1].format));
        for f in GL_FORMATS {
            let d = desc(f.format).unwrap();
            assert!(d.block_bytes > 0, "{}", d.name);
        }
    }
}
