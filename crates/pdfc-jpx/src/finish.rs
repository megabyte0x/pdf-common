//! From bands to samples: wavelet synthesis, color transform, conversion.
use crate::{
    Error,
    blocks::{Coefficients, Samples, band_index},
    codestream::Rect,
    image::{MAX_OUTPUT_BITS, Output, zeros},
    parallel,
    synthesis::{Kernel, Level, Plane, Rows},
    tile::Component,
};

/// Fewest rows a thread synthesizes in one go.
const MIN_CHUNK_ROWS: usize = 64;
/// Samples below which a step stays on one thread.
const MIN_PARALLEL_SAMPLES: usize = 1 << 16;

/// The highest or an inner level of a component as input for [`Rows`].
fn level<'a, T: Kernel>(component: &Component, bands: &'a [Samples<T>], r: usize) -> Level<'a, T> {
    let plane = |band: usize| bands[band_index(r, band)].plane();
    Level {
        rect: component.resolutions[r].rect,
        low: bands[0].plane(),
        high: [plane(0), plane(1), plane(2)],
    }
}

/// Synthesize all levels but the highest. The result replaces the lowest band.
pub(crate) fn lower_levels(
    components: &[Component],
    data: &mut [Coefficients],
    threads: usize,
) -> Result<(), Error> {
    let highest = components.iter().map(|c| c.kept).max().unwrap_or(0);
    for r in 1..highest.saturating_sub(1) {
        let mut ints = Vec::new();
        let mut floats = Vec::new();
        for (component, data) in components.iter().zip(&*data) {
            let (mut int, mut float) = (Vec::new(), Vec::new());
            if r + 1 < component.kept {
                let rect = component.resolutions[r].rect;
                let used = band_index(r, 3);
                let samples = rect.w() * rect.h();
                match data {
                    Coefficients::Int(b) if b[..used].iter().any(|b| !b.is_blank()) => {
                        int = zeros(samples)?;
                    }
                    Coefficients::Float(b) if b[..used].iter().any(|b| !b.is_blank()) => {
                        float = zeros(samples)?;
                    }
                    _ => {}
                }
            }
            ints.push(int);
            floats.push(float);
        }
        let samples: usize =
            ints.iter().map(Vec::len).sum::<usize>() + floats.iter().map(Vec::len).sum::<usize>();
        let threads = if samples < MIN_PARALLEL_SAMPLES {
            1
        } else {
            threads
        };
        let mut jobs: Vec<LevelJob<'_>> = Vec::new();
        let outputs = ints.iter_mut().zip(&mut floats);
        for ((component, data), (int, float)) in components.iter().zip(&*data).zip(outputs) {
            match data {
                Coefficients::Int(bands) if !int.is_empty() => {
                    let level = level(component, bands, r);
                    for (y, rows) in chunks(int, level.rect, level.rect.w(), threads) {
                        jobs.push(LevelJob::Int(level, y, rows));
                    }
                }
                Coefficients::Float(bands) if !float.is_empty() => {
                    let level = level(component, bands, r);
                    for (y, rows) in chunks(float, level.rect, level.rect.w(), threads) {
                        jobs.push(LevelJob::Float(level, y, rows));
                    }
                }
                _ => {}
            }
        }
        parallel::run(
            threads,
            jobs,
            || (),
            |(), job| match job {
                LevelJob::Int(level, y, rows) => synthesize(level, y, rows),
                LevelJob::Float(level, y, rows) => synthesize(level, y, rows),
            },
        );
        for ((data, int), float) in data.iter_mut().zip(ints).zip(floats) {
            match data {
                Coefficients::Int(bands) if !int.is_empty() => replace_low(bands, int, r),
                Coefficients::Float(bands) if !float.is_empty() => replace_low(bands, float, r),
                _ => {}
            }
        }
    }
    Ok(())
}

fn replace_low<T>(bands: &mut [Samples<T>], low: Vec<T>, r: usize) {
    bands[0] = Samples::Full(low);
    for band in &mut bands[band_index(r, 0)..band_index(r, 3)] {
        *band = Samples::Blank;
    }
}

enum LevelJob<'a> {
    Int(Level<'a, i32>, u32, &'a mut [i32]),
    Float(Level<'a, f32>, u32, &'a mut [f32]),
}

