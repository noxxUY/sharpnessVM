//! This PC's default playback device, through WASAPI in shared mode.
//!
//! The device is open only while there is sound, and is opened again when it disappears or the default changes hands.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

use crate::SoundOut;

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
    if let Err(e) = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok() {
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

struct Device {
    client: IAudioClient,
    render: IAudioRenderClient,
    frames: u32,
    ready: HANDLE,
}

impl Device {
    fn open(rate: u32) -> windows::core::Result<Self> {
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 2,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: rate * 4,
            nBlockAlign: 4,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        unsafe {
            let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let client: IAudioClient = devices.GetDefaultAudioEndpoint(eRender, eConsole)?.Activate(CLSCTX_ALL, None)?;
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 0, 0, &format, None)?;
            let (render, frames) = (client.GetService()?, client.GetBufferSize()?);
            // The device owns the handle from here on, so every error path closes it.
            let device = Self { client, render, frames, ready: CreateEventW(None, false, false, None)? };
            device.client.SetEventHandle(device.ready)?;
            Ok(device)
        }
    }

    /// Plays until the guest has been silent for a while, changes the rate or ends.
    fn play(&self, shared: &Shared, rate: u32) -> windows::core::Result<()> {
        unsafe { self.client.Start()? };
        let mut last_sound = Instant::now();
        while last_sound.elapsed() < LINGER {
            unsafe { WaitForSingleObject(self.ready, 100) };
            let room = self.frames - unsafe { self.client.GetCurrentPadding()? };
            let mut q = shared.0.lock().unwrap();
            if q.closed || q.rate != rate {
                break;
            }
            let n = q.samples.len().min(room as usize);
            if n == 0 {
                continue;
            }
            last_sound = Instant::now();
            unsafe {
                let to = self.render.GetBuffer(n as u32)? as *mut [i16; 2];
                for (i, s) in q.samples.drain(..n).enumerate() {
                    to.add(i).write_unaligned(s);
                }
                self.render.ReleaseBuffer(n as u32, 0)?;
            }
        }
        Ok(())
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
            let _ = CloseHandle(self.ready);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plays silence. On a PC without speakers there is nothing to check.
    #[test]
    fn the_device_takes_the_sound_at_its_pace() {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.unwrap();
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
