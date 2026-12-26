//! Runs the work of the guest on the graphics card of this PC.
//!
//! Each piece of work is one submission: `before` holds what loads its textures, `list` the work itself and the copies
//! back to the guest. Nothing is kept waiting: when [`Gpu::run`] returns, the guest's memory has the result.

#[cfg(test)]
mod bench;
mod draw;
mod format;
mod image;
mod state;
mod vk;

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

use ash::vk as v;

use crate::bytes::{u8_at, u32_at, u64_at};
use crate::task::{PAGE, Task};
use image::Image;
use state::{DepthStencil, Render, Sampler, Source, Variant};
use vk::{Arena, Vk};

/// No buffer larger than this is copied.
const MAX_BUFFER: u64 = 1 << 30;

type Name = (u32, u32);

/// A buffer of the guest, copied for the card.
struct GuestBuffer {
    at: u64,
    copy: vk::Buffer,
    /// What the guest had when it was copied: only what the card changed goes back.
    before: Vec<u8>,
    loaded_in: u64,
}

pub struct Gpu {
    vk: Vk,
    before: v::CommandBuffer,
    list: v::CommandBuffer,
    arena: Arena,
    pools: Vec<v::DescriptorPool>,
    pool: usize,
    buffers: HashMap<Name, GuestBuffer>,
    images: HashMap<Name, Image>,
    /// How many times each surface was written, by the guest or here. Many textures are over the same one.
    surfaces: HashMap<u32, u64>,
    /// The records the textures and pipelines were made of. The guest gives a number to something else as soon as it
    /// wants, and its message about it may come late.
    records: HashMap<Name, Vec<u8>>,
    /// Copies of targets that are read while they are drawn: place in the pass, format, size.
    twins: HashMap<(usize, v::Format, (u32, u32)), Image>,
    sources: HashMap<Name, Option<Rc<std::cell::RefCell<Source>>>>,
    /// The same pipeline comes from many programs.
    known: HashMap<u64, Rc<std::cell::RefCell<Source>>>,
    samplers: HashMap<Sampler, v::Sampler>,
    sampler_names: HashMap<Name, Sampler>,
    depths: HashMap<Name, DepthStencil>,
    /// Number of the piece of work.
    work: u64,
    complaints: HashSet<String>,
    /// Folder for a picture of every texture that is drawn or read, to look for mistakes.
    pub notes: Option<std::path::PathBuf>,
    times: Times,
}

/// Where the time goes.
#[derive(Debug, Default, Clone, Copy)]
struct Times {
    since: Option<std::time::Instant>,
    works: u32,
    draws: u32,
    /// Bytes copied from the guest: buffers and textures.
    buffers: u64,
    textures: u64,
    record: std::time::Duration,
    card: std::time::Duration,
    back: std::time::Duration,
    pipelines: std::time::Duration,
}

/// `Rc` stays inside: the worker owns everything, and is one thread.
unsafe impl Send for Gpu {}

/// What the work needs from the guest.
#[derive(Clone, Copy)]
pub struct Guest<'a> {
    pub number: u32,
    pub task: &'a Task,
    pub kernel: &'a Task,
}

impl Gpu {
    pub fn new() -> Result<Self, String> {
        let vk = Vk::new()?;
        let info = v::CommandBufferAllocateInfo::default().command_pool(vk.pool).command_buffer_count(2);
        let lists = unsafe { vk.device.allocate_command_buffers(&info) }.map_err(|e| e.to_string())?;
        log::info!("macgpu: drawing with {}", vk.name);
        Ok(Self {
            vk,
            before: lists[0],
            list: lists[1],
            arena: Arena::default(),
            pools: Vec::new(),
            pool: 0,
            buffers: HashMap::new(),
            images: HashMap::new(),
            surfaces: HashMap::new(),
            records: HashMap::new(),
            twins: HashMap::new(),
            sources: HashMap::new(),
            known: HashMap::new(),
            samplers: HashMap::new(),
            sampler_names: HashMap::new(),
            depths: HashMap::new(),
            work: 0,
            complaints: HashSet::new(),
            notes: None,
            times: Times::default(),
        })
    }

