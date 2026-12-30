//! Rendering on several threads.
//!
//! The image is cut into bands of whole MCU rows. Each band has its own
//! [`Renderer`] writing a disjoint slice of the output, fed the band's MCU
//! rows plus, when fancy upsampling reads across MCU rows, one row of
//! context on each side. For a sequential image the calling thread decodes
//! the entropy-coded data and hands each finished MCU row to the band (or
//! two bands) that need it, while helper threads render bands as their
//! rows arrive; once decoding ends, the calling thread renders bands too.
//! With enough data to decode, all threads do that first (see [`split`]).
//! Stored coefficients (progressive images) are rendered the same way,
//! straight from the store.

use std::ops::Range;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};

use super::frame::{Frame, Scan};
use super::idct::Support;
use super::progressive::Coefficients;
use super::render::{Layout, Renderer};
use super::sequential::{BlockSink, clear};
use super::split::{Joined, Joiner, Run, Split};
use crate::DecodeError;

/// Images below this many output pixels are rendered on one thread: the
/// threads would cost more than they save.
pub(crate) const PARALLEL_PIXELS_MIN: usize = 1 << 19;
/// Bands per thread, so that the last band to finish is short.
const BANDS_PER_THREAD: usize = 4;
/// The smallest band, in MCU rows, so that context rows stay a small
/// fraction of the work.
const BAND_ROWS_MIN: usize = 4;

/// The blocks of one MCU row, in the order they were decoded.
pub(crate) struct RowBlocks {
    mcu_row: usize,
    blocks: Vec<[i16; 64]>,
    supports: Vec<Support>,
    /// Per block: component index (top 4 bits), block row within the MCU
    /// row (next 4 bits) and block column (low 24 bits).
    places: Vec<u32>,
    /// Instead of all that, the row as several threads decoded it.
    runs: Vec<Run>,
}

impl RowBlocks {
    fn with_capacity(mcu_row: usize, blocks: usize) -> Self {
        Self {
            mcu_row,
            blocks: Vec::with_capacity(blocks),
            supports: Vec::with_capacity(blocks),
            places: Vec::with_capacity(blocks),
            runs: Vec::new(),
        }
    }
}

/// Packs a block's place in its MCU row.
#[inline(always)]
fn place(index: usize, row: usize, bx: usize) -> u32 {
    debug_assert!(index < 4 && row < 16 && bx < 1 << 24);
    ((index as u32) << 28) | ((row as u32) << 24) | bx as u32
}

/// Blocks per MCU row, over the components the output needs.
fn row_capacity(frame: &Frame, layout: &Layout) -> usize {
    let blocks = frame
        .components
        .iter()
        .enumerate()
        .filter(|&(index, _)| layout.needed(index))
        .map(|(_, c)| c.blocks_w * c.v);
    blocks.sum()
}

/// How the MCU rows are cut into bands.
#[derive(Clone, Copy)]
pub(crate) struct Bands {
    rows_per_band: usize,
    mcus_y: usize,
}

impl Bands {
    pub(crate) fn new(mcus_y: usize, threads: usize) -> Self {
        assert!(mcus_y >= 1 && threads >= 1);
        let wanted = threads * BANDS_PER_THREAD;
        let rows_per_band = mcus_y.div_ceil(wanted).max(BAND_ROWS_MIN);
        Self {
            rows_per_band,
            mcus_y,
        }
    }

    pub(crate) fn count(self) -> usize {
        self.mcus_y.div_ceil(self.rows_per_band)
    }

    /// The MCU rows band `band` emits.
    pub(crate) fn rows(self, band: usize) -> Range<usize> {
        let first = band * self.rows_per_band;
        first..(first + self.rows_per_band).min(self.mcus_y)
    }
}

/// One band waiting for a thread.
struct BandJob<'o> {
    rows: Range<usize>,
    out: &'o mut [u8],
    /// The band's MCU rows, for a streaming decode.
    input: Option<Receiver<Arc<RowBlocks>>>,
}

