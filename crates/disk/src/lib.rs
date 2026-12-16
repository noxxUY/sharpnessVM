use std::{fs::{File, OpenOptions}, io, path::Path};

/// A raw image backed by a file. Positioned I/O makes concurrent worker access safe.
pub struct RawImage {
    file: File,
    len: u64,
    read_only: bool,
}

impl RawImage {
    pub fn open(path: impl AsRef<Path>, read_only: bool) -> io::Result<Self> {
        let file = OpenOptions::new().read(true).write(!read_only).open(path)?;
        let len = file.metadata()?.len();
        Ok(Self { file, len, read_only })
    }

    pub fn create_sparse(path: impl AsRef<Path>, len: u64) -> io::Result<Self> {
        let file = OpenOptions::new().read(true).write(true).create_new(true).open(path)?;
        file.set_len(len)?;
        #[cfg(windows)]
        set_sparse(&file)?;
        let len = file.metadata()?.len();
        Ok(Self { file, len, read_only: false })
    }

    pub fn len(&self) -> u64 { self.len }
    pub fn is_empty(&self) -> bool { self.len == 0 }

    pub fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        positioned_read(&self.file, buf, offset)
    }

    pub fn write_at(&self, buf: &[u8], offset: u64) -> io::Result<usize> {
        if self.read_only { return Err(io::Error::new(io::ErrorKind::PermissionDenied, "image is read-only")); }
        positioned_write(&self.file, buf, offset)
    }

    pub fn flush(&self) -> io::Result<()> { self.file.sync_all() }
}

#[cfg(windows)]
fn positioned_read(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    use std::os::windows::fs::FileExt;
    file.seek_read(buf, offset)
}
#[cfg(windows)]
fn positioned_write(file: &File, buf: &[u8], offset: u64) -> io::Result<usize> {
    use std::os::windows::fs::FileExt;
    file.seek_write(buf, offset)
}
#[cfg(unix)]
fn positioned_read(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    use std::os::unix::fs::FileExt;
    file.read_at(buf, offset)
}
#[cfg(unix)]
fn positioned_write(file: &File, buf: &[u8], offset: u64) -> io::Result<usize> {
    use std::os::unix::fs::FileExt;
    file.write_at(buf, offset)
}
#[cfg(not(any(windows, unix)))]
fn positioned_read(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = file.try_clone()?;
    f.seek(SeekFrom::Start(offset))?;
    f.read(buf)
}
#[cfg(not(any(windows, unix)))]
fn positioned_write(file: &File, buf: &[u8], offset: u64) -> io::Result<usize> {
    use std::io::{Seek, SeekFrom, Write};
    let mut f = file.try_clone()?;
    f.seek(SeekFrom::Start(offset))?;
    f.write(buf)
}

#[cfg(windows)]
fn set_sparse(file: &File) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::System::{IO::DeviceIoControl, Ioctl::FSCTL_SET_SPARSE};
    let handle = windows::Win32::Foundation::HANDLE(file.as_raw_handle() as _);
    unsafe {
        DeviceIoControl(handle, FSCTL_SET_SPARSE, None, 0, None, 0, None, None)
            .map_err(|e| io::Error::from_raw_os_error(e.code().0 as i32))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn positioned_io_and_read_only() {
        let path = std::env::temp_dir().join(format!("sharpnessvm-raw-{}.img", std::process::id()));
        let image = RawImage::create_sparse(&path, 4096).unwrap();
        assert_eq!(image.len(), 4096);
        image.write_at(b"test", 1024).unwrap();
        let mut data = [0; 4];
        image.read_at(&mut data, 1024).unwrap();
        assert_eq!(&data, b"test");
        drop(image);
        let image = RawImage::open(&path, true).unwrap();
        assert!(image.write_at(b"x", 0).is_err());
        drop(image);
        std::fs::remove_file(path).unwrap();
    }
}
