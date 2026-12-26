//! virtio-gpu wire format (virtio 1.2 §5.7), little-endian.

pub const F_VIRGL: u64 = 1 << 0;
pub const F_EDID: u64 = 1 << 1;

pub const CMD_GET_DISPLAY_INFO: u32 = 0x0100;
pub const CMD_RESOURCE_CREATE_2D: u32 = 0x0101;
pub const CMD_RESOURCE_UNREF: u32 = 0x0102;
pub const CMD_SET_SCANOUT: u32 = 0x0103;
pub const CMD_RESOURCE_FLUSH: u32 = 0x0104;
pub const CMD_TRANSFER_TO_HOST_2D: u32 = 0x0105;
pub const CMD_RESOURCE_ATTACH_BACKING: u32 = 0x0106;
pub const CMD_RESOURCE_DETACH_BACKING: u32 = 0x0107;
pub const CMD_GET_CAPSET_INFO: u32 = 0x0108;
pub const CMD_GET_CAPSET: u32 = 0x0109;
pub const CMD_GET_EDID: u32 = 0x010A;
pub const CMD_CTX_CREATE: u32 = 0x0200;
pub const CMD_CTX_DESTROY: u32 = 0x0201;
pub const CMD_CTX_ATTACH_RESOURCE: u32 = 0x0202;
pub const CMD_CTX_DETACH_RESOURCE: u32 = 0x0203;
pub const CMD_RESOURCE_CREATE_3D: u32 = 0x0204;
pub const CMD_TRANSFER_TO_HOST_3D: u32 = 0x0205;
pub const CMD_TRANSFER_FROM_HOST_3D: u32 = 0x0206;
pub const CMD_SUBMIT_3D: u32 = 0x0207;
pub const CMD_UPDATE_CURSOR: u32 = 0x0300;
pub const CMD_MOVE_CURSOR: u32 = 0x0301;

pub const RESP_OK_NODATA: u32 = 0x1100;
pub const RESP_OK_DISPLAY_INFO: u32 = 0x1101;
pub const RESP_OK_CAPSET_INFO: u32 = 0x1102;
pub const RESP_OK_CAPSET: u32 = 0x1103;
pub const RESP_OK_EDID: u32 = 0x1104;
pub const RESP_ERR_UNSPEC: u32 = 0x1200;
pub const RESP_ERR_OUT_OF_MEMORY: u32 = 0x1201;
pub const RESP_ERR_INVALID_SCANOUT_ID: u32 = 0x1202;
pub const RESP_ERR_INVALID_RESOURCE_ID: u32 = 0x1203;
pub const RESP_ERR_INVALID_PARAMETER: u32 = 0x1205;

pub const FLAG_FENCE: u32 = 1;
pub const HDR_LEN: usize = 24;
pub const MAX_SCANOUTS: usize = 16;

/// `VIRTIO_GPU_FORMAT_*` (same numbers as virgl's) with 32 bits per pixel: byte positions of (B, G, R).
pub fn bgr_offsets(format: u32) -> Option<[usize; 3]> {
    match format {
        1 | 2 => Some([0, 1, 2]),     // B8G8R8A8, B8G8R8X8
        3 | 4 => Some([3, 2, 1]),     // A8R8G8B8, X8R8G8B8
        67 | 134 => Some([2, 1, 0]),  // R8G8B8A8, R8G8B8X8
        68 | 121 => Some([1, 2, 3]),  // X8B8G8R8, A8B8G8R8
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Header {
    pub ty: u32,
    pub flags: u32,
    pub fence_id: u64,
    pub ctx_id: u32,
    pub ring_idx: u8,
}

impl Header {
    /// `None` unless all of it is there: the body starts at `HDR_LEN`.
    pub fn parse(b: &[u8]) -> Option<Self> {
        let r = Reader(b.get(..HDR_LEN)?);
        Some(Self { ty: r.u32(0)?, flags: r.u32(4)?, fence_id: r.u64(8)?, ctx_id: r.u32(16)?, ring_idx: b[20] })
    }

    /// Response header: a fenced request gets its fence fields echoed.
    pub fn response(&self, ty: u32) -> Vec<u8> {
        let mut v = Vec::with_capacity(HDR_LEN);
        v.extend(ty.to_le_bytes());
        if self.flags & FLAG_FENCE != 0 {
            v.extend(FLAG_FENCE.to_le_bytes());
            v.extend(self.fence_id.to_le_bytes());
            v.extend(self.ctx_id.to_le_bytes());
            v.extend([self.ring_idx, 0, 0, 0]);
        } else {
            v.resize(HDR_LEN, 0);
        }
        v
    }
}

/// Bounds-checked little-endian reads.
#[derive(Clone, Copy)]
pub struct Reader<'a>(pub &'a [u8]);

impl Reader<'_> {
    pub fn u32(&self, off: usize) -> Option<u32> {
        Some(u32::from_le_bytes(self.0.get(off..off.checked_add(4)?)?.try_into().ok()?))
    }
    pub fn u64(&self, off: usize) -> Option<u64> {
        Some(u64::from_le_bytes(self.0.get(off..off.checked_add(8)?)?.try_into().ok()?))
    }
    pub fn array<const N: usize>(&self, off: usize) -> Option<[u32; N]> {
        let mut a = [0; N];
        for (i, v) in a.iter_mut().enumerate() {
            *v = self.u32(off + i * 4)?;
        }
        Some(a)
    }
}
