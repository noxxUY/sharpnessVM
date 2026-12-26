//! Sound card (Intel HD Audio) and where its sound goes: this PC's speakers or a WAV file.

mod codec;
pub mod hda;
#[cfg(windows)]
mod speakers;
mod wav;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

pub use hda::Hda;

/// Where the guest's sound goes.
#[derive(Debug, Clone)]
pub enum SoundTarget {
    /// The default playback device of this PC.
    Speakers,
    /// The same, but only while this counts somebody who listens.
    SpeakersFor(Arc<AtomicU32>),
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

/// Drops what is played while nobody listens.
struct Heard {
    out: Box<dyn SoundOut>,
    listeners: Arc<AtomicU32>,
}

impl SoundOut for Heard {
    fn play(&mut self, rate: u32, samples: &[[i16; 2]]) {
        if self.listeners.load(Ordering::Relaxed) > 0 {
            self.out.play(rate, samples);
        }
    }
}

pub fn open(target: &SoundTarget) -> std::io::Result<Box<dyn SoundOut>> {
    Ok(match target {
        #[cfg(windows)]
        SoundTarget::Speakers => Box::new(speakers::Speakers::start()?),
        #[cfg(not(windows))]
        SoundTarget::Speakers => Box::new(Silence),
        SoundTarget::SpeakersFor(listeners) => Box::new(Heard { out: open(&SoundTarget::Speakers)?, listeners: listeners.clone() }),
        SoundTarget::Wav(path) => Box::new(wav::Wav::create(path)?),
        SoundTarget::Silent => Box::new(Silence),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct Count(Arc<Mutex<usize>>);

    impl SoundOut for Count {
        fn play(&mut self, _: u32, samples: &[[i16; 2]]) {
            *self.0.lock().unwrap() += samples.len();
        }
    }

    #[test]
    fn nothing_is_heard_without_listeners() {
        let (played, listeners) = (Arc::new(Mutex::new(0)), Arc::new(AtomicU32::new(0)));
        let mut out = Heard { out: Box::new(Count(played.clone())), listeners: listeners.clone() };
        for (now, expected) in [(0, 0), (1, 10), (2, 20), (0, 20)] {
            listeners.store(now, Ordering::Relaxed);
            out.play(48000, &[[1; 2]; 10]);
            assert_eq!(*played.lock().unwrap(), expected);
        }
    }
}
