//! What the driver is told about the GPU. The answers choose which code the guest runs, not only its limits.

/// Threads in a SIMD group. The guest divides by it.
pub const SIMD_WIDTH: u32 = 32;
pub const MAX_THREADS: u32 = 1024;
const THREADGROUP_MEMORY: u32 = 32768;

/// Key and value. Keys of features this device does not have are left out.
const DEVICE: [(u32, u32); 27] = [
    (1, 4),                  // samples of a pixel
    (2, 0),                  // Depth24Stencil8
    (3, 1024),               // threads of a threadgroup: x, y, z
    (4, 1024),
    (5, 64),
    (6, THREADGROUP_MEMORY),
    (7, 0),                  // shaders that read the picture they draw to
    (8, 0),                  // RGB10A2 with gamma
    (9, 0),                  // 16-bit floats in the hardware
    (10, 8),                 // level of the command streams
    (11, 0x1F),              // every kind of primitive
    (12, 0),                 // textures of two planes
    (13, 256),               // alignment of linear textures
    (18, 0x2_0007),          // newest version of the shaders
    (20, 1),                 // vertex amplification: no
    (28, 0),                 // none of the features of Apple's own GPUs
    (29, MAX_THREADS),
    (30, 31),                // threadgroup memory: slots, bytes, alignment
    (31, 65536),
    (32, 16),
    (33, 0),
    (34, 8),                 // cores
    (35, 2048),              // layers of an array
    (37, 1005),              // family
    (40, 256),
    (41, 1),
    (44, 0),                 // families of Apple's GPUs: none
];

/// Pairs for GetDeviceInfo, closed by a pair of zeros.
pub fn device(max_key: u32, max_pairs: u32) -> Vec<u8> {
    pairs(&DEVICE, max_key, max_pairs)
}

/// Pairs for GetComputeInfo: threads of a threadgroup, SIMD width, threadgroup memory of the pipeline.
pub fn compute(max_key: u32, max_pairs: u32, memory: u32) -> Vec<u8> {
    pairs(&[(1, MAX_THREADS), (3, SIMD_WIDTH), (4, memory)], max_key, max_pairs)
}

fn pairs(all: &[(u32, u32)], max_key: u32, max_pairs: u32) -> Vec<u8> {
    let some = all.iter().filter(|p| p.0 < max_key).take(max_pairs as usize);
    some.chain([&(0, 0)]).flat_map(|(k, v)| [k.to_le_bytes(), v.to_le_bytes()].concat()).collect()
}
