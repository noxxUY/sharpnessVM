//! The commands of the encoders: draws, kernels and copies.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use air::Resource;
use air::translate::Dimension;
use ash::vk as v;

use super::format;
use super::image::{Image, View};
use super::state::{DepthStencil, Pipeline, Sampler, Source, Variant};
use super::{Gpu, Guest, Name};
use crate::bytes::{u8_at, u16_at, u32_at, u64_at};

const BUFFERS: usize = 31;
const TEXTURES: usize = 128;
const SAMPLERS: usize = 16;

const RENDER: u8 = 0;
const COMPUTE: u8 = 1;
const BLIT: u8 = 2;

#[derive(Default)]
pub struct Written {
    pub images: HashSet<Name>,
    pub buffers: HashSet<Name>,
}

/// What is bound to a stage.
#[derive(Clone)]
struct Bound {
    buffers: [(u32, u64); BUFFERS],
    textures: [u32; TEXTURES],
    samplers: [u32; SAMPLERS],
}

impl Default for Bound {
    fn default() -> Self {
        Self { buffers: [(0, 0); BUFFERS], textures: [0; TEXTURES], samplers: [0; SAMPLERS] }
    }
}

/// An attachment of a pass, ready to be used again after a pause.
#[derive(Clone, Copy)]
struct Target {
    view: v::ImageView,
    resolve: Option<v::ImageView>,
    load: v::AttachmentLoadOp,
    store: v::AttachmentStoreOp,
    clear: v::ClearValue,
}

impl Target {
    fn info(&self, color: bool) -> v::RenderingAttachmentInfo<'static> {
        let general = v::ImageLayout::GENERAL;
        let info = v::RenderingAttachmentInfo::default()
            .image_view(self.view)
            .image_layout(general)
            .load_op(self.load)
            .store_op(self.store)
            .clear_value(self.clear);
        match self.resolve {
            Some(r) => info.resolve_image_view(r).resolve_image_layout(general).resolve_mode(if color {
                v::ResolveModeFlags::AVERAGE
            } else {
                v::ResolveModeFlags::SAMPLE_ZERO
            }),
            None => info,
        }
    }
}

#[derive(Clone, Default)]
struct Pass {
    size: (u32, u32),
    layers: u32,
    colors: Vec<Option<Target>>,
    depth: Option<Target>,
    stencil: Option<Target>,
    /// Texture, level and slice of each colour.
    names: Vec<(u32, u32, u32)>,
    /// The part of each colour whose copy is up to date.
    copied: [Option<v::Rect2D>; 8],
    open: bool,
}

/// What the draws of a pass use; Metal's values at its start.
#[derive(Clone)]
struct Drawing {
    vertex: Bound,
    fragment: Bound,
    pipeline: Option<Rc<RefCell<Source>>>,
    viewport: v::Viewport,
    scissor: v::Rect2D,
    cull: u32,
    winding: u32,
    bias: [f32; 3],
    blend: [f32; 4],
    stencil: [u32; 2],
    depth: DepthStencil,
}

pub struct Encoder<'a, 'g> {
    gpu: &'a mut Gpu,
    guest: Guest<'g>,
    written: &'a mut Written,
    pass: Pass,
    drawing: Drawing,
    kernel: Bound,
    kernel_pipeline: Option<Rc<RefCell<Source>>>,
}

/// Count, instances, first and base instance, and the indices: address in the buffer, type, buffer, base vertex.
struct Draw {
    kind: u32,
    first: u32,
    count: u32,
    instances: u32,
    base_instance: u32,
    indices: Option<(u32, u64, v::IndexType, i32)>,
}

impl<'a, 'g> Encoder<'a, 'g> {
    pub fn new(gpu: &'a mut Gpu, guest: Guest<'g>, written: &'a mut Written) -> Self {
        let drawing = Drawing {
            vertex: Bound::default(),
            fragment: Bound::default(),
            pipeline: None,
            viewport: v::Viewport::default(),
            scissor: v::Rect2D::default(),
            cull: 0,
            winding: 0,
            bias: [0.0; 3],
            blend: [0.0; 4],
            stencil: [0; 2],
            depth: DepthStencil::default(),
        };
        Self { gpu, guest, written, pass: Pass::default(), drawing, kernel: Bound::default(), kernel_pipeline: None }
    }

    pub fn streams(mut self, streams: &[Vec<u8>]) {
        for s in streams {
            let (end, encoder, continues, continued) = ((u32_at(s, 0) as usize).min(s.len()), u8_at(s, 4), u8_at(s, 5) != 0, u8_at(s, 6) != 0);
            if !continues {
                self.pause();
                self.gpu.vk.barrier(self.gpu.list);
                self.kernel = Bound::default();
                self.kernel_pipeline = None;
            }
            let mut at = 8;
            while at + 8 <= end {
                let (command, length) = (u32_at(s, at), u32_at(s, at + 4) as usize);
                let Some(data) = at.checked_add(length).filter(|_| length >= 8).and_then(|e| s.get(at + 8..e)) else { break };
                let done = match encoder {
                    RENDER => self.render(command, data),
                    COMPUTE => self.compute(command, data),
                    BLIT => self.blit(command, data),
                    _ => Some(()),
                };
                if done.is_none() {
                    self.gpu.complain(format!("encoder {encoder} command {command:#x} could not be done"));
                }
                at += length;
            }
            if !continued {
                self.pause();
            }
        }
        self.pause();
    }

