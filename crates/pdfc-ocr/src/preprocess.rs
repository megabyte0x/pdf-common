//! Image preprocessing: binarisation (Otsu, Sauvola), speck removal, skew
//! estimation by projection profiles, rotation and resampling.
//!
//! References: N. Otsu, "A threshold selection method from gray-level
//! histograms", IEEE SMC 9(1), 1979; J. Sauvola and M. Pietikäinen,
//! "Adaptive document image binarization", Pattern Recognition 33(2), 2000;
//! skew by maximising the variance of the horizontal projection profile
//! (W. Postl, "Detection of linear oblique structures and skew scan in
//! digitized documents", ICPR 1986).

use crate::binary::BinaryImage;
use crate::components::Components;
use crate::image::GrayImage;

/// Gray levels.
const LEVELS: usize = 256;
/// Dynamic range of the standard deviation in Sauvola's formula.
const SAUVOLA_RANGE: f64 = 128.0;
/// Largest skew searched, in degrees.
const SKEW_RANGE_DEGREES: f32 = 15.0;
/// Most points sampled from the page for skew estimation.
const SKEW_POINTS_MAX: usize = 200_000;

/// Clockwise quarter-turn rotation applied to bring a page upright.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Rotation {
    /// Upright (0°).
    #[default]
    None,
    /// Rotated 90° clockwise.
    Cw90,
    /// Rotated 180°.
    Cw180,
    /// Rotated 270° clockwise (90° counter-clockwise).
    Cw270,
}

impl Rotation {
    /// All four quarter turns in canonical order.
    pub const ALL: [Self; 4] = [Self::None, Self::Cw90, Self::Cw180, Self::Cw270];

    /// Clockwise rotation angle in degrees (`0`, `90`, `180`, or `270`).
    #[must_use]
    pub const fn degrees(self) -> u16 {
        match self {
            Self::None => 0,
            Self::Cw90 => 90,
            Self::Cw180 => 180,
            Self::Cw270 => 270,
        }
    }

    /// The quarter-turn rotation that undoes `self`.
    #[must_use]
    pub const fn inverse(self) -> Self {
        match self {
            Self::None => Self::None,
            Self::Cw90 => Self::Cw270,
            Self::Cw180 => Self::Cw180,
            Self::Cw270 => Self::Cw90,
        }
    }
}

/// Otsu's global threshold: the gray level that maximises the variance
/// between the dark and light classes. Pixels `<=` the result are ink.
#[must_use]
pub fn otsu_threshold(gray: &GrayImage) -> u8 {
    let mut histogram = [0u64; LEVELS];
    for &p in gray.pixels() {
        histogram[p as usize] += 1;
    }
    otsu_from_histogram(&histogram)
}

fn otsu_from_histogram(histogram: &[u64; LEVELS]) -> u8 {
    let total: u64 = histogram.iter().sum();
    let weighted_total: f64 = histogram
        .iter()
        .enumerate()
        .map(|(v, &n)| v as f64 * n as f64)
        .sum();
    let mut best = (0u8, -1.0f64);
    let (mut count_dark, mut sum_dark) = (0u64, 0f64);
    for (level, &count) in histogram.iter().enumerate().take(LEVELS - 1) {
        count_dark += count;
        sum_dark += level as f64 * count as f64;
        let count_light = total - count_dark;
        if count_dark == 0 || count_light == 0 {
            continue;
        }
        let mean_dark = sum_dark / count_dark as f64;
        let mean_light = (weighted_total - sum_dark) / count_light as f64;
        let between = count_dark as f64 * count_light as f64 * (mean_dark - mean_light).powi(2);
        if between > best.1 {
            best = (level as u8, between);
        }
    }
    best.0
}

/// Binarises with Otsu's global threshold.
#[must_use]
pub fn binarize_otsu(gray: &GrayImage) -> BinaryImage {
    BinaryImage::threshold(gray, otsu_threshold(gray))
}

