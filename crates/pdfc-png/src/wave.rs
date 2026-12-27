//! Reconstruction of several Average or Paeth rows at once.
//!
//! Both filters predict a pixel from the one to its left, so a row is one
//! long chain of dependent operations and its speed is set by the latency
//! of a single step, not by how much work the processor could do in
//! parallel. A pixel also needs the pixels above and above-left of it, but
//! those belong to the previous row at the same or an earlier column. So
//! [`WAVE_ROWS`] consecutive rows can advance together, column by column:
//! within a column each row uses the value the row above has just produced,
//! and the chains of the different rows overlap in time.

/// Rows reconstructed together.
pub(crate) const WAVE_ROWS: usize = 4;

/// Shortest row worth the set-up, in bytes.
pub(crate) const WAVE_ROW_BYTES_MIN: usize = 64;

/// Filter-type bytes of the serial filters.
const AVERAGE: u8 = 3;
const PAETH: u8 = 4;

/// Whether `filter` is a filter-type byte this module reconstructs.
pub(crate) const fn is_serial(filter: u8) -> bool {
    filter == AVERAGE || filter == PAETH
}

/// Whether rows with filter-type byte `filter` are worth grouping in this
/// build. On x86-64 only Average rows are: a group evaluates the Paeth
/// predictor at every pixel, where single Paeth rows copy runs of flat
/// content without evaluating it, and on diagrams and screenshots that
/// wins (a 3840 x 2160 diagram decoded 8 to 57 % slower with Paeth rows
/// grouped, whatever share of flat blocks was required to group them).
pub(crate) const fn is_grouped(filter: u8) -> bool {
    if cfg!(target_arch = "x86_64") {
        filter == AVERAGE
    } else {
        is_serial(filter)
    }
}

/// Whether this build has a kernel for [`unfilter_rows`]: NEON on
/// little-endian 64-bit Arm, SSE2 (part of every x86-64 processor) on
/// x86-64.
pub(crate) const fn is_supported() -> bool {
    cfg!(any(
        all(
            target_arch = "aarch64",
            target_feature = "neon",
            target_endian = "little"
        ),
        all(target_arch = "x86_64", target_feature = "sse2")
    ))
}

/// Reconstructs [`WAVE_ROWS`] consecutive rows in place.
///
/// `rows` holds the rows back to back, each a filter-type byte (Average or
/// Paeth) followed by as many filtered bytes as `prev`, the reconstructed
/// row above the first of them, has. On return the pixels of each row have
/// replaced its filtered bytes; the filter-type bytes are unspecified.
///
/// Requires [`is_supported`].
pub(crate) fn unfilter_rows(stride: usize, prev: &[u8], rows: &mut [u8]) {
    assert!(prev.len().is_multiple_of(stride) && prev.len() >= stride);
    assert_eq!(rows.len(), WAVE_ROWS * (prev.len() + 1));
    #[cfg(all(
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little"
    ))]
    // SAFETY: this build requires NEON. All loads and stores use checked
    // slices.
    #[allow(unsafe_code)]
    unsafe {
        match stride {
            1 => neon::rows::<1>(prev, rows),
            2 => neon::rows::<2>(prev, rows),
            3 => neon::rows::<3>(prev, rows),
            4 => neon::rows::<4>(prev, rows),
            6 => neon::rows::<6>(prev, rows),
            8 => neon::rows::<8>(prev, rows),
            _ => unreachable!("filter stride {stride} is not a PNG pixel size"),
        }
    }
    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    // SAFETY: this build requires SSE2, which every x86-64 processor has.
    // All loads and stores use checked slices.
    #[allow(unsafe_code)]
    unsafe {
        match stride {
            1 => sse2::rows::<1>(prev, rows),
            2 => sse2::rows::<2>(prev, rows),
            3 => sse2::rows::<3>(prev, rows),
            4 => sse2::rows::<4>(prev, rows),
            6 => sse2::rows::<6>(prev, rows),
            8 => sse2::rows::<8>(prev, rows),
            _ => unreachable!("filter stride {stride} is not a PNG pixel size"),
        }
    }
    #[cfg(not(any(
        all(
            target_arch = "aarch64",
            target_feature = "neon",
            target_endian = "little"
        ),
        all(target_arch = "x86_64", target_feature = "sse2")
    )))]
    {
        let _ = (stride, prev, rows);
        unreachable!("no kernel in this build");
    }
}