    /// Ends the pass for the card; [`Self::resume`] goes on where it was.
    fn pause(&mut self) {
        if std::mem::take(&mut self.pass.open) {
            unsafe { self.gpu.vk.device.cmd_end_rendering(self.gpu.list) };
        }
    }

    fn resume(&mut self) {
        if std::mem::replace(&mut self.pass.open, true) {
            return;
        }
        let p = &mut self.pass;
        let colors: Vec<_> = p.colors.iter().map(|c| c.map_or(v::RenderingAttachmentInfo::default(), |c| c.info(true))).collect();
        let (depth, stencil) = (p.depth.map(|d| d.info(false)), p.stencil.map(|d| d.info(false)));
        let area = v::Rect2D { offset: v::Offset2D::default(), extent: v::Extent2D { width: p.size.0, height: p.size.1 } };
        let mut info = v::RenderingInfo::default().render_area(area).layer_count(p.layers.max(1)).color_attachments(&colors);
        if let Some(d) = &depth {
            info = info.depth_attachment(d);
        }
        if let Some(s) = &stencil {
            info = info.stencil_attachment(s);
        }
        unsafe { self.gpu.vk.device.cmd_begin_rendering(self.gpu.list, &info) };
        // After a pause, what is there stays.
        for t in p.colors.iter_mut().flatten().chain(&mut p.depth).chain(&mut p.stencil) {
            t.load = v::AttachmentLoadOp::LOAD;
        }
    }

    /// The common part of an attachment. `aspect`: which part of a texture of depth and stencil.
    fn target(&mut self, a: &[u8], aspect: v::ImageAspectFlags, clear: v::ClearValue) -> Option<Target> {
        let (texture, resolve) = (u32_at(a, 0), u32_at(a, 4));
        if texture == 0 {
            return None;
        }
        let mut view = |reference: u32, at: usize| {
            let name = (self.guest.number, reference);
            let Some(i) = self.gpu.image(self.guest, reference) else {
                self.gpu.complain(format!("target {reference} cannot be made"));
                return None;
            };
            let (level, slice, plane) = (u32::from(u16_at(a, at)), u32::from(u16_at(a, at + 2)), u32::from(u16_at(a, at + 4)));
            let layer = if i.kind == v::ImageViewType::TYPE_3D { plane } else { slice };
            let size = ((i.size.0 >> level.min(31)).max(1), (i.size.1 >> level.min(31)).max(1));
            let v = View { kind: v::ImageViewType::TYPE_2D, format: i.format.vk, aspect, levels: (level, 1), layers: (layer, 1), alpha: false };
            let made = self.gpu.images.get_mut(&name)?.view(&self.gpu.vk, v)?;
            self.written.images.insert(name);
            self.pass.size = if self.pass.size == (0, 0) { size } else { (self.pass.size.0.min(size.0), self.pass.size.1.min(size.1)) };
            Some(made)
        };
        let made = view(texture, 8)?;
        let store = u16_at(a, 0x16);
        let resolve = if matches!(store, 2 | 3) && resolve != 0 { view(resolve, 14) } else { None };
        let load = if u16_at(a, 0x14) == 2 { v::AttachmentLoadOp::CLEAR } else { v::AttachmentLoadOp::LOAD };
        Some(Target { view: made, resolve, load, store: v::AttachmentStoreOp::STORE, clear })
    }

    fn start(&mut self, d: &[u8]) -> Option<()> {
        self.pause();
        self.pass = Pass { layers: 1, ..Pass::default() };
        let f64_at = |at: usize| f64::from_bits(u64_at(d, at));
        let value = |depth, stencil| v::ClearValue { depth_stencil: v::ClearDepthStencilValue { depth, stencil } };
        self.pass.depth = self.target(d, v::ImageAspectFlags::DEPTH, value((f64_at(0x1C) as f32).clamp(0.0, 1.0), 0));
        self.pass.stencil = self.target(d.get(0x28..)?, v::ImageAspectFlags::STENCIL, value(0.0, u32_at(d, 0x28 + 0x1C)));
        for i in 0..8 {
            let at = 0x4C + 0x3C * i;
            let float32 = [0, 1, 2, 3].map(|k| f64_at(at + 0x1C + 8 * k) as f32);
            let clear = v::ClearValue { color: v::ClearColorValue { float32 } };
            let t = self.target(d.get(at..)?, v::ImageAspectFlags::COLOR, clear);
            self.pass.colors.push(t);
            self.pass.names.push((u32_at(d, at), u32::from(u16_at(d, at + 8)), u32::from(u16_at(d, at + 10))));
        }
        while self.pass.colors.last().is_some_and(Option::is_none) {
            self.pass.colors.pop();
        }
        let (w, h) = self.pass.size;
        let new = Encoder::new(self.gpu, self.guest, self.written).drawing;
        self.drawing = new;
        self.drawing.viewport = v::Viewport { x: 0.0, y: h as f32, width: w as f32, height: -(h as f32), min_depth: 0.0, max_depth: 1.0 };
        self.drawing.scissor = v::Rect2D { offset: v::Offset2D::default(), extent: v::Extent2D { width: w, height: h } };
        if (w, h) != (0, 0) {
            self.resume(); // a pass without draws still clears
        }
        Some(())
    }