/// Binarises with Sauvola's local threshold `m * (1 + k * (s / 128 - 1))`,
/// where `m` and `s` are the mean and standard deviation over a square
/// window of side `2 * half_window + 1` (computed with integral images, so
/// the cost does not depend on the window). Typical values: a window about
/// twice the text height, `k` = 0.34.
///
/// # Panics
/// When `half_window` is 0 or `k` is outside 0..=1.
#[must_use]
pub fn binarize_sauvola(gray: &GrayImage, half_window: u32, k: f32) -> BinaryImage {
    assert!(half_window >= 1, "the window must cover neighbours");
    assert!((0.0..=1.0).contains(&k), "k is a small positive factor");
    let (w, h) = (gray.width() as usize, gray.height() as usize);
    let (sums, squares) = integral_images(gray);
    let stride = w + 1;
    let r = half_window as usize;
    let mut ink = vec![0u8; w * h];
    for y in 0..h {
        let (y0, y1) = (y.saturating_sub(r), (y + r + 1).min(h));
        for x in 0..w {
            let (x0, x1) = (x.saturating_sub(r), (x + r + 1).min(w));
            let area = ((y1 - y0) * (x1 - x0)) as f64;
            let rect = |t: &[u64]| {
                t[y1 * stride + x1] + t[y0 * stride + x0]
                    - t[y0 * stride + x1]
                    - t[y1 * stride + x0]
            };
            let mean = rect(&sums) as f64 / area;
            let variance = (rect(&squares) as f64 / area - mean * mean).max(0.0);
            let threshold = mean * (1.0 + f64::from(k) * (variance.sqrt() / SAUVOLA_RANGE - 1.0));
            ink[y * w + x] = u8::from(f64::from(gray.pixels()[y * w + x]) <= threshold);
        }
    }
    BinaryImage::from_ink(gray.width(), gray.height(), ink)
}

/// Summed-area tables of the pixels and of their squares, with one extra
/// row and column of zeros.
fn integral_images(gray: &GrayImage) -> (Vec<u64>, Vec<u64>) {
    let (w, h) = (gray.width() as usize, gray.height() as usize);
    let stride = w + 1;
    let mut sums = vec![0u64; stride * (h + 1)];
    let mut squares = vec![0u64; stride * (h + 1)];
    for y in 0..h {
        let (mut row_sum, mut row_square) = (0u64, 0u64);
        for x in 0..w {
            let p = u64::from(gray.pixels()[y * w + x]);
            row_sum += p;
            row_square += p * p;
            sums[(y + 1) * stride + x + 1] = sums[y * stride + x + 1] + row_sum;
            squares[(y + 1) * stride + x + 1] = squares[y * stride + x + 1] + row_square;
        }
    }
    (sums, squares)
}

/// Removes connected ink specks of at most `max_area` pixels (8-connected).
pub fn remove_specks(binary: &mut BinaryImage, max_area: u32) {
    let Ok(components) = Components::find(binary, u32::MAX) else {
        return;
    };
    for run in components.runs() {
        if components.get(run.component).area <= max_area {
            for x in run.x0..run.x1 {
                binary.clear(x, run.y);
            }
        }
    }
}

/// Inverts a gray image (for light text on a dark background).
#[must_use]
pub fn invert(gray: &GrayImage) -> GrayImage {
    let pixels = gray.pixels().iter().map(|&p| 255 - p).collect();
    GrayImage::from_parts(gray.width(), gray.height(), pixels)
}

/// Magnitude from which every float is a whole number (2^23).
const INTEGRAL_FROM: f32 = 8_388_608.0;

