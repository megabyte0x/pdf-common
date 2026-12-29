//! Inverse wavelet transform by rows (T.800, Annex F).
//!
//! [`Rows`] produces the rows of one resolution from the four bands below it,
//! two at a time. All vertical steps run in one loop over a few rows, so a
//! level goes through the cache once and any range of rows can start on its
//! own.
use crate::codestream::Rect;

/// The samples of one band.
#[derive(Clone, Copy)]
pub(crate) enum Plane<'a, T> {
    /// All zeros.
    Blank,
    Full(&'a [T]),
    /// Integers to multiply by a step, at half the memory.
    Scaled(&'a [i16], f32),
}
impl<T: Kernel> Plane<'_, T> {
    /// Read a row of as many samples as `out` takes, times `gain`.
    pub(crate) fn row(self, y: usize, gain: f32, out: &mut [T]) {
        let w = out.len();
        match self {
            Self::Blank => out.fill(T::default()),
            Self::Full(data) => {
                for (o, v) in out.iter_mut().zip(&data[y * w..][..w]) {
                    *o = v.scale(gain);
                }
            }
            Self::Scaled(data, step) => {
                let gain = gain * step;
                for (o, &v) in out.iter_mut().zip(&data[y * w..][..w]) {
                    *o = T::scaled(v, gain);
                }
            }
        }
    }
}

/// One resolution and the bands it is made of.
#[derive(Clone, Copy)]
pub(crate) struct Level<'a, T> {
    pub(crate) rect: Rect,
    pub(crate) low: Plane<'a, T>,
    /// Horizontally high, vertically high, both.
    pub(crate) high: [Plane<'a, T>; 3],
}

/// Scaling of a band by the transform. The scale of high bands is part of
/// their quantization step. A side of one sample is not transformed.
pub(crate) fn band_gain(rect: Rect, high_x: bool, high_y: bool) -> f32 {
    let axis = |n: usize, high: bool| match (n, high) {
        (0 | 1, _) => 1.0,
        (_, false) => LOW_GAIN,
        (_, true) => HIGH_GAIN,
    };
    axis(rect.w(), high_x) * axis(rect.h(), high_y)
}

const LOW_GAIN: f32 = 1.230_174_1;
// 2/K with 13 fractional bits, as common encoders and decoders have it.
const HIGH_GAIN: f32 = 13_318.0 / 8192.0;
const DELTA: f32 = -0.443_506_87;
const GAMMA: f32 = -0.882_911_1;
const BETA: f32 = 0.052_980_117;
const ALPHA: f32 = 1.586_134_3;

pub(crate) trait Kernel: Copy + Default + Send + Sync + 'static {
    /// Pairs of rows that the vertical steps look ahead.
    const LOOKAHEAD: i64;
    /// Undo the horizontal steps on padded low and high samples.
    fn horizontal(low: &mut [Self], high: &mut [Self], odd: bool);
    /// Feed one pair of rows and take out the one `LOOKAHEAD` pairs before.
    fn vertical(rows: [&[Self]; 2], state: &mut [Vec<Self>; 4], out: [&mut [Self]; 2]);
    fn scale(self, gain: f32) -> Self;
    /// A sample of [`Plane::Scaled`].
    fn scaled(v: i16, gain: f32) -> Self;
    /// The only sample of an odd one-sample line.
    fn single(self) -> Self;
}

/// `f(target, left, right)` for every inner sample of a padded line, whose
/// neighbors start at `from` in the other one.
#[inline]
fn lift<T: Copy>(target: &mut [T], other: &[T], from: usize, f: impl Fn(T, T, T) -> T) {
    let n = target.len() - 2;
    let target = &mut target[1..=n];
    let left = &other[from..][..n];
    let right = &other[from + 1..][..n];
    for ((t, &l), &r) in target.iter_mut().zip(left).zip(right) {
        *t = f(*t, l, r);
    }
}

/// Mirror a line: beyond each end lies the nearest sample of the same kind.
#[inline]
fn pad<T: Copy>(line: &mut [T]) {
    let n = line.len();
    debug_assert!(n > 2);
    line[0] = line[1];
    line[n - 1] = line[n - 2];
}

