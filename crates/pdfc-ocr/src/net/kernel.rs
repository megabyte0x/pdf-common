//! Integer matrix products: the inner loop of recognition.
//!
//! [`gemm`] computes, for every input and every row `r` of a weight matrix,
//! `(dot(row_r, input) + bias_r) * scale_r` with the dot product taken over
//! signed bytes and accumulated in 32 bits. On x86-64 CPUs with AVX-512
//! VNNI or AVX2 a vectorized kernel is chosen at run time; every other CPU
//! runs the portable kernel, which the tests compare them with.

use crate::model::weights::{COLUMN_BLOCK, ROW_BLOCK, Weights};

/// Largest number of columns for which a 32-bit accumulator cannot
/// overflow: 127 * 127 * columns must stay below `i32::MAX`.
pub(crate) const COLUMNS_MAX: usize = 131_072;
const _: () = assert!(127 * 127 * COLUMNS_MAX as u64 + 127 * 127 <= i32::MAX as u64);
const _: () = assert!(COLUMN_BLOCK.is_multiple_of(16));

/// For each of `count` inputs stored one after another (each
/// `weights.stride()` bytes, zero beyond `weights.cols()`), writes one float
/// per row of `weights`: `count * weights.rows()` floats in all.
pub(crate) fn gemm(weights: &Weights, inputs: &[i8], count: usize, out: &mut [f32]) {
    assert_eq!(inputs.len(), count * weights.stride());
    assert_eq!(out.len(), count * weights.rows());
    assert!(weights.cols() <= COLUMNS_MAX);
    #[cfg(all(target_arch = "x86_64", pdfc_avx512))]
    {
        if super::kernel_vnni::available() {
            super::kernel_vnni::gemm(weights, inputs, count, out);
            return;
        }
    }
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            super::kernel_avx2::gemm(weights, inputs, count, out);
            return;
        }
    }
    gemm_portable(weights, inputs, count, out);
}

