//! EDID 1.4 base block for the Bochs display, so the guest's `bochs` DRM driver (which has no
//! other way to learn the size of the monitor) picks the VM's resolution as its preferred mode.
//!
//! The block is read through BAR2 offsets `0x000..0x080` (QEMU's `bochs-display` does the same with
//! `edid=on`). It advertises the configured resolution as the preferred detailed timing, plus the
//! common sizes as standard timings so a desktop can still switch between them.

/// Resolution used when the VM does not choose one.
pub const DEFAULT_RESOLUTION: (u32, u32) = (1024, 768);
/// Smallest and largest width/height accepted for a VM (the VRAM must also hold two frames of it).
pub const MIN_WIDTH: u32 = 640;
pub const MIN_HEIGHT: u32 = 480;
pub const MAX_WIDTH: u32 = 3840;
pub const MAX_HEIGHT: u32 = 2160;

/// Resolutions offered in the GUI.
pub const COMMON_RESOLUTIONS: [(u32, u32); 8] =
    [(800, 600), (1024, 768), (1280, 720), (1280, 800), (1280, 1024), (1600, 900), (1920, 1080), (2560, 1440)];

/// Checks that a mode is usable: sane size, width a multiple of 8 (EDID granularity), and two
/// 32-bit frames fit in `vram_bytes`.
pub fn check_resolution(w: u32, h: u32, vram_bytes: u64) -> Result<(), String> {
    if !(MIN_WIDTH..=MAX_WIDTH).contains(&w) || !(MIN_HEIGHT..=MAX_HEIGHT).contains(&h) {
        return Err(format!("la resolución {w}x{h} está fuera de rango ({MIN_WIDTH}x{MIN_HEIGHT} a {MAX_WIDTH}x{MAX_HEIGHT})"));
    }
    if w % 8 != 0 {
        return Err(format!("el ancho {w} tiene que ser múltiplo de 8"));
    }
    if w as u64 * h as u64 * 4 * 2 > vram_bytes {
        return Err(format!("{w}x{h} no entra en la memoria de video de {} MiB", vram_bytes >> 20));
    }
    Ok(())
}

/// Parses `"1280x720"` (also `X`, `×`, spaces around). Does not check the range.
pub fn parse_resolution(s: &str) -> Result<(u32, u32), String> {
    let bad = || format!("resolución inválida «{s}»: se espera ANCHOxALTO, por ejemplo 1280x720");
    let t = s.trim().to_ascii_lowercase().replace('×', "x");
    let (w, h) = t.split_once('x').ok_or_else(bad)?;
    let w: u32 = w.trim().parse().map_err(|_| bad())?;
    let h: u32 = h.trim().parse().map_err(|_| bad())?;
    Ok((w, h))
}

/// Manufacturer id "SHV" packed in 5-bit letters.
const MANUFACTURER: u16 = (19 << 10) | (8 << 5) | 22;
const H_BLANK: u32 = 160;
const H_FRONT: u32 = 48;
const H_SYNC: u32 = 32;
const V_BLANK: u32 = 35;
const V_FRONT: u32 = 3;
const V_SYNC: u32 = 5;

/// Standard timing (EDID byte pair) for width `w` at 60 Hz; `aspect` 0 = 16:10, 1 = 4:3, 2 = 5:4, 3 = 16:9.
const fn standard(w: u32, aspect: u8) -> [u8; 2] {
    [(w / 8 - 31) as u8, aspect << 6]
}

