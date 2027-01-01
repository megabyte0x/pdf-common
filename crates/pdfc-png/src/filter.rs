//! Scanline filters (PNG specification, clause 7.3 and 9): reconstruction
//! for decoding, filtering and adaptive filter selection for encoding.
//!
//! Every function works on one scanline without its filter-type byte.
//! `stride` is the filter look-back distance in bytes (1 to 8); the
//! previous line of the first row is all zeros.

use crate::DecodeError;

/// The five scanline filter types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FilterType {
    /// No prediction (type 0).
    None,
    /// Predict from the byte one pixel to the left (type 1).
    Sub,
    /// Predict from the byte above (type 2).
    Up,
    /// Predict from the mean of left and above (type 3).
    Average,
    /// Predict with the Paeth predictor (type 4).
    Paeth,
}

impl FilterType {
    /// All filter types, in code order.
    pub const ALL: [Self; 5] = [Self::None, Self::Sub, Self::Up, Self::Average, Self::Paeth];

    /// The filter-type byte that starts a scanline.
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Self::None => 0,
            Self::Sub => 1,
            Self::Up => 2,
            Self::Average => 3,
            Self::Paeth => 4,
        }
    }

    /// The filter type with code `code`, if it is one.
    #[must_use]
    pub const fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::None),
            1 => Some(Self::Sub),
            2 => Some(Self::Up),
            3 => Some(Self::Average),
            4 => Some(Self::Paeth),
            _ => None,
        }
    }
}

/// Largest filter look-back distance: 8 bytes (16-bit RGBA).
pub(crate) const STRIDE_MAX_BYTES: usize = 8;

/// The Paeth predictor of the specification: `a` left, `b` above, `c`
/// above-left.
///
/// Computed in bytes so that it vectorizes 16 or 32 lanes wide. With
/// `p = a + b - c`, the specification's distances are `|p - a| = |b - c|`,
/// `|p - b| = |a - c|` and `|p - c| = |(b - c) + (a - c)|`; the last is the
/// sum of the first two when `b - c` and `a - c` have the same sign and
/// their difference otherwise. A saturated sum still compares as at least
/// either addend, which is all the selection needs.
#[inline(always)]
#[allow(clippy::needless_bitwise_bool)] // Branch-free on purpose.
pub(crate) fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let distance_a = b.max(c) - b.min(c);
    let distance_b = a.max(c) - a.min(c);
    let same_sign = (b >= c) == (a >= c);
    let distance_c = if same_sign {
        distance_a.saturating_add(distance_b)
    } else {
        distance_a.max(distance_b) - distance_a.min(distance_b)
    };
    let b_or_c = if distance_b <= distance_c { b } else { c };
    if (distance_a <= distance_b) & (distance_a <= distance_c) {
        a
    } else {
        b_or_c
    }
}

/// Calls `$function::<N>` for the run-time stride `N` in 1..=8.
macro_rules! dispatch_stride {
    ($stride:expr, $function:ident, $($arg:expr),*) => {
        match $stride {
            1 => $function::<1>($($arg),*),
            2 => $function::<2>($($arg),*),
            3 => $function::<3>($($arg),*),
            4 => $function::<4>($($arg),*),
            6 => $function::<6>($($arg),*),
            8 => $function::<8>($($arg),*),
            // Strides 5 and 7 do not occur: no format has 5 or 7 bytes per pixel.
            _ => unreachable!("filter stride {} is not a PNG pixel size", $stride),
        }
    };
}

/// Reconstructs the row at `offset` into the start of the settled buffer.
/// Each group is loaded before its possibly overlapping output is written.
///
/// Uses the AVX2 build of the kernels when the CPU has it.
pub(crate) fn unfilter_row(
    filter: u8,
    stride: usize,
    prev: &[u8],
    offset: usize,
    data: &mut [u8],
) -> Result<(), DecodeError> {
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("avx2") && !portable_only() {
        #[allow(unsafe_code)]
        // SAFETY: `unfilter_row_avx2` only requires `avx2`, checked just
        // above.
        return unsafe { unfilter_row_avx2(filter, stride, prev, offset, data) };
    }
    unfilter_row_generic(filter, stride, prev, offset, data)
}

/// [`unfilter_row_generic`] compiled with AVX2.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn unfilter_row_avx2(
    filter: u8,
    stride: usize,
    prev: &[u8],
    offset: usize,
    data: &mut [u8],
) -> Result<(), DecodeError> {
    unfilter_row_generic(filter, stride, prev, offset, data)
}

