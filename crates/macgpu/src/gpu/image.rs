//! Textures: made from the record of the guest, loaded from its pages, and copied back to them.

use std::collections::HashMap;

use ash::vk;

use super::format::{self, Format};
use super::vk::{Arena, Part, Piece, Vk};
use crate::bytes::{u16_at, u32_at, u64_at};
use crate::task::{PAGE, Record, Task};

const MAX_SIDE: u32 = 16384;
/// No texture larger than this is made.
const MAX_BYTES: u64 = 2 << 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct View {
    pub kind: vk::ImageViewType,
    pub format: vk::Format,
    pub aspect: vk::ImageAspectFlags,
    /// First level and slice, and how many.
    pub levels: (u32, u32),
    pub layers: (u32, u32),
    pub alpha: bool,
}

/// Where the guest keeps the texels, in rows.
#[derive(Debug, Clone)]
struct Pages {
    /// The addresses are of the kernel's task.
    kernel: bool,
    base: u64,
    slice: u64,
    /// Offset, bytes of a row and bytes of a plane, for each level.
    levels: Vec<(u64, u64, u64)>,
}

pub struct Image {
    pub handle: vk::Image,
    piece: Piece,
    pub format: Format,
    pub kind: vk::ImageViewType,
    pub size: (u32, u32, u32),
    pub levels: u32,
    pub layers: u32,
    pub samples: u32,
    pages: Option<Pages>,
    /// Others can write its texels too: read again when they did, and written back after each piece of work.
    pub shared: bool,
    /// The surface it is over, by its number in the kernel's task, and the version of it that is loaded.
    pub surface: Option<u32>,
    pub version: u64,
    /// The levels after the first are made here.
    mipmapped: bool,
    pub ready: bool,
    /// The work that loaded it last.
    pub loaded_in: u64,
    views: HashMap<View, vk::ImageView>,
}

/// What a texture record says, before anything is made.
struct Description {
    format: Format,
    kind: u32,
    size: (u32, u32, u32),
    levels: u32,
    samples: u32,
    layers: u32,
    usage: u32,
}

/// The 32 bytes of a descriptor.
fn description(d: &[u8]) -> Option<Description> {
    let f = u32_at(d, 0);
    let Some(format) = format::pixel(f >> 16) else {
        log::warn!("macgpu: textures of format {} are not supported", f >> 16);
        return None;
    };
    let side = |at| Some(u32_at(d, at)).filter(|n| (1..=MAX_SIDE).contains(n));
    let r = Description {
        format,
        kind: f & 15,
        size: (side(4)?, side(8)?, side(12)?),
        levels: u32::from(u16_at(d, 16)),
        samples: u32::from(u16_at(d, 18)).max(1),
        layers: u32::from(u16_at(d, 20)).max(1),
        usage: f >> 8 & 255,
    };
    let largest = r.size.0.max(r.size.1).max(r.size.2);
    let bytes = [r.size.0, r.size.1, r.size.2, r.layers, r.samples, format.bytes].iter().try_fold(1u64, |a, &n| a.checked_mul(u64::from(n)))?;
    let ok = (1..=largest.ilog2() + 1).contains(&r.levels) && r.layers <= 2048 && r.samples <= 8 && bytes <= MAX_BYTES;
    ok.then_some(r)
}

/// Bytes and rows of a level, without space between the rows.
fn tight(f: Format, size: (u32, u32, u32), level: u32) -> (vk::Extent3D, u64, u32) {
    let side = |n: u32| (n >> level).max(1);
    let e = vk::Extent3D { width: side(size.0), height: side(size.1), depth: side(size.2) };
    (e, u64::from(e.width.div_ceil(f.block)) * u64::from(f.bytes), e.height.div_ceil(f.block))
}

