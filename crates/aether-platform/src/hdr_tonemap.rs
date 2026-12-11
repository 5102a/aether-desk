//! HDR-to-SDR tone-mapping and color-space math shared between Windows GPU HLSL shaders
//! and CPU fallback paths.
//!
//! When Windows HDR ("Use HDR") is enabled, DWM composes the desktop in linear 16-bit
//! floating-point scRGB (`DXGI_FORMAT_R16G16B16A16_FLOAT`, Rec.709 primaries, `1.0 = 80 nits`),
//! scaling SDR desktop content up by the monitor's Windows "SDR Content Brightness" setting
//! (`SDRWhiteLevel * 80 / 1000` nits, typically `200..480 nits`, i.e., `2.5..6.0` in scRGB).
//!
//! Legacy 8-bit `IDXGIOutput1::DuplicateOutput` clamps/truncates those boosted scRGB values
//! into `BGRA8_UNORM`, blowing out midtones and bright UI into clipped white overexposure.
//!
//! This module defines the exact SDR-preserving tone-mapping pipeline used by both the
//! zero-copy D3D11 HLSL shader and the CPU fallback:
//! 1. Normalize input into SDR-white-relative linear Rec.709 (`1.0 == sdr_white_nits`):
//!    - scRGB FP16: `c = scrgb * (80.0 / sdr_white_nits)`
//!    - HDR10 PQ Rec.2020 (`R10G10B10A2_UNORM`): ST.2084 EOTF -> Rec.2020-to-Rec.709 -> `/ sdr_white_nits`
//! 2. Softly map out-of-gamut negative Rec.709 channels toward luminance `Y` without hue inversion.
//! 3. Apply a `C¹`-continuous, hue-preserving max-RGB shoulder starting at `TONEMAP_SDR_KNEE` (0.88):
//!    - `[0.0 .. 0.88]` linear (`sRGB 0..241`, 94.5% of perceptual SDR range) is **bit-exact identity**.
//!    - `[0.88 .. hdr_peak]` rolls off smoothly into `[0.88 .. 1.0]` without hard clipping or
//!      muddying SDR white (`1.0` maps to `~248-249/255`, preserving crisp white documents/UIs while
//!      retaining specular detail in HDR video/games).
//! 4. Encode linear Rec.709 to display-referred sRGB (`BGRA8_UNORM`).

/// Reference luminance of `1.0` in Windows linear scRGB (`DXGI_FORMAT_R16G16B16A16_FLOAT`).
pub const SCRGB_REFERENCE_NITS: f32 = 80.0;

/// Fallback Windows SDR content white level in nits when `DISPLAYCONFIG_SDR_WHITE_LEVEL`
/// cannot be queried (corresponds to Windows default slider `SDRWhiteLevel = 3000`).
pub const DEFAULT_SDR_WHITE_NITS: f32 = 240.0;

/// Fallback monitor peak HDR luminance in nits when EDID / `DXGI_OUTPUT_DESC1::MaxLuminance`
/// reports an invalid or SDR-only value.
pub const DEFAULT_HDR_MAX_LUMINANCE_NITS: f32 = 1000.0;

/// Linear normalized knee where the `C¹` highlight shoulder begins (`sRGB(0.88) ≈ 241/255`).
/// All SDR tones below this knee pass through with zero distortion.
pub const TONEMAP_SDR_KNEE: f32 = 0.88;

/// Input encoding mode passed to the GPU/CPU HDR tone-mapper.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HdrInputMode {
    /// Direct passthrough (e.g., 10-bit SDR `R10G10B10A2_UNORM` already in sRGB/gamma 2.2).
    SdrPassthrough = 0,
    /// Windows DWM scRGB linear FP16 (`DXGI_FORMAT_R16G16B16A16_FLOAT`, `1.0 = 80 nits`, Rec.709).
    ScRgbLinear = 1,
    /// Exclusive fullscreen HDR10 ST.2084 PQ Rec.2020 (`DXGI_FORMAT_R10G10B10A2_UNORM`).
    Hdr10PqRec2020 = 2,
}

