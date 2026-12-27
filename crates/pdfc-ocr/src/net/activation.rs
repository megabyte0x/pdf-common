//! Fast, branch-free tanh and logistic functions over slices (written so
//! the compiler can vectorize them), and quantization of activations to
//! signed bytes.
//!
//! Both functions are built on an exponential computed by range reduction
//! (`e^x = 2^k * e^r` with `|r| <= ln(2) / 2`) and a degree-6 Taylor
//! polynomial for `e^r`, whose truncation error is below 2e-7 relative.

/// `log2(e)`.
const LOG2_E: f32 = std::f32::consts::LOG2_E;
/// `ln(2)` split into a part exact in a few bits and the remainder, so that
/// `k * LN2_HIGH` is exact for the `k` that occur.
const LN2_HIGH: f32 = 0.693_145_75;
const LN2_LOW: f32 = 1.428_606_8e-6;
/// Adding and subtracting 1.5 * 2^23 rounds a float of magnitude below
/// 2^22 to the nearest integer.
const ROUND_MAGIC: f32 = 12_582_912.0;
const _: () = assert!((LN2_HIGH + LN2_LOW - std::f32::consts::LN_2).abs() < 1e-7);

/// `e^x` for any finite `x`, clamped to the normal float range; about
/// 3e-7 relative error.
#[inline]
fn exp(x: f32) -> f32 {
    let x = x.clamp(-87.0, 88.0);
    let shifted = x * LOG2_E + ROUND_MAGIC;
    let k = shifted - ROUND_MAGIC;
    // The low mantissa bits of `shifted` hold k (in [-126, 127]) as a
    // two's-complement offset from the magic constant.
    let k_bits = shifted.to_bits().wrapping_sub(ROUND_MAGIC.to_bits());
    let r = x - k * LN2_HIGH - k * LN2_LOW;
    let p = 1.0
        + r * (1.0
            + r * (0.5
                + r * (1.0 / 6.0 + r * (1.0 / 24.0 + r * (1.0 / 120.0 + r * (1.0 / 720.0))))));
    let scale = f32::from_bits(k_bits.wrapping_add(127) << 23);
    p * scale
}

/// Hyperbolic tangent, within 1e-6 of the exact value.
#[inline]
pub(crate) fn tanh(x: f32) -> f32 {
    let e = exp(2.0 * x.clamp(-10.0, 10.0));
    (e - 1.0) / (e + 1.0)
}

/// Logistic sigmoid `1 / (1 + e^-x)`, within 1e-6 of the exact value.
#[inline]
pub(crate) fn logistic(x: f32) -> f32 {
    1.0 / (1.0 + exp(-x.clamp(-30.0, 30.0)))
}

/// Applies [`tanh`] to every value.
pub(crate) fn tanh_slice(values: &mut [f32]) {
    #[cfg(all(target_arch = "x86_64", pdfc_avx512))]
    {
        if avx512::available() {
            avx512::tanh_slice(values);
            return;
        }
    }
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            avx2::tanh_slice(values);
            return;
        }
    }
    for v in values {
        *v = tanh(*v);
    }
}

/// Applies [`logistic`] to every value.
pub(crate) fn logistic_slice(values: &mut [f32]) {
    #[cfg(all(target_arch = "x86_64", pdfc_avx512))]
    {
        if avx512::available() {
            avx512::logistic_slice(values);
            return;
        }
    }
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            avx2::logistic_slice(values);
            return;
        }
    }
    for v in values {
        *v = logistic(*v);
    }
}

/// The same loops compiled for AVX2, so the compiler can process eight
/// values per instruction instead of four. They perform exactly the same
/// float operations (no fused multiply-add), so the results are identical.
#[cfg(target_arch = "x86_64")]
mod avx2 {
    use std::arch::x86_64::{
        __m256, _CMP_GE_OQ, _CMP_LT_OQ, _mm_cvtsi128_si64, _mm_packs_epi16, _mm_packs_epi32,
        _mm256_add_ps, _mm256_and_ps, _mm256_castsi256_si128, _mm256_cmp_ps, _mm256_cvttps_epi32,
        _mm256_extracti128_si256, _mm256_loadu_ps, _mm256_max_ps, _mm256_min_ps, _mm256_mul_ps,
        _mm256_or_ps, _mm256_set1_ps, _mm256_setzero_ps, _mm256_sub_ps,
    };

