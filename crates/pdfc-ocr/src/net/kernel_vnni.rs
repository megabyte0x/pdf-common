//! AVX-512 VNNI version of the matrix kernel, used only after run-time
//! detection of the features. The `unsafe` code is the call into the
//! `#[target_feature]` function and the unaligned loads and stores in
//! [`load512`] and [`store512`], each of which touches exactly the bytes of
//! the array it is given.
//!
//! One `vpdpbusd` multiplies sixteen rows by four columns: it takes four
//! unsigned input bytes (broadcast) and four signed weight bytes per row
//! and adds their products to a 32-bit sum, with no intermediate
//! saturation. The inputs are signed, so each is offset by 128 (flipping
//! its top bit), and every row's sum starts from
//! [`Weights::unsigned_offset`], the bias minus 128 times the row's weight
//! sum. The sums wrap modulo 2^32 like the integer additions they stand
//! for, so the final sum equals the portable kernel's exactly (it fits in
//! 32 bits, see [`super::kernel::COLUMNS_MAX`]).
//!
//! The weights are read in [`Weights::quad_panel`] order. Two blocks of
//! sixteen rows and four inputs are processed together (eight sums), so
//! each weight load serves four inputs; a single remaining input is
//! multiplied by four row blocks at once to keep enough sums in flight.

use std::arch::x86_64::{
    __m512, __m512i, _mm512_cvtepi32_ps, _mm512_dpbusd_epi32, _mm512_loadu_ps, _mm512_loadu_si512,
    _mm512_mul_ps, _mm512_set1_epi32, _mm512_storeu_ps,
};

use crate::model::weights::{ROW_BLOCK, Weights};

/// Inputs processed together by the main loop.
const INPUTS_BLOCK: usize = 4;
/// Row blocks processed together by the main loop.
const BLOCKS_PAIR: usize = 2;
/// Row blocks processed together for a single input.
const BLOCKS_SINGLE: usize = 4;
/// Bytes of weights for one row block and one group of four columns.
const QUAD_BYTES: usize = 4 * ROW_BLOCK;
const _: () = assert!(ROW_BLOCK == 16 && QUAD_BYTES == 64);

/// Whether this CPU can run [`gemm`].
pub(super) fn available() -> bool {
    std::arch::is_x86_feature_detected!("avx512f")
        && std::arch::is_x86_feature_detected!("avx512vnni")
}

/// Same contract as [`super::kernel::gemm_portable`].
#[allow(unsafe_code)]
pub(super) fn gemm(weights: &Weights, inputs: &[i8], count: usize, out: &mut [f32]) {
    assert!(available());
    assert_eq!(inputs.len(), count * weights.stride());
    assert_eq!(out.len(), count * weights.rows());
    assert_eq!(weights.stride() % 4, 0);
    let words = unsigned_words(inputs);
    // SAFETY: AVX-512F and AVX-512 VNNI support was checked just above; the
    // function reads and writes memory only through bounds-checked slices
    // and array references.
    unsafe { gemm_vnni(weights, &words, count, out) }
}

/// Packs each group of four inputs, offset by 128 to be unsigned, into
/// one 32-bit word ready to be broadcast.
fn unsigned_words(inputs: &[i8]) -> Vec<i32> {
    let (quads, rest) = inputs.as_chunks::<4>();
    debug_assert_eq!(rest, []);
    quads
        .iter()
        .map(|q| i32::from_le_bytes(q.map(|x| x.cast_unsigned() ^ 0x80)))
        .collect()
}

#[target_feature(enable = "avx512f,avx512vnni")]
fn gemm_vnni(weights: &Weights, words: &[i32], count: usize, out: &mut [f32]) {
    let quads = weights.stride() / 4;
    let rows = weights.rows();
    let block_bytes = quads * QUAD_BYTES;
    let blocks = weights.quad_panel().len() / block_bytes.max(1);
    debug_assert_eq!(words.len(), count * quads);
    let panel =
        |block: usize| &weights.quad_panel()[block * block_bytes..(block + 1) * block_bytes];
    let mut j = 0;
    while j + INPUTS_BLOCK <= count {
        let inputs: [&[i32]; INPUTS_BLOCK] =
            std::array::from_fn(|n| &words[(j + n) * quads..(j + n + 1) * quads]);
        let mut block = 0;
        while block + BLOCKS_PAIR <= blocks {
            let panels = std::array::from_fn(|b| panel(block + b));
            let sums = block_sums::<BLOCKS_PAIR, INPUTS_BLOCK>(weights, block, panels, inputs);
            for (n, sums) in sums.iter().enumerate() {
                let dst = &mut out[(j + n) * rows..(j + n + 1) * rows];
                for (b, sum) in sums.iter().enumerate() {
                    finish(*sum, weights, block + b, dst);
                }
            }
            block += BLOCKS_PAIR;
        }
        while block < blocks {
            let sums = block_sums::<1, INPUTS_BLOCK>(weights, block, [panel(block)], inputs);
            for (n, sums) in sums.iter().enumerate() {
                finish(
                    sums[0],
                    weights,
                    block,
                    &mut out[(j + n) * rows..(j + n + 1) * rows],
                );
            }
            block += 1;
        }
        j += INPUTS_BLOCK;
    }
    while j < count {
        let input = [&words[j * quads..(j + 1) * quads]];
        let dst = &mut out[j * rows..(j + 1) * rows];
        let mut block = 0;
        while block + BLOCKS_SINGLE <= blocks {
            let panels = std::array::from_fn(|b| panel(block + b));
            let sums = block_sums::<BLOCKS_SINGLE, 1>(weights, block, panels, input);
            for (b, sum) in sums[0].iter().enumerate() {
                finish(*sum, weights, block + b, dst);
            }
            block += BLOCKS_SINGLE;
        }
        while block < blocks {
            let sums = block_sums::<1, 1>(weights, block, [panel(block)], input);
            finish(sums[0][0], weights, block, dst);
            block += 1;
        }
        j += 1;
    }
}