    fn render(&mut self, command: u32, d: &[u8]) -> Option<()> {
        let f32_at = |at| f32::from_bits(u32_at(d, at));
        let f64_at = |at| f64::from_bits(u64_at(d, at)) as f32;
        let long = |at| u32::try_from(u64_at(d, at)).ok();
        let short = |at| u32::from(u16_at(d, at));
        match command {
            0x1A => return self.start(d),
            0x00 | 0x01 => {
                let (first, count) = if command == 0 { (long(4)?, long(12)?) } else { (short(4), short(6)) };
                return self.draw(&Draw { kind: u32_at(d, 0), first, count, instances: 1, base_instance: 0, indices: None });
            }
            0x02..=0x05 => {
                let based = command >= 4;
                let v: Vec<u32> = if command & 1 == 0 {
                    (0..3 + usize::from(based)).map(|i| long(8 * i)).collect::<Option<_>>()?
                } else {
                    (0..3 + usize::from(based)).map(|i| short(2 * i)).collect()
                };
                let kind = short(v.len() * if command & 1 == 0 { 8 } else { 2 });
                let base_instance = if based { v[3] } else { 0 };
                return self.draw(&Draw { kind, first: v[0], count: v[1], instances: v[2], base_instance, indices: None });
            }
            0x06..=0x0B | 0x1C | 0x1D => {
                let index = if short(2) == 1 { v::IndexType::UINT32 } else { v::IndexType::UINT16 };
                let wide = command & 1 == 0;
                let get = |i: usize| if wide { Some(u64_at(d, 8 + 8 * i)) } else { Some(u64::from(u16_at(d, 8 + 2 * i))) };
                let small = |i: usize| u32::try_from(get(i)?).ok();
                let mut r = Draw { kind: short(0), first: 0, count: 0, instances: 1, base_instance: 0, indices: None };
                let offset;
                let mut base = 0;
                if command < 0x0A {
                    (r.count, offset) = (small(0)?, get(1)?);
                    if command >= 8 {
                        r.instances = small(2)?;
                    }
                } else {
                    (offset, r.count, r.instances, r.base_instance) = (get(0)?, small(1)?, small(2)?, small(4)?);
                    base = if wide { u64_at(d, 32) as i32 } else if command == 0x1D { i32::from(u16_at(d, 14) as i16) } else { i32::from(u16_at(d, 14)) };
                }
                r.indices = Some((u32_at(d, 4), offset, index, base));
                return self.draw(&r);
            }
            0x65 => self.drawing.blend = [0, 4, 8, 12].map(f32_at),
            0x68 => self.drawing.depth = self.gpu.depth(self.guest, u32_at(d, 0)),
            0x6B => self.drawing.cull = u32_at(d, 0),
            0x73 => self.drawing.winding = u32_at(d, 0),
            0x6C => self.drawing.bias = [0, 4, 8].map(f32_at),
            0x74 => {
                self.drawing.pipeline = self.gpu.source(self.guest, u32_at(d, 0));
                self.drawing.pipeline.as_ref()?;
            }
            0x75 => self.scissor(d),
            0x76 => self.scissor(d.get(8..)?),
            0x77 => self.drawing.stencil = [u32_at(d, 0), u32_at(d, 4)],
            0x82 | 0x83 => {
                let at = if command == 0x83 { 4 } else { 0 };
                let [x, y, w, h, near, far] = [0, 1, 2, 3, 4, 5].map(|i| f64_at(at + 8 * i));
                // Up is up: Vulkan's is the other way round.
                self.drawing.viewport = v::Viewport { x, y: y + h, width: w, height: -h, min_depth: near.clamp(0.0, 1.0), max_depth: far.clamp(0.0, 1.0) };
            }
            0x7D | 0x6E | 0x7E | 0x6F | 0x7F | 0x70 | 0x80 | 0x71 | 0x81 | 0x72 => {
                let vertex = command >= 0x7D;
                let bound = if vertex { &mut self.drawing.vertex } else { &mut self.drawing.fragment };
                return bound.set(command - if vertex { 0x7D } else { 0x6E }, d);
            }
            // What was drawn is read after this.
            0x17 | 0x85 => {
                self.pause();
                self.gpu.vk.barrier(self.gpu.list);
                self.pass.copied = [None; 8];
            }
            // Store actions decided later (everything is stored), fences and lists of what is used: nothing to do.
            0x66 | 0x67 | 0x69 | 0x6A | 0x78 | 0x79 | 0x18 | 0x19 | 0x86 | 0x87 | 0x89 | 0x1B | 0x1E | 0x1F | 0x88 => {}
            _ => return None,
        }
        Some(())
    }

