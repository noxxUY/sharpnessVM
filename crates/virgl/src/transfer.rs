//! Copies between guest memory and GL textures/buffers.
//!
//! Texel row N of a GL texture is always row N of the guest's image, so nothing is ever flipped: Gallium already
//! flips window-system framebuffers on the guest side, and `VIRGL_RESOURCE_Y_0_TOP` only told vrend's callers
//! which way up a scanout is.

use crate::formats::fmt;
use crate::resource::{BUFFER, Backing, Resource, Storage, TEX_1D_ARRAY};
use crate::{Box3, Error, Transfer, gl};
use gl::types::{GLint, GLsizei, GLuint};

/// Where the texels of a transfer sit in the backing.
#[derive(Clone, Copy)]
struct Span {
    offset: usize,
    row: usize,
    rows: usize,
    layers: usize,
    stride: usize,
    layer_stride: usize,
}

impl Span {
    /// Validates the box against the resource and the memory layout against the backing's size.
    fn new(res: &Resource, t: &Transfer, backing_len: usize) -> Result<Self, Error> {
        let b = &t.region;
        if !res.contains(t.level, b) {
            return Err(Error::Invalid("transfer box is outside the resource"));
        }
        let bytes = u64::from(res.desc.block_bytes);
        let (lw, lh, _) = res.level_size(t.level);
        // GL refuses parts of compressed blocks, except at the edges of the level.
        let whole = |at: u32, n: u32, size: u32, block: u32| {
            at.is_multiple_of(block) && (n.is_multiple_of(block) || at + n == size)
        };
        if !whole(b.x, b.w, lw, res.desc.block_w.max(1)) || !whole(b.y, b.h, lh, res.desc.block_h.max(1)) {
            return Err(Error::Invalid("transfer box cuts a compressed block"));
        }
        let (cols, rows) = res.desc.blocks(b.w, b.h);
        let (level_cols, level_rows) = res.desc.blocks(lw, lh);
        let row = u64::from(cols) * bytes;
        let stride = if t.stride != 0 { u64::from(t.stride) } else { u64::from(level_cols) * bytes };
        if stride < row {
            return Err(Error::Invalid("transfer stride"));
        }
        let layer_stride =
            if t.layer_stride != 0 { u64::from(t.layer_stride) } else { stride * u64::from(level_rows) };
        if b.d > 1 && layer_stride < stride * u64::from(rows.saturating_sub(1)) + row {
            return Err(Error::Invalid("transfer layer stride"));
        }
        // Every factor is below 2^32, so none of these can overflow.
        let extent = if row == 0 || rows == 0 || b.d == 0 {
            0
        } else {
            u128::from(b.d - 1) * u128::from(layer_stride) + u128::from(u64::from(rows - 1) * stride + row)
        };
        if u128::from(t.offset) + extent > backing_len as u128 {
            return Err(Error::Invalid("transfer is larger than the backing"));
        }
        Ok(Span {
            offset: t.offset as usize,
            row: row as usize,
            rows: rows as usize,
            layers: b.d as usize,
            stride: stride as usize,
            layer_stride: layer_stride as usize,
        })
    }

    fn tight_len(&self) -> Option<usize> {
        self.row.checked_mul(self.rows)?.checked_mul(self.layers)
    }

    fn is_tight(&self) -> bool {
        (self.rows <= 1 || self.stride == self.row)
            && (self.layers <= 1 || self.layer_stride == self.row * self.rows)
    }

    /// Calls `f(offset in the backing, offset in tight data)` for each row.
    fn for_rows(&self, mut f: impl FnMut(usize, usize) -> bool) -> bool {
        (0..self.layers).all(|z| {
            (0..self.rows).all(|y| {
                f(self.offset + z * self.layer_stride + y * self.stride, (z * self.rows + y) * self.row)
            })
        })
    }
}

/// Reused between transfers to avoid zeroing and allocating.
#[derive(Default)]
pub struct Scratch(Vec<u8>);

/// Above this, scratch memory is returned to the system after use.
const KEEP: usize = 16 << 20;

