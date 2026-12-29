//! Tiles: how their work is shared out and where their samples go.
use crate::{
    Error::{self, Limit, Malformed},
    blocks,
    codestream::{Header, Rect, Tile, TileParts},
    finish::{Finish, Source, fill_blank, lower_levels},
    image::{Group, Output, zeros},
    parallel,
    tile::{self, Budget},
};
use std::sync::{
    Mutex, PoisonError,
    atomic::{AtomicBool, Ordering},
};

/// Samples times coding passes that any image may ask for, and how many more
/// each coded byte pays for.
const MAX_FREE_PASS_SAMPLES: u64 = 1 << 29;
const PASS_SAMPLES_PER_BYTE: u64 = 1024;
/// The same for looking up blocks and stepping through packets.
const LOOKUPS_PER_BYTE: u64 = 16;
/// Tiles per thread from which whole tiles are shared out.
const MIN_TILES_PER_THREAD: usize = 2;
/// Coded bytes and output samples that make another thread worth its start.
const BYTES_PER_THREAD: usize = 16 << 10;
const SAMPLES_PER_THREAD: usize = 1 << 20;
/// Tiles smaller than this are always shared out.
const SMALL_TILE_SAMPLES: usize = 1 << 17;

pub(crate) struct Decoder<'h, 'a> {
    pub(crate) header: &'h Header<'a>,
    pub(crate) groups: &'h [Group],
    pub(crate) reduce: u8,
    /// Tiles that have data.
    pub(crate) tiles: usize,
    /// Heap bytes left for coefficients.
    pub(crate) memory: usize,
}

impl Decoder<'_, '_> {
    /// Decode every tile into the canvases, one per group. False if anything
    /// was missing, an error if everything was.
    pub(crate) fn tiles<O: Output>(
        &self,
        parts: &TileParts<'_>,
        threads: usize,
        canvases: &mut [Vec<O>],
    ) -> Result<bool, Error> {
        let (columns, rows) = self.header.size.grid();
        let whole = u64::from(columns) * u64::from(rows) == 1;
        let complete = AtomicBool::new(self.tiles as u64 == u64::from(columns) * u64::from(rows));
        let limit = AtomicBool::new(false);
        let any = AtomicBool::new(false);
        let (tw, th) = self.header.size.tile;
        let image = self.header.size.image;
        let tile_samples = (tw as usize)
            .min(image.w())
            .saturating_mul((th as usize).min(image.h()));
        let tile_samples = tile_samples
            .checked_shr(2 * u32::from(self.reduce))
            .unwrap_or(0)
            .saturating_mul(self.header.size.components.len());
        // Whole tiles are the better unit of work if there are enough of them
        // and their buffers fit side by side.
        let bytes = tile_samples.saturating_mul(2 * size_of::<f32>()).max(1);
        let samples: usize = canvases.iter().map(Vec::len).sum();
        let useful = 1 + parts.data_bytes() / BYTES_PER_THREAD + samples / SAMPLES_PER_THREAD;
        let threads = threads.min(useful).min(parallel::MAX_THREADS);
        let many =
            self.tiles >= MIN_TILES_PER_THREAD * threads || tile_samples < SMALL_TILE_SAMPLES;
        let (outer, inner) = if many && !whole {
            let outer = threads.min(self.memory / bytes).max(1);
            (outer, threads / outer)
        } else {
            (1, threads)
        };
        let shared = Mutex::new(canvases);
        parallel::run(
            outer,
            parts.groups().collect(),
            || (),
            |(), group| {
                if limit.load(Ordering::Relaxed) {
                    return;
                }
                let done = parts.tile(self.header, group).map(|tile| {
                    if whole {
                        let mut canvases = shared.lock().unwrap_or_else(PoisonError::into_inner);
                        let mut out: Vec<_> = canvases.iter_mut().map(|c| &mut c[..]).collect();
                        self.tile(&tile, inner, &mut out)
                    } else {
                        self.tile_apart(&tile, inner, &shared)
                    }
                });
                match done {
                    Some(Ok(whole)) => {
                        any.store(true, Ordering::Relaxed);
                        complete.fetch_and(whole, Ordering::Relaxed);
                    }
                    Some(Err(Malformed | Error::Unsupported)) | None => {
                        complete.store(false, Ordering::Relaxed);
                    }
                    Some(Err(Limit)) => limit.store(true, Ordering::Relaxed),
                }
            },
        );
        if limit.into_inner() {
            return Err(Limit);
        }
        if !any.into_inner() {
            return Err(Malformed);
        }
        Ok(complete.into_inner())
    }

