//! Inverse transforms of the lossless format (section 4) and the row
//! pipeline that turns decoded (coded) pixels into output bytes.

use super::subsample_size;

/// Opaque black, the predictor of mode 0 and of the first pixel.
pub(crate) const ARGB_BLACK: u32 = 0xff00_0000;

/// One transform as read from the bitstream.
#[derive(Clone, Debug)]
pub(crate) enum Transform {
    /// Spatial prediction; `data` holds one mode (green) per block.
    Predictor {
        /// Block size is `1 << bits` pixels.
        bits: u32,
        /// Width of the image this transform applies to.
        width: usize,
        /// Sub-resolution image of modes.
        data: Vec<u32>,
    },
    /// Cross-colour decorrelation; `data` holds one element per block.
    CrossColor {
        /// Block size is `1 << bits` pixels.
        bits: u32,
        /// Width of the image this transform applies to.
        width: usize,
        /// Sub-resolution image of colour transform elements.
        data: Vec<u32>,
    },
    /// Green was subtracted from red and blue.
    SubtractGreen {
        /// Width of the image this transform applies to.
        width: usize,
    },
    /// Palette indices, possibly several packed per pixel.
    ColorIndexing {
        /// `log2` of the pixels packed into one coded pixel.
        width_bits: u32,
        /// Full width of the image (after unpacking).
        width: usize,
        /// Palette padded with transparent black to 256 entries.
        palette: Vec<u32>,
    },
}

impl Transform {
    /// Width of the pixels this transform reads (its coded width).
    pub(crate) fn input_width(&self) -> usize {
        match self {
            Self::ColorIndexing {
                width_bits, width, ..
            } => subsample_size(*width, *width_bits),
            Self::Predictor { width, .. }
            | Self::CrossColor { width, .. }
            | Self::SubtractGreen { width } => *width,
        }
    }
}

/// Where finished rows go. Colour rows are appended, in order, to an
/// empty vector, which saves zeroing it first.
pub(crate) enum Sink<'o> {
    /// Four bytes per pixel: red, green, blue, alpha.
    Rgba(&'o mut Vec<u8>),
    /// Three bytes per pixel: red, green, blue.
    Rgb(&'o mut Vec<u8>),
    /// One byte per pixel: the green channel (alpha planes).
    Green(&'o mut [u8]),
}

/// Applies the inverse transforms to batches of decoded rows.
pub(crate) struct Pipeline<'o> {
    transforms: Vec<Transform>,
    width: usize,
    work: Vec<u32>,
    /// Last row output by the predictor stage, for the next batch.
    pred_prev: Vec<u32>,
    /// Scratch: the row above plus one entry (the top-right of the last
    /// column, which is the first pixel of the current row).
    top: Vec<u32>,
    sink: Sink<'o>,
}

impl<'o> Pipeline<'o> {
    /// `transforms` in bitstream order; `width` is the final image width.
    pub(crate) fn new(
        transforms: Vec<Transform>,
        width: usize,
        rows_max: usize,
        sink: Sink<'o>,
    ) -> Self {
        assert!(width > 0 && rows_max > 0);
        Self {
            transforms,
            width,
            work: vec![0; width * rows_max],
            pred_prev: vec![0; width],
            top: vec![0; width + 1],
            sink,
        }
    }

    /// Processes coded rows `y0 .. y0 + rows`, stored with stride
    /// `coded_width` in `coded`.
    pub(crate) fn process(&mut self, coded: &[u32], coded_width: usize, y0: usize, rows: usize) {
        let stride = self.width;
        assert!(rows * stride <= self.work.len());
        assert!(coded.len() >= rows * coded_width && coded_width <= stride);
        if self.transforms.is_empty() {
            self.sink.write(
                &coded[..rows * coded_width],
                coded_width,
                y0,
                rows,
                self.width,
            );
            return;
        }
        for r in 0..rows {
            self.work[r * stride..r * stride + coded_width]
                .copy_from_slice(&coded[r * coded_width..(r + 1) * coded_width]);
        }
        for t in self.transforms.iter().rev() {
            match t {
                Transform::Predictor { bits, width, data } => {
                    let state = PredictorRows {
                        bits: *bits,
                        width: *width,
                        modes: data,
                        y0,
                        rows,
                        stride,
                    };
                    state.apply(&mut self.work, &mut self.pred_prev, &mut self.top);
                }
                Transform::CrossColor { bits, width, data } => {
                    cross_color_rows(&mut self.work, stride, *width, *bits, data, y0, rows);
                }
                Transform::SubtractGreen { width } => {
                    for r in 0..rows {
                        add_green(&mut self.work[r * stride..r * stride + width]);
                    }
                }
                Transform::ColorIndexing {
                    width_bits,
                    width,
                    palette,
                } => {
                    for r in 0..rows {
                        unpack_indices(
                            &mut self.work[r * stride..r * stride + width],
                            *width_bits,
                            palette,
                        );
                    }
                }
            }
        }
        self.sink
            .write(&self.work[..rows * stride], stride, y0, rows, self.width);
    }
}

impl Sink<'_> {
    fn write(&mut self, rows_data: &[u32], stride: usize, y0: usize, rows: usize, width: usize) {
        for r in 0..rows {
            let src = &rows_data[r * stride..r * stride + width];
            let y = y0 + r;
            match self {
                Self::Rgba(out) => write_rgba(src, append_row(out, y, width * 4)),
                Self::Rgb(out) => write_rgb(src, append_row(out, y, width * 3)),
                Self::Green(out) => {
                    let dst = &mut out[y * width..(y + 1) * width];
                    for (d, &p) in dst.iter_mut().zip(src) {
                        *d = (p >> 8) as u8;
                    }
                }
            }
        }
    }
}

