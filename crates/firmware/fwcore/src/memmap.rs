//! Physical memory map and page allocator (EFI memory types).
use alloc::vec::Vec;

pub const PAGE: u64 = 4096;

pub const T_RESERVED: u32 = 0;
pub const T_LOADER_CODE: u32 = 1;
pub const T_LOADER_DATA: u32 = 2;
pub const T_BS_CODE: u32 = 3;
pub const T_BS_DATA: u32 = 4;
pub const T_RT_CODE: u32 = 5;
pub const T_RT_DATA: u32 = 6;
pub const T_CONVENTIONAL: u32 = 7;
pub const T_UNUSABLE: u32 = 8;
pub const T_ACPI_RECLAIM: u32 = 9;
pub const T_ACPI_NVS: u32 = 10;
pub const T_MMIO: u32 = 11;

pub const ATTR_WB: u64 = 8;
pub const ATTR_RUNTIME: u64 = 1 << 63;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Desc {
    pub ty: u32,
    pub start: u64,
    pub pages: u64,
    pub attr: u64,
}

impl Desc {
    pub fn end(&self) -> u64 {
        self.start + self.pages * PAGE
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AllocKind {
    AnyPages,
    MaxAddress(u64),
    Address(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AllocError {
    OutOfResources,
    NotFound,
    InvalidParameter,
}

#[derive(Default, Clone)]
pub struct MemMap {
    descs: Vec<Desc>,
    /// Incremented on every change (EFI map key).
    pub key: u64,
}

impl MemMap {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn descs(&self) -> &[Desc] {
        &self.descs
    }

    /// Sets `[start, start + pages*PAGE)` to type `ty`, overriding whatever was there.
    pub fn set(&mut self, start: u64, pages: u64, ty: u32, attr: u64) {
        if pages == 0 {
            return;
        }
        let end = start + pages * PAGE;
        let mut out = Vec::with_capacity(self.descs.len() + 2);
        for d in &self.descs {
            if d.end() <= start || d.start >= end {
                out.push(*d);
                continue;
            }
            if d.start < start {
                out.push(Desc { pages: (start - d.start) / PAGE, ..*d });
            }
            if d.end() > end {
                out.push(Desc { start: end, pages: (d.end() - end) / PAGE, ..*d });
            }
        }
        out.push(Desc { ty, start, pages, attr });
        out.sort_by_key(|d| d.start);
        // Merge neighbours of identical type/attributes.
        let mut merged: Vec<Desc> = Vec::with_capacity(out.len());
        for d in out {
            match merged.last_mut() {
                Some(l) if l.end() == d.start && l.ty == d.ty && l.attr == d.attr => l.pages += d.pages,
                _ => merged.push(d),
            }
        }
        self.descs = merged;
        self.key += 1;
    }

    /// Adds a RAM range as conventional memory (does not touch other ranges' types
    /// if they are already present: only gaps are filled).
    pub fn add_ram(&mut self, start: u64, len: u64) {
        let start_p = start.div_ceil(PAGE) * PAGE;
        let end_p = (start + len) / PAGE * PAGE;
        if end_p > start_p {
            self.set(start_p, (end_p - start_p) / PAGE, T_CONVENTIONAL, ATTR_WB);
        }
    }

    fn fits(d: &Desc, lo: u64, hi_excl: u64, pages: u64) -> Option<u64> {
        // Highest page-aligned start inside d, below hi_excl, at or above lo.
        let top = d.end().min(hi_excl);
        let bytes = pages.checked_mul(PAGE)?;
        let start = top.checked_sub(bytes)?;
        (start >= d.start.max(lo) && d.ty == T_CONVENTIONAL).then_some(start)
    }

    pub fn allocate(&mut self, kind: AllocKind, ty: u32, pages: u64) -> Result<u64, AllocError> {
        if pages == 0 {
            return Err(AllocError::InvalidParameter);
        }
        let found = match kind {
            AllocKind::Address(a) => {
                if a % PAGE != 0 {
                    return Err(AllocError::InvalidParameter);
                }
                let end = a + pages * PAGE;
                let ok = self.descs.iter().any(|d| d.ty == T_CONVENTIONAL && d.start <= a && d.end() >= end);
                ok.then_some(a)
            }
            AllocKind::MaxAddress(max) => {
                let hi = max.saturating_add(1);
                self.descs.iter().rev().find_map(|d| Self::fits(d, 0, hi, pages))
            }
            AllocKind::AnyPages => {
                // Prefer memory below 4 GiB (kernels and 32-bit consumers like it), top-down.
                let below = self.descs.iter().rev().find_map(|d| Self::fits(d, 0, 1 << 32, pages));
                below.or_else(|| self.descs.iter().rev().find_map(|d| Self::fits(d, 0, u64::MAX, pages)))
            }
        };
        let start = found.ok_or(match kind {
            AllocKind::Address(_) => AllocError::NotFound,
            _ => AllocError::OutOfResources,
        })?;
        self.set(start, pages, ty, ATTR_WB);
        Ok(start)
    }

    pub fn free(&mut self, start: u64, pages: u64) -> Result<(), AllocError> {
        if start % PAGE != 0 || pages == 0 {
            return Err(AllocError::InvalidParameter);
        }
        let end = start + pages * PAGE;
        let ok = self.descs.iter().any(|d| d.ty != T_CONVENTIONAL && d.start <= start && d.end() >= end);
        if !ok {
            return Err(AllocError::NotFound);
        }
        self.set(start, pages, T_CONVENTIONAL, ATTR_WB);
        Ok(())
    }

    pub fn total_ram_bytes(&self) -> u64 {
        self.descs.iter().filter(|d| d.attr & ATTR_WB != 0).map(|d| d.pages * PAGE).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map() -> MemMap {
        let mut m = MemMap::new();
        m.add_ram(0, 256 << 20);
        m.set(0, 16, T_RESERVED, 0);
        m
    }

    #[test]
    fn set_splits_and_merges() {
        let mut m = map();
        m.set(0x10_0000, 16, T_BS_DATA, ATTR_WB);
        assert_eq!(m.descs().len(), 4);
        m.set(0x10_0000, 16, T_CONVENTIONAL, ATTR_WB);
        assert_eq!(m.descs().len(), 2);
    }

    #[test]
    fn allocate_top_down_and_free() {
        let mut m = map();
        let a = m.allocate(AllocKind::AnyPages, T_LOADER_DATA, 4).unwrap();
        assert_eq!(a, (256 << 20) - 4 * PAGE);
        m.free(a, 4).unwrap();
        assert_eq!(m.descs().len(), 2);
        assert_eq!(m.free(a, 4), Err(AllocError::NotFound));
    }

    #[test]
    fn allocate_address_and_max() {
        let mut m = map();
        assert_eq!(m.allocate(AllocKind::Address(0x20_0000), T_LOADER_CODE, 2).unwrap(), 0x20_0000);
        assert_eq!(m.allocate(AllocKind::Address(0x20_0000), T_LOADER_CODE, 2), Err(AllocError::NotFound));
        let p = m.allocate(AllocKind::MaxAddress(0x80_0000 - 1), T_LOADER_DATA, 1).unwrap();
        assert_eq!(p, 0x80_0000 - PAGE);
        assert_eq!(m.allocate(AllocKind::Address(0), T_LOADER_DATA, 1), Err(AllocError::NotFound));
    }

    #[test]
    fn exhausted() {
        let mut m = MemMap::new();
        m.add_ram(0x1000, 0x3000);
        assert!(m.allocate(AllocKind::AnyPages, T_LOADER_DATA, 4).is_err());
        assert!(m.allocate(AllocKind::AnyPages, T_LOADER_DATA, 3).is_ok());
    }
}
