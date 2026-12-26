//! Pipelines, samplers and depth states: what the guest's records say, and what Vulkan makes of them.

use std::rc::Rc;

use air::{Resource, Shader, Translated};
use ash::vk;

use super::format;
use super::vk::Vk;
use crate::bytes::{u8_at, u32_at};

/// The compact lists of properties of Metal: number, size and value.
pub struct Properties<'a>(&'a [u8]);

impl<'a> Properties<'a> {
    pub fn new(blob: &'a [u8]) -> Self {
        Self(blob)
    }
    pub fn get(&self, key: u8) -> Option<u32> {
        let count = usize::from(u8_at(self.0, 0));
        self.0.get(1..)?.chunks_exact(6).take(count).find(|p| p[0] == key).map(|p| u32_at(p, 2))
    }
    fn inside(&self, key: u8) -> Option<&'a [u8]> {
        self.0.get(self.get(key)? as usize..)
    }
    fn block(&self, key: u8) -> Option<Properties<'a>> {
        self.inside(key).map(Properties)
    }
    fn list(&self, key: u8) -> Vec<Properties<'a>> {
        let Some(list) = self.inside(key) else { return Vec::new() };
        let count = u32_at(list, 0).min(64) as usize;
        (0..count).filter_map(|i| list.get(u32_at(list, 4 + 4 * i) as usize..).map(Properties)).collect()
    }
}

#[derive(Debug, Clone, Hash)]
pub struct Color {
    pub index: u32,
    pub format: u32,
    blend: Option<[u32; 6]>,
    mask: u32,
}

/// A render pipeline as the guest describes it.
#[derive(Debug, Clone, Hash)]
pub struct Render {
    pub vertex: u32,
    pub fragment: u32,
    pub samples: u32,
    alpha_to_coverage: bool,
    rasterize: bool,
    pub colors: Vec<Color>,
    pub depth: u32,
    pub stencil: u32,
    /// Location, format, offset, buffer.
    attributes: Vec<[u32; 4]>,
    /// Buffer, step function, stride.
    layouts: Vec<[u32; 3]>,
}

impl Render {
    pub fn read(record: &[u8]) -> Self {
        let p = Properties::new(record.get(16..).unwrap_or_default());
        let get = |key, or| p.get(key).unwrap_or(or);
        let colors = p.list(8);
        let colors = colors.iter().filter_map(|c| {
            let v = |key, or| c.get(key).unwrap_or(or);
            let blend = (v(2, 0) != 0).then(|| [v(3, 1), v(4, 0), v(5, 0), v(6, 1), v(7, 0), v(8, 0)]);
            Some(Color { index: v(0, 0), format: c.get(1).filter(|&f| f != 0)?, blend, mask: v(9, 15) })
        });
        let input = p.block(3);
        let list = |key| input.as_ref().map_or_else(Vec::new, |i| i.list(key));
        Self {
            vertex: get(1, 0),
            fragment: get(2, 0),
            samples: get(4, 1).clamp(1, 8),
            alpha_to_coverage: get(5, 0) != 0,
            rasterize: get(7, 1) != 0,
            colors: colors.filter(|c| c.index < 8).collect(),
            depth: get(9, 0),
            stencil: get(10, 0),
            attributes: list(0).iter().map(|a| [0, 1, 2, 3].map(|k| a.get(k).unwrap_or(0))).collect(),
            layouts: list(1).iter().map(|l| [l.get(0).unwrap_or(0), l.get(1).unwrap_or(1), l.get(3).unwrap_or(0)]).collect(),
        }
    }
}

/// What the commands add to a pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Variant {
    pub topology: vk::PrimitiveTopology,
    /// Slots, one per bit, of the samplers that take pixels: vertex and fragment.
    pub pixels: [u32; 2],
    pub threadgroup: [u32; 3],
}

/// A stage of a pipeline that is ready.
pub struct Stage {
    pub code: Translated,
    pub set: vk::DescriptorSetLayout,
}

pub struct Pipeline {
    pub handle: vk::Pipeline,
    pub layout: vk::PipelineLayout,
    pub stages: Vec<Stage>,
    /// Slots of the buffers the fixed part of the card reads.
    pub inputs: Vec<u32>,
}

fn slots(bits: u32) -> Vec<u32> {
    (0..32).filter(|i| bits >> i & 1 != 0).collect()
}