impl Kernel for f32 {
    const LOOKAHEAD: i64 = 2;
    fn horizontal(low: &mut [Self], high: &mut [Self], odd: bool) {
        let (to_low, to_high) = (usize::from(odd), usize::from(!odd));
        for (inner, outer) in [(DELTA, GAMMA), (BETA, ALPHA)] {
            pad(high);
            lift(low, high, to_low, |v, l, r| v + inner * (l + r));
            pad(low);
            lift(high, low, to_high, |v, l, r| v + outer * (l + r));
        }
    }
    #[inline(never)]
    fn vertical(rows: [&[Self]; 2], state: &mut [Vec<Self>; 4], out: [&mut [Self]; 2]) {
        let [even, odd] = rows;
        let [out_even, out_odd] = out;
        let n = even.len();
        let odd = &odd[..n];
        let (out_even, out_odd) = (&mut out_even[..n], &mut out_odd[..n]);
        let [s0, s1, s2, s3] = state;
        let (s0, s1) = (&mut s0[..n], &mut s1[..n]);
        let (s2, s3) = (&mut s2[..n], &mut s3[..n]);
        for i in 0..n {
            let a = even[i] + DELTA * (s0[i] + odd[i]);
            let b = s0[i] + GAMMA * (s1[i] + a);
            let c = s1[i] + BETA * (s2[i] + b);
            let d = s2[i] + ALPHA * (s3[i] + c);
            out_even[i] = s3[i];
            out_odd[i] = d;
            s0[i] = odd[i];
            s1[i] = a;
            s2[i] = b;
            s3[i] = c;
        }
    }
    fn scale(self, gain: f32) -> Self {
        self * gain
    }
    fn scaled(v: i16, gain: f32) -> Self {
        f32::from(v) * gain
    }
    fn single(self) -> Self {
        self
    }
}

impl Kernel for i32 {
    const LOOKAHEAD: i64 = 1;
    fn horizontal(low: &mut [Self], high: &mut [Self], odd: bool) {
        let (to_low, to_high) = (usize::from(odd), usize::from(!odd));
        pad(high);
        lift(low, high, to_low, |v, l, r| {
            v.wrapping_sub(l.wrapping_add(r).wrapping_add(2) >> 2)
        });
        pad(low);
        lift(high, low, to_high, |v, l, r| {
            v.wrapping_add(l.wrapping_add(r) >> 1)
        });
    }
    #[inline(never)]
    fn vertical(rows: [&[Self]; 2], state: &mut [Vec<Self>; 4], out: [&mut [Self]; 2]) {
        let [even, odd] = rows;
        let [out_even, out_odd] = out;
        let n = even.len();
        let odd = &odd[..n];
        let (out_even, out_odd) = (&mut out_even[..n], &mut out_odd[..n]);
        let [s0, s1, ..] = state;
        let (s0, s1) = (&mut s0[..n], &mut s1[..n]);
        for i in 0..n {
            let a = even[i].wrapping_sub(s0[i].wrapping_add(odd[i]).wrapping_add(2) >> 2);
            out_even[i] = s1[i];
            out_odd[i] = s0[i].wrapping_add(s1[i].wrapping_add(a) >> 1);
            s0[i] = odd[i];
            s1[i] = a;
        }
    }
    fn scale(self, _: f32) -> Self {
        self
    }
    fn scaled(v: i16, _: f32) -> Self {
        v.into()
    }
    fn single(self) -> Self {
        self / 2
    }
}

/// Rows of a synthesized resolution, two at a time.
pub(crate) struct Rows<'a, T> {
    level: Level<'a, T>,
    low_gain: f32,
    /// The pair of rows that the next call returns.
    pair: i64,
    state: [Vec<T>; 4],
    raw: [Vec<T>; 2],
    low: Vec<T>,
    high: Vec<T>,
}
impl<'a, T: Kernel> Rows<'a, T> {
    /// Start at the pair of rows that holds row `first`.
    pub(crate) fn new(level: Level<'a, T>, first: u32) -> Self {
        let rect = level.rect;
        let w = rect.w();
        assert!(!rect.is_empty() && (rect.y0..rect.y1).contains(&first));
        let line = || vec![T::default(); w];
        let mut rows = Self {
            level,
            low_gain: band_gain(rect, false, false),
            pair: i64::from(first / 2),
            state: [line(), line(), line(), line()],
            raw: [line(), line()],
            low: vec![T::default(); rect.band(false, false).w() + 2],
            high: vec![T::default(); rect.band(true, false).w() + 2],
        };
        if rect.h() > 1 {
            // Warm up on rows whose results are not complete.
            let mut unused = [line(), line()];
            for pair in rows.pair - T::LOOKAHEAD..rows.pair + T::LOOKAHEAD {
                rows.feed(pair);
                let [a, b] = &mut unused;
                T::vertical([&rows.raw[0], &rows.raw[1]], &mut rows.state, [a, b]);
            }
        }
        rows
    }

