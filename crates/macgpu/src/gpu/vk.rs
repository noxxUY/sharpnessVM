//! The graphics card of this PC, through Vulkan: device, memory, and a queue used by one thread.

use ash::{ext, vk};

pub type Result<T> = std::result::Result<T, vk::Result>;

/// Memory is asked for in pieces of this size: a card allows few of them.
const BLOCK: u64 = 64 << 20;

struct Block {
    memory: vk::DeviceMemory,
    size: u64,
    kind: u32,
    images: bool,
    pointer: *mut u8,
    /// Free ranges by offset: start and length.
    free: Vec<(u64, u64)>,
}

/// A piece of memory of the card, or of the PC when `pointer` is not null.
#[derive(Debug, Clone, Copy)]
pub struct Piece {
    block: usize,
    offset: u64,
    size: u64,
    pub pointer: *mut u8,
}

/// Memory both the PC and the card see.
#[derive(Debug, Clone, Copy)]
pub struct Buffer {
    pub handle: vk::Buffer,
    pub address: u64,
    pub size: u64,
    piece: Piece,
}

impl Buffer {
    /// # Safety
    /// The buffer is alive, the card is not using it, and nobody else holds a slice of it.
    #[allow(clippy::mut_from_ref)]
    pub unsafe fn bytes(&self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.piece.pointer, self.size as usize) }
    }
}

pub struct Vk {
    _entry: ash::Entry,
    instance: ash::Instance,
    physical: vk::PhysicalDevice,
    pub device: ash::Device,
    queue: vk::Queue,
    fence: vk::Fence,
    pub pool: vk::CommandPool,
    pub name: String,
    memory: vk::PhysicalDeviceMemoryProperties,
    blocks: Vec<Option<Block>>,
}

/// Only the worker of the card uses it; the mapped pointers belong to it.
unsafe impl Send for Vk {}

