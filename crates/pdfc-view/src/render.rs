//! From a page to pixels.
use crate::doc::{Document, Error, Page};
use crate::glyphs::Book;
use crate::interp::{Interp, Output, Shared};
use crate::layers::Layers;
use crate::list::{Batch, Blend, Box4, Shape};
use crate::obj::Obj;
use crate::paint::{Layer, Painter, finish};
use crate::path::Matrix;
use crate::sync::lock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Pixels along a side of the result.
const SIDE_MAX: u32 = 1 << 15;
/// Threads that paint.
const THREADS_MAX: usize = 64;
/// Rows of pixels painted together.
const BAND_ROWS: i32 = 32;
/// Stack of the threads: contents nest inside one another.
const STACK_BYTES: usize = 256 << 20;

/// How to draw a page.
#[derive(Clone, Copy, Debug, Default)]
pub struct RenderOptions {
    /// Threads to use; 0 for one per processor.
    pub threads: usize,
    /// Stop reading the page after this time and show what is there.
    pub time_limit: Option<Duration>,
    /// Leave out annotations.
    pub without_annotations: bool,
}

/// A drawn page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bitmap {
    /// Columns.
    pub width: u32,
    /// Rows.
    pub height: u32,
    /// Red, green and blue bytes of every pixel, top row first.
    pub rgb: Vec<u8>,
}

struct Band<'b> {
    layers: Vec<Layer<'b>>,
    // The bytes of the result, unless the first layer holds them.
    out: Option<&'b mut [u8]>,
}

/// The page being painted, cut into bands.
pub(crate) struct Stage<'b> {
    view: Box4,
    bands: Vec<Mutex<Band<'b>>>,
    painters: Vec<Mutex<Painter>>,
    // The bands of the groups that are open.
    open: Vec<[usize; 2]>,
}

impl<'b> Stage<'b> {
    fn new(width: u32, height: u32, out: &'b mut [u8], threads: usize, book: &Arc<Book>) -> Self {
        let row = width as usize * 3;
        Self {
            view: [0, 0, width as i32, height as i32],
            bands: out
                .chunks_mut(row * BAND_ROWS as usize)
                .map(|out| {
                    Mutex::new(Band {
                        layers: Vec::new(),
                        out: Some(out),
                    })
                })
                .collect(),
            painters: (0..threads)
                .map(|_| Mutex::new(Painter::with(book.clone())))
                .collect(),
            open: Vec::new(),
        }
    }

    fn box_of(&self, band: usize) -> Box4 {
        let y0 = band as i32 * BAND_ROWS;
        [0, y0, self.view[2], (y0 + BAND_ROWS).min(self.view[3])]
    }

    // Which items each band has to paint, and whether any of them needs to
    // know what of the page is painted already.
    fn sort(&mut self, batch: &Batch) -> Vec<(Vec<u32>, bool)> {
        let n = self.bands.len();
        let mut bins: Vec<(Vec<u32>, bool)> = vec![(Vec::new(), false); n];
        for (i, item) in batch.items.iter().enumerate() {
            let b = item.bounds;
            let mut r = if b[1] >= b[3] || b[0] >= b[2] {
                [0, 0]
            } else {
                [
                    (b[1].max(0) / BAND_ROWS) as usize,
                    (((b[3] - 1).max(0) / BAND_ROWS) as usize + 1).min(n),
                ]
            };
            let mut alpha = self.open.is_empty()
                && !matches!(item.shape, Shape::Pop)
                && batch.looks[item.look as usize].blend != Blend::Normal;
            match &item.shape {
                Shape::Push(g) => {
                    alpha |= self.open.is_empty() && !g.isolated && g.sees_backdrop;
                    self.open.push(r);
                }
                Shape::Pop => r = self.open.pop().unwrap_or([0, 0]),
                _ => {}
            }
            for bin in bins.iter_mut().take(r[1]).skip(r[0]) {
                bin.0.push(i as u32);
                bin.1 |= alpha;
            }
        }
        bins
    }