    /// Says something once.
    fn complain(&mut self, what: String) {
        if self.complaints.len() < 1000 && self.complaints.insert(what.clone()) {
            log::warn!("macgpu: {what}");
        }
    }

    fn begin(&mut self) -> Option<()> {
        self.work += 1;
        self.pool = 0;
        self.arena.reset(&mut self.vk);
        if self.twins.len() > 32 {
            std::mem::take(&mut self.twins).into_values().for_each(|t| t.free(&mut self.vk));
        }
        let once = v::CommandBufferBeginInfo::default().flags(v::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
        unsafe {
            for &p in &self.pools {
                self.vk.device.reset_descriptor_pool(p, v::DescriptorPoolResetFlags::empty()).ok()?;
            }
            for l in [self.before, self.list] {
                self.vk.device.begin_command_buffer(l, &once).ok()?;
            }
        }
        Some(())
    }

    fn end(&mut self) -> Option<()> {
        self.vk.barrier(self.before);
        self.vk.barrier(self.list);
        unsafe {
            for l in [self.before, self.list] {
                self.vk.device.end_command_buffer(l).ok()?;
            }
        }
        if let Err(e) = self.vk.run(&[self.before, self.list]) {
            log::error!("macgpu: the graphics card stopped: {e}");
            return None;
        }
        Some(())
    }

    /// Runs one ExecIndirect2 whose streams were read already. `resources`: 24 bytes each.
    pub fn run(&mut self, guest: Guest, resources: &[u8], streams: &[Vec<u8>]) -> Option<()> {
        let start = std::time::Instant::now();
        self.begin()?;
        let mut save = Vec::new();
        for r in resources.chunks_exact(24) {
            let name = (guest.number, u32_at(r, 0));
            let (stale, written, wanted) = (r[4] & 1 != 0, r[5] & 1 != 0, r[6] & 1 != 0);
            if stale && let Some(i) = self.images.get_mut(&name) {
                i.ready = false;
            }
            if stale && let Some(b) = self.buffers.get_mut(&name) {
                b.loaded_in = 0;
            }
            if written || wanted {
                save.push((name, wanted));
            }
        }
        let mut written = draw::Written::default();
        draw::Encoder::new(self, guest, &mut written).streams(streams);

        // What was written goes back to the guest.
        self.vk.barrier(self.list);
        let (mut copied, mut over) = (Vec::new(), HashSet::new());
        let mut names: HashSet<Name> = save.iter().filter(|s| s.1).map(|s| s.0).collect();
        names.extend(written.images.iter().filter(|n| self.images.get(n).is_some_and(|i| i.shared)));
        for n in names {
            // Only what this work used: the pages of the rest may belong to something else.
            if let Some(i) = self.images.get(&n).filter(|i| i.ready && i.loaded_in == self.work) {
                copied.extend(i.save(&mut self.vk, &mut self.arena, self.list));
            }
        }
        let pictures = self.pictures(&written.images);
        let recorded = std::time::Instant::now();
        self.end()?;
        let ran = std::time::Instant::now();
        self.keep_pictures(pictures);
        for c in copied {
            c.write(guest.task, guest.kernel);
        }
        for n in &written.images {
            if let Some(i) = self.images.get_mut(n)
                && let Some(s) = i.surface
            {
                let version = self.surfaces.entry(s).or_default();
                *version += 1;
                // Two textures over the same surface in one work: neither has what the other wrote.
                i.version = if over.insert(s) { *version } else { 0 };
            }
        }
        for n in save.iter().map(|s| s.0).chain(written.buffers) {
            if let Some(b) = self.buffers.get_mut(&n).filter(|b| b.loaded_in == self.work) {
                b.write_back(guest.task);
            }
        }
        self.times.works += 1;
        self.times.record += recorded - start;
        self.times.card += ran - recorded;
        self.times.back += ran.elapsed();
        if self.times.since.get_or_insert(start).elapsed().as_secs() >= 5 {
            log::debug!("macgpu: {:?}", self.times);
            self.times = Times::default();
        }
        Some(())
    }

    fn pictures(&mut self, written: &HashSet<Name>) -> Vec<(String, vk::Part)> {
        if self.notes.is_none() || self.work > 400 {
            return Vec::new();
        }
        for (n, b) in self.buffers.iter().filter(|(_, b)| b.loaded_in == self.work) {
            let file = self.notes.as_ref().unwrap().join(format!("{:04}-{}-{}.buf", self.work, n.0, n.1));
            let _ = std::fs::write(file, &b.before[..b.before.len().min(1 << 20)]);
        }
        let mut all = Vec::new();
        for (n, i) in self.images.iter().filter(|(_, i)| i.loaded_in == self.work && i.samples == 1) {
            let what = if written.contains(n) { "out" } else { "in" };
            if let Some(p) = i.look(&mut self.vk, &mut self.arena, self.list) {
                all.push((format!("{:04}-{what}-{}-{}-{}x{}-{:?}", self.work, n.0, n.1, i.size.0, i.size.1, i.format.vk), p));
            }
        }
        all
    }

    fn keep_pictures(&self, all: Vec<(String, vk::Part)>) {
        for (name, part) in all {
            // The card finished with it.
            let _ = std::fs::write(self.notes.as_ref().unwrap().join(name + ".raw"), unsafe { part.bytes() });
        }
    }

    /// Copies textures to the guest's pages.
    pub fn synchronize(&mut self, guest: Guest, references: &[u8]) {
        if self.begin().is_none() {
            return;
        }
        self.vk.barrier(self.list);
        let mut copied = Vec::new();
        for r in references.chunks_exact(4) {
            self.check(guest, u32_at(r, 0));
            if let Some(i) = self.images.get(&(guest.number, u32_at(r, 0))).filter(|i| i.ready) {
                copied.extend(i.save(&mut self.vk, &mut self.arena, self.list));
            }
        }
        if self.end().is_some() {
            copied.into_iter().for_each(|c| c.write(guest.task, guest.kernel));
        }
    }

    /// The guest wrote these: `references` are entries of 5 to 8 bytes that start with the number.
    pub fn invalidate(&mut self, task: u32, references: &[u8]) {
        for r in references.chunks_exact(8) {
            self.changed(task, u32_at(r, 0));
            if let Some(i) = self.images.get_mut(&(task, u32_at(r, 0))) {
                i.ready = false;
            }
        }
    }

    /// The guest wrote a surface, or its number is of another one now.
    pub fn changed(&mut self, task: u32, reference: u32) {
        if task == 0 {
            *self.surfaces.entry(reference).or_default() += 1;
        }
    }

    pub fn forget(&mut self, task: u32, reference: u32) {
        self.changed(task, reference);
        let name = (task, reference);
        if let Some(b) = self.buffers.remove(&name) {
            self.vk.free_buffer(b.copy);
        }
        if let Some(i) = self.images.remove(&name) {
            i.free(&mut self.vk);
        }
    }

    pub fn forget_state(&mut self, task: u32, reference: u32) {
        let name = (task, reference);
        self.sources.remove(&name);
        self.sampler_names.remove(&name);
        self.depths.remove(&name);
    }

    pub fn forget_task(&mut self, task: u32) {
        let gone: HashSet<Name> = self.buffers.keys().chain(self.images.keys()).filter(|n| n.0 == task).copied().collect();
        gone.into_iter().for_each(|n| self.forget(n.0, n.1));
        self.sources.retain(|n, _| n.0 != task);
        self.records.retain(|n, _| n.0 != task);
        self.sampler_names.retain(|n, _| n.0 != task);
        self.depths.retain(|n, _| n.0 != task);
    }

    pub fn forget_all(&mut self) {
        let tasks: HashSet<u32> = self.buffers.keys().chain(self.images.keys()).chain(self.sources.keys()).map(|n| n.0).collect();
        tasks.into_iter().for_each(|t| self.forget_task(t));
    }

    /// The copy of a buffer, with what the guest has now.
    fn buffer(&mut self, guest: Guest, reference: u32) -> Option<vk::Buffer> {
        let name = (guest.number, reference);
        if let Some(b) = self.buffers.get(&name).filter(|b| b.loaded_in == self.work) {
            return Some(b.copy);
        }
        let r = guest.task.record(reference).filter(|r| r.kind == 1)?;
        let (length, at) = (u64_at(&r.data, 0), u64::from(u32_at(&r.data, 8)) * PAGE);
        if let Some(b) = self.buffers.get(&name).filter(|b| b.at != at || b.before.len() as u64 != length) {
            log::warn!("macgpu: buffer {name:?} moved from {:#x} to {at:#x}, {} to {length} bytes", b.at, b.before.len());
            self.forget(name.0, name.1);
        }
        if !self.buffers.contains_key(&name) {
            if length == 0 || length > MAX_BUFFER || at + length > guest.task.length {
                return None;
            }
            // Shaders read whole words, so a little more than the guest gives.
            let copy = self.vk.buffer(length.next_multiple_of(16) + 16).ok()?;
            unsafe { copy.bytes() }.fill(0);
            log::info!("macgpu: buffer {name:?} of {length} bytes at {at:#x}, flags {:#x}", u8_at(&r.data, 12));
            let b = GuestBuffer { at, copy, before: vec![0; length as usize], loaded_in: 0 };
            self.buffers.insert(name, b);
        }
        let work = self.work;
        let b = self.buffers.get_mut(&name)?;
        if b.loaded_in != work {
            if guest.task.read_into(b.at, &mut b.before).is_none() {
                log::warn!("macgpu: buffer {name:?} at {:#x} without all its pages", b.at);
            }
            // The card is idle until this work is sent.
            let copy = unsafe { b.copy.bytes() };
            copy[..b.before.len()].copy_from_slice(&b.before);
            self.times.buffers += b.before.len() as u64;
        }
        b.loaded_in = work;
        Some(b.copy)
    }

    /// Forgets the texture or the pipeline `reference` if the guest made something else with its number.
    fn check(&mut self, guest: Guest, reference: u32) {
        let name = (guest.number, reference);
        let Some(r) = guest.task.record(reference) else { return };
        let mut now = r.data;
        now.push(r.kind);
        let others = match r.kind {
            5 => vec![guest.kernel.record(u32_at(&now, 0))],
            7 if u32_at(&now, 0) == 14 => {
                let p = Render::read(&now);
                vec![guest.task.record(p.vertex), guest.task.record(p.fragment)]
            }
            7 if u32_at(&now, 0) == 11 => {
                let f = state::Properties::new(now.get(16..).unwrap_or_default()).get(0);
                vec![f.and_then(|f| guest.task.record(f))]
            }
            _ => Vec::new(),
        };
        now.extend(others.into_iter().flatten().flat_map(|r| r.data));
        if self.records.get(&name) != Some(&now) {
            if self.images.contains_key(&name) || self.sources.contains_key(&name) {
                log::info!("macgpu: number {name:?} is something else now");
                self.forget(name.0, name.1);
                self.forget_state(name.0, name.1);
            }
            self.records.insert(name, now);
        }
    }

    /// The texture `reference`, with its texels loaded.
    fn image(&mut self, guest: Guest, reference: u32) -> Option<&mut Image> {
        let name = (guest.number, reference);
        if self.images.get(&name).is_none_or(|i| i.loaded_in != self.work) {
            self.check(guest, reference);
        }
        if !self.images.contains_key(&name) {
            let r = guest.task.record(reference)?;
            let image = Image::new(&mut self.vk, self.before, &r, guest.task, guest.kernel)?;
            self.images.insert(name, image);
        }
        let (work, i) = (self.work, self.images.get_mut(&name)?);
        let version = i.surface.map(|s| *self.surfaces.entry(s).or_insert(1));
        if !i.ready || i.shared && i.loaded_in != work && version != Some(i.version) {
            i.version = version.unwrap_or(0);
            self.times.textures += u64::from(i.size.0) * u64::from(i.size.1) * 4;
            i.load(&mut self.vk, &mut self.arena, self.before, guest.task, guest.kernel);
        }
        i.loaded_in = work;
        Some(i)
    }

    fn sampler(&mut self, s: Sampler) -> v::Sampler {
        if let Some(&made) = self.samplers.get(&s) {
            return made;
        }
        let made = s.make(&self.vk).unwrap_or_default();
        self.samplers.insert(s, made);
        made
    }

    fn sampler_named(&mut self, guest: Guest, reference: u32) -> Option<Sampler> {
        let name = (guest.number, reference);
        if let Some(s) = self.sampler_names.get(&name) {
            return Some(*s);
        }
        let r = guest.task.record(reference).filter(|r| r.kind == 7 && u32_at(&r.data, 0) == 3)?;
        let s = Sampler::read(&r.data);
        log::debug!("macgpu: sampler {:02x?} is {s:?}", r.data);
        self.sampler_names.insert(name, s);
        Some(s)
    }

    fn depth(&mut self, guest: Guest, reference: u32) -> DepthStencil {
        let name = (guest.number, reference);
        if let Some(d) = self.depths.get(&name) {
            return *d;
        }
        let Some(r) = guest.task.record(reference).filter(|r| r.kind == 7 && u32_at(&r.data, 0) == 4) else {
            return DepthStencil::default();
        };
        let d = DepthStencil::read(&r.data);
        log::debug!("macgpu: depth state {:02x?} is {d:?}", r.data);
        self.depths.insert(name, d);
        d
    }

    fn source(&mut self, guest: Guest, reference: u32) -> Option<Rc<std::cell::RefCell<Source>>> {
        let name = (guest.number, reference);
        self.check(guest, reference);
        if let Some(s) = self.sources.get(&name) {
            return s.clone();
        }
        let made = self.read_source(guest, reference);
        if let Err(e) = &made {
            self.complain(format!("pipeline: {e}"));
        }
        let made = made.ok();
        self.sources.insert(name, made.clone());
        made
    }

    fn read_source(&mut self, guest: Guest, reference: u32) -> Result<Rc<std::cell::RefCell<Source>>, String> {
        let r = guest.task.record(reference).filter(|r| r.kind == 7).ok_or("not there")?;
        let (render, functions) = match u32_at(&r.data, 0) {
            14 => {
                let mut p = Render::read(&r.data);
                let f = vec![p.vertex, p.fragment];
                (p.vertex, p.fragment) = (0, p.fragment.min(1));
                (Some(p), f)
            }
            11 => (None, vec![state::Properties::new(r.data.get(16..).unwrap_or_default()).get(0).ok_or("without a function")?]),
            k => return Err(format!("of kind {k}")),
        };
        let mut codes = Vec::new();
        for f in functions.into_iter().filter(|&f| f != 0) {
            let f = guest.task.record(f).filter(|r| r.kind == 6).ok_or("its function is not there")?;
            codes.push(guest.task.read(u64_at(&f.data, 0), u32_at(&f.data, 8) as usize).ok_or("its code is not there")?);
        }
        let mut h = DefaultHasher::new();
        (&render, &codes).hash(&mut h);
        let key = h.finish();
        if let Some(s) = self.known.get(&key) {
            return Ok(s.clone());
        }
        let shaders = codes.iter().map(|c| air::Shader::read(c).map(Rc::new).map_err(|e| e.to_string())).collect::<Result<_, _>>()?;
        let made = Rc::new(std::cell::RefCell::new(Source { render, shaders, made: Vec::new() }));
        self.known.insert(key, made.clone());
        Ok(made)
    }

    fn pipeline(&mut self, source: &std::cell::RefCell<Source>, variant: Variant) -> Option<Rc<state::Pipeline>> {
        let mut s = source.borrow_mut();
        if let Some(m) = s.made.iter().find(|m| m.0 == variant) {
            return m.1.clone();
        }
        let start = std::time::Instant::now();
        let first = s.shaders.first()?.clone();
        let made = match &s.render {
            Some(r) => state::render(&self.vk, r, &first, s.shaders.get(1).map(|f| &**f), &variant),
            None => state::compute(&self.vk, &first, &variant),
        };
        self.times.pipelines += start.elapsed();
        let names: Vec<_> = s.shaders.iter().map(|s| s.name.clone()).collect();
        log::debug!("macgpu: pipeline {names:?} in {:?}", start.elapsed());
        if let Err(e) = &made {
            self.complain(format!("pipeline {names:?}: {e}"));
        }
        let made = made.ok().map(Rc::new);
        s.made.push((variant, made.clone()));
        made
    }

    /// Sets of descriptors that last until the next piece of work.
    fn sets(&mut self, layouts: &[v::DescriptorSetLayout]) -> Option<Vec<v::DescriptorSet>> {
        loop {
            if self.pool == self.pools.len() {
                let size = |ty, descriptor_count| v::DescriptorPoolSize { ty, descriptor_count };
                use v::DescriptorType as T;
                let sizes = [size(T::UNIFORM_BUFFER, 2048), size(T::SAMPLED_IMAGE, 8192), size(T::STORAGE_IMAGE, 1024), size(T::SAMPLER, 8192)];
                let info = v::DescriptorPoolCreateInfo::default().max_sets(2048).pool_sizes(&sizes);
                self.pools.push(unsafe { self.vk.device.create_descriptor_pool(&info, None) }.ok()?);
            }
            let info = v::DescriptorSetAllocateInfo::default().descriptor_pool(self.pools[self.pool]).set_layouts(layouts);
            match unsafe { self.vk.device.allocate_descriptor_sets(&info) } {
                Ok(s) => return Some(s),
                Err(v::Result::ERROR_OUT_OF_POOL_MEMORY | v::Result::ERROR_FRAGMENTED_POOL) if self.pool + 1 == self.pools.len() && self.pools.len() > 256 => return None,
                Err(v::Result::ERROR_OUT_OF_POOL_MEMORY | v::Result::ERROR_FRAGMENTED_POOL) => self.pool += 1,
                Err(_) => return None,
            }
        }
    }
}

impl GuestBuffer {
    /// The guest may be writing other parts of the same pages, so only the words the card changed are written.
    fn write_back(&mut self, task: &Task) {
        // The work is over: the card does not write any more.
        let now = unsafe { self.copy.bytes() };
        for (i, (new, old)) in now.chunks(PAGE as usize).zip(self.before.chunks_mut(PAGE as usize)).enumerate() {
            let new = &new[..old.len()];
            if new == old {
                continue;
            }
            let mut at = 0;
            while at < old.len() {
                let changed = |k: usize| new[k..(k + 4).min(old.len())] != old[k..(k + 4).min(old.len())];
                let first = at;
                while at < old.len() && changed(at) {
                    at += 4;
                }
                if at > first {
                    let end = at.min(old.len());
                    let _ = task.write(self.at + i as u64 * PAGE + first as u64, &new[first..end]);
                } else {
                    at += 4;
                }
            }
            old.copy_from_slice(new);
        }
    }
}