impl Image {
    /// `list` runs before the work and gets the image ready to be used.
    pub fn new(vk: &mut Vk, list: vk::CommandBuffer, r: &Record, task: &Task, kernel: &Task) -> Option<Self> {
        let d = &r.data;
        let (at, pages) = match r.kind {
            2 | 3 => {
                let count = usize::from(u16_at(d, 12) & 0x3FFF);
                let base = u64::from(u32_at(d, 8)) * PAGE + u64_at(d, 16);
                let levels = (0..count.min(16)).map(|i| {
                    let l = d.get(36 + 36 * i..)?;
                    Some((u64_at(l, 0), u64_at(l, 16), u64_at(l, 8) / u64::from(u32_at(l, 32).max(1))))
                });
                (36 + 36 * count, Some(Pages { kernel: false, base, slice: u64_at(d, 24), levels: levels.collect::<Option<_>>()? }))
            }
            5 => (8, None),
            8 => (0, None),
            _ => return None,
        };
        let operation = d.get(at..)?;
        let kind = u32_at(operation, 0);
        let (descriptor, mut pages) = match (r.kind, kind) {
            (_, 1) => (operation.get(12..44)?, pages),
            (5, 12 | 47) => {
                let surface = kernel.record(u32_at(d, 0)).filter(|r| r.kind == 4)?;
                let plane = surface.data.get(0x14 + 16 * usize::from(u16_at(operation, 44))..)?.get(..16)?;
                let base = u64::from(u32_at(&surface.data, 8)) * PAGE + u64::from(u32_at(plane, 0));
                let row = u64::from(u32_at(plane, 12) & 0xFF_FFFF);
                (operation.get(12..44)?, Some(Pages { kernel: true, base, slice: 0, levels: vec![(0, row, 0)] }))
            }
            // Over a buffer: one level, with rows of its own size.
            (_, 9) => {
                let buffer = task.record(u32_at(operation, 12)).filter(|r| r.kind == 1)?;
                let base = u64::from(u32_at(&buffer.data, 8)) * PAGE + u64_at(operation, 16);
                (operation.get(32..64)?, Some(Pages { kernel: false, base, slice: 0, levels: vec![(0, u64_at(operation, 24), 0)] }))
            }
            (o, k) => {
                log::warn!("macgpu: textures made by operation {k} of object {o} are not supported");
                return None;
            }
        };
        let e = description(descriptor)?;
        if e.samples > 1 || !e.format.is_color() && e.format.vk == vk::Format::D32_SFLOAT_S8_UINT {
            pages = None;
        }
        use vk::{FormatFeatureFlags as Can, ImageUsageFlags as Use, ImageViewType as V};
        let (view, dimension) = match e.kind {
            0 => (V::TYPE_1D, vk::ImageType::TYPE_1D),
            1 => (V::TYPE_1D_ARRAY, vk::ImageType::TYPE_1D),
            2 | 4 | 9 => (V::TYPE_2D, vk::ImageType::TYPE_2D),
            3 | 8 => (V::TYPE_2D_ARRAY, vk::ImageType::TYPE_2D),
            5 => (V::CUBE, vk::ImageType::TYPE_2D),
            6 => (V::CUBE_ARRAY, vk::ImageType::TYPE_2D),
            7 => (V::TYPE_3D, vk::ImageType::TYPE_3D),
            _ => return None,
        };
        let cube = matches!(e.kind, 5 | 6);
        let layers = if cube { e.layers * 6 } else { e.layers };
        let mut usage = Use::TRANSFER_SRC | Use::TRANSFER_DST;
        for (can, what) in [
            (Can::SAMPLED_IMAGE, Use::SAMPLED),
            (Can::COLOR_ATTACHMENT, Use::COLOR_ATTACHMENT),
            (Can::DEPTH_STENCIL_ATTACHMENT, Use::DEPTH_STENCIL_ATTACHMENT),
        ] {
            if vk.format_can(e.format.vk, can) {
                usage |= what;
            }
        }
        if e.usage & 2 != 0 && vk.format_can(e.format.vk, Can::STORAGE_IMAGE) {
            usage |= Use::STORAGE;
        }
        if dimension != vk::ImageType::TYPE_2D {
            usage &= !(Use::COLOR_ATTACHMENT | Use::DEPTH_STENCIL_ATTACHMENT);
        }
        let mut flags = vk::ImageCreateFlags::empty();
        if e.format.is_color() {
            flags |= vk::ImageCreateFlags::MUTABLE_FORMAT;
        }
        if cube {
            flags |= vk::ImageCreateFlags::CUBE_COMPATIBLE;
        }
        let info = vk::ImageCreateInfo::default()
            .flags(flags)
            .image_type(dimension)
            .format(e.format.vk)
            .extent(vk::Extent3D { width: e.size.0, height: e.size.1, depth: e.size.2 })
            .mip_levels(e.levels)
            .array_layers(layers)
            .samples(vk::SampleCountFlags::from_raw(e.samples))
            .usage(usage);
        let (handle, piece) = match vk.image(&info) {
            Ok(i) => i,
            Err(error) => {
                log::warn!("macgpu: no texture of {:?} {:?}: {error}", e.size, e.format.vk);
                return None;
            }
        };
        let image = Self {
            handle,
            piece,
            format: e.format,
            kind: view,
            size: e.size,
            levels: e.levels,
            layers,
            samples: e.samples,
            shared: pages.as_ref().is_some_and(|p| p.kernel) || kind == 9,
            surface: pages.as_ref().filter(|p| p.kernel).map(|_| u32_at(d, 0)),
            version: 0,
            pages,
            mipmapped: r.kind == 3 && e.levels > 1,
            ready: false,
            loaded_in: 0,
            views: HashMap::new(),
        };
        image.prepare(vk, list);
        Some(image)
    }