#[cfg(test)]
thread_local! {
    /// Set by tests to run the portable build of the kernels.
    pub(crate) static PORTABLE_ONLY: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
}

/// Whether a test asked for the portable build of the kernels.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
pub(crate) fn portable_only() -> bool {
    #[cfg(test)]
    return PORTABLE_ONLY.get();
    #[cfg(not(test))]
    false
}

/// Body of [`unfilter_row`]; force-inlined into each build.
#[inline(always)]
fn unfilter_row_generic(
    filter: u8,
    stride: usize,
    prev: &[u8],
    offset: usize,
    data: &mut [u8],
) -> Result<(), DecodeError> {
    assert!((1..=STRIDE_MAX_BYTES).contains(&stride));
    assert_eq!(data.len() - offset, prev.len());
    assert!(prev.len().is_multiple_of(stride));
    match FilterType::from_code(filter) {
        Some(FilterType::None) => data.copy_within(offset.., 0),
        Some(FilterType::Sub) => dispatch_stride!(stride, unfilter_sub, offset, data),
        Some(FilterType::Up) => unfilter_up(prev, offset, data),
        Some(FilterType::Average) => dispatch_stride!(stride, unfilter_average, prev, offset, data),
        Some(FilterType::Paeth) => dispatch_stride!(stride, unfilter_paeth, prev, offset, data),
        None => return Err(DecodeError::InvalidFilter(filter)),
    }
    Ok(())
}

#[inline(always)]
fn unfilter_sub<const N: usize>(offset: usize, data: &mut [u8]) {
    const LANES: usize = 16;
    let mut left = [0u8; N];
    let mut x = 0;
    let len = data.len() - offset;
    // Each doubling adds the preceding partial sum in the same channel.
    let group = LANES / N * N;
    while x + LANES <= len {
        let mut sum = [0u8; LANES];
        sum.copy_from_slice(&data[offset + x..offset + x + LANES]);
        let mut step = N;
        while step < LANES {
            let before = sum;
            for i in step..LANES {
                sum[i] = before[i].wrapping_add(before[i - step]);
            }
            step *= 2;
        }
        for i in 0..group {
            sum[i] = sum[i].wrapping_add(left[i % N]);
        }
        data[x..x + group].copy_from_slice(&sum[..group]);
        left.copy_from_slice(&sum[group - N..group]);
        x += group;
    }
    while x < len {
        for k in 0..N {
            left[k] = left[k].wrapping_add(data[offset + x + k]);
            data[x + k] = left[k];
        }
        x += N;
    }
}

#[inline(always)]
fn unfilter_up(prev: &[u8], offset: usize, data: &mut [u8]) {
    const BLOCK: usize = 64;
    let (blocks, tail) = prev.as_chunks::<BLOCK>();
    let mut x = 0;
    for above in blocks {
        let mut sum = [0u8; BLOCK];
        let input = &data[offset + x..offset + x + BLOCK];
        for k in 0..BLOCK {
            sum[k] = input[k].wrapping_add(above[k]);
        }
        data[x..x + BLOCK].copy_from_slice(&sum);
        x += BLOCK;
    }
    for &above in tail {
        data[x] = data[offset + x].wrapping_add(above);
        x += 1;
    }
}

#[inline(always)]
fn unfilter_average<const N: usize>(prev: &[u8], offset: usize, data: &mut [u8]) {
    #[cfg(all(
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little"
    ))]
    if matches!(N, 2 | 4) {
        // SAFETY: this build requires NEON. All loads and stores use checked slices.
        #[allow(unsafe_code)]
        unsafe {
            average_neon::<N>(prev, offset, data);
        }
        return;
    }
    if N == 1 {
        average_bytes(prev, offset, data);
        return;
    }
    let mut left = [0u8; N];
    for (i, above) in prev.as_chunks::<N>().0.iter().enumerate() {
        let x = i * N;
        let input = &data[offset + x..offset + x + N];
        for k in 0..N {
            left[k] = input[k].wrapping_add(left[k].midpoint(above[k]));
        }
        data[x..x + N].copy_from_slice(&left);
    }
}

/// Spreads the four bytes of `word` to the 16-bit lanes of a word.
#[inline(always)]
fn spread_bytes(word: [u8; 4]) -> u64 {
    let x = u64::from(u32::from_le_bytes(word));
    let x = (x | x << 16) & 0x0000_FFFF_0000_FFFF;
    (x | x << 8) & 0x00FF_00FF_00FF_00FF
}

