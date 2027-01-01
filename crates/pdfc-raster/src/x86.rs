//! AVX2 builds of the source-over and integer blend kernels in
//! [`crate::composite`], for x86-64 CPUs that have AVX2 (checked at run
//! time by the callers).
//!
//! Every function computes exactly what its portable counterpart computes
//! for pixels that keep the [`crate::Pixmap`] invariant (no component
//! above the alpha): the same `round(x / 255)` and the same wrapping
//! 16-bit arithmetic. Tests compare the two on every mode and length.
//!
//! Pixels stay interleaved: eight pixels fill a 256-bit vector, and each
//! half widens to 16-bit lanes holding `r, g, b, a` of four pixels. Loads
//! and stores go through references to fixed-size arrays, so no pointer
//! arithmetic is needed.

use core::arch::x86_64::{
    __m128i, __m256, __m256i, _CMP_GE_OQ, _CMP_GT_OQ, _CMP_LE_OQ, _CMP_LT_OQ, _MM_HINT_T0,
    _mm_loadl_epi64, _mm_prefetch, _mm256_add_epi8, _mm256_add_epi16, _mm256_add_epi32,
    _mm256_add_ps, _mm256_and_ps, _mm256_and_si256, _mm256_blend_epi16, _mm256_blendv_epi8,
    _mm256_blendv_ps, _mm256_cmp_ps, _mm256_cmpgt_epi16, _mm256_cvtepi32_ps, _mm256_cvtepu8_epi32,
    _mm256_cvtps_epi32, _mm256_div_ps, _mm256_i32gather_epi32, _mm256_loadu_si256,
    _mm256_max_epu16, _mm256_max_ps, _mm256_min_epu16, _mm256_min_ps, _mm256_mul_ps,
    _mm256_mulhi_epu16, _mm256_mullo_epi16, _mm256_mullo_epi32, _mm256_or_si256,
    _mm256_packus_epi16, _mm256_set1_epi8, _mm256_set1_epi16, _mm256_set1_epi32, _mm256_set1_ps,
    _mm256_setr_epi8, _mm256_setzero_ps, _mm256_setzero_si256, _mm256_shuffle_epi8,
    _mm256_slli_epi32, _mm256_sqrt_ps, _mm256_srai_epi32, _mm256_srli_epi16, _mm256_srli_epi32,
    _mm256_storeu_si256, _mm256_sub_epi16, _mm256_sub_epi32, _mm256_sub_ps, _mm256_testz_si256,
    _mm256_unpackhi_epi8, _mm256_unpackhi_epi32, _mm256_unpacklo_epi8, _mm256_unpacklo_epi32,
    _mm256_xor_si256,
};

use crate::blend::{BlendMode, Cov};

/// A premultiplied RGBA pixel.
type Px = [u8; 4];

/// Pixels in one 256-bit vector.
const LANES: usize = 8;

#[inline]
#[target_feature(enable = "avx2")]
fn load(px: &[Px; LANES]) -> __m256i {
    // SAFETY: `px` is 32 readable bytes, and `_mm256_loadu_si256` needs no
    // alignment.
    #[allow(unsafe_code)]
    unsafe {
        _mm256_loadu_si256(px.as_ptr().cast())
    }
}

#[inline]
#[target_feature(enable = "avx2")]
fn store(px: &mut [Px; LANES], v: __m256i) {
    // SAFETY: `px` is 32 writable bytes, and `_mm256_storeu_si256` needs no
    // alignment.
    #[allow(unsafe_code)]
    unsafe {
        _mm256_storeu_si256(px.as_mut_ptr().cast(), v);
    }
}

/// Eight coverage bytes, each spread over the four bytes of its pixel.
#[inline]
#[target_feature(enable = "avx2")]
fn spread(cov: &[u8; LANES]) -> __m256i {
    // SAFETY: `cov` is 8 readable bytes, which `_mm_loadl_epi64` reads
    // without alignment.
    #[allow(unsafe_code)]
    let low: __m128i = unsafe { _mm_loadl_epi64(cov.as_ptr().cast()) };
    let words = _mm256_cvtepu8_epi32(low);
    _mm256_shuffle_epi8(words, spread_control(0))
}

/// Shuffle control copying byte `4·i + k` of each pixel `i` to all four of
/// its bytes, in both 128-bit halves.
#[inline]
#[target_feature(enable = "avx2")]
fn spread_control(k: i8) -> __m256i {
    _mm256_setr_epi8(
        k,
        k,
        k,
        k,
        4 + k,
        4 + k,
        4 + k,
        4 + k,
        8 + k,
        8 + k,
        8 + k,
        8 + k,
        12 + k,
        12 + k,
        12 + k,
        12 + k,
        k,
        k,
        k,
        k,
        4 + k,
        4 + k,
        4 + k,
        4 + k,
        8 + k,
        8 + k,
        8 + k,
        8 + k,
        12 + k,
        12 + k,
        12 + k,
        12 + k,
    )
}

/// `round(x / 255)` in 16-bit lanes for `x <= 255 · 255`. The portable
/// `div255_u16` computes `(t + (t >> 8)) >> 8` with `t = x + 128`; for
/// `t = 256q + r < 2¹⁶` both that and `(t · 257) >> 16` are
/// `q + ⌊(q + r) / 256⌋` (the extra `r / 256 < 1` cannot reach the next
/// multiple of 256), so the high half of one multiply gives the same value.
#[inline]
#[target_feature(enable = "avx2")]
fn div255(x: __m256i) -> __m256i {
    let t = _mm256_add_epi16(x, _mm256_set1_epi16(128));
    _mm256_mulhi_epu16(t, _mm256_set1_epi16(257))
}