#[cfg(all(
    target_arch = "aarch64",
    target_feature = "neon",
    target_endian = "little"
))]
mod neon {
    use core::arch::aarch64::{
        uint8x8_t, vabd_u8, vadd_u8, vbsl_u8, vceq_u8, vcge_u8, vcle_u8, vcreate_u8, vdup_n_u8,
        vget_lane_u64, vhadd_u8, vorr_u8, vreinterpret_u64_u8, vshr_n_u8,
    };

    use super::{PAETH, WAVE_ROWS};
    use crate::filter::paeth;

    /// Bytes loaded for every pixel, whatever its size.
    const LOAD_BYTES: usize = 8;

    /// Every row is an Average row.
    const ALL_AVERAGE: u8 = 0;
    /// Every row is a Paeth row.
    const ALL_PAETH: u8 = 1;
    /// Average and Paeth rows, told apart per row inside the loop.
    const MIXED: u8 = 2;

    /// Loads eight bytes at `at`: a pixel in the low lanes and, above it,
    /// whatever follows.
    #[inline]
    #[target_feature(enable = "neon")]
    fn load(bytes: &[u8], at: usize) -> uint8x8_t {
        let mut word = [0u8; LOAD_BYTES];
        word.copy_from_slice(&bytes[at..at + LOAD_BYTES]);
        vcreate_u8(u64::from_le_bytes(word))
    }

    /// Stores the pixel in the low `N` lanes at `at`, in one move: a
    /// three-byte pixel also writes the byte after it and a six-byte pixel
    /// the two bytes after it.
    #[inline]
    #[target_feature(enable = "neon")]
    fn store<const N: usize>(bytes: &mut [u8], at: usize, pixel: uint8x8_t) {
        let word = vget_lane_u64::<0>(vreinterpret_u64_u8(pixel)).to_le_bytes();
        let wide = N.next_power_of_two();
        bytes[at..at + wide].copy_from_slice(&word[..wide]);
    }

    /// One Paeth step on every lane: `d` plus the predictor of left `a`,
    /// above `b` and above-left `c`.
    ///
    /// With `pa = |b - c|` and `pb = |a - c|`, the distance to `c` is
    /// `pa + pb` when `a - c` and `b - c` have the same sign and
    /// `|pa - pb|` otherwise. So `a` is chosen when `pa <= pb` (same sign)
    /// or `2 pa <= pb` (opposite signs), and otherwise `b` when the signs
    /// agree or `2 pb <= pa`. Only `pb`, the sign of `a - c` and `a + d`
    /// depend on `a`, which keeps the chain from pixel to pixel short.
    #[inline]
    #[target_feature(enable = "neon")]
    fn paeth_step(a: uint8x8_t, b: uint8x8_t, c: uint8x8_t, d: uint8x8_t) -> uint8x8_t {
        let pa = vabd_u8(b, c);
        let pa_half = vshr_n_u8::<1>(pa);
        let b_ge_c = vcge_u8(b, c);
        let with_b = vadd_u8(b, d);
        let with_c = vadd_u8(c, d);

        let pb = vabd_u8(a, c);
        let same_sign = vceq_u8(vcge_u8(a, c), b_ge_c);
        let with_a = vadd_u8(a, d);
        let pick_a = vbsl_u8(same_sign, vcle_u8(pa, pb), vcle_u8(pa, vshr_n_u8::<1>(pb)));
        let pick_b = vorr_u8(same_sign, vcle_u8(pb, pa_half));
        vbsl_u8(pick_a, with_a, vbsl_u8(pick_b, with_b, with_c))
    }

    /// See [`super::unfilter_rows`].
    #[target_feature(enable = "neon")]
    pub(super) fn rows<const N: usize>(prev: &[u8], rows: &mut [u8]) {
        let step = prev.len() + 1;
        let is_paeth: [bool; WAVE_ROWS] = core::array::from_fn(|k| rows[k * step] == PAETH);
        match is_paeth {
            [false, false, false, false] => kernel::<N, ALL_AVERAGE>(prev, rows, is_paeth),
            [true, true, true, true] => kernel::<N, ALL_PAETH>(prev, rows, is_paeth),
            _ => kernel::<N, MIXED>(prev, rows, is_paeth),
        }
    }