/// Average reconstruction of one-byte pixels.
///
/// With one byte per pixel every byte waits for the one before it, so the
/// row runs at the latency of one step. The step here is a single add of a
/// shifted value. The running byte is kept as the top byte of a 32-bit
/// word, `left`, whose lower bits hold what earlier halvings shifted out:
/// with `a` the top byte, `left >> 1` is `a << 23` plus less than
/// `1 << 23`, so adding `above << 23` puts `(a + above) / 2`, rounded
/// down, in the top byte with no carry into it from below, and adding
/// `input << 24` wraps at the top of the word as the filter's sum wraps at
/// 256. Both additions are one term, `(2 * input + above) << 23`, which
/// does not depend on the previous byte; the terms of four bytes are
/// formed together in 16-bit lanes.
#[inline(always)]
fn average_bytes(prev: &[u8], offset: usize, data: &mut [u8]) {
    const GROUP: usize = 4;
    let mut left = 0u32;
    let mut x = 0;
    for above in prev.as_chunks::<GROUP>().0 {
        let mut input = [0u8; GROUP];
        input.copy_from_slice(&data[offset + x..offset + x + GROUP]);
        // Each lane is at most 3 * 255.
        let terms = 2 * spread_bytes(input) + spread_bytes(*above);
        let mut output = 0u32;
        for k in 0..GROUP {
            // The lanes above lane `k` are shifted out of the 32 bits.
            let term = ((terms >> (16 * k)) as u32) << 23;
            left = term.wrapping_add(left >> 1);
            output |= (left >> 24) << (8 * k);
        }
        data[x..x + GROUP].copy_from_slice(&output.to_le_bytes());
        x += GROUP;
    }
    let mut left = (left >> 24) as u8;
    while x < prev.len() {
        left = data[offset + x].wrapping_add(left.midpoint(prev[x]));
        data[x] = left;
        x += 1;
    }
}

#[cfg(all(
    target_arch = "aarch64",
    target_feature = "neon",
    target_endian = "little"
))]
#[target_feature(enable = "neon")]
fn average_neon<const N: usize>(prev: &[u8], offset: usize, data: &mut [u8]) {
    use core::arch::aarch64::{
        vadd_u8, vcreate_u8, vdup_n_u8, vget_lane_u32, vhadd_u8, vreinterpret_u32_u8,
    };
    const PIXELS: usize = 8;
    let mut left = vdup_n_u8(0);
    let mut x = 0;
    // Hold the complete group until all overlapping input has been read.
    while x + N * PIXELS + 4 - N <= prev.len() {
        let load = |s: &[u8]| u32::from_le_bytes([s[0], s[1], s[2], s[3]]) as u64;
        let mut output = [[0u8; N]; PIXELS];
        let above = &prev[x..x + N * PIXELS + 4 - N];
        let input = &data[offset + x..offset + x + N * PIXELS + 4 - N];
        for (i, pixel) in output.iter_mut().enumerate() {
            let up = vcreate_u8(load(&above[i * N..]));
            let delta = vcreate_u8(load(&input[i * N..]));
            left = vadd_u8(delta, vhadd_u8(left, up));
            let bytes = vget_lane_u32::<0>(vreinterpret_u32_u8(left)).to_le_bytes();
            pixel.copy_from_slice(&bytes[..N]);
        }
        data[x..x + N * PIXELS].copy_from_slice(output.as_flattened());
        x += N * PIXELS;
    }
    let mut bytes = vget_lane_u32::<0>(vreinterpret_u32_u8(left)).to_le_bytes();
    while x < prev.len() {
        for k in 0..N {
            bytes[k] = data[offset + x + k].wrapping_add(bytes[k].midpoint(prev[x + k]));
            data[x + k] = bytes[k];
        }
        x += N;
    }
}

/// Bytes loaded at once by the Paeth shortcuts.
const PAETH_LOAD_BYTES: usize = 16;

/// Reads [`PAETH_LOAD_BYTES`] bytes at `at` as one integer.
#[inline(always)]
fn load_wide(bytes: &[u8], at: usize) -> u128 {
    let mut word = [0u8; PAETH_LOAD_BYTES];
    word.copy_from_slice(&bytes[at..at + PAETH_LOAD_BYTES]);
    u128::from_le_bytes(word)
}