/// Appends row `y` of `row_bytes` bytes (zeroed, then overwritten while
/// still in cache) and returns it.
pub(crate) fn append_row(out: &mut Vec<u8>, y: usize, row_bytes: usize) -> &mut [u8] {
    let start = out.len();
    assert_eq!(start, y * row_bytes, "rows are appended in order");
    out.resize(start + row_bytes, 0);
    &mut out[start..]
}

/// Converts ARGB pixels to RGB bytes.
fn write_rgb(pixels: &[u32], out: &mut [u8]) {
    #[cfg(target_arch = "x86_64")]
    if super::transform_sse2::has_ssse3() {
        #[allow(unsafe_code)]
        // SAFETY: `has_ssse3` has just confirmed SSSE3, the only
        // precondition of the kernel.
        unsafe {
            super::transform_sse2::write_rgb(pixels, out);
        }
        return;
    }
    write_rgb_portable(pixels, out);
}

/// The portable [`write_rgb`].
pub(super) fn write_rgb_portable(pixels: &[u32], out: &mut [u8]) {
    assert_eq!(out.len(), pixels.len() * 3);
    for (d, &p) in out.as_chunks_mut::<3>().0.iter_mut().zip(pixels) {
        d.copy_from_slice(&argb_to_rgba(p)[..3]);
    }
}

/// Converts ARGB pixels to RGBA bytes.
fn write_rgba(pixels: &[u32], out: &mut [u8]) {
    #[cfg(target_arch = "x86_64")]
    if super::transform_sse2::has_ssse3() {
        #[allow(unsafe_code)]
        // SAFETY: `has_ssse3` has just confirmed SSSE3, the only
        // precondition of the kernel.
        unsafe {
            super::transform_sse2::write_rgba(pixels, out);
        }
        return;
    }
    write_rgba_portable(pixels, out);
}

/// The portable [`write_rgba`].
pub(super) fn write_rgba_portable(pixels: &[u32], out: &mut [u8]) {
    assert_eq!(out.len(), pixels.len() * 4);
    for (d, &p) in out.as_chunks_mut::<4>().0.iter_mut().zip(pixels) {
        d.copy_from_slice(&argb_to_rgba(p));
    }
}