/// [`f32::round`] (halves away from zero, sign of zero kept; a NaN stays a
/// NaN) without the library call it becomes on the x86-64 baseline.
#[inline]
fn round(value: f32) -> f32 {
    if value.is_nan() || value.abs() >= INTEGRAL_FROM {
        // Already whole, infinite or NaN.
        return value;
    }
    // In range for the conversion, which truncates; every step is exact.
    // Selects rather than branches: the fraction is unpredictable.
    let truncated = value as i32 as f32;
    let fraction = value - truncated;
    let up = if fraction >= 0.5 { 1.0 } else { 0.0 };
    let down = if fraction <= -0.5 { 1.0 } else { 0.0 };
    // The result has the sign of `value`, also when it is zero.
    (truncated + up - down).copysign(value)
}

/// [`f32::floor`] without a library call (see [`round`]).
#[inline]
fn floor(value: f32) -> f32 {
    if value.is_nan() || value.abs() >= INTEGRAL_FROM {
        return value;
    }
    let truncated = value as i32 as f32;
    let down = if value < truncated { 1.0 } else { 0.0 };
    (truncated - down).copysign(value)
}

/// Estimates the page skew in degrees (positive: text lines descend to the
/// right; [`rotate`] by the returned angle levels them), searching
/// ±15° for the angle whose horizontal projection profile of ink has the
/// largest sum of squares. Returns 0 for pages with too little ink.
#[must_use]
pub fn estimate_skew(binary: &BinaryImage) -> f32 {
    let points = sample_ink(binary);
    if points.len() < 32 {
        return 0.0;
    }
    let rows = binary.height() as usize;
    let score = |degrees: f32| profile_energy(&points, rows, degrees);
    let mut best = (0.0f32, score(0.0));
    let mut step = 1.0f32;
    let mut low = -SKEW_RANGE_DEGREES;
    let mut high = SKEW_RANGE_DEGREES;
    for _ in 0..4 {
        let steps = ((high - low) / step).round() as i32;
        for i in 0..=steps {
            let angle = low + i as f32 * step;
            let s = score(angle);
            if s > best.1 {
                best = (angle, s);
            }
        }
        low = best.0 - step;
        high = best.0 + step;
        step /= 5.0;
    }
    best.0
}

/// Ink pixel positions, subsampled to at most [`SKEW_POINTS_MAX`].
fn sample_ink(binary: &BinaryImage) -> Vec<(f32, f32)> {
    let total = binary.ink_count();
    let keep_every = total / SKEW_POINTS_MAX + 1;
    let mut points = Vec::with_capacity(total.min(SKEW_POINTS_MAX + 1));
    let mut seen = 0usize;
    let cx = binary.width() as f32 / 2.0;
    for y in 0..binary.height() {
        for (x, &v) in binary.row(y).iter().enumerate() {
            if v != 0 {
                if seen.is_multiple_of(keep_every) {
                    points.push((x as f32 - cx, y as f32));
                }
                seen += 1;
            }
        }
    }
    points
}

/// Sum of squared row counts after shearing the points by `degrees`.
fn profile_energy(points: &[(f32, f32)], rows: usize, degrees: f32) -> f64 {
    let slope = degrees.to_radians().tan();
    let margin = rows; // room for the shear, which is at most tan(15°) * width / 2
    let mut histogram = vec![0u32; 3 * rows + 2];
    for &(x, y) in points {
        let row = (y - x * slope).round() as i64 + margin as i64;
        if let Ok(index) = usize::try_from(row)
            && let Some(bin) = histogram.get_mut(index)
        {
            *bin += 1;
        }
    }
    histogram.iter().map(|&n| f64::from(n) * f64::from(n)).sum()
}

/// Rotates the content by `degrees` about the centre (counter-clockwise on
/// screen for positive angles, which levels lines that descend to the
/// right by that angle), keeping the size; uncovered pixels get `fill`.
/// Bilinear interpolation.
#[must_use]
pub fn rotate(gray: &GrayImage, degrees: f32, fill: u8) -> GrayImage {
    let (w, h) = (gray.width() as usize, gray.height() as usize);
    let (sin, cos) = degrees.to_radians().sin_cos();
    let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
    let mut out = vec![fill; w * h];
    for y in 0..h {
        for x in 0..w {
            let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
            // Inverse mapping: where in the source does this pixel come from.
            let sx = cos * dx - sin * dy + cx - 0.5;
            let sy = sin * dx + cos * dy + cy - 0.5;
            out[y * w + x] = sample_bilinear(gray, sx, sy, fill);
        }
    }
    GrayImage::from_parts(gray.width(), gray.height(), out)
}

