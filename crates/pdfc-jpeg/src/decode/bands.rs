//! Rendering on several threads.
//!
//! The image is cut into bands of whole MCU rows. Each band has its own
//! [`Renderer`] writing a disjoint slice of the output, fed the band's MCU
//! rows plus, when fancy upsampling reads across MCU rows, one row of
//! context on each side. For a sequential image the calling thread decodes
//! the entropy-coded data and hands each finished MCU row to the band (or
//! two bands) that need it, while helper threads render bands as their
//! rows arrive; once decoding ends, the calling thread renders bands too.
//! Stored coefficients (progressive images) are rendered the same way,
//! straight from the store.

use std::ops::Range;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};

use super::frame::Frame;
use super::idct::Support;
use super::progressive::Coefficients;
use super::render::{Layout, Renderer};
use super::sequential::BlockSink;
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
}

impl RowBlocks {
    fn with_capacity(mcu_row: usize, blocks: usize) -> Self {
        Self {
            mcu_row,
            blocks: Vec::with_capacity(blocks),
            supports: Vec::with_capacity(blocks),
            places: Vec::with_capacity(blocks),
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

/// What the rendering threads share.
struct Shared<'a, 'o> {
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
        let finished = Arc::new(std::mem::replace(&mut self.current, next));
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

/// Feeds one MCU row from a [`RowBlocks`] to a renderer.
#[inline(always)]
fn feed_row(renderer: &mut Renderer<'_>, frame: &Frame, row: &RowBlocks) {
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
                feed_row(&mut renderer, shared.frame, &row);
                if let Some(row) = Arc::into_inner(row)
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

/// Renders bands until none are left.
#[inline(always)]
fn work_generic(shared: &Shared<'_, '_>) {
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