    /// An empty one like `of`, to hold a copy of one of its levels.
    pub fn twin(vk: &mut Vk, list: vk::CommandBuffer, of: vk::Format, format: Format, (w, h): (u32, u32)) -> Option<Self> {
        let info = vk::ImageCreateInfo::default()
            .flags(vk::ImageCreateFlags::MUTABLE_FORMAT)
            .image_type(vk::ImageType::TYPE_2D)
            .format(of)
            .extent(vk::Extent3D { width: w, height: h, depth: 1 })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .usage(vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST);
        let (handle, piece) = vk.image(&info).ok()?;
        let image = Self {
            handle,
            piece,
            format,
            kind: vk::ImageViewType::TYPE_2D,
            size: (w, h, 1),
            levels: 1,
            layers: 1,
            samples: 1,
            pages: None,
            shared: false,
            surface: None,
            version: 0,
            mipmapped: false,
            ready: true,
            loaded_in: 0,
            views: HashMap::new(),
        };
        image.prepare(vk, list);
        Some(image)
    }

    /// Whether a part of one level is inside the texture.
    pub fn holds(&self, part: vk::ImageSubresourceLayers, at: (u32, u32, u32), size: vk::Extent3D) -> bool {
        let e = tight(self.format, self.size, part.mip_level.min(31)).0;
        let block = self.format.block;
        let fits = |at: u32, n: u32, all: u32, block: u32| {
            n != 0 && at % block == 0 && at.checked_add(n).is_some_and(|end| end <= all && (end == all || end % block == 0))
        };
        part.mip_level < self.levels
            && part.base_array_layer.checked_add(part.layer_count).is_some_and(|l| part.layer_count != 0 && l <= self.layers)
            && fits(at.0, size.width, e.width, block)
            && fits(at.1, size.height, e.height, block)
            && fits(at.2, size.depth, e.depth, 1)
    }

    fn range(&self) -> vk::ImageSubresourceRange {
        vk::ImageSubresourceRange {
            aspect_mask: self.format.aspect(),
            level_count: vk::REMAINING_MIP_LEVELS,
            layer_count: vk::REMAINING_ARRAY_LAYERS,
            ..Default::default()
        }
    }

    /// Out of its first layout, and empty: what was in that memory before is nobody's business.
    fn prepare(&self, vk: &Vk, list: vk::CommandBuffer) {
        use vk::{AccessFlags2 as A, PipelineStageFlags2 as S};
        let change = [vk::ImageMemoryBarrier2::default()
            .src_stage_mask(S::ALL_COMMANDS)
            .dst_stage_mask(S::ALL_COMMANDS)
            .dst_access_mask(A::MEMORY_READ | A::MEMORY_WRITE)
            .new_layout(vk::ImageLayout::GENERAL)
            .image(self.handle)
            .subresource_range(self.range())];
        unsafe {
            vk.device.cmd_pipeline_barrier2(list, &vk::DependencyInfo::default().image_memory_barriers(&change));
            let (all, layout) = ([self.range()], vk::ImageLayout::GENERAL);
            if !self.format.is_color() {
                vk.device.cmd_clear_depth_stencil_image(list, self.handle, layout, &Default::default(), &all);
            } else if self.format.block == 1 {
                vk.device.cmd_clear_color_image(list, self.handle, layout, &Default::default(), &all);
            }
        }
        vk.barrier(list);
    }