/// Maps a point of the rotated image back to the source image (the
/// inverse of the transform applied by [`rotate`]).
pub(crate) fn rotate_point_back(
    x: f32,
    y: f32,
    width: u32,
    height: u32,
    degrees: f32,
) -> (f32, f32) {
    let (sin, cos) = degrees.to_radians().sin_cos();
    let (cx, cy) = (width as f32 / 2.0, height as f32 / 2.0);
    let (dx, dy) = (x - cx, y - cy);
    (cos * dx - sin * dy + cx, sin * dx + cos * dy + cy)
}

/// Applies an exact lossless clockwise quarter-turn rotation to `gray`.
#[must_use]
pub fn rotate_quarter(gray: &GrayImage, rotation: Rotation) -> GrayImage {
    let (w, h, pixels) = rotate_quarter_buf(gray.width(), gray.height(), gray.pixels(), rotation);
    GrayImage::from_parts(w, h, pixels)
}

/// Applies an exact clockwise quarter-turn rotation to `binary`.
pub(crate) fn rotate_quarter_binary(binary: &BinaryImage, rotation: Rotation) -> BinaryImage {
    let (w, h, ink) = rotate_quarter_buf(binary.width(), binary.height(), binary.ink(), rotation);
    BinaryImage::from_ink(w, h, ink)
}

fn rotate_quarter_buf(
    width: u32,
    height: u32,
    src: &[u8],
    rotation: Rotation,
) -> (u32, u32, Vec<u8>) {
    let (w, h) = (width as usize, height as usize);
    match rotation {
        Rotation::None => (width, height, src.to_vec()),
        Rotation::Cw90 => {
            let mut out = vec![0u8; src.len()];
            for y in 0..h {
                let row = &src[y * w..(y + 1) * w];
                let ox = h - 1 - y;
                for (x, &v) in row.iter().enumerate() {
                    out[x * h + ox] = v;
                }
            }
            (height, width, out)
        }
        Rotation::Cw180 => {
            let mut out = src.to_vec();
            out.reverse();
            (width, height, out)
        }
        Rotation::Cw270 => {
            let mut out = vec![0u8; src.len()];
            for y in 0..h {
                let row = &src[y * w..(y + 1) * w];
                for (x, &v) in row.iter().enumerate() {
                    out[(w - 1 - x) * h + y] = v;
                }
            }
            (height, width, out)
        }
    }
}

/// Maps a continuous coordinate `(x, y)` in a quarter-turn rotated image back
/// to the source image of dimensions `(orig_width, orig_height)`.
pub(crate) fn rotate_quarter_point_back(
    x: f32,
    y: f32,
    orig_width: u32,
    orig_height: u32,
    rotation: Rotation,
) -> (f32, f32) {
    match rotation {
        Rotation::None => (x, y),
        Rotation::Cw90 => (y, orig_height as f32 - x),
        Rotation::Cw180 => (orig_width as f32 - x, orig_height as f32 - y),
        Rotation::Cw270 => (orig_width as f32 - y, x),
    }
}

