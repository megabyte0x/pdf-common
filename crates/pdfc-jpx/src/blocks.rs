//! From code-blocks to the bands of a tile's components.
use crate::{
    Error::{self, Limit},
    codestream::ComponentSize,
    image::zeros,
    parallel,
    passes::{MAX_PLANES, Magnitude, Segment, Shape, Workspace},
    synthesis::{Kernel, Plane, band_gain},
    tile::{Band, Block, Component, Packets},
};

/// Samples below which the blocks stay on one thread.
const MIN_PARALLEL_SAMPLES: usize = 1 << 14;
/// Planes for which twice a magnitude and a half fits 16 bits with a sign.
const MAX_SCALED_PLANES: usize = 14;

/// The bands of one component, lowest first.
pub(crate) enum Coefficients {
    Int(Vec<Samples<i32>>),
    Float(Vec<Samples<f32>>),
}

/// The samples of one band, if it has any data.
#[derive(Default)]
pub(crate) enum Samples<T> {
    #[default]
    Blank,
    Full(Vec<T>),
    /// Twice the magnitudes in quantization steps, or integers for the
    /// reversible transform, and what to multiply them by.
    Scaled(Vec<i16>, f32),
}
impl<T: Kernel> Samples<T> {
    pub(crate) fn is_blank(&self) -> bool {
        matches!(self, Self::Blank)
    }
    pub(crate) fn plane(&self) -> Plane<'_, T> {
        match self {
            Self::Blank => Plane::Blank,
            Self::Full(data) => Plane::Full(data),
            Self::Scaled(data, step) => Plane::Scaled(data, *step),
        }
    }
    fn blanks(n: usize) -> Vec<Self> {
        (0..n).map(|_| Self::Blank).collect()
    }
}

pub(crate) fn band_index(resolution: usize, band: usize) -> usize {
    if resolution == 0 {
        0
    } else {
        3 * (resolution - 1) + 1 + band
    }
}