    /// The copies between a buffer without spaces and the image: address in the guest, bytes of its rows, and region.
    fn copies(&self, arena: &mut Arena, vk: &mut Vk) -> Option<Vec<(u64, u64, u64, Part, vk::BufferImageCopy)>> {
        let pages = self.pages.as_ref()?;
        let mut all = Vec::new();
        for layer in 0..self.layers {
            for (level, &(offset, row, plane)) in pages.levels.iter().enumerate().take(self.levels as usize) {
                if self.mipmapped && level > 0 {
                    break;
                }
                let (extent, bytes, rows) = tight(self.format, self.size, level as u32);
                if row < bytes && rows > 1 {
                    return None;
                }
                let part = arena.take(vk, bytes * u64::from(rows) * u64::from(extent.depth)).ok()?;
                let region = vk::BufferImageCopy {
                    buffer_offset: part.offset,
                    image_subresource: vk::ImageSubresourceLayers {
                        aspect_mask: self.format.aspect(),
                        mip_level: level as u32,
                        base_array_layer: layer,
                        layer_count: 1,
                    },
                    image_extent: extent,
                    ..Default::default()
                };
                let at = pages.base.checked_add(pages.slice.checked_mul(u64::from(layer))?)?.checked_add(offset)?;
                all.push((at, row, plane, part, region));
            }
        }
        Some(all)
    }

    /// Calls `f(address in the guest, row in the buffer)` for each row of a copy.
    fn rows(part: &Part, at: u64, row: u64, plane: u64, bytes: u64, depth: u32, mut f: impl FnMut(u64, &mut [u8]) -> Option<()>) -> Option<()> {
        // The part was just taken from the arena, or the card finished with it.
        let texels = unsafe { part.bytes() };
        let rows = part.size / bytes / u64::from(depth);
        for (i, line) in texels.chunks_exact_mut(bytes as usize).enumerate() {
            let (z, y) = (i as u64 / rows, i as u64 % rows);
            f(at.checked_add(z.checked_mul(plane)?)?.checked_add(y.checked_mul(row)?)?, line)?;
        }
        Some(())
    }

    /// Copies the texels of the guest to the image, before the work.
    pub fn load(&mut self, vk: &mut Vk, arena: &mut Arena, list: vk::CommandBuffer, task: &Task, kernel: &Task) {
        self.ready = true;
        let Some(copies) = self.copies(arena, vk) else { return };
        let owner = if self.pages.as_ref().is_some_and(|p| p.kernel) { kernel } else { task };
        for (at, row, plane, part, region) in copies {
            let bytes = tight(self.format, self.size, region.image_subresource.mip_level).1;
            if Self::rows(&part, at, row, plane, bytes, region.image_extent.depth, |va, line| owner.read_into(va, line)).is_none() {
                log::debug!("macgpu: a texture without pages");
                return;
            }
            unsafe { vk.device.cmd_copy_buffer_to_image(list, part.buffer.handle, self.handle, vk::ImageLayout::GENERAL, &[region]) };
        }
        if self.mipmapped {
            self.make_levels(vk, list);
        }
    }

    /// Each level from the one before.
    pub fn make_levels(&self, vk: &Vk, list: vk::CommandBuffer) {
        let corner = |level: u32| {
            let e = tight(self.format, self.size, level).0;
            [vk::Offset3D::default(), vk::Offset3D { x: e.width as i32, y: e.height as i32, z: e.depth as i32 }]
        };
        for level in 1..self.levels {
            vk.barrier(list);
            let part = |mip_level| vk::ImageSubresourceLayers { aspect_mask: self.format.aspect(), mip_level, base_array_layer: 0, layer_count: self.layers };
            let blit = vk::ImageBlit { src_subresource: part(level - 1), src_offsets: corner(level - 1), dst_subresource: part(level), dst_offsets: corner(level) };
            let layout = vk::ImageLayout::GENERAL;
            unsafe { vk.device.cmd_blit_image(list, self.handle, layout, self.handle, layout, &[blit], vk::Filter::LINEAR) };
        }
    }