fn sample_bilinear(gray: &GrayImage, x: f32, y: f32, fill: u8) -> u8 {
    let (w, h) = (i64::from(gray.width()), i64::from(gray.height()));
    let (x0, y0) = (floor(x), floor(y));
    let (fx, fy) = (x - x0, y - y0);
    let (x0, y0) = (x0 as i64, y0 as i64);
    let (p00, p10, p01, p11) = if x0 >= 0 && y0 >= 0 && x0 + 1 < w && y0 + 1 < h {
        // All four neighbours are on the image.
        let at = (y0 * w + x0) as usize;
        let (top, bottom) = (&gray.pixels()[at..], &gray.pixels()[at + w as usize..]);
        (
            f32::from(top[0]),
            f32::from(top[1]),
            f32::from(bottom[0]),
            f32::from(bottom[1]),
        )
    } else {
        let pixel = |px: i64, py: i64| -> f32 {
            if px < 0 || py < 0 || px >= w || py >= h {
                f32::from(fill)
            } else {
                f32::from(gray.pixels()[(py * w + px) as usize])
            }
        };
        (
            pixel(x0, y0),
            pixel(x0 + 1, y0),
            pixel(x0, y0 + 1),
            pixel(x0 + 1, y0 + 1),
        )
    };
    let top = p00 * (1.0 - fx) + p10 * fx;
    let bottom = p01 * (1.0 - fx) + p11 * fx;
    round(top * (1.0 - fy) + bottom * fy).clamp(0.0, 255.0) as u8
}

/// Resamples to `width` x `height` (both at least 1): box averaging on
/// each axis that shrinks, linear interpolation on each axis that grows.
///
/// # Panics
/// When `width` or `height` is 0.
#[must_use]
pub fn resize(gray: &GrayImage, width: u32, height: u32) -> GrayImage {
    assert!(width >= 1 && height >= 1, "resize to an empty image");
    let horizontal = resample_rows(
        gray.pixels(),
        gray.width() as usize,
        gray.height() as usize,
        width as usize,
    );
    let transposed = transpose(&horizontal, width as usize, gray.height() as usize);
    let vertical = resample_rows(
        &transposed,
        gray.height() as usize,
        width as usize,
        height as usize,
    );
    GrayImage::from_parts(
        width,
        height,
        transpose(&vertical, height as usize, width as usize),
    )
}

fn transpose(data: &[u8], width: usize, height: usize) -> Vec<u8> {
    let mut out = vec![0u8; data.len()];
    for y in 0..height {
        for x in 0..width {
            out[x * height + y] = data[y * width + x];
        }
    }
    out
}

/// Resamples each row of `rows` rows from `from` to `to` samples.
fn resample_rows(data: &[u8], from: usize, rows: usize, to: usize) -> Vec<u8> {
    let taps = resample_taps(from, to);
    let mut out = vec![0u8; to * rows];
    for (src, dst) in data.chunks_exact(from).zip(out.chunks_exact_mut(to)) {
        for (d, tap) in dst.iter_mut().zip(&taps) {
            let mut acc = 0f32;
            for &(index, weight) in &tap.weights {
                acc += f32::from(src[index]) * weight;
            }
            *d = acc.round().clamp(0.0, 255.0) as u8;
        }
    }
    out
}

/// Source samples and weights for one output sample.
struct Tap {
    weights: Vec<(usize, f32)>,
}

fn resample_taps(from: usize, to: usize) -> Vec<Tap> {
    let ratio = from as f32 / to as f32;
    (0..to)
        .map(|i| {
            if ratio > 1.0 {
                box_tap(i, ratio, from)
            } else {
                let center = ((i as f32 + 0.5) * ratio - 0.5).clamp(0.0, (from - 1) as f32);
                let left = center.floor() as usize;
                let right = (left + 1).min(from - 1);
                let t = center - left as f32;
                Tap {
                    weights: vec![(left, 1.0 - t), (right, t)],
                }
            }
        })
        .collect()
}