/// Reconstructs a Paeth row.
///
/// The predictor is serial, one pixel after another, so whole groups of
/// pixels (the most that fit in 16 bytes) take one of two shortcuts when
/// they can. Both are common in flat or repeated regions:
///
/// * The pixel to the left equals the one above it (`a == c`) and the
///   group's filtered bytes are zero. Then Paeth predicts `b`, the pixel is
///   `b`, and the same holds for the next pixel: the group is a copy of the
///   row above.
/// * The row above does not change over the group (`b == c` for every
///   pixel). Then the distance to `a` is zero and Paeth predicts `a`: the
///   group is reconstructed like a Sub row.
#[allow(clippy::needless_bitwise_bool)]
#[inline(always)]
fn unfilter_paeth<const N: usize>(prev: &[u8], offset: usize, data: &mut [u8]) {
    let group = PAETH_LOAD_BYTES / N * N;
    let group_mask = u128::MAX >> (8 * (PAETH_LOAD_BYTES - group));
    let len = prev.len();
    let mut left = [0u8; N];
    let mut above_left = [0u8; N];
    let mut x = 0;
    while x < len {
        let mut end = len;
        if x + PAETH_LOAD_BYTES <= len {
            end = x + group;
            let above = load_wide(prev, x);
            let input = load_wide(data, offset + x);
            if input & group_mask == 0 && left == above_left {
                data[x..end].copy_from_slice(&above.to_le_bytes()[..group]);
                left.copy_from_slice(&data[end - N..end]);
                above_left = left;
                x = end;
                continue;
            }
            if x >= N && (load_wide(prev, x - N) ^ above) & group_mask == 0 {
                let input = input.to_le_bytes();
                let mut output = [0u8; PAETH_LOAD_BYTES];
                for i in 0..group / N {
                    for k in 0..N {
                        left[k] = left[k].wrapping_add(input[i * N + k]);
                        output[i * N + k] = left[k];
                    }
                }
                data[x..end].copy_from_slice(&output[..group]);
                above_left.copy_from_slice(&prev[end - N..end]);
                x = end;
                continue;
            }
        }
        #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
        if N >= 3 && x + PAETH_LOAD_BYTES <= len {
            let above = load_wide(prev, x);
            let input = load_wide(data, offset + x);
            // SAFETY: this build requires SSE2, which every x86-64
            // processor has. The function touches no memory.
            #[allow(unsafe_code)]
            let (output, last, last_above) =
                unsafe { paeth_group_sse2::<N>(above, input, left, above_left) };
            data[x..end].copy_from_slice(&output.to_le_bytes()[..group]);
            (left, above_left) = (last, last_above);
            x = end;
            continue;
        }
        let mut a16 = left.map(i16::from);
        let mut c16 = above_left.map(i16::from);
        while x < end {
            let input = &data[offset + x..offset + x + N];
            let above = &prev[x..x + N];
            for k in 0..N {
                let (a, b, c) = (a16[k], i16::from(above[k]), c16[k]);
                // With p = a + b - c: |p - a| = |b - c| does not depend on
                // `a`, which keeps the per-pixel dependency chain short.
                let distance_a = (b - c).abs();
                let a_minus_c = a - c;
                let distance_b = a_minus_c.abs();
                let distance_c = (a_minus_c + (b - c)).abs();
                let b_or_c = if distance_b <= distance_c { b } else { c };
                let pick_a = (distance_a <= distance_b) & (distance_a <= distance_c);
                let predicted = if pick_a { a } else { b_or_c };
                a16[k] = i16::from(input[k].wrapping_add(predicted as u8));
                c16[k] = b;
            }
            for k in 0..N {
                data[x + k] = a16[k] as u8;
            }
            x += N;
        }
        left = a16.map(|v| v as u8);
        above_left = c16.map(|v| v as u8);
    }
}

