//! Inverse DCT with dequantization (T.81 A.3.3), in fixed point.
//!
//! Blocks are stored *transposed*: position `u * 8 + v` holds the
//! coefficient of horizontal frequency `u` and vertical frequency `v`
//! ([`ZIGZAG_TRANSPOSED`] maps zig-zag order to it). The first pass then
//! transforms horizontally with eight lanes (one per vertical frequency)
//! loaded as rows; one transpose follows, and the second, vertical pass
//! produces whole output rows.
//!
//! Each 1-D 8-point IDCT is factored the way Loeffler, Ligtenberg and
//! Moschytz describe ("Practical fast 1-D DCT algorithms with 11
//! multiplications", ICASSP 1989): an even half built on the rotation by
//! 3π/8 and an odd half sharing one multiplication by √2·cos(3π/16), all
//! scaled by √8 so the multipliers are the combinations of `√2·cos(kπ/16)`
//! listed below, in 13-bit fixed point. The first pass keeps two extra
//! fraction bits. Blocks whose coefficients all lie in the top-left 4×4
//! corner skip the terms that are zero, and DC-only blocks are a fill. The
//! result meets the IEEE 1180 accuracy limits (see tests).
//!
//! Reduced transforms for scaled decoding evaluate the same 8-point basis
//! at the centres of 2×2 or 4×4 output groups, giving a 4×4 or 2×2 block
//! directly; a 1×1 block is the DC term.
//!
//! Arithmetic wraps: valid coefficients never overflow, and damaged ones
//! must not panic.

use crate::tables::ZIGZAG;

const CONST_BITS: u32 = 13;
const PASS1_BITS: u32 = 2;
const PASS1_SHIFT: u32 = CONST_BITS - PASS1_BITS;
/// Pass 2 removes the fixed-point scale, the pass-1 bits and the √8·√8 = 8
/// gain of the two scaled 1-D transforms.
const PASS2_SHIFT: u32 = CONST_BITS + PASS1_BITS + 3;

const _: () = assert!(PASS1_SHIFT > 0 && PASS2_SHIFT < 31);

/// `round(x * 2^13)` for the multipliers, with `c_k = cos(kπ/16)`:
const FIX_0_298631336: i32 = 2446; // √2(-c1 + c3 + c5 - c7)
const FIX_0_390180644: i32 = 3196; // √2(c3 - c5)
const FIX_0_541196100: i32 = 4433; // √2·c6
const FIX_0_765366865: i32 = 6270; // √2(c2 - c6)
const FIX_0_899976223: i32 = 7373; // √2(c3 - c7)
const FIX_1_175875602: i32 = 9633; // √2·c3
const FIX_1_501321110: i32 = 12299; // √2(c1 + c3 - c5 - c7)
const FIX_1_847759065: i32 = 15137; // √2(c2 + c6)
const FIX_1_961570560: i32 = 16069; // √2(c3 + c5)
const FIX_2_053119869: i32 = 16819; // √2(c1 + c3 - c5 + c7)
const FIX_2_562915447: i32 = 20995; // √2(c1 + c3)
const FIX_3_072711026: i32 = 25172; // √2(c1 + c3 + c5 - c7)

/// Transposed block position of each zig-zag index.
pub(crate) const ZIGZAG_TRANSPOSED: [u8; 64] = transpose_order();

const fn transpose_order() -> [u8; 64] {
    let mut out = [0u8; 64];
    let mut k = 0;
    while k < 64 {
        let natural = ZIGZAG[k];
        out[k] = (natural % 8) * 8 + natural / 8;
        k += 1;
    }
    out
}

/// Which coefficients of a block may be non-zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Support {
    /// Only DC.
    Dc,
    /// Only the top-left 4×4 corner.
    Quarter,
    /// Anywhere.
    Full,
}

impl Support {
    /// The support implied by the last non-zero zig-zag index.
    #[inline(always)]
    pub(crate) fn from_last_index(last: usize) -> Self {
        // Zig-zag indices 0..=9 are the anti-diagonals 0..=3, which lie
        // inside the 4×4 corner.
        match last {
            0 => Self::Dc,
            1..=9 => Self::Quarter,
            _ => Self::Full,
        }
    }

