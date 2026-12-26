//! TGSI text parser.
//!
//! Ported from virglrenderer (src/gallium/auxiliary/tgsi/tgsi_text.c, tgsi_strings.c and the register checks of
//! tgsi_sanity.c), Copyright 2008-2010 VMware, Inc., MIT licence.

use crate::ops::Op;
use crate::{Error, InterpLoc, Interpolate, Semantic, Stage};

const MAX_TEXT: usize = 4 << 20;
/// Declarations and instructions of a shader; each takes far more memory parsed than as text.
const MAX_ITEMS: usize = 1 << 18;
const MAX_IMMEDIATES: usize = 1024;
/// Same limit as `TGSI_FULL_MAX_TEX_OFFSETS`.
const MAX_TEX_OFFSETS: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum File {
    Null,
    Const,
    In,
    Out,
    Temp,
    Samp,
    Addr,
    Imm,
    Pred,
    Sv,
    Image,
    Sview,
    Buffer,
    Memory,
    HwAtomic,
}

impl File {
    fn from_name(s: &str) -> Option<File> {
        Some(match s {
            "NULL" => File::Null,
            "CONST" => File::Const,
            "IN" => File::In,
            "OUT" => File::Out,
            "TEMP" => File::Temp,
            "SAMP" => File::Samp,
            "ADDR" => File::Addr,
            "IMM" => File::Imm,
            "PRED" => File::Pred,
            "SV" => File::Sv,
            "IMAGE" => File::Image,
            "SVIEW" => File::Sview,
            "BUFFER" => File::Buffer,
            "MEMORY" => File::Memory,
            "HWATOMIC" => File::HwAtomic,
            _ => return None,
        })
    }

