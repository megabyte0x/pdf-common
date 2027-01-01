//! From a page to pixels.
use crate::doc::{Document, Error, Page};
use crate::edges::SHARED_VERBS_MIN;
use crate::interp::{Interp, Output, Shared};
use crate::layers::Layers;
use crate::list::{BAND_ROWS, Batch, Box4, Shape};
use crate::obj::Obj;
use crate::paint::{Layer, Painter, SMALL_ITEMS, Small};
use crate::path::{Back, Matrix, Path};
use crate::stamp;
use crate::sync::{HAS_THREADS, Instant, lock};
use crate::tile::LOOKED_UP_MAX;
use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

/// Pixels along a side of the result.
const SIDE_MAX: u32 = 1 << 15;
/// Pages with more meetings of shapes per pixel than this are refined.
const MEETINGS_MIN: f64 = 0.3;
/// With this many, drawing the page once is given up.
const MEETINGS_ENOUGH: u64 = 2;
/// Pages that took longer than this are refined less.
const FINE_AFTER: Duration = Duration::from_secs(4);
/// A drawing with twice the samples on each side takes up to this many times
/// as long.
const FINER_TIMES: f64 = 5.0;
/// The same where chance decided about samples.
const CHANCE_TIMES: f64 = 6.5;
/// Pairs of drawings that are averaged when there is no time for a finer one,
/// and how far each pair is moved more than the one before, in samples.
const SHIFT_PAIRS_MAX: u32 = 8;
const SHIFT: [f64; 2] = [0.754_877_666, 0.569_840_291];
/// Where chance told less than once for this many samples whether they have a
/// shape, it made no difference.
const CHANCES_FEW: u64 = 64;
/// More time than the last drawing took that another one may need.
const SPARE: f64 = 1.1;
/// Pages that were drawn sooner are not worth a second look at places where
/// shapes meet.
const MEND_AFTER: Duration = Duration::from_secs(1);
/// That may take up to this many times as long as the page took.
const MEND_TIMES: u32 = 2;
/// Threads that paint.
const THREADS_MAX: usize = 64;
/// Batches read before the first of them is painted.
const BATCHES_AHEAD: usize = 2;
/// Painted batches whose memory is kept.
const BATCHES_SPARE_MAX: usize = BATCHES_AHEAD + 2;
/// Of batches with room for fewer points, more are kept.
const BATCH_SMALL_POINTS: usize = 1 << 17;
const SMALL_SPARE_MAX: usize = 64;
/// How much more work each batch holds than the one before, and how much is
/// always enough (counted as in `BATCH_WORK_MIN`).
const BATCH_WORK_STEP: usize = 1000;
const BATCH_WORK_ENOUGH: usize = 200_000;
/// With fewer runs of items than this, small shapes are worked out one by one.
const SMALL_RUNS_MIN: usize = 2;
/// Stack of the threads.
const STACK_BYTES: usize = 8 << 20;
/// Stack of a thread that reads pages. `interp` stops at contents 1,000 deep,
/// which takes up to 12 MiB, and up to 24 MiB in a debug build.
const READ_STACK_BYTES: usize = 32 << 20;

/// How to draw a page.
#[derive(Clone, Copy, Debug, Default)]
pub struct RenderOptions {
    /// Threads to use; 0 for one per processor.
    pub threads: usize,
    /// Stop reading the page after this time and show what is there. Without
    /// a clock, as in a WebAssembly module, this does nothing.
    pub time_limit: Option<Duration>,
    /// Where a page is mostly edges of shapes that meet inside of pixels,
    /// look at every pixel in many places instead of taking what covers it
    /// as unrelated, and in more of them as long as the page takes no longer
    /// than this in all.
    pub refine: Option<Duration>,
    /// Leave out annotations.
    pub without_annotations: bool,
    /// Pixels per point. The page then lies in the upper left corner of the
    /// image at exactly this scale, and what it does not reach stays white.
    /// Without it, the page is stretched over the image.
    pub scale: Option<f64>,
}

/// A drawn page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bitmap {
    /// Columns.
    pub width: u32,
    /// Rows.
    pub height: u32,
    /// Red, green and blue bytes of every pixel, top row first.
    pub rgb: Vec<u8>,
}

/// The size of the page in an image of this many pixels. When the image has
/// the shape of the page but for the rounding of its sides, the page keeps
/// its own shape: its longer side fills the image, and the other one ends
/// within half a pixel of it. `fine` is how many samples make a pixel.
fn scaled(page: &Page, size: [u32; 2], fine: f64) -> [f64; 2] {
    let [fw, fh] = size.map(f64::from);
    let (w, h) = page.size();
    let k = if w > h { fw / w } else { fh / h };
    let near = |a: f64, b: f64| (a - b).abs() <= 0.5 * fine + 1e-6;
    if near(w * k, fw) && near(h * k, fh) {
        [w * k, h * k]
    } else {
        [fw, fh]
    }
}