    /// [`rows`] for one `MODE`: [`ALL_AVERAGE`], [`ALL_PAETH`] or [`MIXED`].
    ///
    /// A store of a three- or six-byte pixel spills onto the next pixel of
    /// its row, so for those sizes the filtered bytes of a pixel are loaded
    /// one step early, before the pixel to their left is stored.
    #[target_feature(enable = "neon")]
    fn kernel<const N: usize, const MODE: u8>(
        prev: &[u8],
        rows: &mut [u8],
        is_paeth: [bool; WAVE_ROWS],
    ) {
        let row = prev.len();
        let step = row + 1;
        let (first, rest) = rows.split_at_mut(step);
        let (second, rest) = rest.split_at_mut(step);
        let (third, fourth) = rest.split_at_mut(step);
        let mut lines: [&mut [u8]; WAVE_ROWS] = [
            &mut first[1..][..row],
            &mut second[1..][..row],
            &mut third[1..][..row],
            &mut fourth[1..][..row],
        ];
        let spills = !N.is_power_of_two();
        let zero = vdup_n_u8(0);
        let mut left = [zero; WAVE_ROWS];
        let mut above_left = [zero; WAVE_ROWS];
        let mut at = 0;
        if row >= N + LOAD_BYTES {
            let mut next = [zero; WAVE_ROWS];
            if spills {
                next = core::array::from_fn(|k| load(lines[k], 0));
            }
            while at + N + LOAD_BYTES <= row {
                let mut above = load(prev, at);
                for k in 0..WAVE_ROWS {
                    let delta = if spills {
                        let delta = next[k];
                        next[k] = load(lines[k], at + N);
                        delta
                    } else {
                        load(lines[k], at)
                    };
                    let paeth_row = match MODE {
                        ALL_AVERAGE => false,
                        ALL_PAETH => true,
                        _ => is_paeth[k],
                    };
                    let pixel = if paeth_row {
                        paeth_step(left[k], above, above_left[k], delta)
                    } else {
                        vadd_u8(delta, vhadd_u8(left[k], above))
                    };
                    store::<N>(lines[k], at, pixel);
                    above_left[k] = above;
                    left[k] = pixel;
                    above = pixel;
                }
                at += N;
            }
            if spills {
                // Put back the filtered bytes that the last stores spilled
                // onto.
                for k in 0..WAVE_ROWS {
                    let word = vget_lane_u64::<0>(vreinterpret_u64_u8(next[k])).to_le_bytes();
                    lines[k][at..at + N].copy_from_slice(&word[..N]);
                }
            }
        }
        // The pixels too close to the end of the row for wide moves.
        for (k, paeth_row) in is_paeth.into_iter().enumerate() {
            let (done, pending) = lines.split_at_mut(k);
            let above: &[u8] = done.last().map_or(prev, |line| &**line);
            let line = &mut *pending[0];
            for i in at..row {
                let a = if i >= N { line[i - N] } else { 0 };
                let c = if i >= N { above[i - N] } else { 0 };
                let predicted = if paeth_row {
                    paeth(a, above[i], c)
                } else {
                    a.midpoint(above[i])
                };
                line[i] = line[i].wrapping_add(predicted);
            }
        }
    }
}

/// The kernel for x86-64, in SSE2, which every x86-64 processor has, so
/// no run-time check is needed. Only the low eight bytes of each register
/// are used.
///
/// SSE2 has a rounded-up byte mean (`pavgb`) but no rounded-down one, so
/// the kernel works on complemented bytes, `!x = 255 - x`: the
/// rounded-down mean of `l` and `u` is `!avg(!l, !u)`, which makes an
/// Average step on complements `!pixel = avg(!left, !above) - delta`, two
/// operations on the chain from pixel to pixel. Paeth commutes with the
/// complement (its distances do not change, and the comparisons it makes
/// only flip where they are ties whose outcome does not matter), so
/// `!pixel = paeth(!a, !b, !c) - delta`. Bytes are complemented when they
/// are loaded from the row above and when they are stored.
#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
pub(crate) mod sse2 {
    use core::arch::x86_64::{
        __m128i, _mm_adds_epu8, _mm_and_si128, _mm_andnot_si128, _mm_avg_epu8, _mm_cmpeq_epi8,
        _mm_cvtsi64_si128, _mm_cvtsi128_si64, _mm_min_epu8, _mm_or_si128, _mm_set1_epi8,
        _mm_setzero_si128, _mm_sub_epi8, _mm_subs_epu8, _mm_xor_si128,
    };

    use super::{PAETH, WAVE_ROWS};
    use crate::filter::paeth;