    fn scissor(&mut self, d: &[u8]) {
        let (w, h) = self.pass.size;
        let part = |at, all: u32| u64_at(d, at).min(u64::from(all)) as u32;
        let (x, y) = (part(0, w), part(8, h));
        let extent = v::Extent2D { width: part(16, w - x), height: part(24, h - y) };
        self.drawing.scissor = v::Rect2D { offset: v::Offset2D { x: x as i32, y: y as i32 }, extent };
    }

    /// Makes and fills the descriptor sets of a pipeline.
    fn bind(&mut self, p: &Pipeline, bound: &[&Bound]) -> Option<Vec<v::DescriptorSet>> {
        enum What {
            Buffer(v::DescriptorBufferInfo),
            Image(v::DescriptorType, v::DescriptorImageInfo),
        }
        let layouts: Vec<_> = p.stages.iter().map(|s| s.set).collect();
        let sets = self.gpu.sets(&layouts)?;
        let mut all = Vec::new();
        for ((stage, bound), &set) in p.stages.iter().zip(bound).zip(&sets) {
            for b in &stage.code.bindings {
                let what = match b.resource {
                    Resource::Addresses => {
                        let mut table = Vec::new();
                        for &slot in &stage.code.buffers {
                            let (reference, offset) = bound.buffers.get(slot as usize).copied().unwrap_or_default();
                            let buffer = if reference == 0 { None } else { self.gpu.buffer(self.guest, reference) };
                            // An empty slot, or an offset past the end, reads zeros.
                            let address = match buffer.filter(|b| offset < b.size) {
                                Some(b) => b.address + offset,
                                None => self.nothing()?,
                            };
                            table.extend(address.to_le_bytes());
                        }
                        let part = self.gpu.arena.take(&mut self.gpu.vk, table.len() as u64).ok()?;
                        unsafe { part.bytes() }.copy_from_slice(&table);
                        What::Buffer(v::DescriptorBufferInfo { buffer: part.buffer.handle, offset: part.offset, range: part.size })
                    }
                    Resource::Texture { slot, dimension, array, .. } | Resource::Image { slot, dimension, array, .. } => {
                        let stores = matches!(b.resource, Resource::Image { .. });
                        let reference = bound.textures.get(slot as usize).copied().unwrap_or(0);
                        let view = if reference == 0 { None } else { self.texture(reference, dimension, array, stores) };
                        let kind = if stores { v::DescriptorType::STORAGE_IMAGE } else { v::DescriptorType::SAMPLED_IMAGE };
                        let image_layout = v::ImageLayout::GENERAL;
                        What::Image(kind, v::DescriptorImageInfo { image_view: view.unwrap_or_default(), image_layout, ..Default::default() })
                    }
                    Resource::Sampler { .. } | Resource::Fixed(_) => {
                        let s = match b.resource {
                            Resource::Fixed(f) => Sampler::fixed(f),
                            Resource::Sampler { slot } => self.named_sampler(bound, slot as usize).unwrap_or_else(Sampler::plain),
                            _ => Sampler::plain(),
                        };
                        What::Image(v::DescriptorType::SAMPLER, v::DescriptorImageInfo { sampler: self.gpu.sampler(s), ..Default::default() })
                    }
                };
                all.push((set, b.binding, what));
            }
        }
        let writes: Vec<_> = all
            .iter()
            .map(|(set, binding, what)| {
                let w = v::WriteDescriptorSet::default().dst_set(*set).dst_binding(*binding);
                match what {
                    What::Buffer(b) => w.descriptor_type(v::DescriptorType::UNIFORM_BUFFER).buffer_info(std::slice::from_ref(b)),
                    What::Image(kind, i) => w.descriptor_type(*kind).image_info(std::slice::from_ref(i)),
                }
            })
            .collect();
        unsafe { self.gpu.vk.device.update_descriptor_sets(&writes, &[]) };
        Some(sets)
    }

    fn named_sampler(&mut self, bound: &Bound, slot: usize) -> Option<Sampler> {
        let reference = bound.samplers.get(slot).copied().filter(|&r| r != 0)?;
        self.gpu.sampler_named(self.guest, reference)
    }

    /// Address of zeros.
    fn nothing(&mut self) -> Option<u64> {
        let part = self.gpu.arena.take(&mut self.gpu.vk, 4096).ok()?;
        unsafe { part.bytes() }.fill(0);
        Some(part.buffer.address + part.offset)
    }

