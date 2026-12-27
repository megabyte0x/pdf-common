//! AVX2 version of the matrix kernel, used only after run-time detection
//! of the feature. The `unsafe` code is the call into the
//! `#[target_feature]` function and the unaligned loads and stores in
//! [`load_widened`] and [`store8`], each of which touches exactly the bytes
//! of the array it is given.
//!
//! The weights are read in the panel layout of
//! [`Weights::panel`](crate::model::weights::Weights): one 16-byte load,
//! widened to 16 bits, holds one pair of columns for eight rows, so a
//! multiply-add against the broadcast input pair yields eight row sums at
//! once with no horizontal reduction. Sixteen rows and four inputs are
//! processed together, so each weight load serves four inputs.

use std::arch::x86_64::{
    __m256, __m256i, _mm_loadu_si128, _mm256_add_epi32, _mm256_cvtepi8_epi16, _mm256_cvtepi32_ps,
    _mm256_madd_epi16, _mm256_mul_ps, _mm256_set1_epi32, _mm256_setr_epi32, _mm256_setr_ps,
    _mm256_setzero_ps, _mm256_setzero_si256, _mm256_storeu_ps,
};

use crate::model::weights::{COLUMN_BLOCK, ROW_BLOCK, Weights};

/// Inputs processed together by the main loop.
const INPUTS_BLOCK: usize = 4;
const _: () = assert!(ROW_BLOCK == 16 && COLUMN_BLOCK.is_multiple_of(2));

/// Same contract as [`super::kernel::gemm_portable`].
#[allow(unsafe_code)]
pub(super) fn gemm(weights: &Weights, inputs: &[i8], count: usize, out: &mut [f32]) {
    assert!(std::arch::is_x86_feature_detected!("avx2"));
    assert_eq!(inputs.len(), count * weights.stride());
    assert_eq!(out.len(), count * weights.rows());
    assert_eq!(weights.stride() % COLUMN_BLOCK, 0);
    let pairs = interleave_pairs(inputs, count, weights.stride() / 2);
    // SAFETY: AVX2 support was checked just above; the function reads and
    // writes memory only through bounds-checked slices and array references.
    unsafe { gemm_avx2(weights, &pairs, count, out) }
}

/// Rewrites the inputs as 32-bit words that each hold a pair of 16-bit
/// values, ready to be broadcast. Within each full group of
/// [`INPUTS_BLOCK`] inputs the words are interleaved (pair `k` of every
/// input of the group, then pair `k + 1`), so the kernel reads them in
/// order; the remaining inputs follow one after another.
fn interleave_pairs(inputs: &[i8], count: usize, half: usize) -> Vec<i32> {
    let word = |x: &[i8; 2]| (i32::from(x[1]) << 16) | i32::from(x[0] as i16 as u16);
    let mut pairs = Vec::with_capacity(count * half);
    let grouped = count / INPUTS_BLOCK * INPUTS_BLOCK;
    for group in inputs[..grouped * 2 * half].chunks_exact(INPUTS_BLOCK * 2 * half) {
        for k in 0..half {
            for n in 0..INPUTS_BLOCK {
                let at = n * 2 * half + 2 * k;
                pairs.push(word(&[group[at], group[at + 1]]));
            }
        }
    }
    pairs.extend(
        inputs[grouped * 2 * half..count * 2 * half]
            .as_chunks::<2>()
            .0
            .iter()
            .map(word),
    );
    pairs
}

#[target_feature(enable = "avx2")]
fn gemm_avx2(weights: &Weights, pairs: &[i32], count: usize, out: &mut [f32]) {
    let half = weights.stride() / 2;
    let rows = weights.rows();
    debug_assert_eq!(pairs.len(), count * half);
    let blocks = weights.panel().chunks_exact(half * 2 * ROW_BLOCK);
    for (block, panel) in blocks.enumerate() {
        let first = block * ROW_BLOCK;
        let bias = &weights.bias_padded()[first..first + ROW_BLOCK];
        let scale = &weights.scale_padded()[first..first + ROW_BLOCK];
        let mut groups = pairs.chunks_exact(INPUTS_BLOCK * half);
        let mut j = 0;
        for group in groups.by_ref() {
            let sums = block_sums::<INPUTS_BLOCK>(panel, group, half);
            for (i, sum) in sums.iter().enumerate() {
                finish(
                    sum,
                    bias,
                    scale,
                    &mut out[(j + i) * rows..(j + i + 1) * rows],
                    first,
                );
            }
            j += INPUTS_BLOCK;
        }
        for single in groups.remainder().chunks_exact(half) {
            let sums = block_sums::<1>(panel, single, half);
            finish(
                &sums[0],
                bias,
                scale,
                &mut out[j * rows..(j + 1) * rows],
                first,
            );
            j += 1;
        }
    }
}