/// What a drawing takes over from the ones before.
#[derive(Default)]
struct Kept {
    // Memory for its pixels.
    rgb: Vec<u8>,
    stamps: stamp::Book,
}

impl From<Vec<u8>> for Kept {
    fn from(rgb: Vec<u8>) -> Self {
        Self {
            rgb,
            ..Self::default()
        }
    }
}

/// A page drawn once.
struct Pass {
    rgb: Vec<u8>,
    stamps: stamp::Book,
    // For each band, which pixels several shapes cover in part.
    marks: Vec<Vec<u8>>,
    // Pixels in which shapes may meet, counted as often as they do.
    meetings: u64,
    // How often chance told whether a sample has a shape.
    chances: u64,
    // There are patterns inside of patterns smaller than pixels.
    patterns: bool,
    // It was not given up on the way.
    useful: bool,
    complete: bool,
}

/// How a page is drawn once.
#[derive(Clone, Copy)]
struct Size<'a> {
    pixels: [u32; 2],
    // Samples along each side of a pixel.
    fine: u32,
    // How far the page is moved, in samples.
    shift: [f64; 2],
    // With one thread, it is the one that asks.
    here: bool,
    // The part of it to draw, as rectangles in samples.
    only: Option<&'a Path>,
}

/// Adds to each pixel's `sums` the `fine` by `fine` samples made for it.
fn gather(from: &[u8], fine: usize, width: usize, sums: &mut [u32], threads: usize) {
    let row = width * 3;
    let part = (sums.len() / row).div_ceil(threads.max(1)).max(1);
    std::thread::scope(|s| {
        let work = |from: &[u8], sums: &mut [u32]| {
            for (from, sums) in from
                .chunks_exact(row * fine * fine)
                .zip(sums.chunks_exact_mut(row))
            {
                for line in from.chunks_exact(row * fine) {
                    for (sum, px) in sums.chunks_exact_mut(3).zip(line.chunks_exact(3 * fine)) {
                        for p in px.chunks_exact(3) {
                            for k in 0..3 {
                                sum[k] += u32::from(p[k]);
                            }
                        }
                    }
                }
            }
        };
        for (from, sums) in from
            .chunks(part * row * fine * fine)
            .zip(sums.chunks_mut(part * row))
        {
            if HAS_THREADS {
                s.spawn(move || work(from, sums));
            } else {
                work(from, sums);
            }
        }
    });
}

struct Band<'b> {
    layers: Vec<Layer<'b>>,
    // The bytes of the result, until there is a layer.
    out: Option<&'b mut [u8]>,
    // Batches painted here so far.
    batches: usize,
    // Threads that wait for that.
    waiting: u32,
    // Which pixels several shapes cover in part: see `Painter::marks`.
    marks: Vec<u8>,
}

/// A batch on its way to the page.
struct Job {
    batch: Batch,
    // For each band, its items.
    bins: Vec<Vec<u32>>,
    // Items whose edges several bands need.
    wide: Vec<u32>,
    next_wide: AtomicUsize,
    // What small items cover, for every `SMALL_ITEMS` of them; none when
    // there are few.
    small: Vec<OnceLock<Small>>,
    next_small: AtomicUsize,
    number: usize,
    last: bool,
    next_shader: AtomicUsize,
    next_band: AtomicUsize,
    done_bands: AtomicUsize,
}

#[derive(Default)]
struct Queue {
    jobs: VecDeque<Arc<Job>>,
    // Jobs that are painted, all of them before the ones in `jobs`.
    done: usize,
    closed: bool,
}

/// The page being painted, cut into bands. While the page is read, other
/// threads paint what has been read so far.
struct Stage<'b> {
    view: Box4,
    bands: Vec<(Mutex<Band<'b>>, Condvar)>,
    // Pixels at the edges of shapes, over and over.
    partly: AtomicU64,
    // The time was up before everything was painted.
    late: AtomicBool,
    // Painters that have nothing to do.
    idle: AtomicUsize,
    // With more of them than this, what is painted is of no use.
    enough: u64,
    queue: Mutex<Queue>,
    // There is a batch to paint, or there will be none.
    changed: Condvar,
    // A batch is painted. Only the reader waits for that.
    painted: Condvar,
    // Painted batches, emptied. Growing new ones means copying them over and
    // over, and each time into memory nobody has touched yet.
    spare: Mutex<Vec<Batch>>,
}

/// Lets the painters go home, also when reading the page fails.
struct Closer<'a, 'b>(&'a Stage<'b>);

impl Drop for Closer<'_, '_> {
    fn drop(&mut self) {
        lock(&self.0.queue).closed = true;
        self.0.changed.notify_all();
    }
}