    /// The support of a stored (transposed) block, by inspection.
    pub(crate) fn of_block(block: &[i16; 64]) -> Self {
        let mut outside = 0i16;
        let mut inside = 0i16;
        for (u, row) in block.as_chunks::<8>().0.iter().enumerate() {
            for (v, &value) in row.iter().enumerate() {
                if u >= 4 || v >= 4 {
                    outside |= value;
                } else if u + v > 0 {
                    inside |= value;
                }
            }
        }
        if outside != 0 {
            Self::Full
        } else if inside != 0 {
            Self::Quarter
        } else {
            Self::Dc
        }
    }
}

/// Rows of eight 32-bit lanes.
type Lanes = [[i32; 8]; 8];

/// Scaled 1-D IDCT of `input[k][lane]` (frequency `k`) for each of the
/// eight lanes, returning `(output[n][lane] + bias) >> shift`. Outputs
/// before the shift are √8 · 2^13 times the true IDCT. With `QUARTER`,
/// frequencies 4 to 7 are taken as zero.
///
/// The lane loop has no dependencies between iterations, so it compiles
/// to vector code with every lane in its own vector element.
#[inline(always)]
fn idct_lanes<const QUARTER: bool>(input: &Lanes, bias: i32, shift: u32) -> Lanes {
    let mut out = [[0i32; 8]; 8];
    for lane in 0..8 {
        let x = |k: usize| if QUARTER && k >= 4 { 0 } else { input[k][lane] };
        // Even half: rotation of (x2, x6), sum and difference of (x0, x4).
        let z1 = x(2).wrapping_add(x(6)).wrapping_mul(FIX_0_541196100);
        let even2 = z1.wrapping_sub(x(6).wrapping_mul(FIX_1_847759065));
        let even3 = z1.wrapping_add(x(2).wrapping_mul(FIX_0_765366865));
        let even0 = (x(0).wrapping_add(x(4)) << CONST_BITS).wrapping_add(bias);
        let even1 = (x(0).wrapping_sub(x(4)) << CONST_BITS).wrapping_add(bias);
        let (e10, e13) = (even0.wrapping_add(even3), even0.wrapping_sub(even3));
        let (e11, e12) = (even1.wrapping_add(even2), even1.wrapping_sub(even2));
        // Odd half on (x7, x5, x3, x1).
        let (t0, t1, t2, t3) = (x(7), x(5), x(3), x(1));
        let z5 = t0
            .wrapping_add(t1)
            .wrapping_add(t2)
            .wrapping_add(t3)
            .wrapping_mul(FIX_1_175875602);
        let z1 = t0.wrapping_add(t3).wrapping_mul(-FIX_0_899976223);
        let z2 = t1.wrapping_add(t2).wrapping_mul(-FIX_2_562915447);
        let z3 = t0
            .wrapping_add(t2)
            .wrapping_mul(-FIX_1_961570560)
            .wrapping_add(z5);
        let z4 = t1
            .wrapping_add(t3)
            .wrapping_mul(-FIX_0_390180644)
            .wrapping_add(z5);
        let o0 = t0
            .wrapping_mul(FIX_0_298631336)
            .wrapping_add(z1)
            .wrapping_add(z3);
        let o1 = t1
            .wrapping_mul(FIX_2_053119869)
            .wrapping_add(z2)
            .wrapping_add(z4);
        let o2 = t2
            .wrapping_mul(FIX_3_072711026)
            .wrapping_add(z2)
            .wrapping_add(z3);
        let o3 = t3
            .wrapping_mul(FIX_1_501321110)
            .wrapping_add(z1)
            .wrapping_add(z4);
        out[0][lane] = e10.wrapping_add(o3) >> shift;
        out[1][lane] = e11.wrapping_add(o2) >> shift;
        out[2][lane] = e12.wrapping_add(o1) >> shift;
        out[3][lane] = e13.wrapping_add(o0) >> shift;
        out[4][lane] = e13.wrapping_sub(o0) >> shift;
        out[5][lane] = e12.wrapping_sub(o1) >> shift;
        out[6][lane] = e11.wrapping_sub(o2) >> shift;
        out[7][lane] = e10.wrapping_sub(o3) >> shift;
    }
    out
}