/// Decode the code-blocks of a tile into new band buffers of at most `memory`
/// bytes. Blocks that `pass_samples` does not cover are left out.
pub(crate) fn decode(
    packets: &Packets<'_>,
    sizes: &[ComponentSize],
    memory: usize,
    threads: usize,
    mut pass_samples: u64,
    complete: &mut bool,
) -> Result<Vec<Coefficients>, Error> {
    let mut order: Vec<u32> = Vec::new();
    for (i, b) in packets.blocks.iter().enumerate() {
        if b.first == 0 {
            continue;
        }
        let roi_shift = packets.components[usize::from(b.component)].roi_shift;
        let planes = usize::from(b.planes) + usize::from(roi_shift);
        if planes == 0 || planes > MAX_PLANES {
            *complete = false;
            continue;
        }
        let passes = usize::from(b.passes).min(3 * planes - 2);
        let samples = passes as u64 * u64::from(b.w) * u64::from(b.h);
        let Some(left) = pass_samples.checked_sub(samples) else {
            *complete = false;
            break;
        };
        pass_samples = left;
        order.push(i as u32);
    }
    let block = |i: u32| &packets.blocks[i as usize];
    let band_of = |b: &Block| (b.component, b.resolution, b.band);
    order.sort_unstable_by_key(|&i| {
        let b = block(i);
        (band_of(b), b.y, b.x)
    });
    let together = |a: &u32, b: &u32| band_of(block(*a)) == band_of(block(*b));

    // Everything a tile needs at once: its bands, and the levels between
    // the lowest and the highest.
    let mut bytes = 0_usize;
    let mut last = None;
    for band in order.chunk_by(together) {
        let (c, r, b) = band_of(block(band[0]));
        let component = &packets.components[usize::from(c)];
        let rect = component.resolutions[usize::from(r)].bands()[usize::from(b)].rect;
        let size = if is_scaled(band, packets, component.roi_shift) {
            size_of::<i16>()
        } else {
            size_of::<f32>()
        };
        bytes = bytes.saturating_add(rect.w().saturating_mul(rect.h()).saturating_mul(size));
        if last != Some(c) {
            last = Some(c);
            for inner in component.resolutions[..component.kept - 1].iter().skip(1) {
                let samples = inner.rect.w().saturating_mul(inner.rect.h());
                bytes = bytes.saturating_add(samples.saturating_mul(size_of::<f32>()));
            }
        }
    }
    if bytes > memory {
        return Err(Limit);
    }

    let mut bands = order.chunk_by(together).peekable();
    let mut data: Vec<_> = packets
        .components
        .iter()
        .map(|c| {
            let bands = 1 + 3 * (c.kept - 1);
            if c.reversible {
                Coefficients::Int(Samples::blanks(bands))
            } else {
                Coefficients::Float(Samples::blanks(bands))
            }
        })
        .collect();
    let mut jobs = Vec::new();
    for (c, data) in data.iter_mut().enumerate() {
        let mut take = || {
            let band = bands.next_if(|band| usize::from(block(band[0]).component) == c)?;
            let (_, r, b) = band_of(block(band[0]));
            Some((band, usize::from(r), usize::from(b)))
        };
        let bits = sizes[c].bits;
        let component = &packets.components[c];
        // Buffers come in the same order as the blocks do.
        let mut at = 0;
        match data {
            Coefficients::Int(buffers) => {
                let mut rest = &mut buffers[..];
                while let Some((blocks, r, b)) = take() {
                    let index = band_index(r, b);
                    let (_, tail) = rest.split_at_mut(index - at);
                    let Some((buffer, tail)) = tail.split_first_mut() else {
                        break;
                    };
                    (rest, at) = (tail, index + 1);
                    let style = BandStyle::new(component, r, b, bits);
                    band_jobs(buffer, blocks, packets, style, RowBuffer::Int, &mut jobs)?;
                }
            }
            Coefficients::Float(buffers) => {
                let mut rest = &mut buffers[..];
                while let Some((blocks, r, b)) = take() {
                    let index = band_index(r, b);
                    let (_, tail) = rest.split_at_mut(index - at);
                    let Some((buffer, tail)) = tail.split_first_mut() else {
                        break;
                    };
                    (rest, at) = (tail, index + 1);
                    let style = BandStyle::new(component, r, b, bits);
                    band_jobs(buffer, blocks, packets, style, RowBuffer::Float, &mut jobs)?;
                }
            }
        }
    }
    // Large bands first, so that the threads finish together.
    jobs.reverse();
    let samples: usize = jobs.iter().map(BlockRow::len).sum();
    let threads = if samples < MIN_PARALLEL_SAMPLES {
        1
    } else {
        threads
    };
    parallel::run(threads, jobs, Scratch::new, |scratch, job| {
        job.decode(packets, scratch);
    });
    Ok(data)
}

/// What the blocks of one band have in common.
#[derive(Clone, Copy)]
struct BandStyle {
    w: usize,
    h: usize,
    kind: usize,
    style: u8,
    roi_shift: u8,
    reversible: bool,
    /// Value of half a quantization step.
    scale: f32,
}
impl BandStyle {
    fn new(component: &Component, r: usize, b: usize, bits: u8) -> Self {
        let resolution = &component.resolutions[r];
        let &Band {
            rect,
            kind,
            exponent,
            mantissa,
            ..
        } = &resolution.bands()[b];
        let gain = if kind == 0 {
            1.0
        } else {
            band_gain(resolution.rect, kind & 1 != 0, kind & 2 != 0)
        };
        let step = 2_f32.powi(i32::from(bits) - i32::from(exponent));
        Self {
            w: rect.w(),
            h: rect.h(),
            kind: kind.into(),
            style: component.style,
            roi_shift: component.roi_shift,
            reversible: component.reversible,
            scale: 0.5 * step * (1.0 + f32::from(mantissa) / 2048.0) * gain,
        }
    }
}

