//! Platform description (`opt/sharpnessvm/platform` fw_cfg file, spec version 1).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Platform {
    pub cpu_count: u32,
    pub ecam_base: u64,
    pub mmio32_base: u64,
    pub mmio32_size: u64,
    pub mmio64_base: u64,
    pub mmio64_size: u64,
    pub ioapic_base: u64,
    pub lapic_base: u64,
    pub pm_base: u16,
}

impl Platform {
    /// q35-like defaults used when the fw_cfg file is absent (QEMU).
    pub const fn q35_defaults() -> Self {
        Self {
            cpu_count: 1,
            ecam_base: 0xB000_0000,
            mmio32_base: 0xC000_0000,
            mmio32_size: 0xFEC0_0000 - 0xC000_0000,
            mmio64_base: 0x80_0000_0000,
            mmio64_size: 0x80_0000_0000,
            ioapic_base: 0xFEC0_0000,
            lapic_base: 0xFEE0_0000,
            pm_base: 0x600,
        }
    }

    pub fn parse(d: &[u8]) -> Option<Self> {
        let u32_at = |o: usize| d.get(o..o + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
        let u64_at = |o: usize| d.get(o..o + 8).map(|b| u64::from_le_bytes(b.try_into().unwrap()));
        if u32_at(0)? != 1 {
            return None;
        }
        Some(Self {
            cpu_count: u32_at(4)?,
            ecam_base: u64_at(8)?,
            mmio32_base: u64_at(16)?,
            mmio32_size: u64_at(24)?,
            mmio64_base: u64_at(32)?,
            mmio64_size: u64_at(40)?,
            ioapic_base: u64_at(48)?,
            lapic_base: u64_at(56)?,
            pm_base: d.get(64..66).map(|b| u16::from_le_bytes(b.try_into().unwrap()))?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_roundtrip() {
        let p = Platform::q35_defaults();
        let mut d = alloc::vec::Vec::new();
        d.extend(1u32.to_le_bytes());
        d.extend(p.cpu_count.to_le_bytes());
        for v in [p.ecam_base, p.mmio32_base, p.mmio32_size, p.mmio64_base, p.mmio64_size, p.ioapic_base, p.lapic_base] {
            d.extend(v.to_le_bytes());
        }
        d.extend(p.pm_base.to_le_bytes());
        assert_eq!(Platform::parse(&d), Some(p));
        assert_eq!(Platform::parse(&d[..60]), None);
    }
}
