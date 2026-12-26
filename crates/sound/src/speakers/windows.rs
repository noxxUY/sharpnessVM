use std::time::Instant;

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

use super::{LINGER, Shared};

pub fn init_thread() -> windows::core::Result<()> {
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok()
}

pub struct Device {
    client: IAudioClient,
    render: IAudioRenderClient,
    frames: u32,
    ready: HANDLE,
}

impl Device {
    pub fn open(rate: u32) -> windows::core::Result<Self> {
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
    pub fn play(&self, shared: &Shared, rate: u32) -> windows::core::Result<()> {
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