/// `round(a · b / 255)` per byte.
#[inline]
#[target_feature(enable = "avx2")]
fn mul_div255(a: __m256i, b: __m256i) -> __m256i {
    let zero = _mm256_setzero_si256();
    let low = _mm256_mullo_epi16(_mm256_unpacklo_epi8(a, zero), _mm256_unpacklo_epi8(b, zero));
    let high = _mm256_mullo_epi16(_mm256_unpackhi_epi8(a, zero), _mm256_unpackhi_epi8(b, zero));
    _mm256_packus_epi16(div255(low), div255(high))
}

/// `s + d·(1 − αs)` on eight pixels.
#[inline]
#[target_feature(enable = "avx2")]
fn over(s: __m256i, d: __m256i) -> __m256i {
    let alpha = _mm256_shuffle_epi8(s, spread_control(3));
    let inverse = _mm256_xor_si256(alpha, _mm256_set1_epi8(-1));
    _mm256_add_epi8(s, mul_div255(d, inverse))
}

/// Source-over of a row; returns how many leading pixels were composited.
#[target_feature(enable = "avx2")]
pub(crate) fn over_row(dst: &mut [Px], src: &[Px], cov: Cov<'_>) -> usize {
    assert_eq!(dst.len(), src.len());
    if let Cov::Row(row) = cov {
        assert_eq!(dst.len(), row.len());
    }
    let (blocks, _) = dst.as_chunks_mut::<LANES>();
    let sources = src.as_chunks::<LANES>().0;
    match cov {
        Cov::Const(255) => {
            for (d, s) in blocks.iter_mut().zip(sources) {
                fetch_ahead(s);
                let s = load(s);
                // Layers are often partly empty: leave their backdrop alone.
                if _mm256_testz_si256(s, s) == 1 {
                    continue;
                }
                fetch_ahead(d);
                store(d, over(s, load(d)));
            }
        }
        Cov::Const(c) => {
            let c = _mm256_set1_epi8(c as i8);
            for (d, s) in blocks.iter_mut().zip(sources) {
                fetch_ahead(s);
                fetch_ahead(d);
                store(d, over(mul_div255(load(s), c), load(d)));
            }
        }
        Cov::Row(row) => {
            let coverage = row.as_chunks::<LANES>().0;
            for ((d, s), c) in blocks.iter_mut().zip(sources).zip(coverage) {
                if *c == [0; LANES] {
                    continue;
                }
                fetch_ahead(s);
                fetch_ahead(d);
                store(d, over(mul_div255(load(s), spread(c)), load(d)));
            }
        }
    }
    blocks.len() * LANES
}

/// Source-over of `src`, already scaled by coverage, over every pixel;
/// returns how many leading pixels were composited.
#[target_feature(enable = "avx2")]
pub(crate) fn over_const(dst: &mut [Px], src: Px) -> usize {
    let s = _mm256_set1_epi32(i32::from_le_bytes(src));
    let inverse = _mm256_set1_epi8((255 - src[3]) as i8);
    let (blocks, _) = dst.as_chunks_mut::<LANES>();
    for d in blocks.iter_mut() {
        store(d, _mm256_add_epi8(s, mul_div255(load(d), inverse)));
    }
    blocks.len() * LANES
}

/// Source-over of a solid colour through a coverage row; returns how many
/// leading pixels were composited.
#[target_feature(enable = "avx2")]
pub(crate) fn over_solid_row(dst: &mut [Px], src: Px, row: &[u8]) -> usize {
    assert_eq!(dst.len(), row.len());
    let s = _mm256_set1_epi32(i32::from_le_bytes(src));
    let (blocks, _) = dst.as_chunks_mut::<LANES>();
    for (d, c) in blocks.iter_mut().zip(row.as_chunks::<LANES>().0) {
        if *c == [0; LANES] {
            continue;
        }
        store(d, over(mul_div255(s, spread(c)), load(d)));
    }
    blocks.len() * LANES
}

/// How far ahead of the block at work [`fetch_ahead`] asks for memory.
/// Half of it and twice as much are as good or slower; the room this takes
/// in the first cache, twice as much with two rows, is small.
const AHEAD_BYTES: usize = 1024;
const _: () = assert!(AHEAD_BYTES.is_multiple_of(size_of::<[Px; LANES]>()));

/// Asks for the memory [`AHEAD_BYTES`] after `block`. The blend modes work
/// so long on a block that the processor's look-ahead covers only the next
/// few, and on pictures larger than the cache it then waits for each one.
#[inline]
fn fetch_ahead(block: &[Px; LANES]) {
    let ahead = block.as_ptr().wrapping_byte_add(AHEAD_BYTES);
    #[allow(unsafe_code)]
    // SAFETY: a prefetch is a hint. It changes nothing a program can see
    // and does not fault, whatever the address. SSE is part of x86-64.
    unsafe {
        _mm_prefetch::<_MM_HINT_T0>(ahead.cast());
    }
}

/// Half a block widened to 16-bit lanes: `[s, αs, d, αd]`, each holding
/// `r, g, b, a` of four pixels (the alpha vectors repeat each pixel's
/// alpha in all four of its lanes).
type Wide = [__m256i; 4];

