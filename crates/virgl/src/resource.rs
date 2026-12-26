//! Guest resources: GL textures and buffers, plus the guest memory behind them.
//!
//! Validation follows virglrenderer (src/vrend/vrend_renderer.c), Copyright (C) 2014 Red Hat Inc., MIT licence.

use crate::caps::Limits;
use crate::formats::{Desc, Formats, GlFormat, desc};
use crate::{Box3, Error, IoVec, ResourceCreate, gl};
use gl::types::{GLenum, GLint, GLsizei, GLuint};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub const BUFFER: u32 = 0;
pub const TEX_1D: u32 = 1;
pub const TEX_2D: u32 = 2;
pub const TEX_3D: u32 = 3;
pub const TEX_CUBE: u32 = 4;
pub const TEX_RECT: u32 = 5;
pub const TEX_1D_ARRAY: u32 = 6;
pub const TEX_2D_ARRAY: u32 = 7;
pub const TEX_CUBE_ARRAY: u32 = 8;

const BIND_CUSTOM: u32 = 1 << 17;
const BIND_STAGING: u32 = 1 << 19;

/// Largest buffer a guest may create; the protocol's offsets and GL's are signed 32-bit in places.
const MAX_BUFFER: u32 = i32::MAX as u32;

/// Largest query-result buffer; they hold a few numbers.
const MAX_HOST_BUFFER: u32 = 16 << 20;

/// Everything the resources of one guest may take from the host, in bytes.
const BUDGET: u64 = 4 << 30;
/// Counted for each resource on top of its contents: GL objects are not free either.
const OVERHEAD: u64 = 16 << 10;

/// Host memory in use on behalf of the guest.
#[derive(Default)]
pub struct Budget(Rc<Cell<u64>>);

/// A share of the budget, given back when dropped. Resources outlive the guest's handle while views refer to them, so
/// counting at creation and release would miss them.
pub struct Charge {
    used: Rc<Cell<u64>>,
    bytes: u64,
}

impl Budget {
    fn take(&self, bytes: u64) -> Result<Charge, Error> {
        let used = self.0.get().checked_add(bytes).filter(|&u| u <= BUDGET);
        self.0.set(used.ok_or(Error::Invalid("the guest uses too much video memory"))?);
        Ok(Charge { used: self.0.clone(), bytes })
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        self.used.set(self.used.get() - self.bytes);
    }
}

/// Guest memory as a list of host-virtual ranges.
#[derive(Default)]
pub struct Backing {
    charge: Option<Charge>,
    iov: Vec<IoVec>,
    /// Offset of each range within the whole.
    starts: Vec<usize>,
    len: usize,
}

impl Backing {
    pub fn new(iov: Vec<IoVec>) -> Result<Self, Error> {
        let mut b = Backing::default();
        for v in iov {
            if v.len == 0 {
                continue;
            }
            let next = b.len.checked_add(v.len).filter(|&n| n <= isize::MAX as usize);
            let next = next.ok_or(Error::Invalid("backing is too large"))?;
            match b.iov.last_mut() {
                // Guest pages are usually contiguous on the host too: fewer pieces, more zero-copy uploads.
                Some(last) if last.ptr as usize + last.len == v.ptr as usize => last.len += v.len,
                _ => {
                    b.iov.push(v);
                    b.starts.push(b.len);
                }
            }
            b.len = next;
        }
        Ok(b)
    }

    /// Like `new`, for a list that stays: its size is up to the guest.
    pub fn charged(iov: Vec<IoVec>, budget: &Budget) -> Result<Self, Error> {
        let mut b = Self::new(iov)?;
        b.charge = Some(budget.take((b.iov.len() * (size_of::<IoVec>() + size_of::<usize>())) as u64)?);
        Ok(b)
    }

    pub fn len(&self) -> usize {
        self.len
    }

