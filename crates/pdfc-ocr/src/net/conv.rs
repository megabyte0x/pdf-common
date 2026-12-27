//! A convolution followed by a small fully connected layer, computed in
//! one pass.
//!
//! The general path stacks every position's neighbourhood into a plane
//! ([`super::convolve`]) and then runs the matrix kernel on it; for the
//! first layer of the usual models (a 3x3 window over a gray image into 16
//! outputs) that spends most of its time copying bytes and padding nine
//! inputs to a sixteen-column block. Here each position's window is read
//! straight from the input and multiplied by the transposed weights, with
//! the same integer sums, the same float conversion and the same
//! activation and quantization as the general path, so the output is
//! identical.

use super::activation::{logistic_slice, quantize_slice, tanh_slice};
use super::{Plane, apply, batch_size};
use crate::OcrError;
use crate::model::network::Activation;
use crate::model::weights::{ROW_BLOCK, Weights};

/// Most outputs per position handled by the fused path (one row block).
pub(super) const FUSED_ROWS_MAX: usize = ROW_BLOCK;
/// Most window values (inputs per output) handled by the fused path.
pub(super) const FUSED_TAPS_MAX: usize = 64;

/// Whether [`conv_dense`] handles this convolution and layer.
pub(super) fn fits(input: &Plane, half_x: usize, half_y: usize, weights: &Weights) -> bool {
    let taps = (2 * half_x + 1)
        .checked_mul(2 * half_y + 1)
        .and_then(|n| n.checked_mul(input.depth));
    taps.is_some_and(|t| t == weights.cols() && t <= FUSED_TAPS_MAX)
        && weights.rows() <= FUSED_ROWS_MAX
}

/// Same result as `dense(&convolve(input, half_x, half_y)?, activation,
/// weights)` for a layer that [`fits`].
pub(super) fn conv_dense(
    input: &Plane,
    half_x: usize,
    half_y: usize,
    activation: Activation,
    weights: &Weights,
) -> Result<Plane, OcrError> {
    assert!(fits(input, half_x, half_y, weights));
    if activation == Activation::Softmax {
        return Err(OcrError::Unsupported("softmax before the last layer"));
    }
    let rows = weights.rows();
    let mut out = Plane::zeros(input.height, input.width, rows)?;
    let pairs = transpose(weights);
    let positions = input.height * input.width;
    let batch = batch_size(rows, positions);
    let mut pre = vec![0f32; batch * rows];
    let window = Window { half_x, half_y };
    for start in (0..positions).step_by(batch) {
        let count = batch.min(positions - start);
        let values = &mut pre[..count * rows];
        sums(input, &window, &pairs, weights, start, values);
        match activation {
            Activation::Tanh => tanh_slice(values),
            Activation::Logistic => logistic_slice(values),
            _ => values.iter_mut().for_each(|v| *v = apply(activation, *v)),
        }
        quantize_slice(values, &mut out.data[start * rows..(start + count) * rows]);
    }
    Ok(out)
}

/// The convolution window.
#[derive(Clone, Copy)]
struct Window {
    half_x: usize,
    half_y: usize,
}

/// Rows of weights for one pair of window taps: for each of the
/// [`FUSED_ROWS_MAX`] rows, its weights for the two taps (zero for missing
/// rows and for the tap after the last of an odd count).
type TapPair = [i16; 2 * FUSED_ROWS_MAX];

/// The weights regrouped by pairs of taps, the layout a 16-bit
/// multiply-add of a broadcast pair of inputs consumes.
fn transpose(weights: &Weights) -> Vec<TapPair> {
    let (rows, taps, stride) = (weights.rows(), weights.cols(), weights.stride());
    let data = weights.data();
    let mut out = vec![[0i16; 2 * FUSED_ROWS_MAX]; taps.div_ceil(2)];
    for (pair, lanes) in out.iter_mut().enumerate() {
        for row in 0..rows {
            for half in 0..2 {
                let tap = 2 * pair + half;
                if tap < taps {
                    lanes[2 * row + half] = i16::from(data[row * stride + tap]);
                }
            }
        }
    }
    out
}

/// Writes the pre-activation values of positions `start..start +
/// values.len() / rows`.
fn sums(
    input: &Plane,
    window: &Window,
    pairs: &[TapPair],
    weights: &Weights,
    start: usize,
    values: &mut [f32],
) {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            avx2::sums(input, window, pairs, weights, start, values);
            return;
        }
    }
    sums_portable(input, window, pairs, weights, start, values);
}

