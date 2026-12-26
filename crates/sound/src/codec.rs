//! The codec behind the controller: one stereo output (converter) wired to one speaker pin.

const ROOT: u8 = 0;
const FUNCTION: u8 = 1;
const DAC: u8 = 2;
const SPEAKER: u8 = 3;

/// 16-bit samples at 44.1 and 48 kHz.
const PCM: u32 = 1 << 17 | 1 << 6 | 1 << 5;
/// Gain step that leaves the sound as it is; each step below takes 1 dB away.
const GAIN_MAX: u8 = 0x4A;
const AMP: u32 = 1 << 31 | 3 << 16 | (GAIN_MAX as u32) << 8 | GAIN_MAX as u32;
/// Fixed internal speaker.
const PIN_DEFAULT: u32 = 0x9017_0110;

pub struct Codec {
    /// Per channel: gain steps and the mute bit (0x80).
    amp: [u8; 2],
    /// Stream (high nibble) and first channel the converter plays.
    stream: u8,
    format: u16,
    pin_control: u8,
    pin_default: u32,
    eapd: u8,
    power: [u8; 4],
}

impl Default for Codec {
    fn default() -> Self {
        Self {
            amp: [GAIN_MAX; 2],
            stream: 0,
            format: 0x0011,
            pin_control: 0x40,
            pin_default: PIN_DEFAULT,
            eapd: 2,
            power: [0; 4],
        }
    }
}

impl Codec {
    /// Stream number the converter plays (0 = none).
    pub fn stream(&self) -> u8 {
        self.stream >> 4
    }

    /// Linear volume of each channel.
    pub fn volume(&self) -> [f32; 2] {
        self.amp.map(|a| if a & 0x80 != 0 { 0.0 } else { 10f32.powf((f32::from(a) - f32::from(GAIN_MAX)) / 20.0) })
    }

    /// Runs one command (node, verb and payload; the low 28 bits) and returns its response.
    pub fn command(&mut self, cmd: u32) -> u32 {
        let node = (cmd >> 20) as u8;
        if node > SPEAKER {
            return 0;
        }
        let (short, wide) = ((cmd >> 16 & 0xF) as u8, cmd as u16);
        match (node, short) {
            (DAC, 0x2) => self.format = wide,
            (DAC, 0xA) => return self.format.into(),
            (DAC, 0x3) if wide & 0x8000 != 0 => {
                let value = (wide & 0x80) as u8 | ((wide & 0x7F) as u8).min(GAIN_MAX);
                for (channel, bit) in [(0, 0x2000), (1, 0x1000)] {
                    if wide & bit != 0 {
                        self.amp[channel] = value;
                    }
                }
            }
            (DAC, 0xB) if wide & 0x8000 != 0 => return self.amp[usize::from(wide & 0x2000 == 0)].into(),
            (_, 0x7 | 0xF) => return self.long_verb(node, (cmd >> 8 & 0xFFF) as u16, cmd as u8),
            _ => {}
        }
        0
    }

    fn long_verb(&mut self, node: u8, verb: u16, value: u8) -> u32 {
        match (verb, node) {
            (0xF00, _) => return parameter(node, value),
            (0xF02, SPEAKER) if value == 0 => return DAC.into(),
            (0x705, _) => self.power[node as usize] = value & 0xF,
            (0xF05, _) => {
                let p = u32::from(self.power[node as usize]);
                return p << 4 | p;
            }
            (0x706, DAC) => self.stream = value,
            (0xF06, DAC) => return self.stream.into(),
            (0x707, SPEAKER) => self.pin_control = value,
            (0xF07, SPEAKER) => return self.pin_control.into(),
            (0x70C, SPEAKER) => self.eapd = value,
            (0xF0C, SPEAKER) => return self.eapd.into(),
            (0xF09, SPEAKER) => return 1 << 31, // something is plugged in
            (0x71C..=0x71F, SPEAKER) => {
                let shift = (verb - 0x71C) * 8;
                self.pin_default = self.pin_default & !(0xFF << shift) | u32::from(value) << shift;
            }
            (0xF1C, SPEAKER) => return self.pin_default,
            (0xF20, FUNCTION) => return SUBSYSTEM,
            (0x7FF, FUNCTION) => *self = Self { pin_default: self.pin_default, ..Self::default() },
            _ => {}
        }
        0
    }
}

const VENDOR: u32 = 0x1AF4_0010;
const SUBSYSTEM: u32 = 0x1AF4_0010;

fn parameter(node: u8, id: u8) -> u32 {
    match (node, id) {
        (ROOT, 0x00) => VENDOR,
        (ROOT, 0x02) => 0x0010_0101,
        (ROOT, 0x04) => u32::from(FUNCTION) << 16 | 1,
        (FUNCTION, 0x04) => u32::from(DAC) << 16 | 2,
        (FUNCTION, 0x05) => 1, // audio
        (FUNCTION, 0x08) => 0x0808,
        (FUNCTION | DAC, 0x0A) => PCM,
        (FUNCTION | DAC, 0x0B) => 1, // PCM
        (FUNCTION | DAC, 0x0F) => 0xF, // D0 to D3
        (DAC, 0x09) => 1 << 10 | 1 << 4 | 1 << 3 | 1 << 2 | 1, // output converter: power, own formats and amplifier, stereo
        (DAC, 0x12) => AMP,
        (SPEAKER, 0x09) => 4 << 20 | 1 << 8 | 1, // pin with a connection list, stereo
        (SPEAKER, 0x0C) => 1 << 16 | 1 << 4,     // output, with an external amplifier switch
        (SPEAKER, 0x0E) => 1,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widgets_lead_from_the_root_to_the_speaker() {
        let mut c = Codec::default();
        let mut get = |node: u32, verb: u32, v: u32| c.command(node << 20 | verb << 8 | v);
        assert_eq!(get(0, 0xF00, 4), 0x0001_0001);
        assert_eq!(get(1, 0xF00, 5), 1);
        assert_eq!(get(1, 0xF00, 4), 0x0002_0002);
        assert_eq!(get(3, 0xF00, 0x0E), 1);
        assert_eq!(get(3, 0xF02, 0), 2);
        assert_eq!(get(9, 0xF00, 0), 0);
    }

    #[test]
    fn volume_and_mute() {
        let mut c = Codec::default();
        assert_eq!(c.volume(), [1.0, 1.0]);
        c.command(2 << 20 | 0x3 << 16 | 0xA000 | 0x36); // left, 20 dB down
        c.command(2 << 20 | 0x3 << 16 | 0x9000 | 0x80); // right, muted
        assert!((c.volume()[0] - 0.1).abs() < 1e-3);
        assert_eq!(c.volume()[1], 0.0);
        assert_eq!(c.command(2 << 20 | 0xB << 16 | 0xA000), 0x36);
        assert_eq!(c.command(2 << 20 | 0xB << 16 | 0x8000), 0x80);
    }
}
