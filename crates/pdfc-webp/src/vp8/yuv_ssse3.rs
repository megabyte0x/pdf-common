//! SSSE3 build of the conversion from `Y'CbCr` to RGB, sixteen pixels at
//! a time, as in the NEON build. The portable conversion of
//! [`super::yuv`] defines the results; tests compare the two.

use core::arch::x86_64::{
    __m128i, _mm_add_epi16, _mm_adds_epi16, _mm_mulhi_epu16, _mm_or_si128, _mm_packus_epi16,
    _mm_set1_epi8, _mm_set1_epi16, _mm_setr_epi8, _mm_setzero_si128, _mm_shuffle_epi8,
    _mm_slli_epi16, _mm_slli_si128, _mm_srai_epi16, _mm_srli_epi16, _mm_srli_si128, _mm_sub_epi16,
    _mm_unpackhi_epi8, _mm_unpackhi_epi16, _mm_unpacklo_epi8, _mm_unpacklo_epi16,
};

use super::yuv::{
    B_OFFSET, BLOCK_PX, BlendedRow, G_OFFSET, R_OFFSET, U_TO_B, U_TO_G, V_TO_G, V_TO_R, Y_SCALE,
    convert_partial_block,
};
use crate::x86::{load_u8x16, load_u16x8, store_u8x16};

/// Whether this CPU can run [`convert_row`].
pub(super) fn available() -> bool {
    std::is_x86_feature_detected!("ssse3")
}

/// Converts one row to `N` (3 or 4) bytes per pixel.
#[target_feature(enable = "ssse3")]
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
        let zero = _mm_setzero_si128();
        let low = convert_half(
            _mm_unpacklo_epi8(luma, zero),
            _mm_unpacklo_epi8(u, zero),
            _mm_unpacklo_epi8(v, zero),
        );
        let high = convert_half(
            _mm_unpackhi_epi8(luma, zero),
            _mm_unpackhi_epi8(u, zero),
            _mm_unpackhi_epi8(v, zero),
        );
        let rgb = [
            _mm_packus_epi16(low[0], high[0]),
            _mm_packus_epi16(low[1], high[1]),
            _mm_packus_epi16(low[2], high[2]),
        ];
        let alpha = match row.alpha {
            Some(alpha) => alpha[i * BLOCK_PX..]
                .first_chunk()
                .map_or(_mm_set1_epi8(-1), load_u8x16),
            None => _mm_set1_epi8(-1),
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
#[target_feature(enable = "ssse3")]
fn upsample(blend: &[u16]) -> __m128i {
    // One check for the three overlapping loads.
    let blend: &[u16] = &blend[..BLOCK_PX / 2 + 2];
    let load = |at: usize| match blend[at..].first_chunk() {
        Some(samples) => load_u16x8(samples),
        None => _mm_setzero_si128(),
    };
    let centre = load(1);
    // 3 * centre + 8; at most 3 * 1020 + 8, no overflow.
    let base = _mm_add_epi16(
        _mm_add_epi16(centre, _mm_slli_epi16::<1>(centre)),
        _mm_set1_epi16(8),
    );
    let even = _mm_srli_epi16::<4>(_mm_add_epi16(base, load(0)));
    let odd = _mm_srli_epi16::<4>(_mm_add_epi16(base, load(2)));
    // Both fit a byte: interleave as the two bytes of each 16-bit lane.
    _mm_or_si128(even, _mm_slli_epi16::<8>(odd))
}

/// Converts eight pixels, given as 16-bit lanes, to R, G and B in 16-bit
/// lanes clamped to 0..=255.
#[inline]
#[target_feature(enable = "ssse3")]
fn convert_half(y: __m128i, u: __m128i, v: __m128i) -> [__m128i; 3] {
    // `mulhi_epu16(x << 8, c)` is `(x * c) >> 8` for 8-bit `x`, 16-bit `c`.
    let product = |x: __m128i, coeff: i32| _mm_mulhi_epu16(x, _mm_set1_epi16(coeff as u16 as i16));
    const { assert!(Y_SCALE < 1 << 15 && V_TO_R < 1 << 15 && V_TO_G < 1 << 15) };
    // The blue factor exceeds 15 bits by a multiple of 256: that part is
    // an exact shift.
    const { assert!(U_TO_B > 1 << 15 && U_TO_B < (1 << 15) + (1 << 15)) };
    let (y8, u8, v8) = (
        _mm_slli_epi16::<8>(y),
        _mm_slli_epi16::<8>(u),
        _mm_slli_epi16::<8>(v),
    );
    let luma = product(y8, Y_SCALE);
    // The first sum may wrap; adding the offset wraps it back.
    let red = _mm_add_epi16(luma, product(v8, V_TO_R));
    let red = _mm_add_epi16(red, _mm_set1_epi16(R_OFFSET as i16));
    let green = _mm_sub_epi16(luma, product(u8, U_TO_G));
    let green = _mm_sub_epi16(green, product(v8, V_TO_G));
    let green = _mm_add_epi16(green, _mm_set1_epi16(G_OFFSET as i16));
    // The largest sum, 19002 + 32920 - 17685, exceeds 16 bits; saturating
    // the last addition is enough, as anything above 16383 is white.
    let blue = _mm_add_epi16(luma, _mm_set1_epi16(B_OFFSET as i16));
    let blue = _mm_add_epi16(blue, product(u8, U_TO_B - (1 << 15)));
    let blue = _mm_adds_epi16(blue, _mm_slli_epi16::<7>(u));
    // `packus` later clamps to 0..=255.
    [
        _mm_srai_epi16::<6>(red),
        _mm_srai_epi16::<6>(green),
        _mm_srai_epi16::<6>(blue),
    ]
}

/// Interleaves the channels of sixteen pixels.
#[inline]
#[target_feature(enable = "ssse3")]
fn store_pixels<const N: usize>(
    out: &mut [[u8; N]; BLOCK_PX],
    [r, g, b]: [__m128i; 3],
    alpha: __m128i,
) {
    let rg = (_mm_unpacklo_epi8(r, g), _mm_unpackhi_epi8(r, g));
    let ba = (_mm_unpacklo_epi8(b, alpha), _mm_unpackhi_epi8(b, alpha));
    // Four pixels of RGBA in each.
    let quads = [
        _mm_unpacklo_epi16(rg.0, ba.0),
        _mm_unpackhi_epi16(rg.0, ba.0),
        _mm_unpacklo_epi16(rg.1, ba.1),
        _mm_unpackhi_epi16(rg.1, ba.1),
    ];
    let to = out.as_flattened_mut();
    if N == 4 {
        for (chunk, quad) in to.as_chunks_mut::<16>().0.iter_mut().zip(quads) {
            store_u8x16(chunk, quad);
        }
        return;
    }
    // Drop every fourth byte: twelve bytes of RGB in the low lanes, zeros
    // above.
    let drop_alpha = _mm_setr_epi8(0, 1, 2, 4, 5, 6, 8, 9, 10, 12, 13, 14, -1, -1, -1, -1);
    let [a, b, c, d] = quads.map(|quad| _mm_shuffle_epi8(quad, drop_alpha));
    let packed = [
        _mm_or_si128(a, _mm_slli_si128::<12>(b)),
        _mm_or_si128(_mm_srli_si128::<4>(b), _mm_slli_si128::<8>(c)),
        _mm_or_si128(_mm_srli_si128::<8>(c), _mm_slli_si128::<4>(d)),
    ];
    for (chunk, vector) in to.as_chunks_mut::<16>().0.iter_mut().zip(packed) {
        store_u8x16(chunk, vector);
    }
}
