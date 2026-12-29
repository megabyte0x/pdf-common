//! Packets of one tile (T.800, Annex B): which code-blocks have data where.
use crate::{
    Error::{self, Limit, Malformed},
    codestream::{MAX_LEVELS, Progression, Quantization, Rect, Tile, ceil_shift},
    passes::{BYPASS_FIRST_PASS, STYLE_BYPASS, STYLE_TERMINATE_ALL},
};

/// Code-blocks looked at in all packet headers of an image. A packet can
/// cover many blocks with a single bit, so the data does not bound this.
pub(crate) const MAX_BLOCK_VISITS: u64 = 1 << 25;
/// Steps of the packet iterators that may pass without a packet.
pub(crate) const MAX_PROGRESSION_STEPS: u64 = 1 << 27;
/// Heap bytes for the block grids and tag trees of one tile.
const MAX_GRID_BYTES: usize = 128 << 20;
/// Resolutions of all components of one tile.
const MAX_TILE_RESOLUTIONS: usize = 1 << 18;
const MAX_LENGTH_BITS: u8 = 31;
/// The largest inclusion layer a tag tree node can hold.
const MAX_LAYERS: u16 = KNOWN - 1;

/// Work left for packet parsing, over all tiles of an image.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Budget {
    pub(crate) block_visits: u64,
    pub(crate) steps: u64,
}
impl Budget {
    fn step(&mut self, n: usize) -> Result<(), Error> {
        self.steps = self.steps.checked_sub(n as u64).ok_or(Limit)?;
        Ok(())
    }
}

// Tag tree nodes hold a lower bound and whether it is exact.
const KNOWN: u16 = 1 << 15;
const MAX_TREE_DEPTH: usize = 17;

/// The nodes of a tag tree in one list, leaves first.
#[derive(Debug, Default)]
struct TagTree {
    nodes: Vec<u16>,
    w: u32,
    h: u32,
}
impl TagTree {
    fn len(mut w: u32, mut h: u32) -> usize {
        let mut len = (w as usize).saturating_mul(h as usize);
        while w > 1 || h > 1 {
            w = w.div_ceil(2);
            h = h.div_ceil(2);
            len = len.saturating_add((w as usize).saturating_mul(h as usize));
        }
        len
    }
    fn new(w: u32, h: u32) -> Self {
        Self {
            nodes: vec![0; Self::len(w, h)],
            w,
            h,
        }
    }

    /// Read until the leaf's value is known to be below `threshold` or not.
    /// Returns the value if it is, and otherwise the side of the square of
    /// leaves around this one that are not below it either.
    fn read(
        &mut self,
        bits: &mut HeaderBits<'_, '_>,
        x: u32,
        y: u32,
        threshold: u16,
    ) -> Result<Result<u16, u32>, Error> {
        let mut path = [0; MAX_TREE_DEPTH];
        let mut depth = 0;
        let (mut w, mut h, mut offset) = (self.w, self.h, 0);
        loop {
            path[depth] = offset + (y >> depth) as usize * w as usize + (x >> depth) as usize;
            depth += 1;
            if w <= 1 && h <= 1 {
                break;
            }
            offset += w as usize * h as usize;
            w = w.div_ceil(2);
            h = h.div_ceil(2);
        }
        let mut low = 0;
        for (level, &at) in path[..depth].iter().enumerate().rev() {
            let node = self.nodes[at];
            let mut known = node & KNOWN != 0;
            low = low.max(node & !KNOWN);
            while !known && low < threshold {
                if bits.bit()? {
                    known = true;
                } else {
                    low += 1;
                }
            }
            self.nodes[at] = low | if known { KNOWN } else { 0 };
            if low >= threshold {
                // No leaf below this node is any lower.
                return Ok(Err(1 << level));
            }
        }
        Ok(Ok(low))
    }
}