    /// [`super::tanh_slice`] on a CPU with AVX2.
    #[allow(unsafe_code)]
    pub(super) fn tanh_slice(values: &mut [f32]) {
        assert!(std::arch::is_x86_feature_detected!("avx2"));
        // SAFETY: AVX2 support was checked just above; the function is
        // ordinary safe Rust compiled with AVX2 enabled.
        unsafe { tanh_avx2(values) }
    }

    /// [`super::logistic_slice`] on a CPU with AVX2.
    #[allow(unsafe_code)]
    pub(super) fn logistic_slice(values: &mut [f32]) {
        assert!(std::arch::is_x86_feature_detected!("avx2"));
        // SAFETY: as in `tanh_slice`.
        unsafe { logistic_avx2(values) }
    }

    /// [`super::quantize_slice`] on a CPU with AVX2.
    #[allow(unsafe_code)]
    pub(super) fn quantize_slice(src: &[f32], dst: &mut [i8]) {
        assert!(std::arch::is_x86_feature_detected!("avx2"));
        // SAFETY: as in `tanh_slice`.
        unsafe { quantize_avx2(src, dst) }
    }

    /// [`super::quantize`] on eight values at a time: the same float
    /// operations, then a truncating conversion (the values are already
    /// within ±127, where it agrees with `as`) and two narrowing packs.
    #[target_feature(enable = "avx2")]
    fn quantize_avx2(src: &[f32], dst: &mut [i8]) {
        let (blocks, src_rest) = src.as_chunks::<8>();
        let (out, dst_rest) = dst.as_chunks_mut::<8>();
        for (s, d) in blocks.iter().zip(out) {
            let v = _mm256_mul_ps(load8(s), _mm256_set1_ps(127.0));
            let up = _mm256_min_ps(_mm256_add_ps(v, _mm256_set1_ps(0.5)), _mm256_set1_ps(127.0));
            let down = _mm256_max_ps(
                _mm256_sub_ps(v, _mm256_set1_ps(0.5)),
                _mm256_set1_ps(-127.0),
            );
            let zero = _mm256_setzero_ps();
            // NaN is neither: both masks are clear and the value is 0.
            let positive = _mm256_cmp_ps::<_CMP_GE_OQ>(v, zero);
            let negative = _mm256_cmp_ps::<_CMP_LT_OQ>(v, zero);
            let rounded = _mm256_or_ps(_mm256_and_ps(positive, up), _mm256_and_ps(negative, down));
            let ints = _mm256_cvttps_epi32(rounded);
            let words = _mm_packs_epi32(
                _mm256_castsi256_si128(ints),
                _mm256_extracti128_si256::<1>(ints),
            );
            let bytes = _mm_packs_epi16(words, words);
            *d = _mm_cvtsi128_si64(bytes).to_le_bytes().map(u8::cast_signed);
        }
        for (d, &s) in dst_rest.iter_mut().zip(src_rest) {
            *d = super::quantize(s);
        }
    }

    /// Loads eight floats.
    #[target_feature(enable = "avx2")]
    #[inline]
    #[allow(unsafe_code)]
    fn load8(values: &[f32; 8]) -> __m256 {
        // SAFETY: `values` refers to 32 initialised, readable bytes, exactly
        // the width of the load, and `_mm256_loadu_ps` has no alignment
        // requirement.
        unsafe { _mm256_loadu_ps(values.as_ptr()) }
    }

    #[target_feature(enable = "avx2")]
    fn tanh_avx2(values: &mut [f32]) {
        for v in values {
            *v = super::tanh(*v);
        }
    }

    #[target_feature(enable = "avx2")]
    fn logistic_avx2(values: &mut [f32]) {
        for v in values {
            *v = super::logistic(*v);
        }
    }
}

/// The same loops for AVX-512: sixteen values per instruction. As with
/// [`avx2`], the float operations are the same (no fused multiply-add), so
/// the results are identical.
#[cfg(all(target_arch = "x86_64", pdfc_avx512))]
#[clippy::msrv = "1.89"]
mod avx512 {
    use std::arch::x86_64::{
        __m512, _CMP_GE_OQ, _CMP_LT_OQ, _mm_storeu_si128, _mm512_add_ps, _mm512_cmp_ps_mask,
        _mm512_cvtsepi32_epi8, _mm512_cvttps_epi32, _mm512_loadu_ps, _mm512_mask_mov_ps,
        _mm512_max_ps, _mm512_min_ps, _mm512_mul_ps, _mm512_set1_ps, _mm512_setzero_ps,
        _mm512_sub_ps,
    };