/// Blends a row with an integer separable mode; returns how many leading
/// pixels were blended, or 0 for a mode without a kernel here.
#[target_feature(enable = "avx2")]
pub(crate) fn blend_row(
    dst: &mut [Px],
    pixels: Option<&[Px]>,
    solid: Px,
    cov: Cov<'_>,
    mode: BlendMode,
) -> usize {
    assert!(pixels.is_none_or(|p| p.len() == dst.len()));
    if let Cov::Row(row) = cov {
        assert_eq!(row.len(), dst.len());
    }
    // The first six give the union αs + αd − αs·αd in the alpha lanes by
    // themselves (see `own_alpha`); the last two need it computed.
    match mode {
        BlendMode::Multiply => blend_bytes(dst, pixels, solid, cov, true, |w| multiply(w)),
        BlendMode::Screen => blend_bytes(dst, pixels, solid, cov, true, |w| screen(w)),
        BlendMode::Overlay => blend_bytes(dst, pixels, solid, cov, true, |[s, sa, d, da]| {
            hard_light([d, da, s, sa])
        }),
        BlendMode::HardLight => blend_bytes(dst, pixels, solid, cov, true, |w| hard_light(w)),
        BlendMode::Darken => blend_bytes(dst, pixels, solid, cov, true, |w| darken(w)),
        BlendMode::Lighten => blend_bytes(dst, pixels, solid, cov, true, |w| lighten(w)),
        BlendMode::Difference => blend_bytes(dst, pixels, solid, cov, false, |w| difference(w)),
        BlendMode::Exclusion => blend_bytes(dst, pixels, solid, cov, false, |w| exclusion(w)),
        BlendMode::ColorDodge => {
            blend_straight(dst, pixels, solid, cov, |cs, cb| color_dodge(cs, cb))
        }
        BlendMode::ColorBurn => {
            blend_straight(dst, pixels, solid, cov, |cs, cb| color_burn(cs, cb))
        }
        BlendMode::SoftLight => {
            blend_straight(dst, pixels, solid, cov, |cs, cb| soft_light(cs, cb))
        }
        BlendMode::Hue => blend_colors(dst, pixels, solid, cov, |b, s, k| {
            set_lum(set_sat(s, sat(b)), lum(b), k)
        }),
        BlendMode::Saturation => blend_colors(dst, pixels, solid, cov, |b, s, k| {
            set_lum(set_sat(b, sat(s)), lum(b), k)
        }),
        BlendMode::Color => blend_colors(dst, pixels, solid, cov, |b, s, k| set_lum(s, lum(b), k)),
        BlendMode::Luminosity => {
            blend_colors(dst, pixels, solid, cov, |b, s, k| set_lum(b, lum(s), k))
        }
        BlendMode::Normal => 0,
    }
}

/// Runs an integer mode over whole blocks of eight pixels; `op` gives the
/// colour lanes of the result, and its alpha lanes too when `own_alpha`
/// is set (otherwise they are replaced by the union).
///
/// Applied to the alpha lanes (`s = αs`, `d = αd`), Multiply, `HardLight` and
/// Overlay give `round((255αs + 255αd − αs·αd) / 255)`; as `255` is odd,
/// `αs·αd / 255` is never a half, so that is `αs + αd − round(αs·αd / 255)`,
/// the union, exactly. Screen, Darken and Lighten give the union as
/// written. Difference and Exclusion subtract the product twice.
#[inline]
#[target_feature(enable = "avx2")]
fn blend_bytes(
    dst: &mut [Px],
    pixels: Option<&[Px]>,
    solid: Px,
    cov: Cov<'_>,
    own_alpha: bool,
    op: impl Fn(Wide) -> __m256i,
) -> usize {
    let (blocks, tail) = dst.as_chunks_mut::<LANES>();
    let done = blocks.len() * LANES;
    let solid_px = solid;
    let solid = _mm256_set1_epi32(i32::from_le_bytes(solid));
    let scaled = !matches!(cov, Cov::Const(255));
    let block = |d: &mut [Px; LANES], s: __m256i, c: __m256i| {
        fetch_ahead(d);
        store(d, blend_block(s, load(d), c, (scaled, own_alpha), &op));
    };
    // The portable code skips blocks without coverage too; blending them
    // would give the same bytes.
    match (pixels, cov) {
        (Some(pixels), Cov::Const(c)) => {
            let c = _mm256_set1_epi8(c as i8);
            for (d, s) in blocks.iter_mut().zip(pixels.as_chunks::<LANES>().0) {
                fetch_ahead(s);
                block(d, load(s), c);
            }
        }
        (Some(pixels), Cov::Row(row)) => {
            let sources = pixels.as_chunks::<LANES>().0;
            for ((d, s), c) in blocks.iter_mut().zip(sources).zip(row.as_chunks().0) {
                if *c != [0; LANES] {
                    fetch_ahead(s);
                    block(d, load(s), spread(c));
                }
            }
        }
        (None, Cov::Const(c)) => {
            let c = _mm256_set1_epi8(c as i8);
            for d in blocks.iter_mut() {
                block(d, solid, c);
            }
        }
        (None, Cov::Row(row)) => {
            for (d, c) in blocks.iter_mut().zip(row.as_chunks().0) {
                if *c != [0; LANES] {
                    block(d, solid, spread(c));
                }
            }
        }
    }
    // The last few pixels go through one block padded with transparent
    // pixels and no coverage; each lane is computed on its own, so the
    // padding changes nothing.
    let n = tail.len();
    if n > 0 {
        let mut d = [[0u8; 4]; LANES];
        d[..n].copy_from_slice(tail);
        let mut s = [solid_px; LANES];
        if let Some(pixels) = pixels {
            s = [[0; 4]; LANES];
            s[..n].copy_from_slice(&pixels[done..]);
        }
        let mut c = [0u8; LANES];
        match cov {
            Cov::Const(k) => c[..n].fill(k),
            Cov::Row(row) => c[..n].copy_from_slice(&row[done..]),
        }
        block(&mut d, load(&s), spread(&c));
        tail.copy_from_slice(&d[..n]);
    }
    done + n
}

