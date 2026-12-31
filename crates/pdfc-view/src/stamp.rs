//! Pictures of small transparency groups that a page places again and again.
//!
//! An isolated group looks the same wherever it lands, whatever lies under
//! it: once painted, its pixels can be placed like those of an image. Groups
//! of a few pixels are painted enlarged and then averaged: painted small,
//! every clip inside would take its share of the same pixel again.
use crate::list::{Box4, List, Px, Shade, ShadeScratch};
use crate::obj::Stream;
use crate::paint::Painter;
use crate::path::Matrix;
use std::collections::HashMap;
use std::sync::Arc;

/// Side in pixels of the largest group kept as a picture.
pub(crate) const SIDE_MAX: i32 = 72;
/// A form is drawn in full this many times before pictures of it are made.
const USES_MIN: u32 = 8;
/// Groups up to this side are painted enlarged, at least this much.
const SMALL_SIDE: f64 = 16.0;
const ENLARGED_SIDE_MIN: f64 = 32.0;
/// The most a picture is enlarged, in doublings.
const DOUBLINGS_MAX: i32 = 40;
/// Pictures are laid out to this part of a pixel.
const PHASES: f64 = 4.0;
/// Two matrices are the same when no corner moves more than this part of a
/// pixel.
const GRAIN: f64 = 64.0;
/// Pixels kept.
const PIXELS_MAX: usize = 1 << 25;

/// Form, matrix, place within a pixel and inherited state.
type Key = (usize, [i64; 4], [u8; 2], u64);

/// The pictures made so far.
#[derive(Default)]
pub(crate) struct Book {
    // The forms are kept, or others could come to lie where they were.
    uses: HashMap<usize, (u32, Arc<Stream>)>,
    pictures: HashMap<Key, Option<Arc<Stamp>>>,
    pixels: usize,
    painter: Painter,
}

/// A picture's place.
pub(crate) struct Spot {
    key: Key,
    /// The matrix the picture is painted with.
    pub(crate) matrix: Matrix,
    /// Where its origin goes, in pixels.
    pub(crate) origin: [f64; 2],
    /// How many of its pixels make one of the page's, along a side.
    pub(crate) scale: f64,
}

impl Spot {
    /// Splits a form's matrix into a picture's and a whole number of pixels.
    pub(crate) fn new(form: usize, m: &Matrix, bbox: &[f64; 4], inherited: u64) -> Option<Self> {
        let b = m.bounds(*bbox);
        let side = (b[2] - b[0]).max(b[3] - b[1]);
        let small = side <= SMALL_SIDE;
        let scale = if small {
            let n = (ENLARGED_SIDE_MIN / side).log2().ceil();
            2f64.powi((n.min(1e3) as i32).clamp(1, DOUBLINGS_MAX))
        } else {
            1.0
        };
        let m = m.then(&Matrix::scale(scale, scale));
        let reach = bbox.iter().fold(0.0f64, |a, b| a.max(b.abs()));
        let grain = reach * GRAIN;
        let mut linear = [0; 4];
        for (l, v) in linear.iter_mut().zip(&m.0) {
            let v = (v * grain).round();
            if v.abs() >= 1e15 || v.is_nan() {
                return None;
            }
            *l = v as i64;
        }
        let place = |v: f64| {
            let v = (v * PHASES).round() / PHASES;
            (v.abs() < 1e9).then_some((v.floor() as i32, v - v.floor()))
        };
        let ((x, fx), (y, fy)) = if small {
            ((0, 0.0), (0, 0.0))
        } else {
            (place(m.0[4])?, place(m.0[5])?)
        };
        let origin = if small {
            [m.0[4] / scale, m.0[5] / scale]
        } else {
            [f64::from(x), f64::from(y)]
        };
        Some(Self {
            key: (
                form,
                linear,
                [(fx * PHASES) as u8, (fy * PHASES) as u8],
                inherited,
            ),
            matrix: Matrix([m.0[0], m.0[1], m.0[2], m.0[3], fx, fy]),
            origin,
            scale,
        })
    }
}

impl Book {
    /// Counts a use of a form; whether pictures of it are worth making.
    pub(crate) fn used(&mut self, form: &Arc<Stream>) -> bool {
        let at = Arc::as_ptr(form) as usize;
        let (n, _) = self.uses.entry(at).or_insert_with(|| (0, form.clone()));
        *n = n.saturating_add(1);
        *n > USES_MIN
    }

    /// `None` when there is no picture yet, `Some(None)` when there never
    /// will be.
    pub(crate) fn get(&self, at: &Spot) -> Option<Option<Arc<Stamp>>> {
        self.pictures.get(&at.key).cloned()
    }

    /// Whether there is room for more.
    pub(crate) const fn open(&self) -> bool {
        self.pixels < PIXELS_MAX
    }

    pub(crate) fn refuse(&mut self, at: &Spot) {
        self.pictures.insert(at.key, None);
    }

