//! Coverage of small glyphs, kept for the next time they are drawn.
use crate::edges::{Edge, Sink};
use crate::list::{hollow, outward};
use crate::path::{Matrix, Path};
use crate::quick::QuickMap;
use crate::raster::border;
use crate::sync::lock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Glyphs up to this many pixels per em are kept.
pub(crate) const SIZE_MAX: f64 = 256.0;
/// Pixels kept for a document.
const PIXELS_MAX: usize = 1 << 25;
/// Parts of the book, locked apart.
const SHARDS: usize = 32;
/// Edges of outlines a thread keeps, to draw them at other places.
const KEPT_EDGES_MAX: usize = 1 << 16;
/// Rows of a mask are filled up to a multiple of this many pixels.
pub(crate) const STEP: usize = 8;

/// Pixels a glyph may reach from its origin.
const SIDE_MAX: i32 = 4096;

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
    pub(crate) h: usize,
    /// Each pixel three times over, once for each color of what is painted;
    /// each row filled up with nothing to `pitch` bytes.
    pub(crate) cov: Box<[u8]>,
    pub(crate) pitch: usize,
    // Keeps the address in the key its own.
    _outline: Arc<Path>,
}

/// The masks of a document's glyphs, shared by the threads.
#[derive(Debug, Default)]
pub(crate) struct Book {
    shards: [Mutex<QuickMap<Key, Arc<Mask>>>; SHARDS],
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
        let g = Arc::new(pen.draw(&key, outline, m));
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
    acc: Vec<f32>,
    // Outlines turned into edges, placed at the origin: a glyph comes back at
    // other places within a pixel. For each, the edges and the box.
    edges: Vec<Edge>,
    traced: QuickMap<(usize, [u32; 4]), Traced>,
}

struct Traced {
    edges: [u32; 2],
    bounds: [f64; 4],
    // Keeps the address in the key its own.
    _outline: Arc<Path>,
}

impl Pen {
    fn forget(&mut self) {
        self.traced.clear();
        self.edges.clear();
    }

    // The outline's edges, without the place within a pixel, and their box.
    fn trace(
        &mut self,
        key: (usize, [u32; 4]),
        outline: &Arc<Path>,
        m: &Matrix,
    ) -> ([u32; 2], [f64; 4]) {
        if let Some(t) = self.traced.get(&key) {
            return (t.edges, t.bounds);
        }
        if self.edges.len() > KEPT_EDGES_MAX {
            self.forget();
        }
        let m = Matrix([m.0[0], m.0[1], m.0[2], m.0[3], 0.0, 0.0]);
        let bounds = m.bounds(outline.bounds());
        let far = f64::from(SIDE_MAX);
        let mut s = Sink::new([-far, -far, far, far]);
        s.edges = std::mem::take(&mut self.edges);
        let from = s.edges.len() as u32;
        s.fill(&outline.verbs, &outline.pts, &m, false);
        self.edges = s.edges;
        let edges = [from, self.edges.len() as u32];
        self.traced.insert(
            key,
            Traced {
                edges,
                bounds,
                _outline: outline.clone(),
            },
        );
        (edges, bounds)
    }

    // The exact area under every edge, summed with its direction: overlapping
    // parts of a glyph run the same way round and add up to more than one.
    fn draw(&mut self, key: &Key, outline: &Arc<Path>, m: &Matrix) -> Mask {
        let (edges, bounds) = self.trace((key.0, key.1), outline, m);
        let (dx, dy) = (m.0[4], m.0[5]);
        let b = outward(
            [
                bounds[0] + dx,
                bounds[1] + dy,
                bounds[2] + dx,
                bounds[3] + dy,
            ],
            [-SIDE_MAX, -SIDE_MAX, SIDE_MAX, SIDE_MAX],
        );
        if hollow(b) {
            return Mask {
                x0: 0,
                y0: 0,
                w: 0,
                h: 0,
                cov: Box::default(),
                pitch: 0,
                _outline: outline.clone(),
            };
        }
        let (w, h) = ((b[2] - b[0]) as usize, (b[3] - b[1]) as usize);
        let wide = w + 2;
        self.acc.clear();
        self.acc.resize(wide * h, 0.0);
        let (ox, oy) = ((dx - f64::from(b[0])) as f32, (dy - f64::from(b[1])) as f32);
        for e in &self.edges[edges[0] as usize..edges[1] as usize] {
            let down = e.y0 < e.y1;
            let (xa, ya, xb, yb) = if down {
                (e.x0 + ox, e.y0 + oy, e.x1 + ox, e.y1 + oy)
            } else {
                (e.x1 + ox, e.y1 + oy, e.x0 + ox, e.y0 + oy)
            };
            let first = ya.max(0.0) as usize;
            let last = (yb.max(0.0).ceil() as usize).min(h);
            if first + 1 == last {
                // Within one row, as most are.
                let t = yb - ya;
                border(
                    &mut self.acc[first * wide..][..wide],
                    xa,
                    xb,
                    if down { t } else { -t },
                );
                continue;
            }
            let slope = (xb - xa) / (yb - ya);
            for (y, row) in (first..last).zip(self.acc.chunks_exact_mut(wide).skip(first)) {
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
        let pitch = w.next_multiple_of(STEP) * 3;
        let mut cov = vec![0; pitch * h];
        for (row, to) in self.acc.chunks_exact(wide).zip(cov.chunks_exact_mut(pitch)) {
            let mut sum = 0.0f32;
            for (a, to) in row[..w].iter().zip(to.chunks_exact_mut(3)) {
                sum += a;
                to.fill((sum.abs().min(1.0) * 255.0 + 0.5) as u8);
            }
        }
        Mask {
            x0: b[0],
            y0: b[1],
            w,
            h,
            cov: cov.into_boxed_slice(),
            pitch,
            _outline: outline.clone(),
        }
    }
}