    pub fn bit(self) -> u32 {
        1 << self as u32
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Tex {
    Buffer,
    T1D,
    T2D,
    T3D,
    Cube,
    Rect,
    Shadow1D,
    Shadow2D,
    ShadowRect,
    T1DArray,
    T2DArray,
    Shadow1DArray,
    Shadow2DArray,
    ShadowCube,
    T2DMsaa,
    T2DArrayMsaa,
    CubeArray,
    ShadowCubeArray,
    #[default]
    Unknown,
}

impl Tex {
    fn from_name(s: &str) -> Option<Tex> {
        Some(match s {
            "BUFFER" => Tex::Buffer,
            "1D" => Tex::T1D,
            "2D" => Tex::T2D,
            "3D" => Tex::T3D,
            "CUBE" => Tex::Cube,
            "RECT" => Tex::Rect,
            "SHADOW1D" => Tex::Shadow1D,
            "SHADOW2D" => Tex::Shadow2D,
            "SHADOWRECT" => Tex::ShadowRect,
            "1D_ARRAY" => Tex::T1DArray,
            "2D_ARRAY" => Tex::T2DArray,
            "SHADOW1D_ARRAY" => Tex::Shadow1DArray,
            "SHADOW2D_ARRAY" => Tex::Shadow2DArray,
            "SHADOWCUBE" => Tex::ShadowCube,
            "2D_MSAA" => Tex::T2DMsaa,
            "2D_ARRAY_MSAA" => Tex::T2DArrayMsaa,
            "CUBEARRAY" => Tex::CubeArray,
            "SHADOWCUBEARRAY" => Tex::ShadowCubeArray,
            "UNKNOWN" => Tex::Unknown,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum RetType {
    #[default]
    Unorm,
    Snorm,
    Sint,
    Uint,
    Float,
}

impl RetType {
    fn from_name(s: &str) -> Option<RetType> {
        Some(match s {
            "UNORM" => RetType::Unorm,
            "SNORM" => RetType::Snorm,
            "SINT" => RetType::Sint,
            "UINT" => RetType::Uint,
            "FLOAT" => RetType::Float,
            _ => return None,
        })
    }
}

/// An image format, as its GLSL layout qualifier and component type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Format {
    /// `None` for `PIPE_FORMAT_NONE` and formats that GL cannot use for images.
    pub glsl: Option<&'static str>,
    pub ret: RetType,
}

impl Default for Format {
    fn default() -> Self {
        Format { glsl: None, ret: RetType::Unorm }
    }
}

impl Format {
    fn from_name(s: &str) -> Option<Format> {
        use RetType::*;
        let short = s.strip_prefix("PIPE_FORMAT_")?;
        let (glsl, ret) = match short {
            "R11G11B10_FLOAT" => ("r11f_g11f_b10f", Float),
            "R10G10B10A2_UNORM" => ("rgb10_a2", Unorm),
            "R10G10B10A2_UINT" => ("rgb10_a2ui", Uint),
            "R8_UNORM" => ("r8", Unorm),
            "R8_SNORM" => ("r8_snorm", Snorm),
            "R8_UINT" => ("r8ui", Uint),
            "R8_SINT" => ("r8i", Sint),
            "R8G8_UNORM" => ("rg8", Unorm),
            "R8G8_SNORM" => ("rg8_snorm", Snorm),
            "R8G8_UINT" => ("rg8ui", Uint),
            "R8G8_SINT" => ("rg8i", Sint),
            "R8G8B8A8_UNORM" => ("rgba8", Unorm),
            "R8G8B8A8_SNORM" => ("rgba8_snorm", Snorm),
            "R8G8B8A8_UINT" => ("rgba8ui", Uint),
            "R8G8B8A8_SINT" => ("rgba8i", Sint),
            "R16_UNORM" => ("r16", Unorm),
            "R16_SNORM" => ("r16_snorm", Snorm),
            "R16_UINT" => ("r16ui", Uint),
            "R16_SINT" => ("r16i", Sint),
            "R16_FLOAT" => ("r16f", Float),
            "R16G16_UNORM" => ("rg16", Unorm),
            "R16G16_SNORM" => ("rg16_snorm", Snorm),
            "R16G16_UINT" => ("rg16ui", Uint),
            "R16G16_SINT" => ("rg16i", Sint),
            "R16G16_FLOAT" => ("rg16f", Float),
            "R16G16B16A16_UNORM" => ("rgba16", Unorm),
            "R16G16B16A16_SNORM" => ("rgba16_snorm", Snorm),
            "R16G16B16A16_UINT" => ("rgba16ui", Uint),
            "R16G16B16A16_SINT" => ("rgba16i", Sint),
            "R16G16B16A16_FLOAT" => ("rgba16f", Float),
            "R32_FLOAT" => ("r32f", Float),
            "R32_UINT" => ("r32ui", Uint),
            "R32_SINT" => ("r32i", Sint),
            "R32G32_FLOAT" => ("rg32f", Float),
            "R32G32_UINT" => ("rg32ui", Uint),
            "R32G32_SINT" => ("rg32i", Sint),
            "R32G32B32A32_FLOAT" => ("rgba32f", Float),
            "R32G32B32A32_UINT" => ("rgba32ui", Uint),
            "R32G32B32A32_SINT" => ("rgba32i", Sint),
            _ => return Some(Format::default()),
        };
        Some(Format { glsl: Some(glsl), ret })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Prop {
    GsInputPrim,
    GsOutputPrim,
    GsMaxOutputVertices,
    FsCoordOrigin,
    FsCoordPixelCenter,
    FsColor0WritesAllCbufs,
    FsDepthLayout,
    GsInvocations,
    TcsVerticesOut,
    TesPrimMode,
    TesSpacing,
    TesVertexOrderCw,
    TesPointMode,
    NumClipDistEnabled,
    NumCullDistEnabled,
    FsEarlyDepthStencil,
    FsPostDepthCoverage,
    CsFixedBlockWidth,
    CsFixedBlockHeight,
    CsFixedBlockDepth,
    FsBlendEquationAdvanced,
    SeparableProgram,
}

impl Prop {
    fn from_name(s: &str) -> Option<Prop> {
        Some(match s {
            "GS_INPUT_PRIMITIVE" => Prop::GsInputPrim,
            "GS_OUTPUT_PRIMITIVE" => Prop::GsOutputPrim,
            "GS_MAX_OUTPUT_VERTICES" => Prop::GsMaxOutputVertices,
            "FS_COORD_ORIGIN" => Prop::FsCoordOrigin,
            "FS_COORD_PIXEL_CENTER" => Prop::FsCoordPixelCenter,
            "FS_COLOR0_WRITES_ALL_CBUFS" => Prop::FsColor0WritesAllCbufs,
            "FS_DEPTH_LAYOUT" => Prop::FsDepthLayout,
            "GS_INVOCATIONS" => Prop::GsInvocations,
            "TCS_VERTICES_OUT" => Prop::TcsVerticesOut,
            "TES_PRIM_MODE" => Prop::TesPrimMode,
            "TES_SPACING" => Prop::TesSpacing,
            "TES_VERTEX_ORDER_CW" => Prop::TesVertexOrderCw,
            "TES_POINT_MODE" => Prop::TesPointMode,
            "NUM_CLIPDIST_ENABLED" => Prop::NumClipDistEnabled,
            "NUM_CULLDIST_ENABLED" => Prop::NumCullDistEnabled,
            "FS_EARLY_DEPTH_STENCIL" => Prop::FsEarlyDepthStencil,
            "FS_POST_DEPTH_COVERAGE" => Prop::FsPostDepthCoverage,
            "CS_FIXED_BLOCK_WIDTH" => Prop::CsFixedBlockWidth,
            "CS_FIXED_BLOCK_HEIGHT" => Prop::CsFixedBlockHeight,
            "CS_FIXED_BLOCK_DEPTH" => Prop::CsFixedBlockDepth,
            "FS_BLEND_EQUATION_ADVANCED" => Prop::FsBlendEquationAdvanced,
            "SEPARABLE_PROGRAM" => Prop::SeparableProgram,
            _ => return None,
        })
    }
}

const PRIMITIVES: [&str; 15] = [
    "POINTS",
    "LINES",
    "LINE_LOOP",
    "LINE_STRIP",
    "TRIANGLES",
    "TRIANGLE_STRIP",
    "TRIANGLE_FAN",
    "QUADS",
    "QUAD_STRIP",
    "POLYGON",
    "LINES_ADJACENCY",
    "LINE_STRIP_ADJACENCY",
    "TRIANGLES_ADJACENCY",
    "TRIANGLE_STRIP_ADJACENCY",
    "PATCHES",
];

const SEMANTICS: [(&str, Semantic); 48] = [
    ("POSITION", Semantic::Position),
    ("COLOR", Semantic::Color),
    ("BCOLOR", Semantic::BColor),
    ("FOG", Semantic::Fog),
    ("PSIZE", Semantic::PSize),
    ("GENERIC", Semantic::Generic),
    ("NORMAL", Semantic::Normal),
    ("FACE", Semantic::Face),
    ("EDGEFLAG", Semantic::EdgeFlag),
    ("PRIM_ID", Semantic::PrimId),
    ("INSTANCEID", Semantic::InstanceId),
    ("VERTEXID", Semantic::VertexId),
    ("STENCIL", Semantic::Stencil),
    ("CLIPDIST", Semantic::ClipDist),
    ("CLIPVERTEX", Semantic::ClipVertex),
    ("GRID_SIZE", Semantic::GridSize),
    ("BLOCK_ID", Semantic::BlockId),
    ("BLOCK_SIZE", Semantic::BlockSize),
    ("THREAD_ID", Semantic::ThreadId),
    ("TEXCOORD", Semantic::TexCoord),
    ("PCOORD", Semantic::PCoord),
    ("VIEWPORT_INDEX", Semantic::ViewportIndex),
    ("LAYER", Semantic::Layer),
    ("CULLDIST", Semantic::CullDist),
    ("SAMPLEID", Semantic::SampleId),
    ("SAMPLEPOS", Semantic::SamplePos),
    ("SAMPLEMASK", Semantic::SampleMask),
    ("INVOCATIONID", Semantic::InvocationId),
    ("VERTEXID_NOBASE", Semantic::VertexIdNoBase),
    ("BASEVERTEX", Semantic::BaseVertex),
    ("PATCH", Semantic::Patch),
    ("TESSCOORD", Semantic::TessCoord),
    ("TESSOUTER", Semantic::TessOuter),
    ("TESSINNER", Semantic::TessInner),
    ("VERTICESIN", Semantic::VerticesIn),
    ("HELPER_INVOCATION", Semantic::HelperInvocation),
    ("BASEINSTANCE", Semantic::BaseInstance),
    ("DRAWID", Semantic::DrawId),
    ("WORK_DIM", Semantic::WorkDim),
    ("SUBGROUP_SIZE", Semantic::SubgroupSize),
    ("SUBGROUP_INVOCATION", Semantic::SubgroupInvocation),
    ("SUBGROUP_EQ_MASK", Semantic::SubgroupEqMask),
    ("SUBGROUP_GE_MASK", Semantic::SubgroupGeMask),
    ("SUBGROUP_GT_MASK", Semantic::SubgroupGtMask),
    ("SUBGROUP_LE_MASK", Semantic::SubgroupLeMask),
    ("SUBGROUP_LT_MASK", Semantic::SubgroupLtMask),
    ("CS_USER_DATA_AMD", Semantic::CsUserDataAmd),
    ("VIEWPORT_MASK", Semantic::ViewportMask),
];

/// A register used as an index: `ADDR[0].x`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Indirect {
    pub file: File,
    pub index: i32,
    pub swizzle: u8,
    pub array_id: u32,
}

/// One bracket: a constant, plus a register when `indirect` is set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Bracket {
    pub index: i32,
    pub indirect: Option<Indirect>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Reg {
    pub file: File,
    pub index: i32,
    pub indirect: Option<Indirect>,
    /// First bracket of a two-dimensional register: vertex, or constant buffer.
    pub dim: Option<Bracket>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Dst {
    pub reg: Reg,
    pub mask: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Src {
    pub reg: Reg,
    pub swizzle: [u8; 4],
    pub negate: bool,
    pub absolute: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TexOffset {
    pub file: File,
    pub index: i32,
    pub swizzle: [u8; 3],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct MemQualifier {
    pub coherent: bool,
    pub restrict: bool,
    pub volatile: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct Inst {
    pub op: Op,
    pub saturate: bool,
    pub precise: bool,
    pub dst: Vec<Dst>,
    pub src: Vec<Src>,
    pub tex: Tex,
    pub offsets: Vec<TexOffset>,
    pub mem: MemQualifier,
    pub mem_format: Format,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct ImageDecl {
    pub tex: Tex,
    pub writable: bool,
    pub format: Format,
}

#[derive(Debug, Clone)]
pub(crate) struct Decl {
    pub file: File,
    pub first: u32,
    pub last: u32,
    /// Constant buffer or atomic counter buffer.
    pub dim: Option<u32>,
    /// 0 when the declaration is not an array.
    pub array_id: u32,
    pub semantic: Semantic,
    pub sid: u32,
    pub stream: u8,
    pub interpolate: Interpolate,
    pub location: InterpLoc,
    pub invariant: bool,
    pub atomic: bool,
    pub image: ImageDecl,
    pub sview: (Tex, RetType),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImmType {
    F32,
    U32,
    I32,
    F64,
    U64,
    I64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Imm {
    pub ty: ImmType,
    pub val: [u32; 4],
}

#[derive(Debug, Clone)]
pub(crate) enum Item {
    Decl(Decl),
    Imm(Imm),
    Prop(Prop, u32),
    Inst(Inst),
}

#[derive(Debug, Clone)]
pub(crate) struct Ast {
    pub stage: Stage,
    pub items: Vec<Item>,
}

struct Parser<'a> {
    text: &'a [u8],
    pos: usize,
    stage: Stage,
    implied_array_size: u32,
    num_immediates: usize,
}

type Res<T> = Result<T, Error>;

pub(crate) fn parse_text(text: &str) -> Res<Ast> {
    if text.len() > MAX_TEXT {
        return Err(Error::Parse { line: 1, msg: "shader text is too long".into() });
    }
    // The guest's buffer is a C string.
    let bytes = text.as_bytes();
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let mut p =
        Parser { text: &bytes[..end], pos: 0, stage: Stage::Vertex, implied_array_size: 0, num_immediates: 0 };
    let ast = p.shader()?;
    check_registers(&ast)?;
    Ok(ast)
}

impl Parser<'_> {
    fn err<T>(&self, msg: impl Into<String>) -> Res<T> {
        let line = 1 + self.text[..self.pos.min(self.text.len())].iter().filter(|&&b| b == b'\n').count();
        Err(Error::Parse { line, msg: msg.into() })
    }

    fn peek(&self) -> u8 {
        self.text.get(self.pos).copied().unwrap_or(0)
    }

    fn peek_at(&self, n: usize) -> u8 {
        self.text.get(self.pos + n).copied().unwrap_or(0)
    }

    fn white(&mut self) -> bool {
        let start = self.pos;
        while matches!(self.peek(), b' ' | b'\t' | b'\n' | b'\r') {
            self.pos += 1;
        }
        self.pos > start
    }

    fn eat(&mut self, c: u8) -> bool {
        if self.peek() == c && c != 0 {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    /// Skips white space and then `c`; consumes nothing when `c` is not there.
    fn eat_token(&mut self, c: u8) -> bool {
        let start = self.pos;
        self.white();
        if self.eat(c) {
            return true;
        }
        self.pos = start;
        false
    }

    fn expect(&mut self, c: u8) -> Res<()> {
        if self.eat_token(c) {
            Ok(())
        } else {
            self.err(format!("expected `{}'", c as char))
        }
    }

    /// The identifier at the cursor, in upper case, without consuming it.
    fn peek_word(&self) -> String {
        self.text[self.pos.min(self.text.len())..]
            .iter()
            .take(64)
            .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_')
            .map(|b| b.to_ascii_uppercase() as char)
            .collect()
    }

    fn try_word<T>(&mut self, f: impl FnOnce(&str) -> Option<T>) -> Option<T> {
        let w = self.peek_word();
        let r = f(&w)?;
        self.pos += w.len();
        Some(r)
    }

    fn eat_word(&mut self, s: &str) -> bool {
        self.try_word(|w| (w == s).then_some(())).is_some()
    }

    /// `, <word>`: consumes both when `f` accepts the word, nothing otherwise.
    fn try_item<T>(&mut self, f: impl FnOnce(&str) -> Option<T>) -> Option<T> {
        let start = self.pos;
        if self.eat_token(b',') {
            self.white();
            if let Some(r) = self.try_word(f) {
                return Some(r);
            }
        }
        self.pos = start;
        None
    }

    /// Wraps on overflow, as the original does; indices go through `index`.
    fn uint_wrapping(&mut self) -> Option<u32> {
        if !self.peek().is_ascii_digit() {
            return None;
        }
        let mut v = 0u32;
        while self.peek().is_ascii_digit() {
            v = v.wrapping_mul(10).wrapping_add((self.peek() - b'0') as u32);
            self.pos += 1;
        }
        Some(v)
    }

    /// An unsigned literal that fits the 16-bit fields of TGSI tokens.
    fn index(&mut self) -> Res<u32> {
        self.white();
        let start = self.pos;
        let Some(_) = self.uint_wrapping() else {
            return self.err("expected a literal unsigned integer");
        };
        let digits = &self.text[start..self.pos];
        match std::str::from_utf8(digits).ok().and_then(|s| s.parse::<u32>().ok()) {
            Some(v) if v <= i16::MAX as u32 => Ok(v),
            _ => self.err("index out of range"),
        }
    }

    fn signed_index(&mut self) -> Res<i32> {
        let neg = self.eat(b'-');
        if !neg {
            self.eat(b'+');
        }
        let v = self.index()? as i32;
        Ok(if neg { -v } else { v })
    }

    fn shader(&mut self) -> Res<Ast> {
        self.white();
        let stage = self.try_word(|w| {
            Some(match w {
                "FRAG" => Stage::Fragment,
                "VERT" => Stage::Vertex,
                "GEOM" => Stage::Geometry,
                "TESS_CTRL" => Stage::TessCtrl,
                "TESS_EVAL" => Stage::TessEval,
                "COMP" => Stage::Compute,
                _ => return None,
            })
        });
        let Some(stage) = stage else { return self.err("unknown header") };
        self.stage = stage;
        if matches!(stage, Stage::TessCtrl | Stage::TessEval) {
            self.implied_array_size = 32;
        }

        let mut items = Vec::new();
        while self.pos < self.text.len() {
            if !self.white() {
                return self.err("syntax error");
            }
            if self.pos >= self.text.len() {
                break;
            }
            if items.len() >= MAX_ITEMS {
                return self.err("too many instructions");
            }
            let start = self.pos;
            if self.uint_wrapping().is_some() && self.eat_token(b':') {
                self.white();
                items.push(Item::Inst(self.instruction()?));
                continue;
            }
            self.pos = start;
            if self.eat_word("DCL") {
                items.push(Item::Decl(self.declaration()?));
            } else if self.eat_word("IMM") {
                items.push(Item::Imm(self.immediate()?));
            } else if self.eat_word("PROPERTY") {
                if let Some((p, v)) = self.property()? {
                    items.push(Item::Prop(p, v));
                }
            } else {
                items.push(Item::Inst(self.instruction()?));
            }
        }
        Ok(Ast { stage, items })
    }

    fn file_bracket(&mut self) -> Res<File> {
        let Some(file) = self.try_word(File::from_name) else {
            return self.err("unknown register file");
        };
        self.expect(b'[')?;
        Ok(file)
    }

    /// What follows `[`, up to and including `]` and an optional `(array id)`.
    fn bracket(&mut self) -> Res<Bracket> {
        self.white();
        let mut b = Bracket { index: 0, indirect: None };
        let is_reg = File::from_name(&self.peek_word()).is_some();
        if is_reg {
            let file = self.file_bracket()?;
            let index = self.index()? as i32;
            self.expect(b']')?;
            self.white();
            let mut swizzle = 0;
            if self.eat(b'.') {
                self.white();
                swizzle = self.swizzle_component()?;
                self.white();
            }
            if matches!(self.peek(), b'+' | b'-') {
                b.index = self.signed_index()?;
            }
            b.indirect = Some(Indirect { file, index, swizzle, array_id: 0 });
        } else {
            b.index = self.signed_index()?;
        }
        self.expect(b']')?;
        if self.eat(b'(') {
            let id = self.index()?;
            self.expect(b')')?;
            if let Some(i) = &mut b.indirect {
                i.array_id = id;
            }
        }
        if let Some(Indirect { file: File::Null, .. }) = b.indirect {
            b.indirect = None;
        }
        Ok(b)
    }

    fn register(&mut self) -> Res<Reg> {
        let file = self.file_bracket()?;
        let first = self.bracket()?;
        if self.eat_token(b'[') {
            let second = self.bracket()?;
            return Ok(Reg { file, index: second.index, indirect: second.indirect, dim: Some(first) });
        }
        Ok(Reg { file, index: first.index, indirect: first.indirect, dim: None })
    }

    fn swizzle_component(&mut self) -> Res<u8> {
        let c = match self.peek().to_ascii_uppercase() {
            b'X' => 0,
            b'Y' => 1,
            b'Z' => 2,
            b'W' => 3,
            _ => return self.err("expected swizzle component `x', `y', `z' or `w'"),
        };
        self.pos += 1;
        Ok(c)
    }

    fn opt_swizzle<const N: usize>(&mut self, default: [u8; N]) -> Res<[u8; N]> {
        if !self.eat_token(b'.') {
            return Ok(default);
        }
        self.white();
        let mut s = default;
        for c in &mut s {
            *c = self.swizzle_component()?;
        }
        Ok(s)
    }

    fn opt_writemask(&mut self) -> Res<u8> {
        if !self.eat_token(b'.') {
            return Ok(0xf);
        }
        self.white();
        let mut mask = 0;
        for (i, c) in b"XYZW".iter().copied().enumerate() {
            if self.peek().to_ascii_uppercase() == c {
                self.pos += 1;
                mask |= 1 << i;
            }
        }
        if mask == 0 {
            return self.err("writemask expected");
        }
        Ok(mask)
    }

    fn src(&mut self) -> Res<Src> {
        let negate = self.eat(b'-');
        self.white();
        let absolute = self.eat(b'|');
        self.white();
        let reg = self.register()?;
        let swizzle = self.opt_swizzle([0, 1, 2, 3])?;
        if absolute {
            self.expect(b'|')?;
        }
        Ok(Src { reg, swizzle, negate, absolute })
    }

    fn instruction(&mut self) -> Res<Inst> {
        let word = self.peek_word();
        let mut name = word.as_str();
        let (mut saturate, mut precise) = (false, false);
        let mut op = Op::from_name(name);
        if op.is_none() {
            if let Some(n) = name.strip_suffix("_PRECISE") {
                name = n;
                precise = true;
            }
            if let Some(n) = name.strip_suffix("_SAT") {
                name = n;
                saturate = true;
            }
            op = Op::from_name(name);
        }
        let Some(op) = op else {
            return self.err(format!("unknown opcode `{word}'"));
        };
        self.pos += word.len();

        let info = op.info();
        let operands = info.num_dst + info.num_src + info.is_tex as u8;
        if operands > 0 && !self.white() && self.pos < self.text.len() {
            return self.err("syntax error");
        }

        let mut inst = Inst {
            op,
            saturate,
            precise,
            dst: Vec::with_capacity(info.num_dst as usize),
            src: Vec::with_capacity(info.num_src as usize),
            tex: Tex::Unknown,
            offsets: Vec::new(),
            mem: MemQualifier::default(),
            mem_format: Format::default(),
        };
        for i in 0..operands {
            if i > 0 {
                self.expect(b',')?;
                self.white();
            }
            if i < info.num_dst {
                let reg = self.register()?;
                let mask = self.opt_writemask()?;
                inst.dst.push(Dst { reg, mask });
            } else if i < info.num_dst + info.num_src {
                let src = self.src()?;
                inst.src.push(src);
            } else {
                match self.try_word(Tex::from_name) {
                    Some(t) => inst.tex = t,
                    None => return self.err("expected texture target"),
                }
            }
        }

        if info.is_tex {
            while inst.offsets.len() < MAX_TEX_OFFSETS && self.eat_token(b',') {
                self.white();
                let file = self.file_bracket()?;
                let index = self.bracket()?.index;
                let swizzle = self.opt_swizzle([0; 3])?;
                inst.offsets.push(TexOffset { file, index, swizzle });
            }
        }

        if op.is_memory() {
            enum M {
                Coherent,
                Restrict,
                Volatile,
                Tex(Tex),
                Format(Format),
            }
            while self.eat_token(b',') {
                self.white();
                let m = self.try_word(|w| match w {
                    "COHERENT" => Some(M::Coherent),
                    "RESTRICT" => Some(M::Restrict),
                    "VOLATILE" => Some(M::Volatile),
                    _ => Tex::from_name(w).map(M::Tex).or_else(|| Format::from_name(w).map(M::Format)),
                });
                match m {
                    Some(M::Coherent) => inst.mem.coherent = true,
                    Some(M::Restrict) => inst.mem.restrict = true,
                    Some(M::Volatile) => inst.mem.volatile = true,
                    Some(M::Tex(t)) => inst.tex = t,
                    Some(M::Format(f)) => inst.mem_format = f,
                    None => return self.err("expected memory qualifier, texture target, or format"),
                }
            }
        }

        if info.is_branch && self.eat_token(b':') {
            self.white();
            if self.uint_wrapping().is_none() {
                return self.err("expected a label");
            }
        }
        Ok(inst)
    }

    fn dcl_bracket(&mut self) -> Res<(u32, u32)> {
        self.white();
        if self.peek() == b']' && self.implied_array_size != 0 {
            self.pos += 1;
            return Ok((0, self.implied_array_size - 1));
        }
        let first = self.index()?;
        self.white();
        let mut last = first;
        if self.peek() == b'.' && self.peek_at(1) == b'.' {
            self.pos += 2;
            last = self.index()?;
        }
        self.expect(b']')?;
        if first > last {
            return self.err(format!("wrong range: first ({first}) > last ({last})"));
        }
        Ok((first, last))
    }

    fn declaration(&mut self) -> Res<Decl> {
        if !self.white() {
            return self.err("syntax error");
        }
        let file = self.file_bracket()?;
        let mut range = self.dcl_bracket()?;
        let mut dim = None;
        if self.eat_token(b'[') {
            let second = self.dcl_bracket()?;
            // The first bracket of per-vertex arrays is the primitive size, which says nothing new.
            let per_vertex = match self.stage {
                Stage::Geometry | Stage::TessEval => file == File::In,
                Stage::TessCtrl => matches!(file, File::In | File::Out),
                _ => false,
            };
            if !per_vertex {
                dim = Some(range.0);
            }
            range = second;
        }
        self.opt_writemask()?;
        let mut d = Decl {
            file,
            first: range.0,
            last: range.1,
            dim,
            array_id: 0,
            semantic: Semantic::Position,
            sid: 0,
            stream: 0,
            interpolate: Interpolate::Constant,
            location: InterpLoc::Center,
            invariant: false,
            atomic: false,
            image: ImageDecl::default(),
            sview: (Tex::Unknown, RetType::Unorm),
        };

        if self.try_item(|w| (w == "ARRAY").then_some(())).is_some() {
            self.expect(b'(')?;
            d.array_id = self.index()?;
            if d.array_id > 1023 {
                return self.err("array id out of range");
            }
            self.expect(b')')?;
        }

        if file == File::In && self.stage == Stage::Vertex {
            return Ok(d);
        }

        match file {
            File::Image => {
                match self.try_item(Tex::from_name) {
                    Some(t) => d.image.tex = t,
                    None => return self.err("expected texture target"),
                }
                enum I {
                    Raw,
                    Wr,
                    Format(Format),
                }
                while let Some(i) = self.try_item(|w| match w {
                    "RAW" => Some(I::Raw),
                    "WR" => Some(I::Wr),
                    _ => Format::from_name(w).map(I::Format),
                }) {
                    match i {
                        I::Raw => {}
                        I::Wr => d.image.writable = true,
                        I::Format(f) => d.image.format = f,
                    }
                }
            }
            File::Sview => {
                match self.try_item(Tex::from_name) {
                    Some(t) => d.sview.0 = t,
                    None => return self.err("expected texture target"),
                }
                match self.try_item(RetType::from_name) {
                    Some(t) => d.sview.1 = t,
                    None => return self.err("expected type name"),
                }
                for _ in 0..3 {
                    if self.try_item(RetType::from_name).is_none() {
                        break;
                    }
                }
            }
            File::Buffer => d.atomic = self.try_item(|w| (w == "ATOMIC").then_some(())).is_some(),
            File::Memory => {
                self.try_item(|w| matches!(w, "GLOBAL" | "SHARED" | "PRIVATE" | "INPUT").then_some(()));
            }
            _ => {
                self.try_item(|w| (w == "LOCAL").then_some(()));
                if let Some(s) = self.try_item(|w| SEMANTICS.iter().find(|s| s.0 == w).map(|s| s.1)) {
                    d.semantic = s;
                    if self.eat_token(b'[') {
                        d.sid = self.index()?;
                        self.expect(b']')?;
                    }
                }
            }
        }

        if file == File::Out && self.try_item(|w| (w == "STREAM").then_some(())).is_some() {
            self.expect(b'(')?;
            for i in 0..4 {
                if i > 0 {
                    self.expect(b',')?;
                }
                let s = self.index()?;
                if s > 3 {
                    return self.err("vertex stream out of range");
                }
                if i == 0 {
                    d.stream = s as u8;
                }
            }
            self.expect(b')')?;
        }

        let interpolate = self.try_item(|w| {
            Some(match w {
                "CONSTANT" => Interpolate::Constant,
                "LINEAR" => Interpolate::Linear,
                "PERSPECTIVE" => Interpolate::Perspective,
                "COLOR" => Interpolate::Color,
                _ => return None,
            })
        });
        d.interpolate = interpolate.unwrap_or_default();
        let location = self.try_item(|w| {
            Some(match w {
                "CENTER" => InterpLoc::Center,
                "CENTROID" => InterpLoc::Centroid,
                "SAMPLE" => InterpLoc::Sample,
                _ => return None,
            })
        });
        d.location = location.unwrap_or_default();
        d.invariant = self.try_item(|w| (w == "INVARIANT").then_some(())).is_some();
        if self.eat_token(b',') {
            return self.err("expected semantic, interpolate attribute, or invariant");
        }
        Ok(d)
    }

    fn immediate(&mut self) -> Res<Imm> {
        if self.eat(b'[') {
            if self.index()? as usize != self.num_immediates {
                return self.err("immediates must be sorted");
            }
            self.expect(b']')?;
        }
        if !self.white() {
            return self.err("syntax error");
        }
        let ty = self.try_word(|w| {
            Some(match w {
                "FLT32" => ImmType::F32,
                "UINT32" => ImmType::U32,
                "INT32" => ImmType::I32,
                "FLT64" => ImmType::F64,
                "UINT64" => ImmType::U64,
                "INT64" => ImmType::I64,
                _ => return None,
            })
        });
        let Some(ty) = ty else { return self.err("expected immediate type") };
        self.expect(b'{')?;
        let mut val = [0u32; 4];
        let step = if matches!(ty, ImmType::F32 | ImmType::U32 | ImmType::I32) { 1 } else { 2 };
        for i in (0..4).step_by(step) {
            if i > 0 {
                self.expect(b',')?;
            }
            self.white();
            let v = match ty {
                ImmType::F32 => self.float32().map(|f| (f, 0)),
                ImmType::U32 => self.uint_wrapping().map(|v| (v, 0)),
                ImmType::I32 => {
                    let neg = self.eat(b'-');
                    if !neg {
                        self.eat(b'+');
                    }
                    self.uint_wrapping().map(|v| (if neg { v.wrapping_neg() } else { v }, 0))
                }
                ImmType::F64 => self.float64(),
                ImmType::U64 | ImmType::I64 => self.int64(),
            };
            let Some(v) = v else { return self.err("expected immediate constant") };
            val[i] = v.0;
            if step == 2 {
                val[i + 1] = v.1;
            }
        }
        self.expect(b'}')?;
        self.num_immediates += 1;
        if self.num_immediates > MAX_IMMEDIATES {
            return self.err("too many immediates");
        }
        Ok(Imm { ty, val })
    }

    /// `0x` and exactly eight digits.
    fn hex32(&mut self) -> Option<u32> {
        let digits = self.text.get(self.pos + 2..self.pos + 10)?;
        if self.peek() != b'0' || self.peek_at(1) != b'x' || !digits.iter().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let v = u32::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()?;
        self.pos += 10;
        Some(v)
    }

    fn decimal(&mut self) -> Option<f64> {
        let rest = &self.text[self.pos..];
        let digits = |mut i: usize| {
            while rest.get(i).is_some_and(|b| b.is_ascii_digit()) {
                i += 1;
            }
            i
        };
        let start = matches!(rest.first(), Some(b'-' | b'+')) as usize;
        let mut end = digits(start);
        let mut has_digits = end > start;
        if rest.get(end) == Some(&b'.') {
            let e = digits(end + 1);
            has_digits |= e > end + 1;
            end = e;
        }
        if !has_digits {
            let word = rest.get(start..start + 3)?.to_ascii_lowercase();
            let v = match word.as_slice() {
                b"inf" => f64::INFINITY,
                b"nan" => f64::NAN,
                _ => return None,
            };
            self.pos += start + 3;
            return Some(if rest[0] == b'-' { -v } else { v });
        }
        if matches!(rest.get(end), Some(b'e' | b'E')) {
            let s = end + 1 + matches!(rest.get(end + 1), Some(b'-' | b'+')) as usize;
            let e = digits(s);
            if e == s {
                return None;
            }
            end = e;
        }
        let v = std::str::from_utf8(&rest[..end]).ok()?.parse().ok()?;
        self.pos += end;
        Some(v)
    }

    fn float32(&mut self) -> Option<u32> {
        if self.peek() == b'0' && self.peek_at(1) == b'x' {
            return self.hex32();
        }
        self.decimal().map(|v| (v as f32).to_bits())
    }

    fn float64(&mut self) -> Option<(u32, u32)> {
        if self.peek() == b'0' && self.peek_at(1) == b'x' {
            let lo = self.hex32()?;
            self.white();
            return Some((lo, self.hex32()?));
        }
        self.decimal().map(|v| split64(v.to_bits()))
    }

    fn int64(&mut self) -> Option<(u32, u32)> {
        let neg = self.eat(b'-');
        if !neg {
            self.eat(b'+');
        }
        let start = self.pos;
        self.uint_wrapping()?;
        let v: u64 = std::str::from_utf8(&self.text[start..self.pos]).ok()?.parse().ok()?;
        Some(split64(if neg { v.wrapping_neg() } else { v }))
    }

    fn property(&mut self) -> Res<Option<(Prop, u32)>> {
        if !self.white() {
            return self.err("syntax error");
        }
        let Some(prop) = self.try_word(Prop::from_name) else {
            log::debug!("tgsi: ignoring property {}", self.peek_word());
            while !matches!(self.peek(), 0 | b'\n') {
                self.pos += 1;
            }
            return Ok(None);
        };
        self.white();
        let value = match prop {
            Prop::GsInputPrim | Prop::GsOutputPrim => {
                self.try_word(|w| PRIMITIVES.iter().position(|p| *p == w).map(|p| p as u32))
            }
            Prop::FsCoordOrigin => self.try_word(|w| match w {
                "UPPER_LEFT" => Some(0),
                "LOWER_LEFT" => Some(1),
                _ => None,
            }),
            Prop::FsCoordPixelCenter => self.try_word(|w| match w {
                "HALF_INTEGER" => Some(0),
                "INTEGER" => Some(1),
                _ => None,
            }),
            _ => self.uint_wrapping(),
        };
        let Some(value) = value else { return self.err("bad property value") };
        if prop == Prop::GsInputPrim && self.stage == Stage::Geometry {
            self.implied_array_size = match value {
                0 => 1,
                1..=3 => 2,
                10 | 11 => 4,
                12 | 13 => 6,
                _ => 3,
            };
        }
        Ok(Some((prop, value)))
    }
}

fn split64(v: u64) -> (u32, u32) {
    (v as u32, (v >> 32) as u32)
}

impl Op {
    /// Instructions that may carry memory qualifiers, a texture target and a format.
    pub fn is_memory(self) -> bool {
        use Op::*;
        matches!(
            self,
            Load | Store
                | Resq
                | Atomuadd
                | Atomxchg
                | Atomcas
                | Atomand
                | Atomor
                | Atomxor
                | Atomumin
                | Atomumax
                | Atomimin
                | Atomimax
        )
    }
}

/// Which registers are declared, per file; constants also per buffer.
#[derive(Default)]
struct Declared {
    files: Vec<Vec<(u32, u32)>>,
    consts: Vec<Vec<(u32, u32)>>,
}

impl Declared {
    fn has(&self, file: File, dim: Option<i32>, index: i32) -> bool {
        let ranges = match (file, dim) {
            (File::Const, d) => usize::try_from(d.unwrap_or(0)).ok().and_then(|d| self.consts.get(d)),
            _ => self.files.get(file as usize),
        };
        let Ok(index) = u32::try_from(index) else { return false };
        ranges.is_some_and(|r| r.iter().any(|&(a, b)| (a..=b).contains(&index)))
    }
}

fn push_range(ranges: &mut Vec<(u32, u32)>, first: u32, last: u32) {
    // Keeps the list short for the common case of one declaration per register.
    if let Some(l) = ranges.last_mut() {
        if first == l.1 + 1 || (first >= l.0 && first <= l.1) {
            l.1 = l.1.max(last);
            return;
        }
    }
    ranges.push((first, last));
}

fn check_registers(ast: &Ast) -> Res<()> {
    let bad = |msg: String| Err(Error::Translate(msg));
    let mut decl = Declared { files: vec![Vec::new(); 15], consts: vec![Vec::new(); 32] };
    let mut num_imm = 0u32;
    let mut seen_inst = false;
    let mut ended = false;
    for item in &ast.items {
        match item {
            Item::Prop(..) => {}
            Item::Decl(_) | Item::Imm(_) if seen_inst => {
                return bad("declaration after the first instruction".into());
            }
            Item::Decl(d) => {
                if d.file == File::Null {
                    return bad("declaration of the NULL file".into());
                }
                if d.file == File::Const {
                    match decl.consts.get_mut(d.dim.unwrap_or(0) as usize) {
                        Some(r) => push_range(r, d.first, d.last),
                        None => return bad("constant buffer index out of range".into()),
                    }
                }
                push_range(&mut decl.files[d.file as usize], d.first, d.last);
                if decl.files[d.file as usize].len() > 4096 {
                    return bad("too many declarations".into());
                }
            }
            Item::Imm(_) => {
                push_range(&mut decl.files[File::Imm as usize], num_imm, num_imm);
                num_imm += 1;
            }
            Item::Inst(inst) => {
                seen_inst = true;
                if inst.op == Op::End {
                    if ended {
                        return bad("too many END instructions".into());
                    }
                    ended = true;
                }
                for r in inst.dst.iter().map(|d| &d.reg).chain(inst.src.iter().map(|s| &s.reg)) {
                    check_reg(&decl, r)?;
                }
                for o in &inst.offsets {
                    if !decl.has(o.file, None, o.index) {
                        return bad(format!("undeclared texture offset register {:?}[{}]", o.file, o.index));
                    }
                }
            }
        }
    }
    if !ended {
        return bad("missing END instruction".into());
    }
    Ok(())
}

fn check_reg(decl: &Declared, r: &Reg) -> Res<()> {
    let undeclared =
        |file: File, index: i32| Err(Error::Translate(format!("undeclared register {file:?}[{index}]")));
    if r.file == File::Null {
        return undeclared(r.file, r.index);
    }
    // Mesa numbers shared memory by kind in the declaration and from zero in the instructions.
    if r.file == File::Memory && !decl.files[r.file as usize].is_empty() {
        return Ok(());
    }
    let dim_indirect = r.dim.is_some_and(|d| d.indirect.is_some());
    if r.indirect.is_some() || dim_indirect {
        if decl.files[r.file as usize].is_empty() {
            return undeclared(r.file, r.index);
        }
    } else if !decl.has(r.file, r.dim.map(|d| d.index), r.index) {
        return undeclared(r.file, r.index);
    }
    for i in [r.indirect, r.dim.and_then(|d| d.indirect)].into_iter().flatten() {
        if !decl.has(i.file, None, i.index) {
            return undeclared(i.file, i.index);
        }
    }
    Ok(())
}