/// Convert Win32 `DISPLAYCONFIG_SDR_WHITE_LEVEL::SDRWhiteLevel` (`1000 = 80 nits`) to nits.
///
/// Returns [`DEFAULT_SDR_WHITE_NITS`] if `raw_level` is zero or implausibly low.
pub fn sdr_white_level_raw_to_nits(raw_level: u32) -> f32 {
    if raw_level < 500 {
        return DEFAULT_SDR_WHITE_NITS;
    }
    ((raw_level as f32) * SCRGB_REFERENCE_NITS / 1000.0).clamp(80.0, 1000.0)
}

/// Sanitize and compute the HDR peak-to-SDR-white ratio (`hdr_peak >= 1.25`) used by the
/// highlight compression shoulder.
pub fn compute_hdr_peak_ratio(sdr_white_nits: f32, max_luminance_nits: f32) -> f32 {
    let sdr = sanitize_sdr_white_nits(sdr_white_nits);
    let max_lum = if max_luminance_nits.is_finite() && max_luminance_nits > sdr * 1.15 {
        max_luminance_nits.clamp(sdr * 1.25, 10_000.0)
    } else {
        DEFAULT_HDR_MAX_LUMINANCE_NITS.max(sdr * 1.25)
    };
    (max_lum / sdr).clamp(1.25, 16.0)
}

#[inline]
pub fn sanitize_sdr_white_nits(sdr_white_nits: f32) -> f32 {
    if sdr_white_nits.is_finite() && sdr_white_nits >= 40.0 {
        sdr_white_nits.clamp(80.0, 1000.0)
    } else {
        DEFAULT_SDR_WHITE_NITS
    }
}

/// Decode an IEEE-754 binary16 (half-precision float) bit pattern into `f32`.
/// Non-finite values (`NaN`, `±inf`) are mapped safely to finite bounds (`0.0` or `±65504.0`).
#[inline]
pub fn f16_bits_to_f32(bits: u16) -> f32 {
    let sign = ((bits >> 15) as u32) << 31;
    let exp = ((bits >> 10) & 0x1F) as u32;
    let mant = (bits & 0x03FF) as u32;

    if exp == 0 {
        if mant == 0 {
            return f32::from_bits(sign);
        }
        // Subnormal half-float
        let val = (mant as f32) * 5.960_464_5e-8_f32; // 2^-24
        return if sign != 0 { -val } else { val };
    }
    if exp == 0x1F {
        // NaN -> 0.0; ±Inf -> ±65504.0 (max finite f16) so tone-mapping never yields NaN.
        if mant != 0 {
            return 0.0;
        }
        return if sign != 0 { -65504.0 } else { 65504.0 };
    }

    let f32_exp = (exp + (127 - 15)) << 23;
    let f32_mant = mant << 13;
    f32::from_bits(sign | f32_exp | f32_mant)
}

/// ITU-R BT.2100 / SMPTE ST.2084 PQ EOTF: converts normalized PQ signal `[0, 1]` to linear nits `[0, 10000]`.
#[inline]
pub fn pq_to_linear_nits(pq: f32) -> f32 {
    const M1_INV: f32 = 1.0 / 0.159_301_76; // 16384 / 2610
    const M2_INV: f32 = 1.0 / 78.843_75; // 32 / 2523
    const C1: f32 = 0.835_937_5; // 3424 / 4096
    const C2: f32 = 18.851_563; // 2413 / 128
    const C3: f32 = 18.687_5; // 2392 / 128

    let v = pq.clamp(0.0, 1.0);
    if v <= 0.0 {
        return 0.0;
    }
    let p = v.powf(M2_INV);
    let num = (p - C1).max(0.0);
    let den = (C2 - C3 * p).max(1e-6);
    10_000.0 * (num / den).powf(M1_INV)
}

/// Convert linear Rec.2020 RGB to linear Rec.709 RGB (exact ITU-R BT.2020 -> BT.709 matrix, D65 white).
#[inline]
pub fn rec2020_to_rec709(rgb: [f32; 3]) -> [f32; 3] {
    let [r, g, b] = rgb;
    [
        1.660_491 * r - 0.587_641_1 * g - 0.072_849_9 * b,
        -0.124_550_5 * r + 1.132_899_9 * g - 0.008_349_4 * b,
        -0.018_150_8 * r - 0.100_578_9 * g + 1.118_729_7 * b,
    ]
}