/// Bits of a packet header. The bit after a byte of ones is stuffing.
struct HeaderBits<'s, 'a> {
    s: &'s mut &'a [u8],
    byte: u8,
    left: u8,
}
impl HeaderBits<'_, '_> {
    fn bit(&mut self) -> Result<bool, Error> {
        if self.left == 0 {
            self.left = if self.byte == 0xff { 7 } else { 8 };
            let (&byte, rest) = self.s.split_first().ok_or(Malformed)?;
            self.byte = byte;
            *self.s = rest;
        }
        self.left -= 1;
        Ok(self.byte >> self.left & 1 != 0)
    }
    fn bits(&mut self, n: u8) -> Result<u32, Error> {
        debug_assert!(n <= 32);
        let mut v = 0;
        for _ in 0..n {
            v = v << 1 | u32::from(self.bit()?);
        }
        Ok(v)
    }
    /// The number of new coding passes, 1 to 164.
    fn passes(&mut self) -> Result<u16, Error> {
        let mut count = 1;
        for n in [1, 1, 2, 5, 7] {
            let extra = self.bits(n)?;
            count += extra as u16;
            if extra != (1 << n) - 1 {
                break;
            }
        }
        Ok(count)
    }
    /// Skip the padding and a stuffed byte after a last byte of ones.
    fn finish(self) {
        if self.byte == 0xff && !self.s.is_empty() {
            *self.s = &self.s[1..];
        }
    }
}

/// Coded bytes that one packet adds to a block.
#[derive(Clone, Copy)]
pub(crate) struct Chunk<'a> {
    pub(crate) data: &'a [u8],
    pub(crate) passes: u8,
    /// Whether this goes on with the codeword segment of the chunk before.
    pub(crate) continues: bool,
    pub(crate) truncated: bool,
    /// The next chunk of the block plus one, or zero.
    pub(crate) next: u32,
}

#[derive(Clone, Debug)]
pub(crate) struct Block {
    /// Position within its band.
    pub(crate) x: u32,
    pub(crate) y: u32,
    pub(crate) w: u16,
    pub(crate) h: u16,
    pub(crate) component: u16,
    pub(crate) resolution: u8,
    /// Position within the resolution's bands.
    pub(crate) band: u8,
    pub(crate) planes: u8,
    length_bits: u8,
    /// Passes that still fit in the open codeword segment.
    segment_room: u8,
    pub(crate) passes: u16,
    /// First and last chunk plus one, or zero.
    pub(crate) first: u32,
    last: u32,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Band {
    pub(crate) rect: Rect,
    /// Bit 0: horizontally high. Bit 1: vertically high.
    pub(crate) kind: u8,
    planes: u8,
    pub(crate) exponent: u8,
    pub(crate) mantissa: u16,
}

/// The code-blocks of one band in one precinct.
struct Grid {
    x0: u32,
    y0: u32,
    w: u32,
    h: u32,
    /// Block sides, which precincts can cap.
    block_log2: (u8, u8),
    included: TagTree,
    zero_planes: TagTree,
    /// Index of each block plus one, or zero before its first inclusion.
    blocks: Vec<u32>,
}

impl Resolution {
    pub(crate) fn bands(&self) -> &[Band] {
        &self.bands[..self.band_count]
    }
}

#[derive(Default)]
struct Precinct {
    layers: u16,
    grids: Vec<Grid>,
}

pub(crate) struct Resolution {
    pub(crate) rect: Rect,
    /// One band for the lowest resolution, three for the others.
    bands: [Band; 3],
    band_count: usize,
    precinct_log2: (u8, u8),
    precincts_wide: u32,
    precincts_high: u32,
    /// Grows as packets arrive.
    precincts: Vec<Precinct>,
}

pub(crate) struct Component {
    pub(crate) resolutions: Vec<Resolution>,
    pub(crate) reversible: bool,
    pub(crate) style: u8,
    pub(crate) roi_shift: u8,
    block_log2: (u8, u8),
    subsampling: (u8, u8),
    /// Resolutions to keep the data of.
    pub(crate) kept: usize,
}
impl Component {
    pub(crate) fn levels(&self) -> usize {
        self.resolutions.len() - 1
    }
}

pub(crate) struct Packets<'a> {
    pub(crate) components: Vec<Component>,
    pub(crate) blocks: Vec<Block>,
    pub(crate) chunks: Vec<Chunk<'a>>,
    /// Whether every expected packet was there.
    pub(crate) complete: bool,
}

