//! Pixel, vertex and sampler values of Metal in Vulkan. Metal's numbers are those of its public headers.

use ash::vk::{self, Format as F};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    pub vk: F,
    /// Bytes of a pixel, or of a block of pixels, in guest memory.
    pub bytes: u32,
    /// Side of a block: 4 when compressed.
    pub block: u32,
    /// Only alpha: Vulkan keeps it in red.
    pub alpha: bool,
}

impl Format {
    pub fn aspect(self) -> vk::ImageAspectFlags {
        match self.vk {
            F::D16_UNORM | F::D32_SFLOAT => vk::ImageAspectFlags::DEPTH,
            F::S8_UINT => vk::ImageAspectFlags::STENCIL,
            F::D32_SFLOAT_S8_UINT => vk::ImageAspectFlags::DEPTH | vk::ImageAspectFlags::STENCIL,
            _ => vk::ImageAspectFlags::COLOR,
        }
    }
    pub fn is_color(self) -> bool {
        self.aspect() == vk::ImageAspectFlags::COLOR
    }
}

pub fn pixel(metal: u32) -> Option<Format> {
    let f = |vk, bytes| Some(Format { vk, bytes, block: 1, alpha: false });
    let b = |vk, bytes| Some(Format { vk, bytes, block: 4, alpha: false });
    match metal {
        1 => Some(Format { vk: F::R8_UNORM, bytes: 1, block: 1, alpha: true }),
        10 => f(F::R8_UNORM, 1),
        11 => f(F::R8_SRGB, 1),
        12 => f(F::R8_SNORM, 1),
        13 => f(F::R8_UINT, 1),
        14 => f(F::R8_SINT, 1),
        20 => f(F::R16_UNORM, 2),
        22 => f(F::R16_SNORM, 2),
        23 => f(F::R16_UINT, 2),
        24 => f(F::R16_SINT, 2),
        25 => f(F::R16_SFLOAT, 2),
        30 => f(F::R8G8_UNORM, 2),
        31 => f(F::R8G8_SRGB, 2),
        32 => f(F::R8G8_SNORM, 2),
        33 => f(F::R8G8_UINT, 2),
        34 => f(F::R8G8_SINT, 2),
        40 => f(F::R5G6B5_UNORM_PACK16, 2),
        53 => f(F::R32_UINT, 4),
        54 => f(F::R32_SINT, 4),
        55 => f(F::R32_SFLOAT, 4),
        60 => f(F::R16G16_UNORM, 4),
        62 => f(F::R16G16_SNORM, 4),
        63 => f(F::R16G16_UINT, 4),
        64 => f(F::R16G16_SINT, 4),
        65 => f(F::R16G16_SFLOAT, 4),
        70 => f(F::R8G8B8A8_UNORM, 4),
        71 => f(F::R8G8B8A8_SRGB, 4),
        72 => f(F::R8G8B8A8_SNORM, 4),
        73 => f(F::R8G8B8A8_UINT, 4),
        74 => f(F::R8G8B8A8_SINT, 4),
        80 => f(F::B8G8R8A8_UNORM, 4),
        81 => f(F::B8G8R8A8_SRGB, 4),
        90 => f(F::A2B10G10R10_UNORM_PACK32, 4),
        91 => f(F::A2B10G10R10_UINT_PACK32, 4),
        92 => f(F::B10G11R11_UFLOAT_PACK32, 4),
        93 => f(F::E5B9G9R9_UFLOAT_PACK32, 4),
        94 => f(F::A2R10G10B10_UNORM_PACK32, 4),
        103 => f(F::R32G32_UINT, 8),
        104 => f(F::R32G32_SINT, 8),
        105 => f(F::R32G32_SFLOAT, 8),
        110 => f(F::R16G16B16A16_UNORM, 8),
        112 => f(F::R16G16B16A16_SNORM, 8),
        113 => f(F::R16G16B16A16_UINT, 8),
        114 => f(F::R16G16B16A16_SINT, 8),
        115 => f(F::R16G16B16A16_SFLOAT, 8),
        123 => f(F::R32G32B32A32_UINT, 16),
        124 => f(F::R32G32B32A32_SINT, 16),
        125 => f(F::R32G32B32A32_SFLOAT, 16),
        130 => b(F::BC1_RGBA_UNORM_BLOCK, 8),
        131 => b(F::BC1_RGBA_SRGB_BLOCK, 8),
        132 => b(F::BC2_UNORM_BLOCK, 16),
        133 => b(F::BC2_SRGB_BLOCK, 16),
        134 => b(F::BC3_UNORM_BLOCK, 16),
        135 => b(F::BC3_SRGB_BLOCK, 16),
        140 => b(F::BC4_UNORM_BLOCK, 8),
        141 => b(F::BC4_SNORM_BLOCK, 8),
        142 => b(F::BC5_UNORM_BLOCK, 16),
        143 => b(F::BC5_SNORM_BLOCK, 16),
        150 => b(F::BC6H_SFLOAT_BLOCK, 16),
        151 => b(F::BC6H_UFLOAT_BLOCK, 16),
        152 => b(F::BC7_UNORM_BLOCK, 16),
        153 => b(F::BC7_SRGB_BLOCK, 16),
        250 => f(F::D16_UNORM, 2),
        252 => f(F::D32_SFLOAT, 4),
        253 => f(F::S8_UINT, 1),
        260 => f(F::D32_SFLOAT_S8_UINT, 8),
        _ => None,
    }
}

