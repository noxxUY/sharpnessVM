//! This PC's default playback device: WASAPI in shared mode on Windows, ALSA on Linux.
//!
//! The device is open only while there is sound, and is opened again when it disappears or the default changes hands.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::SoundOut;

#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(not(windows), path = "linux.rs")]
mod device;

use device::Device;

/// Sound kept back before starting, to ride out the guest's and the host's hiccups.
const LEAD_MS: u32 = 40;
/// More than this waiting means the guest's clock runs ahead of the device's: skip to `LEAD_MS`.
const MAX_MS: u32 = 160;
/// The device closes after this long without sound.
const LINGER: Duration = Duration::from_secs(2);

#[derive(Default)]
struct Queue {
    rate: u32,
    samples: VecDeque<[i16; 2]>,
    closed: bool,
}

type Shared = Arc<(Mutex<Queue>, Condvar)>;

pub struct Speakers(Shared);

impl Speakers {
    pub fn start() -> std::io::Result<Self> {
        let shared = Shared::default();
        let s = shared.clone();
        std::thread::Builder::new().name("speakers".into()).spawn(move || run(&s))?;
        Ok(Self(shared))
    }
}

impl SoundOut for Speakers {
    fn play(&mut self, rate: u32, samples: &[[i16; 2]]) {
        let mut q = self.0.0.lock().unwrap();
        if q.rate != rate {
            q.rate = rate;
            q.samples.clear();
        }
        q.samples.extend(samples);
        let ms = |n: u32| (rate * n / 1000) as usize;
        if q.samples.len() > ms(MAX_MS) {
            let extra = q.samples.len() - ms(LEAD_MS);
            q.samples.drain(..extra);
        }
        self.0.1.notify_one();
    }
}

impl Drop for Speakers {
    fn drop(&mut self) {
        self.0.0.lock().unwrap().closed = true;
        self.0.1.notify_one();
    }
}

fn run(shared: &Shared) {
    if let Err(e) = device::init_thread() {
        log::warn!("sound: {e}");
        return;
    }
    let mut warned = false;
    loop {
        let rate = {
            let q = shared.0.lock().unwrap();
            let q = shared.1.wait_while(q, |q| !q.closed && q.samples.len() < (q.rate * LEAD_MS / 1000).max(1) as usize).unwrap();
            if q.closed {
                return;
            }
            q.rate
        };
        if let Err(e) = Device::open(rate).and_then(|d| d.play(shared, rate)) {
            if !warned {
                log::warn!("sound: this PC cannot play it: {e}");
                warned = true;
            }
            std::thread::sleep(Duration::from_secs(1));
            shared.0.lock().unwrap().samples.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    /// Plays silence. On a PC without speakers there is nothing to check.
    #[test]
    fn the_device_takes_the_sound_at_its_pace() {
        device::init_thread().unwrap();
        if let Err(e) = Device::open(48000) {
            eprintln!("no playback device, skipping: {e}");
            return;
        }
        let mut s = Speakers::start().unwrap();
        let start = Instant::now();
        for i in 1..=50 {
            s.play(48000, &[[0; 2]; 480]);
            std::thread::sleep((start + Duration::from_millis(i * 10)).saturating_duration_since(Instant::now()));
        }
        let waiting = s.0.0.lock().unwrap().samples.len();
        assert!(waiting < 48000 * MAX_MS as usize / 1000 / 2, "{waiting} frames were not played");
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(s.0.0.lock().unwrap().samples.len(), 0);
    }
}