/// The tile's packet data: the bytes of each tile part in turn.
struct Source<'t, 'a> {
    parts: std::slice::Iter<'t, &'a [u8]>,
    data: &'a [u8],
    headers: Option<&'t [u8]>,
}
impl Source<'_, '_> {
    /// Move to the next tile part that has data. False at the end.
    fn advance(&mut self) -> bool {
        while self.data.is_empty() {
            match self.parts.next() {
                Some(part) => self.data = part,
                // Empty packets have no data of their own.
                None => return self.headers.is_some_and(|h| !h.is_empty()),
            }
        }
        self.headers.is_none_or(|h| !h.is_empty())
    }
}

fn skip_marker(s: &mut &[u8], marker: [u8; 2], length: usize) {
    if s.starts_with(&marker) {
        *s = s.get(length..).unwrap_or_default();
    }
}

/// Read every packet of a tile, skipping the data of the `reduce` highest
/// resolutions. Damage ends the reading; what came before it counts.
pub(crate) fn read<'a>(
    tile: &Tile<'a, '_>,
    rect: Rect,
    subsampling: impl Iterator<Item = (u8, u8)>,
    reduce: u8,
    budget: &mut Budget,
) -> Result<Packets<'a>, Error> {
    let mut components = Vec::with_capacity(tile.params.components.len());
    let mut resolutions = 0;
    for (params, (dx, dy)) in tile.params.components.iter().zip(subsampling) {
        let coding = params.coding.as_ref().ok_or(Malformed)?;
        let quant = params.quant.as_ref().ok_or(Malformed)?;
        resolutions += usize::from(coding.levels) + 1;
        if resolutions > MAX_TILE_RESOLUTIONS {
            return Err(Limit);
        }
        let rect = rect.subsample(dx, dy);
        components.push(Component {
            resolutions: (0..=coding.levels)
                .map(|r| {
                    let precinct_log2 = coding.precincts[usize::from(r)];
                    resolution(rect, coding.levels, r, quant, precinct_log2)
                })
                .collect(),
            reversible: coding.reversible,
            style: coding.style,
            roi_shift: params.roi_shift,
            block_log2: (coding.block_w_log2, coding.block_h_log2),
            subsampling: (dx, dy),
            kept: usize::from(coding.levels.saturating_sub(reduce)) + 1,
        });
    }
    budget.step(resolutions)?;
    let mut reader = Reader {
        packets: Packets {
            components,
            blocks: Vec::new(),
            chunks: Vec::new(),
            complete: false,
        },
        source: Source {
            parts: tile.data.iter(),
            data: &[],
            headers: tile.packed.as_deref(),
        },
        budget,
        grid_bytes: 0,
        pending: Vec::new(),
    };
    let whole = Progression {
        order: tile.params.order,
        resolutions: (0, MAX_LEVELS as u8 + 1),
        components: (0, u16::MAX),
        layers: tile.params.layers,
    };
    let changes = if tile.params.changes.is_empty() {
        std::slice::from_ref(&whole)
    } else {
        &tile.params.changes[..]
    };
    let layers = tile.params.layers.min(MAX_LAYERS);
    let result = changes
        .iter()
        .try_for_each(|change| reader.progression(*change, layers, (rect.x0, rect.y0)));
    let mut packets = reader.packets;
    packets.complete = result.is_ok();
    Ok(packets)
}

fn resolution(
    tile: Rect,
    levels: u8,
    r: u8,
    quant: &Quantization,
    precinct_log2: (u8, u8),
) -> Resolution {
    let rect = tile.reduce(u32::from(levels - r));
    let mut bands = [Band::default(); 3];
    let band_count = if r == 0 { 1 } else { 3 };
    for (i, band) in bands[..band_count].iter_mut().enumerate() {
        let kind = i as u8 + u8::from(r > 0);
        let index = usize::from(kind) + 3 * usize::from(r.saturating_sub(1));
        let (planes, exponent, mantissa) = quant.band(index);
        *band = Band {
            rect: if kind == 0 {
                rect
            } else {
                rect.band(kind & 1 != 0, kind & 2 != 0)
            },
            kind,
            planes,
            exponent,
            mantissa,
        };
    }
    let (px, py) = precinct_log2;
    let count = |a: u32, b: u32, p: u8| ceil_shift(b, p.into()) - (a >> p);
    let (wide, high) = if rect.is_empty() {
        (0, 0)
    } else {
        (count(rect.x0, rect.x1, px), count(rect.y0, rect.y1, py))
    };
    Resolution {
        rect,
        bands,
        band_count,
        precinct_log2,
        precincts_wide: wide,
        precincts_high: high,
        precincts: Vec::new(),
    }
}