    /// Calls `f(pointer, offset in the run, length)` for each piece of `[offset, offset + len)`.
    fn pieces(&self, offset: usize, len: usize, mut f: impl FnMut(*mut u8, usize, usize)) -> bool {
        let Some(end) = offset.checked_add(len).filter(|&e| e <= self.len) else { return false };
        if len == 0 {
            return true;
        }
        let mut i = self.starts.partition_point(|&s| s <= offset) - 1;
        let mut pos = offset;
        while pos < end {
            let skip = pos - self.starts[i];
            let n = (self.iov[i].len - skip).min(end - pos);
            // SAFETY: `skip` is below the length of range `i`.
            f(unsafe { self.iov[i].ptr.add(skip) }, pos - offset, n);
            pos += n;
            i += 1;
        }
        true
    }

    /// False when out of range, in which case nothing is copied.
    #[must_use]
    pub fn read(&self, offset: usize, dst: &mut [u8]) -> bool {
        let out = dst.as_mut_ptr();
        // SAFETY: `pieces` stays inside `dst.len()`, and the ranges are valid by the contract of `IoVec`. The guest may
        // write concurrently; a raw copy only ever yields stale bytes.
        self.pieces(offset, dst.len(), |p, at, n| unsafe { std::ptr::copy(p, out.add(at), n) })
    }

    #[must_use]
    pub fn write(&self, offset: usize, src: &[u8]) -> bool {
        let from = src.as_ptr();
        // SAFETY: as in `read`.
        self.pieces(offset, src.len(), |p, at, n| unsafe { std::ptr::copy(from.add(at), p, n) })
    }

    /// Pointer to `[offset, offset + len)` if it lies in a single range.
    pub fn contiguous(&self, offset: usize, len: usize) -> Option<*mut u8> {
        let mut out = None;
        let mut n = 0;
        self.pieces(offset, len, |p, _, _| {
            out = Some(p);
            n += 1;
        });
        out.filter(|_| n == 1)
    }
}

pub enum Storage {
    Buffer(GLuint),
    Texture(GLuint),
    /// `VIRGL_BIND_CUSTOM`: query results and the like, mirrored to the guest.
    Host(RefCell<Vec<u8>>),
    /// `VIRGL_BIND_STAGING`: guest memory only.
    Guest,
}

pub struct Resource {
    pub args: ResourceCreate,
    pub desc: &'static Desc,
    pub storage: Storage,
    /// GL texture target; `GL_NONE` for buffers.
    pub target: GLenum,
    /// Meaningful for textures only.
    pub gl: Option<GlFormat>,
    pub backing: RefCell<Backing>,
    _charge: Charge,
}

/// Bytes of all the texels, more or less: drivers pad and compress.
fn size_of_contents(a: &ResourceCreate, desc: &Desc) -> u64 {
    if a.target == BUFFER {
        return if a.bind == BIND_STAGING { 0 } else { a.width.into() };
    }
    let factors = |level| {
        let (cols, rows) = desc.blocks(minify(a.width, level), minify(a.height, level));
        [cols, rows, minify(a.depth, level), a.array_size.max(1), a.nr_samples.max(1), desc.block_bytes]
    };
    let level = |l| factors(l).iter().fold(1u64, |n, &f| n.saturating_mul(f.into()));
    (0..=a.last_level.min(31)).fold(0, |n, l| n.saturating_add(level(l)))
}

pub fn minify(v: u32, level: u32) -> u32 {
    v.checked_shr(level).unwrap_or(0).max(1)
}

impl Resource {
    pub fn create(args: &ResourceCreate, limits: &Limits, formats: &Formats, budget: &Budget) -> Result<Self, Error> {
        let desc = desc(args.format).ok_or(Error::Invalid("resource format"))?;
        let mut res = Resource {
            args: *args,
            desc,
            storage: Storage::Guest,
            target: gl::NONE,
            gl: None,
            backing: RefCell::default(),
            _charge: budget.take(size_of_contents(args, desc).saturating_add(OVERHEAD))?,
        };
        if args.target == BUFFER {
            if args.width > MAX_BUFFER || args.last_level != 0 || args.height > 1 || args.depth > 1 {
                return Err(Error::Invalid("buffer size"));
            }
            res.storage = match args.bind {
                BIND_CUSTOM if args.width > MAX_HOST_BUFFER => return Err(Error::Invalid("buffer size")),
                BIND_CUSTOM => Storage::Host(RefCell::new(vec![0; args.width as usize])),
                BIND_STAGING => Storage::Guest,
                _ => Storage::Buffer(create_buffer(args.width)?),
            };
            return Ok(res);
        }
        let f = formats.get(args.format).ok_or(Error::Invalid("unsupported texture format"))?;
        check_texture(args, f, limits)?;
        let (target, tex) = create_texture(args, f)?;
        res.target = target;
        res.gl = Some(*f);
        res.storage = Storage::Texture(tex);
        Ok(res)
    }