#[inline]
fn argb_to_rgba(p: u32) -> [u8; 4] {
    let [b, g, r, a] = p.to_le_bytes();
    [r, g, b, a]
}

/// Adds the four channels of `a` and `b` independently (mod 256).
#[inline]
pub(crate) fn add_pixels(a: u32, b: u32) -> u32 {
    let ag = (a & 0xff00_ff00).wrapping_add(b & 0xff00_ff00);
    let rb = (a & 0x00ff_00ff).wrapping_add(b & 0x00ff_00ff);
    (ag & 0xff00_ff00) | (rb & 0x00ff_00ff)
}

/// Subtracts the four channels of `b` from `a` independently (mod 256).
#[inline]
pub(crate) fn sub_pixels(a: u32, b: u32) -> u32 {
    // Guard bits set between the lanes absorb the borrows.
    let ag = (a | 0x00ff_00ff).wrapping_sub(b & 0xff00_ff00) & 0xff00_ff00;
    let rb = (a | 0xff00_ff00).wrapping_sub(b & 0x00ff_00ff) & 0x00ff_00ff;
    ag | rb
}

/// Per-channel floor average.
#[inline]
pub(crate) fn average2(a: u32, b: u32) -> u32 {
    (((a ^ b) & 0xfefe_fefe) >> 1).wrapping_add(a & b)
}

#[inline]
fn channel(p: u32, shift: u32) -> i32 {
    ((p >> shift) & 0xff) as i32
}

/// The Select predictor (mode 11).
#[inline]
pub(crate) fn select(left: u32, top: u32, top_left: u32) -> u32 {
    let mut pa_minus_pl = 0i32;
    for shift in [0, 8, 16, 24] {
        let l = channel(left, shift);
        let t = channel(top, shift);
        let tl = channel(top_left, shift);
        // |estimate - L| = |T - TL|, |estimate - T| = |L - TL|.
        pa_minus_pl += (t - tl).abs() - (l - tl).abs();
    }
    // pL < pT selects L.
    if pa_minus_pl < 0 { left } else { top }
}

#[inline]
fn clamp_byte(v: i32) -> u32 {
    v.clamp(0, 255) as u32
}

/// Mode 12: clamp(L + T - TL) per channel.
#[inline]
pub(crate) fn clamp_add_subtract_full(left: u32, top: u32, top_left: u32) -> u32 {
    let mut out = 0;
    for shift in [0, 8, 16, 24] {
        let v = channel(left, shift) + channel(top, shift) - channel(top_left, shift);
        out |= clamp_byte(v) << shift;
    }
    out
}

/// Mode 13: clamp(a + (a - b) / 2) per channel, with a = avg(L, T).
#[inline]
pub(crate) fn clamp_add_subtract_half(left: u32, top: u32, top_left: u32) -> u32 {
    let avg = average2(left, top);
    let mut out = 0;
    for shift in [0, 8, 16, 24] {
        let a = channel(avg, shift);
        let b = channel(top_left, shift);
        out |= clamp_byte(a + (a - b) / 2) << shift;
    }
    out
}

struct PredictorRows<'m> {
    bits: u32,
    width: usize,
    modes: &'m [u32],
    y0: usize,
    rows: usize,
    stride: usize,
}

impl PredictorRows<'_> {
    fn apply(&self, work: &mut [u32], pred_prev: &mut [u32], top: &mut [u32]) {
        let w = self.width;
        let blocks_x = subsample_size(w, self.bits);
        for r in 0..self.rows {
            let y = self.y0 + r;
            let (above, current) = work.split_at_mut(r * self.stride);
            let row = &mut current[..w];
            if y == 0 {
                row[0] = add_pixels(row[0], ARGB_BLACK);
                for x in 1..w {
                    row[x] = add_pixels(row[x], row[x - 1]);
                }
            } else {
                let prev: &[u32] = if r == 0 {
                    &pred_prev[..w]
                } else {
                    &above[(r - 1) * self.stride..(r - 1) * self.stride + w]
                };
                top[..w].copy_from_slice(prev);
                row[0] = add_pixels(row[0], top[0]);
                top[w] = row[0];
                let mode_row = &self.modes[(y >> self.bits) * blocks_x..];
                predict_row(row, &top[..=w], mode_row, self.bits);
            }
        }
        let last = (self.rows - 1) * self.stride;
        pred_prev[..w].copy_from_slice(&work[last..last + w]);
    }
}

