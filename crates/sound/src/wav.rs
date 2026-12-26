use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;

use crate::SoundOut;

/// The header gives one rate; sound at another one is recorded as is, so it plays back at the wrong speed.
pub struct Wav {
    file: File,
    rate: u32,
    bytes: u32,
}

impl Wav {
    pub fn create(path: &Path) -> std::io::Result<Self> {
        let mut wav = Self { file: File::create(path)?, rate: 48000, bytes: 0 };
        wav.write_header()?;
        Ok(wav)
    }

    fn write_header(&mut self) -> std::io::Result<()> {
        let mut h = Vec::with_capacity(44);
        h.extend(b"RIFF");
        h.extend((36 + self.bytes).to_le_bytes());
        h.extend(b"WAVEfmt ");
        h.extend(16u32.to_le_bytes());
        h.extend(1u16.to_le_bytes());
        h.extend(2u16.to_le_bytes());
        h.extend(self.rate.to_le_bytes());
        h.extend((self.rate * 4).to_le_bytes());
        h.extend(4u16.to_le_bytes());
        h.extend(16u16.to_le_bytes());
        h.extend(b"data");
        h.extend(self.bytes.to_le_bytes());
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(&h)?;
        self.file.seek(SeekFrom::End(0))?;
        Ok(())
    }
}

impl SoundOut for Wav {
    fn play(&mut self, rate: u32, samples: &[[i16; 2]]) {
        let data: Vec<u8> = samples.iter().flatten().flat_map(|s| s.to_le_bytes()).collect();
        let Some(bytes) = self.bytes.checked_add(data.len() as u32).filter(|&b| b < u32::MAX - 36) else { return };
        if self.bytes == 0 {
            self.rate = rate;
        }
        self.bytes = bytes;
        if let Err(e) = self.file.write_all(&data).and_then(|()| self.write_header()) {
            log::warn!("sound: cannot write the WAV file: {e}");
        }
    }
}
