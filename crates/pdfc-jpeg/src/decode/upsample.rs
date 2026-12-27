//! Chroma upsampling of one output row.
//!
//! "Fancy" upsampling for 2:1 ratios is triangle (linear) interpolation
//! with sample centres placed as JFIF specifies (T.871 §6: chroma sited
//! halfway between luma samples): each output sample weighs its nearest
//! input sample 3/4 and the next nearest 1/4, separably in each direction.
//! Single-axis filters alternate rounding biases. The combined filter
//! rounds half up once after both passes. Other ratios, and [`Upsampling::Simple`](super::Upsampling),
//! replicate samples.

/// Horizontal 2:1 triangle interpolation of `input` into `out`.
#[inline(always)]
pub(crate) fn h2_fancy(input: &[u8], out: &mut [u8]) {
    let width = input.len();
    assert!(width >= 1 && out.len() <= 2 * width);
    let edge = |i: usize, out: &mut [u8]| {
        let here = 3 * u16::from(input[i]);
        let left = u16::from(input[i.saturating_sub(1)]);
        let right = u16::from(input[(i + 1).min(width - 1)]);
        if let Some(o) = out.get_mut(2 * i) {
            *o = ((here + left + 1) >> 2) as u8;
        }
        if let Some(o) = out.get_mut(2 * i + 1) {
            *o = ((here + right + 2) >> 2) as u8;
        }
    };
    // Interior pairs 1..width - 1 as straight lane loops, then the edges.
    let interior = (out.len() / 2)
        .min(width.saturating_sub(1))
        .saturating_sub(1);
    if interior > 0 {
        let pairs = out[2..].as_chunks_mut::<2>().0;
        let (left, here, right) = (
            &input[..interior],
            &input[1..=interior],
            &input[2..interior + 2],
        );
        for (((pair, &l), &h), &r) in pairs.iter_mut().zip(left).zip(here).zip(right) {
            let h = 3 * u16::from(h);
            pair[0] = ((h + u16::from(l) + 1) >> 2) as u8;
            pair[1] = ((h + u16::from(r) + 2) >> 2) as u8;
        }
    }
    edge(0, out);
    edge(width - 1, out);
}

/// Vertical 2:1 triangle interpolation: `near` is the input row closest
/// to the output row, `far` the next closest (above when `far_is_above`).
#[inline(always)]
pub(crate) fn v2_fancy(near: &[u8], far: &[u8], far_is_above: bool, out: &mut [u8]) {
    assert!(near.len() >= out.len() && far.len() >= out.len());
    let bias = if far_is_above { 1 } else { 2 };
    for ((o, &n), &f) in out.iter_mut().zip(near).zip(far) {
        *o = ((3 * u16::from(n) + u16::from(f) + bias) >> 2) as u8;
    }
}

/// Both directions 2:1: vertical sums first (3·near + far, kept in 10
/// bits), then the horizontal triangle on the sums.
#[inline(always)]
pub(crate) fn h2v2_fancy(near: &[u8], far: &[u8], sums: &mut [u16], out: &mut [u8]) {
    let width = sums.len();
    assert!(width >= 1 && near.len() >= width && far.len() >= width);
    assert!(out.len() <= 2 * width);
    for ((s, &n), &f) in sums.iter_mut().zip(near).zip(far) {
        *s = 3 * u16::from(n) + u16::from(f);
    }
    let sums = &*sums;
    let edge = |i: usize, out: &mut [u8]| {
        let here = 3 * sums[i];
        let left = sums[i.saturating_sub(1)];
        let right = sums[(i + 1).min(width - 1)];
        if let Some(o) = out.get_mut(2 * i) {
            *o = ((here + left + 8) >> 4) as u8;
        }
        if let Some(o) = out.get_mut(2 * i + 1) {
            *o = ((here + right + 8) >> 4) as u8;
        }
    };
    // Interior pairs 1..width - 1 as straight lane loops, then the edges.
    let interior = (out.len() / 2)
        .min(width.saturating_sub(1))
        .saturating_sub(1);
    if interior > 0 {
        let pairs = out[2..].as_chunks_mut::<2>().0;
        let (left, here, right) = (
            &sums[..interior],
            &sums[1..=interior],
            &sums[2..interior + 2],
        );
        for (((pair, &l), &h), &r) in pairs.iter_mut().zip(left).zip(here).zip(right) {
            let h = 3 * h;
            pair[0] = ((h + l + 8) >> 4) as u8;
            pair[1] = ((h + r + 8) >> 4) as u8;
        }
    }
    edge(0, out);
    edge(width - 1, out);
}

/// Replicates each input sample `ratio` times (integral ratios).
#[inline(always)]
pub(crate) fn replicate(input: &[u8], ratio: usize, out: &mut [u8]) {
    assert!(ratio >= 1 && out.len() <= input.len() * ratio);
    if ratio == 2 {
        for (pair, &s) in out.chunks_mut(2).zip(input) {
            pair.fill(s);
        }
        return;
    }
    for (group, &s) in out.chunks_mut(ratio).zip(input) {
        group.fill(s);
    }
}

/// Nearest-neighbour resampling for any ratio `h : h_max`.
#[inline(always)]
pub(crate) fn nearest(input: &[u8], h: usize, h_max: usize, out: &mut [u8]) {
    assert!(h >= 1 && h <= h_max && !input.is_empty());
    let last = input.len() - 1;
    for (x, o) in out.iter_mut().enumerate() {
        *o = input[(x * h / h_max).min(last)];
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn combined_filter_rounds_half_up_on_edges_and_interior() {
        let row = [0, 2, 0, 2];
        let mut out = [0; 8];
        h2v2_fancy(&row, &row, &mut [0; 4], &mut out);
        assert_eq!(out, [0, 1, 2, 2, 1, 1, 2, 2]);
    }

    #[test]
    fn flat_input_stays_flat() {
        let input = [77u8; 5];
        let mut out = [0u8; 10];
        h2_fancy(&input, &mut out);
        assert_eq!(out, [77; 10]);
        let mut sums = [0u16; 5];
        h2v2_fancy(&input, &input, &mut sums, &mut out);
        assert_eq!(out, [77; 10]);
        let mut odd = [0u8; 9];
        h2v2_fancy(&input, &input, &mut sums, &mut odd);
        assert_eq!(odd, [77; 9]);
        v2_fancy(&input, &input, true, &mut out[..5]);
        assert_eq!(out[..5], [77; 5]);
    }

    #[test]
    fn triangle_weights() {
        let mut out = [0u8; 4];
        h2_fancy(&[0, 100], &mut out);
        assert_eq!(out, [0, 25, 75, 100]);
        let mut sums = [0u16; 2];
        h2v2_fancy(&[0, 100], &[0, 100], &mut sums, &mut out);
        assert_eq!(out, [0, 25, 75, 100]);
        let mut one = [0u8; 1];
        h2v2_fancy(&[40], &[0], &mut sums[..1], &mut one);
        assert_eq!(one, [30]);
    }

    #[test]
    fn replication() {
        let mut out = [0u8; 7];
        replicate(&[1, 2, 3], 3, &mut out);
        assert_eq!(out, [1, 1, 1, 2, 2, 2, 3]);
        nearest(&[1, 2], 2, 3, &mut out[..3]);
        assert_eq!(out[..3], [1, 1, 2]);
    }
}