    fn texture(&mut self, reference: u32, dimension: Dimension, array: bool, stores: bool) -> Option<v::ImageView> {
        let name = (self.guest.number, reference);
        if !stores && dimension == Dimension::D2 && !array && self.pass.size != (0, 0) && let Some(n) = self.pass.names.iter().position(|t| t.0 == reference) {
            return self.target_copy(n);
        }
        let i = self.gpu.image(self.guest, reference)?;
        let mut view = i.whole();
        use v::ImageViewType as V;
        // The shader decides how it looks at it; the view has to agree.
        view.kind = match (dimension, array) {
            (Dimension::D1, false) => V::TYPE_1D,
            (Dimension::D1, true) => V::TYPE_1D_ARRAY,
            (Dimension::D2, false) => V::TYPE_2D,
            (Dimension::D2, true) => V::TYPE_2D_ARRAY,
            (Dimension::D3, _) => V::TYPE_3D,
            (Dimension::Cube, false) => V::CUBE,
            (Dimension::Cube, true) => V::CUBE_ARRAY,
        };
        let sides = |k: V| match k {
            V::TYPE_1D | V::TYPE_1D_ARRAY => 1,
            V::TYPE_3D => 3,
            _ => 2,
        };
        if sides(view.kind) != sides(i.kind) || matches!(view.kind, V::CUBE | V::CUBE_ARRAY) && i.layers < 6 {
            return None;
        }
        if !array {
            view.layers.1 = if view.kind == V::CUBE { 6 } else { 1 };
        }
        if stores {
            view.levels.1 = 1;
            view.alpha = false;
            self.written.images.insert(name);
        }
        self.gpu.images.get_mut(&name)?.view(&self.gpu.vk, view)
    }

    /// A copy of colour `n` of the pass, for a draw that reads it: Vulkan does not let a target be read. As in Metal,
    /// what the draws since the last barrier did may be missing.
    fn target_copy(&mut self, n: usize) -> Option<v::ImageView> {
        let (reference, level, slice) = self.pass.names[n];
        let i = self.gpu.image(self.guest, reference)?;
        let (from, format, samples) = (i.handle, i.format, i.samples);
        let size = ((i.size.0 >> level.min(31)).max(1), (i.size.1 >> level.min(31)).max(1));
        if samples != 1 {
            return None;
        }
        let (gpu, key) = (&mut *self.gpu, (n, format.vk, size));
        if !gpu.twins.contains_key(&key) {
            let twin = Image::twin(&mut gpu.vk, gpu.before, format.vk, format, size)?;
            gpu.twins.insert(key, twin);
        }
        let (s, done) = (self.drawing.scissor, self.pass.copied.get(n).copied().flatten());
        let end = |r: v::Rect2D| (r.offset.x as u32 + r.extent.width, r.offset.y as u32 + r.extent.height);
        let has = done.is_some_and(|d| d.offset.x <= s.offset.x && d.offset.y <= s.offset.y && end(d).0 >= end(s).0 && end(d).1 >= end(s).1);
        if !has && s.extent.width != 0 && s.extent.height != 0 {
            self.pause();
            let at = v::Offset3D { x: s.offset.x, y: s.offset.y, z: 0 };
            let part = |mip_level, base_array_layer| v::ImageSubresourceLayers {
                aspect_mask: v::ImageAspectFlags::COLOR,
                mip_level,
                base_array_layer,
                layer_count: 1,
            };
            let extent = v::Extent3D { width: s.extent.width, height: s.extent.height, depth: 1 };
            let copy = v::ImageCopy { src_subresource: part(level, slice), src_offset: at, dst_subresource: part(0, 0), dst_offset: at, extent };
            let (vk, list, general) = (&self.gpu.vk, self.gpu.list, v::ImageLayout::GENERAL);
            vk.barrier(list);
            unsafe { vk.device.cmd_copy_image(list, from, general, self.gpu.twins[&key].handle, general, &[copy]) };
            vk.barrier(list);
            self.pass.copied[n] = Some(s);
        }
        let twin = self.gpu.twins.get_mut(&key)?;
        let view = twin.whole();
        twin.view(&self.gpu.vk, view)
    }

    /// Slots of the samplers that take pixels.
    fn pixel_samplers(&mut self, bound: &Bound) -> u32 {
        (0..SAMPLERS).filter(|&i| self.named_sampler(bound, i).is_some_and(|s| s.pixels)).fold(0, |a, i| a | 1 << i)
    }