enum RowBuffer<'j> {
    Scaled(&'j mut [i16]),
    Int(&'j mut [i32]),
    Float(&'j mut [f32]),
}

/// Code-blocks side by side in a band, and the rows they fill.
struct BlockRow<'j> {
    rows: RowBuffer<'j>,
    band: BandStyle,
    blocks: &'j [u32],
}

/// Whether the blocks of a band fit [`Samples::Scaled`].
fn is_scaled(blocks: &[u32], packets: &Packets<'_>, roi_shift: u8) -> bool {
    let planes = blocks.iter().map(|&i| packets.blocks[i as usize].planes);
    roi_shift == 0
        && planes
            .max()
            .is_none_or(|p| usize::from(p) <= MAX_SCALED_PLANES)
}

/// Allocate a band and split it into rows of blocks.
fn band_jobs<'j, T: Kernel>(
    samples: &'j mut Samples<T>,
    blocks: &'j [u32],
    packets: &Packets<'_>,
    band: BandStyle,
    full: impl Fn(&'j mut [T]) -> RowBuffer<'j>,
    jobs: &mut Vec<BlockRow<'j>>,
) -> Result<(), Error> {
    let block = |i: u32| &packets.blocks[i as usize];
    let scaled = is_scaled(blocks, packets, band.roi_shift);
    let blocks = blocks.chunk_by(move |&a, &b| block(a).y == block(b).y);
    if scaled {
        *samples = Samples::Scaled(zeros(band.w * band.h)?, band.scale);
        if let Samples::Scaled(buffer, _) = samples {
            split_rows(buffer, blocks, packets, band, RowBuffer::Scaled, jobs);
        }
    } else {
        *samples = Samples::Full(zeros(band.w * band.h)?);
        if let Samples::Full(buffer) = samples {
            split_rows(buffer, blocks, packets, band, full, jobs);
        }
    }
    Ok(())
}

fn split_rows<'j, T>(
    buffer: &'j mut [T],
    blocks: impl Iterator<Item = &'j [u32]>,
    packets: &Packets<'_>,
    band: BandStyle,
    wrap: impl Fn(&'j mut [T]) -> RowBuffer<'j>,
    jobs: &mut Vec<BlockRow<'j>>,
) {
    let mut rest = buffer;
    let mut top = 0;
    for blocks in blocks {
        let first = &packets.blocks[blocks[0] as usize];
        let y = first.y as usize;
        let (_, tail) = rest.split_at_mut((y - top) * band.w);
        let (rows, tail) = tail.split_at_mut(usize::from(first.h) * band.w);
        rest = tail;
        top = y + usize::from(first.h);
        jobs.push(BlockRow {
            rows: wrap(rows),
            band,
            blocks,
        });
    }
}

/// Buffers that one thread reuses for all of its blocks.
struct Scratch {
    narrow: Workspace<u16>,
    /// Only made for blocks of more than fifteen planes.
    wide: Option<Workspace<u32>>,
    /// Coded bytes of blocks whose segments are spread over packets.
    joined: Vec<u8>,
}
impl Scratch {
    fn new() -> Self {
        Self {
            narrow: Workspace::new(),
            wide: None,
            joined: Vec::new(),
        }
    }
}

impl BlockRow<'_> {
    fn len(&self) -> usize {
        match &self.rows {
            RowBuffer::Scaled(rows) => rows.len(),
            RowBuffer::Int(rows) => rows.len(),
            RowBuffer::Float(rows) => rows.len(),
        }
    }

    fn decode(mut self, packets: &Packets<'_>, scratch: &mut Scratch) {
        for &i in self.blocks {
            let block = &packets.blocks[i as usize];
            let planes = usize::from(block.planes) + usize::from(self.band.roi_shift);
            let Scratch {
                narrow,
                wide,
                joined,
            } = scratch;
            if planes <= <u16 as Magnitude>::PLANES {
                self.block(block, planes, packets, narrow, joined);
            } else {
                let wide = wide.get_or_insert_with(Workspace::new);
                self.block(block, planes, packets, wide, joined);
            }
        }
    }

    fn block<M: Magnitude>(
        &mut self,
        block: &Block,
        planes: usize,
        packets: &Packets<'_>,
        workspace: &mut Workspace<M>,
        joined: &mut Vec<u8>,
    ) {
        let (w, h) = (usize::from(block.w), usize::from(block.h));
        let band = self.band;
        let mut chunks = Vec::new();
        let mut next = block.first;
        while let Some(chunk) = next.checked_sub(1).map(|i| &packets.chunks[i as usize]) {
            chunks.push(chunk);
            next = chunk.next;
        }
        joined.clear();
        if chunks.iter().any(|c| c.continues) {
            for chunk in &chunks {
                joined.extend_from_slice(chunk.data);
            }
        }
        let mut at = 0;
        let segments = chunks.chunk_by(|_, b| b.continues).map(|chunks| {
            let length: usize = chunks.iter().map(|c| c.data.len()).sum();
            let start = at;
            at += length;
            Segment {
                data: if let [chunk] = chunks {
                    chunk.data
                } else {
                    &joined[start..at]
                },
                passes: chunks.iter().map(|c| usize::from(c.passes)).sum(),
                truncated: chunks.iter().any(|c| c.truncated),
            }
        });
        let shape = Shape {
            w,
            h,
            band: band.kind,
            planes,
            style: band.style,
        };
        let passes = workspace.decode(shape, segments);
        let Some(midpoint) = Midpoint::new(planes, passes, band.roi_shift) else {
            return;
        };
        let x = block.x as usize;
        match &mut self.rows {
            RowBuffer::Scaled(rows) => {
                let halve = u32::from(band.reversible);
                store(workspace, rows, band.w, (x, w), |cells, out| {
                    scaled(cells, out, midpoint, halve);
                });
            }
            RowBuffer::Int(rows) => {
                store(workspace, rows, band.w, (x, w), |cells, out| {
                    reversible(cells, out, midpoint);
                });
            }
            RowBuffer::Float(rows) => {
                store(workspace, rows, band.w, (x, w), |cells, out| {
                    irreversible(cells, out, midpoint, band.scale);
                });
            }
        }
    }
}

