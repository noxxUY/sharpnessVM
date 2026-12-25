//! GUIDs not provided by `r-efi`.
use r_efi::efi::Guid;

/// LINUX_EFI_INITRD_MEDIA_GUID: the initrd is served through a LoadFile2 handle with this vendor path.
pub const LINUX_EFI_INITRD_MEDIA: Guid =
    Guid::from_fields(0x5568e427, 0x68fc, 0x4f3d, 0xac, 0x74, &[0xca, 0x55, 0x52, 0x31, 0xcc, 0x68]);

/// EFI_GLOBAL_VARIABLE.
pub const GLOBAL_VARIABLE: Guid = Guid::from_fields(0x8be4df61, 0x93ca, 0x11d2, 0xaa, 0x0d, &[0x00, 0xe0, 0x98, 0x03, 0x2b, 0x8c]);
pub const SMBIOS3_TABLE: Guid = Guid::from_fields(0xf2fd1544, 0x9794, 0x4a2c, 0x99, 0x2e, &[0xe5, 0xbb, 0xcf, 0x20, 0xe3, 0x94]);

pub fn eq(a: &Guid, b: &Guid) -> bool {
    a.as_bytes() == b.as_bytes()
}