fn stage(vk: &Vk, code: Translated, flags: vk::ShaderStageFlags) -> Result<Stage, String> {
    let bindings: Vec<_> = code
        .bindings
        .iter()
        .map(|b| {
            let kind = match b.resource {
                Resource::Addresses => vk::DescriptorType::UNIFORM_BUFFER,
                Resource::Texture { .. } => vk::DescriptorType::SAMPLED_IMAGE,
                Resource::Image { .. } => vk::DescriptorType::STORAGE_IMAGE,
                Resource::Sampler { .. } | Resource::Fixed(_) => vk::DescriptorType::SAMPLER,
            };
            vk::DescriptorSetLayoutBinding::default().binding(b.binding).descriptor_type(kind).descriptor_count(1).stage_flags(flags)
        })
        .collect();
    let info = vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings);
    let set = unsafe { vk.device.create_descriptor_set_layout(&info, None) }.map_err(|e| e.to_string())?;
    Ok(Stage { code, set })
}

fn layout(vk: &Vk, stages: &[Stage]) -> Result<vk::PipelineLayout, String> {
    let sets: Vec<_> = stages.iter().map(|s| s.set).collect();
    unsafe { vk.device.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&sets), None) }.map_err(|e| e.to_string())
}

fn module(vk: &Vk, words: &[u32]) -> Result<vk::ShaderModule, String> {
    unsafe { vk.device.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(words), None) }.map_err(|e| e.to_string())
}

pub fn compute(vk: &Vk, shader: &Shader, v: &Variant) -> Result<Pipeline, String> {
    let options = air::Options { pixel_samplers: slots(v.pixels[0]), threadgroup: v.threadgroup, ..Default::default() };
    let code = air::translate(shader, &options).map_err(|e| e.to_string())?;
    let stages = vec![stage(vk, code, vk::ShaderStageFlags::COMPUTE)?];
    let layout = layout(vk, &stages)?;
    let module = module(vk, &stages[0].code.words)?;
    let main = vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::COMPUTE).module(module).name(c"main");
    let info = [vk::ComputePipelineCreateInfo::default().stage(main).layout(layout)];
    let made = unsafe { vk.device.create_compute_pipelines(vk::PipelineCache::null(), &info, None) };
    unsafe { vk.device.destroy_shader_module(module, None) };
    let handle = made.map_err(|e| e.1.to_string())?[0];
    Ok(Pipeline { handle, layout, stages, inputs: Vec::new() })
}