/// One block: widens, clamps colour to alpha, scales the source by
/// coverage, applies `op` and the alpha union, and narrows again.
#[inline]
#[target_feature(enable = "avx2")]
fn blend_block(
    s: __m256i,
    d: __m256i,
    c: __m256i,
    (scaled, own_alpha): (bool, bool),
    op: &impl Fn(Wide) -> __m256i,
) -> __m256i {
    let zero = _mm256_setzero_si256();
    let half = |s: __m256i, d: __m256i, c: __m256i| {
        let alpha = spread_alpha_words();
        let sa = _mm256_shuffle_epi8(s, alpha);
        let s = _mm256_min_epu16(s, sa);
        let (s, sa) = if scaled {
            let s = div255(_mm256_mullo_epi16(s, c));
            (s, _mm256_shuffle_epi8(s, alpha))
        } else {
            (s, sa)
        };
        let da = _mm256_shuffle_epi8(d, alpha);
        let d = _mm256_min_epu16(d, da);
        let colour = op([s, sa, d, da]);
        // Every mode here composites alpha as the union αs + αd − αs·αd.
        let out = if own_alpha {
            colour
        } else {
            let union =
                _mm256_sub_epi16(_mm256_add_epi16(sa, da), div255(_mm256_mullo_epi16(sa, da)));
            _mm256_blend_epi16::<0b1000_1000>(colour, union)
        };
        // The portable code keeps the low byte of each 16-bit result.
        _mm256_and_si256(out, _mm256_set1_epi16(0xff))
    };
    let low = half(
        _mm256_unpacklo_epi8(s, zero),
        _mm256_unpacklo_epi8(d, zero),
        _mm256_unpacklo_epi8(c, zero),
    );
    let high = half(
        _mm256_unpackhi_epi8(s, zero),
        _mm256_unpackhi_epi8(d, zero),
        _mm256_unpackhi_epi8(c, zero),
    );
    _mm256_packus_epi16(low, high)
}

/// Shuffle control copying each pixel's 16-bit alpha to its four lanes.
#[inline]
#[target_feature(enable = "avx2")]
fn spread_alpha_words() -> __m256i {
    _mm256_setr_epi8(
        6, 7, 6, 7, 6, 7, 6, 7, 14, 15, 14, 15, 14, 15, 14, 15, 6, 7, 6, 7, 6, 7, 6, 7, 14, 15, 14,
        15, 14, 15, 14, 15,
    )
}

/// `s(255 − αd) + d(255 − αs)`.
#[inline]
#[target_feature(enable = "avx2")]
fn uncovered([s, sa, d, da]: Wide) -> __m256i {
    let full = _mm256_set1_epi16(255);
    _mm256_add_epi16(
        _mm256_mullo_epi16(s, _mm256_sub_epi16(full, da)),
        _mm256_mullo_epi16(d, _mm256_sub_epi16(full, sa)),
    )
}

#[inline]
#[target_feature(enable = "avx2")]
fn multiply(w: Wide) -> __m256i {
    let [s, _, d, _] = w;
    div255(_mm256_add_epi16(uncovered(w), _mm256_mullo_epi16(s, d)))
}

/// See `hard_light_u16` in the portable code.
#[inline]
#[target_feature(enable = "avx2")]
fn hard_light(w: Wide) -> __m256i {
    let [s, sa, d, da] = w;
    let low = _mm256_add_epi16(_mm256_mullo_epi16(s, d), _mm256_mullo_epi16(s, d));
    let rest = _mm256_mullo_epi16(_mm256_sub_epi16(da, d), _mm256_sub_epi16(sa, s));
    let high = _mm256_sub_epi16(_mm256_mullo_epi16(sa, da), _mm256_add_epi16(rest, rest));
    // 2s > αs, on values below 2⁹ (so the signed compare is exact).
    let is_high = _mm256_cmpgt_epi16(_mm256_add_epi16(s, s), sa);
    let term = _mm256_blendv_epi8(low, high, is_high);
    div255(_mm256_add_epi16(uncovered(w), term))
}

#[inline]
#[target_feature(enable = "avx2")]
fn screen([s, _, d, _]: Wide) -> __m256i {
    _mm256_sub_epi16(_mm256_add_epi16(s, d), div255(_mm256_mullo_epi16(s, d)))
}

#[inline]
#[target_feature(enable = "avx2")]
fn exclusion([s, _, d, _]: Wide) -> __m256i {
    let m = div255(_mm256_mullo_epi16(s, d));
    _mm256_sub_epi16(_mm256_add_epi16(s, d), _mm256_add_epi16(m, m))
}

#[inline]
#[target_feature(enable = "avx2")]
fn darken([s, sa, d, da]: Wide) -> __m256i {
    let most = _mm256_max_epu16(_mm256_mullo_epi16(s, da), _mm256_mullo_epi16(d, sa));
    _mm256_sub_epi16(_mm256_add_epi16(s, d), div255(most))
}

#[inline]
#[target_feature(enable = "avx2")]
fn lighten([s, sa, d, da]: Wide) -> __m256i {
    let least = _mm256_min_epu16(_mm256_mullo_epi16(s, da), _mm256_mullo_epi16(d, sa));
    _mm256_sub_epi16(_mm256_add_epi16(s, d), div255(least))
}

#[inline]
#[target_feature(enable = "avx2")]
fn difference([s, sa, d, da]: Wide) -> __m256i {
    let least = _mm256_min_epu16(_mm256_mullo_epi16(s, da), _mm256_mullo_epi16(d, sa));
    let m = div255(least);
    _mm256_sub_epi16(_mm256_add_epi16(s, d), _mm256_add_epi16(m, m))
}

/// Eight pixels as floats, one vector per channel.
type Planes = [__m256; 4];
/// The colour channels of eight pixels.
type Rgb = [__m256; 3];

const INV255: f32 = 1.0 / 255.0;
const INV255_2: f32 = 1.0 / (255.0 * 255.0);