/// The Paeth reconstruction of one group of whole pixels, the most that
/// fit in [`PAETH_LOAD_BYTES`] bytes, one pixel at a time with one SSE2
/// evaluation of the predictor for all its bytes. `above` and `input` hold
/// the row above and the filtered bytes of the group; `left` and
/// `above_left` are the reconstructed pixel before the group and the one
/// above it. Returns the reconstructed group (in its low bytes) and that
/// same pair for its last pixel. Pixels of one or two bytes are faster
/// in the scalar loop.
#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
#[target_feature(enable = "sse2")]
fn paeth_group_sse2<const N: usize>(
    above: u128,
    input: u128,
    left: [u8; N],
    above_left: [u8; N],
) -> (u128, [u8; N], [u8; N]) {
    use core::arch::x86_64::{_mm_add_epi8, _mm_cvtsi64_si128, _mm_cvtsi128_si64};

    let pixel_bits = 8 * N as u32;
    let pixel_mask = u64::MAX >> (64 - pixel_bits);
    let lanes = |pixel: [u8; N]| {
        let mut word = [0u8; 8];
        word[..N].copy_from_slice(&pixel);
        u64::from_le_bytes(word)
    };
    let mut a = _mm_cvtsi64_si128(lanes(left) as i64);
    let mut c = _mm_cvtsi64_si128(lanes(above_left) as i64);
    let mut output = 0u128;
    for i in 0..PAETH_LOAD_BYTES / N {
        let shift = pixel_bits * i as u32;
        // Lanes past the pixel hold later bytes; every lane is computed
        // on its own and only the pixel's lanes are kept.
        let b = _mm_cvtsi64_si128((above >> shift) as i64);
        let delta = _mm_cvtsi64_si128((input >> shift) as i64);
        a = _mm_add_epi8(crate::wave::sse2::paeth_predictor(a, b, c), delta);
        output |= u128::from(_mm_cvtsi128_si64(a) as u64 & pixel_mask) << shift;
        c = b;
    }
    let bytes = |x: i64| -> [u8; N] {
        let word = x.to_le_bytes();
        core::array::from_fn(|k| word[k])
    };
    (
        output,
        bytes(_mm_cvtsi128_si64(a)),
        bytes(_mm_cvtsi128_si64(c)),
    )
}

/// Filters one scanline: `out` receives `row` minus the prediction from
/// `prev` (the previous unfiltered line) under `filter`.
pub(crate) fn filter_row(
    filter: FilterType,
    stride: usize,
    prev: &[u8],
    row: &[u8],
    out: &mut [u8],
) {
    assert!((1..=STRIDE_MAX_BYTES).contains(&stride));
    assert!(prev.len() == row.len() && out.len() == row.len());
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("avx2") {
        #[allow(unsafe_code)]
        // SAFETY: `filter_row_avx2` only requires `avx2`, checked just
        // above.
        return unsafe { filter_row_avx2(filter, stride, prev, row, out) };
    }
    filter_row_generic(filter, stride, prev, row, out);
}

/// [`filter_row_generic`] compiled with AVX2.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn filter_row_avx2(filter: FilterType, stride: usize, prev: &[u8], row: &[u8], out: &mut [u8]) {
    filter_row_generic(filter, stride, prev, row, out);
}

/// Body of [`filter_row`], written as data-parallel loops so that they
/// vectorize; force-inlined into each build.
#[inline(always)]
fn filter_row_generic(filter: FilterType, stride: usize, prev: &[u8], row: &[u8], out: &mut [u8]) {
    let split = stride.min(row.len());
    let (row_head, _) = row.split_at(split);
    let (out_head, out_tail) = out.split_at_mut(split);
    let (prev_head, _) = prev.split_at(split);
    let row_left = &row[..row.len() - split];
    let prev_left = &prev[..prev.len() - split];
    let row_tail = &row[split..];
    let prev_tail = &prev[split..];
    match filter {
        FilterType::None => out.copy_from_slice(row),
        FilterType::Sub => {
            out_head.copy_from_slice(row_head);
            for ((o, &x), &a) in out_tail.iter_mut().zip(row_tail).zip(row_left) {
                *o = x.wrapping_sub(a);
            }
        }
        FilterType::Up => {
            for ((o, &x), &b) in out.iter_mut().zip(row).zip(prev) {
                *o = x.wrapping_sub(b);
            }
        }
        FilterType::Average => {
            for ((o, &x), &b) in out_head.iter_mut().zip(row_head).zip(prev_head) {
                *o = x.wrapping_sub(b >> 1);
            }
            let tails = row_tail.iter().zip(prev_tail).zip(row_left);
            for (o, ((&x, &b), &a)) in out_tail.iter_mut().zip(tails) {
                *o = x.wrapping_sub((a & b) + ((a ^ b) >> 1));
            }
        }
        FilterType::Paeth => {
            for ((o, &x), &b) in out_head.iter_mut().zip(row_head).zip(prev_head) {
                *o = x.wrapping_sub(b);
            }
            let tails = row_tail
                .iter()
                .zip(prev_tail)
                .zip(row_left.iter().zip(prev_left));
            for (o, ((&x, &b), (&a, &c))) in out_tail.iter_mut().zip(tails) {
                *o = x.wrapping_sub(paeth(a, b, c));
            }
        }
    }
}