/// Integer sums of one block of sixteen rows (as two vectors of eight)
/// against `N` inputs whose column pairs are interleaved as
/// [`interleave_pairs`] lays them out.
#[target_feature(enable = "avx2")]
#[inline]
fn block_sums<const N: usize>(panel: &[i8], pairs: &[i32], half: usize) -> [[__m256i; 2]; N] {
    let mut acc = [[_mm256_setzero_si256(); 2]; N];
    let (chunks, _) = panel.as_chunks::<32>();
    let (words, _) = pairs.as_chunks::<N>();
    debug_assert!(chunks.len() == half && words.len() == half);
    for (chunk, words) in chunks.iter().zip(words) {
        let (low, high) = chunk.split_at(16);
        let w0 = load_widened(low);
        let w1 = load_widened(high);
        for (lanes, &word) in acc.iter_mut().zip(words) {
            let x = _mm256_set1_epi32(word);
            lanes[0] = _mm256_add_epi32(lanes[0], _mm256_madd_epi16(w0, x));
            lanes[1] = _mm256_add_epi32(lanes[1], _mm256_madd_epi16(w1, x));
        }
    }
    acc
}

/// Converts the sums of one block for one input to floats and writes the
/// rows that exist into `out` (one input's outputs), starting at `first`.
#[target_feature(enable = "avx2")]
#[inline]
fn finish(sums: &[__m256i; 2], bias: &[i32], scale: &[f32], out: &mut [f32], first: usize) {
    let mut values = [0f32; ROW_BLOCK];
    for (half_block, sum) in sums.iter().enumerate() {
        let lanes = half_block * 8..half_block * 8 + 8;
        let bias = load_i32x8(&bias[lanes.clone()]);
        let scale = load_f32x8(&scale[lanes.clone()]);
        let value = _mm256_mul_ps(_mm256_cvtepi32_ps(_mm256_add_epi32(*sum, bias)), scale);
        store8(&mut values[lanes], value);
    }
    let valid = ROW_BLOCK.min(out.len() - first);
    out[first..first + valid].copy_from_slice(&values[..valid]);
}

/// Loads 16 signed bytes widened to 16-bit lanes.
#[target_feature(enable = "avx2")]
#[inline]
#[allow(unsafe_code)]
fn load_widened(bytes: &[i8]) -> __m256i {
    let Ok(bytes) = <&[i8; 16]>::try_from(bytes) else {
        return _mm256_setzero_si256();
    };
    // SAFETY: `bytes` refers to 16 initialised, readable bytes, exactly the
    // width of the load, and `_mm_loadu_si128` has no alignment requirement.
    _mm256_cvtepi8_epi16(unsafe { _mm_loadu_si128(bytes.as_ptr().cast()) })
}

/// Loads eight 32-bit integers.
#[target_feature(enable = "avx2")]
#[inline]
fn load_i32x8(values: &[i32]) -> __m256i {
    let Ok(v) = <&[i32; 8]>::try_from(values) else {
        return _mm256_setzero_si256();
    };
    _mm256_setr_epi32(v[0], v[1], v[2], v[3], v[4], v[5], v[6], v[7])
}

/// Loads eight floats.
#[target_feature(enable = "avx2")]
#[inline]
fn load_f32x8(values: &[f32]) -> __m256 {
    let Ok(v) = <&[f32; 8]>::try_from(values) else {
        return _mm256_setzero_ps();
    };
    _mm256_setr_ps(v[0], v[1], v[2], v[3], v[4], v[5], v[6], v[7])
}

/// Stores eight floats.
#[target_feature(enable = "avx2")]
#[inline]
#[allow(unsafe_code)]
fn store8(out: &mut [f32], value: __m256) {
    let Ok(out) = <&mut [f32; 8]>::try_from(out) else {
        return;
    };
    // SAFETY: `out` is 32 writable bytes, exactly the width of the store,
    // and `_mm256_storeu_ps` has no alignment requirement.
    unsafe { _mm256_storeu_ps(out.as_mut_ptr(), value) }
}