/// The portable version of [`sums`].
fn sums_portable(
    input: &Plane,
    window: &Window,
    pairs: &[TapPair],
    weights: &Weights,
    start: usize,
    values: &mut [f32],
) {
    let rows = weights.rows();
    let bias = first_block(weights.bias_padded());
    let scale = first_block(weights.scale_padded());
    let mut words = [0i32; WORDS_MAX];
    let mut cursor = Cursor::new(input, start);
    for dst in values.chunks_exact_mut(rows) {
        cursor.gather(input, window, &mut words);
        let mut acc = *bias;
        for (lanes, &word) in pairs.iter().zip(&words) {
            let (x0, x1) = (i32::from(word as i16), word >> 16);
            for (a, w) in acc.iter_mut().zip(lanes.as_chunks::<2>().0) {
                *a += i32::from(w[0]) * x0 + i32::from(w[1]) * x1;
            }
        }
        for (r, d) in dst.iter_mut().enumerate() {
            *d = acc[r] as f32 * scale[r];
        }
        cursor.advance(input);
    }
}

/// Most pairs of window values.
const WORDS_MAX: usize = FUSED_TAPS_MAX / 2;

/// Two 16-bit window values in one 32-bit word, the first in the low half.
fn word(first: i8, second: i8) -> i32 {
    (i32::from(second) << 16) | i32::from(i16::from(first).cast_unsigned())
}

/// The grid position being computed, advanced in row-major order.
struct Cursor {
    y: usize,
    x: usize,
}

impl Cursor {
    fn new(input: &Plane, start: usize) -> Self {
        assert!(input.width > 0);
        Self {
            y: start / input.width,
            x: start % input.width,
        }
    }

    fn advance(&mut self, input: &Plane) {
        self.x += 1;
        if self.x == input.width {
            self.x = 0;
            self.y += 1;
        }
    }

    /// Fills the start of `words` with this position's window as
    /// [`super::convolve`] stacks it (x outer, y inner, then depth; zero
    /// outside the grid), two values per word ([`word`]). Words past the
    /// window may keep older values: the weights they meet are zero.
    fn gather(&self, input: &Plane, window: &Window, words: &mut [i32; WORDS_MAX]) {
        let inside = self.x >= window.half_x
            && self.x + window.half_x < input.width
            && self.y >= window.half_y
            && self.y + window.half_y < input.height;
        if inside && input.depth == 1 && window.half_x == 1 && window.half_y == 1 {
            // The usual first layer: a 3x3 window, wholly on the grid.
            let left = (self.y - 1) * input.width + self.x - 1;
            let row = |dy: usize| -> [i8; 3] {
                let at = left + dy * input.width;
                [input.data[at], input.data[at + 1], input.data[at + 2]]
            };
            let (a, b, c) = (row(0), row(1), row(2));
            words[..5].copy_from_slice(&[
                word(a[0], b[0]),
                word(c[0], a[1]),
                word(b[1], c[1]),
                word(a[2], b[2]),
                word(c[2], 0),
            ]);
            return;
        }
        let mut column = [0i8; FUSED_TAPS_MAX];
        self.gather_any(input, window, &mut column);
        for (w, pair) in words.iter_mut().zip(column.as_chunks::<2>().0) {
            *w = word(pair[0], pair[1]);
        }
    }

    /// The window of any position and depth, one value per entry, zero
    /// outside the grid and past the window.
    fn gather_any(&self, input: &Plane, window: &Window, column: &mut [i8; FUSED_TAPS_MAX]) {
        let depth = input.depth;
        let (window_x, window_y) = (2 * window.half_x + 1, 2 * window.half_y + 1);
        for dx in 0..window_x {
            let sx = (self.x + dx).wrapping_sub(window.half_x);
            if sx >= input.width {
                continue;
            }
            for dy in 0..window_y {
                let sy = (self.y + dy).wrapping_sub(window.half_y);
                if sy >= input.height {
                    continue;
                }
                let offset = (dx * window_y + dy) * depth;
                let src = (sy * input.width + sx) * depth;
                column[offset..offset + depth].copy_from_slice(&input.data[src..src + depth]);
            }
        }
    }
}

