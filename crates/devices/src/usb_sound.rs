//! Loudspeakers on the USB device of `xhci` (USB Audio Class 1.0): 48 kHz, 16-bit, stereo, with volume and mute.
//!
//! macOS has a driver for this in every version, while its driver for HD Audio left with macOS 26.

/// Gets the samples the guest plays, at the pace it plays them. Must not block.
pub type Play = Box<dyn FnMut(&[[i16; 2]]) + Send>;

pub const RATE: u32 = 48000;
/// The interfaces after the tablet's and the keyboard's: control and samples.
pub const CONTROL_INTERFACE: u8 = 2;
pub const STREAM_INTERFACE: u8 = 3;
/// Bytes in a packet, one per millisecond. A little more than 48 samples need.
pub const MAX_PACKET: usize = 196;

const INPUT: u8 = 1;
const VOLUME: u8 = 2;
const OUTPUT: u8 = 3;

/// In 1/256 dB.
const MIN_VOLUME: i16 = -60 * 256;
const VOLUME_STEP: i16 = 256;

#[rustfmt::skip]
pub const DESCRIPTORS: [u8; 101] = [
    9, 4, CONTROL_INTERFACE, 0, 0, 1, 1, 0, 0,                  // audio, control
    9, 0x24, 1, 0x00, 0x01, 40, 0, 1, STREAM_INTERFACE,         // version 1.0, 40 bytes up to the next interface
    12, 0x24, 2, INPUT, 0x01, 0x01, 0, 2, 0x03, 0x00, 0, 0,     // from USB, left and right
    10, 0x24, 6, VOLUME, INPUT, 1, 0x03, 0, 0, 0,               // mute and volume of both channels at once
    9, 0x24, 3, OUTPUT, 0x01, 0x03, 0, VOLUME, 0,               // to a loudspeaker
    9, 4, STREAM_INTERFACE, 0, 0, 1, 2, 0, 0,                   // audio, samples: off
    9, 4, STREAM_INTERFACE, 1, 1, 1, 2, 0, 0,                   // and on
    7, 0x24, 1, INPUT, 1, 0x01, 0x00,                           // PCM
    11, 0x24, 2, 1, 2, 2, 16, 1, 0x80, 0xBB, 0x00,              // 2 channels, 2 bytes, 16 bits, 48000 Hz
    9, 5, 0x03, 0x09, MAX_PACKET as u8, 0, 1, 0, 0,             // isochronous OUT, adaptive, every millisecond
    7, 0x25, 1, 0, 0, 0, 0,
];

pub struct Sound {
    play: Play,
    mute: bool,
    volume: i16,
    /// Whether the driver chose the setting with samples.
    pub on: bool,
}

impl Sound {
    pub fn new(play: Play) -> Self {
        Self { play, mute: false, volume: 0, on: false }
    }

    pub fn reset(&mut self) {
        (self.mute, self.volume, self.on) = (false, 0, false);
    }

    /// Answers a request for the control interface that reads; `None` = stall.
    pub fn get(&self, request: u8, control: u8, unit: u8) -> Option<Vec<u8>> {
        let volume = |v: i16| Some(v.to_le_bytes().to_vec());
        match (unit, control, request) {
            (VOLUME, 1, 0x81) => Some(vec![u8::from(self.mute)]),
            (VOLUME, 2, 0x81) => volume(self.volume),
            (VOLUME, 2, 0x82) => volume(MIN_VOLUME),
            (VOLUME, 2, 0x83) => volume(0),
            (VOLUME, 2, 0x84) => volume(VOLUME_STEP),
            _ => None,
        }
    }

    pub fn set(&mut self, control: u8, unit: u8, data: &[u8]) {
        match (unit, control, data) {
            (VOLUME, 1, &[mute, ..]) => self.mute = mute != 0,
            (VOLUME, 2, &[low, high, ..]) => self.volume = i16::from_le_bytes([low, high]).clamp(MIN_VOLUME, 0),
            _ => {}
        }
    }

    pub fn packet(&mut self, bytes: &[u8]) {
        let gain = if self.mute || self.volume <= MIN_VOLUME { 0.0 } else { 10f32.powf(f32::from(self.volume) / 256.0 / 20.0) };
        let scaled = |low, high| (f32::from(i16::from_le_bytes([low, high])) * gain) as i16;
        let samples: Vec<_> = bytes.chunks_exact(4).map(|b| [scaled(b[0], b[1]), scaled(b[2], b[3])]).collect();
        if !samples.is_empty() {
            (self.play)(&samples);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn descriptors_add_up() {
        let (mut at, mut control, mut in_control) = (0, 0, false);
        while at < DESCRIPTORS.len() {
            let d = &DESCRIPTORS[at..at + DESCRIPTORS[at] as usize];
            if d[1] == 4 {
                in_control = d[2] == CONTROL_INTERFACE;
            } else if in_control {
                control += d.len();
            }
            at += d.len();
        }
        assert_eq!((at, control), (DESCRIPTORS.len(), 40));
        assert_eq!(u32::from_le_bytes([0x80, 0xBB, 0, 0]), RATE);
    }

    #[test]
    fn volume_and_mute_change_the_samples() {
        let heard = Arc::new(Mutex::new(Vec::new()));
        let h = heard.clone();
        let mut s = Sound::new(Box::new(move |x| h.lock().unwrap().extend_from_slice(x)));
        let packet = [0x00, 0x40, 0x00, 0xC0]; // 16384, -16384
        s.packet(&packet);
        s.set(2, VOLUME, &(-20i16 * 256).to_le_bytes());
        assert_eq!(s.get(0x81, 2, VOLUME), Some((-20i16 * 256).to_le_bytes().to_vec()));
        s.packet(&packet);
        s.set(1, VOLUME, &[1]);
        s.packet(&packet);
        assert_eq!(*heard.lock().unwrap(), [[16384, -16384], [1638, -1638], [0, 0]]);
        assert_eq!(s.get(0x81, 7, VOLUME), None);
    }
}
