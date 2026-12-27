//! Colour conversion between `Y'CbCr` (BT.601, limited range) and RGB.
//!
//! Decoding converts with 14-bit fixed-point coefficients and upsamples
//! chroma with the 9-3-3-1 bilinear kernel ("fancy upsampling"), the
//! conversion that reference decoders apply by default.
//!
//! The per-pixel helpers are `#[inline(always)]` so that the fixed-size
//! lane loops are inlined into one function and vectorised.
#![allow(clippy::inline_always)]

/// `255 / 219` (luma scale) in 14-bit fixed point.
pub(super) const Y_SCALE: i32 = 19_077;
/// `1.402 * 255 / 224` (Cr contribution to red).
pub(super) const V_TO_R: i32 = 26_149;
/// `0.344136 * 255 / 224` (Cb contribution to green).
pub(super) const U_TO_G: i32 = 6_419;
/// `0.714136 * 255 / 224` (Cr contribution to green).
pub(super) const V_TO_G: i32 = 13_320;
/// `1.772 * 255 / 224` (Cb contribution to blue).
pub(super) const U_TO_B: i32 = 33_050;
/// Offsets for the 16 / 128 biases, in the 6-bit fraction the products
/// below land in, including +32 for rounding.
pub(super) const R_OFFSET: i32 = -14_234;
pub(super) const G_OFFSET: i32 = 8_708;
pub(super) const B_OFFSET: i32 = -17_685;

#[inline]
fn mult_hi(v: i32, coeff: i32) -> i32 {
    (v * coeff) >> 8
}

/// Pixels converted per straight-line block (vectorises).
pub(super) const BLOCK_PX: usize = 16;

/// Horizontal interpolation of vertically blended chroma, including one
/// neighbour at each end. The largest rounded numerator is 4088.
#[inline(always)]
fn upsample_block(t: &[u16]) -> [u8; BLOCK_PX] {
    let window = &t[..BLOCK_PX / 2 + 2];
    let mut out = [0; BLOCK_PX];
    for (i, pair) in out.as_chunks_mut::<2>().0.iter_mut().enumerate() {
        let base = 3 * window[i + 1] + 8;
        pair[0] = ((base + window[i]) >> 4) as u8;
        pair[1] = ((base + window[i + 2]) >> 4) as u8;
    }
    out
}

/// Converts one block of pixels to separate R, G, B arrays.
#[inline(always)]
fn convert_block(
    y: &[u8; BLOCK_PX],
    u: &[u8; BLOCK_PX],
    v: &[u8; BLOCK_PX],
) -> [[u8; BLOCK_PX]; 3] {
    let mut rgb = [[0u8; BLOCK_PX]; 3];
    let clip = |v: i32| (v >> 6).clamp(0, 255) as u8;
    for i in 0..BLOCK_PX {
        let (yy, uu, vv) = (i32::from(y[i]), i32::from(u[i]), i32::from(v[i]));
        let luma = mult_hi(yy, Y_SCALE);
        rgb[0][i] = clip(luma + mult_hi(vv, V_TO_R) + R_OFFSET);
        rgb[1][i] = clip(luma - mult_hi(uu, U_TO_G) - mult_hi(vv, V_TO_G) + G_OFFSET);
        rgb[2][i] = clip(luma + mult_hi(uu, U_TO_B) + B_OFFSET);
    }
    rgb
}

/// The chroma rows blended into one output row: the row that covers it and
/// the next closest, weighted 3 to 1.
pub(crate) struct ChromaRows<'p> {
    pub u_near: &'p [u8],
    pub u_far: &'p [u8],
    pub v_near: &'p [u8],
    pub v_far: &'p [u8],
}

/// Converts rows to RGB(A), upsampling chroma.
pub(crate) struct RowConverter {
    /// `3 * near + far` per chroma sample, with one guard on either side
    /// that replicates the edge sample and room to read whole blocks.
    /// Unused lanes of the last block never reach the output.
    u_blend: Vec<u16>,
    v_blend: Vec<u16>,
    width_px: usize,
}