fn wait<'a, T>(c: &Condvar, g: MutexGuard<'a, T>) -> MutexGuard<'a, T> {
    c.wait(g).unwrap_or_else(PoisonError::into_inner)
}

impl<'b> Stage<'b> {
    fn new(width: u32, height: u32, out: &'b mut [u8], enough: u64) -> Self {
        let row = width as usize * 3;
        Self {
            view: [0, 0, width as i32, height as i32],
            bands: out
                .chunks_mut(row * BAND_ROWS as usize)
                .map(|out| {
                    let band = Band {
                        layers: Vec::new(),
                        out: Some(out),
                        batches: 0,
                        waiting: 0,
                        marks: Vec::new(),
                    };
                    (Mutex::new(band), Condvar::new())
                })
                .collect(),
            partly: AtomicU64::new(0),
            late: AtomicBool::new(false),
            idle: AtomicUsize::new(0),
            enough,
            queue: Mutex::default(),
            changed: Condvar::new(),
            painted: Condvar::new(),
            spare: Mutex::default(),
        }
    }

    /// Lets go of a job. The last to do so keeps the memory of its batch.
    fn release(&self, job: Arc<Job>) {
        if let Some(Job { mut batch, .. }) = Arc::into_inner(job) {
            batch.clear();
            let mut spare = lock(&self.spare);
            let small = batch.pts.capacity() < BATCH_SMALL_POINTS && spare.len() < SMALL_SPARE_MAX;
            if small || spare.len() < BATCHES_SPARE_MAX {
                spare.push(batch);
            }
        }
    }

    fn box_of(&self, band: usize) -> Box4 {
        let y0 = band as i32 * BAND_ROWS;
        [0, y0, self.view[2], (y0 + BAND_ROWS).min(self.view[3])]
    }

    /// Paints until there is nothing more to come.
    fn serve(&self, painter: &mut Painter) {
        let mut number = 0;
        let mut queue = lock(&self.queue);
        loop {
            number = number.max(queue.done);
            if let Some(job) = queue.jobs.get(number - queue.done).cloned() {
                drop(queue);
                self.work(&job, painter);
                if job.last {
                    return;
                }
                self.release(job);
                number += 1;
                queue = lock(&self.queue);
            } else if queue.closed {
                return;
            } else {
                self.idle.fetch_add(1, Ordering::Relaxed);
                queue = wait(&self.changed, queue);
                self.idle.fetch_sub(1, Ordering::Relaxed);
            }
        }
    }

    // Takes part in painting a batch, as long as it has bands nobody has
    // taken.
    fn work(&self, job: &Job, painter: &mut Painter) {
        let batch = &job.batch;
        while let Some(s) = batch
            .shaders
            .get(job.next_shader.fetch_add(1, Ordering::Relaxed))
        {
            s.prepare();
        }
        while let Some(i) = job.wide.get(job.next_wide.fetch_add(1, Ordering::Relaxed)) {
            painter.outline_whole(batch, *i);
        }
        loop {
            let run = job.next_small.fetch_add(1, Ordering::Relaxed);
            let Some(small) = job.small.get(run) else {
                break;
            };
            small.get_or_init(|| painter.small(batch, run));
        }
        loop {
            let k = job.next_band.fetch_add(1, Ordering::Relaxed);
            let Some((band, painted)) = self.bands.get(k) else {
                return;
            };
            let mut band = lock(band);
            // Another thread may still be painting an earlier batch here.
            while band.batches < job.number {
                band.waiting += 1;
                band = wait(painted, band);
                band.waiting -= 1;
            }
            self.band(k, job, &mut band, painter);
            band.batches += 1;
            if painter.is_late() {
                self.late.store(true, Ordering::Relaxed);
            }
            self.partly.fetch_add(painter.partly(), Ordering::Relaxed);
            // Most batches leave most bands alone, and nobody waits there.
            let waiting = band.waiting > 0;
            drop(band);
            if waiting {
                painted.notify_all();
            }
            if job.done_bands.fetch_add(1, Ordering::AcqRel) + 1 == self.bands.len() {
                let mut queue = lock(&self.queue);
                queue.done += 1;
                let done = queue.jobs.pop_front();
                drop(queue);
                self.painted.notify_one();
                if let Some(done) = done {
                    self.release(done);
                }
            }
        }
    }

    fn band(&self, k: usize, job: &Job, band: &mut Band<'b>, painter: &mut Painter) {
        let items = &job.bins[k];
        if items.is_empty() && !job.last
            || self.partly.load(Ordering::Relaxed) > self.enough
            || self.late.load(Ordering::Relaxed) && !job.last
        {
            return;
        }
        let Band {
            layers, out, marks, ..
        } = band;
        let b = self.box_of(k);
        painter.enter(b);
        std::mem::swap(painter.marks(), marks);
        if layers.is_empty()
            && let Some(out) = out.take()
        {
            layers.push(Layer::paper(b, out, painter.is_sampling()));
        }
        if !self.late.load(Ordering::Relaxed) {
            painter.batch(&job.batch, items, &job.small, layers);
        }
        std::mem::swap(painter.marks(), marks);
        if job.last {
            while layers.len() > 1 {
                painter.pop(layers);
            }
            if let Some(mut l) = layers.pop() {
                l.finish();
                painter.recycle(l);
            }
        }
    }
}