/// Full 8×8 dequantizing IDCT of a transposed block, writing level-shifted,
/// clamped samples to `out` with row stride `stride`.
#[inline(always)]
fn idct_8x8<const QUARTER: bool>(
    coefficients: &[i16; 64],
    quant: &[u16; 64],
    out: &mut [u8],
    stride: usize,
) {
    assert!(out.len() >= 7 * stride + 8);
    let mut x = [[0i32; 8]; 8];
    for (u, lanes) in x.iter_mut().enumerate() {
        for (v, lane) in lanes.iter_mut().enumerate() {
            let at = u * 8 + v;
            *lane = i32::from(coefficients[at]).wrapping_mul(i32::from(quant[at]));
        }
    }
    // Horizontal pass: lanes are vertical frequencies, outputs columns x.
    let horizontal = idct_lanes::<QUARTER>(&x, 1 << (PASS1_SHIFT - 1), PASS1_SHIFT);
    let mut columns = [[0i32; 8]; 8];
    for (v, lanes) in columns.iter_mut().enumerate() {
        for (x, lane) in lanes.iter_mut().enumerate() {
            *lane = horizontal[x][v];
        }
    }
    // Vertical pass: lanes are columns x, outputs rows y.
    let bias = (1 << (PASS2_SHIFT - 1)) + (128 << PASS2_SHIFT);
    let rows = idct_lanes::<QUARTER>(&columns, bias, PASS2_SHIFT);
    for (row, target) in rows.iter().zip(out.chunks_mut(stride)) {
        for (sample, &value) in target[..8].iter_mut().zip(row) {
            *sample = value.clamp(0, 255) as u8;
        }
    }
}

/// The sample value of a block whose only non-zero coefficient is DC.
#[inline(always)]
pub(crate) fn dc_sample(dc: i16, quant_dc: u16) -> u8 {
    let value = i32::from(dc).wrapping_mul(i32::from(quant_dc));
    ((value.wrapping_add(4) >> 3).wrapping_add(128)).clamp(0, 255) as u8
}

/// Fills a `size`×`size` block with one value.
#[inline(always)]
fn fill_block(value: u8, size: usize, out: &mut [u8], stride: usize) {
    assert!(size >= 1 && out.len() >= (size - 1) * stride + size);
    for row in out.chunks_mut(stride).take(size) {
        row[..size].fill(value);
    }
}

/// `C(u) · cos((2x + 1)uπ/16) · 2^13`, averaged over pairs of samples, for
/// 4×4 output. Every sample is the mean of those it stands for: the basis at
/// their centre alone would let fine detail, like the stems of small text,
/// come and go.
const REDUCED_4: [[i16; 8]; 4] = [
    [5793, 7423, 5352, 2607, 0, -1742, -2217, -1477],
    [5793, 3075, -5352, -6293, 0, 4205, 2217, -612],
    [5793, -3075, -5352, 6293, 0, -4205, 2217, 612],
    [5793, -7423, 5352, -2607, 0, 1742, -2217, 1477],
];

/// The same averaged over four samples, for 2×2 output.
const REDUCED_2: [[i16; 8]; 2] = [
    [5793, 5249, 0, -1843, 0, 1232, 0, -1044],
    [5793, -5249, 0, 1843, 0, -1232, 0, 1044],
];

