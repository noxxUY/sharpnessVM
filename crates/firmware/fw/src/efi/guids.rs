//! GUIDs not provided by `r-efi`.
use r_efi::efi::Guid;

/// LINUX_EFI_INITRD_MEDIA_GUID: the initrd is served through a LoadFile2 handle with this vendor path.
pub const LINUX_EFI_INITRD_MEDIA: Guid =
    Guid::from_fields(0x5568e427, 0x68fc, 0x4f3d, 0xac, 0x74, &[0xca, 0x55, 0x52, 0x31, 0xcc, 0x68]);

pub fn eq(a: &Guid, b: &Guid) -> bool {
    a.as_bytes() == b.as_bytes()
}
