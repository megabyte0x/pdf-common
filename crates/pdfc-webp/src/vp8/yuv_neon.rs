//! NEON build of the conversion from `Y'CbCr` to RGB. The portable
//! conversion of [`super::yuv`] defines the results; tests compare the two.

use core::arch::aarch64::{
    int16x8_t, uint8x8_t, uint8x16_t, uint8x16x3_t, uint8x16x4_t, uint16x8_t, vaddq_s16, vaddq_u16,
    vcombine_u8, vdupq_n_s16, vdupq_n_u8, vdupq_n_u16, vget_high_u8, vget_low_u8, vmlaq_n_u16,
    vqaddq_s16, vqdmulhq_n_s16, vqshrun_n_s16, vreinterpretq_s16_u16, vshll_n_u8, vshrn_n_u16,
    vst3q_u8, vst4q_u8, vsubq_s16, vzip1_u8, vzip2_u8,
};

use super::yuv::{
    B_OFFSET, BLOCK_PX, BlendedRow, G_OFFSET, R_OFFSET, U_TO_B, U_TO_G, V_TO_G, V_TO_R, Y_SCALE,
    convert_partial_block,
};
use crate::neon::{load_u8x16, load_u16x8};

/// Converts one row to `N` (3 or 4) bytes per pixel.
#[target_feature(enable = "neon")]
pub(super) fn convert_row<const N: usize>(row: &BlendedRow<'_>, out: &mut [u8]) {
    const { assert!(N == 3 || N == 4) };
    let (pixels, rest) = out.as_chunks_mut::<N>();
    assert_eq!(rest.len(), 0);
    assert_eq!(pixels.len(), row.luma.len());
    let (blocks, tail) = pixels.as_chunks_mut::<BLOCK_PX>();
    let tail_x = blocks.len() * BLOCK_PX;
    for (i, (block, luma)) in blocks.iter_mut().zip(row.luma.as_chunks().0).enumerate() {
        let u = upsample(&row.u[i * (BLOCK_PX / 2)..]);
        let v = upsample(&row.v[i * (BLOCK_PX / 2)..]);
        let luma = load_u8x16(luma);
        let low = convert_half(vget_low_u8(luma), vget_low_u8(u), vget_low_u8(v));
        let high = convert_half(vget_high_u8(luma), vget_high_u8(u), vget_high_u8(v));
        let rgb = [
            vcombine_u8(low[0], high[0]),
            vcombine_u8(low[1], high[1]),
            vcombine_u8(low[2], high[2]),
        ];
        let alpha = match row.alpha {
            Some(alpha) => alpha[i * BLOCK_PX..]
                .first_chunk()
                .map_or(vdupq_n_u8(255), |bytes| load_u8x16(bytes)),
            None => vdupq_n_u8(255),
        };
        store_pixels(block, rgb, alpha);
    }
    if !tail.is_empty() {
        convert_partial_block::<N>(row, tail_x, tail);
    }
}

/// Horizontal interpolation of eight vertically blended chroma samples;
/// `blend` starts with the sample before them.
#[inline]
#[target_feature(enable = "neon")]
fn upsample(blend: &[u16]) -> uint8x16_t {
    // One check for the three overlapping loads.
    let blend: &[u16] = &blend[..BLOCK_PX / 2 + 2];
    let load = |at: usize| match blend[at..].first_chunk() {
        Some(samples) => load_u16x8(samples),
        None => vdupq_n_u16(0),
    };
    let base: uint16x8_t = vmlaq_n_u16(vdupq_n_u16(8), load(1), 3);
    let even = vshrn_n_u16::<4>(vaddq_u16(base, load(0)));
    let odd = vshrn_n_u16::<4>(vaddq_u16(base, load(2)));
    vcombine_u8(vzip1_u8(even, odd), vzip2_u8(even, odd))
}

/// Converts eight pixels to R, G and B.
#[inline]
#[target_feature(enable = "neon")]
fn convert_half(y: uint8x8_t, u: uint8x8_t, v: uint8x8_t) -> [uint8x8_t; 3] {
    // `vqdmulh(x << 7, c)` is `(x * c) >> 8` for 8-bit `x`.
    let scaled = |x: uint8x8_t| vreinterpretq_s16_u16(vshll_n_u8::<7>(x));
    let product = |x: int16x8_t, coeff: i32| vqdmulhq_n_s16(x, coeff as i16);
    const { assert!(Y_SCALE < 1 << 15 && V_TO_R < 1 << 15 && V_TO_G < 1 << 15) };
    // The blue factor exceeds 15 bits by a multiple of 256: that part is
    // an exact shift.
    const { assert!(U_TO_B > 1 << 15 && U_TO_B < (1 << 15) + (1 << 15)) };
    let (y, u, v) = (scaled(y), scaled(u), scaled(v));
    let luma = product(y, Y_SCALE);
    // The first sum may wrap; adding the offset wraps it back.
    let red = vaddq_s16(luma, product(v, V_TO_R));
    let red = vaddq_s16(red, vdupq_n_s16(R_OFFSET as i16));
    let green = vsubq_s16(luma, product(u, U_TO_G));
    let green = vsubq_s16(green, product(v, V_TO_G));
    let green = vaddq_s16(green, vdupq_n_s16(G_OFFSET as i16));
    // The largest sum, 19002 + 32920 - 17685, exceeds 16 bits; saturating
    // the last addition is enough, as anything above 16383 is white.
    let blue = vaddq_s16(luma, vdupq_n_s16(B_OFFSET as i16));
    let blue = vaddq_s16(blue, product(u, U_TO_B - (1 << 15)));
    let blue = vqaddq_s16(blue, u);
    [
        vqshrun_n_s16::<6>(red),
        vqshrun_n_s16::<6>(green),
        vqshrun_n_s16::<6>(blue),
    ]
}

/// Interleaves the channels of sixteen pixels.
#[inline]
#[target_feature(enable = "neon")]
#[allow(unsafe_code)]
fn store_pixels<const N: usize>(
    out: &mut [[u8; N]; BLOCK_PX],
    [r, g, b]: [uint8x16_t; 3],
    alpha: uint8x16_t,
) {
    let to = out.as_flattened_mut();
    assert_eq!(to.len(), BLOCK_PX * N);
    if N == 3 {
        // SAFETY: the assertion above leaves 48 writable bytes at `to`.
        unsafe { vst3q_u8(to.as_mut_ptr(), uint8x16x3_t(r, g, b)) }
    } else {
        assert_eq!(N, 4);
        // SAFETY: the assertions above leave 64 writable bytes at `to`.
        unsafe { vst4q_u8(to.as_mut_ptr(), uint8x16x4_t(r, g, b, alpha)) }
    }
}