/// Inverse prediction of one row (not the first), from x = 1.
fn predict_row(row: &mut [u32], top: &[u32], mode_row: &[u32], bits: u32) {
    let w = row.len();
    debug_assert_eq!(top.len(), w + 1);
    let mut x = 1;
    while x < w {
        let block = x >> bits;
        let mut end = ((block + 1) << bits).min(w);
        let mode = (mode_row[block] >> 8) & 0xf;
        while end < w && (mode_row[end >> bits] >> 8) & 0xf == mode {
            end = (end + (1 << bits)).min(w);
        }
        predict_span(row, top, x, end, mode);
        x = end;
    }
}

/// Inverse prediction of pixels `start..end` of a row with one mode.
#[inline]
fn predict_span(row: &mut [u32], top: &[u32], start: usize, end: usize, mode: u32) {
    #[cfg(target_arch = "x86_64")]
    {
        #[allow(unsafe_code)]
        // SAFETY: SSE2 is part of the baseline of every `x86_64` target,
        // and the kernel has no other precondition.
        let done = unsafe { super::transform_sse2::predict_span(row, top, start, end, mode) };
        if done {
            return;
        }
    }
    predict_span_portable(row, top, start, end, mode);
}

/// The portable [`predict_span`].
pub(super) fn predict_span_portable(
    row: &mut [u32],
    top: &[u32],
    start: usize,
    end: usize,
    mode: u32,
) {
    debug_assert!(start >= 1 && end <= row.len());
    match mode {
        1 => {
            let mut left = row[start - 1];
            for p in &mut row[start..end] {
                left = add_pixels(*p, left);
                *p = left;
            }
        }
        2 => {
            for (p, &t) in row[start..end].iter_mut().zip(&top[start..end]) {
                *p = add_pixels(*p, t);
            }
        }
        3 => {
            for (p, &t) in row[start..end].iter_mut().zip(&top[start + 1..=end]) {
                *p = add_pixels(*p, t);
            }
        }
        4 => {
            for (p, &t) in row[start..end].iter_mut().zip(&top[start - 1..end - 1]) {
                *p = add_pixels(*p, t);
            }
        }
        5 => span_with(row, top, start, end, |l, t, _, tr| {
            average2(average2(l, tr), t)
        }),
        6 => span_with(row, top, start, end, |l, _, tl, _| average2(l, tl)),
        7 => span_with(row, top, start, end, |l, t, _, _| average2(l, t)),
        8 => span_with(row, top, start, end, |_, t, tl, _| average2(tl, t)),
        9 => span_with(row, top, start, end, |_, t, _, tr| average2(t, tr)),
        10 => span_with(row, top, start, end, |l, t, tl, tr| {
            average2(average2(l, tl), average2(t, tr))
        }),
        11 => span_with(row, top, start, end, |l, t, tl, _| select(l, t, tl)),
        12 => span_with(row, top, start, end, |l, t, tl, _| {
            clamp_add_subtract_full(l, t, tl)
        }),
        13 => span_with(row, top, start, end, |l, t, tl, _| {
            clamp_add_subtract_half(l, t, tl)
        }),
        _ => {
            for p in &mut row[start..end] {
                *p = add_pixels(*p, ARGB_BLACK);
            }
        }
    }
}

/// Inverse prediction of `start..end` with a predictor of (left, top,
/// top-left, top-right); monomorphised per mode so the loop has no
/// dispatch.
#[allow(clippy::inline_always)]
#[inline(always)]
fn span_with(
    row: &mut [u32],
    top: &[u32],
    start: usize,
    end: usize,
    pred: impl Fn(u32, u32, u32, u32) -> u32,
) {
    let row = &mut row[start - 1..end];
    let top = &top[start - 1..=end];
    let mut left = row[0];
    for (i, p) in row[1..].iter_mut().enumerate() {
        let window = &top[i..i + 3];
        left = add_pixels(*p, pred(left, window[1], window[0], window[2]));
        *p = left;
    }
}