/// Splits eight packed pixels into channels, each multiplied by `k`.
#[inline]
#[target_feature(enable = "avx2")]
fn to_floats(px: __m256i, k: __m256) -> Planes {
    let byte = _mm256_set1_epi32(0xff);
    let channel = |v: __m256i| _mm256_mul_ps(_mm256_cvtepi32_ps(v), k);
    [
        channel(_mm256_and_si256(px, byte)),
        channel(_mm256_and_si256(_mm256_srli_epi32::<8>(px), byte)),
        channel(_mm256_and_si256(_mm256_srli_epi32::<16>(px), byte)),
        channel(_mm256_srli_epi32::<24>(px)),
    ]
}

/// Rounds and packs eight pixels as the portable `Block::store` does:
/// alpha `clamp(255·a, 0, 255)`, colour `min(max(255·c, 0), alpha)`, each
/// rounded to nearest even.
#[inline]
#[target_feature(enable = "avx2")]
fn to_bytes(c: Planes) -> __m256i {
    let (zero, scale) = (_mm256_setzero_ps(), _mm256_set1_ps(255.0));
    let a = _mm256_min_ps(_mm256_max_ps(_mm256_mul_ps(c[3], scale), zero), scale);
    let q = |v: __m256| {
        let v = _mm256_min_ps(_mm256_max_ps(_mm256_mul_ps(v, scale), zero), a);
        _mm256_cvtps_epi32(v)
    };
    let (r, g, b, a) = (q(c[0]), q(c[1]), q(c[2]), _mm256_cvtps_epi32(a));
    _mm256_or_si256(
        _mm256_or_si256(r, _mm256_slli_epi32::<8>(g)),
        _mm256_or_si256(_mm256_slli_epi32::<16>(b), _mm256_slli_epi32::<24>(a)),
    )
}

/// Eight coverage bytes as `c / 255²` floats.
#[inline]
#[target_feature(enable = "avx2")]
fn coverage_scale(cov: &[u8; LANES]) -> __m256 {
    // SAFETY: `cov` is 8 readable bytes, which `_mm_loadl_epi64` reads
    // without alignment.
    #[allow(unsafe_code)]
    let low: __m128i = unsafe { _mm_loadl_epi64(cov.as_ptr().cast()) };
    let words = _mm256_cvtepu8_epi32(low);
    _mm256_mul_ps(_mm256_cvtepi32_ps(words), _mm256_set1_ps(INV255_2))
}

/// Blends in floats over whole blocks of eight pixels and a padded last
/// block: `term(s, d, αs·αd)` gives `αs·αd·B` for the colour channels, and
/// the rest of the compositing formula is added here, in the portable
/// code's order. Blocks without coverage are skipped, as there.
#[inline]
#[target_feature(enable = "avx2")]
fn blend_floats(
    dst: &mut [Px],
    pixels: Option<&[Px]>,
    solid: Px,
    cov: Cov<'_>,
    term: impl Fn(&Planes, &Planes, __m256) -> Rgb,
) -> usize {
    let one = _mm256_set1_ps(1.0);
    let block = |d: &mut [Px; LANES], s: __m256i, c: &[u8; LANES]| {
        let s = to_floats(s, coverage_scale(c));
        let dp = to_floats(load(d), _mm256_set1_ps(INV255));
        let (sa, da) = (s[3], dp[3]);
        let both = _mm256_mul_ps(sa, da);
        let t = term(&s, &dp, both);
        let (nsa, nda) = (_mm256_sub_ps(one, sa), _mm256_sub_ps(one, da));
        let mix = |k: usize| {
            let outside = _mm256_add_ps(_mm256_mul_ps(s[k], nda), _mm256_mul_ps(dp[k], nsa));
            _mm256_add_ps(outside, t[k])
        };
        let alpha = _mm256_sub_ps(_mm256_add_ps(sa, da), both);
        store(d, to_bytes([mix(0), mix(1), mix(2), alpha]));
    };
    let solid_v = _mm256_set1_epi32(i32::from_le_bytes(solid));
    let (blocks, tail) = dst.as_chunks_mut::<LANES>();
    let done = blocks.len() * LANES;
    for (k, d) in blocks.iter_mut().enumerate() {
        let c = match cov {
            Cov::Const(c) => [c; LANES],
            Cov::Row(row) => row.as_chunks::<LANES>().0[k],
        };
        if c == [0; LANES] {
            continue;
        }
        fetch_ahead(d);
        let s = match pixels {
            Some(p) => {
                let s = &p.as_chunks::<LANES>().0[k];
                fetch_ahead(s);
                load(s)
            }
            None => solid_v,
        };
        block(d, s, &c);
    }
    let n = tail.len();
    if n > 0 {
        let mut d = [[0u8; 4]; LANES];
        d[..n].copy_from_slice(tail);
        let mut s = [solid; LANES];
        if let Some(pixels) = pixels {
            s = [[0; 4]; LANES];
            s[..n].copy_from_slice(&pixels[done..]);
        }
        let mut c = [0u8; LANES];
        match cov {
            Cov::Const(k) => c[..n].fill(k),
            Cov::Row(row) => c[..n].copy_from_slice(&row[done..]),
        }
        if c != [0; LANES] {
            block(&mut d, load(&s), &c);
            tail.copy_from_slice(&d[..n]);
        }
    }
    done + n
}

/// A separable mode defined on straight colour, `blend(cs, cb)`: the term
/// is `αs·αd·B(s/αs, d/αd)`.
#[inline]
#[target_feature(enable = "avx2")]
fn blend_straight(
    dst: &mut [Px],
    pixels: Option<&[Px]>,
    solid: Px,
    cov: Cov<'_>,
    blend: impl Fn(__m256, __m256) -> __m256,
) -> usize {
    blend_floats(dst, pixels, solid, cov, |s, d, both| {
        let (isa, ida) = (recip(s[3]), recip(d[3]));
        let t = |k: usize| {
            _mm256_mul_ps(
                both,
                blend(_mm256_mul_ps(s[k], isa), _mm256_mul_ps(d[k], ida)),
            )
        };
        [t(0), t(1), t(2)]
    })
}