pub fn render(vk: &Vk, r: &Render, vertex: &Shader, fragment: Option<&Shader>, v: &Variant) -> Result<Pipeline, String> {
    let options = air::Options {
        pixel_samplers: slots(v.pixels[0]),
        points: v.topology == vk::PrimitiveTopology::POINT_LIST,
        ..Default::default()
    };
    let first = air::translate(vertex, &options).map_err(|e| format!("{}: {e}", vertex.name))?;
    let options = air::Options { set: 1, links: first.links.clone(), pixel_samplers: slots(v.pixels[1]), ..Default::default() };
    let mut stages = vec![stage(vk, first, vk::ShaderStageFlags::VERTEX)?];
    if let Some(f) = fragment {
        let code = air::translate(f, &options).map_err(|e| format!("{}: {e}", f.name))?;
        stages.push(stage(vk, code, vk::ShaderStageFlags::FRAGMENT)?);
    }
    let layout = layout(vk, &stages)?;

    let mut attributes = Vec::new();
    for &location in &stages[0].code.attributes {
        let a = r.attributes.iter().find(|a| a[0] == location).ok_or("an attribute without a description")?;
        let format = format::vertex(a[1]).ok_or_else(|| format!("attributes of format {}", a[1]))?;
        attributes.push(vk::VertexInputAttributeDescription { location, binding: a[3], format, offset: a[2] });
    }
    let mut inputs: Vec<u32> = attributes.iter().map(|a| a.binding).collect();
    inputs.sort_unstable();
    inputs.dedup();
    let bindings: Vec<_> = inputs
        .iter()
        .map(|&binding| {
            let [_, step, stride] = r.layouts.iter().find(|l| l[0] == binding).copied().unwrap_or([binding, 1, 0]);
            let input_rate = if step == 2 { vk::VertexInputRate::INSTANCE } else { vk::VertexInputRate::VERTEX };
            vk::VertexInputBindingDescription { binding, stride: if step == 0 { 0 } else { stride }, input_rate }
        })
        .collect();
    let input = vk::PipelineVertexInputStateCreateInfo::default().vertex_attribute_descriptions(&attributes).vertex_binding_descriptions(&bindings);

    let count = r.colors.iter().map(|c| c.index + 1).max().unwrap_or(0) as usize;
    let mut formats = vec![vk::Format::UNDEFINED; count];
    let mut blends = vec![vk::PipelineColorBlendAttachmentState::default(); count];
    for c in &r.colors {
        let f = format::pixel(c.format).ok_or_else(|| format!("colours of format {}", c.format))?;
        formats[c.index as usize] = f.vk;
        let mut b = vk::PipelineColorBlendAttachmentState::default().color_write_mask(format::mask(c.mask));
        if let Some([sc, dc, oc, sa, da, oa]) = c.blend {
            b = b
                .blend_enable(true)
                .src_color_blend_factor(format::factor(sc))
                .dst_color_blend_factor(format::factor(dc))
                .color_blend_op(format::operation(oc))
                .src_alpha_blend_factor(format::factor(sa))
                .dst_alpha_blend_factor(format::factor(da))
                .alpha_blend_op(format::operation(oa));
        }
        blends[c.index as usize] = b;
    }
    let target = |f: u32| format::pixel(f).map_or(vk::Format::UNDEFINED, |f| f.vk);
    let mut rendering = vk::PipelineRenderingCreateInfo::default()
        .color_attachment_formats(&formats)
        .depth_attachment_format(target(r.depth))
        .stencil_attachment_format(target(r.stencil));
    let assembly = vk::PipelineInputAssemblyStateCreateInfo::default().topology(v.topology);
    let viewport = vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1);
    let raster = vk::PipelineRasterizationStateCreateInfo::default().rasterizer_discard_enable(!r.rasterize).line_width(1.0);
    let samples = vk::PipelineMultisampleStateCreateInfo::default()
        .rasterization_samples(vk::SampleCountFlags::from_raw(r.samples))
        .alpha_to_coverage_enable(r.alpha_to_coverage);
    let depth = vk::PipelineDepthStencilStateCreateInfo::default();
    let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&blends);
    use vk::DynamicState as D;
    let changing = [
        D::VIEWPORT, D::SCISSOR, D::DEPTH_BIAS, D::DEPTH_BIAS_ENABLE, D::BLEND_CONSTANTS, D::CULL_MODE, D::FRONT_FACE,
        D::DEPTH_TEST_ENABLE, D::DEPTH_WRITE_ENABLE, D::DEPTH_COMPARE_OP, D::STENCIL_TEST_ENABLE, D::STENCIL_OP,
        D::STENCIL_COMPARE_MASK, D::STENCIL_WRITE_MASK, D::STENCIL_REFERENCE, D::PRIMITIVE_RESTART_ENABLE,
    ];
    let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&changing);
    let mut modules = Vec::new();
    for s in &stages {
        modules.push(module(vk, &s.code.words)?);
    }
    let kinds = [vk::ShaderStageFlags::VERTEX, vk::ShaderStageFlags::FRAGMENT];
    let mains: Vec<_> = modules.iter().zip(kinds).map(|(&m, s)| vk::PipelineShaderStageCreateInfo::default().stage(s).module(m).name(c"main")).collect();
    let info = [vk::GraphicsPipelineCreateInfo::default()
        .stages(&mains)
        .vertex_input_state(&input)
        .input_assembly_state(&assembly)
        .viewport_state(&viewport)
        .rasterization_state(&raster)
        .multisample_state(&samples)
        .depth_stencil_state(&depth)
        .color_blend_state(&blend)
        .dynamic_state(&dynamic)
        .layout(layout)
        .push_next(&mut rendering)];
    let made = unsafe { vk.device.create_graphics_pipelines(vk::PipelineCache::null(), &info, None) };
    modules.into_iter().for_each(|m| unsafe { vk.device.destroy_shader_module(m, None) });
    let handle = made.map_err(|e| e.1.to_string())?[0];
    Ok(Pipeline { handle, layout, stages, inputs })
}

/// A sampler, with the numbers of Metal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Sampler {
    mag: bool,
    min: bool,
    /// 0 none, 1 nearest, 2 linear.
    mip: u32,
    address: [vk::SamplerAddressMode; 3],
    border: vk::BorderColor,
    anisotropy: u32,
    compare: u32,
    lod: [u32; 2],
    pub pixels: bool,
}

impl Sampler {
    /// Of a record: a state object of kind 3.
    pub fn read(record: &[u8]) -> Self {
        use vk::SamplerAddressMode as A;
        let bits = u32_at(record, 12);
        let part = |at: u32, n: u32| bits >> at & ((1 << n) - 1);
        let address = [8, 12, 16].map(|at| match part(at, 4) {
            0 => A::CLAMP_TO_EDGE,
            1 => A::MIRROR_CLAMP_TO_EDGE,
            2 => A::REPEAT,
            3 => A::MIRRORED_REPEAT,
            _ => A::CLAMP_TO_BORDER,
        });
        let border = match part(20, 4) {
            1 => vk::BorderColor::FLOAT_OPAQUE_BLACK,
            2 => vk::BorderColor::FLOAT_OPAQUE_WHITE,
            _ => vk::BorderColor::FLOAT_TRANSPARENT_BLACK,
        };
        Self {
            min: part(0, 2) == 1,
            mag: part(2, 2) == 1,
            compare: part(5, 3),
            address,
            border,
            mip: part(24, 2),
            anisotropy: part(26, 5),
            pixels: part(31, 1) == 0,
            lod: [u32_at(record, 20), u32_at(record, 24)],
        }
    }