impl Scratch {
    fn get(&mut self, len: usize) -> Result<&mut [u8], Error> {
        if self.0.len() < len {
            self.0.try_reserve_exact(len - self.0.len()).map_err(|_| Error::Invalid("transfer is too large"))?;
            self.0.resize(len, 0);
        }
        Ok(&mut self.0[..len])
    }
    fn trim(&mut self) {
        if self.0.len() > KEEP {
            self.0 = Vec::new();
        }
    }
}

/// Guest memory to resource.
pub fn upload(res: &Resource, mem: &Backing, t: &Transfer, scratch: &mut Scratch) -> Result<(), Error> {
    if res.args.target == BUFFER {
        return upload_buffer(res, mem, t, scratch);
    }
    let span = Span::new(res, t, mem.len())?;
    let len = span.tight_len().ok_or(Error::Invalid("transfer is too large"))?;
    if len == 0 || res.is_ms() {
        return Ok(());
    }
    let z24 = res.args.format == fmt::Z24X8_UNORM;
    let bytes = res.desc.block_bytes as usize;
    // Uncompressed, one piece, whole texels between rows: GL can read guest memory directly.
    // GL sees the layers of a 1D array as rows.
    let pitch = if res.args.target == TEX_1D_ARRAY && span.layers > 1 { span.layer_stride } else { span.stride };
    let image = if span.layers > 1 { span.layer_stride } else { 0 };
    if !res.desc.is_compressed() && !z24 && pitch % bytes == 0 && image % span.stride == 0 {
        let extent = (span.layers - 1) * span.layer_stride + (span.rows - 1) * span.stride + span.row;
        if let Some(p) = mem.contiguous(span.offset, extent) {
            // SAFETY: the pixel store below makes GL read exactly `extent` bytes from `p`.
            unsafe {
                gl::PixelStorei(gl::UNPACK_ROW_LENGTH, (pitch / bytes) as GLint);
                gl::PixelStorei(gl::UNPACK_IMAGE_HEIGHT, (image / span.stride) as GLint);
                sub_image(res, t.level, &t.region, len, p);
                gl::PixelStorei(gl::UNPACK_ROW_LENGTH, 0);
                gl::PixelStorei(gl::UNPACK_IMAGE_HEIGHT, 0);
            }
            return Ok(());
        }
    }
    let data = scratch.get(len)?;
    let ok = if span.is_tight() {
        mem.read(span.offset, data)
    } else {
        span.for_rows(|at, tight| mem.read(at, &mut data[tight..tight + span.row]))
    };
    if !ok {
        return Err(Error::Invalid("transfer is larger than the backing"));
    }
    if z24 {
        // The guest keeps depth in the low 24 bits, GL_UNSIGNED_INT wants it at the top.
        data.as_chunks_mut::<4>().0.iter_mut().for_each(|c| *c = (u32::from_le_bytes(*c) << 8).to_le_bytes());
    }
    // SAFETY: `data` holds the box tightly packed.
    unsafe { sub_image(res, t.level, &t.region, len, data.as_ptr()) };
    scratch.trim();
    Ok(())
}

fn upload_buffer(res: &Resource, mem: &Backing, t: &Transfer, scratch: &mut Scratch) -> Result<(), Error> {
    let (at, len, off) = buffer_range(res, t, mem.len())?;
    if len == 0 {
        return Ok(());
    }
    match &res.storage {
        Storage::Buffer(b) => {
            let p = match mem.contiguous(off, len) {
                Some(p) => p.cast_const(),
                None => {
                    let data = scratch.get(len)?;
                    if !mem.read(off, data) {
                        return Err(Error::Invalid("transfer is larger than the backing"));
                    }
                    data.as_ptr()
                }
            };
            // SAFETY: `p` holds `len` bytes and the range is inside the buffer.
            unsafe { gl::NamedBufferSubData(*b, at as isize, len as isize, p.cast()) };
            scratch.trim();
        }
        Storage::Host(h) => {
            let _ = mem.read(off, &mut h.borrow_mut()[at..at + len]);
        }
        // The staging resource is guest memory already.
        _ => {}
    }
    Ok(())
}