/// A non-separable mode: `blend(D, S, k)` gets backdrop and source colour
/// scaled by `k = αs·αd` (`D = d·αs`, `S = s·αd`).
#[inline]
#[target_feature(enable = "avx2")]
fn blend_colors(
    dst: &mut [Px],
    pixels: Option<&[Px]>,
    solid: Px,
    cov: Cov<'_>,
    blend: impl Fn(Rgb, Rgb, __m256) -> Rgb,
) -> usize {
    blend_floats(dst, pixels, solid, cov, |s, d, both| {
        let (sa, da) = (s[3], d[3]);
        let src = [
            _mm256_mul_ps(s[0], da),
            _mm256_mul_ps(s[1], da),
            _mm256_mul_ps(s[2], da),
        ];
        let back = [
            _mm256_mul_ps(d[0], sa),
            _mm256_mul_ps(d[1], sa),
            _mm256_mul_ps(d[2], sa),
        ];
        blend(back, src, both)
    })
}

/// `v` where `mask` is set and 0 elsewhere.
#[inline]
#[target_feature(enable = "avx2")]
fn keep(mask: __m256, v: __m256) -> __m256 {
    _mm256_and_ps(mask, v)
}

/// Reciprocal that is 0 for a zero (or negative, or NaN) value.
#[inline]
#[target_feature(enable = "avx2")]
fn recip(a: __m256) -> __m256 {
    let positive = _mm256_cmp_ps::<_CMP_GT_OQ>(a, _mm256_setzero_ps());
    keep(positive, _mm256_div_ps(_mm256_set1_ps(1.0), a))
}

/// `if mask { yes } else { no }` per lane.
#[inline]
#[target_feature(enable = "avx2")]
fn select(mask: __m256, yes: __m256, no: __m256) -> __m256 {
    _mm256_blendv_ps(no, yes, mask)
}

#[inline]
#[target_feature(enable = "avx2")]
fn color_dodge(cs: __m256, cb: __m256) -> __m256 {
    let (zero, one) = (_mm256_setzero_ps(), _mm256_set1_ps(1.0));
    let denom = _mm256_sub_ps(one, cs);
    let ratio = _mm256_min_ps(_mm256_mul_ps(cb, recip(denom)), one);
    let lit = select(_mm256_cmp_ps::<_CMP_LE_OQ>(denom, zero), one, ratio);
    select(_mm256_cmp_ps::<_CMP_LE_OQ>(cb, zero), zero, lit)
}

#[inline]
#[target_feature(enable = "avx2")]
fn color_burn(cs: __m256, cb: __m256) -> __m256 {
    let (zero, one) = (_mm256_setzero_ps(), _mm256_set1_ps(1.0));
    let ratio = _mm256_min_ps(_mm256_mul_ps(_mm256_sub_ps(one, cb), recip(cs)), one);
    let dark = select(
        _mm256_cmp_ps::<_CMP_LE_OQ>(cs, zero),
        zero,
        _mm256_sub_ps(one, ratio),
    );
    select(_mm256_cmp_ps::<_CMP_GE_OQ>(cb, one), one, dark)
}

#[inline]
#[target_feature(enable = "avx2")]
fn soft_light(cs: __m256, cb: __m256) -> __m256 {
    let one = _mm256_set1_ps(1.0);
    let twice = _mm256_mul_ps(_mm256_set1_ps(2.0), cs);
    let poly = _mm256_sub_ps(
        _mm256_mul_ps(_mm256_set1_ps(16.0), cb),
        _mm256_set1_ps(12.0),
    );
    let poly = _mm256_add_ps(_mm256_mul_ps(poly, cb), _mm256_set1_ps(4.0));
    let poly = _mm256_mul_ps(poly, cb);
    let root = _mm256_sqrt_ps(_mm256_max_ps(cb, _mm256_setzero_ps()));
    let dd = select(
        _mm256_cmp_ps::<_CMP_LE_OQ>(cb, _mm256_set1_ps(0.25)),
        poly,
        root,
    );
    // cb − (1 − 2cs)·cb·(1 − cb), multiplied left to right.
    let low = _mm256_mul_ps(
        _mm256_mul_ps(_mm256_sub_ps(one, twice), cb),
        _mm256_sub_ps(one, cb),
    );
    let low = _mm256_sub_ps(cb, low);
    let high = _mm256_add_ps(
        cb,
        _mm256_mul_ps(_mm256_sub_ps(twice, one), _mm256_sub_ps(dd, cb)),
    );
    select(
        _mm256_cmp_ps::<_CMP_LE_OQ>(cs, _mm256_set1_ps(0.5)),
        low,
        high,
    )
}

#[inline]
#[target_feature(enable = "avx2")]
fn lum(c: Rgb) -> __m256 {
    let rg = _mm256_add_ps(
        _mm256_mul_ps(_mm256_set1_ps(0.3), c[0]),
        _mm256_mul_ps(_mm256_set1_ps(0.59), c[1]),
    );
    _mm256_add_ps(rg, _mm256_mul_ps(_mm256_set1_ps(0.11), c[2]))
}

#[inline]
#[target_feature(enable = "avx2")]
fn least_channel(c: Rgb) -> __m256 {
    _mm256_min_ps(_mm256_min_ps(c[0], c[1]), c[2])
}

#[inline]
#[target_feature(enable = "avx2")]
fn greatest_channel(c: Rgb) -> __m256 {
    _mm256_max_ps(_mm256_max_ps(c[0], c[1]), c[2])
}