    pub(crate) fn add(
        &mut self,
        at: &Spot,
        list: &List,
        bounds: Box4,
        sampled: bool,
    ) -> Arc<Stamp> {
        self.painter.sample(sampled);
        let px = self.painter.canvas(bounds, list, &[[0.0; 2]]);
        self.pixels += px.len();
        let s = Arc::new(Stamp { bounds, px });
        self.pictures.insert(at.key, Some(s.clone()));
        s
    }
}

/// The pixels of a group.
pub(crate) struct Stamp {
    pub(crate) bounds: Box4,
    px: Vec<Px>,
}

/// A picture somewhere on the page.
pub(crate) struct Stamped {
    pub(crate) stamp: Arc<Stamp>,
    pub(crate) origin: [f64; 2],
    pub(crate) scale: f64,
    /// Take one of its pixels instead of the average of many.
    pub(crate) nearest: bool,
}

impl Stamped {
    /// The pixels it covers.
    pub(crate) fn bounds(&self) -> [f64; 4] {
        let b = self.stamp.bounds.map(|v| f64::from(v) / self.scale);
        let o = self.origin;
        [b[0] + o[0], b[1] + o[1], b[2] + o[0], b[3] + o[1]]
    }

    // Part of a picture's row, its first pixel at `x` of the page.
    fn copy(&self, x: i64, y: i64, out: &mut [Px]) {
        let b = self.stamp.bounds;
        let clear = [0.0; 4];
        let y = y - i64::from(b[1]);
        if y < 0 || y >= i64::from(b[3] - b[1]) {
            out.fill(clear);
            return;
        }
        let w = (b[2] - b[0]) as usize;
        let row = &self.stamp.px[y as usize * w..][..w];
        for (i, o) in out.iter_mut().enumerate() {
            *o = usize::try_from(x + i as i64 - i64::from(b[0]))
                .ok()
                .and_then(|at| row.get(at))
                .copied()
                .unwrap_or(clear);
        }
    }
}

/// The pixels a stretch covers and how much of each: the first one, one past
/// the last, the share of the first and of the last.
fn stretch(from: f64, to: f64, n: usize) -> Option<(usize, usize, f32, f32)> {
    let (from, to) = (from.max(0.0), to.min(n as f64));
    if from >= to {
        return None;
    }
    let (a, b) = (from as usize, (to.ceil() as usize).min(n));
    let first = (to.min(a as f64 + 1.0) - from) as f32;
    let last = (to - from.max(b as f64 - 1.0)) as f32;
    Some((a, b, first, last))
}

impl Shade for Stamped {
    fn row(&self, x: i32, y: i32, _: &[f32], out: &mut [Px], scratch: &mut ShadeScratch) {
        let b = self.stamp.bounds;
        let o = [
            self.origin[0] + scratch.shift[0],
            self.origin[1] + scratch.shift[1],
        ];
        if self.scale <= 1.0 {
            let whole = o.map(|v| v.round() as i64);
            self.copy(i64::from(x) - whole[0], i64::from(y) - whole[1], out);
            return;
        }
        let k = self.scale;
        let w = (b[2] - b[0]) as usize;
        let h = (b[3] - b[1]) as usize;
        let top = (f64::from(y) - o[1]) * k - f64::from(b[1]);
        let left = (f64::from(x) - o[0]) * k - f64::from(b[0]);
        out.fill([0.0; 4]);
        if self.nearest {
            let at = |v: f64, n: usize| {
                let v = v + 0.5 * k;
                (v >= 0.0 && v < n as f64).then_some(v as usize)
            };
            if let Some(y) = at(top, h) {
                let row = &self.stamp.px[y * w..][..w];
                for (i, o) in out.iter_mut().enumerate() {
                    if let Some(x) = at(left + i as f64 * k, w) {
                        *o = row[x];
                    }
                }
            }
            return;
        }
        let Some((y0, y1, first, last)) = stretch(top, top + k, h) else {
            return;
        };
        let share = (1.0 / (k * k)) as f32;
        for (i, o) in out.iter_mut().enumerate() {
            let at = left + i as f64 * k;
            let Some((x0, x1, start, end)) = stretch(at, at + k, w) else {
                continue;
            };
            let mut sum = [0.0f32; 4];
            for v in y0..y1 {
                let tall = if v == y0 {
                    first
                } else if v + 1 == y1 {
                    last
                } else {
                    1.0
                };
                let mut line = [0.0f32; 4];
                for (u, p) in (x0..x1).zip(&self.stamp.px[v * w + x0..v * w + x1]) {
                    let wide = if u == x0 {
                        start
                    } else if u + 1 == x1 {
                        end
                    } else {
                        1.0
                    };
                    for (s, p) in line.iter_mut().zip(p) {
                        *s += p * wide;
                    }
                }
                for (s, l) in sum.iter_mut().zip(line) {
                    *s += l * tall;
                }
            }
            *o = sum.map(|v| v * share);
        }
    }
}