/// Reduced IDCT of a transposed block to `N`×`N` samples with the basis
/// `matrix`. `USED` is how many of the lowest frequencies are not all zero.
#[inline(always)]
fn idct_reduced<const N: usize, const USED: usize>(
    coefficients: &[i16; 64],
    quant: &[u16; 64],
    matrix: &[[i16; 8]; N],
    out: &mut [u8],
    stride: usize,
) {
    // The basis carries 2^13 twice, and the 2-D transform a factor 1/4.
    const UNIT: f32 = 1.0 / ((1u32 << 28) as f32);
    assert!(out.len() >= (N - 1) * stride + N);
    // Horizontal pass: lanes are vertical frequencies.
    let mut middle = [[0f32; USED]; N];
    for u in 0..USED {
        let mut lanes = [0f32; USED];
        for (v, lane) in lanes.iter_mut().enumerate() {
            let at = u * 8 + v;
            *lane = (i32::from(coefficients[at]) * i32::from(quant[at])) as f32;
        }
        for (target, basis) in middle.iter_mut().zip(matrix) {
            let b = f32::from(basis[u]);
            for (t, lane) in target.iter_mut().zip(&lanes) {
                *t += lane * b;
            }
        }
    }
    for (basis, target) in matrix.iter().zip(out.chunks_mut(stride)) {
        let basis: [f32; USED] = std::array::from_fn(|v| f32::from(basis[v]) * UNIT);
        for (lanes, target) in middle.iter().zip(target) {
            let mut each = [0f32; USED];
            for v in 0..USED {
                each[v] = lanes[v] * basis[v];
            }
            // In pairs, as a vector is added up.
            let mut sum = 0.0;
            for v in 0..USED / 2 {
                sum += each[v] + each[v + USED / 2];
            }
            // Beyond the range of a byte this stays at its ends.
            *target = (sum + 128.5) as u8;
        }
    }
}

/// Dequantizes and transforms one transposed block to `size`×`size`
/// samples (8, 4, 2 or 1).
#[inline(always)]
pub(crate) fn idct(
    coefficients: &[i16; 64],
    quant: &[u16; 64],
    size: usize,
    support: Support,
    out: &mut [u8],
    stride: usize,
) {
    if size == 1 {
        out[0] = dc_sample(coefficients[0], quant[0]);
        return;
    }
    if support == Support::Dc {
        fill_block(dc_sample(coefficients[0], quant[0]), size, out, stride);
        return;
    }
    match (size, support) {
        (8, Support::Quarter) => idct_8x8::<true>(coefficients, quant, out, stride),
        (8, _) => idct_8x8::<false>(coefficients, quant, out, stride),
        _ => idct_small(coefficients, support, quant, size, out, stride),
    }
}