/// A scan that several threads decode, and who gets the rows.
struct Decoding<'a> {
    split: &'a Split<'a>,
    /// The scan component of each block of a unit, and its place there.
    blocks: Vec<UnitBlock>,
    state: Mutex<(Joiner, Option<Collector<'a>>)>,
    /// Decodes the whole scan on one thread.
    alone: &'a (dyn Fn(&mut Collector<'_>) -> Result<u32, DecodeError> + Sync),
    /// How that ended.
    warnings: Mutex<Result<u32, DecodeError>>,
}

/// Where a block of a unit is.
struct UnitBlock {
    slot: usize,
    index: usize,
    /// Blocks of its component across a unit, and its place among them.
    across: usize,
    bx: usize,
    by: usize,
}

/// What the rendering threads share.
struct Shared<'a, 'o> {
    decoding: Option<Decoding<'a>>,
    layout: &'a Layout,
    frame: &'a Frame,
    /// Stored coefficients, when not streaming.
    store: Option<&'a Coefficients>,
    /// The last consumer can return a row without waiting for the decoder.
    recycle: Option<Sender<RowBlocks>>,
    /// Bands not yet taken, last band first.
    queue: Mutex<Vec<BandJob<'o>>>,
    /// The first failure of any band.
    error: Mutex<Option<DecodeError>>,
}

impl Shared<'_, '_> {
    fn fail(&self, error: DecodeError) {
        let mut slot = self.error.lock().unwrap_or_else(PoisonError::into_inner);
        slot.get_or_insert(error);
    }

    fn next_job(&self) -> Option<BandJob<'_>> {
        self.queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop()
    }
}

/// Splits `pixels` into one job per band.
fn jobs<'o>(
    layout: &Layout,
    bands: Bands,
    pixels: &'o mut [u8],
    mut inputs: Vec<Receiver<Arc<RowBlocks>>>,
) -> Vec<BandJob<'o>> {
    let band_bytes = bands.rows_per_band * layout.mcu_rows_px() * layout.line_bytes();
    let mut jobs: Vec<BandJob<'o>> = pixels
        .chunks_mut(band_bytes)
        .enumerate()
        .map(|(band, out)| BandJob {
            rows: bands.rows(band),
            out,
            input: None,
        })
        .collect();
    assert_eq!(jobs.len(), bands.count());
    if !inputs.is_empty() {
        assert_eq!(inputs.len(), jobs.len());
        for job in jobs.iter_mut().rev() {
            job.input = inputs.pop();
        }
    }
    jobs.reverse();
    jobs
}

/// The decoding thread's sink: collects each MCU row and sends it to the
/// bands that read it.
pub(crate) struct Collector<'a> {
    layout: &'a Layout,
    frame: &'a Frame,
    bands: Bands,
    capacity: usize,
    current: RowBlocks,
    recycled: Receiver<RowBlocks>,
    senders: Vec<Sender<Arc<RowBlocks>>>,
    /// Rows before this one are with the bands already.
    sent: usize,
}

impl Collector<'_> {
    /// Hands a row to the bands that read it.
    fn send(&mut self, row: usize, blocks: RowBlocks) {
        assert_eq!(row, self.sent);
        self.sent += 1;
        let finished = Arc::new(blocks);
        let band = row / self.bands.rows_per_band;
        for neighbour in band.saturating_sub(1)..(band + 2).min(self.bands.count()) {
            let rows = self.bands.rows(neighbour);
            if self.layout.feed_rows(rows.start, rows.end).contains(&row) {
                // A band whose thread gave up no longer listens.
                let _ = self.senders[neighbour].send(Arc::clone(&finished));
            }
        }
    }
}

impl BlockSink for Collector<'_> {
    #[inline(always)]
    fn block(
        &mut self,
        index: usize,
        bx: usize,
        by: usize,
        coefficients: &[i16; 64],
        support: Support,
    ) {
        if !self.layout.needed(index) {
            return;
        }
        let v = self.frame.components[index].v;
        debug_assert_eq!(by / v, self.current.mcu_row);
        let row = &mut self.current;
        row.blocks.push(*coefficients);
        row.supports.push(support);
        row.places.push(place(index, by % v, bx));
    }

    fn dc_only(&self) -> bool {
        self.layout.dc_only()
    }

    fn row_done(&mut self, row: usize) {
        assert_eq!(row, self.current.mcu_row);
        let next = if let Ok(mut recycled) = self.recycled.try_recv() {
            recycled.mcu_row = row + 1;
            recycled.blocks.clear();
            recycled.supports.clear();
            recycled.places.clear();
            recycled
        } else {
            RowBlocks::with_capacity(row + 1, self.capacity)
        };
        let finished = std::mem::replace(&mut self.current, next);
        if row >= self.sent {
            self.send(row, finished);
        }
    }
}