impl RowConverter {
    pub(crate) fn new(width_px: usize) -> Self {
        assert!(width_px > 0);
        let padded = width_px.div_ceil(2).next_multiple_of(BLOCK_PX / 2) + 2;
        Self {
            u_blend: vec![0; padded],
            v_blend: vec![0; padded],
            width_px,
        }
    }

    /// Converts one row to `N` (3 or 4) bytes per pixel, with the given
    /// alpha row (opaque when absent).
    pub(crate) fn convert<const N: usize>(
        &mut self,
        luma: &[u8],
        chroma: &ChromaRows<'_>,
        alpha: Option<&[u8]>,
        out: &mut [u8],
    ) {
        const { assert!(N == 3 || N == 4) };
        assert_eq!(luma.len(), self.width_px);
        assert_eq!(out.len(), self.width_px * N);
        assert!(alpha.is_none_or(|row| row.len() == self.width_px));
        blend_rows(chroma.u_near, chroma.u_far, &mut self.u_blend);
        blend_rows(chroma.v_near, chroma.v_far, &mut self.v_blend);
        let row = BlendedRow {
            luma,
            u: &self.u_blend,
            v: &self.v_blend,
            alpha,
        };
        #[cfg(target_arch = "aarch64")]
        {
            #[allow(unsafe_code)]
            // SAFETY: NEON is part of the baseline of every `aarch64`
            // target this crate builds for, and the kernel has no other
            // precondition.
            unsafe {
                super::yuv_neon::convert_row::<N>(&row, out);
            }
        }
        #[cfg(target_arch = "x86_64")]
        {
            if super::yuv_ssse3::available() {
                #[allow(unsafe_code)]
                // SAFETY: `available` has just confirmed SSSE3, the only
                // precondition of the kernel.
                unsafe {
                    super::yuv_ssse3::convert_row::<N>(&row, out);
                }
            } else {
                convert_row_portable::<N>(&row, out);
            }
        }
        #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
        convert_row_portable::<N>(&row, out);
    }
}

/// Inputs of one output row after vertical chroma interpolation.
pub(super) struct BlendedRow<'r> {
    pub luma: &'r [u8],
    pub u: &'r [u16],
    pub v: &'r [u16],
    pub alpha: Option<&'r [u8]>,
}

/// Vertical chroma interpolation with replicated guards at both ends.
fn blend_rows(near: &[u8], far: &[u8], out: &mut [u16]) {
    assert_eq!(near.len(), far.len());
    assert!(!near.is_empty() && out.len() >= near.len() + 2);
    for ((blend, &n), &f) in out[1..].iter_mut().zip(near).zip(far) {
        *blend = 3 * u16::from(n) + u16::from(f);
    }
    out[0] = out[1];
    out[near.len() + 1] = out[near.len()];
}

/// Packs full blocks directly. Only the final partial block needs padding.
#[cfg(any(test, not(target_arch = "aarch64")))]
fn convert_row_portable<const N: usize>(row: &BlendedRow<'_>, out: &mut [u8]) {
    let (pixels, rest) = out.as_chunks_mut::<N>();
    assert!(rest.is_empty() && pixels.len() == row.luma.len());
    for (i, block) in pixels.chunks_mut(BLOCK_PX).enumerate() {
        convert_partial_block::<N>(row, i * BLOCK_PX, block);
    }
}

/// Converts up to one block of pixels, starting at `x`.
#[inline(always)]
pub(super) fn convert_partial_block<const N: usize>(
    row: &BlendedRow<'_>,
    x: usize,
    out: &mut [[u8; N]],
) {
    assert!(out.len() <= BLOCK_PX);
    let mut luma = [0; BLOCK_PX];
    luma[..out.len()].copy_from_slice(&row.luma[x..][..out.len()]);
    let u = upsample_block(&row.u[x / 2..]);
    let v = upsample_block(&row.v[x / 2..]);
    let rgb = convert_block(&luma, &u, &v);
    for (i, px) in out.iter_mut().enumerate() {
        px[..3].copy_from_slice(&[rgb[0][i], rgb[1][i], rgb[2][i]]);
        if N == 4 {
            px[3] = row.alpha.map_or(255, |a| a[x + i]);
        }
    }
}