    pub fn buffer(&self) -> Option<GLuint> {
        match self.storage {
            Storage::Buffer(b) => Some(b),
            _ => None,
        }
    }

    pub fn texture(&self) -> Option<GLuint> {
        match self.storage {
            Storage::Texture(t) => Some(t),
            _ => None,
        }
    }

    /// Writes something the guest reads through its mapping. False if it does not fit.
    pub fn write_guest(&self, at: usize, data: &[u8]) -> bool {
        let mut host = false;
        if let Storage::Host(h) = &self.storage
            && let Some(end) = at.checked_add(data.len())
            && let Some(d) = h.borrow_mut().get_mut(at..end)
        {
            d.copy_from_slice(data);
            host = true;
        }
        self.backing.borrow().write(at, data) || host
    }

    pub fn is_ms(&self) -> bool {
        self.args.nr_samples > 1
    }

    /// Size of a mip level; the third component counts slices, layers or faces.
    pub fn level_size(&self, level: u32) -> (u32, u32, u32) {
        let a = &self.args;
        (minify(a.width, level), if a.target == TEX_1D_ARRAY { 1 } else { minify(a.height, level) }, self.layers(level))
    }

    pub fn layers(&self, level: u32) -> u32 {
        match self.args.target {
            TEX_3D => minify(self.args.depth, level),
            TEX_CUBE | TEX_1D_ARRAY | TEX_2D_ARRAY | TEX_CUBE_ARRAY => self.args.array_size,
            _ => 1,
        }
    }

    /// Whether the box lies inside the level; buffers are one row of bytes.
    pub fn contains(&self, level: u32, b: &Box3) -> bool {
        if level > self.args.last_level {
            return false;
        }
        let fits = |at: u32, n: u32, max: u32| at.checked_add(n).is_some_and(|end| end <= max);
        let (lw, lh, ld) =
            if self.args.target == BUFFER { (self.args.width, 1, 1) } else { self.level_size(level) };
        fits(b.x, b.w, lw) && fits(b.y, b.h, lh) && fits(b.z, b.d, ld)
    }
}

impl Drop for Resource {
    fn drop(&mut self) {
        // SAFETY: names owned by this resource; a context of the share group is always current on the GL thread.
        unsafe {
            match self.storage {
                Storage::Buffer(b) => gl::DeleteBuffers(1, &b),
                Storage::Texture(t) => gl::DeleteTextures(1, &t),
                _ => {}
            }
        }
        crate::names_changed();
    }
}

/// Clears stale errors so that the next `alloc_ok` speaks about the call in between.
fn drain_errors() {
    for _ in 0..8 {
        // SAFETY: a context is current.
        if unsafe { gl::GetError() } == gl::NO_ERROR {
            break;
        }
    }
}

fn alloc_ok() -> bool {
    // SAFETY: a context is current.
    unsafe { gl::GetError() == gl::NO_ERROR }
}

fn create_buffer(size: u32) -> Result<GLuint, Error> {
    let mut b = 0;
    drain_errors();
    // SAFETY: a new buffer without initial data.
    unsafe {
        gl::CreateBuffers(1, &mut b);
        gl::NamedBufferStorage(
            b,
            size.max(1) as isize,
            std::ptr::null(),
            gl::DYNAMIC_STORAGE_BIT | gl::MAP_READ_BIT | gl::MAP_WRITE_BIT,
        );
        if !alloc_ok() {
            gl::DeleteBuffers(1, &b);
            return Err(Error::Invalid("out of memory for a buffer"));
        }
        // The driver may hand out memory with somebody else's data in it.
        gl::ClearNamedBufferData(b, gl::R8UI, gl::RED_INTEGER, gl::UNSIGNED_BYTE, std::ptr::null());
    }
    Ok(b)
}