    /// Whether this CPU can run the functions of this module.
    pub(super) fn available() -> bool {
        std::arch::is_x86_feature_detected!("avx512f")
    }

    /// [`super::tanh_slice`] on a CPU with AVX-512F.
    #[allow(unsafe_code)]
    pub(super) fn tanh_slice(values: &mut [f32]) {
        assert!(available());
        // SAFETY: AVX-512F support was checked just above; the function is
        // ordinary safe Rust compiled with AVX-512F enabled.
        unsafe { tanh_avx512(values) }
    }

    /// [`super::logistic_slice`] on a CPU with AVX-512F.
    #[allow(unsafe_code)]
    pub(super) fn logistic_slice(values: &mut [f32]) {
        assert!(available());
        // SAFETY: as in `tanh_slice`.
        unsafe { logistic_avx512(values) }
    }

    /// [`super::quantize_slice`] on a CPU with AVX-512F.
    #[allow(unsafe_code)]
    pub(super) fn quantize_slice(src: &[f32], dst: &mut [i8]) {
        assert!(available());
        // SAFETY: AVX-512F support was checked just above; the function
        // reads and writes memory only through slices and array references.
        unsafe { quantize_avx512(src, dst) }
    }

    #[target_feature(enable = "avx512f")]
    fn tanh_avx512(values: &mut [f32]) {
        for v in values {
            *v = super::tanh(*v);
        }
    }

    #[target_feature(enable = "avx512f")]
    fn logistic_avx512(values: &mut [f32]) {
        for v in values {
            *v = super::logistic(*v);
        }
    }

    /// As `quantize_avx2`, sixteen values at a time, narrowing with one
    /// saturating conversion (the values are already within ±127).
    #[target_feature(enable = "avx512f")]
    fn quantize_avx512(src: &[f32], dst: &mut [i8]) {
        let (blocks, src_rest) = src.as_chunks::<16>();
        let (out, dst_rest) = dst.as_chunks_mut::<16>();
        for (s, d) in blocks.iter().zip(out) {
            let v = _mm512_mul_ps(load16(s), _mm512_set1_ps(127.0));
            let up = _mm512_min_ps(_mm512_add_ps(v, _mm512_set1_ps(0.5)), _mm512_set1_ps(127.0));
            let down = _mm512_max_ps(
                _mm512_sub_ps(v, _mm512_set1_ps(0.5)),
                _mm512_set1_ps(-127.0),
            );
            let zero = _mm512_setzero_ps();
            // NaN is neither: both masks are clear and the value stays 0.
            let positive = _mm512_cmp_ps_mask::<_CMP_GE_OQ>(v, zero);
            let negative = _mm512_cmp_ps_mask::<_CMP_LT_OQ>(v, zero);
            let rounded =
                _mm512_mask_mov_ps(_mm512_mask_mov_ps(zero, negative, down), positive, up);
            let bytes = _mm512_cvtsepi32_epi8(_mm512_cvttps_epi32(rounded));
            store16(d, bytes);
        }
        for (d, &s) in dst_rest.iter_mut().zip(src_rest) {
            *d = super::quantize(s);
        }
    }

    /// Loads sixteen floats.
    #[target_feature(enable = "avx512f")]
    #[inline]
    #[allow(unsafe_code)]
    fn load16(values: &[f32; 16]) -> __m512 {
        // SAFETY: `values` refers to 64 initialised, readable bytes, exactly
        // the width of the load, and `_mm512_loadu_ps` has no alignment
        // requirement.
        unsafe { _mm512_loadu_ps(values.as_ptr()) }
    }

    /// Stores sixteen bytes.
    #[target_feature(enable = "avx512f")]
    #[inline]
    #[allow(unsafe_code)]
    fn store16(out: &mut [i8; 16], value: std::arch::x86_64::__m128i) {
        // SAFETY: `out` is 16 writable bytes, exactly the width of the
        // store, and `_mm_storeu_si128` has no alignment requirement.
        unsafe { _mm_storeu_si128(out.as_mut_ptr().cast(), value) }
    }
}