/// Area-weighted average of the source samples covered by output `i`.
fn box_tap(i: usize, ratio: f32, from: usize) -> Tap {
    let start = i as f32 * ratio;
    let end = ((i + 1) as f32 * ratio).min(from as f32);
    let mut weights = Vec::with_capacity(ratio.ceil() as usize + 1);
    let mut s = start.floor() as usize;
    while (s as f32) < end && s < from {
        let covered = (end.min((s + 1) as f32) - start.max(s as f32)).max(0.0);
        if covered > 0.0 {
            weights.push((s, covered / (end - start)));
        }
        s += 1;
    }
    Tap { weights }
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
    fn inline_rounding_matches_the_library() {
        let check = |v: f32| {
            if v.is_nan() {
                assert!(round(v).is_nan() && floor(v).is_nan());
                return;
            }
            assert_eq!(round(v).to_bits(), v.round().to_bits(), "round {v:e}");
            assert_eq!(floor(v).to_bits(), v.floor().to_bits(), "floor {v:e}");
        };
        // Every 251st bit pattern covers all exponents and both signs.
        let mut bits = 0u32;
        while let Some(next) = bits.checked_add(251) {
            check(f32::from_bits(bits));
            bits = next;
        }
        for v in [
            0.5,
            -0.5,
            1.5,
            -1.5,
            2.5,
            -2.5,
            0.499_999_97,
            -0.499_999_97,
            -0.0,
            0.0,
            8_388_607.5,
            -8_388_607.5,
            8_388_608.0,
            4_194_303.5,
            f32::MAX,
            f32::MIN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::MIN_POSITIVE,
            -f32::MIN_POSITIVE,
        ] {
            check(v);
            check(v.next_up());
            check(v.next_down());
        }
    }

    #[test]
    fn rotation_matches_the_plain_bilinear_formula() {
        let (w, h) = (37u32, 23u32);
        let pixels: Vec<u8> = (0..w * h).map(|i| ((i * 97 + 13) % 256) as u8).collect();
        let gray = GrayImage::from_parts(w, h, pixels.clone());
        let reference = |x: f32, y: f32, fill: u8| -> u8 {
            let (x0, y0) = (x.floor(), y.floor());
            let (fx, fy) = (x - x0, y - y0);
            let (x0, y0) = (x0 as i64, y0 as i64);
            let pixel = |px: i64, py: i64| -> f32 {
                if px < 0 || py < 0 || px >= i64::from(w) || py >= i64::from(h) {
                    f32::from(fill)
                } else {
                    f32::from(pixels[(py * i64::from(w) + px) as usize])
                }
            };
            let top = pixel(x0, y0) * (1.0 - fx) + pixel(x0 + 1, y0) * fx;
            let bottom = pixel(x0, y0 + 1) * (1.0 - fx) + pixel(x0 + 1, y0 + 1) * fx;
            (top * (1.0 - fy) + bottom * fy).round().clamp(0.0, 255.0) as u8
        };
        for i in -40..80 {
            for j in -30..60 {
                let (x, y) = (i as f32 * 0.53 - 1.1, j as f32 * 0.47 - 0.9);
                assert_eq!(
                    sample_bilinear(&gray, x, y, 200),
                    reference(x, y, 200),
                    "{x} {y}"
                );
            }
        }
    }

    fn image(width: u32, height: u32, f: impl Fn(u32, u32) -> u8) -> GrayImage {
        let mut pixels = Vec::new();
        for y in 0..height {
            for x in 0..width {
                pixels.push(f(x, y));
            }
        }
        GrayImage::from_parts(width, height, pixels)
    }

    #[test]
    fn otsu_splits_two_levels() {
        let img = image(10, 10, |x, _| if x < 3 { 30 } else { 220 });
        let t = otsu_threshold(&img);
        assert!((30..220).contains(&t));
        let b = binarize_otsu(&img);
        assert_eq!(b.ink_count(), 30);
    }

    #[test]
    fn sauvola_handles_uneven_lighting() {
        // A gradient background with dark dots; a global threshold fails.
        let img = image(64, 16, |x, y| {
            let background = 100 + (x * 2) as u8;
            if x % 8 == 4 && y % 8 == 4 {
                background - 80
            } else {
                background
            }
        });
        let b = binarize_sauvola(&img, 4, 0.34);
        assert_eq!(b.ink_count(), 16);
        assert!(b.is_ink(4, 4) && b.is_ink(60, 12));
    }

    #[test]
    fn specks_are_removed() {
        let img = image(20, 20, |x, y| {
            if (x == 2 && y == 2) || (x >= 10 && y >= 10) {
                0
            } else {
                255
            }
        });
        let mut b = binarize_otsu(&img);
        remove_specks(&mut b, 2);
        assert!(!b.is_ink(2, 2));
        assert_eq!(b.ink_count(), 100);
    }

    #[test]
    fn skew_of_slanted_lines_is_found() {
        let angle = 3.0f32;
        let slope = angle.to_radians().tan();
        let img = image(400, 200, |x, y| {
            let base = y as f32 - (x as f32 - 200.0) * slope;
            if (base as i32).rem_euclid(25) < 3 && x % 7 != 0 {
                0
            } else {
                255
            }
        });
        let estimate = estimate_skew(&binarize_otsu(&img));
        assert!((estimate - angle).abs() < 0.3, "estimate {estimate}");
        let level = rotate(&img, estimate, 255);
        assert!(estimate_skew(&binarize_otsu(&level)).abs() < 0.3);
    }

    #[test]
    fn resize_preserves_flat_images_and_means() {
        let img = image(9, 7, |_, _| 77);
        for (w, h) in [(1, 1), (3, 2), (20, 30), (9, 7)] {
            let r = resize(&img, w, h);
            assert!(r.pixels().iter().all(|&p| p == 77));
        }
        let stripes = image(4, 1, |x, _| if x % 2 == 0 { 0 } else { 200 });
        assert_eq!(resize(&stripes, 2, 1).pixels(), &[100, 100]);
    }

    #[test]
    fn rotation_round_trip_of_a_point() {
        let (x, y) = rotate_point_back(10.0, 20.0, 100, 50, 0.0);
        assert!((x - 10.0).abs() < 1e-4 && (y - 20.0).abs() < 1e-4);
    }

    #[test]
    fn quarter_turn_rotations_and_point_inverses_match() {
        // Non-square 4x3 image with unique pixel values.
        let src = GrayImage::from_parts(4, 3, (1u8..=12).collect());
        for rot in Rotation::ALL {
            let rotated = rotate_quarter(&src, rot);
            let back = rotate_quarter(&rotated, rot.inverse());
            assert_eq!(back, src, "{rot:?}");
            // Verify every pixel centre maps back to its exact source coordinate.
            for oy in 0..rotated.height() {
                for ox in 0..rotated.width() {
                    let (sx, sy) = rotate_quarter_point_back(
                        ox as f32 + 0.5,
                        oy as f32 + 0.5,
                        src.width(),
                        src.height(),
                        rot,
                    );
                    assert_eq!(
                        rotated.get(ox, oy),
                        src.get(sx.floor() as u32, sy.floor() as u32),
                        "{rot:?} at ({ox},{oy})"
                    );
                }
            }
        }
        // Check explicit 90° CW layout of a 2x3 image:
        // [1, 2]      [5, 3, 1]
        // [3, 4]  ->  [6, 4, 2]
        // [5, 6]
        let small = GrayImage::from_parts(2, 3, vec![1, 2, 3, 4, 5, 6]);
        let cw90 = rotate_quarter(&small, Rotation::Cw90);
        assert_eq!((cw90.width(), cw90.height()), (3, 2));
        assert_eq!(cw90.pixels(), &[5, 3, 1, 6, 4, 2]);
        let cw180 = rotate_quarter(&small, Rotation::Cw180);
        assert_eq!(cw180.pixels(), &[6, 5, 4, 3, 2, 1]);
        let cw270 = rotate_quarter(&small, Rotation::Cw270);
        assert_eq!((cw270.width(), cw270.height()), (3, 2));
        assert_eq!(cw270.pixels(), &[2, 4, 6, 1, 3, 5]);
    }
}