fn check_texture(a: &ResourceCreate, f: &GlFormat, l: &Limits) -> Result<(), Error> {
    let fail = |c: bool, msg| if c { Err(Error::Invalid(msg)) } else { Ok(()) };
    fail(a.target > TEX_CUBE_ARRAY, "texture target")?;
    fail(a.width == 0 || a.height == 0 || a.depth == 0, "empty texture")?;
    let array = matches!(a.target, TEX_1D_ARRAY | TEX_2D_ARRAY | TEX_CUBE | TEX_CUBE_ARRAY);
    fail(array && a.array_size == 0 || !array && a.array_size > 1, "array size")?;
    fail(a.target != TEX_3D && a.depth != 1, "depth of a texture that is not 3D")?;
    fail(matches!(a.target, TEX_1D | TEX_1D_ARRAY) && a.height != 1, "height of a 1D texture")?;
    let cube = matches!(a.target, TEX_CUBE | TEX_CUBE_ARRAY);
    fail(cube && a.width != a.height, "cube map is not square")?;
    fail(a.target == TEX_CUBE && a.array_size != 6 || cube && !a.array_size.is_multiple_of(6), "cube map layers")?;
    let max = match a.target {
        TEX_3D => l.max_3d,
        TEX_CUBE | TEX_CUBE_ARRAY => l.max_cube,
        _ => l.max_2d,
    };
    fail(a.width > max || a.height > max || a.depth > l.max_3d || a.array_size > l.max_layers, "texture size")?;
    let largest = a.width.max(a.height).max(a.depth);
    fail(a.last_level > largest.ilog2(), "mipmap levels")?;
    fail(a.last_level > 0 && a.target == TEX_RECT, "mipmaps on a rectangle texture")?;
    if a.nr_samples > 1 {
        fail(!f.multisample || a.nr_samples > l.max_samples, "sample count")?;
        fail(!matches!(a.target, TEX_2D | TEX_2D_ARRAY) || a.last_level > 0, "multisample texture target")?;
    }
    let d = desc(a.format).ok_or(Error::Invalid("resource format"))?;
    fail(d.is_compressed() && matches!(a.target, TEX_1D | TEX_1D_ARRAY), "compressed texture target")
}

pub fn gl_target(a: &ResourceCreate, rect: bool) -> GLenum {
    let ms = a.nr_samples > 1;
    match a.target {
        TEX_1D => gl::TEXTURE_1D,
        TEX_3D => gl::TEXTURE_3D,
        TEX_CUBE => gl::TEXTURE_CUBE_MAP,
        TEX_RECT if rect => gl::TEXTURE_RECTANGLE,
        TEX_1D_ARRAY => gl::TEXTURE_1D_ARRAY,
        TEX_2D_ARRAY if ms => gl::TEXTURE_2D_MULTISAMPLE_ARRAY,
        TEX_2D_ARRAY => gl::TEXTURE_2D_ARRAY,
        TEX_CUBE_ARRAY => gl::TEXTURE_CUBE_MAP_ARRAY,
        _ if ms => gl::TEXTURE_2D_MULTISAMPLE,
        _ => gl::TEXTURE_2D,
    }
}

