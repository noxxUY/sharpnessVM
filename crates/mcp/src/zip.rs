//! A zip file with one uncompressed file inside, for what comes out of a VM of the lab.

/// `name` has to be plain ASCII without folders, and `data` smaller than 4 GiB.
pub fn single(name: &str, data: &[u8]) -> Vec<u8> {
    let (crc, size) = (crc32fast::hash(data), data.len() as u32);
    // From the version needed to the length of the extra field: the same in both headers. The date is 2026-01-01.
    let mut common = vec![10, 0, 0, 0, 0, 0, 0, 0, 0x21, 0x5C];
    for v in [crc, size, size] {
        common.extend(v.to_le_bytes());
    }
    common.extend((name.len() as u16).to_le_bytes());
    common.extend([0, 0]);

    let mut out = b"PK\x03\x04".to_vec();
    out.extend(&common);
    out.extend(name.as_bytes());
    out.extend(data);
    let directory = out.len() as u32;
    out.extend(b"PK\x01\x02\x0a\x00");
    out.extend(&common);
    out.extend([0; 14]); // comment, disk, attributes and offset of the file
    out.extend(name.as_bytes());
    let length = out.len() as u32 - directory;
    out.extend(b"PK\x05\x06\0\0\0\0\x01\0\x01\0");
    out.extend(length.to_le_bytes());
    out.extend(directory.to_le_bytes());
    out.extend([0, 0]);
    out
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn windows_can_open_it() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("a.zip"), single("evil.exe.sample", b"MZ some bytes")).unwrap();
        // The tar that comes with Windows reads zip files.
        let tar = std::path::Path::new(&std::env::var_os("SystemRoot").unwrap()).join("System32/tar.exe");
        let out = std::process::Command::new(tar).args(["-xf", "a.zip"]).current_dir(tmp.path()).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(std::fs::read(tmp.path().join("evil.exe.sample")).unwrap(), b"MZ some bytes");
    }
}