    /// Write the next even row and the odd row after it. A row outside the
    /// resolution gets values without meaning.
    pub(crate) fn next_pair(&mut self, even: &mut [T], odd: &mut [T]) {
        let rect = self.level.rect;
        if rect.h() == 1 {
            let low = rect.y0.is_multiple_of(2);
            self.raw_row(rect.y0, 0);
            if low {
                even.copy_from_slice(&self.raw[0]);
            } else {
                for (o, v) in odd.iter_mut().zip(&self.raw[0]) {
                    *o = v.single();
                }
            }
            return;
        }
        self.feed(self.pair + T::LOOKAHEAD);
        self.pair += 1;
        T::vertical([&self.raw[0], &self.raw[1]], &mut self.state, [even, odd]);
    }

    /// Prepare rows `2 * pair` and `2 * pair + 1`, mirrored into the image.
    fn feed(&mut self, pair: i64) {
        let Rect { y0, y1, .. } = self.level.rect;
        let (first, last) = (i64::from(y0), i64::from(y1) - 1);
        let period = 2 * (last - first);
        for slot in 0..2 {
            let at = (2 * pair + slot - first).rem_euclid(period);
            let y = first + at.min(period - at);
            self.raw_row(y as u32, slot as usize);
        }
    }

    /// Undo the horizontal transform of one row.
    fn raw_row(&mut self, y: u32, slot: usize) {
        let Level { rect, low, high } = self.level;
        let (left, right, row, gain) = if y.is_multiple_of(2) {
            let row = y / 2 - rect.y0.div_ceil(2);
            (low, high[0], row as usize, self.low_gain)
        } else {
            (high[1], high[2], (y / 2 - rect.y0 / 2) as usize, 1.0)
        };
        let odd = !rect.x0.is_multiple_of(2);
        let out = &mut self.raw[slot][..];
        if let [only] = out {
            if odd {
                right.row(row, 1.0, std::slice::from_mut(only));
                *only = only.single();
            } else {
                left.row(row, gain, std::slice::from_mut(only));
            }
            return;
        }
        let (l, h) = (self.low.len() - 1, self.high.len() - 1);
        left.row(row, gain, &mut self.low[1..l]);
        right.row(row, 1.0, &mut self.high[1..h]);
        T::horizontal(&mut self.low, &mut self.high, odd);
        let (l, h) = (&self.low[1..l], &self.high[1..h]);
        let (first, second) = if odd { (h, l) } else { (l, h) };
        interleave(first, second, out);
    }
}