    pub fn fixed(f: air::translate::FixedSampler) -> Self {
        use vk::SamplerAddressMode as A;
        let half = |bits: u64| half_to_f32(bits as u16).to_bits();
        Self {
            min: f.linear_min(),
            mag: f.linear_mag(),
            mip: f.mip(),
            address: [0, 1, 2].map(|axis| match f.address(axis) {
                1 => A::CLAMP_TO_EDGE,
                2 => A::REPEAT,
                3 => A::MIRRORED_REPEAT,
                _ => A::CLAMP_TO_BORDER,
            }),
            border: vk::BorderColor::FLOAT_TRANSPARENT_BLACK,
            anisotropy: 1,
            compare: 0,
            lod: [half(f.0 >> 24), half(f.0 >> 40)],
            pixels: f.pixels(),
        }
    }

    pub fn plain() -> Self {
        Self::fixed(air::translate::FixedSampler(0x7BFF << 40 | 1 << 11 | 1 << 9 | 0b001_001_001))
    }

    pub fn make(&self, vk: &Vk) -> Option<vk::Sampler> {
        let filter = |linear| if linear { vk::Filter::LINEAR } else { vk::Filter::NEAREST };
        let [low, high] = self.lod.map(|b| Some(f32::from_bits(b)).filter(|f| f.is_finite()).unwrap_or(1000.0).clamp(0.0, 1000.0));
        let info = vk::SamplerCreateInfo::default()
            .min_filter(filter(self.min))
            .mag_filter(filter(self.mag))
            .mipmap_mode(if self.mip == 2 { vk::SamplerMipmapMode::LINEAR } else { vk::SamplerMipmapMode::NEAREST })
            .address_mode_u(self.address[0])
            .address_mode_v(self.address[1])
            .address_mode_w(self.address[2])
            .border_color(self.border)
            .compare_enable(self.compare != 0)
            .compare_op(format::compare(self.compare))
            .min_lod(low)
            // Without levels the first is used, but reducing and enlarging still differ.
            .max_lod(if self.mip == 0 { low.max(0.25) } else { high.max(low) });
        unsafe { vk.device.create_sampler(&info, None) }.ok()
    }
}

fn half_to_f32(h: u16) -> f32 {
    let (sign, exponent, fraction) = (if h >> 15 != 0 { -1.0 } else { 1.0 }, i32::from(h >> 10 & 31), f32::from(h & 1023));
    sign * match exponent {
        0 => fraction * 2f32.powi(-24),
        31 => f32::INFINITY,
        e => (1.0 + fraction / 1024.0) * 2f32.powi(e - 15),
    }
}

/// Depth and stencil tests: a state object of kind 4.
#[derive(Debug, Clone, Copy)]
pub struct DepthStencil {
    pub compare: vk::CompareOp,
    pub write: bool,
    /// Front and back.
    pub stencil: [Option<Face>; 2],
}

#[derive(Debug, Clone, Copy)]
pub struct Face {
    pub compare: vk::CompareOp,
    /// When the stencil test fails, when the depth test does, and when both pass.
    pub fail: vk::StencilOp,
    pub depth_fail: vk::StencilOp,
    pub pass: vk::StencilOp,
    pub read: u32,
    pub write: u32,
}

impl Default for DepthStencil {
    fn default() -> Self {
        Self { compare: vk::CompareOp::ALWAYS, write: false, stencil: [None; 2] }
    }
}

impl DepthStencil {
    pub fn read(record: &[u8]) -> Self {
        let bits = u32_at(record, 12);
        let face = |i: usize| {
            let (at, there) = (16 + 12 * i, bits >> (4 + i) & 1 != 0);
            let f = u32_at(record, at);
            there.then(|| Face {
                compare: format::compare(f),
                fail: format::stencil(f >> 3),
                depth_fail: format::stencil(f >> 6),
                pass: format::stencil(f >> 9),
                read: u32_at(record, at + 4),
                write: u32_at(record, at + 8),
            })
        };
        Self { compare: format::compare(bits), write: bits >> 3 & 1 != 0, stencil: [face(0), face(1)] }
    }
}

/// The parts a pipeline is made of, and the pipelines made of them so far.
pub struct Source {
    pub render: Option<Render>,
    /// Vertex and fragment, or the kernel.
    pub shaders: Vec<Rc<Shader>>,
    pub made: Vec<(Variant, Option<Rc<Pipeline>>)>,
}