/// Feeds one MCU row from a [`RowBlocks`] to a renderer.
#[inline(always)]
fn feed_row(renderer: &mut Renderer<'_>, shared: &Shared<'_, '_>, row: &RowBlocks) {
    let frame = shared.frame;
    if let (Some(decoding), false) = (&shared.decoding, row.runs.is_empty()) {
        feed_runs(renderer, shared, &decoding.blocks, row);
        renderer.mcu_row_done(row.mcu_row);
        return;
    }
    let blocks = row.blocks.iter().zip(&row.supports).zip(&row.places);
    for ((block, &support), &place) in blocks {
        let index = (place >> 28) as usize;
        let local = ((place >> 24) & 15) as usize;
        let bx = (place & 0x00FF_FFFF) as usize;
        let by = row.mcu_row * frame.components[index].v + local;
        renderer.block(index, bx, by, block, support);
    }
    renderer.mcu_row_done(row.mcu_row);
}

/// Feeds the units several threads decoded to a renderer.
#[inline(always)]
fn feed_runs(
    renderer: &mut Renderer<'_>,
    shared: &Shared<'_, '_>,
    blocks: &[UnitBlock],
    row: &RowBlocks,
) {
    let mut coefficients = [0i16; 64];
    let mut ux = 0;
    for run in &row.runs {
        for unit in run.units.clone() {
            for (i, b) in blocks.iter().enumerate() {
                if !shared.layout.needed(b.index) {
                    continue;
                }
                let (terms, support) = run.part.block(unit * blocks.len() + i);
                for &term in terms {
                    coefficients[(term & 63) as usize] = (term >> 16) as i16;
                }
                coefficients[0] = coefficients[0].wrapping_add(run.dc[b.slot]);
                let v = shared.frame.components[b.index].v;
                let (bx, by) = (ux * b.across + b.bx, row.mcu_row * v + b.by);
                renderer.block(b.index, bx, by, &coefficients, support);
                clear(&mut coefficients, support);
            }
            ux += 1;
        }
    }
}

/// Feeds one MCU row from stored coefficients to a renderer.
#[inline(always)]
fn feed_stored(
    renderer: &mut Renderer<'_>,
    layout: &Layout,
    frame: &Frame,
    store: &Coefficients,
    mcu_row: usize,
) {
    for (index, c) in frame.components.iter().enumerate() {
        if !layout.needed(index) {
            continue;
        }
        for by in mcu_row * c.v..(mcu_row + 1) * c.v {
            for bx in 0..c.blocks_w {
                let (block, support) = store.stored_block(index, bx, by);
                renderer.block(index, bx, by, block, support);
            }
        }
    }
    renderer.mcu_row_done(mcu_row);
}

/// Renders one band.
#[inline(always)]
fn render_band(shared: &Shared<'_, '_>, job: BandJob<'_>) -> Result<(), DecodeError> {
    let layout = shared.layout;
    let BandJob { rows, out, input } = job;
    let mut renderer = Renderer::new(layout, rows.start, rows.end, out)?;
    let feed = layout.feed_rows(rows.start, rows.end);
    match (input, shared.store) {
        (Some(input), _) => {
            for expected in feed {
                // The decoding thread stops sending only when it failed,
                // and then reports that failure itself.
                let Ok(row) = input.recv() else {
                    return Err(DecodeError::Truncated);
                };
                assert_eq!(row.mcu_row, expected);
                feed_row(&mut renderer, shared, &row);
                if row.runs.is_empty()
                    && let Some(row) = Arc::into_inner(row)
                    && let Some(recycle) = &shared.recycle
                {
                    let _ = recycle.send(row);
                }
            }
        }
        (None, Some(store)) => {
            for mcu_row in feed {
                feed_stored(&mut renderer, layout, shared.frame, store, mcu_row);
            }
        }
        (None, None) => unreachable!("a band job without input"),
    }
    renderer.finish();
    Ok(())
}