/// Luma of one RGB pixel, with 16-bit fixed-point BT.601 coefficients
/// (encoder side).
#[inline]
pub(crate) fn rgb_to_y(r: u8, g: u8, b: u8) -> u8 {
    // 0.257, 0.504, 0.098 (scaled by 219/255) in 16-bit fixed point.
    let v = 16_829 * i32::from(r)
        + 33_039 * i32::from(g)
        + 6_416 * i32::from(b)
        + (16 << 16)
        + (1 << 15);
    (v >> 16) as u8
}

/// Chroma from the sum of four pixels' R, G, B (each sum 0..=1020).
#[inline]
pub(crate) fn rgb4_to_uv(r: i32, g: i32, b: i32) -> (u8, u8) {
    // -0.148, -0.291, 0.439 and 0.439, -0.368, -0.071 (scaled by 224/255).
    let rounding = (128 << 18) + (1 << 17);
    let u = -9_714 * r - 19_070 * g + 28_784 * b + rounding;
    let v = 28_784 * r - 24_103 * g - 4_681 * b + rounding;
    ((u >> 18).clamp(0, 255) as u8, (v >> 18).clamp(0, 255) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn convert_one(y: u8, u: u8, v: u8) -> [u8; 3] {
        let rgb = convert_block(&[y; BLOCK_PX], &[u; BLOCK_PX], &[v; BLOCK_PX]);
        [rgb[0][0], rgb[1][0], rgb[2][0]]
    }

    #[test]
    fn greys_and_primaries() {
        assert_eq!(convert_one(16, 128, 128), [0, 0, 0]);
        assert_eq!(convert_one(235, 128, 128), [255, 255, 255]);
        let y = rgb_to_y(255, 0, 0);
        let (u, v) = rgb4_to_uv(1020, 0, 0);
        let [r, g, b] = convert_one(y, u, v);
        assert!(r > 250 && g < 5 && b < 5, "{r} {g} {b}");
        assert_eq!(rgb_to_y(0, 0, 0), 16);
        assert_eq!(rgb_to_y(255, 255, 255), 235);
    }

    fn noise(seed: u64, len: usize) -> Vec<u8> {
        let mut x = seed | 1;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 32) as u8
        };
        (0..len).map(|_| next()).collect()
    }

    fn check_row<const N: usize>(width_px: usize, seed: u64, with_alpha: bool) {
        let chroma_px = width_px.div_ceil(2);
        let planes: [Vec<u8>; 4] = core::array::from_fn(|i| noise(seed + 10 * i as u64, chroma_px));
        let (luma, alpha) = (noise(seed + 50, width_px), noise(seed + 60, width_px));
        let alpha = with_alpha.then_some(&alpha[..]);
        let chroma = ChromaRows {
            u_near: &planes[0],
            u_far: &planes[1],
            v_near: &planes[2],
            v_far: &planes[3],
        };
        let mut converter = RowConverter::new(width_px);
        let mut actual = vec![0; width_px * N];
        converter.convert::<N>(&luma, &chroma, alpha, &mut actual);
        let row = BlendedRow {
            luma: &luma,
            u: &converter.u_blend,
            v: &converter.v_blend,
            alpha,
        };
        let mut expected = vec![0; width_px * N];
        convert_row_portable::<N>(&row, &mut expected);
        assert!(
            actual == expected,
            "width {width_px} N {N} alpha {with_alpha}"
        );
    }

    /// The kernel in use matches the portable one at every tail length.
    #[test]
    fn row_kernels_agree() {
        for width_px in 1..=130 {
            let seed = width_px as u64 * 101;
            check_row::<3>(width_px, seed, false);
            check_row::<4>(width_px, seed, false);
            check_row::<4>(width_px, seed, true);
        }
    }
}