/// How many passes, from pass `first` on, share a codeword segment.
fn segment_passes(style: u8, first: u16) -> u8 {
    let bypass = usize::from(first).checked_sub(BYPASS_FIRST_PASS);
    if style & STYLE_TERMINATE_ALL != 0 {
        1
    } else if style & STYLE_BYPASS == 0 {
        u8::MAX
    } else {
        match bypass {
            None => (BYPASS_FIRST_PASS - usize::from(first)) as u8,
            // Two raw passes, then one MQ pass.
            Some(n) if n % 3 == 2 => 1,
            Some(n) => 2 - (n % 3) as u8,
        }
    }
}

struct Pending {
    block: u32,
    passes: u8,
    continues: bool,
    length: u32,
    kept: bool,
}

/// One resolution of one component while its precincts are walked.
struct Walk {
    component: usize,
    resolution: usize,
    wide: u32,
    high: u32,
    x: u32,
    y: u32,
    first: (u64, u64),
    start: (u64, u64),
    step: (u64, u64),
}
impl Walk {
    fn position(first: u64, start: u64, step: u64, i: u32) -> u64 {
        if i == 0 {
            first
        } else {
            start + step * u64::from(i)
        }
    }
    fn next_x(&self) -> u64 {
        Self::position(self.first.0, self.start.0, self.step.0, self.x)
    }
    fn next_y(&self) -> u64 {
        Self::position(self.first.1, self.start.1, self.step.1, self.y)
    }
}

struct Reader<'t, 'a> {
    packets: Packets<'a>,
    source: Source<'t, 'a>,
    budget: &'t mut Budget,
    grid_bytes: usize,
    pending: Vec<Pending>,
}
impl Reader<'_, '_> {
    /// Read the packets of one progression that have not been read yet.
    fn progression(
        &mut self,
        change: Progression,
        layers: u16,
        origin: (u32, u32),
    ) -> Result<(), Error> {
        let layers = change.layers.min(layers);
        let (c0, c1) = change.components;
        let count = self.packets.components.len();
        let c1 = usize::from(c1).min(count);
        let all_components = usize::from(c0).min(c1)..c1;
        let levels = self.packets.components[all_components.clone()].iter();
        let highest = levels.map(|c| c.resolutions.len()).max().unwrap_or(0);
        let r1 = usize::from(change.resolutions.1).min(highest);
        let all_resolutions = usize::from(change.resolutions.0).min(r1)..r1;
        self.budget
            .step(all_components.len() * all_resolutions.len())?;
        // Components and resolutions with precincts, in component order.
        let mut pairs = Vec::new();
        for c in all_components {
            let component = &self.packets.components[c];
            for r in all_resolutions.clone() {
                if component
                    .resolutions
                    .get(r)
                    .is_some_and(|r| r.precincts_wide > 0 && r.precincts_high > 0)
                {
                    pairs.push((c, r));
                }
            }
        }
        if pairs.is_empty() {
            return Ok(());
        }
        let by_resolution = {
            let mut pairs = pairs.clone();
            pairs.sort_by_key(|&(c, r)| (r, c));
            pairs
        };
        match change.order {
            0 => {
                for l in 0..layers {
                    self.budget.step(by_resolution.len())?;
                    for &(c, r) in &by_resolution {
                        self.precincts(c, r, l)?;
                    }
                }
            }
            1 => {
                for same in by_resolution.chunk_by(|a, b| a.1 == b.1) {
                    for l in 0..layers {
                        self.budget.step(same.len())?;
                        for &(c, r) in same {
                            self.precincts(c, r, l)?;
                        }
                    }
                }
            }
            2 => {
                for same in by_resolution.chunk_by(|a, b| a.1 == b.1) {
                    self.positions(same, layers, origin)?;
                }
            }
            3 => self.positions(&pairs, layers, origin)?,
            4 => {
                for same in pairs.chunk_by(|a, b| a.0 == b.0) {
                    self.positions(same, layers, origin)?;
                }
            }
            _ => return Err(Malformed),
        }
        Ok(())
    }

