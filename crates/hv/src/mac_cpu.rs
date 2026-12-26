//! The processor a macOS guest sees.
//!
//! macOS knows the processors Apple shipped and stops on any other. Instead of patching its kernel for each PC, every
//! VM for macOS gets the same processor, on AMD and on Intel hosts: a 2018 desktop Core with the features that all
//! hosts since AVX2 have in common. It says that it is virtual (the hypervisor leaves stay as they are).

/// EAX, EBX, ECX, EDX.
pub type Leaf = [u32; 4];

/// The leaves that differ from the host's; everything else is answered by the hypervisor.
pub const LEAVES: [u32; 25] = [
    0,
    1,
    2,
    3,
    4,
    5,
    6,
    7,
    9,
    0xA,
    0xB,
    0xD,
    0xF,
    0x10,
    0x12,
    0x14,
    0x15,
    0x16,
    0x8000_0000,
    0x8000_0001,
    0x8000_0002,
    0x8000_0003,
    0x8000_0004,
    0x8000_0006,
    0x8000_0008,
];

const BRAND: &[u8; 48] = b"SharpnessVM Virtual CPU\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";

const fn bits(list: &[u32]) -> u32 {
    let (mut mask, mut i) = (0, 0);
    while i < list.len() {
        mask |= 1 << list[i];
        i += 1;
    }
    mask
}

/// Leaf 1, ECX: SSE3 PCLMUL SSSE3 FMA CX16 PCID SSE4.1 SSE4.2 x2APIC MOVBE POPCNT TSC-deadline AES XSAVE OSXSAVE AVX F16C RDRAND hypervisor.
const ECX_1: u32 = bits(&[0, 1, 9, 12, 13, 17, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31]);
/// Leaf 1, EDX: FPU to PSE36, CLFSH, MMX, FXSR, SSE, SSE2.
const EDX_1: u32 = bits(&[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 11, 12, 13, 14, 15, 16, 17, 19, 23, 24, 25, 26]);
const CRYSTAL_KHZ: u32 = 24_000;
const HTT: u32 = 1 << 28;
/// Leaf 7, EBX: FSGSBASE BMI1 AVX2 SMEP BMI2 ERMS INVPCID RDSEED ADX SMAP CLFLUSHOPT.
const EBX_7: u32 = bits(&[0, 3, 5, 7, 8, 9, 10, 18, 19, 20, 23]);
/// Leaf 0x8000_0001: LAHF LZCNT PREFETCHW; SYSCALL NX 1GiB-pages RDTSCP LM.
const ECX_EXT: u32 = bits(&[0, 5, 8]);
const EDX_EXT: u32 = bits(&[11, 20, 26, 27, 29]);
/// x87, SSE and AVX state.
const XSTATE: u32 = 0b111;
const XSTATE_SIZE: u32 = 576 + 256;

/// One level of cache as leaf 4 describes it, with 64-byte lines.
fn cache(kind: u32, level: u32, ways: u32, sets: u32, shared_by: u32, cores: u32) -> Leaf {
    [
        kind | level << 5 | 1 << 8 | (shared_by - 1) << 14 | (cores - 1) << 26,
        (ways - 1) << 22 | 63,
        sets - 1,
        0,
    ]
}

#[derive(Debug, Clone, Copy)]
pub struct MacCpu {
    pub cpus: u32,
    /// Frequency of the time stamp counter.
    pub tsc_khz: u32,
}