impl Vk {
    pub fn new() -> std::result::Result<Self, String> {
        let entry = unsafe { ash::Entry::load() }.map_err(|e| e.to_string())?;
        let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_3);
        let create = vk::InstanceCreateInfo::default().application_info(&app);
        let instance = unsafe { entry.create_instance(&create, None) }.map_err(|e| e.to_string())?;
        let mut devices = unsafe { instance.enumerate_physical_devices() }.map_err(|e| e.to_string())?;
        // Cards of their own first, then the ones inside the processor.
        devices.sort_by_key(|&d| match unsafe { instance.get_physical_device_properties(d) }.device_type {
            vk::PhysicalDeviceType::DISCRETE_GPU => 0,
            vk::PhysicalDeviceType::INTEGRATED_GPU => 1,
            _ => 2,
        });
        let mut why = "no graphics card with Vulkan".to_string();
        for physical in devices {
            match unsafe { Self::open(&instance, physical) } {
                Ok((device, name)) => {
                    let made = unsafe {
                        let pool = vk::CommandPoolCreateInfo::default().flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
                        device
                            .create_command_pool(&pool, None)
                            .and_then(|p| Ok((p, device.create_fence(&vk::FenceCreateInfo::default(), None)?)))
                    };
                    let (pool, fence) = made.map_err(|e| e.to_string())?;
                    let queue = unsafe { device.get_device_queue(0, 0) };
                    let memory = unsafe { instance.get_physical_device_memory_properties(physical) };
                    return Ok(Self { _entry: entry, instance, physical, device, queue, fence, pool, name, memory, blocks: Vec::new() });
                }
                Err(e) => why = e,
            }
        }
        unsafe { instance.destroy_instance(None) };
        Err(why)
    }

    unsafe fn open(instance: &ash::Instance, physical: vk::PhysicalDevice) -> std::result::Result<(ash::Device, String), String> {
        unsafe {
            let properties = instance.get_physical_device_properties(physical);
            let name = properties.device_name_as_c_str().unwrap_or_default().to_string_lossy().into_owned();
            if properties.api_version < vk::API_VERSION_1_3 {
                return Err(format!("{name} is too old: it has no Vulkan 1.3"));
            }
            let family = instance.get_physical_device_queue_family_properties(physical);
            let all = vk::QueueFlags::GRAPHICS | vk::QueueFlags::COMPUTE;
            if !family.first().is_some_and(|f| f.queue_flags.contains(all)) {
                return Err(format!("{name} has no queue for graphics"));
            }
            let has = instance.enumerate_device_extension_properties(physical).unwrap_or_default();
            if !has.iter().any(|e| e.extension_name_as_c_str() == Ok(ext::robustness2::NAME)) {
                return Err(format!("{name} has no VK_EXT_robustness2"));
            }
            let mut robust = vk::PhysicalDeviceRobustness2FeaturesEXT::default();
            let mut f12 = vk::PhysicalDeviceVulkan12Features::default();
            let mut f13 = vk::PhysicalDeviceVulkan13Features::default();
            let mut all = vk::PhysicalDeviceFeatures2::default().push_next(&mut robust).push_next(&mut f12).push_next(&mut f13);
            instance.get_physical_device_features2(physical, &mut all);
            let core = all.features;
            let enough = robust.null_descriptor & f12.buffer_device_address & f12.scalar_block_layout & core.shader_int64 & f13.dynamic_rendering & f13.synchronization2;
            if enough == 0 {
                return Err(format!("{name} lacks what the shaders of macOS need"));
            }
            let mut robust = vk::PhysicalDeviceRobustness2FeaturesEXT::default().null_descriptor(true);
            let mirror = f12.sampler_mirror_clamp_to_edge != 0;
            let mut f12 = vk::PhysicalDeviceVulkan12Features::default()
                .buffer_device_address(true)
                .scalar_block_layout(true)
                .sampler_mirror_clamp_to_edge(mirror);
            let mut f13 = vk::PhysicalDeviceVulkan13Features::default().dynamic_rendering(true).synchronization2(true);
            let core = vk::PhysicalDeviceFeatures {
                shader_int64: 1,
                robust_buffer_access: core.robust_buffer_access,
                image_cube_array: core.image_cube_array,
                independent_blend: core.independent_blend,
                dual_src_blend: core.dual_src_blend,
                depth_bias_clamp: core.depth_bias_clamp,
                depth_clamp: core.depth_clamp,
                sampler_anisotropy: core.sampler_anisotropy,
                texture_compression_bc: core.texture_compression_bc,
                fragment_stores_and_atomics: core.fragment_stores_and_atomics,
                vertex_pipeline_stores_and_atomics: core.vertex_pipeline_stores_and_atomics,
                shader_image_gather_extended: core.shader_image_gather_extended,
                shader_storage_image_read_without_format: core.shader_storage_image_read_without_format,
                shader_storage_image_write_without_format: core.shader_storage_image_write_without_format,
                ..Default::default()
            };
            let queues = [vk::DeviceQueueCreateInfo::default().queue_family_index(0).queue_priorities(&[1.0])];
            let names = [ext::robustness2::NAME.as_ptr()];
            let create = vk::DeviceCreateInfo::default()
                .queue_create_infos(&queues)
                .enabled_extension_names(&names)
                .enabled_features(&core)
                .push_next(&mut robust)
                .push_next(&mut f12)
                .push_next(&mut f13);
            let device = instance.create_device(physical, &create, None).map_err(|e| format!("{name}: {e}"))?;
            Ok((device, name))
        }
    }

    pub fn format_can(&self, format: vk::Format, what: vk::FormatFeatureFlags) -> bool {
        unsafe { self.instance.get_physical_device_format_properties(self.physical, format) }.optimal_tiling_features.contains(what)
    }

    fn kind(&self, bits: u32, wishes: &[vk::MemoryPropertyFlags]) -> Option<u32> {
        wishes.iter().find_map(|&w| {
            (0..self.memory.memory_type_count).find(|&i| bits >> i & 1 != 0 && self.memory.memory_types[i as usize].property_flags.contains(w))
        })
    }

    fn piece(&mut self, need: vk::MemoryRequirements, images: bool) -> Result<Piece> {
        use vk::MemoryPropertyFlags as F;
        let shared = F::HOST_VISIBLE | F::HOST_COHERENT;
        let wishes: &[F] = if images { &[F::DEVICE_LOCAL, F::empty()] } else { &[shared | F::HOST_CACHED, shared] };
        let kind = self.kind(need.memory_type_bits, wishes).ok_or(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY)?;
        let align = need.alignment.max(1);
        for (n, b) in self.blocks.iter_mut().enumerate().filter_map(|(n, b)| Some((n, b.as_mut()?))) {
            if b.kind != kind || b.images != images {
                continue;
            }
            let fits = |&(at, len): &(u64, u64)| at.next_multiple_of(align) + need.size <= at + len;
            if let Some(i) = b.free.iter().position(fits) {
                let (at, len) = b.free.remove(i);
                let start = at.next_multiple_of(align);
                let rest = [(at, start - at), (start + need.size, at + len - start - need.size)];
                for (k, r) in rest.into_iter().filter(|r| r.1 != 0).enumerate() {
                    b.free.insert(i + k, r);
                }
                let pointer = if b.pointer.is_null() { b.pointer } else { unsafe { b.pointer.add(start as usize) } };
                return Ok(Piece { block: n, offset: start, size: need.size, pointer });
            }
        }
        let size = if need.size > BLOCK / 2 { need.size } else { BLOCK };
        let mut flags = vk::MemoryAllocateFlagsInfo::default().flags(vk::MemoryAllocateFlags::DEVICE_ADDRESS);
        let mut info = vk::MemoryAllocateInfo::default().allocation_size(size).memory_type_index(kind);
        if !images {
            info = info.push_next(&mut flags);
        }
        let block = unsafe {
            let memory = self.device.allocate_memory(&info, None)?;
            let pointer = if images {
                std::ptr::null_mut()
            } else {
                self.device.map_memory(memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())?.cast::<u8>()
            };
            Block { memory, size, kind, images, pointer, free: if size > need.size { vec![(need.size, size - need.size)] } else { vec![] } }
        };
        let pointer = block.pointer;
        let place = self.blocks.iter().position(Option::is_none).unwrap_or(self.blocks.len());
        if place == self.blocks.len() {
            self.blocks.push(None);
        }
        self.blocks[place] = Some(block);
        Ok(Piece { block: place, offset: 0, size: need.size, pointer })
    }

    fn give_back(&mut self, p: Piece) {
        let Some(b) = self.blocks[p.block].as_mut() else { return };
        let i = b.free.partition_point(|f| f.0 < p.offset);
        b.free.insert(i, (p.offset, p.size));
        if i + 1 < b.free.len() && b.free[i].0 + b.free[i].1 == b.free[i + 1].0 {
            b.free[i].1 += b.free.remove(i + 1).1;
        }
        if i > 0 && b.free[i - 1].0 + b.free[i - 1].1 == b.free[i].0 {
            b.free[i - 1].1 += b.free.remove(i).1;
        }
        if b.free == [(0, b.size)] {
            unsafe { self.device.free_memory(b.memory, None) };
            self.blocks[p.block] = None;
        }
    }

    pub fn buffer(&mut self, size: u64) -> Result<Buffer> {
        use vk::BufferUsageFlags as U;
        let usage = U::TRANSFER_SRC | U::TRANSFER_DST | U::UNIFORM_BUFFER | U::STORAGE_BUFFER | U::INDEX_BUFFER | U::VERTEX_BUFFER;
        let info = vk::BufferCreateInfo::default().size(size).usage(usage | U::INDIRECT_BUFFER | U::SHADER_DEVICE_ADDRESS);
        unsafe {
            let handle = self.device.create_buffer(&info, None)?;
            let piece = match self.piece(self.device.get_buffer_memory_requirements(handle), false) {
                Ok(p) => p,
                Err(e) => {
                    self.device.destroy_buffer(handle, None);
                    return Err(e);
                }
            };
            let memory = self.blocks[piece.block].as_ref().map_or(vk::DeviceMemory::null(), |b| b.memory);
            self.device.bind_buffer_memory(handle, memory, piece.offset)?;
            let address = self.device.get_buffer_device_address(&vk::BufferDeviceAddressInfo::default().buffer(handle));
            Ok(Buffer { handle, address, size, piece })
        }
    }

    pub fn free_buffer(&mut self, b: Buffer) {
        unsafe { self.device.destroy_buffer(b.handle, None) };
        self.give_back(b.piece);
    }

    pub fn image(&mut self, info: &vk::ImageCreateInfo) -> Result<(vk::Image, Piece)> {
        unsafe {
            let handle = self.device.create_image(info, None)?;
            let piece = match self.piece(self.device.get_image_memory_requirements(handle), true) {
                Ok(p) => p,
                Err(e) => {
                    self.device.destroy_image(handle, None);
                    return Err(e);
                }
            };
            let memory = self.blocks[piece.block].as_ref().map_or(vk::DeviceMemory::null(), |b| b.memory);
            self.device.bind_image_memory(handle, memory, piece.offset)?;
            Ok((handle, piece))
        }
    }

    pub fn free_image(&mut self, image: vk::Image, piece: Piece) {
        unsafe { self.device.destroy_image(image, None) };
        self.give_back(piece);
    }

    /// Runs the lists and waits until the card finished them.
    pub fn run(&self, lists: &[vk::CommandBuffer]) -> Result<()> {
        unsafe {
            self.device.queue_submit(self.queue, &[vk::SubmitInfo::default().command_buffers(lists)], self.fence)?;
            self.device.wait_for_fences(&[self.fence], true, u64::MAX)?;
            self.device.reset_fences(&[self.fence])
        }
    }

    /// Everything before is finished, and seen by everything after.
    pub fn barrier(&self, list: vk::CommandBuffer) {
        use vk::{AccessFlags2 as A, PipelineStageFlags2 as S};
        let all = [vk::MemoryBarrier2::default()
            .src_stage_mask(S::ALL_COMMANDS)
            .dst_stage_mask(S::ALL_COMMANDS)
            .src_access_mask(A::MEMORY_WRITE)
            .dst_access_mask(A::MEMORY_READ | A::MEMORY_WRITE)];
        unsafe { self.device.cmd_pipeline_barrier2(list, &vk::DependencyInfo::default().memory_barriers(&all)) };
    }
}