    fn precincts(&mut self, c: usize, r: usize, layer: u16) -> Result<(), Error> {
        let resolution = &self.packets.components[c].resolutions[r];
        let wide = resolution.precincts_wide as usize;
        let count = wide.saturating_mul(resolution.precincts_high as usize);
        for p in 0..count {
            self.packet(c, r, p, layer)?;
        }
        Ok(())
    }

    /// Visit precincts by their position on the reference grid.
    fn positions(
        &mut self,
        pairs: &[(usize, usize)],
        layers: u16,
        origin: (u32, u32),
    ) -> Result<(), Error> {
        let mut walks: Vec<_> = pairs
            .iter()
            .map(|&(c, r)| self.walk(c, r, origin))
            .collect();
        loop {
            self.budget.step(walks.len())?;
            let rows = walks.iter().filter(|w| w.y < w.high);
            let Some(y) = rows.map(Walk::next_y).min() else {
                return Ok(());
            };
            let mut row: Vec<_> = walks
                .iter_mut()
                .filter(|w| w.y < w.high && w.next_y() == y)
                .collect();
            for w in &mut row {
                w.x = 0;
            }
            loop {
                self.budget.step(row.len())?;
                let columns = row.iter().filter(|w| w.x < w.wide);
                let Some(x) = columns.map(|w| w.next_x()).min() else {
                    break;
                };
                for w in &mut row {
                    if w.x < w.wide && w.next_x() == x {
                        let p = w.y as usize * w.wide as usize + w.x as usize;
                        for l in 0..layers {
                            self.packet(w.component, w.resolution, p, l)?;
                        }
                        w.x += 1;
                    }
                }
            }
            for w in row {
                w.y += 1;
            }
        }
    }

    fn walk(&self, c: usize, r: usize, origin: (u32, u32)) -> Walk {
        let component = &self.packets.components[c];
        let resolution = &component.resolutions[r];
        let above = component.levels() - r;
        let axis = |low: u32, log2: u8, subsampling: u8, origin: u32| {
            let scale = u64::from(subsampling) << above;
            let step = scale << log2;
            let start = u64::from(low >> log2) * step;
            // The first precinct may begin before the tile does.
            let first = if low.is_multiple_of(1 << log2) {
                start
            } else {
                u64::from(origin)
            };
            (first, start, step)
        };
        let (px, py) = resolution.precinct_log2;
        let (dx, dy) = component.subsampling;
        let x = axis(resolution.rect.x0, px, dx, origin.0);
        let y = axis(resolution.rect.y0, py, dy, origin.1);
        Walk {
            component: c,
            resolution: r,
            wide: resolution.precincts_wide,
            high: resolution.precincts_high,
            x: 0,
            y: 0,
            first: (x.0, y.0),
            start: (x.1, y.1),
            step: (x.2, y.2),
        }
    }

    /// Read one packet, unless an earlier progression had it.
    fn packet(&mut self, c: usize, r: usize, p: usize, layer: u16) -> Result<(), Error> {
        self.budget.step(1)?;
        let component = &mut self.packets.components[c];
        let kept = r < component.kept;
        let (style, block_log2) = (component.style, component.block_log2);
        let resolution = &mut component.resolutions[r];
        // Precincts arrive in order, each with at least a byte of its own.
        if resolution.precincts.len() <= p {
            let added = p + 1 - resolution.precincts.len();
            self.grid_bytes = self
                .grid_bytes
                .saturating_add(added.saturating_mul(size_of::<Precinct>()));
            if self.grid_bytes > MAX_GRID_BYTES {
                return Err(Limit);
            }
            resolution.precincts.resize_with(p + 1, Precinct::default);
        }
        if resolution.precincts[p].layers > layer {
            return Ok(());
        }
        if !self.source.advance() {
            return Err(Malformed);
        }
        resolution.precincts[p].layers = layer + 1;
        skip_marker(&mut self.source.data, [0xff, 0x91], 6);
        self.pending.clear();
        let mut s = self.source.headers.unwrap_or(self.source.data);
        let mut reader = HeaderReader {
            blocks: &mut self.packets.blocks,
            pending: &mut self.pending,
            budget: self.budget,
            grid_bytes: &mut self.grid_bytes,
        };
        reader.header(
            &mut s,
            resolution,
            (c, r, p),
            layer,
            (style, block_log2, kept),
        )?;
        skip_marker(&mut s, [0xff, 0x92], 2);
        if let Some(headers) = &mut self.source.headers {
            *headers = s;
        } else {
            let read = self.source.data.len() - s.len();
            self.source.data = &self.source.data[read..];
        }
        for pending in &self.pending {
            let available = self.source.data.len();
            let length = pending.length as usize;
            let truncated = length > available;
            let (data, rest) = self.source.data.split_at(length.min(available));
            self.source.data = rest;
            if pending.kept {
                self.packets.chunks.push(Chunk {
                    data,
                    passes: pending.passes,
                    continues: pending.continues,
                    truncated,
                    next: 0,
                });
                let index = u32::try_from(self.packets.chunks.len()).map_err(|_| Limit)?;
                let block = &mut self.packets.blocks[pending.block as usize];
                if block.last == 0 {
                    block.first = index;
                } else {
                    self.packets.chunks[block.last as usize - 1].next = index;
                }
                block.last = index;
            }
            if truncated {
                // Nothing tells which packet the next tile part starts with.
                return Err(Malformed);
            }
        }
        Ok(())
    }
}