    /// Bytes loaded for every pixel, whatever its size.
    const LOAD_BYTES: usize = 8;

    /// Every row is an Average row.
    const ALL_AVERAGE: u8 = 0;
    /// Every row is a Paeth row.
    const ALL_PAETH: u8 = 1;
    /// Average and Paeth rows, told apart per row inside the loop.
    const MIXED: u8 = 2;

    /// Loads eight bytes at `at` into the low half of a register.
    #[inline]
    #[target_feature(enable = "sse2")]
    fn load(bytes: &[u8], at: usize) -> __m128i {
        let mut word = [0u8; LOAD_BYTES];
        word.copy_from_slice(&bytes[at..at + LOAD_BYTES]);
        _mm_cvtsi64_si128(i64::from_le_bytes(word))
    }

    /// The low eight bytes of `x`.
    #[inline]
    #[target_feature(enable = "sse2")]
    fn low_bytes(x: __m128i) -> [u8; LOAD_BYTES] {
        _mm_cvtsi128_si64(x).to_le_bytes()
    }

    /// Stores the complement of the pixel in the low `N` bytes at `at`, in
    /// one move: a three-byte pixel also writes the byte after it and a
    /// six-byte pixel the two bytes after it.
    #[inline]
    #[target_feature(enable = "sse2")]
    fn store<const N: usize>(bytes: &mut [u8], at: usize, complement: __m128i) {
        let word = low_bytes(_mm_xor_si128(complement, _mm_set1_epi8(-1)));
        let wide = N.next_power_of_two();
        bytes[at..at + wide].copy_from_slice(&word[..wide]);
    }

    /// `x <= y` on every byte, as all ones or all zeros.
    #[inline]
    #[target_feature(enable = "sse2")]
    fn at_most(x: __m128i, y: __m128i) -> __m128i {
        _mm_cmpeq_epi8(_mm_min_epu8(x, y), x)
    }

    /// `when_set` where `mask` is all ones, `otherwise` where it is zero.
    #[inline]
    #[target_feature(enable = "sse2")]
    fn select(mask: __m128i, when_set: __m128i, otherwise: __m128i) -> __m128i {
        _mm_or_si128(
            _mm_and_si128(mask, when_set),
            _mm_andnot_si128(mask, otherwise),
        )
    }

    /// The Paeth predictor on every lane, of left `a`, above `b` and
    /// above-left `c`.
    ///
    /// The distances of the specification are `pa = |b - c|`,
    /// `pb = |a - c|` and `pc = |(a - c) + (b - c)|`. With saturating
    /// differences `x+ = x -sat y` and `x- = y -sat x` (one of the two is
    /// zero), `a - c = a+ - a-` and `b - c = b+ - b-`, so
    /// `pc = |(a+ + b+) - (a- + b-)|`. When the signs agree one of the two
    /// sums is zero and the other may saturate, which still compares as at
    /// least `pa` and `pb`; when they differ each sum is a single term and
    /// exact. Then `a` wins where `pa <= min(pb, pc)` and `b` where
    /// `pb <= pc`. Every comparison is between distances, which the
    /// complement does not change, so the predictor of complements is the
    /// complement of the predictor.
    #[inline]
    #[target_feature(enable = "sse2")]
    pub(crate) fn paeth_predictor(a: __m128i, b: __m128i, c: __m128i) -> __m128i {
        let b_over = _mm_subs_epu8(b, c);
        let b_under = _mm_subs_epu8(c, b);
        let pa = _mm_or_si128(b_over, b_under);

        let a_over = _mm_subs_epu8(a, c);
        let a_under = _mm_subs_epu8(c, a);
        let pb = _mm_or_si128(a_over, a_under);
        let over = _mm_adds_epu8(a_over, b_over);
        let under = _mm_adds_epu8(a_under, b_under);
        let pc = _mm_or_si128(_mm_subs_epu8(over, under), _mm_subs_epu8(under, over));

        let nearest = _mm_min_epu8(pb, pc);
        let pick_a = at_most(pa, nearest);
        let pick_b = _mm_cmpeq_epi8(nearest, pb);
        select(pick_a, a, select(pick_b, b, c))
    }

    /// One Paeth step on complements: [`paeth_predictor`] minus `delta`.
    #[inline]
    #[target_feature(enable = "sse2")]
    fn paeth_step(a: __m128i, b: __m128i, c: __m128i, delta: __m128i) -> __m128i {
        _mm_sub_epi8(paeth_predictor(a, b, c), delta)
    }

