use crate::ImageRange;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::{cell::RefCell, rc::Rc};

const BLOCK: u64 = 64 * 1024;
const LIMIT: usize = 64;

struct Entry {
    index: u64,
    data: Vec<u8>,
    dirty: Option<(usize, usize)>,
    was_zero: bool,
    tick: u64,
}

pub(crate) struct CachedRange {
    inner: ImageRange,
    pos: u64,
    blocks: Vec<Entry>,
    tick: u64,
    last: Option<u64>,
}

impl CachedRange {
    pub(crate) fn new(inner: ImageRange) -> Self {
        Self {
            inner,
            pos: 0,
            blocks: Vec::new(),
            tick: 0,
            last: None,
        }
    }

    pub(crate) fn shared(self) -> SharedCachedRange {
        SharedCachedRange(Rc::new(RefCell::new(self)))
    }

    fn load(&mut self, index: u64) -> io::Result<usize> {
        if self.last == Some(index) {
            if let Some(i) = self.blocks.iter().position(|b| b.index == index) {
                self.tick += 1;
                self.blocks[i].tick = self.tick;
                return Ok(i);
            }
        }
        if let Some(i) = self.blocks.iter().position(|b| b.index == index) {
            self.tick += 1;
            self.blocks[i].tick = self.tick;
            self.last = Some(index);
            return Ok(i);
        }
        if self.blocks.len() == LIMIT {
            let victim = self
                .blocks
                .iter()
                .enumerate()
                .min_by_key(|(_, b)| b.tick)
                .unwrap()
                .0;
            self.write_entry(victim)?;
            self.blocks.swap_remove(victim);
        }
        let off = index * BLOCK;
        let len = (self.inner.len - off).min(BLOCK) as usize;
        let mut data = vec![0; len];
        let mut read = 0;
        while read < len {
            let n = crate::positioned_read(
                &self.inner.file,
                &mut data[read..],
                self.inner.start + off + read as u64,
            )?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            read += n;
        }
        self.tick += 1;
        self.blocks.push(Entry {
            index,
            was_zero: data.iter().all(|&v| v == 0),
            data,
            dirty: None,
            tick: self.tick,
        });
        self.last = Some(index);
        Ok(self.blocks.len() - 1)
    }

    fn write_entry(&mut self, i: usize) -> io::Result<()> {
        let Some((lo, hi)) = self.blocks[i].dirty else {
            return Ok(());
        };
        if !(self.blocks[i].was_zero && self.blocks[i].data.iter().all(|&v| v == 0)) {
            let mut done = 0;
            let off = self.blocks[i].index * BLOCK + lo as u64;
            while done < hi - lo {
                let n = crate::positioned_write(
                    &self.inner.file,
                    &self.blocks[i].data[lo + done..hi],
                    self.inner.start + off + done as u64,
                )?;
                if n == 0 {
                    return Err(io::ErrorKind::WriteZero.into());
                }
                done += n;
            }
        }
        let b = &mut self.blocks[i];
        b.dirty = None;
        b.was_zero = b.data.iter().all(|&v| v == 0);
        Ok(())
    }