/// Sum of the filtered bytes read as signed values, in absolute value: the
/// "minimum sum of absolute differences" heuristic's cost of a scanline.
#[cfg(test)]
pub(crate) fn absolute_sum(filtered: &[u8]) -> u64 {
    filtered.iter().map(|&byte| u64::from(cost(byte))).sum()
}

/// Bytes per block of [`filter_costs`].
const COST_BLOCK_BYTES: usize = 1 << 16;
/// Bytes per counted block when costs are sampled.
const SAMPLE_BYTES: usize = 128;
/// One block in this many is counted when costs are sampled.
const SAMPLE_PERIOD: usize = 8;
const _: () = assert!(SAMPLE_BYTES <= COST_BLOCK_BYTES);
/// Lanes of the cost kernel's accumulators.
const COST_LANES: usize = 16;
/// Lane groups summed in `u16` lanes before they are widened: at most 128
/// per byte, 256 groups stay below `u16::MAX`.
const COST_GROUPS_MAX: usize = 256;
const _: () = assert!(COST_GROUPS_MAX * 128 <= u16::MAX as usize);
const _: () = assert!(COST_BLOCK_BYTES as u64 * 128 < u32::MAX as u64);

/// Absolute value of a filtered byte read as signed. As unsigned bytes,
/// `|v as i8|` is the smaller of `v` and `-v`.
#[inline(always)]
fn cost(byte: u8) -> u8 {
    byte.min(byte.wrapping_neg())
}

/// The sum of absolute signed residuals of `row` under each filter, in
/// [`FilterType::ALL`] order, computed in one pass without writing any
/// filtered bytes.
///
/// With `sampled`, only one block of [`SAMPLE_BYTES`] in every
/// [`SAMPLE_PERIOD`] past the first pixel is counted: an estimate at a
/// fraction of the cost.
fn filter_costs<const N: usize>(prev: &[u8], row: &[u8], sampled: bool) -> [u64; 5] {
    debug_assert_eq!(prev.len(), row.len());
    let split = N.min(row.len());
    let mut totals = [0u64; 5];
    // The first pixel has no left neighbour: a = c = 0, so Paeth predicts b.
    for (&x, &b) in row[..split].iter().zip(&prev[..split]) {
        let residuals = [
            x,
            x,
            x.wrapping_sub(b),
            x.wrapping_sub(b >> 1),
            x.wrapping_sub(b),
        ];
        for (total, residual) in totals.iter_mut().zip(residuals) {
            *total += u64::from(cost(residual));
        }
    }
    let (width, step) = if sampled {
        (SAMPLE_BYTES, SAMPLE_BYTES * SAMPLE_PERIOD)
    } else {
        (COST_BLOCK_BYTES, COST_BLOCK_BYTES)
    };
    let tail = row.len() - split;
    let (x, a) = (&row[split..], &row[..tail]);
    let (b, c) = (&prev[split..], &prev[..tail]);
    for (total, part) in totals.iter_mut().zip(costs_kernel(x, a, b, c, width, step)) {
        *total += part;
    }
    totals
}

/// The cost sums over equal-length slices of current bytes `x` and their
/// left `a`, above `b` and above-left `c` neighbours, counting the first
/// `width` bytes of every `step`; uses the AVX2 build of the kernel when
/// the CPU has it.
fn costs_kernel(x: &[u8], a: &[u8], b: &[u8], c: &[u8], width: usize, step: usize) -> [u64; 5] {
    assert!(a.len() == x.len() && b.len() == x.len() && c.len() == x.len());
    assert!(width > 0 && width.is_multiple_of(COST_LANES) && step >= width);
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("avx2") {
        #[allow(unsafe_code)]
        // SAFETY: `costs_avx2` only requires `avx2`, checked just above.
        return unsafe { costs_avx2(x, a, b, c, width, step) };
    }
    costs_generic(x, a, b, c, width, step)
}

/// [`costs_generic`] compiled with AVX2.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn costs_avx2(x: &[u8], a: &[u8], b: &[u8], c: &[u8], width: usize, step: usize) -> [u64; 5] {
    costs_generic(x, a, b, c, width, step)
}