impl Decoding<'_> {
    /// Decodes parts of the scan until none are left.
    #[inline(always)]
    fn work(&self) {
        while let Some(i) = self.split.take() {
            let part = self.split.decode(i);
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let (joiner, collector) = &mut *state;
            let joined = joiner.add(self.split, i, part, &mut |row, runs| {
                if let Some(collector) = collector {
                    let mut blocks = RowBlocks::with_capacity(row, 0);
                    blocks.runs = runs;
                    collector.send(row, blocks);
                }
            });
            if joined == Joined::More {
                continue;
            }
            // The bands see the end of their input when the collector goes.
            let collector = collector.take();
            drop(state);
            if let (Joined::Failed, Some(mut collector)) = (joined, collector) {
                let result = (self.alone)(&mut collector);
                *self.warnings.lock().unwrap_or_else(PoisonError::into_inner) = result;
            }
        }
    }
}

/// Decodes the scan, if that is left to all threads, and renders bands until
/// none are left.
#[inline(always)]
fn work_generic(shared: &Shared<'_, '_>) {
    if let Some(decoding) = &shared.decoding {
        decoding.work();
    }
    while let Some(job) = shared.next_job() {
        if let Err(error) = render_band(shared, job) {
            shared.fail(error);
        }
    }
}

/// [`work_generic`] compiled with AVX2, BMI1 and BMI2 enabled.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,bmi1,bmi2")]
fn work_avx2(shared: &Shared<'_, '_>) {
    work_generic(shared);
}

/// Renders bands until none are left, with the CPU-specific build when
/// `simd` is set and the CPU has it.
fn work(shared: &Shared<'_, '_>, simd: bool) {
    #[cfg(target_arch = "x86_64")]
    if simd && super::has_avx2() {
        #[allow(unsafe_code)]
        // SAFETY: `work_avx2` only requires `avx2`, `bmi1` and `bmi2`,
        // which `has_avx2` has just confirmed.
        unsafe {
            work_avx2(shared);
        }
        return;
    }
    let _ = simd;
    work_generic(shared);
}

/// Spawns up to `helpers` rendering threads in `scope`; returns how many
/// started.
fn spawn_helpers<'scope>(
    scope: &'scope std::thread::Scope<'scope, '_>,
    shared: &'scope Shared<'_, '_>,
    helpers: usize,
    simd: bool,
) -> usize {
    let mut started = 0;
    for _ in 0..helpers {
        let builder = std::thread::Builder::new().name("pdfc-jpeg".into());
        if builder
            .spawn_scoped(scope, move || work(shared, simd))
            .is_err()
        {
            break;
        }
        started += 1;
    }
    started
}