/// `(offset in the buffer, length, offset in the backing)`
fn buffer_range(res: &Resource, t: &Transfer, backing_len: usize) -> Result<(usize, usize, usize), Error> {
    let b = &t.region;
    if !res.contains(0, &Box3 { x: b.x, w: b.w, ..Box3::default() }) {
        return Err(Error::Invalid("transfer box is outside the buffer"));
    }
    if t.offset.checked_add(u64::from(b.w)).is_none_or(|e| e > backing_len as u64) {
        return Err(Error::Invalid("transfer is larger than the backing"));
    }
    Ok((b.x as usize, b.w as usize, t.offset as usize))
}

/// # Safety
/// `p` must hold the box under the current unpack state; `size` is its tightly packed length.
unsafe fn sub_image(res: &Resource, level: u32, b: &Box3, size: usize, p: *const u8) {
    let (Some(tex), Some(f)) = (res.texture(), &res.gl) else { return };
    let level = level as GLint;
    let [x, y, z] = [b.x, b.y, b.z].map(|v| v as GLint);
    let [w, h, d] = [b.w, b.h, b.d].map(|v| v as GLsizei);
    let p = p.cast();
    // SAFETY: the box was checked against the level; the caller vouches for the memory.
    unsafe {
        if res.desc.is_compressed() {
            let size = size as GLsizei;
            match res.target {
                gl::TEXTURE_2D => gl::CompressedTextureSubImage2D(tex, level, x, y, w, h, f.internal, size, p),
                _ => gl::CompressedTextureSubImage3D(tex, level, x, y, z, w, h, d, f.internal, size, p),
            }
            return;
        }
        gl::PixelStorei(gl::UNPACK_ALIGNMENT, 1);
        match res.target {
            gl::TEXTURE_1D => gl::TextureSubImage1D(tex, level, x, w, f.glformat, f.gltype, p),
            gl::TEXTURE_1D_ARRAY => gl::TextureSubImage2D(tex, level, x, z, w, d, f.glformat, f.gltype, p),
            gl::TEXTURE_2D | gl::TEXTURE_RECTANGLE => {
                gl::TextureSubImage2D(tex, level, x, y, w, h, f.glformat, f.gltype, p)
            }
            _ => gl::TextureSubImage3D(tex, level, x, y, z, w, h, d, f.glformat, f.gltype, p),
        }
    }
}

/// Resource to guest memory.
pub fn download(res: &Resource, mem: &Backing, t: &Transfer, scratch: &mut Scratch) -> Result<(), Error> {
    if res.args.target == BUFFER {
        let (at, len, off) = buffer_range(res, t, mem.len())?;
        if len == 0 {
            return Ok(());
        }
        match &res.storage {
            Storage::Buffer(b) => {
                let data = scratch.get(len)?;
                // SAFETY: the range is inside the buffer and `data` is `len` bytes.
                unsafe { gl::GetNamedBufferSubData(*b, at as isize, len as isize, data.as_mut_ptr().cast()) };
                let _ = mem.write(off, data);
                scratch.trim();
            }
            Storage::Host(h) => {
                let _ = mem.write(off, &h.borrow()[at..at + len]);
            }
            _ => {}
        }
        return Ok(());
    }
    let span = Span::new(res, t, mem.len())?;
    let len = span.tight_len().ok_or(Error::Invalid("transfer is too large"))?;
    let size = GLsizei::try_from(len).map_err(|_| Error::Invalid("transfer is too large"))?;
    if len == 0 || res.is_ms() {
        return Ok(());
    }
    let (Some(tex), Some(f)) = (res.texture(), &res.gl) else { return Ok(()) };
    let data = scratch.get(len)?;
    read_texture(tex, res, f.glformat, f.gltype, t.level, &t.region, size, data.as_mut_ptr().cast());
    if res.args.format == fmt::Z24X8_UNORM {
        data.as_chunks_mut::<4>().0.iter_mut().for_each(|c| *c = (u32::from_le_bytes(*c) >> 8).to_le_bytes());
    }
    let ok = if span.is_tight() {
        mem.write(span.offset, data)
    } else {
        span.for_rows(|at, tight| mem.write(at, &data[tight..tight + span.row]))
    };
    scratch.trim();
    if ok { Ok(()) } else { Err(Error::Invalid("transfer is larger than the backing")) }
}