/// Quantizes an activation in [-1, 1] to a signed byte (rounding half away
/// from zero and clipping to ±127). NaN maps to 0.
#[inline]
pub(crate) fn quantize(x: f32) -> i8 {
    // Written so that it vectorizes: NaN becomes 0 by the comparisons, and
    // the value is in range before the conversion.
    let v = x * 127.0;
    let v = if v >= 0.0 {
        (v + 0.5).min(127.0)
    } else if v < 0.0 {
        (v - 0.5).max(-127.0)
    } else {
        0.0
    };
    v as i16 as i8
}

/// Applies [`quantize`] to every value of `src`, writing `dst`.
pub(crate) fn quantize_slice(src: &[f32], dst: &mut [i8]) {
    assert_eq!(src.len(), dst.len());
    #[cfg(all(target_arch = "x86_64", pdfc_avx512))]
    {
        if avx512::available() {
            avx512::quantize_slice(src, dst);
            return;
        }
    }
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            avx2::quantize_slice(src, dst);
            return;
        }
    }
    for (d, &s) in dst.iter_mut().zip(src) {
        *d = quantize(s);
    }
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::panic
)]
mod tests {
    use super::*;

    #[test]
    fn functions_match_the_exact_ones() {
        for i in -3000..=3000 {
            let x = i as f32 / 100.0;
            assert!((tanh(x) - x.tanh()).abs() < 1e-6, "tanh {x}");
            let exact = 1.0 / (1.0 + (-x).exp());
            assert!((logistic(x) - exact).abs() < 1e-6, "logistic {x}");
            let e = exp(x);
            assert!((e - x.exp()).abs() <= 1e-6 * x.exp(), "exp {x}");
        }
        assert_eq!(tanh(f32::INFINITY), 1.0);
        assert_eq!(tanh(f32::NEG_INFINITY), -1.0);
        assert!(logistic(f32::NEG_INFINITY) < 1e-12);
        assert!(exp(-1000.0) > 0.0 && exp(1000.0).is_finite());
    }

    #[test]
    fn slices_match_scalars() {
        let mut a: Vec<f32> = (0..37).map(|i| i as f32 * 0.3 - 5.0).collect();
        let mut b = a.clone();
        let mut q = vec![0i8; 37];
        quantize_slice(&a, &mut q);
        let original = a.clone();
        tanh_slice(&mut a);
        logistic_slice(&mut b);
        for i in 0..37 {
            let x = i as f32 * 0.3 - 5.0;
            assert_eq!(a[i], tanh(x));
            assert_eq!(b[i], logistic(x));
            assert_eq!(q[i], quantize(original[i]));
        }
    }

    #[test]
    fn vector_paths_match_scalars_on_hard_values() {
        let mut values: Vec<f32> = (-4000..=4000).map(|i| i as f32 / 997.0).collect();
        values.extend([
            0.0,
            -0.0,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            0.5 / 127.0,
            -0.5 / 127.0,
            1.0,
            -1.0,
            1e30,
            -1e30,
            f32::MIN_POSITIVE,
        ]);
        let mut q = vec![0i8; values.len()];
        quantize_slice(&values, &mut q);
        let mut t = values.clone();
        tanh_slice(&mut t);
        let mut l = values.clone();
        logistic_slice(&mut l);
        for (i, &x) in values.iter().enumerate() {
            assert_eq!(q[i], quantize(x), "quantize {x}");
            assert_eq!(t[i].to_bits(), tanh(x).to_bits(), "tanh {x}");
            assert_eq!(l[i].to_bits(), logistic(x).to_bits(), "logistic {x}");
        }
        #[cfg(target_arch = "x86_64")]
        if std::arch::is_x86_feature_detected!("avx2") {
            let mut q2 = vec![0i8; values.len()];
            avx2::quantize_slice(&values, &mut q2);
            assert_eq!(q2, q);
            let mut t2 = values.clone();
            avx2::tanh_slice(&mut t2);
            let mut l2 = values.clone();
            avx2::logistic_slice(&mut l2);
            assert!(t2.iter().zip(&t).all(|(a, b)| a.to_bits() == b.to_bits()));
            assert!(l2.iter().zip(&l).all(|(a, b)| a.to_bits() == b.to_bits()));
        }
    }

    #[test]
    fn quantization_rounds_and_clips() {
        assert_eq!(quantize(0.0), 0);
        assert_eq!(quantize(1.0), 127);
        assert_eq!(quantize(-2.0), -127);
        assert_eq!(quantize(0.5), 64);
        assert_eq!(quantize(-0.5), -64);
        assert_eq!(quantize(0.003), 0);
        assert_eq!(quantize(f32::NAN), 0);
    }
}