/// The reference version of [`gemm`], reading the same panel layout as
/// the vectorized kernel.
pub(crate) fn gemm_portable(weights: &Weights, inputs: &[i8], count: usize, out: &mut [f32]) {
    let (rows, stride) = (weights.rows(), weights.stride());
    let block_bytes = stride * ROW_BLOCK;
    let (bias, scale) = (weights.bias_padded(), weights.scale_padded());
    for (j, input) in inputs.chunks_exact(stride).take(count).enumerate() {
        for (block, panel) in weights.panel().chunks_exact(block_bytes).enumerate() {
            let mut acc = [0i32; ROW_BLOCK];
            let pairs = panel.as_chunks::<{ 2 * ROW_BLOCK }>().0;
            for (pair, x) in pairs.iter().zip(input.as_chunks::<2>().0) {
                let (x0, x1) = (i32::from(x[0]), i32::from(x[1]));
                for (lane, w) in acc.iter_mut().zip(pair.as_chunks::<2>().0) {
                    *lane += i32::from(w[0]) * x0 + i32::from(w[1]) * x1;
                }
            }
            let first = block * ROW_BLOCK;
            let valid = ROW_BLOCK.min(rows - first);
            let dst = &mut out[j * rows + first..j * rows + first + valid];
            for (lane, d) in dst.iter_mut().enumerate() {
                *d = (acc[lane] + bias[first + lane]) as f32 * scale[first + lane];
            }
        }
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

    fn weights(rows: usize, cols: usize, seed: u32) -> Weights {
        let mut state = seed;
        let mut next = || {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            ((state >> 16) % 255) as i32 - 127
        };
        let values: Vec<i8> = (0..rows * (cols + 1)).map(|_| next() as i8).collect();
        let scales: Vec<f64> = (0..rows).map(|r| 0.001 * (r + 1) as f64).collect();
        Weights::from_int_rows(rows, cols + 1, &values, &scales)
    }

    /// The output of every vectorized kernel this CPU can run.
    fn other_kernels(w: &Weights, inputs: &[i8], count: usize) -> Vec<Vec<f32>> {
        #[allow(unused_mut, reason = "only x86-64 pushes kernels")]
        let mut outputs = Vec::new();
        #[cfg(target_arch = "x86_64")]
        if std::arch::is_x86_feature_detected!("avx2") {
            let mut out = vec![0f32; count * w.rows()];
            super::super::kernel_avx2::gemm(w, inputs, count, &mut out);
            outputs.push(out);
        }
        #[cfg(all(target_arch = "x86_64", pdfc_avx512))]
        if super::super::kernel_vnni::available() {
            let mut out = vec![0f32; count * w.rows()];
            super::super::kernel_vnni::gemm(w, inputs, count, &mut out);
            outputs.push(out);
        }
        let _ = (w, inputs, count);
        outputs
    }

    #[test]
    fn kernels_agree_with_a_naive_product() {
        for (rows, cols) in [(1, 1), (3, 31), (5, 32), (17, 65), (96, 145), (192, 289)] {
            let w = weights(rows, cols, (rows * 1000 + cols) as u32);
            let mut input = vec![0i8; w.stride()];
            for (i, v) in input.iter_mut().take(cols).enumerate() {
                *v = ((i * 37) % 255) as i8;
            }
            let mut fast = vec![0f32; rows];
            let mut portable = vec![0f32; rows];
            gemm(&w, &input, 1, &mut fast);
            gemm_portable(&w, &input, 1, &mut portable);
            for other in other_kernels(&w, &input, 1) {
                assert_eq!(other, portable);
            }
            for r in 0..rows {
                let row = &w.data()[r * w.stride()..r * w.stride() + cols];
                let dot: i32 = row
                    .iter()
                    .zip(&input)
                    .map(|(&a, &b)| i32::from(a) * i32::from(b))
                    .sum();
                let expected = (dot + w.bias()[r]) as f32 * w.scale()[r];
                assert_eq!(portable[r], expected);
                assert_eq!(fast[r], expected);
            }
        }
    }

    #[test]
    fn batched_inputs_match_single_inputs() {
        let shapes = [
            (1, 5, 1),
            (4, 32, 3),
            (7, 40, 5),
            (192, 48, 9),
            (8, 96, 0),
            (40, 64, 6),
            (80, 17, 5),
        ];
        for (rows, cols, count) in shapes {
            let w = weights(rows, cols, (rows + cols + count) as u32);
            let mut inputs = vec![0i8; count * w.stride()];
            for (j, input) in inputs.chunks_exact_mut(w.stride()).enumerate() {
                for (i, v) in input.iter_mut().take(cols).enumerate() {
                    *v = ((i * 31 + j * 7) % 255) as i8;
                }
            }
            let mut fast = vec![0f32; count * rows];
            let mut portable = vec![0f32; count * rows];
            gemm(&w, &inputs, count, &mut fast);
            gemm_portable(&w, &inputs, count, &mut portable);
            assert_eq!(fast, portable);
            for other in other_kernels(&w, &inputs, count) {
                assert_eq!(other, portable);
            }
            for j in 0..count {
                let mut one = vec![0f32; rows];
                gemm(
                    &w,
                    &inputs[j * w.stride()..(j + 1) * w.stride()],
                    1,
                    &mut one,
                );
                assert_eq!(&fast[j * rows..(j + 1) * rows], one.as_slice());
            }
        }
    }

    #[test]
    fn extreme_values_do_not_overflow() {
        let cols = 4096;
        let values = vec![-127i8; cols + 1];
        let w = Weights::from_int_rows(1, cols + 1, &values, &[1.0]);
        let input = vec![-127i8; w.stride()];
        let mut out = [0f32];
        gemm(&w, &input, 1, &mut out);
        let expected = (127 * 127 * cols as i32 - 127 * 127) as f32 / 127.0;
        assert_eq!(out[0], expected);
    }
}