/// Takes the first band failure, if any.
fn first_error(shared: Shared<'_, '_>) -> Result<(), DecodeError> {
    match shared
        .error
        .into_inner()
        .unwrap_or_else(PoisonError::into_inner)
    {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// Runs `decode` on the calling thread with a [`Collector`] as its sink
/// while `threads - 1` helpers render bands; then helps render the rest.
pub(crate) fn decode_streaming<F>(
    frame: &Frame,
    layout: &Layout,
    pixels: &mut [u8],
    threads: usize,
    simd: bool,
    decode: F,
) -> Result<u32, DecodeError>
where
    F: FnOnce(&mut Collector<'_>) -> Result<u32, DecodeError>,
{
    let bands = Bands::new(frame.mcus_y, threads);
    let (senders, receivers): (Vec<_>, Vec<_>) = (0..bands.count()).map(|_| channel()).unzip();
    let (recycle, recycled) = channel();
    let shared = Shared {
        decoding: None,
        layout,
        frame,
        recycle: Some(recycle),
        store: None,
        queue: Mutex::new(jobs(layout, bands, pixels, receivers)),
        error: Mutex::new(None),
    };
    let warnings = std::thread::scope(|scope| {
        spawn_helpers(scope, &shared, threads - 1, simd);
        let capacity = row_capacity(frame, layout);
        let mut collector = Collector {
            layout,
            frame,
            bands,
            capacity,
            recycled,
            current: RowBlocks::with_capacity(0, capacity),
            senders,
            sent: 0,
        };
        let result = decode(&mut collector);
        // Closing the channels lets every band see the end of its input.
        drop(collector);
        if result.is_ok() {
            work(&shared, simd);
        }
        result
    })?;
    first_error(shared)?;
    Ok(warnings)
}

/// Like [`decode_streaming`] with all threads decoding `split` first.
/// `decode` decodes the whole scan on one thread, if it comes to that.
pub(crate) fn decode_split(
    frame: &Frame,
    layout: &Layout,
    pixels: &mut [u8],
    threads: usize,
    simd: bool,
    (scan, split): (&Scan, &Split<'_>),
    decode: &(dyn Fn(&mut Collector<'_>) -> Result<u32, DecodeError> + Sync),
) -> Result<u32, DecodeError> {
    let bands = Bands::new(frame.mcus_y, threads);
    let (senders, receivers): (Vec<_>, Vec<_>) = (0..bands.count()).map(|_| channel()).unzip();
    let (recycle, recycled) = channel();
    let collector = Collector {
        layout,
        frame,
        bands,
        capacity: row_capacity(frame, layout),
        recycled,
        current: RowBlocks::with_capacity(0, 0),
        senders,
        sent: 0,
    };
    let mut blocks = Vec::new();
    for (slot, c) in scan.components.iter().enumerate() {
        let index = c.index;
        let (across, down) = if scan.interleaved() {
            (frame.components[index].h, frame.components[index].v)
        } else {
            (1, 1)
        };
        blocks.extend((0..across * down).map(|i| UnitBlock {
            slot,
            index,
            across,
            bx: i % across,
            by: i / across,
        }));
    }
    let shared = Shared {
        decoding: Some(Decoding {
            split,
            blocks,
            state: Mutex::new((Joiner::new(split), Some(collector))),
            alone: decode,
            warnings: Mutex::new(Ok(0)),
        }),
        layout,
        frame,
        recycle: Some(recycle),
        store: None,
        queue: Mutex::new(jobs(layout, bands, pixels, receivers)),
        error: Mutex::new(None),
    };
    std::thread::scope(|scope| {
        spawn_helpers(scope, &shared, threads - 1, simd);
        work(&shared, simd);
    });
    if let Some(decoding) = &shared.decoding {
        let mut result = decoding
            .warnings
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let warnings = std::mem::replace(&mut *result, Ok(0))?;
        drop(result);
        first_error(shared)?;
        return Ok(warnings);
    }
    first_error(shared).map(|()| 0)
}

/// Renders stored coefficients on `threads` threads, the calling one
/// included.
pub(crate) fn render_stored(
    frame: &Frame,
    layout: &Layout,
    store: &Coefficients,
    pixels: &mut [u8],
    threads: usize,
    simd: bool,
) -> Result<(), DecodeError> {
    let bands = Bands::new(frame.mcus_y, threads);
    let shared = Shared {
        decoding: None,
        layout,
        frame,
        recycle: None,
        store: Some(store),
        queue: Mutex::new(jobs(layout, bands, pixels, Vec::new())),
        error: Mutex::new(None),
    };
    std::thread::scope(|scope| {
        spawn_helpers(scope, &shared, threads - 1, simd);
        work(&shared, simd);
    });
    first_error(shared)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn bands_cover_every_row_once() {
        for mcus_y in [1usize, 3, 4, 5, 17, 207, 1000] {
            for threads in [1usize, 2, 3, 4, 16] {
                let bands = Bands::new(mcus_y, threads);
                let mut next = 0;
                for band in 0..bands.count() {
                    let rows = bands.rows(band);
                    assert_eq!(rows.start, next);
                    assert!(rows.end > rows.start);
                    next = rows.end;
                }
                assert_eq!(next, mcus_y);
            }
        }
    }
}