/// Reads a box, tightly packed. GL never writes more than `size` bytes; `out` may be an offset into a bound PBO.
#[allow(clippy::too_many_arguments)]
fn read_texture(
    tex: GLuint,
    res: &Resource,
    format: u32,
    ty: u32,
    level: u32,
    b: &Box3,
    size: GLsizei,
    out: *mut std::ffi::c_void,
) {
    let level = level as GLint;
    let (y, z) = if res.args.target == TEX_1D_ARRAY { (b.z, 0) } else { (b.y, b.z) };
    let (h, d) = if res.args.target == TEX_1D_ARRAY { (b.d, 1) } else { (b.h, b.d) };
    let [x, y, z] = [b.x, y, z].map(|v| v as GLint);
    let [w, h, d] = [b.w, h, d].map(|v| v as GLsizei);
    // SAFETY: the box was checked by the caller and `size` bounds the write.
    unsafe {
        gl::PixelStorei(gl::PACK_ALIGNMENT, 1);
        if res.desc.is_compressed() {
            gl::GetCompressedTextureSubImage(tex, level, x, y, z, w, h, d, size, out);
        } else {
            gl::GetTextureSubImage(tex, level, x, y, z, w, h, d, format, ty, size, out);
        }
    }
}

/// Starts copying the top-left `w`x`h` of level 0 into the bound pixel pack buffer as BGRX.
pub fn read_bgrx_to_pbo(res: &Resource, w: u32, h: u32, size: GLsizei) {
    let Some(tex) = res.texture() else { return };
    let b = Box3 { w, h, d: 1, ..Box3::default() };
    read_texture(tex, res, gl::BGRA, gl::UNSIGNED_BYTE, 0, &b, size, std::ptr::null_mut());
}

/// Copies texels between formats of equal size that GL does not consider compatible.
pub fn copy_through_buffer(
    dst: &Resource,
    dst_level: u32,
    at: [u32; 3],
    src: &Resource,
    src_level: u32,
    b: &Box3,
) -> Result<(), Error> {
    let (Some(tex), Some(f)) = (src.texture(), &src.gl) else { return Ok(()) };
    let (cols, rows) = src.desc.blocks(b.w, b.h);
    let size = [rows, b.d, src.desc.block_bytes].iter().try_fold(cols, |a, &v| a.checked_mul(v));
    let Some(size) = size.and_then(|s| GLsizei::try_from(s).ok()).filter(|_| !src.is_ms()) else {
        return Err(Error::Invalid("copy between incompatible formats"));
    };
    let mut pbo = 0;
    let to = Box3 { x: at[0], y: at[1], z: at[2], ..*b };
    // SAFETY: `pbo` holds exactly the box; both boxes were checked by the caller.
    unsafe {
        gl::CreateBuffers(1, &mut pbo);
        gl::NamedBufferStorage(pbo, size as isize, std::ptr::null(), 0);
        gl::BindBuffer(gl::PIXEL_PACK_BUFFER, pbo);
        read_texture(tex, src, f.glformat, f.gltype, src_level, b, size, std::ptr::null_mut());
        gl::BindBuffer(gl::PIXEL_PACK_BUFFER, 0);
        gl::BindBuffer(gl::PIXEL_UNPACK_BUFFER, pbo);
        sub_image(dst, dst_level, &to, size as u32 as usize, std::ptr::null());
        gl::BindBuffer(gl::PIXEL_UNPACK_BUFFER, 0);
        gl::DeleteBuffers(1, &pbo);
    }
    Ok(())
}