    /// Paints a batch over what is there. After the last one the pixels are
    /// written out.
    pub(crate) fn paint(&mut self, batch: Batch, last: bool) {
        let bins = self.sort(&batch);
        let this = &*self;
        let next_shader = AtomicUsize::new(0);
        let next_band = AtomicUsize::new(0);
        let work = |painter: &Mutex<Painter>| {
            let mut painter = lock(painter);
            while let Some(s) = batch.shaders.get(next_shader.fetch_add(1, Ordering::Relaxed)) {
                s.prepare();
            }
            loop {
                let k = next_band.fetch_add(1, Ordering::Relaxed);
                let Some(band) = this.bands.get(k) else {
                    break;
                };
                let (items, alpha) = &bins[k];
                if items.is_empty() && !last {
                    continue;
                }
                let mut band = lock(band);
                let Band { layers, out } = &mut *band;
                let b = this.box_of(k);
                painter.enter(b);
                if layers.is_empty() {
                    if *alpha {
                        layers.push(painter.layer(b));
                    } else if let Some(out) = out.take() {
                        layers.push(Layer::paper(b, out));
                    }
                } else if *alpha && layers[0].is_paper() {
                    *out = layers[0].lift();
                }
                painter.batch(&batch, items, layers);
                if last {
                    while layers.len() > 1 {
                        painter.pop(layers);
                    }
                    if let (Some(l), Some(out)) = (layers.pop(), out) {
                        finish(&l, out);
                        painter.recycle(l);
                    }
                }
            }
        };
        std::thread::scope(|s| {
            for p in &this.painters[1..] {
                let _ = std::thread::Builder::new()
                    .stack_size(STACK_BYTES)
                    .spawn_scoped(s, || work(p));
            }
            work(&this.painters[0]);
        });
    }
}

impl Document {
    /// Draws a page stretched over `width` by `height` pixels.
    ///
    /// Damage never makes this fail: what cannot be read is left out.
    ///
    /// # Errors
    /// [`Error::PageSize`] when a side is zero or too large.
    pub fn render(
        self: &Arc<Self>,
        page: &Page,
        width: u32,
        height: u32,
        options: &RenderOptions,
    ) -> Result<Bitmap, Error> {
        if width == 0 || height == 0 || width > SIDE_MAX || height > SIDE_MAX {
            return Err(Error::PageSize);
        }
        let threads = match options.threads {
            0 => std::thread::available_parallelism().map_or(1, std::num::NonZero::get),
            n => n,
        }
        .min(THREADS_MAX);
        // White comes later, from the threads that touch the memory first.
        let mut rgb = vec![0; width as usize * height as usize * 3];
        let mut stage = Stage::new(width, height, &mut rgb, threads, &self.glyphs);
        std::thread::scope(|s| {
            let _ = std::thread::Builder::new()
                .stack_size(STACK_BYTES)
                .spawn_scoped(s, || self.draw(page, width, height, options, &mut stage));
        });
        drop(stage);
        Ok(Bitmap { width, height, rgb })
    }

    fn draw(
        self: &Arc<Self>,
        page: &Page,
        width: u32,
        height: u32,
        options: &RenderOptions,
        stage: &mut Stage<'_>,
    ) {
        let mut shared = Shared::default();
        shared.deadline = options.time_limit.map(|t| Instant::now() + t);
        let b = page.bounds;
        let (w, h) = (b[2] - b[0], b[3] - b[1]);
        let (fw, fh) = (f64::from(width), f64::from(height));
        // User space has y up, pixels have it down.
        let base = Matrix::translate(-b[0], -b[1]);
        let turn = match page.rotate {
            90 => Matrix([0.0, 1.0 / w, 1.0 / h, 0.0, 0.0, 0.0]),
            180 => Matrix([-1.0 / w, 0.0, 0.0, 1.0 / h, 1.0, 0.0]),
            270 => Matrix([0.0, -1.0 / w, -1.0 / h, 0.0, 1.0, 1.0]),
            _ => Matrix([1.0 / w, 0.0, 0.0, -1.0 / h, 0.0, 1.0]),
        };
        let ctm = base.then(&turn).then(&Matrix::scale(fw, fh));
        let view = [0, 0, width as i32, height as i32];
        let mut run = Interp::new(
            self.clone(),
            &mut shared,
            Arc::new(Layers::read(self)),
            Output::Stage(stage),
            ctm,
            view,
            view.map(f64::from),
            0,
        );
        let res = page.resources.dict().cloned();
        let contents = page.dict.raw(b"Contents").cloned().unwrap_or(Obj::Null);
        run.page(&contents, &res);
        if !options.without_annotations
            && let Obj::Arr(list) = self.get(&page.dict, b"Annots")
        {
            for a in list.iter() {
                if let Some(a) = self.resolve(a).dict() {
                    run.annotation(a);
                }
            }
        }
        let _ = run.finish();
    }
}