/// Split rows into pieces that start at an even row, except for the first.
fn chunks<T>(rows: &mut [T], rect: Rect, pitch: usize, threads: usize) -> Vec<(u32, &mut [T])> {
    // The first piece may lose a row, so a single one needs one to spare.
    let height = if threads <= 1 {
        rect.h() + 1
    } else {
        (rect.h() / (4 * threads))
            .max(MIN_CHUNK_ROWS)
            .next_multiple_of(2)
    };
    let mut pieces = Vec::new();
    let (mut y, mut rest) = (rect.y0, rows);
    while !rest.is_empty() {
        let n = (height - y as usize % 2).min(rest.len() / pitch);
        let (piece, tail) = rest.split_at_mut(n * pitch);
        pieces.push((y, piece));
        y += n as u32;
        rest = tail;
    }
    pieces
}

/// Fill rows of a level from row `y` on.
fn synthesize<T: Kernel>(level: Level<'_, T>, y: u32, out: &mut [T]) {
    let w = level.rect.w();
    let mut rows = Rows::new(level, y);
    let mut unused = vec![T::default(); w];
    let mut out = out;
    if !y.is_multiple_of(2) {
        let (row, tail) = out.split_at_mut(w);
        rows.next_pair(&mut unused, row);
        out = tail;
    }
    for pair in out.chunks_mut(2 * w) {
        let (even, odd) = pair.split_at_mut(w);
        let odd = if odd.is_empty() { &mut unused } else { odd };
        rows.next_pair(even, odd);
    }
}