/// The first [`FUSED_ROWS_MAX`] entries of a padded per-row array (which
/// always holds at least one whole row block).
fn first_block<T>(values: &[T]) -> &[T; FUSED_ROWS_MAX] {
    let (blocks, _) = values.as_chunks::<FUSED_ROWS_MAX>();
    assert!(!blocks.is_empty());
    &blocks[0]
}

/// [`sums`] with AVX2: per pair of taps, one broadcast and two 16-bit
/// multiply-adds give the sums of all sixteen rows.
#[cfg(target_arch = "x86_64")]
mod avx2 {
    use std::arch::x86_64::{
        __m256i, _mm256_add_epi32, _mm256_cvtepi32_ps, _mm256_loadu_si256, _mm256_madd_epi16,
        _mm256_mul_ps, _mm256_set1_epi32, _mm256_storeu_ps,
    };

    use super::{Cursor, FUSED_ROWS_MAX, Plane, TapPair, WORDS_MAX, Weights, Window};

    /// Same contract as [`super::sums_portable`].
    #[allow(unsafe_code)]
    pub(super) fn sums(
        input: &Plane,
        window: &Window,
        pairs: &[TapPair],
        weights: &Weights,
        start: usize,
        values: &mut [f32],
    ) {
        assert!(std::arch::is_x86_feature_detected!("avx2"));
        // SAFETY: AVX2 support was checked just above; the function reads
        // and writes memory only through slices and array references.
        unsafe { sums_avx2(input, window, pairs, weights, start, values) }
    }

    #[target_feature(enable = "avx2")]
    fn sums_avx2(
        input: &Plane,
        window: &Window,
        pairs: &[TapPair],
        weights: &Weights,
        start: usize,
        values: &mut [f32],
    ) {
        let rows = weights.rows();
        let bias = super::first_block(weights.bias_padded());
        let scale = super::first_block(weights.scale_padded());
        let (bias_low, bias_high) = (load_i32x8(&bias[..8]), load_i32x8(&bias[8..]));
        let (scale_low, scale_high) = (load_i32x8_bits(&scale[..8]), load_i32x8_bits(&scale[8..]));
        let mut words = [0i32; WORDS_MAX];
        let mut cursor = Cursor::new(input, start);
        let mut row_values = [0f32; FUSED_ROWS_MAX];
        for dst in values.chunks_exact_mut(rows) {
            cursor.gather(input, window, &mut words);
            let (mut low, mut high) = (bias_low, bias_high);
            for (lanes, &word) in pairs.iter().zip(&words) {
                let x = _mm256_set1_epi32(word);
                let (w_low, w_high) = lanes.split_at(FUSED_ROWS_MAX);
                low = _mm256_add_epi32(low, _mm256_madd_epi16(load_i16x16(w_low), x));
                high = _mm256_add_epi32(high, _mm256_madd_epi16(load_i16x16(w_high), x));
            }
            if let Ok(full) = <&mut [f32; FUSED_ROWS_MAX]>::try_from(&mut *dst) {
                let (out_low, out_high) = full.split_at_mut(8);
                store_f32x8(out_low, low, scale_low);
                store_f32x8(out_high, high, scale_high);
            } else {
                let (out_low, out_high) = row_values.split_at_mut(8);
                store_f32x8(out_low, low, scale_low);
                store_f32x8(out_high, high, scale_high);
                dst.copy_from_slice(&row_values[..rows]);
            }
            cursor.advance(input);
        }
    }

    /// Loads sixteen 16-bit integers.
    #[target_feature(enable = "avx2")]
    #[inline]
    #[allow(unsafe_code)]
    fn load_i16x16(values: &[i16]) -> __m256i {
        let values: &[i16; 16] = values.as_chunks::<16>().0.first().unwrap_or(&[0; 16]);
        // SAFETY: `values` refers to 32 initialised, readable bytes, exactly
        // the width of the load, and `_mm256_loadu_si256` has no alignment
        // requirement.
        unsafe { _mm256_loadu_si256(values.as_ptr().cast()) }
    }

    /// Loads eight 32-bit integers.
    #[target_feature(enable = "avx2")]
    #[inline]
    #[allow(unsafe_code)]
    fn load_i32x8(values: &[i32]) -> __m256i {
        let values: &[i32; 8] = values.as_chunks::<8>().0.first().unwrap_or(&[0; 8]);
        // SAFETY: `values` refers to 32 initialised, readable bytes, exactly
        // the width of the load, and `_mm256_loadu_si256` has no alignment
        // requirement.
        unsafe { _mm256_loadu_si256(values.as_ptr().cast()) }
    }