#[inline(never)]
fn interleave<T: Copy>(first: &[T], second: &[T], out: &mut [T]) {
    let (pairs, tail) = out.as_chunks_mut::<2>();
    for ((pair, &a), &b) in pairs.iter_mut().zip(first).zip(second) {
        *pair = [a, b];
    }
    if let ([last], Some(&v)) = (tail, first.last()) {
        *last = v;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One-dimensional synthesis straight from the equations of the
    /// standard, on a signal extended by reflection.
    fn line_97(line: &[f32], start: u32) -> Vec<f32> {
        let n = line.len() as i64;
        if n == 1 {
            return line.to_vec();
        }
        let start = i64::from(start);
        let at = |i: i64| {
            let p = (i - start).rem_euclid(2 * (n - 1));
            p.min(2 * (n - 1) - p) as usize
        };
        let mut x: Vec<f32> = (0..n)
            .map(|i| {
                line[i as usize]
                    * if (i + start) % 2 == 0 {
                        LOW_GAIN
                    } else {
                        HIGH_GAIN
                    }
            })
            .collect();
        for (parity, factor) in [(0, DELTA), (1, GAMMA), (0, BETA), (1, ALPHA)] {
            for i in (start..start + n).filter(|i| i % 2 == parity) {
                x[at(i)] += factor * (x[at(i - 1)] + x[at(i + 1)]);
            }
        }
        x
    }

    fn line_53(line: &[i32], start: u32) -> Vec<i32> {
        let n = line.len() as i64;
        let start = i64::from(start);
        if n == 1 {
            return vec![if start % 2 == 0 { line[0] } else { line[0] / 2 }];
        }
        let at = |i: i64| {
            let p = (i - start).rem_euclid(2 * (n - 1));
            p.min(2 * (n - 1) - p) as usize
        };
        let mut x = line.to_vec();
        for i in (start..start + n).filter(|i| i % 2 == 0) {
            x[at(i)] -= (x[at(i - 1)] + x[at(i + 1)] + 2) >> 2;
        }
        for i in (start..start + n).filter(|i| i % 2 != 0) {
            x[at(i)] += (x[at(i - 1)] + x[at(i + 1)]) >> 1;
        }
        x
    }

    fn compare<T: Kernel + std::fmt::Debug>(
        line: fn(&[T], u32) -> Vec<T>,
        sample: impl Fn(i32) -> T,
        near: impl Fn(T, T) -> bool,
    ) {
        let mut seed = 1_u32;
        for (w, h) in (1..=9_u32).flat_map(|w| (1..=9_u32).map(move |h| (w, h))) {
            for (x0, y0) in [(0, 0), (1, 0), (0, 1), (5, 7)] {
                let rect = Rect {
                    x0,
                    y0,
                    x1: x0 + w,
                    y1: y0 + h,
                };
                // Random bands, and the same samples interleaved.
                let mut mixed = vec![T::default(); (w * h) as usize];
                let mut bands: Vec<Vec<T>> = Vec::new();
                for kind in 0..4 {
                    let (hx, hy) = (kind & 1 != 0, kind & 2 != 0);
                    let gain = if kind == 0 {
                        1.0
                    } else {
                        band_gain(rect, hx, hy)
                    };
                    let mut band = Vec::new();
                    for y in (y0..y0 + h).filter(|y| (y % 2 != 0) == hy) {
                        for x in (x0..x0 + w).filter(|x| (x % 2 != 0) == hx) {
                            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                            let v = sample((seed >> 20) as i32 - 2048);
                            mixed[((y - y0) * w + x - x0) as usize] = v;
                            band.push(v.scale(gain));
                        }
                    }
                    bands.push(band);
                }
                let mut expected = mixed;
                for row in expected.chunks_mut(w as usize) {
                    row.copy_from_slice(&line(row, x0));
                }
                for x in 0..w as usize {
                    let column: Vec<T> = expected
                        .iter()
                        .skip(x)
                        .step_by(w as usize)
                        .copied()
                        .collect();
                    for (y, v) in line(&column, y0).into_iter().enumerate() {
                        expected[y * w as usize + x] = v;
                    }
                }
                let zeros = [T::default(); 9];
                let plane = |kind: usize| Plane::Full(&bands[kind][..]);
                let level = Level {
                    rect,
                    low: plane(0),
                    high: [plane(1), plane(2), plane(3)],
                };
                for first in y0..y0 + h {
                    let mut rows = Rows::new(level, first);
                    let mut pair = [zeros[..w as usize].to_vec(), zeros[..w as usize].to_vec()];
                    for y in first..y0 + h {
                        if y == first || y % 2 == 0 {
                            let [a, b] = &mut pair;
                            rows.next_pair(a, b);
                        }
                        let expected = &expected[((y - y0) * w) as usize..][..w as usize];
                        for (&a, &b) in pair[(y % 2) as usize].iter().zip(expected) {
                            assert!(near(a, b), "{rect:?} from {first}, row {y}: {a:?} {b:?}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn rows_match_the_equations_from_any_start() {
        compare::<i32>(line_53, |v| v, |a, b| a == b);
        compare::<f32>(line_97, |v| v as f32 * 0.37, |a, b| (a - b).abs() < 0.01);
    }
}