/// Where the rows of a component come from in the last step.
#[derive(Clone, Copy)]
pub(crate) enum Input<'a, T> {
    Level(Level<'a, T>),
    /// A band as it is, or every `1 << skip`-th sample of it for a component
    /// that has too few levels to reduce.
    Band {
        plane: Plane<'a, T>,
        rect: Rect,
        skip: u8,
    },
    Blank,
}
impl<'a, T: Kernel> Input<'a, T> {
    fn new(component: &Component, bands: &'a [Samples<T>], reduce: u8) -> Self {
        if bands.iter().all(Samples::is_blank) {
            Self::Blank
        } else if component.kept > 1 {
            Self::Level(level(component, bands, component.kept - 1))
        } else {
            Self::Band {
                plane: bands[0].plane(),
                rect: component.resolutions[0].rect,
                skip: reduce.saturating_sub(component.levels() as u8),
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Source<'a> {
    Int(Input<'a, i32>),
    Float(Input<'a, f32>),
}
impl<'a> Source<'a> {
    pub(crate) fn new(component: &Component, data: &'a Coefficients, reduce: u8) -> Self {
        match data {
            Coefficients::Int(b) => Self::Int(Input::new(component, b, reduce)),
            Coefficients::Float(b) => Self::Float(Input::new(component, b, reduce)),
        }
    }
}

/// Reads the rows of an [`Input`] in pairs.
enum Reader<'a, T> {
    Rows(Box<Rows<'a, T>>),
    Band {
        plane: Plane<'a, T>,
        rect: Rect,
        skip: u8,
        y: u32,
        line: Vec<T>,
    },
    Blank,
}
impl<'a, T: Kernel> Reader<'a, T> {
    fn new(input: Input<'a, T>, first: u32) -> Self {
        match input {
            Input::Level(level) => Self::Rows(Box::new(Rows::new(level, first))),
            Input::Band { plane, rect, skip } => Self::Band {
                plane,
                rect,
                skip,
                y: first & !1,
                line: vec![T::default(); rect.w()],
            },
            Input::Blank => Self::Blank,
        }
    }
    fn next_pair(&mut self, x0: u32, even: &mut [T], odd: &mut [T]) {
        match self {
            Self::Rows(rows) => rows.next_pair(even, odd),
            Self::Band {
                plane,
                rect,
                skip,
                y,
                line,
            } => {
                for out in [even, odd] {
                    let at = u64::from(*y) << *skip;
                    *y += 1;
                    if at < rect.y0.into() || at >= rect.y1.into() {
                        continue;
                    }
                    plane.row((at - u64::from(rect.y0)) as usize, 1.0, line);
                    let left = ((u64::from(x0) << *skip) - u64::from(rect.x0)) as usize;
                    for (o, v) in out.iter_mut().zip(line[left..].iter().step_by(1 << *skip)) {
                        *o = *v;
                    }
                }
            }
            Self::Blank => {}
        }
    }
}

/// One component's reader and the pair of rows it filled last.
enum Lines<'a> {
    Int(Reader<'a, i32>, [Vec<i32>; 2]),
    Float(Reader<'a, f32>, [Vec<f32>; 2]),
}
impl<'a> Lines<'a> {
    fn new(source: Source<'a>, rect: Rect, first: u32, float: bool) -> Self {
        let w = rect.w();
        match source {
            Source::Float(input) => {
                Self::Float(Reader::new(input, first), [vec![0.0; w], vec![0.0; w]])
            }
            // An empty component goes along with either transform.
            Source::Int(Input::Blank) if float => {
                Self::Float(Reader::Blank, [vec![0.0; w], vec![0.0; w]])
            }
            Source::Int(input) => Self::Int(Reader::new(input, first), [vec![0; w], vec![0; w]]),
        }
    }
    fn next_pair(&mut self, x0: u32) {
        match self {
            Self::Int(reader, [even, odd]) => {
                // The color transform works in place.
                if matches!(reader, Reader::Blank) {
                    even.fill(0);
                    odd.fill(0);
                }
                reader.next_pair(x0, even, odd);
            }
            Self::Float(reader, [even, odd]) => {
                if matches!(reader, Reader::Blank) {
                    even.fill(0.0);
                    odd.fill(0.0);
                }
                reader.next_pair(x0, even, odd);
            }
        }
    }
}

/// Fill interleaved components without data. Zero stands for the middle of
/// the range.
pub(crate) fn fill_blank<O: Output>(bits: &[u8], out: &mut [O]) {
    let middle = |&bits: &u8| O::from_u16(1 << (bits.min(MAX_OUTPUT_BITS) - 1));
    let pixel: Vec<O> = bits.iter().map(middle).collect();
    if let [value] = pixel[..] {
        out.fill(value);
    } else {
        for p in out.chunks_exact_mut(pixel.len()) {
            p.copy_from_slice(&pixel);
        }
    }
}

/// The last level, the color transform and the conversion to samples.
pub(crate) struct Finish<'a> {
    pub(crate) rect: Rect,
    pub(crate) sources: Vec<Source<'a>>,
    pub(crate) bits: Vec<u8>,
    pub(crate) transform: bool,
}
impl Finish<'_> {
    pub(crate) fn run<O: Output>(&self, threads: usize, out: &mut [O]) {
        let n = self.sources.len();
        let blank =
            |s: &Source<'_>| matches!(s, Source::Int(Input::Blank) | Source::Float(Input::Blank));
        if self.sources.iter().all(blank) {
            fill_blank(&self.bits, out);
            return;
        }
        let threads = if out.len() < MIN_PARALLEL_SAMPLES {
            1
        } else {
            threads
        };
        let jobs = chunks(out, self.rect, self.rect.w() * n, threads);
        parallel::run(threads, jobs, || (), |(), (y, rows)| self.rows(y, rows));
    }

    /// Fill the rows from row `first` on.
    fn rows<O: Output>(&self, first: u32, out: &mut [O]) {
        let w = self.rect.w();
        let n = self.sources.len();
        let float = matches!(self.sources[0], Source::Float(_));
        let lines = self
            .sources
            .iter()
            .map(|&s| Lines::new(s, self.rect, first, float));
        let mut lines: Vec<_> = lines.collect();
        let mut planes = vec![O::default(); if n == 1 { 0 } else { n * w }];
        for (y, row) in (first as usize..).zip(out.chunks_exact_mut(n * w)) {
            if y.is_multiple_of(2) || y == first as usize {
                for line in &mut lines {
                    line.next_pair(self.rect.x0);
                }
            }
            let slot = y % 2;
            if self.transform {
                color_transform(&mut lines, slot);
            }
            if n == 1 {
                self.convert(&lines[0], 0, slot, row);
                continue;
            }
            for (c, plane) in planes.chunks_exact_mut(w).enumerate() {
                self.convert(&lines[c], c, slot, plane);
            }
            interleave(&planes, row, n, w);
        }
    }

    fn convert<O: Output>(&self, line: &Lines<'_>, c: usize, slot: usize, out: &mut [O]) {
        let bits = self.bits[c];
        match line {
            Lines::Int(_, rows) => int_samples(&rows[slot], bits, out),
            Lines::Float(_, rows) => float_samples(&rows[slot], bits, out),
        }
    }
}

/// Undo the transform of the first three components, if they agree on one.
fn color_transform(lines: &mut [Lines<'_>], slot: usize) {
    match lines {
        [
            Lines::Float(_, a),
            Lines::Float(_, b),
            Lines::Float(_, c),
            ..,
        ] => irreversible_color(&mut a[slot], &mut b[slot], &mut c[slot]),
        [Lines::Int(_, a), Lines::Int(_, b), Lines::Int(_, c), ..] => {
            reversible_color(&mut a[slot], &mut b[slot], &mut c[slot]);
        }
        _ => {}
    }
}

#[inline(never)]
fn irreversible_color(a: &mut [f32], b: &mut [f32], c: &mut [f32]) {
    for ((a, b), c) in a.iter_mut().zip(b).zip(c) {
        let (y, u, v) = (*a, *b, *c);
        *a = y + 1.402 * v;
        *b = y - 0.344_13 * u - 0.714_14 * v;
        *c = y + 1.772 * u;
    }
}

#[inline(never)]
fn reversible_color(a: &mut [i32], b: &mut [i32], c: &mut [i32]) {
    for ((a, b), c) in a.iter_mut().zip(b).zip(c) {
        let (y, u, v) = (*a, *b, *c);
        let g = y.wrapping_sub(u.wrapping_add(v) >> 2);
        *a = v.wrapping_add(g);
        *b = g;
        *c = u.wrapping_add(g);
    }
}

#[inline(never)]
fn int_samples<O: Output>(line: &[i32], bits: u8, out: &mut [O]) {
    if bits > MAX_OUTPUT_BITS {
        let (half, max) = (1_i64 << (bits - 1), (1_i64 << bits) - 1);
        for (o, &v) in out.iter_mut().zip(line) {
            let v = (i64::from(v) + half).clamp(0, max);
            *o = O::from_u16((v >> (bits - MAX_OUTPUT_BITS)) as u16);
        }
        return;
    }
    let (half, max) = (1_i32 << (bits - 1), (1_i32 << bits) - 1);
    for (o, &v) in out.iter_mut().zip(line) {
        *o = O::from_u16(v.saturating_add(half).clamp(0, max) as u16);
    }
}

#[inline(never)]
fn float_samples<O: Output>(line: &[f32], bits: u8, out: &mut [O]) {
    // Adding this rounds to the nearest integer, ties to even, and leaves it
    // in the low bits.
    const ROUNDING: f32 = 12_582_912.0;
    if bits > MAX_OUTPUT_BITS {
        let (half, max) = (
            2_f64.powi(i32::from(bits) - 1),
            2_f64.powi(bits.into()) - 1.0,
        );
        let scale = 2_f64.powi(i32::from(MAX_OUTPUT_BITS) - i32::from(bits));
        for (o, &v) in out.iter_mut().zip(line) {
            // The cast turns whatever is not a number into zero.
            *o = O::from_u16(((f64::from(v) + half).clamp(0.0, max) * scale) as u16);
        }
        return;
    }
    let (half, max) = ((1_u32 << (bits - 1)) as f32, ((1_u32 << bits) - 1) as f32);
    for (o, &v) in out.iter_mut().zip(line) {
        let v = v + half;
        // Written so that whatever is not a number becomes zero.
        let v = if v > 0.0 { v } else { 0.0 };
        let v = if v < max { v } else { max };
        *o = O::from_u16((v + ROUNDING).to_bits() as u16);
    }
}

#[inline(never)]
fn interleave<O: Output>(planes: &[O], out: &mut [O], n: usize, w: usize) {
    match n {
        3 => {
            let (a, rest) = planes.split_at(w);
            let (b, c) = rest.split_at(w);
            let pixels = out.as_chunks_mut::<3>().0.iter_mut();
            for (((p, &a), &b), &c) in pixels.zip(a).zip(b).zip(c) {
                *p = [a, b, c];
            }
        }
        4 => {
            let (ab, cd) = planes.split_at(2 * w);
            let ((a, b), (c, d)) = (ab.split_at(w), cd.split_at(w));
            let pixels = out.as_chunks_mut::<4>().0.iter_mut();
            for ((((p, &a), &b), &c), &d) in pixels.zip(a).zip(b).zip(c).zip(d) {
                *p = [a, b, c, d];
            }
        }
        _ => {
            for (c, plane) in planes.chunks_exact(w).enumerate() {
                for (p, &v) in out.chunks_exact_mut(n).zip(plane) {
                    p[c] = v;
                }
            }
        }
    }
}
