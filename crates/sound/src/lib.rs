//! Sound card (Intel HD Audio) and where its sound goes: this PC's speakers or a WAV file.

mod codec;
pub mod hda;
#[cfg(windows)]
mod speakers;
mod wav;

use std::path::PathBuf;

pub use hda::Hda;

/// Where the guest's sound goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SoundTarget {
    /// The default playback device of this PC.
    Speakers,
    /// A 16-bit stereo WAV file, always valid while it grows.
    Wav(PathBuf),
    /// Nowhere: the guest has a sound card and nobody hears it.
    Silent,
}

/// Takes the sound the guest plays, at the pace it is played. Must not block.
pub trait SoundOut: Send {
    fn play(&mut self, rate: u32, samples: &[[i16; 2]]);
}

struct Silence;

impl SoundOut for Silence {
    fn play(&mut self, _: u32, _: &[[i16; 2]]) {}
}

pub fn open(target: &SoundTarget) -> std::io::Result<Box<dyn SoundOut>> {
    Ok(match target {
        #[cfg(windows)]
        SoundTarget::Speakers => Box::new(speakers::Speakers::start()?),
        #[cfg(not(windows))]
        SoundTarget::Speakers => Box::new(Silence),
        SoundTarget::Wav(path) => Box::new(wav::Wav::create(path)?),
        SoundTarget::Silent => Box::new(Silence),
    })
}