    fn draw(&mut self, d: &Draw) -> Option<()> {
        self.gpu.times.draws += 1;
        if d.count == 0 || d.instances == 0 || self.pass.size == (0, 0) {
            return Some(());
        }
        let s = self.drawing.clone();
        let source = s.pipeline.clone()?;
        let pixels = [self.pixel_samplers(&s.vertex), self.pixel_samplers(&s.fragment)];
        let topology = format::topology(d.kind);
        let p = self.gpu.pipeline(&source, Variant { topology, pixels, threadgroup: [0; 3] })?;
        let sets = self.bind(&p, &[&s.vertex, &s.fragment])?;
        let mut inputs = Vec::new();
        for &slot in &p.inputs {
            let (reference, offset) = s.vertex.buffers.get(slot as usize).copied()?;
            let b = self.gpu.buffer(self.guest, reference).filter(|b| offset < b.size)?;
            inputs.push((slot, b.handle, offset));
        }
        let indices = match d.indices {
            Some((reference, offset, kind, base)) => {
                let b = self.gpu.buffer(self.guest, reference)?;
                let bytes = if kind == v::IndexType::UINT32 { 4 } else { 2 };
                if offset.checked_add(u64::from(d.count) * bytes)? > b.size || offset % bytes != 0 {
                    return None;
                }
                Some((b.handle, offset, kind, base))
            }
            None => None,
        };
        if log::log_enabled!(log::Level::Debug) {
            let names: Vec<_> = source.borrow().shaders.iter().map(|s| s.name.clone()).collect();
            log::debug!(
                "macgpu: work {} draws {names:?} kind {} count {} x{} first {} indices {:?} in {:?}, viewport {:?} scissor {:?} textures {:?} buffers {:?} / {:?} blend {:?}",
                self.gpu.work, d.kind, d.count, d.instances, d.first, d.indices, self.pass.size, s.viewport, s.scissor,
                &s.fragment.textures[..8], &s.vertex.buffers[..6], &s.fragment.buffers[..8], source.borrow().render.as_ref().map(|r| r.colors.clone()),
            );
        }
        self.resume();
        let (device, list) = (&self.gpu.vk.device, self.gpu.list);
        unsafe {
            device.cmd_bind_pipeline(list, v::PipelineBindPoint::GRAPHICS, p.handle);
            device.cmd_bind_descriptor_sets(list, v::PipelineBindPoint::GRAPHICS, p.layout, 0, &sets, &[]);
            for (slot, buffer, offset) in inputs {
                device.cmd_bind_vertex_buffers(list, slot, &[buffer], &[offset]);
            }
            device.cmd_set_viewport(list, 0, &[s.viewport]);
            device.cmd_set_scissor(list, 0, &[s.scissor]);
            device.cmd_set_cull_mode(list, [v::CullModeFlags::NONE, v::CullModeFlags::FRONT, v::CullModeFlags::BACK][s.cull.min(2) as usize]);
            device.cmd_set_front_face(list, if s.winding == 1 { v::FrontFace::COUNTER_CLOCKWISE } else { v::FrontFace::CLOCKWISE });
            device.cmd_set_depth_bias_enable(list, s.bias[0] != 0.0 || s.bias[1] != 0.0);
            device.cmd_set_depth_bias(list, s.bias[0], 0.0, s.bias[1]);
            device.cmd_set_blend_constants(list, &s.blend);
            let depth = s.depth;
            device.cmd_set_depth_test_enable(list, self.pass.depth.is_some());
            device.cmd_set_depth_write_enable(list, depth.write);
            device.cmd_set_depth_compare_op(list, depth.compare);
            device.cmd_set_stencil_test_enable(list, self.pass.stencil.is_some() && depth.stencil.iter().any(Option::is_some));
            for (i, side) in [v::StencilFaceFlags::FRONT, v::StencilFaceFlags::BACK].into_iter().enumerate() {
                let (keep, always) = (v::StencilOp::KEEP, v::CompareOp::ALWAYS);
                let f = depth.stencil[i];
                let ops = f.map_or((keep, keep, keep, always), |f| (f.fail, f.pass, f.depth_fail, f.compare));
                device.cmd_set_stencil_op(list, side, ops.0, ops.1, ops.2, ops.3);
                device.cmd_set_stencil_compare_mask(list, side, f.map_or(!0, |f| f.read));
                device.cmd_set_stencil_write_mask(list, side, f.map_or(!0, |f| f.write));
                device.cmd_set_stencil_reference(list, side, s.stencil[i]);
            }
            use v::PrimitiveTopology as T;
            device.cmd_set_primitive_restart_enable(list, indices.is_some() && matches!(topology, T::LINE_STRIP | T::TRIANGLE_STRIP));
            match indices {
                Some((buffer, offset, kind, base)) => {
                    device.cmd_bind_index_buffer(list, buffer, offset, kind);
                    device.cmd_draw_indexed(list, d.count, d.instances, 0, base, d.base_instance);
                }
                None => device.cmd_draw(list, d.count, d.instances, d.first, d.base_instance),
            }
        }
        Some(())
    }

    fn compute(&mut self, command: u32, d: &[u8]) -> Option<()> {
        let triple = |at: usize| Some([u32::try_from(u64_at(d, at)).ok()?, u32::try_from(u64_at(d, at + 8)).ok()?, u32::try_from(u64_at(d, at + 16)).ok()?]);
        match command {
            0xC8 => return self.dispatch(triple(0)?, triple(24)?),
            0xCA => {
                let (grid, group) = (triple(0)?, triple(24)?);
                // The groups of the edges run whole: kernels that check the grid's size do not notice.
                let count = [0, 1, 2].map(|i| grid[i].div_ceil(group[i].max(1)));
                return self.dispatch(count, group);
            }
            0xCB | 0xCC | 0xCD | 0xCE | 0xCF => {
                let what = match command {
                    0xCB => 0,
                    0xCF => 1,
                    0xCC => 2,
                    0xCD => 3,
                    _ => 4,
                };
                return self.kernel.set(what, d);
            }
            0xD0 => {
                self.kernel_pipeline = self.gpu.source(self.guest, u32_at(d, 0));
                self.kernel_pipeline.as_ref()?;
            }
            0xD4..=0xD7 | 0xDB | 0x86 | 0x87 => {}
            _ => return None,
        }
        Some(())
    }