impl MacCpu {
    /// The answer to CPUID `leaf`.`sub` on processor `index`, given the one of the host.
    pub fn cpuid(&self, leaf: u32, sub: u32, host: Leaf, index: u32) -> Leaf {
        let cpus = self.cpus;
        let slots = cpus.next_power_of_two();
        let [_, ebx, ecx, edx] = host;
        match leaf {
            0 => [
                0x16,
                u32::from_le_bytes(*b"Genu"),
                u32::from_le_bytes(*b"ntel"),
                u32::from_le_bytes(*b"ineI"),
            ],
            // Family 6, model 0x9E, stepping 10.
            1 => {
                let threads = if cpus > 1 { HTT } else { 0 };
                [0x0009_06EA, (ebx & 0xFF00_FF00) | slots << 16, ecx & ECX_1, edx & EDX_1 | threads]
            }
            2 => [0x7603_6301, 0x00F0_B5FF, 0, 0x00C3_0000],
            4 => {
                let cores = slots.min(64);
                match sub {
                    0 => cache(1, 1, 8, 64, 1, cores),
                    1 => cache(2, 1, 8, 64, 1, cores),
                    2 => cache(3, 2, 4, 1024, 1, cores),
                    3 => cache(3, 3, 16, 8192, slots, cores),
                    _ => [0; 4],
                }
            }
            // The local APIC timer never stops.
            6 => [1 << 2, 0, 0, 0],
            7 if sub == 0 => [0, ebx & EBX_7, 0, 0],
            0xB => match sub {
                0 => [0, 1, 1 << 8, index],
                1 => [slots.trailing_zeros(), cpus, 2 << 8 | 1, index],
                _ => [0, 0, sub & 0xFF, index],
            },
            0xD => match sub {
                0 => [XSTATE, ebx.min(XSTATE_SIZE), XSTATE_SIZE, 0],
                // XSAVEOPT and XSAVEC.
                1 => [host[0] & 0b11, 0, 0, 0],
                2 => host,
                _ => [0; 4],
            },
            // The TSC runs at EBX / EAX times the crystal, which macOS knows to be 24 MHz.
            0x15 => [CRYSTAL_KHZ, self.tsc_khz, CRYSTAL_KHZ * 1000, 0],
            0x8000_0000 => [0x8000_0008, 0, 0, 0],
            0x8000_0001 => [0, 0, ecx & ECX_EXT, edx & EDX_EXT],
            0x8000_0002..=0x8000_0004 => {
                let at = (leaf - 0x8000_0002) as usize * 16;
                std::array::from_fn(|i| u32::from_le_bytes(std::array::from_fn(|b| BRAND[at + i * 4 + b])))
            }
            // 256 KiB of L2, 4 ways.
            0x8000_0006 => [0, 0, 256 << 16 | 4 << 12 | 64, 0],
            0x8000_0008 => [host[0] & 0xFFFF, 0, 0, 0],
            _ if LEAVES.contains(&leaf) => [0; 4],
            _ => host,
        }
    }

    /// What a model-specific register reads as when Hyper-V does not have it.
    pub fn msr(&self, index: u32) -> u64 {
        match index {
            // MSR_CORE_THREAD_COUNT: macOS stops if it is not the number of processors in the ACPI tables.
            0x35 => u64::from(self.cpus << 16 | self.cpus),
            // IA32_MISC_ENABLE: fast string copies on; branch trace and precise event sampling not available.
            0x1A0 => 1 | 1 << 11 | 1 << 12,
            _ => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Leaf = [u32::MAX; 4];

    fn cpu(cpus: u32) -> MacCpu {
        MacCpu { cpus, tsc_khz: 3_792_000 }
    }

    #[test]
    fn the_same_processor_everywhere() {
        let [_, b, c, d] = cpu(4).cpuid(0, 0, [0xD, 0x6874_7541, 0x444D_4163, 0x6974_6E65], 0);
        let name: Vec<u8> = [b, d, c].iter().flat_map(|r| r.to_le_bytes()).collect();
        assert_eq!(name, b"GenuineIntel");
        assert_eq!(cpu(4).cpuid(1, 0, ALL, 0)[0], cpu(4).cpuid(1, 0, [0x00A6_0F12, 0, 0, 0], 0)[0]);
    }

    #[test]
    fn features_need_the_host() {
        assert_eq!(cpu(1).cpuid(1, 0, [0; 4], 0)[2..], [0, 0]);
        assert_eq!(cpu(1).cpuid(7, 0, [0; 4], 0), [0; 4]);
        // AVX-512 is hidden even where it exists, and so is its state.
        assert_eq!(cpu(1).cpuid(7, 0, ALL, 0)[1] & 1 << 16, 0);
        assert_eq!(cpu(1).cpuid(0xD, 0, ALL, 0), [7, 832, 832, 0]);
        // The APIC ID and the line size come from the host.
        assert_eq!(cpu(4).cpuid(1, 0, [0, 0x0304_0800, 0, 0], 3)[1], 0x0304_0800);
    }

    #[test]
    fn clock() {
        let [den, num, crystal, _] = cpu(1).cpuid(0x15, 0, [0; 4], 0).map(u64::from);
        assert_eq!(crystal * num / den, 3_792_000_000);
    }

    #[test]
    fn topology() {
        let l3 = cpu(6).cpuid(4, 3, ALL, 0);
        assert_eq!((l3[0] >> 14 & 0xFFF, l3[0] >> 26), (7, 7));
        assert_eq!((l3[1] >> 22) + 1, 16);
        assert_eq!(cpu(6).cpuid(4, 4, ALL, 0)[0] & 0x1F, 0);
        assert_eq!(cpu(6).cpuid(0xB, 1, ALL, 5), [3, 6, 0x201, 5]);
    }
}