/// Body of [`costs_kernel`], written as fixed-width lane arithmetic on
/// bytes so that it vectorizes; force-inlined into each build. The 16-bit
/// lanes are emptied into the totals before they could overflow.
#[inline(always)]
fn costs_generic(x: &[u8], a: &[u8], b: &[u8], c: &[u8], width: usize, step: usize) -> [u64; 5] {
    let length = x.len();
    let (a, b, c) = (&a[..length], &b[..length], &c[..length]);
    let mut sums = [0u64; 5];
    let mut lanes = [[0u16; COST_LANES]; 5];
    let mut groups_pending = 0;
    let mut offset = 0;
    while offset < length {
        let end = (offset + width).min(length);
        let full_end = end - (end - offset) % COST_LANES;
        let mut start = offset;
        while start < full_end {
            if groups_pending == COST_GROUPS_MAX {
                empty_lanes(&mut lanes, &mut sums);
                groups_pending = 0;
            }
            let room = COST_LANES * (COST_GROUPS_MAX - groups_pending);
            let group_end = (start + room).min(full_end);
            let groups = x[start..group_end]
                .as_chunks::<COST_LANES>()
                .0
                .iter()
                .zip(a[start..group_end].as_chunks::<COST_LANES>().0.iter())
                .zip(b[start..group_end].as_chunks::<COST_LANES>().0.iter())
                .zip(c[start..group_end].as_chunks::<COST_LANES>().0.iter());
            for (((x, a), b), c) in groups {
                for k in 0..COST_LANES {
                    let costs = residual_costs(x[k], a[k], b[k], c[k]);
                    for (lane, cost) in lanes.iter_mut().zip(costs) {
                        lane[k] += u16::from(cost);
                    }
                }
            }
            groups_pending += (group_end - start) / COST_LANES;
            start = group_end;
        }
        for k in full_end..end {
            for (sum, cost) in sums.iter_mut().zip(residual_costs(x[k], a[k], b[k], c[k])) {
                *sum += u64::from(cost);
            }
        }
        offset += step;
    }
    empty_lanes(&mut lanes, &mut sums);
    sums
}

/// Adds the lane sums to `sums` and zeroes the lanes.
#[inline(always)]
fn empty_lanes(lanes: &mut [[u16; COST_LANES]; 5], sums: &mut [u64; 5]) {
    for (sum, lane) in sums.iter_mut().zip(lanes.iter_mut()) {
        *sum += lane.iter().map(|&value| u64::from(value)).sum::<u64>();
        *lane = [0; COST_LANES];
    }
}

/// The cost of byte `x` under each filter, given its neighbours.
#[inline(always)]
fn residual_costs(x: u8, a: u8, b: u8, c: u8) -> [u8; 5] {
    let mean = (a & b) + ((a ^ b) >> 1);
    [
        cost(x),
        cost(x.wrapping_sub(a)),
        cost(x.wrapping_sub(b)),
        cost(x.wrapping_sub(mean)),
        cost(x.wrapping_sub(paeth(a, b, c))),
    ]
}