/// `MTLVertexFormat`.
pub fn vertex(metal: u32) -> Option<F> {
    Some(match metal {
        1 => F::R8G8_UINT,
        3 => F::R8G8B8A8_UINT,
        4 => F::R8G8_SINT,
        6 => F::R8G8B8A8_SINT,
        7 => F::R8G8_UNORM,
        9 => F::R8G8B8A8_UNORM,
        10 => F::R8G8_SNORM,
        12 => F::R8G8B8A8_SNORM,
        13 => F::R16G16_UINT,
        15 => F::R16G16B16A16_UINT,
        16 => F::R16G16_SINT,
        18 => F::R16G16B16A16_SINT,
        19 => F::R16G16_UNORM,
        21 => F::R16G16B16A16_UNORM,
        22 => F::R16G16_SNORM,
        24 => F::R16G16B16A16_SNORM,
        25 => F::R16G16_SFLOAT,
        27 => F::R16G16B16A16_SFLOAT,
        28 => F::R32_SFLOAT,
        29 => F::R32G32_SFLOAT,
        30 => F::R32G32B32_SFLOAT,
        31 => F::R32G32B32A32_SFLOAT,
        32 => F::R32_SINT,
        33 => F::R32G32_SINT,
        34 => F::R32G32B32_SINT,
        35 => F::R32G32B32A32_SINT,
        36 => F::R32_UINT,
        37 => F::R32G32_UINT,
        38 => F::R32G32B32_UINT,
        39 => F::R32G32B32A32_UINT,
        40 => F::A2B10G10R10_SNORM_PACK32,
        41 => F::A2B10G10R10_UNORM_PACK32,
        42 => F::B8G8R8A8_UNORM,
        45 => F::R8_UINT,
        46 => F::R8_SINT,
        47 => F::R8_UNORM,
        48 => F::R8_SNORM,
        49 => F::R16_UINT,
        50 => F::R16_SINT,
        51 => F::R16_UNORM,
        52 => F::R16_SNORM,
        53 => F::R16_SFLOAT,
        _ => return None,
    })
}

/// `MTLBlendFactor`.
pub fn factor(metal: u32) -> vk::BlendFactor {
    use vk::BlendFactor as B;
    *[
        B::ZERO, B::ONE, B::SRC_COLOR, B::ONE_MINUS_SRC_COLOR, B::SRC_ALPHA, B::ONE_MINUS_SRC_ALPHA, B::DST_COLOR,
        B::ONE_MINUS_DST_COLOR, B::DST_ALPHA, B::ONE_MINUS_DST_ALPHA, B::SRC_ALPHA_SATURATE, B::CONSTANT_COLOR,
        B::ONE_MINUS_CONSTANT_COLOR, B::CONSTANT_ALPHA, B::ONE_MINUS_CONSTANT_ALPHA, B::SRC1_COLOR,
        B::ONE_MINUS_SRC1_COLOR, B::SRC1_ALPHA, B::ONE_MINUS_SRC1_ALPHA,
    ]
    .get(metal as usize)
    .unwrap_or(&B::ONE)
}

/// `MTLBlendOperation`: the same order as Vulkan.
pub fn operation(metal: u32) -> vk::BlendOp {
    vk::BlendOp::from_raw(metal.min(4) as i32)
}

/// `MTLColorWriteMask`: red is the highest bit.
pub fn mask(metal: u32) -> vk::ColorComponentFlags {
    vk::ColorComponentFlags::from_raw((metal & 0xF).reverse_bits() >> 28)
}

/// `MTLPrimitiveType`.
pub fn topology(metal: u32) -> vk::PrimitiveTopology {
    use vk::PrimitiveTopology as T;
    *[T::POINT_LIST, T::LINE_LIST, T::LINE_STRIP, T::TRIANGLE_LIST, T::TRIANGLE_STRIP].get(metal as usize).unwrap_or(&T::TRIANGLE_LIST)
}

/// `MTLCompareFunction`: the same order as Vulkan.
pub fn compare(metal: u32) -> vk::CompareOp {
    vk::CompareOp::from_raw((metal & 7) as i32)
}

/// `MTLStencilOperation`.
pub fn stencil(metal: u32) -> vk::StencilOp {
    use vk::StencilOp as S;
    [S::KEEP, S::ZERO, S::REPLACE, S::INCREMENT_AND_CLAMP, S::DECREMENT_AND_CLAMP, S::INVERT, S::INCREMENT_AND_WRAP, S::DECREMENT_AND_WRAP][(metal & 7) as usize]
}