/// Convert the stripes of a block and put their rows into the band.
fn store<M: Magnitude, T: Copy + Default>(
    workspace: &Workspace<M>,
    rows: &mut [T],
    pitch: usize,
    (x, w): (usize, usize),
    convert: impl Fn(&[M], &mut [T]),
) {
    let mut converted = [T::default(); 4 * 1024];
    let converted = &mut converted[..4 * w];
    for (stripe, rows) in rows.chunks_mut(4 * pitch).enumerate() {
        convert(workspace.stripe(w, stripe), converted);
        let columns = converted.as_chunks::<4>().0;
        for (r, row) in rows.chunks_exact_mut(pitch).enumerate() {
            for (v, column) in row[x..][..w].iter_mut().zip(columns) {
                *v = column[r];
            }
        }
    }
}

/// Midpoint reconstruction for one block, in half units of the last plane.
#[derive(Clone, Copy)]
struct Midpoint {
    unit: u32,
    unrefined: u32,
    /// Values from here on belong to the region of interest.
    region: u32,
    roi_shift: u32,
}
impl Midpoint {
    fn new(planes: usize, passes: usize, roi_shift: u8) -> Option<Self> {
        let last = passes.checked_sub(1)?.div_ceil(3);
        let unit = 1 << (planes - 1 - last);
        // After propagation alone, newly significant values have the low bit
        // set. Older values still have twice the uncertainty.
        let unrefined = if passes % 3 == 2 { unit } else { 0 };
        let roi_shift = u32::from(roi_shift);
        Some(Self {
            unit,
            unrefined,
            region: if roi_shift == 0 {
                u32::MAX
            } else {
                1 << roi_shift
            },
            roi_shift,
        })
    }
    /// Twice the magnitude that stands for the decoded one.
    #[inline]
    fn doubled(self, m: u32) -> u32 {
        let v = 2 * m + self.unit + (!m & self.unrefined);
        let v = if m >= self.region {
            v >> self.roi_shift
        } else {
            v
        };
        if m == 0 { 0 } else { v }
    }
}

#[inline(never)]
fn scaled<M: Magnitude>(cells: &[M], out: &mut [i16], midpoint: Midpoint, halve: u32) {
    for (v, cell) in out.iter_mut().zip(cells) {
        let (m, sign) = cell.parts();
        let sign = -(sign as i16);
        *v = ((midpoint.doubled(m) >> halve) as i16 ^ sign) - sign;
    }
}

#[inline(never)]
fn reversible<M: Magnitude>(cells: &[M], out: &mut [i32], midpoint: Midpoint) {
    for (v, cell) in out.iter_mut().zip(cells) {
        let (m, sign) = cell.parts();
        let sign = -(sign as i32);
        *v = ((midpoint.doubled(m) / 2) as i32 ^ sign) - sign;
    }
}

#[inline(never)]
fn irreversible<M: Magnitude>(cells: &[M], out: &mut [f32], midpoint: Midpoint, scale: f32) {
    for (v, cell) in out.iter_mut().zip(cells) {
        let (m, sign) = cell.parts();
        let magnitude = M::to_f32(midpoint.doubled(m)) * scale;
        *v = f32::from_bits(magnitude.to_bits() | sign << 31);
    }
}
