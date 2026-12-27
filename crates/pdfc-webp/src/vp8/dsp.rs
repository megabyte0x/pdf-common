//! Transforms of RFC 6386 section 14: the inverse DCT and Walsh-Hadamard
//! transforms (bit-exact), and forward versions for the encoder.

/// `cos(pi/8) * sqrt(2) - 1` in 16-bit fixed point.
const COS_MINUS_1: i32 = 20_091;
/// `sin(pi/8) * sqrt(2)` in 16-bit fixed point.
const SIN: i32 = 35_468;

// The inverse transforms take 16-bit coefficients that a hostile stream
// may set to anything; past the first pass their 32-bit sums can
// overflow. They wrap, as in the reference decoders' C code (and as
// release builds did before), instead of panicking in debug builds.

#[inline]
fn mul_cos(a: i32) -> i32 {
    a.wrapping_add(a.wrapping_mul(COS_MINUS_1) >> 16)
}

#[inline]
fn mul_sin(a: i32) -> i32 {
    a.wrapping_mul(SIN) >> 16
}

/// Inverse DCT of `coeffs` (row-major) added to the 4x4 block at the
/// start of `dst` (stride `stride`), with clamping.
#[inline]
pub(crate) fn idct_add(coeffs: &[i16], dst: &mut [u8], stride: usize) {
    #[cfg(target_arch = "x86_64")]
    {
        #[allow(unsafe_code)]
        // SAFETY: SSE2 is part of the baseline of every `x86_64` target,
        // and the kernel has no other precondition.
        unsafe {
            super::dsp_sse2::idct_add(coeffs, dst, stride);
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    idct_add_portable(coeffs, dst, stride);
}

/// The portable [`idct_add`].
#[cfg_attr(target_arch = "x86_64", allow(dead_code))]
pub(super) fn idct_add_portable(coeffs: &[i16], dst: &mut [u8], stride: usize) {
    debug_assert!(coeffs.len() >= 16 && dst.len() >= 3 * stride + 4);
    let mut tmp = [0i32; 16];
    // Vertical pass over the columns.
    for i in 0..4 {
        let i0 = i32::from(coeffs[i]);
        let i4 = i32::from(coeffs[4 + i]);
        let i8 = i32::from(coeffs[8 + i]);
        let i12 = i32::from(coeffs[12 + i]);
        let a = i0 + i8;
        let b = i0 - i8;
        let c = mul_sin(i4) - mul_cos(i12);
        let d = mul_cos(i4) + mul_sin(i12);
        tmp[i] = a + d;
        tmp[12 + i] = a - d;
        tmp[4 + i] = b + c;
        tmp[8 + i] = b - c;
    }
    // Horizontal pass, rounding, and addition to the prediction.
    for (r, t) in tmp.as_chunks::<4>().0.iter().enumerate() {
        let a = t[0].wrapping_add(t[2]);
        let b = t[0].wrapping_sub(t[2]);
        let c = mul_sin(t[1]).wrapping_sub(mul_cos(t[3]));
        let d = mul_cos(t[1]).wrapping_add(mul_sin(t[3]));
        let row = &mut dst[r * stride..r * stride + 4];
        let rounded = |v: i32| v.wrapping_add(4) >> 3;
        let res = [
            rounded(a.wrapping_add(d)),
            rounded(b.wrapping_add(c)),
            rounded(b.wrapping_sub(c)),
            rounded(a.wrapping_sub(d)),
        ];
        for (p, v) in row.iter_mut().zip(res) {
            // `v` is below 2^28 in magnitude after the shift.
            *p = (i32::from(*p) + v).clamp(0, 255) as u8;
        }
    }
}

/// The inverse DCT of a block whose only non-zero coefficient is DC.
#[inline]
pub(crate) fn idct_dc_add(dc: i16, dst: &mut [u8], stride: usize) {
    let v = (i32::from(dc) + 4) >> 3;
    for row in dst.chunks_mut(stride).take(4) {
        for p in &mut row[..4] {
            *p = (i32::from(*p) + v).clamp(0, 255) as u8;
        }
    }
}

/// Inverse Walsh-Hadamard transform; returns the 16 luma DC values.
pub(crate) fn iwht(input: &[i16; 16]) -> [i16; 16] {
    let mut tmp = [0i32; 16];
    for i in 0..4 {
        let i0 = i32::from(input[i]);
        let i4 = i32::from(input[4 + i]);
        let i8 = i32::from(input[8 + i]);
        let i12 = i32::from(input[12 + i]);
        let a = i0 + i12;
        let b = i4 + i8;
        let c = i4 - i8;
        let d = i0 - i12;
        tmp[i] = a + b;
        tmp[4 + i] = c + d;
        tmp[8 + i] = a - b;
        tmp[12 + i] = d - c;
    }
    let mut out = [0i16; 16];
    for (o, t) in out
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(tmp.as_chunks::<4>().0.iter())
    {
        let a = t[0] + t[3];
        let b = t[1] + t[2];
        let c = t[1] - t[2];
        let d = t[0] - t[3];
        o[0] = ((a + b + 3) >> 3) as i16;
        o[1] = ((c + d + 3) >> 3) as i16;
        o[2] = ((a - b + 3) >> 3) as i16;
        o[3] = ((d - c + 3) >> 3) as i16;
    }
    out
}

/// `sqrt(2) * cos(pi/8)` and `sqrt(2) * sin(pi/8)` in 12-bit fixed point.
const F_COS: i32 = 5_352;
const F_SIN: i32 = 2_217;

/// Forward DCT of `src - pred` (both 4x4 blocks with their strides): the
/// transpose of the inverse transform, scaled so that `idct(fdct(x))`
/// reproduces `x` up to rounding.
#[inline]
pub(crate) fn fdct(src: &[u8], src_stride: usize, pred: &[u8], pred_stride: usize) -> [i16; 16] {
    let mut tmp = [0i32; 16];
    for r in 0..4 {
        let s = &src[r * src_stride..r * src_stride + 4];
        let p = &pred[r * pred_stride..r * pred_stride + 4];
        let x: [i32; 4] = core::array::from_fn(|i| i32::from(s[i]) - i32::from(p[i]));
        let a = (x[0] + x[3]) * 8;
        let b = (x[1] + x[2]) * 8;
        let c = (x[1] - x[2]) * 8;
        let d = (x[0] - x[3]) * 8;
        tmp[4 * r] = a + b;
        tmp[4 * r + 2] = a - b;
        tmp[4 * r + 1] = (d * F_COS + c * F_SIN + 2048) >> 12;
        tmp[4 * r + 3] = (d * F_SIN - c * F_COS + 2048) >> 12;
    }
    let mut out = [0i16; 16];
    for i in 0..4 {
        let a = tmp[i] + tmp[12 + i];
        let b = tmp[4 + i] + tmp[8 + i];
        let c = tmp[4 + i] - tmp[8 + i];
        let d = tmp[i] - tmp[12 + i];
        out[i] = ((a + b + 8) >> 4) as i16;
        out[8 + i] = ((a - b + 8) >> 4) as i16;
        out[4 + i] = ((d * F_COS + c * F_SIN + (1 << 15)) >> 16) as i16;
        out[12 + i] = ((d * F_SIN - c * F_COS + (1 << 15)) >> 16) as i16;
    }
    out
}

/// Forward Walsh-Hadamard transform of the 16 luma DC values, the
/// inverse of [`iwht`] up to rounding.
pub(crate) fn fwht(dc: &[i16; 16]) -> [i16; 16] {
    let mut tmp = [0i32; 16];
    for r in 0..4 {
        let x: [i32; 4] = core::array::from_fn(|i| i32::from(dc[4 * r + i]));
        let a = x[0] + x[3];
        let b = x[1] + x[2];
        let c = x[1] - x[2];
        let d = x[0] - x[3];
        tmp[4 * r] = a + b;
        tmp[4 * r + 1] = c + d;
        tmp[4 * r + 2] = a - b;
        tmp[4 * r + 3] = d - c;
    }
    let mut out = [0i16; 16];
    for i in 0..4 {
        let a = tmp[i] + tmp[12 + i];
        let b = tmp[4 + i] + tmp[8 + i];
        let c = tmp[4 + i] - tmp[8 + i];
        let d = tmp[i] - tmp[12 + i];
        let half = |v: i32| ((v + i32::from(v > 0)) >> 1) as i16;
        out[i] = half(a + b);
        out[4 + i] = half(c + d);
        out[8 + i] = half(a - b);
        out[12 + i] = half(d - c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Coefficients are stored as 16 bits but may hold any value a hostile
    /// stream asks for: the transform must not overflow (which panics in
    /// debug builds), and it wraps like the reference decoders' C code.
    #[test]
    fn extreme_coefficients_do_not_overflow() {
        let patterns: [[i16; 16]; 4] = [
            [i16::MAX; 16],
            [i16::MIN; 16],
            core::array::from_fn(|i| if i % 3 == 0 { i16::MIN } else { i16::MAX }),
            core::array::from_fn(|i| if i % 2 == 0 { i16::MAX } else { -i16::MAX }),
        ];
        for coeffs in &patterns {
            let mut dst = [128u8; 16];
            idct_add(coeffs, &mut dst, 4);
            let mut again = [128u8; 16];
            idct_add(coeffs, &mut again, 4);
            assert_eq!(dst, again);
        }
    }

    #[test]
    fn dc_only_transform_matches_full_transform() {
        for dc in [-2048i16, -100, -1, 0, 3, 77, 2047] {
            let mut coeffs = [0i16; 16];
            coeffs[0] = dc;
            let mut a = [128u8; 16];
            let mut b = [128u8; 16];
            idct_add(&coeffs, &mut a, 4);
            idct_dc_add(dc, &mut b, 4);
            assert_eq!(a, b, "dc {dc}");
        }
    }

    #[test]
    fn forward_then_inverse_reconstructs() {
        let src: Vec<u8> = (0..16u32).map(|i| (i * 13 % 200 + 20) as u8).collect();
        let pred = [100u8; 16];
        let coeffs = fdct(&src, 4, &pred, 4);
        let mut out = pred;
        idct_add(&coeffs, &mut out, 4);
        for (o, s) in out.iter().zip(&src) {
            assert!(
                (i32::from(*o) - i32::from(*s)).abs() <= 1,
                "{out:?} vs {src:?}"
            );
        }
    }

    #[test]
    fn walsh_hadamard_round_trips() {
        let dc: [i16; 16] = core::array::from_fn(|i| (i as i16 * 37 - 200) * 8);
        let back = iwht(&fwht(&dc));
        for (a, b) in back.iter().zip(&dc) {
            assert!((a - b).abs() <= 1, "{back:?} vs {dc:?}");
        }
    }
}