    /// Loads eight floats as raw 32-bit lanes.
    #[target_feature(enable = "avx2")]
    #[inline]
    #[allow(unsafe_code)]
    fn load_i32x8_bits(values: &[f32]) -> __m256i {
        let values: &[f32; 8] = values.as_chunks::<8>().0.first().unwrap_or(&[0.0; 8]);
        // SAFETY: `values` refers to 32 initialised, readable bytes, exactly
        // the width of the load, and `_mm256_loadu_si256` has no alignment
        // requirement.
        unsafe { _mm256_loadu_si256(values.as_ptr().cast()) }
    }

    /// Stores `sums as f32 * scale` (eight lanes) into `out`.
    #[target_feature(enable = "avx2")]
    #[inline]
    #[allow(unsafe_code)]
    fn store_f32x8(out: &mut [f32], sums: __m256i, scale: __m256i) {
        let Some(out) = out.as_chunks_mut::<8>().0.first_mut() else {
            return;
        };
        let scale = std::arch::x86_64::_mm256_castsi256_ps(scale);
        let value = _mm256_mul_ps(_mm256_cvtepi32_ps(sums), scale);
        // SAFETY: `out` is 32 writable bytes, exactly the width of the
        // store, and `_mm256_storeu_ps` has no alignment requirement.
        unsafe { _mm256_storeu_ps(out.as_mut_ptr(), value) }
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
    use super::super::{convolve, dense};
    use super::*;

    fn weights(rows: usize, cols: usize, seed: u32) -> Weights {
        let mut state = seed;
        let mut next = || {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            ((state >> 16) % 255) as i32 - 127
        };
        let values: Vec<i8> = (0..rows * (cols + 1)).map(|_| next() as i8).collect();
        let scales: Vec<f64> = (0..rows).map(|r| 0.01 * (r + 1) as f64).collect();
        Weights::from_int_rows(rows, cols + 1, &values, &scales)
    }

    fn plane(height: usize, width: usize, depth: usize, seed: usize) -> Plane {
        let mut p = Plane::zeros(height, width, depth).unwrap();
        for (i, v) in p.data.iter_mut().enumerate() {
            *v = (((i * 37 + seed * 11) % 255) as i32 - 127) as i8;
        }
        p
    }

    #[test]
    fn fused_matches_convolve_then_dense() {
        let shapes = [
            (36, 50, 1, 1, 1, 16),
            (5, 7, 1, 1, 1, 3),
            (1, 1, 1, 1, 1, 16),
            (4, 9, 2, 1, 2, 11),
            (3, 3, 1, 2, 0, 1),
        ];
        for (seed, &(height, width, depth, hx, hy, rows)) in shapes.iter().enumerate() {
            let input = plane(height, width, depth, seed);
            let taps = (2 * hx + 1) * (2 * hy + 1) * depth;
            let w = weights(rows, taps, seed as u32 + 3);
            assert!(fits(&input, hx, hy, &w));
            for activation in [Activation::Tanh, Activation::Logistic, Activation::Relu] {
                let expected = dense(&convolve(&input, hx, hy).unwrap(), activation, &w).unwrap();
                let fused = conv_dense(&input, hx, hy, activation, &w).unwrap();
                assert_eq!(fused, expected, "{height}x{width}x{depth} {hx},{hy} {rows}");
                let mut portable = vec![0f32; height * width * rows];
                let mut fast = portable.clone();
                let window = Window {
                    half_x: hx,
                    half_y: hy,
                };
                let t = transpose(&w);
                sums_portable(&input, &window, &t, &w, 0, &mut portable);
                sums(&input, &window, &t, &w, 0, &mut fast);
                assert_eq!(portable, fast);
            }
        }
    }

    #[test]
    fn oversized_layers_do_not_fit() {
        let input = plane(4, 4, 1, 0);
        assert!(!fits(&input, 1, 1, &weights(FUSED_ROWS_MAX + 1, 9, 1)));
        assert!(!fits(&input, 1, 1, &weights(4, 10, 1)));
        let deep = plane(2, 2, 8, 0);
        assert!(!fits(&deep, 1, 1, &weights(4, 72, 1)));
        assert!(fits(&plane(2, 2, 7, 0), 1, 1, &weights(4, 63, 1)));
    }
}