#[inline]
#[target_feature(enable = "avx2")]
fn sat(c: Rgb) -> __m256 {
    _mm256_sub_ps(greatest_channel(c), least_channel(c))
}

#[inline]
#[target_feature(enable = "avx2")]
fn set_sat(c: Rgb, s: __m256) -> Rgb {
    let min = least_channel(c);
    let range = _mm256_sub_ps(greatest_channel(c), min);
    let positive = _mm256_cmp_ps::<_CMP_GT_OQ>(range, _mm256_setzero_ps());
    let k = keep(positive, _mm256_div_ps(s, range));
    let scale = |v: __m256| _mm256_mul_ps(_mm256_sub_ps(v, min), k);
    [scale(c[0]), scale(c[1]), scale(c[2])]
}

/// `SetLum` with `ClipColor`; see the portable version.
#[inline]
#[target_feature(enable = "avx2")]
fn set_lum(c: Rgb, l: __m256, k: __m256) -> Rgb {
    let (one, eps, zero) = (
        _mm256_set1_ps(1.0),
        _mm256_set1_ps(1e-12),
        _mm256_setzero_ps(),
    );
    let delta = _mm256_sub_ps(l, lum(c));
    let c = [
        _mm256_add_ps(c[0], delta),
        _mm256_add_ps(c[1], delta),
        _mm256_add_ps(c[2], delta),
    ];
    let l = lum(c);
    let (n, x) = (least_channel(c), greatest_channel(c));
    let (below, above) = (_mm256_sub_ps(l, n), _mm256_sub_ps(x, l));
    let is_low = _mm256_and_ps(
        _mm256_cmp_ps::<_CMP_LT_OQ>(n, zero),
        _mm256_cmp_ps::<_CMP_GT_OQ>(below, eps),
    );
    let is_high = _mm256_and_ps(
        _mm256_cmp_ps::<_CMP_GT_OQ>(x, k),
        _mm256_cmp_ps::<_CMP_GT_OQ>(above, eps),
    );
    let low_k = select(is_low, _mm256_div_ps(l, below), one);
    let high_k = select(is_high, _mm256_div_ps(_mm256_sub_ps(k, l), above), one);
    let clip = |v: __m256| {
        let v = _mm256_add_ps(l, _mm256_mul_ps(_mm256_sub_ps(v, l), low_k));
        _mm256_add_ps(l, _mm256_mul_ps(_mm256_sub_ps(v, l), high_k))
    };
    [clip(c[0]), clip(c[1]), clip(c[2])]
}

/// Bilinear samples of an RGBA image along a device row, as the portable
/// inside-the-image loop of `Sampler::bilinear_row` computes them: tap
/// `(u, v) = (u0 + i·du, v0 + i·dv)` in 16.16 fixed point, 8-bit weights,
/// and `(Σ p·w + 128) >> 8` per channel with weights summing to 256.
/// Returns how many leading pixels it wrote: whole blocks of eight, or 0
/// when a tap could leave the image or a value could leave 32 bits.
#[target_feature(enable = "avx2")]
pub(crate) fn bilinear_row(
    texels: &[Px],
    width: usize,
    height: usize,
    start: (i64, i64),
    step: (i64, i64),
    out: &mut [Px],
) -> usize {
    /// Largest image side whose 16.16 coordinates and texel indices fit in
    /// 32 bits.
    const SIDE_MAX: usize = 1 << 15;
    /// Largest step in 16.16 fixed point, so eight steps fit in 32 bits.
    const STEP_MAX: i64 = 1 << 27;
    let (blocks, _) = out.as_chunks_mut::<LANES>();
    let n = blocks.len() * LANES;
    if n == 0 || width > SIDE_MAX || height > SIDE_MAX || texels.len() != width * height {
        return 0;
    }
    let ((u0, v0), (du, dv)) = (start, step);
    if du.abs() > STEP_MAX || dv.abs() > STEP_MAX {
        return 0;
    }
    // Taps move along a line, so the first and last of the blocks bound
    // all of them: every 2×2 footprint is inside, and every coordinate and
    // index fits in 32 bits.
    let last = n as i64 - 1;
    let inside = |u: i64, v: i64| {
        let (x, y) = (u >> 16, v >> 16);
        u >= 0 && v >= 0 && x + 1 < width as i64 && y + 1 < height as i64
    };
    if !inside(u0, v0) || !inside(u0 + du * last, v0 + dv * last) {
        return 0;
    }
    let ramp = core::arch::x86_64::_mm256_setr_epi32(0, 1, 2, 3, 4, 5, 6, 7);
    let mut u = _mm256_add_epi32(
        _mm256_set1_epi32(u0 as i32),
        _mm256_mullo_epi32(ramp, _mm256_set1_epi32(du as i32)),
    );
    let mut v = _mm256_add_epi32(
        _mm256_set1_epi32(v0 as i32),
        _mm256_mullo_epi32(ramp, _mm256_set1_epi32(dv as i32)),
    );
    let (u_step, v_step) = (
        _mm256_set1_epi32((du * LANES as i64) as i32),
        _mm256_set1_epi32((dv * LANES as i64) as i32),
    );
    let stride = _mm256_set1_epi32(width as i32);
    let one = _mm256_set1_epi32(1);
    let low_byte = _mm256_set1_epi32(0xff);
    let (k128, k256) = (_mm256_set1_epi32(128), _mm256_set1_epi32(256));
    for block in blocks.iter_mut() {
        let x = _mm256_srai_epi32::<16>(u);
        let y = _mm256_srai_epi32::<16>(v);
        let wx = _mm256_and_si256(_mm256_srai_epi32::<8>(u), low_byte);
        let wy = _mm256_and_si256(_mm256_srai_epi32::<8>(v), low_byte);
        let w11 = _mm256_srli_epi32::<8>(_mm256_add_epi32(_mm256_mullo_epi32(wx, wy), k128));
        let w10 = _mm256_sub_epi32(wx, w11);
        let w01 = _mm256_sub_epi32(wy, w11);
        let w00 = _mm256_sub_epi32(_mm256_add_epi32(k256, w11), _mm256_add_epi32(wx, wy));
        let top = _mm256_add_epi32(_mm256_mullo_epi32(y, stride), x);
        let bottom = _mm256_add_epi32(top, stride);
        let taps = [
            (gather(texels, top), w00),
            (gather(texels, _mm256_add_epi32(top, one)), w10),
            (gather(texels, bottom), w01),
            (gather(texels, _mm256_add_epi32(bottom, one)), w11),
        ];
        store(block, bilerp(taps));
        u = _mm256_add_epi32(u, u_step);
        v = _mm256_add_epi32(v, v_step);
    }
    n
}