struct HeaderReader<'s> {
    blocks: &'s mut Vec<Block>,
    pending: &'s mut Vec<Pending>,
    budget: &'s mut Budget,
    grid_bytes: &'s mut usize,
}
impl HeaderReader<'_> {
    fn header(
        &mut self,
        s: &mut &[u8],
        resolution: &mut Resolution,
        (c, r, p): (usize, usize, usize),
        layer: u16,
        (style, block_log2, kept): (u8, (u8, u8), bool),
    ) -> Result<(), Error> {
        let mut bits = HeaderBits {
            s,
            byte: 0,
            left: 0,
        };
        if !bits.bit()? {
            bits.finish();
            return Ok(());
        }
        if resolution.precincts[p].grids.is_empty() {
            resolution.precincts[p].grids = self.grids(resolution, p, block_log2)?;
        }
        let bands = resolution.bands;
        let grids = resolution.precincts[p].grids.iter_mut();
        for (b, (grid, band)) in grids.zip(&bands).enumerate() {
            let count = grid.w as usize * grid.h as usize;
            if count == 0 {
                continue;
            }
            let mut y = 0;
            while y < grid.h {
                let row = y;
                y += 1;
                let mut x = 0;
                while x < grid.w {
                    let visits = &mut self.budget.block_visits;
                    *visits = visits.checked_sub(1).ok_or(Limit)?;
                    let at = row as usize * grid.w as usize + x as usize;
                    let column = x;
                    x += 1;
                    let included = if grid.blocks.get(at).is_some_and(|&b| b != 0) {
                        bits.bit()?
                    } else {
                        match grid.included.read(&mut bits, column, row, layer + 1)? {
                            Ok(_) => true,
                            Err(side) => {
                                // Skip the rest of the square in this row,
                                // or its rows if it fills them.
                                x = (column | (side - 1)) + 1;
                                if side >= grid.w {
                                    y = (row | (side - 1)) + 1;
                                }
                                false
                            }
                        }
                    };
                    if !included {
                        continue;
                    }
                    if grid.blocks.is_empty() {
                        grid.blocks = vec![0; count];
                    }
                    if grid.blocks[at] == 0 {
                        // The first inclusion comes with the empty planes.
                        let zero = grid.zero_planes.read(&mut bits, column, row, KNOWN - 1)?;
                        let zero = zero.map_err(|_| Malformed)?;
                        let mut block = Self::block(grid, band, (column, row));
                        block.planes = band.planes.saturating_sub(zero.min(255) as u8);
                        block.component = c as u16;
                        block.resolution = r as u8;
                        block.band = b as u8;
                        self.blocks.push(block);
                        grid.blocks[at] = u32::try_from(self.blocks.len()).map_err(|_| Limit)?;
                    }
                    self.passes(&mut bits, grid.blocks[at] - 1, style, kept)?;
                }
            }
        }
        bits.finish();
        Ok(())
    }

    /// Read the pass count and lengths that a packet adds to one block.
    fn passes(
        &mut self,
        bits: &mut HeaderBits<'_, '_>,
        index: u32,
        style: u8,
        kept: bool,
    ) -> Result<(), Error> {
        let block = &mut self.blocks[index as usize];
        let mut left = bits.passes()?;
        while bits.bit()? {
            block.length_bits += 1;
            if block.length_bits > MAX_LENGTH_BITS {
                return Err(Malformed);
            }
        }
        while left > 0 {
            let continues = block.segment_room > 0;
            if !continues {
                block.segment_room = segment_passes(style, block.passes);
            }
            let passes = left.min(u16::from(block.segment_room)) as u8;
            let length_bits = block.length_bits + passes.ilog2() as u8;
            if length_bits > MAX_LENGTH_BITS {
                return Err(Malformed);
            }
            self.pending.push(Pending {
                block: index,
                passes,
                continues,
                length: bits.bits(length_bits)?,
                kept,
            });
            if segment_passes(style, block.passes) != u8::MAX {
                block.segment_room -= passes;
            }
            block.passes = block.passes.saturating_add(passes.into());
            left -= u16::from(passes);
        }
        Ok(())
    }

    fn block(grid: &Grid, band: &Band, (x, y): (u32, u32)) -> Block {
        let rect = band.rect;
        let span = |i: u32, log2: u8, low: u32, high: u32| {
            let start = u64::from(i) << log2;
            let end = start + (1 << log2);
            (start.max(low.into()) as u32, end.min(high.into()) as u32)
        };
        let (x0, x1) = span(grid.x0 + x, grid.block_log2.0, rect.x0, rect.x1);
        let (y0, y1) = span(grid.y0 + y, grid.block_log2.1, rect.y0, rect.y1);
        debug_assert!(x0 < x1 && y0 < y1);
        Block {
            x: x0 - rect.x0,
            y: y0 - rect.y0,
            w: (x1 - x0) as u16,
            h: (y1 - y0) as u16,
            component: 0,
            resolution: 0,
            band: 0,
            planes: 0,
            length_bits: 3,
            segment_room: 0,
            passes: 0,
            first: 0,
            last: 0,
        }
    }

    /// Lay out the code-blocks of a precinct.
    fn grids(
        &mut self,
        resolution: &Resolution,
        p: usize,
        block_log2: (u8, u8),
    ) -> Result<Vec<Grid>, Error> {
        let wide = resolution.precincts_wide as usize;
        let (px, py) = resolution.precinct_log2;
        let mut grids = Vec::with_capacity(resolution.band_count);
        for band in resolution.bands() {
            // Precincts and blocks are aligned to the origin of the band grid.
            let halved = u8::from(band.kind != 0);
            let span = |i: usize, low: u32, band_low: u32, band_high: u32, log2: u8, block: u8| {
                let log2 = log2 - halved;
                let start = (u64::from(low >> (log2 + halved)) + i as u64) << log2;
                let end = (start + (1 << log2)).min(band_high.into());
                let start = start.max(band_low.into());
                if start >= end {
                    return (0, 0);
                }
                let first = start >> block;
                let last = end.div_ceil(1 << block);
                (first as u32, (last - first) as u32)
            };
            let rect = band.rect;
            let block_log2 = (block_log2.0.min(px - halved), block_log2.1.min(py - halved));
            let (x0, w) = span(
                p % wide,
                resolution.rect.x0,
                rect.x0,
                rect.x1,
                px,
                block_log2.0,
            );
            let (y0, h) = span(
                p / wide,
                resolution.rect.y0,
                rect.y0,
                rect.y1,
                py,
                block_log2.1,
            );
            let (w, h) = if w == 0 || h == 0 { (0, 0) } else { (w, h) };
            // Two trees and an index entry for each block.
            let bytes = TagTree::len(w, h).saturating_mul(4 + 4);
            *self.grid_bytes = self.grid_bytes.saturating_add(bytes);
            if *self.grid_bytes > MAX_GRID_BYTES {
                return Err(Limit);
            }
            grids.push(Grid {
                x0,
                y0,
                w,
                h,
                block_log2,
                included: TagTree::new(w, h),
                zero_planes: TagTree::new(w, h),
                blocks: Vec::new(),
            });
        }
        Ok(grids)
    }
}