/// A painter that goes back to the document after the page.
struct Hired<'a> {
    painter: Box<Painter>,
    home: &'a Mutex<Vec<Box<Painter>>>,
}

impl Drop for Hired<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            // Its buffers may be half done.
            return;
        }
        let mut painter = std::mem::take(&mut self.painter);
        painter.rest();
        let mut home = lock(self.home);
        if home.len() < THREADS_MAX {
            home.push(painter);
        }
    }
}

/// Hands the batches of a page to the stage, in order.
pub(crate) struct Press<'a, 'b> {
    stage: &'a Stage<'b>,
    hired: Hired<'a>,
    // The bands of the groups that are open.
    open: Vec<[usize; 2]>,
    sent: usize,
    // How many batches may wait to be painted.
    ahead: usize,
}

impl Press<'_, '_> {
    /// Whether painters wait for this much work.
    pub(crate) fn hungry(&self, work: usize) -> bool {
        // Each batch wakes them all. On many cores some always wait, and on a
        // page of millions of shapes small batches would keep them busy with
        // waking up. So the first ones are small, and later ones larger.
        self.ahead > 0
            && work > (self.sent * BATCH_WORK_STEP).min(BATCH_WORK_ENOUGH)
            && self.stage.idle.load(Ordering::Relaxed) >= self.ahead
    }

    /// An empty batch.
    pub(crate) fn empty(&self) -> Batch {
        lock(&self.stage.spare).pop().unwrap_or_default()
    }

    // Which items each band has to paint.
    fn sort(&mut self, batch: &Batch) -> (Vec<Vec<u32>>, Vec<u32>) {
        let n = self.stage.bands.len();
        let mut bins: Vec<Vec<u32>> = vec![Vec::new(); n];
        let mut wide = Vec::new();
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
            match &item.shape {
                Shape::Push(_) => self.open.push(r),
                Shape::Pop => r = self.open.pop().unwrap_or([0, 0]),
                _ => {}
            }
            if r[1] > r[0] + 1
                && let Shape::Fill { geom, .. } | Shape::Stroke { geom, .. } = &item.shape
                && batch.verbs_of(geom).len() > SHARED_VERBS_MIN
            {
                wide.push(i as u32);
            }
            for bin in bins.iter_mut().take(r[1]).skip(r[0]) {
                bin.push(i as u32);
            }
        }
        (bins, wide)
    }

    /// Has a batch painted over what is there. After the last one the pixels
    /// are written out.
    pub(crate) fn paint(&mut self, batch: Batch, last: bool) {
        let (bins, wide) = self.sort(&batch);
        let runs = if batch.items.len() < SMALL_RUNS_MIN * SMALL_ITEMS {
            0
        } else {
            batch.items.len().div_ceil(SMALL_ITEMS)
        };
        let job = Job {
            batch,
            bins,
            wide,
            next_wide: AtomicUsize::new(0),
            small: std::iter::repeat_with(OnceLock::new).take(runs).collect(),
            next_small: AtomicUsize::new(0),
            number: self.sent,
            last,
            next_shader: AtomicUsize::new(0),
            next_band: AtomicUsize::new(0),
            done_bands: AtomicUsize::new(0),
        };
        self.sent += 1;
        let stage = self.stage;
        let ahead = if last { 0 } else { self.ahead };
        let mut queue = lock(&stage.queue);
        queue.jobs.push_back(Arc::new(job));
        stage.changed.notify_all();
        // Rather than wait for the painters, help them.
        while self.sent - queue.done > ahead {
            let n = stage.bands.len();
            let open = |j: &&Arc<Job>| j.next_band.load(Ordering::Relaxed) < n;
            if let Some(job) = queue.jobs.iter().find(open).cloned() {
                drop(queue);
                stage.work(&job, &mut self.hired.painter);
                stage.release(job);
                queue = lock(&stage.queue);
            } else {
                queue = wait(&stage.painted, queue);
            }
        }
    }
}

fn threads_of(options: &RenderOptions) -> usize {
    match options.threads {
        _ if !HAS_THREADS => 1,
        0 => std::thread::available_parallelism().map_or(1, std::num::NonZero::get),
        n => n,
    }
    .min(THREADS_MAX)
}

