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
        let mut from = Cursor::default();
        for i in 0..h as usize {
            let src = offset.checked_add((i * stride) as u64).ok_or(proto::RESP_ERR_INVALID_PARAMETER)?;
            let at = (y as usize + i) * stride + x as usize * 4;
            from.copy(&r.backing, src, &mut r.pixels[at..at + row]);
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

/// Position in scattered guest memory. It only moves forward: the guest chooses the number of ranges, and looking for
/// each row from the first one would take hours.
#[derive(Default)]
struct Cursor {
    range: usize,
    /// Offset of that range within the whole.
    start: u64,
}

impl Cursor {
    /// Copies from `offset`, which must not be lower than in the last call; bytes past the end are left alone.
    fn copy(&mut self, iov: &[IoVec], mut offset: u64, mut dst: &mut [u8]) {
        while let Some(v) = iov.get(self.range)
            && !dst.is_empty()
        {
            let at = (offset - self.start) as usize;
            if at >= v.len {
                self.start += v.len as u64;
                self.range += 1;
                continue;
            }
            let n = (v.len - at).min(dst.len());
            // SAFETY: inside the range, which the worker checked to be guest memory.
            unsafe { std::ptr::copy_nonoverlapping(v.ptr.add(at), dst.as_mut_ptr(), n) };
            dst = &mut dst[n..];
            offset += n as u64;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_small_ranges_are_walked_once() {
        let mut memory: Vec<u8> = (0..1usize << 20).map(|i| (i / 3) as u8).collect();
        let p = memory.as_mut_ptr();
        // SAFETY: inside `memory`.
        let iov: Vec<_> = (0..1 << 20).map(|i| IoVec { ptr: unsafe { p.add(i) }, len: 1 }).collect();
        let mut s = Soft::default();
        s.create(1, 1, 16, 16384).unwrap();
        s.attach(1, iov).unwrap();
        let start = std::time::Instant::now();
        s.transfer(1, [4, 1, 12, 16383], 5).unwrap();
        assert!(start.elapsed().as_secs() < 2);
        let pixels = &s.resources[&1].pixels;
        for row in [0, 1, 777, 16382] {
            assert_eq!(pixels[(row + 1) * 64 + 16..][..48], memory[5 + row * 64..][..48], "row {row}");
        }
        assert!(pixels[..80].iter().all(|&b| b == 0));
    }
}