/// Picks the filter whose output has the smallest sum of absolute signed
/// residuals (the earliest in [`FilterType::ALL`] on a tie), estimated
/// from a sample of the row when `sampled`, and writes that output to
/// `out`.
pub(crate) fn filter_row_adaptive(
    stride: usize,
    prev: &[u8],
    row: &[u8],
    out: &mut [u8],
    sampled: bool,
) -> FilterType {
    assert!((1..=STRIDE_MAX_BYTES).contains(&stride));
    assert!(prev.len() == row.len() && out.len() == row.len());
    // Up has zero cost. A nonzero first pixel rules out ties with None
    // and Sub even when the remaining costs are sampled.
    if row == prev && row[..stride].iter().any(|&v| v != 0) {
        out.fill(0);
        return FilterType::Up;
    }
    let costs = dispatch_stride!(stride, filter_costs, prev, row, sampled);
    let mut best = 0;
    for (index, &cost) in costs.iter().enumerate() {
        if cost < costs[best] {
            best = index;
        }
    }
    let filter = FilterType::ALL[best];
    filter_row(filter, stride, prev, row, out);
    filter
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn paeth_reference(a: u8, b: u8, c: u8) -> u8 {
        let p = i32::from(a) + i32::from(b) - i32::from(c);
        let pa = (p - i32::from(a)).abs();
        let pb = (p - i32::from(b)).abs();
        let pc = (p - i32::from(c)).abs();
        if pa <= pb && pa <= pc {
            a
        } else if pb <= pc {
            b
        } else {
            c
        }
    }

    #[test]
    fn paeth_matches_the_specification() {
        for a in 0..=255u8 {
            for b in 0..=255u8 {
                for c in 0..=255u8 {
                    assert_eq!(paeth(a, b, c), paeth_reference(a, b, c));
                }
            }
        }
    }

    #[test]
    fn every_filter_round_trips_at_every_stride() {
        let mut seed = 0x1234_5678u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as u8
        };
        for stride in [1usize, 2, 3, 4, 6, 8] {
            let len = stride * 37;
            let prev: Vec<u8> = (0..len).map(|_| next()).collect();
            let row: Vec<u8> = (0..len).map(|_| next()).collect();
            for filter in FilterType::ALL {
                let mut filtered = vec![0; len];
                filter_row(filter, stride, &prev, &row, &mut filtered);
                for offset in [0, 1, 2, 3, 17, len] {
                    let mut back = vec![0; offset];
                    back.extend_from_slice(&filtered);
                    unfilter_row(filter.code(), stride, &prev, offset, &mut back).expect("valid");
                    assert_eq!(&back[..len], row, "{filter:?} stride {stride}");
                }
            }
            let mut out = vec![0; len];
            let mut sampled_out = vec![0; len];
            let sampled = filter_row_adaptive(stride, &prev, &row, &mut sampled_out, true);
            let mut back = sampled_out;
            unfilter_row(sampled.code(), stride, &prev, 0, &mut back).expect("valid");
            assert_eq!(back, row);
            let chosen = filter_row_adaptive(stride, &prev, &row, &mut out, false);
            // The choice has the smallest cost, the earliest on a tie.
            let costs = FilterType::ALL.map(|filter| {
                let mut filtered = vec![0; len];
                filter_row(filter, stride, &prev, &row, &mut filtered);
                absolute_sum(&filtered)
            });
            let best = costs
                .iter()
                .position(|cost| cost == costs.iter().min().unwrap());
            assert_eq!(Some(chosen as usize), best);
            let mut back = out;
            unfilter_row(chosen.code(), stride, &prev, 0, &mut back).expect("valid");
            assert_eq!(back, row);
        }
    }

    /// Rows of flat runs, partly repeating the row above: the content that
    /// the shortcuts of the serial filters are made for.
    #[test]
    fn flat_and_repeated_rows_round_trip() {
        let mut seed = 0x9E37_79B9u32;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        for stride in [1usize, 2, 3, 4, 6, 8] {
            for trial in 0..400 {
                let pixels = 1 + next() as usize % 90;
                let len = stride * pixels;
                let mut flat_row = |run_max: u32| {
                    let mut row = Vec::with_capacity(len);
                    while row.len() < len {
                        let pixel: Vec<u8> = (0..stride).map(|_| next() as u8).collect();
                        for _ in 0..=next() % run_max {
                            if row.len() < len {
                                row.extend_from_slice(&pixel);
                            }
                        }
                    }
                    row
                };
                let prev = flat_row(1 + trial % 40);
                let mut row = flat_row(1 + trial % 23);
                // Repeat parts of the row above.
                let mut at = 0;
                while at < pixels {
                    let run = 1 + next() as usize % 40;
                    let end = (at + run).min(pixels);
                    if next() % 2 == 0 {
                        row[at * stride..end * stride]
                            .copy_from_slice(&prev[at * stride..end * stride]);
                    }
                    at = end;
                }
                for filter in FilterType::ALL {
                    let mut filtered = vec![0; len];
                    filter_row(filter, stride, &prev, &row, &mut filtered);
                    for offset in [0, 1, 5, 16, len + 3] {
                        let mut back = vec![0xA5; offset];
                        back.extend_from_slice(&filtered);
                        unfilter_row(filter.code(), stride, &prev, offset, &mut back)
                            .expect("valid");
                        assert_eq!(&back[..len], row, "{filter:?} stride {stride} len {len}");
                    }
                }
            }
        }
    }

    /// The round trips with the portable build of the reconstruction,
    /// where the processor would otherwise get the AVX2 build.
    #[test]
    fn portable_build_round_trips() {
        PORTABLE_ONLY.set(true);
        every_filter_round_trips_at_every_stride();
        flat_and_repeated_rows_round_trip();
        PORTABLE_ONLY.set(false);
    }

    #[test]
    fn bad_filter_byte_is_an_error() {
        let mut out = [0u8; 4];
        assert_eq!(
            unfilter_row(5, 1, &[0; 4], 0, &mut out),
            Err(DecodeError::InvalidFilter(5))
        );
    }
}