    /// Asks for the texels, after the work; [`Copied::write`] takes them to the guest when it is over.
    pub fn save(&self, vk: &mut Vk, arena: &mut Arena, list: vk::CommandBuffer) -> Option<Copied> {
        let copies = self.copies(arena, vk)?;
        for (_, _, _, part, region) in &copies {
            unsafe { vk.device.cmd_copy_image_to_buffer(list, self.handle, vk::ImageLayout::GENERAL, part.buffer.handle, &[*region]) };
        }
        let rows = copies.into_iter().map(|(at, row, plane, part, r)| {
            (at, row, plane, part, tight(self.format, self.size, r.image_subresource.mip_level).1, r.image_extent.depth)
        });
        Some(Copied { kernel: self.pages.as_ref()?.kernel, rows: rows.collect() })
    }

    /// The first level as it is now, for the notes.
    pub fn look(&self, vk: &mut Vk, arena: &mut Arena, list: vk::CommandBuffer) -> Option<Part> {
        let (image_extent, bytes, rows) = tight(self.format, self.size, 0);
        let part = arena.take(vk, bytes * u64::from(rows) * u64::from(image_extent.depth)).ok()?;
        let layers = vk::ImageSubresourceLayers { aspect_mask: self.format.aspect(), layer_count: 1, ..Default::default() };
        let region = vk::BufferImageCopy { buffer_offset: part.offset, image_subresource: layers, image_extent, ..Default::default() };
        unsafe { vk.device.cmd_copy_image_to_buffer(list, self.handle, vk::ImageLayout::GENERAL, part.buffer.handle, &[region]) };
        Some(part)
    }

    /// The view of the whole image, as its record asks.
    pub fn whole(&self) -> View {
        View {
            kind: self.kind,
            format: self.format.vk,
            aspect: if self.format.is_color() { self.format.aspect() } else { self.format.aspect() & !vk::ImageAspectFlags::STENCIL },
            levels: (0, self.levels),
            layers: (0, self.layers),
            alpha: self.format.alpha,
        }
    }

    pub fn view(&mut self, vk: &Vk, v: View) -> Option<vk::ImageView> {
        if let Some(&made) = self.views.get(&v) {
            return Some(made);
        }
        let inside = |(first, count): (u32, u32), all: u32| count != 0 && first.checked_add(count).is_some_and(|e| e <= all);
        if !inside(v.levels, self.levels) || !inside(v.layers, self.layers) {
            return None;
        }
        use vk::ComponentSwizzle as C;
        let only_alpha = vk::ComponentMapping { r: C::ZERO, g: C::ZERO, b: C::ZERO, a: C::R };
        let info = vk::ImageViewCreateInfo::default()
            .image(self.handle)
            .view_type(v.kind)
            .format(v.format)
            .components(if v.alpha { only_alpha } else { Default::default() })
            .subresource_range(vk::ImageSubresourceRange {
                aspect_mask: v.aspect,
                base_mip_level: v.levels.0,
                level_count: v.levels.1,
                base_array_layer: v.layers.0,
                layer_count: v.layers.1,
            });
        let made = unsafe { vk.device.create_image_view(&info, None) }.ok()?;
        self.views.insert(v, made);
        Some(made)
    }

    pub fn free(self, vk: &mut Vk) {
        for v in self.views.into_values() {
            unsafe { vk.device.destroy_image_view(v, None) };
        }
        vk.free_image(self.handle, self.piece);
    }
}

/// Texels on their way to the guest.
pub struct Copied {
    kernel: bool,
    rows: Vec<(u64, u64, u64, Part, u64, u32)>,
}

impl Copied {
    pub fn write(self, task: &Task, kernel: &Task) {
        let owner = if self.kernel { kernel } else { task };
        for (at, row, plane, part, bytes, depth) in self.rows {
            if Image::rows(&part, at, row, plane, bytes, depth, |va, line| owner.write(va, line)).is_none() {
                log::debug!("macgpu: a texture without pages to go back to");
            }
        }
    }
}