/// Eight texels at `index` (each lane below `texels.len()`, which the
/// caller has proved).
#[inline]
#[target_feature(enable = "avx2")]
fn gather(texels: &[Px], index: __m256i) -> __m256i {
    // SAFETY: `bilinear_row` checked that both ends of the row's taps lie
    // inside the image, so every index on the line between them, plus one
    // column and one row, is below `texels.len()`; each texel is 4 bytes,
    // the scale given.
    #[allow(unsafe_code)]
    unsafe {
        _mm256_i32gather_epi32::<4>(texels.as_ptr().cast(), index)
    }
}

/// `(Σ p·w + 128) >> 8` per channel for four taps of eight pixels, with
/// 32-bit weights at most 256 that sum to 256 per pixel (so each 16-bit
/// sum stays below 2¹⁶).
#[inline]
#[target_feature(enable = "avx2")]
fn bilerp(taps: [(__m256i, __m256i); 4]) -> __m256i {
    let zero = _mm256_setzero_si256();
    let mut low = _mm256_set1_epi16(128);
    let mut high = low;
    for (p, w) in taps {
        // The weight in both halves of each 32-bit lane, then repeated over
        // the four channels of its pixel in the same order as the bytes.
        let w = _mm256_or_si256(w, _mm256_slli_epi32::<16>(w));
        let (w_low, w_high) = (_mm256_unpacklo_epi32(w, w), _mm256_unpackhi_epi32(w, w));
        low = _mm256_add_epi16(
            low,
            _mm256_mullo_epi16(_mm256_unpacklo_epi8(p, zero), w_low),
        );
        high = _mm256_add_epi16(
            high,
            _mm256_mullo_epi16(_mm256_unpackhi_epi8(p, zero), w_high),
        );
    }
    _mm256_packus_epi16(_mm256_srli_epi16::<8>(low), _mm256_srli_epi16::<8>(high))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::arch::x86_64::_mm256_setr_epi16;

    #[target_feature(enable = "avx2")]
    fn check_div255() {
        for base in (0..=65_025u16).step_by(16) {
            let lane = |k: u16| base.saturating_add(k).min(65_025).cast_signed();
            let x = _mm256_setr_epi16(
                lane(0),
                lane(1),
                lane(2),
                lane(3),
                lane(4),
                lane(5),
                lane(6),
                lane(7),
                lane(8),
                lane(9),
                lane(10),
                lane(11),
                lane(12),
                lane(13),
                lane(14),
                lane(15),
            );
            let mut out = [[0u8; 4]; LANES];
            store(&mut out, div255(x));
            let words: Vec<u16> = out
                .as_flattened()
                .as_chunks::<2>()
                .0
                .iter()
                .map(|w| u16::from_le_bytes([w[0], w[1]]))
                .collect();
            for (k, &got) in words.iter().enumerate() {
                let v = lane(k as u16).cast_unsigned();
                let t = v + 128;
                assert_eq!(got, (t + (t >> 8)) >> 8, "{v}");
            }
        }
    }

    /// Every pair of alphas, with colour equal to alpha (where the alpha
    /// lanes of the modes that keep their own alpha are computed), and
    /// with colour 0, under every mode but Normal.
    #[test]
    fn kernels_match_for_every_alpha_pair() {
        if !std::is_x86_feature_detected!("avx2") {
            return;
        }
        let mut src = Vec::with_capacity(2 * 256 * 256);
        let mut back = Vec::with_capacity(2 * 256 * 256);
        for sa in 0..=255u8 {
            for da in 0..=255u8 {
                src.extend([[sa, sa, 0, sa], [0, sa / 2, sa, sa]]);
                back.extend([[da, 0, da, da], [da / 3, da, 0, da]]);
            }
        }
        for mode in &BlendMode::ALL[1..] {
            let mode = *mode;
            let (mut fast, mut slow) = (back.clone(), back.clone());
            #[allow(unsafe_code)]
            // SAFETY: AVX2 was detected above.
            let done = unsafe { blend_row(&mut fast, Some(&src), [0; 4], Cov::Const(255), mode) };
            assert_eq!(done, fast.len());
            crate::composite::blend_row_portable_for_tests(
                &mut slow,
                Some(&src),
                Cov::Const(255),
                mode,
            );
            assert!(fast == slow, "{mode:?}");
        }
    }

    /// The one-multiply `round(x / 255)` equals the portable shift form for
    /// every product of two bytes.
    #[test]
    fn div255_matches_the_portable_form_everywhere() {
        if !std::is_x86_feature_detected!("avx2") {
            return;
        }
        #[allow(unsafe_code)]
        // SAFETY: AVX2 was detected above.
        unsafe {
            check_div255();
        }
    }
}