    /// See [`super::unfilter_rows`].
    #[target_feature(enable = "sse2")]
    pub(super) fn rows<const N: usize>(prev: &[u8], rows: &mut [u8]) {
        let step = prev.len() + 1;
        let is_paeth: [bool; WAVE_ROWS] = core::array::from_fn(|k| rows[k * step] == PAETH);
        match is_paeth {
            [false, false, false, false] => kernel::<N, ALL_AVERAGE>(prev, rows, is_paeth),
            [true, true, true, true] => kernel::<N, ALL_PAETH>(prev, rows, is_paeth),
            _ => kernel::<N, MIXED>(prev, rows, is_paeth),
        }
    }

    /// [`rows`] for one `MODE`: [`ALL_AVERAGE`], [`ALL_PAETH`] or [`MIXED`].
    ///
    /// A store of a three- or six-byte pixel spills onto the next pixel of
    /// its row, so for those sizes the filtered bytes of a pixel are loaded
    /// one step early, before the pixel to their left is stored.
    #[target_feature(enable = "sse2")]
    fn kernel<const N: usize, const MODE: u8>(
        prev: &[u8],
        rows: &mut [u8],
        is_paeth: [bool; WAVE_ROWS],
    ) {
        let row = prev.len();
        let step = row + 1;
        let (first, rest) = rows.split_at_mut(step);
        let (second, rest) = rest.split_at_mut(step);
        let (third, fourth) = rest.split_at_mut(step);
        let mut lines: [&mut [u8]; WAVE_ROWS] = [
            &mut first[1..][..row],
            &mut second[1..][..row],
            &mut third[1..][..row],
            &mut fourth[1..][..row],
        ];
        let spills = !N.is_power_of_two();
        let zero = _mm_setzero_si128();
        let ones = _mm_set1_epi8(-1);
        // Complements of the pixels to the left and above-left: zero
        // pixels before the first column.
        let mut left = [ones; WAVE_ROWS];
        let mut above_left = [ones; WAVE_ROWS];
        let mut at = 0;
        if row >= N + LOAD_BYTES {
            let mut next = [zero; WAVE_ROWS];
            if spills {
                next = core::array::from_fn(|k| load(lines[k], 0));
            }
            while at + N + LOAD_BYTES <= row {
                let mut above = _mm_xor_si128(load(prev, at), ones);
                for k in 0..WAVE_ROWS {
                    let delta = if spills {
                        let delta = next[k];
                        next[k] = load(lines[k], at + N);
                        delta
                    } else {
                        load(lines[k], at)
                    };
                    let paeth_row = match MODE {
                        ALL_AVERAGE => false,
                        ALL_PAETH => true,
                        _ => is_paeth[k],
                    };
                    let pixel = if paeth_row {
                        paeth_step(left[k], above, above_left[k], delta)
                    } else {
                        _mm_sub_epi8(_mm_avg_epu8(left[k], above), delta)
                    };
                    store::<N>(lines[k], at, pixel);
                    above_left[k] = above;
                    left[k] = pixel;
                    above = pixel;
                }
                at += N;
            }
            if spills {
                // Put back the filtered bytes that the last stores spilled
                // onto.
                for k in 0..WAVE_ROWS {
                    lines[k][at..at + N].copy_from_slice(&low_bytes(next[k])[..N]);
                }
            }
        }
        // The pixels too close to the end of the row for wide moves.
        for (k, paeth_row) in is_paeth.into_iter().enumerate() {
            let (done, pending) = lines.split_at_mut(k);
            let above: &[u8] = done.last().map_or(prev, |line| &**line);
            let line = &mut *pending[0];
            for i in at..row {
                let a = if i >= N { line[i - N] } else { 0 };
                let c = if i >= N { above[i - N] } else { 0 };
                let predicted = if paeth_row {
                    paeth(a, above[i], c)
                } else {
                    a.midpoint(above[i])
                };
                line[i] = line[i].wrapping_add(predicted);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// The complemented Paeth step agrees with the predictor of the
        /// specification for every left, above and above-left byte.
        #[test]
        fn complemented_paeth_matches_every_byte_triple() {
            // SAFETY: this build requires SSE2.
            #[allow(unsafe_code)]
            unsafe {
                check_every_byte_triple();
            }
        }

        #[target_feature(enable = "sse2")]
        fn check_every_byte_triple() {
            let not = |x: u8| !x;
            for a in 0..=255u8 {
                for b in 0..=255u8 {
                    for c0 in (0..=255u8).step_by(LOAD_BYTES) {
                        let cs: [u8; LOAD_BYTES] =
                            core::array::from_fn(|i| c0.wrapping_add(i as u8));
                        let delta = (u32::from(a) * 7 + u32::from(b) * 13) as u8;
                        let lane = |x: u8| _mm_cvtsi64_si128(i64::from_le_bytes([x; 8]));
                        let got = low_bytes(paeth_step(
                            lane(not(a)),
                            lane(not(b)),
                            _mm_cvtsi64_si128(i64::from_le_bytes(cs.map(not))),
                            lane(delta),
                        ));
                        for (i, &c) in cs.iter().enumerate() {
                            let expected = delta.wrapping_add(paeth(a, b, c));
                            assert_eq!(!got[i], expected, "a {a} b {b} c {c}");
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::filter::unfilter_row;

    /// Kernel speed in isolation: `cargo test --release -p pdfc-png --lib
    /// kernel_speed -- --ignored --nocapture`.
    #[test]
    #[ignore = "a timing, not a check"]
    #[allow(clippy::print_stdout)]
    fn kernel_speed() {
        let width = 2000;
        for stride in [1usize, 2, 3, 4, 6, 8] {
            for filter in [AVERAGE, PAETH] {
                let row = stride * width;
                let prev: Vec<u8> = (0..row).map(|i| (i * 7) as u8).collect();
                let mut rows = Vec::new();
                for _ in 0..WAVE_ROWS {
                    rows.push(filter);
                    rows.extend((0..row).map(|i| (i * 13 + 5) as u8));
                }
                let template = rows.clone();
                let mut best = f64::INFINITY;
                let mut single = f64::INFINITY;
                for _ in 0..2000 {
                    rows.copy_from_slice(&template);
                    let start = std::time::Instant::now();
                    unfilter_rows(stride, &prev, std::hint::black_box(&mut rows));
                    best = best.min(start.elapsed().as_secs_f64());
                    rows.copy_from_slice(&template);
                    let start = std::time::Instant::now();
                    let mut above = &prev[..];
                    for line in rows.chunks_exact_mut(row + 1) {
                        let (head, data) = line.split_at_mut(1);
                        unfilter_row(head[0], stride, above, 0, std::hint::black_box(data))
                            .expect("valid");
                        above = data;
                    }
                    single = single.min(start.elapsed().as_secs_f64());
                }
                let bytes = (WAVE_ROWS * row) as f64;
                println!(
                    "stride {stride} filter {filter}: together {:.2} GB/s, one at a time {:.2} GB/s",
                    bytes / best / 1e9,
                    bytes / single / 1e9
                );
            }
        }
    }

    /// Every mix of Average and Paeth rows at every stride matches the
    /// rows reconstructed one at a time.
    #[test]
    fn rows_match_single_row_reconstruction() {
        let mut seed = 0x2545_F491u32;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        for stride in [1usize, 2, 3, 4, 6, 8] {
            for pixels in [1usize, 2, 3, 5, 16, 17, 61] {
                let row = stride * pixels;
                for pattern in 0..1u32 << WAVE_ROWS {
                    for flat in [false, true] {
                        let mut byte = |flat: bool| {
                            if flat {
                                (next() % 3) as u8 * 127
                            } else {
                                next() as u8
                            }
                        };
                        let prev: Vec<u8> = (0..row).map(|_| byte(flat)).collect();
                        let mut rows = Vec::new();
                        for k in 0..WAVE_ROWS {
                            rows.push(if pattern >> k & 1 == 1 {
                                PAETH
                            } else {
                                AVERAGE
                            });
                            rows.extend((0..row).map(|_| byte(flat)));
                        }
                        let mut expected = Vec::new();
                        let mut above = prev.clone();
                        for line in rows.chunks_exact(row + 1) {
                            let mut data = line[1..].to_vec();
                            unfilter_row(line[0], stride, &above, 0, &mut data).expect("valid");
                            expected.push(data.clone());
                            above = data;
                        }
                        if !is_supported() {
                            return;
                        }
                        unfilter_rows(stride, &prev, &mut rows);
                        for (line, expected) in rows.chunks_exact(row + 1).zip(&expected) {
                            assert_eq!(&line[1..], expected, "stride {stride} pixels {pixels}");
                        }
                    }
                }
            }
        }
    }
}