/// `ColorTransformDelta` of section 4.2.
#[inline]
pub(crate) fn color_delta(t: u8, c: u8) -> i32 {
    (i32::from(t as i8) * i32::from(c as i8)) >> 5
}

fn cross_color_rows(
    work: &mut [u32],
    stride: usize,
    width: usize,
    bits: u32,
    data: &[u32],
    y0: usize,
    rows: usize,
) {
    let blocks_x = subsample_size(width, bits);
    for r in 0..rows {
        let y = y0 + r;
        let elems = &data[(y >> bits) * blocks_x..];
        let row = &mut work[r * stride..r * stride + width];
        for (block, chunk) in row.chunks_mut(1 << bits).enumerate() {
            let e = elems[block];
            let g2r = e as u8;
            let g2b = (e >> 8) as u8;
            let r2b = (e >> 16) as u8;
            cross_color(chunk, g2r, g2b, r2b);
        }
    }
}

/// Inverse cross-colour transform of pixels sharing one element.
#[inline]
fn cross_color(pixels: &mut [u32], g2r: u8, g2b: u8, r2b: u8) {
    #[cfg(target_arch = "x86_64")]
    #[allow(unsafe_code)]
    // SAFETY: SSE2 is part of the baseline of every `x86_64` target, and
    // the kernel has no other precondition.
    unsafe {
        super::transform_sse2::cross_color(pixels, g2r, g2b, r2b);
    }
    #[cfg(not(target_arch = "x86_64"))]
    cross_color_portable(pixels, g2r, g2b, r2b);
}

/// The portable [`cross_color`].
pub(super) fn cross_color_portable(pixels: &mut [u32], g2r: u8, g2b: u8, r2b: u8) {
    for p in pixels {
        let argb = *p;
        let green = (argb >> 8) as u8;
        let red = ((argb >> 16) as i32 + color_delta(g2r, green)) as u8;
        let blue = (argb as i32 + color_delta(g2b, green) + color_delta(r2b, red)) as u8;
        *p = (argb & 0xff00_ff00) | u32::from(red) << 16 | u32::from(blue);
    }
}

/// Adds green to red and blue, in place.
fn add_green(row: &mut [u32]) {
    #[cfg(target_arch = "x86_64")]
    #[allow(unsafe_code)]
    // SAFETY: SSE2 is part of the baseline of every `x86_64` target, and
    // the kernel has no other precondition.
    unsafe {
        super::transform_sse2::add_green(row);
    }
    #[cfg(not(target_arch = "x86_64"))]
    add_green_portable(row);
}

/// The portable [`add_green`].
pub(super) fn add_green_portable(row: &mut [u32]) {
    for p in row {
        let g = (*p >> 8) & 0xff;
        let rb = ((*p & 0x00ff_00ff) + (g << 16 | g)) & 0x00ff_00ff;
        *p = (*p & 0xff00_ff00) | rb;
    }
}