    pub(crate) fn write_back(&mut self) -> io::Result<()> {
        let mut order: Vec<_> = (0..self.blocks.len()).collect();
        order.sort_by_key(|&i| self.blocks[i].index);
        for i in order {
            self.write_entry(i)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::{Seek, SeekFrom};

    fn range(file: File, len: u64) -> ImageRange {
        ImageRange {
            file,
            start: 0,
            len,
            pos: 0,
        }
    }

    #[test]
    fn cached_seek_read_write_matches_vec_through_eviction() {
        let path = std::env::temp_dir().join(format!("sharp-cache-{}.img", std::process::id()));
        let len = 6 * 1024 * 1024 + 123;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .unwrap();
        file.set_len(len).unwrap();
        let mut cache = CachedRange::new(range(file, len));
        let mut expected = vec![0; len as usize];
        let mut seed = 7u64;
        for step in 0..700 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let at = (seed % (len - 2048)) as usize;
            let count = ((seed >> 17) as usize % 2048) + 1;
            cache.seek(SeekFrom::Start(at as u64)).unwrap();
            if step % 3 == 0 {
                let mut got = vec![0; count];
                let n = cache.read(&mut got).unwrap();
                assert_eq!(&got[..n], &expected[at..at + n]);
            } else {
                let bytes: Vec<_> = (0..count)
                    .map(|i| (seed as u8).wrapping_add(i as u8))
                    .collect();
                cache.write_all(&bytes).unwrap();
                expected[at..at + count].copy_from_slice(&bytes);
            }
        }
        cache.write_back().unwrap();
        let mut actual = vec![0; len as usize];
        let mut done = 0;
        while done < actual.len() {
            let n = crate::positioned_read(&cache.inner.file, &mut actual[done..], done as u64)
                .unwrap();
            assert_ne!(n, 0);
            done += n;
        }
        assert_eq!(actual, expected);
        drop(cache);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn write_back_reports_read_only_error() {
        let path = std::env::temp_dir().join(format!("sharp-cache-ro-{}.img", std::process::id()));
        std::fs::write(&path, vec![0; 4096]).unwrap();
        let file = File::open(&path).unwrap();
        let mut cache = CachedRange::new(range(file, 4096));
        cache.write_all(b"dirty").unwrap();
        assert!(cache.write_back().is_err());
        assert!(cache.blocks[0].dirty.is_some());
        std::fs::remove_file(path).unwrap();
    }
}

#[derive(Clone)]
pub(crate) struct SharedCachedRange(Rc<RefCell<CachedRange>>);
impl SharedCachedRange {
    pub(crate) fn write_back(&self) -> io::Result<()> {
        self.0.borrow_mut().write_back()
    }
}
impl Read for SharedCachedRange {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        self.0.borrow_mut().read(b)
    }
}
impl Write for SharedCachedRange {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Seek for SharedCachedRange {
    fn seek(&mut self, p: SeekFrom) -> io::Result<u64> {
        self.0.borrow_mut().seek(p)
    }
}

impl Read for CachedRange {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let n = (self.inner.len.saturating_sub(self.pos)).min(out.len() as u64) as usize;
        let mut done = 0;
        while done < n {
            let idx = (self.pos + done as u64) / BLOCK;
            let within = ((self.pos + done as u64) % BLOCK) as usize;
            let entry = self.load(idx)?;
            let amount = (n - done).min(self.blocks[entry].data.len() - within);
            out[done..done + amount]
                .copy_from_slice(&self.blocks[entry].data[within..within + amount]);
            done += amount;
        }
        self.pos += done as u64;
        Ok(done)
    }
}

impl Write for CachedRange {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        let n = (self.inner.len.saturating_sub(self.pos)).min(input.len() as u64) as usize;
        let mut done = 0;
        while done < n {
            let idx = (self.pos + done as u64) / BLOCK;
            let within = ((self.pos + done as u64) % BLOCK) as usize;
            let entry = self.load(idx)?;
            let amount = (n - done).min(self.blocks[entry].data.len() - within);
            self.blocks[entry].data[within..within + amount]
                .copy_from_slice(&input[done..done + amount]);
            let dirty = self.blocks[entry]
                .dirty
                .get_or_insert((within, within + amount));
            dirty.0 = dirty.0.min(within);
            dirty.1 = dirty.1.max(within + amount);
            done += amount;
        }
        self.pos += done as u64;
        Ok(done)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Seek for CachedRange {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let p = match from {
            SeekFrom::Start(n) => n as i128,
            SeekFrom::End(n) => self.inner.len as i128 + n as i128,
            SeekFrom::Current(n) => self.pos as i128 + n as i128,
        };
        if p < 0 || p > self.inner.len as i128 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.pos = p as u64;
        Ok(self.pos)
    }
}