/// Integer sums of `B` row blocks (starting at `first_block`, whose
/// weights are `panels`) against `N` inputs (as unsigned words).
#[target_feature(enable = "avx512f,avx512vnni")]
#[inline]
fn block_sums<const B: usize, const N: usize>(
    weights: &Weights,
    first_block: usize,
    panels: [&[i8]; B],
    inputs: [&[i32]; N],
) -> [[__m512i; B]; N] {
    let offset = weights.unsigned_offset();
    let starts: [__m512i; B] = std::array::from_fn(|b| {
        let first = (first_block + b) * ROW_BLOCK;
        load512_i32(&offset[first..first + ROW_BLOCK])
    });
    let mut acc = [starts; N];
    let chunks: [&[[i8; QUAD_BYTES]]; B] = panels.map(|p| p.as_chunks::<QUAD_BYTES>().0);
    let quads = inputs[0].len();
    debug_assert!(chunks.iter().all(|c| c.len() == quads));
    debug_assert!(inputs.iter().all(|i| i.len() == quads));
    for k in 0..quads {
        let w: [__m512i; B] = std::array::from_fn(|b| load512(&chunks[b][k]));
        for (lanes, input) in acc.iter_mut().zip(inputs) {
            let x = _mm512_set1_epi32(input[k]);
            for (sum, &w) in lanes.iter_mut().zip(&w) {
                *sum = _mm512_dpbusd_epi32(*sum, x, w);
            }
        }
    }
    acc
}

/// Converts the sums of row block `block` for one input to floats and
/// writes the rows that exist into `out` (that input's outputs).
#[target_feature(enable = "avx512f")]
#[inline]
fn finish(sums: __m512i, weights: &Weights, block: usize, out: &mut [f32]) {
    let first = block * ROW_BLOCK;
    let scale = load512_f32(&weights.scale_padded()[first..first + ROW_BLOCK]);
    let value = _mm512_mul_ps(_mm512_cvtepi32_ps(sums), scale);
    let rest = &mut out[first..];
    if let Some(full) = rest.as_chunks_mut::<ROW_BLOCK>().0.first_mut() {
        store512(full, value);
    } else {
        let mut values = [0f32; ROW_BLOCK];
        store512(&mut values, value);
        rest.copy_from_slice(&values[..rest.len()]);
    }
}

/// Loads 64 weight bytes.
#[target_feature(enable = "avx512f")]
#[inline]
#[allow(unsafe_code)]
fn load512(bytes: &[i8; QUAD_BYTES]) -> __m512i {
    // SAFETY: `bytes` refers to 64 initialised, readable bytes, exactly the
    // width of the load, and `_mm512_loadu_si512` has no alignment
    // requirement.
    unsafe { _mm512_loadu_si512(bytes.as_ptr().cast()) }
}

/// Loads sixteen 32-bit integers.
#[target_feature(enable = "avx512f")]
#[inline]
#[allow(unsafe_code)]
fn load512_i32(values: &[i32]) -> __m512i {
    let values: &[i32; ROW_BLOCK] = values
        .as_chunks::<ROW_BLOCK>()
        .0
        .first()
        .unwrap_or(&[0; ROW_BLOCK]);
    // SAFETY: `values` refers to 64 initialised, readable bytes, exactly the
    // width of the load, and `_mm512_loadu_si512` has no alignment
    // requirement.
    unsafe { _mm512_loadu_si512(values.as_ptr().cast()) }
}

/// Loads sixteen floats.
#[target_feature(enable = "avx512f")]
#[inline]
#[allow(unsafe_code)]
fn load512_f32(values: &[f32]) -> __m512 {
    let values: &[f32; ROW_BLOCK] = values
        .as_chunks::<ROW_BLOCK>()
        .0
        .first()
        .unwrap_or(&[0.0; ROW_BLOCK]);
    // SAFETY: `values` refers to 64 initialised, readable bytes, exactly the
    // width of the load, and `_mm512_loadu_ps` has no alignment requirement.
    unsafe { _mm512_loadu_ps(values.as_ptr()) }
}

/// Stores sixteen floats.
#[target_feature(enable = "avx512f")]
#[inline]
#[allow(unsafe_code)]
fn store512(out: &mut [f32; ROW_BLOCK], value: __m512) {
    // SAFETY: `out` is 64 writable bytes, exactly the width of the store,
    // and `_mm512_storeu_ps` has no alignment requirement.
    unsafe { _mm512_storeu_ps(out.as_mut_ptr(), value) }
}