impl Drop for Vk {
    fn drop(&mut self) {
        unsafe {
            let _ = self.device.device_wait_idle();
            for b in self.blocks.iter().flatten() {
                self.device.free_memory(b.memory, None);
            }
            self.device.destroy_fence(self.fence, None);
            self.device.destroy_command_pool(self.pool, None);
            self.device.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}

/// Memory for what one piece of work needs for a moment: copies, tables of addresses.
#[derive(Default)]
pub struct Arena {
    chunks: Vec<Buffer>,
    chunk: usize,
    used: u64,
}

const CHUNK: u64 = 16 << 20;

/// A part of a buffer.
#[derive(Debug, Clone, Copy)]
pub struct Part {
    pub buffer: Buffer,
    pub offset: u64,
    pub size: u64,
}

impl Part {
    /// # Safety
    /// As [`Buffer::bytes`].
    #[allow(clippy::mut_from_ref)]
    pub unsafe fn bytes(&self) -> &mut [u8] {
        unsafe { &mut self.buffer.bytes()[self.offset as usize..][..self.size as usize] }
    }
}

impl Arena {
    pub fn take(&mut self, vk: &mut Vk, size: u64) -> Result<Part> {
        let size = size.max(4);
        loop {
            let Some(&buffer) = self.chunks.get(self.chunk) else {
                self.chunks.push(vk.buffer(size.max(CHUNK))?);
                continue;
            };
            let offset = self.used.next_multiple_of(256);
            if offset + size <= buffer.size {
                self.used = offset + size;
                return Ok(Part { buffer, offset, size });
            }
            self.chunk += 1;
            self.used = 0;
        }
    }

    /// Everything taken is free again; what a big piece of work needed is given back.
    pub fn reset(&mut self, vk: &mut Vk) {
        self.chunk = 0;
        self.used = 0;
        let (keep, big): (Vec<_>, Vec<_>) = std::mem::take(&mut self.chunks).into_iter().partition(|c| c.size == CHUNK);
        big.into_iter().for_each(|c| vk.free_buffer(c));
        self.chunks = keep;
        for c in self.chunks.split_off(self.chunks.len().min(16)) {
            vk.free_buffer(c);
        }
    }
}