fn start(name: &str) -> std::thread::Builder {
    std::thread::Builder::new()
        .name(name.into())
        .stack_size(STACK_BYTES)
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
        let mut image = Bitmap {
            width,
            height,
            rgb: Vec::new(),
        };
        self.render_into(page, &mut image, options)?;
        Ok(image)
    }

    /// Draws a page over an image, which keeps its size and its memory: this
    /// is quicker than a new image for every page.
    ///
    /// # Errors
    /// [`Error::PageSize`] when a side is zero or too large.
    pub fn render_into(
        self: &Arc<Self>,
        page: &Page,
        image: &mut Bitmap,
        options: &RenderOptions,
    ) -> Result<(), Error> {
        self.render_on(page, image, options, false).map(|_| ())
    }

    /// Like [`Document::render_into`], and tells whether all of the page is
    /// there: `false` when [`RenderOptions::time_limit`] came first.
    ///
    /// # Errors
    /// [`Error::PageSize`] when a side is zero or too large.
    pub fn render_in_time(
        self: &Arc<Self>,
        page: &Page,
        image: &mut Bitmap,
        options: &RenderOptions,
    ) -> Result<bool, Error> {
        self.render_on(page, image, options, false)
    }

    /// Draws many pages, numbered from 1, each at `scale` pixels per point,
    /// with a page on every thread for as long as there are enough of them.
    /// This is quicker than one page after another, whose threads often wait
    /// for the page to be read.
    ///
    /// `each` gets a page as soon as it is drawn, on the thread that drew it
    /// and so in any order. [`RenderOptions::scale`] is not looked at.
    pub fn render_pages(
        self: &Arc<Self>,
        pages: &[usize],
        scale: f64,
        options: &RenderOptions,
        each: impl Fn(usize, Result<&Bitmap, Error>) + Sync,
    ) {
        let threads = threads_of(options);
        let next = AtomicUsize::new(0);
        let work = || {
            let mut image = Bitmap::default();
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(&number) = pages.get(i) else {
                    return;
                };
                let options = RenderOptions {
                    // The last pages share the threads that have no other.
                    threads: (threads / (pages.len() - i)).max(1),
                    scale: Some(scale),
                    ..*options
                };
                let drawn = self.page(number).and_then(|page| {
                    let (w, h) = page.size();
                    [image.width, image.height] =
                        [w, h].map(|v| (v * scale).round().max(1.0) as u32);
                    self.render_on(&page, &mut image, &options, true)
                });
                each(number, drawn.map(|_| &image));
            }
        };
        if !HAS_THREADS {
            return work();
        }
        std::thread::scope(|s| {
            for _ in 0..threads.min(pages.len()) {
                let _ = start("page")
                    .stack_size(READ_STACK_BYTES)
                    .spawn_scoped(s, work);
            }
        });
    }

    // `here` when this thread has the stack to read a page. Tells whether all
    // of the page is there.
    fn render_on(
        self: &Arc<Self>,
        page: &Page,
        image: &mut Bitmap,
        options: &RenderOptions,
        here: bool,
    ) -> Result<bool, Error> {
        let (width, height) = (image.width, image.height);
        if width == 0 || height == 0 || width > SIDE_MAX || height > SIDE_MAX {
            return Err(Error::PageSize);
        }
        let to = std::mem::take(&mut image.rgb);
        let begun = Instant::now();
        let limit = options.time_limit.map(|t| begun + t);
        let whole = Size {
            pixels: [width, height],
            fine: 1,
            shift: [0.0; 2],
            here: here || !HAS_THREADS,
            only: None,
        };
        let mut first = {
            // A page that is mostly edges need not be finished before it is
            // drawn better.
            let enough = options.refine.map_or(u64::MAX, |_| {
                u64::from(width) * u64::from(height) * MEETINGS_ENOUGH
            });
            self.pass(page, whole, limit, enough, options, Kept::from(to))
        };
        let mut rgb = std::mem::take(&mut first.rgb);
        let (mut finer, mut complete) = (false, first.complete);
        let pixels = f64::from(width) * f64::from(height);
        if let Some(more) = options.refine
            && first.complete
            && (first.patterns || first.meetings as f64 > pixels * MEETINGS_MIN)
            && begun.elapsed() < more
        {
            finer = self.refine(page, &mut rgb, [width, height], begun, options);
        } else if options
            .refine
            .is_some_and(|more| begun.elapsed() < more / 2)
            && first.complete
            && begun.elapsed() > MEND_AFTER
        {
            let until = Instant::now() + begun.elapsed() * MEND_TIMES;
            let until = until.min(begun + options.refine.unwrap_or_default());
            self.mend(
                page,
                &mut rgb,
                &first.marks,
                [width, height],
                until,
                options,
            );
        }
        let late = !first.complete && options.time_limit.is_some_and(|t| begun.elapsed() > t);
        if !first.useful && !finer && !late {
            // Some of the time is kept for this.
            let limit = options
                .time_limit
                .map(|t| (begun + t).max(Instant::now() + t / 32));
            let last = self.pass(page, whole, limit, u64::MAX, options, rgb.into());
            (rgb, complete) = (last.rgb, last.complete);
        }
        image.rgb = rgb;
        Ok(complete)
    }

    // Draws the pixels again in which the edges of several shapes meet, with
    // many samples: the shares that the shapes cover do not tell how much of
    // one hides another, and where two only touch, what is below would show.
    fn mend(
        self: &Arc<Self>,
        page: &Page,
        rgb: &mut [u8],
        marks: &[Vec<u8>],
        pixels: [u32; 2],
        until: Instant,
        options: &RenderOptions,
    ) {
        // An odd number, so that one is in the middle.
        let fine = 9;
        if pixels[0].max(pixels[1]) > SIDE_MAX / fine {
            return;
        }
        let w = pixels[0] as usize;
        let mut runs = Vec::new();
        for (band, marks) in marks.iter().enumerate() {
            for (row, marks) in marks.chunks_exact(w).enumerate() {
                let y = band * BAND_ROWS as usize + row;
                let mut x = 0;
                for run in marks.chunk_by(|a, b| *a & 2 == *b & 2) {
                    if run[0] & 2 != 0 {
                        runs.push([y, x, x + run.len()]);
                    }
                    x += run.len();
                }
            }
        }
        if runs.is_empty() {
            return;
        }
        let mut only = Path::default();
        let k = f64::from(fine);
        for [y, a, b] in &runs {
            only.rect(*a as f64 * k, *y as f64 * k, (b - a) as f64 * k, k);
        }
        let size = Size {
            pixels,
            fine,
            shift: [0.0; 2],
            here: !HAS_THREADS,
            only: Some(&only),
        };
        let samples = self.pass(page, size, Some(until), u64::MAX, options, Kept::default());
        if !samples.complete {
            return;
        }
        let fine = fine as usize;
        let count = (fine * fine) as u32;
        for [y, a, b] in runs {
            for x in a..b {
                let mut sum = [0u32; 3];
                for row in samples
                    .rgb
                    .chunks_exact(w * fine * 3)
                    .skip(y * fine)
                    .take(fine)
                {
                    for p in row[x * fine * 3..][..fine * 3].chunks_exact(3) {
                        for (s, v) in sum.iter_mut().zip(p) {
                            *s += u32::from(*v);
                        }
                    }
                }
                for (o, s) in rgb[(y * w + x) * 3..][..3].iter_mut().zip(sum) {
                    *o = ((s + count / 2) / count) as u8;
                }
            }
        }
    }

    // Draws the page again with many samples in each pixel, as many as there
    // is time for. `false` leaves `rgb` as it is.
    fn refine(
        self: &Arc<Self>,
        page: &Page,
        rgb: &mut [u8],
        pixels: [u32; 2],
        begun: Instant,
        options: &RenderOptions,
    ) -> bool {
        let end = begun + options.refine.unwrap_or_default();
        let left = || end.saturating_duration_since(Instant::now()).as_secs_f64();
        let most = SIDE_MAX / pixels[0].max(pixels[1]);
        let mut fine = if begun.elapsed() < FINE_AFTER { 8 } else { 4 }.min(most);
        let row = pixels[0] as usize;
        let mut sums = Vec::new();
        // The pictures of the last drawing serve one with as many samples.
        let mut stamps = (0, stamp::Book::default());
        let chance = Cell::new(false);
        let mut add = |fine: u32, shift: [f64; 2], sums: &mut Vec<u32>, until: Instant| {
            let start = Instant::now();
            let size = Size {
                pixels,
                fine,
                shift,
                here: !HAS_THREADS,
                only: None,
            };
            let kept = if stamps.0 == fine {
                std::mem::take(&mut stamps.1)
            } else {
                stamp::Book::default()
            };
            let kept = Kept {
                rgb: Vec::new(),
                stamps: kept,
            };
            let samples = self.pass(page, size, Some(until), u64::MAX, options, kept);
            stamps = (fine, samples.stamps);
            let all = u64::from(pixels[0] * fine) * u64::from(pixels[1] * fine);
            chance.set(samples.chances * CHANCES_FEW > all);
            if !samples.complete {
                return None;
            }
            sums.resize(rgb.len(), 0);
            gather(&samples.rgb, fine as usize, row, sums, threads_of(options));
            Some(start.elapsed().as_secs_f64())
        };
        let took = loop {
            if fine < 2 {
                return false;
            }
            // What is left after this is for a cheaper try.
            let share = if fine > 4 { 2.0 / 3.0 } else { 1.0 };
            let until = Instant::now() + Duration::from_secs_f64(left() * share);
            if let Some(t) = add(fine, [0.0; 2], &mut sums, until) {
                break t;
            }
            if fine <= 4 {
                return false;
            }
            fine /= 2;
        };
        let mut last = took;
        let mut more = Vec::new();
        // Where chance had a part, drawings that are moved a little win more
        // than a finer one in the same time.
        let times = if chance.get() {
            CHANCE_TIMES
        } else {
            FINER_TIMES
        };
        let easy = took * times < left() && fine * 2 <= most;
        if easy {
            // As fine again.
            if let Some(t) = add(fine * 2, [0.0; 2], &mut more, end) {
                std::mem::swap(&mut sums, &mut more);
                (fine, last) = (fine * 2, t);
            }
        }
        // That is enough, unless chance had a part in it.
        let pairs = if easy && !chance.get() {
            0
        } else {
            SHIFT_PAIRS_MAX
        };
        let mut count = fine * fine;
        // More drawings, each moved a little, by twos in opposite ways.
        // However many there are, their samples are spread evenly.
        for k in 1..=pairs {
            if 2.0 * last * SPARE > left() {
                break;
            }
            more.clone_from(&sums);
            let by = SHIFT.map(|v| (f64::from(k) * v + 0.5).fract() - 0.5);
            let one = add(fine, by, &mut more, end);
            let two = one.and_then(|_| add(fine, by.map(|v| -v), &mut more, end));
            let Some(took) = two else {
                break;
            };
            last = took;
            std::mem::swap(&mut sums, &mut more);
            count += 2 * fine * fine;
        }
        for (v, sum) in rgb.iter_mut().zip(&sums) {
            *v = ((sum + count / 2) / count) as u8;
        }
        true
    }

    // Draws a page once. With `fine` above 1 it is that many times larger,
    // and every pixel is asked once whether it is in a shape.
    fn pass(
        self: &Arc<Self>,
        page: &Page,
        size: Size<'_>,
        limit: Option<Instant>,
        enough: u64,
        options: &RenderOptions,
        kept: Kept,
    ) -> Pass {
        let mut rgb = kept.rgb;
        let fine = size.fine;
        let [width, height] = size.pixels.map(|v| v * fine);
        let threads = threads_of(options);
        // White comes later, from the threads that touch the memory first.
        let bytes = width as usize * height as usize * 3;
        if rgb.capacity() < bytes {
            rgb = vec![0; bytes];
        } else {
            rgb.resize(bytes, 0);
        }
        let stage = Stage::new(width, height, &mut rgb, enough);
        let hire = || {
            let mut painter = lock(&self.painters)
                .pop()
                .unwrap_or_else(|| Box::new(Painter::with(self.glyphs.clone())));
            // What was read in time is painted, if that does not take long.
            let grace = options.time_limit.map_or(Duration::ZERO, |t| t / 16);
            let end = limit.map(|l| if fine > 1 { l } else { l + grace });
            painter.begin(enough / 4, end, fine > 1);
            if size.only.is_some() {
                painter.mend(fine);
            }
            Hired {
                painter,
                home: &self.painters,
            }
        };
        let mut shared = Shared::default();
        shared.deadline = limit;
        shared.threads = threads;
        shared.fine = if fine > 1 { fine } else { 0 };
        shared.texels_left = LOOKED_UP_MAX;
        shared.stamps = kept.stamps;
        let complete = std::thread::scope(|s| {
            let _closer = Closer(&stage);
            let press = Press {
                stage: &stage,
                hired: hire(),
                open: Vec::new(),
                sent: 0,
                ahead: if threads > 1 { BATCHES_AHEAD } else { 0 },
            };
            let shared = &mut shared;
            // The reader paints as well when nobody else does.
            let read = || self.draw(page, size, options, press, shared);
            if size.here && threads == 1 {
                let read = std::panic::AssertUnwindSafe(read);
                return std::panic::catch_unwind(read).unwrap_or(false);
            }
            let reader = start("read")
                .stack_size(READ_STACK_BYTES)
                .spawn_scoped(s, read);
            for _ in 1..threads {
                let _ = start("paint").spawn_scoped(s, || stage.serve(&mut hire().painter));
            }
            reader.is_ok_and(|reader| reader.join().unwrap_or(false))
        });
        let complete = complete && !stage.late.load(Ordering::Relaxed);
        let partly = stage.partly.load(Ordering::Relaxed);
        let meetings = shared.meetings + partly;
        let marks = stage
            .bands
            .iter()
            .map(|b| std::mem::take(&mut lock(&b.0).marks));
        // A mesh of colors would be painted again as a whole, for a few pixels.
        let marks = if enough < u64::MAX / 4 && !shared.meshes {
            marks.collect()
        } else {
            Vec::new()
        };
        drop(stage);
        Pass {
            rgb,
            stamps: shared.stamps,
            marks,
            meetings,
            chances: if fine > 1 { partly } else { 0 },
            patterns: shared.patterns,
            useful: meetings <= enough,
            complete,
        }
    }

    // Whether all of the page was read in time.
    fn draw(
        self: &Arc<Self>,
        page: &Page,
        size: Size<'_>,
        options: &RenderOptions,
        press: Press<'_, '_>,
        shared: &mut Shared,
    ) -> bool {
        let [width, height] = size.pixels.map(|v| v * size.fine);
        let b = page.bounds;
        let (w, h) = (b[2] - b[0], b[3] - b[1]);
        let [fw, fh] = match options.scale {
            Some(k) if k.is_finite() && k > 0.0 => {
                let (w, h) = page.size();
                let k = k * f64::from(size.fine);
                [w * k, h * k]
            }
            _ => scaled(page, [width, height], f64::from(size.fine)),
        };
        // User space has y up, pixels have it down.
        let base = Matrix::translate(-b[0], -b[1]);
        let turn = match page.rotate {
            90 => Matrix([0.0, 1.0 / w, 1.0 / h, 0.0, 0.0, 0.0]),
            180 => Matrix([-1.0 / w, 0.0, 0.0, 1.0 / h, 1.0, 0.0]),
            270 => Matrix([0.0, -1.0 / w, -1.0 / h, 0.0, 1.0, 1.0]),
            _ => Matrix([1.0 / w, 0.0, 0.0, -1.0 / h, 0.0, 1.0]),
        };
        let [dx, dy] = size.shift;
        let ctm = base
            .then(&turn)
            .then(&Matrix::scale(fw, fh))
            .then(&Matrix::translate(dx, dy));
        let view = [0, 0, width as i32, height as i32];
        let mut run = Interp::new(
            self.clone(),
            shared,
            Arc::new(Layers::read(self)),
            Output::Press(press),
            ctm,
            view,
            view.map(f64::from),
            0,
        );
        if let Some(only) = size.only {
            run.only(only.clone());
        }
        run.back = Some(Back {
            page: b,
            rotate: page.rotate,
            size: [fw, fh],
            shift: size.shift,
            then: Matrix::IDENTITY,
        });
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
        let complete = !run.stopped;
        let _ = run.finish();
        complete
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    // Two shapes share a slanted border that no pixel follows. Covered one
    // after the other they leave a light line, which mending takes away.
    #[test]
    fn mending_closes_a_seam() {
        let content = "0 g 10 10 m 90 10 l 90 90 l f 10 10 m 90 90 l 10 90 l f\n\
                       0 g 0 0 5.5 5.5 re f 20 0 m 30.3 0 l 30.3 5 l 20 5 l f";
        let content = content.replace("90 90 l", "90 83 l");
        let file = format!(
            "%PDF-1.7\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\
             2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n\
             3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R >>\nendobj\n\
             4 0 obj\n<< /Length {} >>\nstream\n{content}\nendstream\nendobj\n\
             trailer\n<< /Size 5 /Root 1 0 R >>\n%%EOF\n",
            content.len()
        );
        let doc = Arc::new(Document::open(file.into_bytes()).unwrap());
        let page = doc.page(1).unwrap();
        let options = RenderOptions {
            threads: 1,
            refine: Some(Duration::from_secs(60)),
            ..RenderOptions::default()
        };
        let pixels = [100, 100];
        let size = Size {
            pixels,
            fine: 1,
            shift: [0.0; 2],
            here: !HAS_THREADS,
            only: None,
        };
        // Marks are only made where meetings are counted.
        let enough = 1 << 30;
        let drawn = doc.pass(&page, size, None, enough, &options, Kept::default());
        let at = |rgb: &[u8], x: usize, y: usize| rgb[((99 - y) * 100 + x) * 3];
        // The border goes from (10, 10) to (90, 83).
        let border = |x: usize| 10 + (x - 10) * 73 / 80;
        let lightest = |rgb: &[u8]| (15..85).map(|x| at(rgb, x, border(x))).max();
        assert!(lightest(&drawn.rgb) > Some(40));
        let mut mended = drawn.rgb.clone();
        let until = Instant::now() + Duration::from_secs(60);
        doc.mend(&page, &mut mended, &drawn.marks, pixels, until, &options);
        // Where a shape covers next to nothing of a pixel, it is left alone.
        assert!(lightest(&mended) < Some(8));
        // A pixel that one shape covers in part stays as it was.
        for (x, y) in [(5, 5), (30, 2), (50, 95), (60, 2)] {
            assert_eq!(at(&mended, x, y), at(&drawn.rgb, x, y));
        }
        // Out of time, all of it does.
        let mut late = drawn.rgb.clone();
        doc.mend(
            &page,
            &mut late,
            &drawn.marks,
            pixels,
            Instant::now(),
            &options,
        );
        assert_eq!(late, drawn.rgb);
    }
}
