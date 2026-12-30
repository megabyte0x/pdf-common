//! Coverage of small glyphs, kept for the next time they are drawn.
use crate::edges::Sink;
use crate::list::{hollow, outward};
use crate::path::{Matrix, Path};
use crate::raster::border;
use crate::sync::lock;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Glyphs up to this many pixels per em are kept.
pub(crate) const SIZE_MAX: f64 = 256.0;
/// Pixels kept for a document.
const PIXELS_MAX: usize = 1 << 25;
/// Parts of the book, locked apart.
const SHARDS: usize = 32;

/// Outline, matrix, and place within a pixel in steps.
pub(crate) type Key = (usize, [u32; 4], u8, u8);

/// Steps within a pixel that glyphs are placed to: the larger they are, the
/// less a fraction of a pixel shows, and the more a mask of their own costs.
/// Slanted text is rare, and hardly two of its glyphs fall alike.
pub(crate) fn steps(size: f64, m: &Matrix) -> f64 {
    if !m.is_rectilinear() {
        32.0
    } else if size <= 20.0 {
        4.0
    } else if size <= 40.0 {
        2.0
    } else {
        1.0
    }
}

/// Coverage of a glyph, from 0 to 255.
#[derive(Debug)]
pub(crate) struct Mask {
    pub(crate) x0: i32,
    pub(crate) y0: i32,
    pub(crate) w: usize,
    pub(crate) cov: Box<[u8]>,
    // Keeps the address in the key its own.
    _outline: Arc<Path>,
}

/// The masks of a document's glyphs, shared by the threads.
#[derive(Debug, Default)]
pub(crate) struct Book {
    shards: [Mutex<HashMap<Key, Arc<Mask>>>; SHARDS],
    pixels: AtomicUsize,
}

impl Book {
    /// The mask of a glyph; `m` places its outline, `pen` is working memory.
    pub(crate) fn mask(
        &self,
        key: Key,
        outline: &Arc<Path>,
        m: &Matrix,
        pen: &mut Pen,
    ) -> Arc<Mask> {
        let mixed = (key.0 >> 4) ^ (usize::from(key.2) << 2) ^ usize::from(key.3);
        let shard = &self.shards[mixed % SHARDS];
        if let Some(g) = lock(shard).get(&key) {
            return g.clone();
        }
        let g = Arc::new(pen.draw(outline, m));
        let size = g.cov.len() + 64;
        if self.pixels.fetch_add(size, Ordering::Relaxed) + size > PIXELS_MAX {
            for s in &self.shards {
                lock(s).clear();
            }
            self.pixels.store(size, Ordering::Relaxed);
        }
        lock(shard).insert(key, g.clone());
        g
    }
}

/// Draws masks.
#[derive(Default)]
pub(crate) struct Pen {
    edges: Vec<crate::edges::Edge>,
    acc: Vec<f32>,
}

impl Pen {
    // The exact area under every edge, summed with its direction: overlapping
    // parts of a glyph run the same way round and add up to more than one.
    fn draw(&mut self, outline: &Arc<Path>, m: &Matrix) -> Mask {
        let b = outward(m.bounds(outline.bounds()), [-4096, -4096, 4096, 4096]);
        if hollow(b) {
            return Mask {
                x0: 0,
                y0: 0,
                w: 0,
                cov: Box::default(),
                _outline: outline.clone(),
            };
        }
        let (w, h) = ((b[2] - b[0]) as usize, (b[3] - b[1]) as usize);
        let mut s = Sink::new([
            f64::from(b[0]) - 1.0,
            f64::from(b[1]) - 1.0,
            f64::from(b[2]) + 1.0,
            f64::from(b[3]) + 1.0,
        ]);
        s.edges = std::mem::take(&mut self.edges);
        s.edges.clear();
        s.fill(&outline.verbs, &outline.pts, m, false);
        let pitch = w + 2;
        self.acc.clear();
        self.acc.resize(pitch * h, 0.0);
        let (ox, oy) = (b[0] as f32, b[1] as f32);
        for e in &s.edges {
            let down = e.y0 < e.y1;
            let (xa, ya, xb, yb) = if down {
                (e.x0 - ox, e.y0 - oy, e.x1 - ox, e.y1 - oy)
            } else {
                (e.x1 - ox, e.y1 - oy, e.x0 - ox, e.y0 - oy)
            };
            let slope = (xb - xa) / (yb - ya);
            let first = ya.max(0.0) as usize;
            let last = (yb.max(0.0).ceil() as usize).min(h);
            for (y, row) in (first..last).zip(self.acc.chunks_exact_mut(pitch).skip(first)) {
                let top = ya.max(y as f32);
                let bottom = yb.min((y + 1) as f32);
                let t = bottom - top;
                if t > 0.0 {
                    border(
                        row,
                        xa + (top - ya) * slope,
                        xa + (bottom - ya) * slope,
                        if down { t } else { -t },
                    );
                }
            }
        }
        self.edges = s.edges;
        let mut cov = Vec::with_capacity(w * h);
        for row in self.acc.chunks_exact(pitch) {
            let mut sum = 0.0f32;
            cov.extend(row[..w].iter().map(|a| {
                sum += a;
                (sum.abs().min(1.0) * 255.0 + 0.5) as u8
            }));
        }
        Mask {
            x0: b[0],
            y0: b[1],
            w,
            cov: cov.into_boxed_slice(),
            _outline: outline.clone(),
        }
    }
}