    fn dispatch(&mut self, groups: [u32; 3], size: [u32; 3]) -> Option<()> {
        // The least Vulkan promises.
        if groups.iter().any(|&g| g > 65535) || size.iter().any(|&s| s == 0 || s > 1024) || size.iter().product::<u32>() > 1024 {
            return None;
        }
        if groups.contains(&0) {
            return Some(());
        }
        let source = self.kernel_pipeline.clone()?;
        let bound = self.kernel.clone();
        let pixels = [self.pixel_samplers(&bound), 0];
        let p = self.gpu.pipeline(&source, Variant { topology: v::PrimitiveTopology::POINT_LIST, pixels, threadgroup: size })?;
        let sets = self.bind(&p, &[&bound])?;
        // Which buffers it writes is not known: whatever changed goes back.
        for b in p.stages[0].code.buffers.iter().filter_map(|&s| bound.buffers.get(s as usize)) {
            self.written.buffers.insert((self.guest.number, b.0));
        }
        self.gpu.vk.barrier(self.gpu.list);
        let (device, list) = (&self.gpu.vk.device, self.gpu.list);
        unsafe {
            device.cmd_bind_pipeline(list, v::PipelineBindPoint::COMPUTE, p.handle);
            device.cmd_bind_descriptor_sets(list, v::PipelineBindPoint::COMPUTE, p.layout, 0, &sets, &[]);
            device.cmd_dispatch(list, groups[0], groups[1], groups[2]);
        }
        self.gpu.vk.barrier(self.gpu.list);
        Some(())
    }

    fn blit(&mut self, command: u32, d: &[u8]) -> Option<()> {
        let short = |at| u32::from(u16_at(d, at));
        let size = |at| (u64_at(d, at) as u32, u64_at(d, at + 8) as u32, u64_at(d, at + 16) as u32);
        self.gpu.vk.barrier(self.gpu.list);
        match command {
            300 => self.buffer_texture((u32_at(d, 0), u32_at(d, 4)), [8, 0x10, 0x18].map(|a| u64_at(d, a)), size(0x20), size(0x38), (short(0x50), short(0x52)), true),
            302 => self.buffer_texture((u32_at(d, 4), u32_at(d, 0)), [0x38, 0x40, 0x48].map(|a| u64_at(d, a)), size(0x20), size(8), (short(0x50), short(0x52)), false),
            301 => {
                let (from, to) = (self.gpu.buffer(self.guest, u32_at(d, 0))?, self.gpu.buffer(self.guest, u32_at(d, 4))?);
                let (src_offset, dst_offset, size) = (u64_at(d, 8), u64_at(d, 16), u64_at(d, 24));
                if size == 0 || src_offset.checked_add(size)? > from.size || dst_offset.checked_add(size)? > to.size {
                    return None;
                }
                unsafe { self.gpu.vk.device.cmd_copy_buffer(self.gpu.list, from.handle, to.handle, &[v::BufferCopy { src_offset, dst_offset, size }]) };
                self.written.buffers.insert((self.guest.number, u32_at(d, 4)));
                Some(())
            }
            303 | 304 => {
                let part = |level, layer| v::ImageSubresourceLayers { aspect_mask: v::ImageAspectFlags::COLOR, mip_level: level, base_array_layer: layer, layer_count: 1 };
                let s = size(0x20);
                let offset = |o: (u32, u32, u32)| v::Offset3D { x: o.0 as i32, y: o.1 as i32, z: o.2 as i32 };
                let copy = v::ImageCopy {
                    src_subresource: part(short(0x52), short(0x50)),
                    src_offset: offset(size(8)),
                    dst_subresource: part(short(0x56), short(0x54)),
                    dst_offset: offset(size(0x38)),
                    extent: v::Extent3D { width: s.0, height: s.1, depth: s.2 },
                };
                self.copy_images((u32_at(d, 0), u32_at(d, 4)), copy)
            }
            318 => {
                let (slices, levels) = (short(0x10), short(0x12));
                for l in 0..levels {
                    let e = self.gpu.image(self.guest, u32_at(d, 0))?.size;
                    let from = short(0xA).checked_add(l)?.min(31);
                    let part = |level, layer| v::ImageSubresourceLayers { aspect_mask: v::ImageAspectFlags::COLOR, mip_level: level, base_array_layer: layer, layer_count: slices };
                    let copy = v::ImageCopy {
                        src_subresource: part(from, short(8)),
                        dst_subresource: part(short(0xE) + l, short(0xC)),
                        extent: v::Extent3D { width: (e.0 >> from).max(1), height: (e.1 >> from).max(1), depth: (e.2 >> from).max(1) },
                        ..Default::default()
                    };
                    self.copy_images((u32_at(d, 0), u32_at(d, 4)), copy)?;
                }
                Some(())
            }
            306 | 319 => {
                let b = self.gpu.buffer(self.guest, u32_at(d, 0))?;
                let (offset, length) = (u64_at(d, 4), u64_at(d, 12));
                if offset % 4 != 0 || length % 4 != 0 || length == 0 || offset.checked_add(length)? > b.size {
                    return None;
                }
                let value = if command == 306 { u32::from(u8_at(d, 0x14)) * 0x0101_0101 } else { u32_at(d, 0x14) };
                unsafe { self.gpu.vk.device.cmd_fill_buffer(self.gpu.list, b.handle, offset, length, value) };
                self.written.buffers.insert((self.guest.number, u32_at(d, 0)));
                Some(())
            }
            307 => {
                let name = (self.guest.number, u32_at(d, 0));
                self.gpu.image(self.guest, name.1)?;
                self.gpu.images[&name].make_levels(&self.gpu.vk, self.gpu.list);
                self.written.images.insert(name);
                Some(())
            }
            // Hints, fences, and "bring it back", which the list of resources asks for too.
            308..=311 | 314..=317 => Some(()),
            _ => None,
        }
    }