fn create_texture(a: &ResourceCreate, f: &GlFormat) -> Result<(GLenum, GLuint), Error> {
    let target = gl_target(a, f.rect);
    let (w, h) = (a.width as GLsizei, a.height as GLsizei);
    let (layers, levels) = (a.array_size as GLsizei, a.last_level as GLsizei + 1);
    let samples = a.nr_samples as GLsizei;
    let mut t = 0;
    drain_errors();
    // SAFETY: a new texture with checked dimensions.
    unsafe {
        gl::CreateTextures(target, 1, &mut t);
        match target {
            gl::TEXTURE_1D => gl::TextureStorage1D(t, levels, f.internal, w),
            gl::TEXTURE_1D_ARRAY => gl::TextureStorage2D(t, levels, f.internal, w, layers),
            gl::TEXTURE_2D_MULTISAMPLE => gl::TextureStorage2DMultisample(t, samples, f.internal, w, h, gl::TRUE),
            gl::TEXTURE_2D_MULTISAMPLE_ARRAY => {
                gl::TextureStorage3DMultisample(t, samples, f.internal, w, h, layers, gl::TRUE)
            }
            gl::TEXTURE_3D => gl::TextureStorage3D(t, levels, f.internal, w, h, a.depth as GLsizei),
            gl::TEXTURE_2D_ARRAY | gl::TEXTURE_CUBE_MAP_ARRAY => {
                gl::TextureStorage3D(t, levels, f.internal, w, h, layers)
            }
            _ => gl::TextureStorage2D(t, levels, f.internal, w, h),
        }
        if !alloc_ok() {
            gl::DeleteTextures(1, &t);
            return Err(Error::Invalid("the driver rejected the texture"));
        }
        // As for buffers. GL cannot clear compressed textures.
        if !desc(a.format).is_none_or(|d| d.is_compressed()) {
            for level in 0..levels {
                gl::ClearTexImage(t, level, f.glformat, f.gltype, std::ptr::null());
            }
            drain_errors();
        }
        if !matches!(target, gl::TEXTURE_2D_MULTISAMPLE | gl::TEXTURE_2D_MULTISAMPLE_ARRAY) {
            // Without a sampler object the default minification filter would need mipmaps.
            gl::TextureParameteri(t, gl::TEXTURE_MIN_FILTER, gl::NEAREST as GLint);
            gl::TextureParameteri(t, gl::TEXTURE_MAG_FILTER, gl::NEAREST as GLint);
        }
    }
    Ok((target, t))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iov(b: &mut [u8]) -> IoVec {
        IoVec { ptr: b.as_mut_ptr(), len: b.len() }
    }

    #[test]
    fn backing_crosses_pieces_and_checks_bounds() {
        let (mut a, mut gap, mut b) = ([1u8, 2, 3], [0u8; 5], [4u8, 5]);
        let back = Backing::new(vec![iov(&mut a), iov(&mut gap[..0]), iov(&mut b)]).unwrap();
        assert_eq!(back.len(), 5);
        let mut out = [0; 4];
        assert!(back.read(1, &mut out));
        assert_eq!(out, [2, 3, 4, 5]);
        assert!(!back.read(2, &mut out));
        assert!(!back.read(usize::MAX, &mut out));
        assert!(back.write(2, &[9, 8]));
        assert_eq!((a[2], b[0]), (9, 8));
        assert!(back.contiguous(0, 3).is_some());
        assert!(back.contiguous(2, 2).is_none());
        assert!(back.contiguous(4, 2).is_none());
    }

    #[test]
    fn the_budget_is_kept_and_given_back() {
        let args = ResourceCreate {
            target: TEX_2D,
            format: 1,
            bind: 0,
            width: 16384,
            height: 16384,
            depth: 1,
            array_size: 1,
            last_level: 14,
            nr_samples: 0,
            flags: 0,
        };
        let d = desc(1).unwrap(); // B8G8R8A8
        let bytes = size_of_contents(&args, d);
        assert!(((1 << 30) * 4 / 3 - 64..=(1 << 30) * 4 / 3).contains(&bytes), "{bytes}");
        let huge = ResourceCreate { width: u32::MAX, height: u32::MAX, array_size: u32::MAX, ..args };
        assert_eq!(size_of_contents(&huge, d), u64::MAX);

        let budget = Budget::default();
        let held: Vec<_> = (0..3).map(|_| budget.take(bytes).unwrap()).collect();
        assert!(budget.take(bytes).is_err());
        drop(held);
        assert_eq!(budget.0.get(), 0);
        let mut m = [0u8; 8];
        let back = Backing::charged(vec![iov(&mut m)], &budget).unwrap();
        assert!(budget.0.get() > 0);
        drop(back);
        assert_eq!(budget.0.get(), 0);
    }

    #[test]
    fn adjacent_ranges_are_merged() {
        let mut m = [0u8; 8];
        let p = m.as_mut_ptr();
        // SAFETY: both halves of `m`.
        let halves = vec![IoVec { ptr: p, len: 4 }, IoVec { ptr: unsafe { p.add(4) }, len: 4 }];
        assert!(Backing::new(halves).unwrap().contiguous(2, 4).is_some());
    }
}
