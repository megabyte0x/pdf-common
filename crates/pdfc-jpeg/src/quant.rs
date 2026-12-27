//! Quantization tables: IJG-style quality scaling of the Annex K examples and
//! the per-coefficient reciprocals used by the scaled forward DCT.

use crate::dct::AAN_SCALE;
use crate::tables::ZIGZAG;

/// A quantization table in both the form written to DQT and the form used
/// while quantizing.
pub(crate) struct QuantTable {
    /// Table entries in zig-zag order, as stored in the DQT segment.
    pub(crate) zigzag: [u8; 64],
    /// Multipliers applied to the (transposed) output of the scaled DCT.
    pub(crate) recip: [f32; 64],
}

/// Maps a 0–100 quality setting to the percentage scale factor used by the
/// Independent JPEG Group convention (50 reproduces the Annex K tables).
pub(crate) fn quality_scale(quality: u8) -> u32 {
    let q = u32::from(quality.clamp(1, 100));
    let scale = if q < 50 { 5000 / q } else { 200 - 2 * q };
    assert!(scale <= SCALE_MAX);
    scale
}

/// The largest scale [`quality_scale`] returns, at quality 1.
const SCALE_MAX: u32 = 5000;

// The scaled entries, at most 255 × 5000 + 50, fit in a `u32`.
const _: () = assert!(255 * SCALE_MAX + 50 <= u32::MAX / 2);

impl QuantTable {
    /// Scales `base` (natural order) by `scale` percent, clamping every entry
    /// to 1..=255 as required for 8-bit baseline tables.
    pub(crate) fn new(base: &[u8; 64], scale: u32) -> Self {
        assert!(scale <= SCALE_MAX);
        let mut natural = [0u8; 64];
        for (dst, &b) in natural.iter_mut().zip(base.iter()) {
            let v = (u32::from(b) * scale + 50) / 100;
            *dst = v.clamp(1, 255) as u8;
        }
        let mut zigzag = [0u8; 64];
        for (dst, &n) in zigzag.iter_mut().zip(ZIGZAG.iter()) {
            *dst = natural[usize::from(n)];
        }
        // The DCT leaves coefficient (u, v) at storage index v * 8 + u and
        // scaled by AAN_SCALE[u] * AAN_SCALE[v] * 8.
        let mut recip = [0f32; 64];
        for (s, r) in recip.iter_mut().enumerate() {
            let (v, u) = (s / 8, s % 8);
            let divisor = f64::from(natural[u * 8 + v]) * AAN_SCALE[u] * AAN_SCALE[v] * 8.0;
            *r = (1.0 / divisor) as f32;
        }
        assert!(zigzag.iter().all(|&q| q >= 1));
        assert!(recip.iter().all(|&r| r.is_finite() && r > 0.0));
        Self { zigzag, recip }
    }
}