    fn copy_images(&mut self, (from, to): (u32, u32), copy: v::ImageCopy) -> Option<()> {
        let mut handles = Vec::new();
        for (reference, part, at) in [(from, copy.src_subresource, copy.src_offset), (to, copy.dst_subresource, copy.dst_offset)] {
            let i = self.gpu.image(self.guest, reference)?;
            i.holds(part, (at.x as u32, at.y as u32, at.z as u32), copy.extent).then_some(())?;
            handles.push((i.handle, i.format));
        }
        if handles[0].1.bytes != handles[1].1.bytes || !handles[0].1.is_color() || !handles[1].1.is_color() {
            return None;
        }
        let general = v::ImageLayout::GENERAL;
        unsafe { self.gpu.vk.device.cmd_copy_image(self.gpu.list, handles[0].0, general, handles[1].0, general, &[copy]) };
        self.written.images.insert((self.guest.number, to));
        Some(())
    }

    /// Between a buffer (offset, bytes of a row, bytes of a plane) and a texture (slice and level).
    fn buffer_texture(&mut self, (buffer, texture): (u32, u32), at: [u64; 3], size: (u32, u32, u32), origin: (u32, u32, u32), (slice, level): (u32, u32), to_texture: bool) -> Option<()> {
        let b = self.gpu.buffer(self.guest, buffer)?;
        let i = self.gpu.image(self.guest, texture)?;
        let f = i.format;
        let part = v::ImageSubresourceLayers { aspect_mask: f.aspect(), mip_level: level, base_array_layer: slice, layer_count: 1 };
        let extent = v::Extent3D { width: size.0, height: size.1, depth: size.2.max(1) };
        i.holds(part, origin, extent).then_some(())?;
        let (tight, rows) = (u64::from(size.0.div_ceil(f.block)) * u64::from(f.bytes), u64::from(size.1.div_ceil(f.block)));
        let [offset, mut row, mut plane] = at;
        if row == 0 {
            row = tight;
        }
        if plane == 0 {
            plane = row.checked_mul(rows)?;
        }
        let bytes = u64::from(f.bytes);
        if row < tight || row % bytes != 0 || plane % row != 0 || offset % bytes != 0 || f.aspect().as_raw().count_ones() != 1 || rows == 0 {
            return None;
        }
        let last = plane.checked_mul(u64::from(extent.depth) - 1)?.checked_add(row.checked_mul(rows - 1)?)?.checked_add(tight)?;
        if offset.checked_add(last)? > b.size {
            return None;
        }
        let region = v::BufferImageCopy {
            buffer_offset: offset,
            buffer_row_length: u32::try_from(row / bytes).ok()?.checked_mul(f.block)?,
            buffer_image_height: u32::try_from(plane / row).ok()?.checked_mul(f.block)?,
            image_subresource: part,
            image_offset: v::Offset3D { x: origin.0 as i32, y: origin.1 as i32, z: origin.2 as i32 },
            image_extent: extent,
        };
        let (handle, general, list) = (i.handle, v::ImageLayout::GENERAL, self.gpu.list);
        if to_texture {
            unsafe { self.gpu.vk.device.cmd_copy_buffer_to_image(list, b.handle, handle, general, &[region]) };
            self.written.images.insert((self.guest.number, texture));
        } else {
            unsafe { self.gpu.vk.device.cmd_copy_image_to_buffer(list, handle, general, b.handle, &[region]) };
            self.written.buffers.insert((self.guest.number, buffer));
        }
        Some(())
    }
}

impl Bound {
    /// `what`: 0 buffers, 1 the offset of one, 2 samplers, 3 samplers with limits, 4 textures.
    fn set(&mut self, what: u32, d: &[u8]) -> Option<()> {
        if what == 1 {
            self.buffers.get_mut(u32_at(d, 0) as usize)?.1 = u64_at(d, 4);
            return Some(());
        }
        let (first, count) = (u32_at(d, 0) as usize, u32_at(d, 4) as usize);
        let list = d.get(8..)?;
        for i in 0..count.min(TEXTURES) {
            let slot = first.checked_add(i)?;
            match what {
                0 => *self.buffers.get_mut(slot)? = (u32_at(list, 12 * i), u64_at(list, 12 * i + 4)),
                2 => *self.samplers.get_mut(slot)? = u32_at(list, 4 * i),
                3 => *self.samplers.get_mut(slot)? = u32_at(list, 12 * i),
                _ => *self.textures.get_mut(slot)? = u32_at(list, 4 * i),
            }
        }
        Some(())
    }
}