/// [`idct`] for blocks of 4×4 and 2×2 samples. On its own, so that whole
/// blocks do not pay for the size of its code.
#[inline(never)]
fn idct_small(
    coefficients: &[i16; 64],
    support: Support,
    quant: &[u16; 64],
    size: usize,
    out: &mut [u8],
    stride: usize,
) {
    match (size, support) {
        (4, Support::Quarter) => {
            idct_reduced::<4, 4>(coefficients, quant, &REDUCED_4, out, stride);
        }
        (4, _) => idct_reduced::<4, 8>(coefficients, quant, &REDUCED_4, out, stride),
        (_, Support::Quarter) => {
            assert_eq!(size, 2);
            idct_reduced::<2, 4>(coefficients, quant, &REDUCED_2, out, stride);
        }
        _ => {
            assert_eq!(size, 2);
            idct_reduced::<2, 8>(coefficients, quant, &REDUCED_2, out, stride);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    fn c(u: usize) -> f64 {
        if u == 0 { 1.0 / 2f64.sqrt() } else { 1.0 }
    }

    /// Transposes a natural-order block into the stored layout.
    fn stored(natural: &[i16; 64]) -> [i16; 64] {
        let mut out = [0i16; 64];
        for v in 0..8 {
            for u in 0..8 {
                out[u * 8 + v] = natural[v * 8 + u];
            }
        }
        out
    }

    /// Exact IDCT of `f` (natural order, times `scale`), level-shifted, at
    /// (`x`, `y`).
    fn exact(f: &[i16; 64], scale: f64, x: f64, y: f64) -> f64 {
        let mut sum = 0.0;
        for v in 0..8 {
            for u in 0..8 {
                sum += c(u)
                    * c(v)
                    * f64::from(f[v * 8 + u])
                    * scale
                    * ((2.0 * x + 1.0) * u as f64 * PI / 16.0).cos()
                    * ((2.0 * y + 1.0) * v as f64 * PI / 16.0).cos();
            }
        }
        sum / 4.0 + 128.0
    }

    #[test]
    fn transposed_order_is_a_permutation() {
        let mut seen = [false; 64];
        for &p in &ZIGZAG_TRANSPOSED {
            assert!(!seen[usize::from(p)]);
            seen[usize::from(p)] = true;
        }
        // Zig-zag index 1 is horizontal frequency 1, stored at u = 1.
        assert_eq!(ZIGZAG_TRANSPOSED[1], 8);
        assert_eq!(ZIGZAG_TRANSPOSED[2], 1);
    }

    #[test]
    fn multipliers_match_their_cosine_formulas() {
        let c = |k: f64| (k * PI / 16.0).cos();
        let s = 2f64.sqrt();
        let fix = |x: f64| (x * 8192.0).round() as i32;
        assert_eq!(
            FIX_0_298631336,
            fix(s * (-c(1.0) + c(3.0) + c(5.0) - c(7.0)))
        );
        assert_eq!(FIX_0_390180644, fix(s * (c(3.0) - c(5.0))));
        assert_eq!(FIX_0_541196100, fix(s * c(6.0)));
        assert_eq!(FIX_0_765366865, fix(s * (c(2.0) - c(6.0))));
        assert_eq!(FIX_0_899976223, fix(s * (c(3.0) - c(7.0))));
        assert_eq!(FIX_1_175875602, fix(s * c(3.0)));
        assert_eq!(
            FIX_1_501321110,
            fix(s * (c(1.0) + c(3.0) - c(5.0) - c(7.0)))
        );
        assert_eq!(FIX_1_847759065, fix(s * (c(2.0) + c(6.0))));
        assert_eq!(FIX_1_961570560, fix(s * (c(3.0) + c(5.0))));
        assert_eq!(
            FIX_2_053119869,
            fix(s * (c(1.0) + c(3.0) - c(5.0) + c(7.0)))
        );
        assert_eq!(FIX_2_562915447, fix(s * (c(1.0) + c(3.0))));
        assert_eq!(
            FIX_3_072711026,
            fix(s * (c(1.0) + c(3.0) + c(5.0) - c(7.0)))
        );
    }

    #[test]
    fn reduced_bases_match_their_cosine_formulas() {
        for (n, rows) in [(4usize, &REDUCED_4[..]), (2, &REDUCED_2[..])] {
            for (x, row) in rows.iter().enumerate() {
                for (u, &value) in row.iter().enumerate() {
                    let group = 8 / n;
                    let sum: f64 = (x * group..(x + 1) * group)
                        .map(|k| ((2 * k + 1) as f64 * u as f64 * PI / 16.0).cos())
                        .sum();
                    let expected = (c(u) * sum / group as f64 * 8192.0).round() as i16;
                    assert_eq!(value, expected, "n={n} x={x} u={u}");
                }
            }
        }
    }

    fn forward(spatial: &[f64; 64]) -> [i16; 64] {
        let mut out = [0i16; 64];
        for v in 0..8 {
            for u in 0..8 {
                let mut sum = 0.0;
                for y in 0..8 {
                    for x in 0..8 {
                        sum += spatial[y * 8 + x]
                            * ((2 * x + 1) as f64 * u as f64 * PI / 16.0).cos()
                            * ((2 * y + 1) as f64 * v as f64 * PI / 16.0).cos();
                    }
                }
                out[v * 8 + u] = (sum * c(u) * c(v) / 4.0).round().clamp(-2048.0, 2047.0) as i16;
            }
        }
        out
    }

    /// IEEE 1180-1990: random blocks with values in [-L, H], their exact
    /// DCT rounded to integers, then our IDCT against the exact one.
    #[test]
    fn meets_ieee_1180_accuracy() {
        let mut seed = 0x1234_5678_u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let flat = [1u16; 64];
        for (low, high) in [(256, 255), (5, 5), (300, 300)] {
            let (mut peak, mut total_error, mut total_squared) = (0.0f64, 0.0, 0.0);
            let blocks = 2000;
            for _ in 0..blocks {
                let mut spatial = [0.0f64; 64];
                for s in &mut spatial {
                    *s = (next() % (low + high + 1)) as f64 - low as f64;
                }
                let coefficients = forward(&spatial);
                let mut ours = [0u8; 64];
                idct(
                    &stored(&coefficients),
                    &flat,
                    8,
                    Support::Full,
                    &mut ours,
                    8,
                );
                for (i, &o) in ours.iter().enumerate() {
                    let e = exact(&coefficients, 1.0, (i % 8) as f64, (i / 8) as f64);
                    let d = f64::from(o) - e.round().clamp(0.0, 255.0);
                    peak = peak.max(d.abs());
                    total_error += d;
                    total_squared += d * d;
                }
            }
            let n = f64::from(blocks * 64);
            assert!(peak <= 1.0, "peak error {peak}");
            assert!(total_squared / n <= 0.02, "mse {}", total_squared / n);
            assert!((total_error / n).abs() <= 0.015, "mean {}", total_error / n);
        }
    }

    #[test]
    fn shortcuts_match_the_full_transform() {
        let quant = [3u16; 64];
        let mut natural = [0i16; 64];
        for (k, &n) in ZIGZAG.iter().enumerate().take(10) {
            natural[usize::from(n)] = (k as i16 * 13) % 29 - 14;
        }
        let block = stored(&natural);
        assert_eq!(Support::of_block(&block), Support::Quarter);
        let (mut full, mut quarter) = ([0u8; 64], [0u8; 64]);
        idct(&block, &quant, 8, Support::Full, &mut full, 8);
        idct(&block, &quant, 8, Support::Quarter, &mut quarter, 8);
        assert_eq!(full, quarter);
        for dc in [-400i16, -341, -1, 0, 1, 5, 342, 400] {
            let mut block = [0i16; 64];
            block[0] = dc;
            assert_eq!(Support::of_block(&block), Support::Dc);
            idct(&block, &quant, 8, Support::Full, &mut full, 8);
            assert!(full.iter().all(|&s| s == dc_sample(dc, 3)), "dc {dc}");
        }
        assert_eq!(Support::from_last_index(9), Support::Quarter);
        assert_eq!(Support::from_last_index(10), Support::Full);
        let mut corner = [0i16; 64];
        corner[ZIGZAG_TRANSPOSED[10] as usize] = 1;
        assert_eq!(Support::of_block(&corner), Support::Full);
    }

    /// The reduced transforms equal the mean of the exact IDCT over each
    /// 2×2 or 4×4 group of full-size samples.
    #[test]
    fn reduced_transforms_average_groups() {
        let mut natural = [0i16; 64];
        for (i, b) in natural.iter_mut().enumerate() {
            *b = ((i * 37 + 11) % 41) as i16 - 20;
        }
        let block = stored(&natural);
        let quant = [3u16; 64];
        for size in [4usize, 2] {
            let mut small = [0u8; 16];
            idct(&block, &quant, size, Support::Full, &mut small, size);
            let group = 8 / size;
            for y in 0..size {
                for x in 0..size {
                    let mut e = 0.0;
                    for k in 0..group * group {
                        let at = |p: usize, k: usize| (p * group + k) as f64;
                        e += exact(&natural, 3.0, at(x, k % group), at(y, k / group));
                    }
                    let e = (e / (group * group) as f64).round().clamp(0.0, 255.0);
                    let d = (f64::from(small[y * size + x]) - e).abs();
                    assert!(
                        d <= 1.0,
                        "size {size} ({x},{y}): {} vs {e}",
                        small[y * size + x]
                    );
                }
            }
        }
    }

    #[test]
    fn hostile_coefficients_do_not_panic() {
        let block = [i16::MIN; 64];
        let quant = [u16::MAX; 64];
        let mut out = [0u8; 64];
        for size in [8, 4, 2, 1] {
            for support in [Support::Dc, Support::Quarter, Support::Full] {
                idct(&block, &quant, size, support, &mut out, 8);
            }
        }
    }
}