/// A 128-byte EDID block whose preferred mode is `width`x`height` at 60 Hz.
pub fn generate(width: u32, height: u32) -> [u8; 128] {
    let mut e = [0u8; 128];
    e[0..8].copy_from_slice(&[0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00]);
    e[8..10].copy_from_slice(&MANUFACTURER.to_be_bytes());
    e[10..12].copy_from_slice(&1u16.to_le_bytes()); // product code
    e[16] = 1; // week
    e[17] = 36; // year 2026
    e[18] = 1;
    e[19] = 4; // EDID 1.4
    e[20] = 0xA5; // digital, 8 bits per colour, DisplayPort
    // Physical size at roughly 96 dpi (never zero: zero would mean "aspect ratio").
    let (w_mm, h_mm) = ((width * 254 / 960).max(10), (height * 254 / 960).max(10));
    e[21] = (w_mm / 10).clamp(1, 255) as u8;
    e[22] = (h_mm / 10).clamp(1, 255) as u8;
    e[23] = 120; // gamma 2.2
    e[24] = 0x06; // sRGB, preferred timing is the native one
    e[25..35].copy_from_slice(&[0xEE, 0x91, 0xA3, 0x54, 0x4C, 0x99, 0x26, 0x0F, 0x50, 0x54]); // sRGB primaries
    e[35] = 0x21; // 640x480@60, 800x600@60
    e[36] = 0x08; // 1024x768@60
    let std: [[u8; 2]; 8] = [
        standard(1280, 3), // 1280x720
        standard(1280, 0), // 1280x800
        standard(1280, 2), // 1280x1024
        standard(1600, 3), // 1600x900
        standard(1920, 3), // 1920x1080
        standard(1440, 0), // 1440x900
        standard(1680, 0), // 1680x1050
        standard(1600, 1), // 1600x1200
    ];
    for (i, s) in std.iter().enumerate() {
        e[38 + i * 2..40 + i * 2].copy_from_slice(s);
    }

    // Detailed timing 1: the preferred mode.
    let (ha, va) = (width, height);
    let (ht, vt) = (ha + H_BLANK, va + V_BLANK);
    let clock_10khz = (ht as u64 * vt as u64 * 60 / 10_000).min(u16::MAX as u64) as u16;
    let d = &mut e[54..72];
    d[0..2].copy_from_slice(&clock_10khz.to_le_bytes());
    d[2] = ha as u8;
    d[3] = H_BLANK as u8;
    d[4] = ((ha >> 8) as u8) << 4 | (H_BLANK >> 8) as u8;
    d[5] = va as u8;
    d[6] = V_BLANK as u8;
    d[7] = ((va >> 8) as u8) << 4 | (V_BLANK >> 8) as u8;
    d[8] = H_FRONT as u8;
    d[9] = H_SYNC as u8;
    d[10] = ((V_FRONT & 0xF) as u8) << 4 | (V_SYNC & 0xF) as u8;
    d[11] = ((H_FRONT >> 8) as u8) << 6 | ((H_SYNC >> 8) as u8) << 4 | ((V_FRONT >> 4) as u8) << 2 | (V_SYNC >> 4) as u8;
    d[12] = w_mm as u8;
    d[13] = h_mm as u8;
    d[14] = ((w_mm >> 8) as u8) << 4 | (h_mm >> 8) as u8;
    d[17] = 0x1E; // digital separate sync, +hsync +vsync

    // Descriptor 2: monitor name.
    let n = &mut e[72..90];
    n[3] = 0xFC;
    n[5..18].copy_from_slice(b"SharpnessVM\n ");
    // Descriptor 3: range limits (50-75 Hz, 30-160 kHz, 300 MHz).
    let r = &mut e[90..108];
    r[3] = 0xFD;
    r[5..11].copy_from_slice(&[50, 75, 30, 160, 30, 0x00]);
    r[11] = 0x0A;
    r[12..18].fill(0x20);
    // Descriptor 4: dummy.
    e[108 + 3] = 0x10;
    e[126] = 0; // no extension blocks
    let sum: u8 = e[..127].iter().fold(0u8, |a, b| a.wrapping_add(*b));
    e[127] = 0u8.wrapping_sub(sum);
    e
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Decodes the preferred detailed timing back to (width, height).
    fn preferred(e: &[u8; 128]) -> (u32, u32) {
        let d = &e[54..72];
        let w = d[2] as u32 | ((d[4] >> 4) as u32) << 8;
        let h = d[5] as u32 | ((d[7] >> 4) as u32) << 8;
        (w, h)
    }

    #[test]
    fn header_checksum_and_preferred_mode() {
        for &(w, h) in &[(800, 600), (1024, 768), (1280, 720), (1280, 1024), (1920, 1080), (2560, 1440), (3840, 2160)] {
            let e = generate(w, h);
            assert_eq!(&e[0..8], &[0, 255, 255, 255, 255, 255, 255, 0]);
            assert_eq!(e.iter().fold(0u8, |a, b| a.wrapping_add(*b)), 0, "checksum for {w}x{h}");
            assert_eq!(preferred(&e), (w, h));
            assert!(e[21] > 0 && e[22] > 0, "physical size never zero");
            assert!(u16::from_le_bytes([e[54], e[55]]) > 0);
        }
    }

    #[test]
    fn blanking_fields_decode() {
        let e = generate(1920, 1080);
        let d = &e[54..72];
        let h_blank = d[3] as u32 | ((d[4] & 0xF) as u32) << 8;
        let v_blank = d[6] as u32 | ((d[7] & 0xF) as u32) << 8;
        assert_eq!((h_blank, v_blank), (H_BLANK, V_BLANK));
        let h_front = d[8] as u32 | ((d[11] >> 6) as u32) << 8;
        let h_sync = d[9] as u32 | (((d[11] >> 4) & 3) as u32) << 8;
        let v_front = (d[10] >> 4) as u32 | (((d[11] >> 2) & 3) as u32) << 4;
        let v_sync = (d[10] & 0xF) as u32 | ((d[11] & 3) as u32) << 4;
        assert_eq!((h_front, h_sync, v_front, v_sync), (H_FRONT, H_SYNC, V_FRONT, V_SYNC));
        // (1920+160) x (1080+35) x 60 Hz = 139.15 MHz.
        assert_eq!(u16::from_le_bytes([d[0], d[1]]), 13915);
    }

    #[test]
    fn descriptors_are_typed() {
        let e = generate(1280, 720);
        assert_eq!(&e[72..77], &[0, 0, 0, 0xFC, 0]);
        assert_eq!(&e[77..88], b"SharpnessVM");
        assert_eq!(&e[90..95], &[0, 0, 0, 0xFD, 0]);
        assert_eq!(e[111], 0x10);
        // Standard timing 1280x720 16:9 = (1280/8 - 31, 0b11 << 6).
        assert_eq!(&e[38..40], &[129, 0xC0]);
    }

    #[test]
    fn parses_and_checks_resolutions() {
        assert_eq!(parse_resolution("1280x720"), Ok((1280, 720)));
        assert_eq!(parse_resolution(" 1920 X 1080 "), Ok((1920, 1080)));
        assert_eq!(parse_resolution("800×600"), Ok((800, 600)));
        assert!(parse_resolution("1280").is_err());
        assert!(parse_resolution("axb").is_err());
        let vram = 32 << 20;
        for &(w, h) in &COMMON_RESOLUTIONS {
            check_resolution(w, h, vram).unwrap();
        }
        assert!(check_resolution(320, 200, vram).is_err());
        assert!(check_resolution(1283, 720, vram).is_err());
        assert!(check_resolution(3840, 2160, vram).is_err(), "two 4K frames need 63 MiB");
        assert!(check_resolution(3840, 2160, 128 << 20).is_ok());
    }
}
