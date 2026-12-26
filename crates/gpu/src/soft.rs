//! 2D resources in host memory, for when the host has no usable OpenGL.

use std::collections::HashMap;

use virgl::IoVec;

use crate::proto::{self, bgr_offsets};

/// Largest side of a 2D resource, and the budget for all of them together.
const MAX_SIDE: u32 = 16384;
const MAX_TOTAL: usize = 512 << 20;
const MAX_RESOURCES: usize = 4096;
/// Guest memory ranges of all resources together.
const MAX_RANGES: usize = 1 << 20;

struct Resource {
    bgr: [usize; 3],
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    backing: Vec<IoVec>,
}

#[derive(Default)]
pub struct Soft {
    resources: HashMap<u32, Resource>,
    total: usize,
}

impl Soft {
    pub fn create(&mut self, id: u32, format: u32, width: u32, height: u32) -> Result<(), u32> {
        let bgr = bgr_offsets(format).ok_or(proto::RESP_ERR_INVALID_PARAMETER)?;
        if id == 0 || self.resources.contains_key(&id) {
            return Err(proto::RESP_ERR_INVALID_RESOURCE_ID);
        }
        if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
            return Err(proto::RESP_ERR_INVALID_PARAMETER);
        }
        let len = width as usize * height as usize * 4;
        if self.total + len > MAX_TOTAL || self.resources.len() >= MAX_RESOURCES {
            return Err(proto::RESP_ERR_OUT_OF_MEMORY);
        }
        self.total += len;
        self.resources.insert(id, Resource { bgr, width, height, pixels: vec![0; len], backing: Vec::new() });
        Ok(())
    }

    pub fn unref(&mut self, id: u32) {
        if let Some(r) = self.resources.remove(&id) {
            self.total -= r.pixels.len();
        }
    }

    pub fn attach(&mut self, id: u32, iov: Vec<IoVec>) -> Result<(), u32> {
        if self.resources.values().map(|r| r.backing.len()).sum::<usize>() + iov.len() > MAX_RANGES {
            return Err(proto::RESP_ERR_OUT_OF_MEMORY);
        }
        self.resources.get_mut(&id).ok_or(proto::RESP_ERR_INVALID_RESOURCE_ID)?.backing = iov;
        Ok(())
    }

    pub fn detach(&mut self, id: u32) {
        if let Some(r) = self.resources.get_mut(&id) {
            r.backing.clear();
        }
    }

    /// Copies a rectangle from guest memory. `offset` is the byte offset of its first pixel.
    pub fn transfer(&mut self, id: u32, [x, y, w, h]: [u32; 4], offset: u64) -> Result<(), u32> {
        let r = self.resources.get_mut(&id).ok_or(proto::RESP_ERR_INVALID_RESOURCE_ID)?;
        let inside = |a: u32, len: u32, max: u32| a.checked_add(len).is_some_and(|e| e <= max);
        if !inside(x, w, r.width) || !inside(y, h, r.height) {
            return Err(proto::RESP_ERR_INVALID_PARAMETER);
        }
        let stride = r.width as usize * 4;
        let row = w as usize * 4;
        for i in 0..h as usize {
            let src = offset.checked_add((i * stride) as u64).ok_or(proto::RESP_ERR_INVALID_PARAMETER)?;
            let at = (y as usize + i) * stride + x as usize * 4;
            copy_from_iov(&r.backing, src, &mut r.pixels[at..at + row]);
        }
        Ok(())
    }

    /// The top-left `width`x`height` pixels as packed BGRA; `out` holds exactly that.
    pub fn read(&self, id: u32, width: u32, height: u32, out: &mut [u8]) {
        let Some(r) = self.resources.get(&id) else { return };
        let (w, row) = (width.min(r.width) as usize * 4, width as usize * 4);
        for y in 0..height.min(r.height) as usize {
            let src = &r.pixels[y * r.width as usize * 4..][..w];
            let dst = &mut out[y * row..][..w];
            if r.bgr == [0, 1, 2] {
                dst.copy_from_slice(src);
            } else {
                let alpha = 6 - r.bgr.iter().sum::<usize>();
                for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                    d.copy_from_slice(&[s[r.bgr[0]], s[r.bgr[1]], s[r.bgr[2]], s[alpha]]);
                }
            }
        }
    }
}

/// Copies from scattered guest memory; bytes past its end are left alone.
fn copy_from_iov(iov: &[IoVec], mut offset: u64, mut dst: &mut [u8]) {
    for v in iov {
        if dst.is_empty() {
            return;
        }
        if offset >= v.len as u64 {
            offset -= v.len as u64;
            continue;
        }
        let n = (v.len - offset as usize).min(dst.len());
        unsafe { std::ptr::copy_nonoverlapping(v.ptr.add(offset as usize), dst.as_mut_ptr(), n) };
        dst = &mut dst[n..];
        offset = 0;
    }
}