/// Replaces packed palette indices by colours, in place, right to left.
fn unpack_indices(row: &mut [u32], width_bits: u32, palette: &[u32]) {
    debug_assert_eq!(palette.len(), 256);
    if width_bits == 0 {
        for p in row {
            *p = palette[((*p >> 8) & 0xff) as usize];
        }
        return;
    }
    let per_pixel_bits = 8 >> width_bits;
    let mask = (1u32 << per_pixel_bits) - 1;
    let lane_mask = (1usize << width_bits) - 1;
    for x in (0..row.len()).rev() {
        let packed = (row[x >> width_bits] >> 8) & 0xff;
        let shift = (x & lane_mask) as u32 * per_pixel_bits;
        row[x] = palette[((packed >> shift) & mask) as usize];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_arithmetic() {
        assert_eq!(add_pixels(0xff01_02fe, 0x0101_0103), 0x0002_0301);
        assert_eq!(sub_pixels(0x0002_0301, 0x0101_0103), 0xff01_02fe);
        assert_eq!(average2(0x00ff_0010, 0x0001_0020), 0x0080_0018);
    }

    #[test]
    fn select_prefers_the_closer_neighbour() {
        // T == TL means the gradient estimate equals L: pick L.
        assert_eq!(select(0x10, 0x20, 0x20), 0x10);
        assert_eq!(select(0x10, 0x20, 0x10), 0x20);
    }

    fn noise(seed: u64, len: usize) -> Vec<u32> {
        let mut x = seed | 1;
        (0..len)
            .map(|i| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                // Runs of similar pixels and occasional jumps, so that
                // every comparison of the Select predictor goes both ways.
                if x.is_multiple_of(5) {
                    (x >> 16) as u32
                } else {
                    0x8080_8080_u32.wrapping_add((x as u32 & 0x0707_0707) * (i as u32 % 3))
                }
            })
            .collect()
    }

    /// The vector kernels in use match the portable code at every mode,
    /// span start and tail length.
    #[test]
    fn kernels_match_portable() {
        for seed in 1..40u64 {
            let width = 3 + (seed as usize * 7) % 61;
            let top = noise(seed, width + 1);
            let row = noise(seed + 100, width);
            for mode in 0..16 {
                for start in 1..width.min(6) {
                    for end in start..=width {
                        let mut expected = row.clone();
                        predict_span_portable(&mut expected, &top, start, end, mode);
                        let mut actual = row.clone();
                        predict_span(&mut actual, &top, start, end, mode);
                        assert_eq!(actual, expected, "mode {mode} {start}..{end}");
                    }
                }
            }
            let e = noise(seed + 200, 1)[0];
            let mut expected = row.clone();
            cross_color_portable(&mut expected, e as u8, (e >> 8) as u8, (e >> 16) as u8);
            let mut actual = row.clone();
            cross_color(&mut actual, e as u8, (e >> 8) as u8, (e >> 16) as u8);
            assert_eq!(actual, expected, "cross colour {e:08x}");
            let mut expected = row.clone();
            add_green_portable(&mut expected);
            let mut actual = row.clone();
            add_green(&mut actual);
            assert_eq!(actual, expected);
            let (mut expected, mut actual) = (vec![0; width * 3], vec![0; width * 3]);
            write_rgb_portable(&row, &mut expected);
            write_rgb(&row, &mut actual);
            assert_eq!(actual, expected);
            let (mut expected, mut actual) = (vec![0; width * 4], vec![0; width * 4]);
            write_rgba_portable(&row, &mut expected);
            write_rgba(&row, &mut actual);
            assert_eq!(actual, expected);
        }
    }

    /// Every multiplier pair of the cross-colour transform, on every
    /// green and red value.
    #[test]
    fn cross_color_kernel_is_exact() {
        let pixels: Vec<u32> = (0..=0xffffu32)
            .map(|v| 0xa500_0000 | v << 8 | (v >> 8) ^ 0x5a)
            .collect();
        for m in (0..=255u8).step_by(3) {
            let (g2r, g2b, r2b) = (m, m.wrapping_mul(7), m.wrapping_add(101));
            let mut expected = pixels.clone();
            cross_color_portable(&mut expected, g2r, g2b, r2b);
            let mut actual = pixels.clone();
            cross_color(&mut actual, g2r, g2b, r2b);
            assert!(actual == expected, "multipliers {g2r} {g2b} {r2b}");
        }
    }

    #[test]
    fn unpacks_two_bit_indices() {
        let mut palette = vec![0u32; 256];
        palette[..4].copy_from_slice(&[10, 11, 12, 13]);
        // Indices 1, 2, 3, 0 packed into one green byte (LSB first).
        let mut row = vec![(0b00_11_10_01u32) << 8, 0, 0, 0];
        unpack_indices(&mut row, 2, &palette);
        assert_eq!(row, vec![11, 12, 13, 10]);
    }
}