    /// The part of a group that a tile covers.
    fn tile_rect(&self, tile: Rect, group: &Group) -> Rect {
        let size = self.header.size.components[group.components.start];
        tile.subsample(size.dx, size.dy).reduce(self.reduce.into())
    }

    /// Decode a tile into buffers of its own, then copy it into place.
    fn tile_apart<O: Output>(
        &self,
        tile: &Tile<'_, '_>,
        threads: usize,
        canvases: &Mutex<&mut [Vec<O>]>,
    ) -> Result<bool, Error> {
        let Some(rect) = self.header.size.tile_rect(tile.index) else {
            return Err(Malformed);
        };
        let rects: Vec<_> = self
            .groups
            .iter()
            .map(|g| self.tile_rect(rect, g))
            .collect();
        let mut buffers = Vec::with_capacity(rects.len());
        for (group, &rect) in self.groups.iter().zip(&rects) {
            buffers.push(zeros::<O>(group.len(rect))?);
        }
        let mut out: Vec<_> = buffers.iter_mut().map(|b| &mut b[..]).collect();
        let complete = self.tile(tile, threads, &mut out)?;
        let mut canvases = canvases.lock().unwrap_or_else(PoisonError::into_inner);
        for (((group, &rect), buffer), canvas) in self
            .groups
            .iter()
            .zip(&rects)
            .zip(&buffers)
            .zip(canvases.iter_mut())
        {
            if rect.is_empty() {
                continue;
            }
            let n = group.components.len();
            let pitch = group.rect.w() * n;
            let left = (rect.x0 - group.rect.x0) as usize * n;
            let top = (rect.y0 - group.rect.y0) as usize;
            let rows = canvas.chunks_exact_mut(pitch).skip(top);
            for (row, from) in rows.zip(buffer.chunks_exact(rect.w() * n)) {
                row[left..][..from.len()].copy_from_slice(from);
            }
        }
        Ok(complete)
    }

    /// Decode a tile into one buffer per group.
    fn tile<O: Output>(
        &self,
        tile: &Tile<'_, '_>,
        threads: usize,
        out: &mut [&mut [O]],
    ) -> Result<bool, Error> {
        let Some(rect) = self
            .header
            .size
            .tile_rect(tile.index)
            .filter(|r| !r.is_empty())
        else {
            return Err(Malformed);
        };
        // The shares depend on the file alone, so that every thread count
        // gives the same result.
        let bytes: usize = tile.data.iter().map(|d| d.len()).sum();
        let bytes = (bytes + tile.packed.as_ref().map_or(0, Vec::len)) as u64;
        let share = |total: u64, per_byte: u64| total / self.tiles as u64 + bytes * per_byte;
        let mut budget = Budget {
            block_visits: share(tile::MAX_BLOCK_VISITS, LOOKUPS_PER_BYTE),
            steps: share(tile::MAX_PROGRESSION_STEPS, LOOKUPS_PER_BYTE),
        };
        let steps = self.header.size.components.iter().map(|c| (c.dx, c.dy));
        let packets = tile::read(tile, rect, steps, self.reduce, &mut budget)?;
        let mut complete = packets.complete;
        if packets.blocks.is_empty() {
            for (group, out) in self.groups.iter().zip(out) {
                let bits = &self.header.size.components[group.components.clone()];
                fill_blank(&bits.iter().map(|c| c.bits).collect::<Vec<_>>(), out);
            }
            return Ok(complete);
        }
        let pass_samples = share(MAX_FREE_PASS_SAMPLES, PASS_SAMPLES_PER_BYTE);
        let sizes = &self.header.size.components;
        let mut data = blocks::decode(
            &packets,
            sizes,
            self.memory,
            threads,
            pass_samples,
            &mut complete,
        )?;
        let components = packets.components;
        drop((packets.blocks, packets.chunks));
        lower_levels(&components, &mut data, threads)?;
        for (group, out) in self.groups.iter().zip(out) {
            let rect = self.tile_rect(rect, group);
            if rect.is_empty() {
                continue;
            }
            let transform =
                group.components.start == 0 && group.components.len() >= 3 && tile.params.transform;
            let sources = group
                .components
                .clone()
                .map(|c| Source::new(&components[c], &data[c], self.reduce));
            let finish = Finish {
                rect,
                sources: sources.collect(),
                bits: self.header.size.components[group.components.clone()]
                    .iter()
                    .map(|c| c.bits)
                    .collect(),
                transform,
            };
            finish.run(threads, out);
        }
        Ok(complete)
    }
}
