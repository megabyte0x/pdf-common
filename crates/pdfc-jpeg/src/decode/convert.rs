//! Colour conversion of one output row from component rows.
//!
//! YCbCr to RGB follows JFIF (T.871 §7) in 16-bit fixed point. CMYK to RGB
//! is the naive complement product (no colour management); Adobe files
//! store inverted CMYK, which the `inverted` flag accounts for.

/// `round(x * 2^16)` for the JFIF YCbCr-to-RGB coefficients.
const CR_TO_R: i32 = 91_881; // 1.402
const CB_TO_G: i32 = 22_554; // 0.344136
const CR_TO_G: i32 = 46_802; // 0.714136
const CB_TO_B: i32 = 116_130; // 1.772
const HALF: i32 = 1 << 15;

#[inline(always)]
fn clamp(value: i32) -> u8 {
    value.clamp(0, 255) as u8
}

/// One YCbCr sample to RGB.
#[inline(always)]
pub(crate) fn ycc_to_rgb(y: u8, cb: u8, cr: u8) -> [u8; 3] {
    let (y, cb, cr) = (i32::from(y), i32::from(cb) - 128, i32::from(cr) - 128);
    [
        clamp(y + ((CR_TO_R * cr + HALF) >> 16)),
        clamp(y + ((-CB_TO_G * cb - CR_TO_G * cr + HALF) >> 16)),
        clamp(y + ((CB_TO_B * cb + HALF) >> 16)),
    ]
}

/// YCbCr rows to RGB (`N` = 3) or RGBA (`N` = 4) pixels.
#[inline(always)]
pub(crate) fn ycc_row<const N: usize>(y: &[u8], cb: &[u8], cr: &[u8], out: &mut [u8]) {
    assert!(N == 3 || N == 4);
    let width = out.len() / N;
    assert!(y.len() >= width && cb.len() >= width && cr.len() >= width);
    let pixels = out.as_chunks_mut::<N>().0;
    for (((px, &y), &cb), &cr) in pixels.iter_mut().zip(y).zip(cb).zip(cr) {
        let [r, g, b] = ycc_to_rgb(y, cb, cr);
        px[0] = r;
        px[1] = g;
        px[2] = b;
        if N == 4 {
            px[N - 1] = 255;
        }
    }
}

/// Three planes interleaved as RGB or RGBA.
#[inline(always)]
pub(crate) fn interleave_row<const N: usize>(a: &[u8], b: &[u8], c: &[u8], out: &mut [u8]) {
    assert!(N == 3 || N == 4);
    let pixels = out.as_chunks_mut::<N>().0;
    for (((px, &a), &b), &c) in pixels.iter_mut().zip(a).zip(b).zip(c) {
        px[0] = a;
        px[1] = b;
        px[2] = c;
        if N == 4 {
            px[N - 1] = 255;
        }
    }
}

/// A grey row replicated into RGB or RGBA.
#[inline(always)]
pub(crate) fn gray_row<const N: usize>(gray: &[u8], out: &mut [u8]) {
    assert!(N == 3 || N == 4);
    let pixels = out.as_chunks_mut::<N>().0;
    for (px, &g) in pixels.iter_mut().zip(gray) {
        px[0] = g;
        px[1] = g;
        px[2] = g;
        if N == 4 {
            px[N - 1] = 255;
        }
    }
}

/// BT.601 luma of an RGB sample.
#[inline(always)]
pub(crate) fn luma(r: u8, g: u8, b: u8) -> u8 {
    ((77 * u32::from(r) + 150 * u32::from(g) + 29 * u32::from(b) + 128) >> 8) as u8
}

/// `a * b / 255`, rounded.
#[inline(always)]
fn mul_255(a: u8, b: u8) -> u8 {
    let t = u32::from(a) * u32::from(b) + 128;
    ((t + (t >> 8)) >> 8) as u8
}

/// A stored CMYK sample (after any YCCK step) to RGB.
#[inline(always)]
pub(crate) fn cmyk_to_rgb(cmyk: [u8; 4], inverted: bool) -> [u8; 3] {
    let [c, m, y, k] = if inverted {
        cmyk
    } else {
        cmyk.map(|v| 255 - v)
    };
    [mul_255(c, k), mul_255(m, k), mul_255(y, k)]
}

/// The stored CMYK value of a YCCK pixel.
#[inline(always)]
pub(crate) fn ycck_to_cmyk([y, cb, cr, k]: [u8; 4]) -> [u8; 4] {
    let [c, m, ye] = ycc_to_rgb(y, cb, cr);
    [c, m, ye, k]
}

/// Four component rows to pixels of `N` bytes, each made by `pixel`.
#[inline(always)]
pub(crate) fn four_rows<const N: usize>(
    rows: [&[u8]; 4],
    out: &mut [u8],
    pixel: impl Fn([u8; 4]) -> [u8; N],
) {
    let [a, b, c, k] = rows;
    let pixels = out.as_chunks_mut::<N>().0;
    assert!(a.len() >= pixels.len() && b.len() >= pixels.len());
    assert!(c.len() >= pixels.len() && k.len() >= pixels.len());
    for ((((px, &a), &b), &c), &k) in pixels.iter_mut().zip(a).zip(b).zip(c).zip(k) {
        *px = pixel([a, b, c, k]);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn ycc_matches_the_jfif_equations() {
        for (y, cb, cr) in [
            (0u8, 0u8, 0u8),
            (255, 255, 255),
            (128, 128, 128),
            (76, 85, 255),
            (29, 255, 107),
        ] {
            let ours = ycc_to_rgb(y, cb, cr);
            let (yf, cbf, crf) = (f64::from(y), f64::from(cb) - 128.0, f64::from(cr) - 128.0);
            let exact = [
                yf + 1.402 * crf,
                yf - 0.344_136 * cbf - 0.714_136 * crf,
                yf + 1.772 * cbf,
            ];
            for (o, e) in ours.iter().zip(exact) {
                assert!((f64::from(*o) - e.round().clamp(0.0, 255.0)).abs() <= 1.0);
            }
        }
    }

    #[test]
    fn cmyk_products() {
        assert_eq!(cmyk_to_rgb([255, 255, 255, 255], true), [255, 255, 255]);
        assert_eq!(cmyk_to_rgb([0, 0, 0, 0], false), [255, 255, 255]);
        assert_eq!(cmyk_to_rgb([0, 128, 255, 255], true), [0, 128, 255]);
        for a in 0..=255u8 {
            for b in [0u8, 1, 127, 128, 254, 255] {
                let exact = (f64::from(a) * f64::from(b) / 255.0).round() as u8;
                assert_eq!(mul_255(a, b), exact, "{a}*{b}");
            }
        }
    }
}