/// Scalar `C¹`-continuous highlight shoulder:
/// - Identity on `[0.0 .. TONEMAP_SDR_KNEE]`
/// - Smooth rational compression mapping `hdr_peak -> 1.0` with derivative `1.0` at `TONEMAP_SDR_KNEE`.
#[inline]
pub fn tonemap_shoulder_scalar(x: f32, hdr_peak: f32) -> f32 {
    if x <= TONEMAP_SDR_KNEE {
        return x.max(0.0);
    }
    let m = 1.0 - TONEMAP_SDR_KNEE;
    let p = (hdr_peak - TONEMAP_SDR_KNEE).max(m + 0.05);
    let t = x - TONEMAP_SDR_KNEE;
    let k = (p - m) / (m * p);
    let mapped = TONEMAP_SDR_KNEE + t / (1.0 + k * t);
    mapped.clamp(0.0, 1.0)
}

/// Standard IEC 61966-2-1 sRGB OETF (linear `[0, 1]` -> sRGB `[0, 1]`).
#[inline]
pub fn linear_to_srgb(c: f32) -> f32 {
    let x = c.clamp(0.0, 1.0);
    if x <= 0.003_130_8 {
        12.92 * x
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    }
}

/// Standard IEC 61966-2-1 sRGB EOTF (sRGB `[0, 1]` -> linear `[0, 1]`).
#[inline]
pub fn srgb_to_linear(c: f32) -> f32 {
    let x = c.clamp(0.0, 1.0);
    if x <= 0.040_45 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

/// Tone-map an SDR-white-normalized linear Rec.709 RGB pixel (`1.0 == sdr_white_nits`)
/// into display-referred sRGB `[0.0 .. 1.0]`.
#[inline]
pub fn tonemap_normalized_rec709_to_srgb(rgb: [f32; 3], hdr_peak: f32) -> [f32; 3] {
    let mut r = if rgb[0].is_finite() { rgb[0] } else { 0.0 };
    let mut g = if rgb[1].is_finite() { rgb[1] } else { 0.0 };
    let mut b = if rgb[2].is_finite() { rgb[2] } else { 0.0 };

    // Wide-gamut scRGB / Rec.2020 colors can produce negative Rec.709 channels.
    // Desaturate softly toward Rec.709 luminance Y so min channel becomes 0.0 without hue shift.
    let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    if y <= 0.0 {
        return [0.0, 0.0, 0.0];
    }
    let min_ch = r.min(g).min(b);
    if min_ch < 0.0 {
        let blend = y / (y - min_ch);
        r = y + (r - y) * blend;
        g = y + (g - y) * blend;
        b = y + (b - y) * blend;
    }

    r = r.max(0.0);
    g = g.max(0.0);
    b = b.max(0.0);

    // Hue-preserving max-RGB shoulder compression.
    let max_ch = r.max(g).max(b);
    if max_ch > TONEMAP_SDR_KNEE {
        let mapped_peak = tonemap_shoulder_scalar(max_ch, hdr_peak);
        let scale = mapped_peak / max_ch;
        r *= scale;
        g *= scale;
        b *= scale;
    }

    [linear_to_srgb(r), linear_to_srgb(g), linear_to_srgb(b)]
}

/// Tone-map a single linear scRGB pixel (`1.0 = 80 nits`, Rec.709 primaries) to 8-bit sRGB `[R, G, B]`.
#[inline]
pub fn tonemap_scrgb_pixel_to_srgb_u8(
    scrgb: [f32; 3],
    sdr_white_nits: f32,
    max_luminance_nits: f32,
) -> [u8; 3] {
    let sdr = sanitize_sdr_white_nits(sdr_white_nits);
    let norm = SCRGB_REFERENCE_NITS / sdr;
    let hdr_peak = compute_hdr_peak_ratio(sdr, max_luminance_nits);
    let srgb = tonemap_normalized_rec709_to_srgb(
        [scrgb[0] * norm, scrgb[1] * norm, scrgb[2] * norm],
        hdr_peak,
    );
    [
        (srgb[0] * 255.0 + 0.5).clamp(0.0, 255.0) as u8,
        (srgb[1] * 255.0 + 0.5).clamp(0.0, 255.0) as u8,
        (srgb[2] * 255.0 + 0.5).clamp(0.0, 255.0) as u8,
    ]
}

/// Tone-map a single HDR10 PQ Rec.2020 normalized pixel (`[0..1]`) to 8-bit sRGB `[R, G, B]`.
#[inline]
pub fn tonemap_hdr10_pq_pixel_to_srgb_u8(
    pq_rec2020: [f32; 3],
    sdr_white_nits: f32,
    max_luminance_nits: f32,
) -> [u8; 3] {
    let sdr = sanitize_sdr_white_nits(sdr_white_nits);
    let hdr_peak = compute_hdr_peak_ratio(sdr, max_luminance_nits);
    let lin2020_nits = [
        pq_to_linear_nits(pq_rec2020[0]),
        pq_to_linear_nits(pq_rec2020[1]),
        pq_to_linear_nits(pq_rec2020[2]),
    ];
    let lin709_nits = rec2020_to_rec709(lin2020_nits);
    let inv_sdr = 1.0 / sdr;
    let srgb = tonemap_normalized_rec709_to_srgb(
        [
            lin709_nits[0] * inv_sdr,
            lin709_nits[1] * inv_sdr,
            lin709_nits[2] * inv_sdr,
        ],
        hdr_peak,
    );
    [
        (srgb[0] * 255.0 + 0.5).clamp(0.0, 255.0) as u8,
        (srgb[1] * 255.0 + 0.5).clamp(0.0, 255.0) as u8,
        (srgb[2] * 255.0 + 0.5).clamp(0.0, 255.0) as u8,
    ]
}

/// CPU fallback: convert one tightly packed or strided row of `DXGI_FORMAT_R16G16B16A16_FLOAT`
/// (8 bytes/pixel: little-endian `f16` R, G, B, A) into `BGRA8_UNORM` (4 bytes/pixel).
pub fn tonemap_scrgb_fp16_row_to_bgra8(
    src_row: &[u8],
    dst_bgra_row: &mut [u8],
    width: usize,
    sdr_white_nits: f32,
    max_luminance_nits: f32,
) {
    let count = width.min(src_row.len() / 8).min(dst_bgra_row.len() / 4);
    let sdr = sanitize_sdr_white_nits(sdr_white_nits);
    let norm = SCRGB_REFERENCE_NITS / sdr;
    let hdr_peak = compute_hdr_peak_ratio(sdr, max_luminance_nits);

    for x in 0..count {
        let s = x * 8;
        let r = f16_bits_to_f32(u16::from_le_bytes([src_row[s], src_row[s + 1]])) * norm;
        let g = f16_bits_to_f32(u16::from_le_bytes([src_row[s + 2], src_row[s + 3]])) * norm;
        let b = f16_bits_to_f32(u16::from_le_bytes([src_row[s + 4], src_row[s + 5]])) * norm;
        let srgb = tonemap_normalized_rec709_to_srgb([r, g, b], hdr_peak);
        let d = x * 4;
        dst_bgra_row[d] = (srgb[2] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        dst_bgra_row[d + 1] = (srgb[1] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        dst_bgra_row[d + 2] = (srgb[0] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        dst_bgra_row[d + 3] = 255;
    }
}

/// CPU fallback: convert one row of `DXGI_FORMAT_R10G10B10A2_UNORM` (4 bytes/pixel:
/// bits `[0..9]=R`, `[10..19]=G`, `[20..29]=B`, `[30..31]=A`) into `BGRA8_UNORM`.
pub fn tonemap_r10g10b10a2_row_to_bgra8(
    src_row: &[u8],
    dst_bgra_row: &mut [u8],
    width: usize,
    is_hdr10_pq: bool,
    sdr_white_nits: f32,
    max_luminance_nits: f32,
) {
    let count = width.min(src_row.len() / 4).min(dst_bgra_row.len() / 4);
    for x in 0..count {
        let s = x * 4;
        let packed =
            u32::from_le_bytes([src_row[s], src_row[s + 1], src_row[s + 2], src_row[s + 3]]);
        let r = (packed & 0x3FF) as f32 / 1023.0;
        let g = ((packed >> 10) & 0x3FF) as f32 / 1023.0;
        let b = ((packed >> 20) & 0x3FF) as f32 / 1023.0;
        let [ro, go, bo] = if is_hdr10_pq {
            tonemap_hdr10_pq_pixel_to_srgb_u8([r, g, b], sdr_white_nits, max_luminance_nits)
        } else {
            [
                (r * 255.0 + 0.5).clamp(0.0, 255.0) as u8,
                (g * 255.0 + 0.5).clamp(0.0, 255.0) as u8,
                (b * 255.0 + 0.5).clamp(0.0, 255.0) as u8,
            ]
        };
        let d = x * 4;
        dst_bgra_row[d] = bo;
        dst_bgra_row[d + 1] = go;
        dst_bgra_row[d + 2] = ro;
        dst_bgra_row[d + 3] = 255;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f32_to_f16_bits(v: f32) -> u16 {
        let bits = v.to_bits();
        let sign = ((bits >> 31) & 1) as u16;
        let exp = ((bits >> 23) & 0xFF) as i32 - 127;
        let mant = bits & 0x007F_FFFF;
        if exp < -14 {
            return sign << 15;
        }
        if exp > 15 {
            return (sign << 15) | (0x1F << 10);
        }
        let h_exp = ((exp + 15) as u16) << 10;
        let h_mant = ((mant + 0x1000) >> 13) as u16;
        (sign << 15) | h_exp | (h_mant & 0x03FF)
    }

    #[test]
    fn sdr_white_level_conversion_matches_win32_spec() {
        assert!((sdr_white_level_raw_to_nits(1000) - 80.0).abs() < 1e-4);
        assert!((sdr_white_level_raw_to_nits(3000) - 240.0).abs() < 1e-4);
        assert!((sdr_white_level_raw_to_nits(6000) - 480.0).abs() < 1e-4);
        assert!((sdr_white_level_raw_to_nits(0) - DEFAULT_SDR_WHITE_NITS).abs() < 1e-4);
    }

    #[test]
    fn sdr_desktop_tones_roundtrip_bit_accurately_across_brightness_sliders() {
        // Simulate Windows DWM scaling SDR sRGB desktop pixels into linear scRGB at
        // 80 nits (0%), 240 nits (40%), 320 nits (60%), and 480 nits (100%).
        for sdr_nits in [80.0f32, 240.0, 320.0, 480.0] {
            let dwm_scale = sdr_nits / SCRGB_REFERENCE_NITS;
            // Every SDR tone up to sRGB 240 (0.87 linear < 0.88 knee) must round-trip with <= 1 LSB error.
            for srgb_u8 in [0u8, 18, 30, 64, 117, 128, 188, 220, 240] {
                let lin = srgb_to_linear(srgb_u8 as f32 / 255.0);
                let scrgb = [lin * dwm_scale, lin * dwm_scale, lin * dwm_scale];
                let out = tonemap_scrgb_pixel_to_srgb_u8(scrgb, sdr_nits, 1000.0);
                let diff = (out[0] as i32 - srgb_u8 as i32).abs();
                assert!(
                    diff <= 1,
                    "sdr_nits={sdr_nits}, input={srgb_u8}, got={} (diff={diff})",
                    out[0]
                );
            }
            // Pure SDR white (#FFFFFF) must remain crisp white (247..250), never clipped or muddy gray.
            let white = tonemap_scrgb_pixel_to_srgb_u8([dwm_scale; 3], sdr_nits, 1000.0);
            assert!(
                (247..=250).contains(&white[0]),
                "sdr_nits={sdr_nits}, white={white:?}"
            );
        }
    }

    #[test]
    fn hdr_highlights_roll_off_monotonically_without_blowout_or_hue_shift() {
        let sdr_nits = 240.0;
        let max_lum = 1000.0;
        let dwm_scale = sdr_nits / SCRGB_REFERENCE_NITS;

        let mut prev = 0u8;
        for mult in [0.5f32, 0.85, 1.0, 1.3, 1.8, 2.5, 3.5, 4.17] {
            let v = mult * dwm_scale;
            let out = tonemap_scrgb_pixel_to_srgb_u8([v, v, v], sdr_nits, max_lum)[0];
            assert!(
                out >= prev,
                "non-monotonic tonemap at mult={mult}: {out} < {prev}"
            );
            prev = out;
        }
        assert_eq!(prev, 255);

        // Saturated HDR bright red (e.g. 600 nit red neon sign) must stay red, not clip to pink/yellow.
        let red_hdr = tonemap_scrgb_pixel_to_srgb_u8([7.5, 0.75, 0.25], sdr_nits, max_lum);
        assert!(red_hdr[0] >= 250, "red channel too dim: {red_hdr:?}");
        assert!(
            red_hdr[1] < 100,
            "green channel blew out (hue shift): {red_hdr:?}"
        );
        assert!(
            red_hdr[2] < 60,
            "blue channel blew out (hue shift): {red_hdr:?}"
        );
    }

    #[test]
    fn negative_wide_gamut_and_non_finite_scrgb_values_are_safe() {
        // Vivid Rec.2020 green expressed in scRGB has negative R/B channels.
        // Moving softly toward luminance Y zeroes R while lifting slightly less-negative B to ~0.05 linear (sRGB ~62).
        let vivid_green = tonemap_scrgb_pixel_to_srgb_u8([-0.4, 3.6, -0.2], 240.0, 1000.0);
        assert_eq!(
            vivid_green[0], 0,
            "most-negative channel should map to 0: {vivid_green:?}"
        );
        assert!(
            vivid_green[1] >= 245,
            "green should stay bright: {vivid_green:?}"
        );
        assert!(
            vivid_green[2] < 80,
            "unexpected blue shift: {vivid_green:?}"
        );

        // Non-finite inputs must never panic or turn white.
        let nan_px = tonemap_scrgb_pixel_to_srgb_u8(
            [f32::NAN, f32::NEG_INFINITY, f32::INFINITY],
            240.0,
            1000.0,
        );
        assert_eq!(nan_px, [0, 0, 0]);
    }

    #[test]
    fn fp16_and_hdr10_pq_row_conversions_produce_accurate_bgra() {
        // Encode mid-gray (18% linear) at 240 nits SDR white into FP16 row (0.18 * 3.0 = 0.54).
        let v = f32_to_f16_bits(0.54);
        let one = f32_to_f16_bits(1.0);
        let mut src = Vec::new();
        for bits in [v, v, v, one] {
            src.extend_from_slice(&bits.to_le_bytes());
        }
        let mut dst = [0u8; 4];
        tonemap_scrgb_fp16_row_to_bgra8(&src, &mut dst, 1, 240.0, 1000.0);
        // Expected sRGB(0.18) * 255 ≈ 117
        assert!((dst[0] as i32 - 117).abs() <= 2, "fp16 row got {dst:?}");
        assert_eq!(dst[0], dst[1]);
        assert_eq!(dst[1], dst[2]);
        assert_eq!(dst[3], 255);

        // HDR10 PQ: 240 nits neutral white (~0.598 in PQ) -> crisp white ~248-249, not 255 clipped.
        // Verify pq_to_linear_nits(0.508078) ≈ 100 nits.
        let nits_100 = pq_to_linear_nits(0.508_078_4);
        assert!((nits_100 - 100.0).abs() < 1.0, "pq 100 nits got {nits_100}");

        let pq_100_u10 = (0.508_078_4_f32 * 1023.0).round() as u32;
        let packed = pq_100_u10 | (pq_100_u10 << 10) | (pq_100_u10 << 20) | (3 << 30);
        let mut dst_pq = [0u8; 4];
        tonemap_r10g10b10a2_row_to_bgra8(
            &packed.to_le_bytes(),
            &mut dst_pq,
            1,
            true,
            240.0,
            1000.0,
        );
        // 100 / 240 = 0.4167 linear -> sRGB ≈ 0.679 * 255 ≈ 173
        assert!(
            (dst_pq[0] as i32 - 173).abs() <= 2,
            "pq 100 nits got {dst_pq:?}"
        );
        assert_eq!(dst_pq[3], 255);
    }
}
