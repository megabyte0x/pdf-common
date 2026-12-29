//! Markers of a codestream (T.800, Annex A), read tolerantly.
//!
//! The main header has to make sense. Later damage only loses tile parts.
use crate::Error::{self, Limit, Malformed};
use std::{borrow::Cow, ops::Range, sync::Arc};

const SOC: u16 = 0xff4f;
const SOT: u16 = 0xff90;
const SOD: u16 = 0xff93;
const EOC: u16 = 0xffd9;
const SIZ: u16 = 0xff51;
const COD: u16 = 0xff52;
const COC: u16 = 0xff53;
const RGN: u16 = 0xff5e;
const QCD: u16 = 0xff5c;
const QCC: u16 = 0xff5d;
const POC: u16 = 0xff5f;
const PPM: u16 = 0xff60;
const PPT: u16 = 0xff61;

pub(crate) const MAX_LEVELS: usize = 32;
const MAX_COMPONENTS: usize = 16_384;
const MAX_TILE_PARTS: usize = 1 << 20;
const MAX_BIT_DEPTH: u8 = 38;
/// Log2 of the longest code-block side and of the most samples in a block.
const MAX_BLOCK_SIDE_LOG2: u8 = 10;
const MAX_BLOCK_AREA_LOG2: u8 = 12;
const SOT_BYTES: usize = 12;
/// Largest precinct exponent, which means "no precincts".
const WHOLE_PRECINCT: u8 = 15;

/// Read big-endian fields off the front of a slice.
pub(crate) fn be<'a>(s: &mut &'a [u8], n: usize) -> Result<&'a [u8], Error> {
    let (field, rest) = s.split_at_checked(n).ok_or(Malformed)?;
    *s = rest;
    Ok(field)
}
pub(crate) fn be8(s: &mut &[u8]) -> Result<u8, Error> {
    Ok(be(s, 1)?[0])
}
pub(crate) fn be16(s: &mut &[u8]) -> Result<u16, Error> {
    let b = be(s, 2)?;
    Ok(u16::from_be_bytes([b[0], b[1]]))
}
pub(crate) fn be32(s: &mut &[u8]) -> Result<u32, Error> {
    let b = be(s, 4)?;
    Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// Half-open rectangle on some grid.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Rect {
    pub(crate) x0: u32,
    pub(crate) y0: u32,
    pub(crate) x1: u32,
    pub(crate) y1: u32,
}
impl Rect {
    pub(crate) fn w(self) -> usize {
        self.x1.saturating_sub(self.x0) as usize
    }
    pub(crate) fn h(self) -> usize {
        self.y1.saturating_sub(self.y0) as usize
    }
    pub(crate) fn is_empty(self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }
    fn map(self, f: impl Fn(u32) -> u32, g: impl Fn(u32) -> u32) -> Self {
        Self {
            x0: f(self.x0),
            y0: g(self.y0),
            x1: f(self.x1),
            y1: g(self.y1),
        }
    }
    /// The samples whose positions survive subsampling.
    pub(crate) fn subsample(self, dx: u8, dy: u8) -> Self {
        self.map(|x| x.div_ceil(dx.into()), |y| y.div_ceil(dy.into()))
    }
    /// The low band after `levels` decompositions.
    pub(crate) fn reduce(self, levels: u32) -> Self {
        self.map(|x| ceil_shift(x, levels), |y| ceil_shift(y, levels))
    }
    /// One subband of a decomposition of this rectangle.
    pub(crate) fn band(self, high_x: bool, high_y: bool) -> Self {
        let half = |high: bool| move |v: u32| if high { v / 2 } else { v.div_ceil(2) };
        self.map(half(high_x), half(high_y))
    }
}
/// `ceil(v / 2^shift)` for any shift.
pub(crate) fn ceil_shift(v: u32, shift: u32) -> u32 {
    if shift >= 32 {
        u32::from(v > 0)
    } else {
        ((u64::from(v) + (1 << shift) - 1) >> shift) as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ComponentSize {
    pub(crate) bits: u8,
    pub(crate) signed: bool,
    pub(crate) dx: u8,
    pub(crate) dy: u8,
}

#[derive(Clone, Debug)]
pub(crate) struct Size {
    pub(crate) image: Rect,
    tile_origin: (u32, u32),
    pub(crate) tile: (u32, u32),
    pub(crate) components: Vec<ComponentSize>,
}
impl Size {
    fn parse(mut s: &[u8]) -> Result<Self, Error> {
        be16(&mut s)?; // Capabilities.
        let mut fields = [0; 8];
        for f in &mut fields {
            *f = be32(&mut s)?;
        }
        let [x1, y1, x0, y0, tile_w, tile_h, tile_x, tile_y] = fields;
        let image = Rect { x0, y0, x1, y1 };
        if image.is_empty() || tile_w == 0 || tile_h == 0 || tile_x > x0 || tile_y > y0 {
            return Err(Malformed);
        }
        let count = usize::from(be16(&mut s)?);
        if count == 0 || count > MAX_COMPONENTS || s.len() < 3 * count {
            return Err(Malformed);
        }
        let components = s.as_chunks::<3>().0[..count]
            .iter()
            .map(|&[depth, dx, dy]| {
                let bits = (depth & 0x7f) + 1;
                if dx == 0 || dy == 0 || bits > MAX_BIT_DEPTH {
                    return Err(Malformed);
                }
                Ok(ComponentSize {
                    bits,
                    signed: depth & 0x80 != 0,
                    dx,
                    dy,
                })
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            image,
            tile_origin: (tile_x, tile_y),
            tile: (tile_w, tile_h),
            components,
        })
    }

    /// Columns and rows of the tile grid.
    pub(crate) fn grid(&self) -> (u32, u32) {
        (
            (self.image.x1 - self.tile_origin.0).div_ceil(self.tile.0),
            (self.image.y1 - self.tile_origin.1).div_ceil(self.tile.1),
        )
    }

    /// The part of the image in a tile. Empty when the image starts past it.
    pub(crate) fn tile_rect(&self, index: u32) -> Option<Rect> {
        let (columns, rows) = self.grid();
        let (p, q) = (index % columns, index / columns);
        if q >= rows {
            return None;
        }
        let span = |origin: u32, step: u32, i: u32, low: u32, high: u32| {
            let start = u64::from(origin) + u64::from(i) * u64::from(step);
            let end = start + u64::from(step);
            (
                start.max(low.into()).min(high.into()) as u32,
                end.max(low.into()).min(high.into()) as u32,
            )
        };
        let (x0, x1) = span(
            self.tile_origin.0,
            self.tile.0,
            p,
            self.image.x0,
            self.image.x1,
        );
        let (y0, y1) = span(
            self.tile_origin.1,
            self.tile.1,
            q,
            self.image.y0,
            self.image.y1,
        );
        Some(Rect { x0, y0, x1, y1 })
    }
}

/// Coding style of one component.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Coding {
    pub(crate) levels: u8,
    pub(crate) block_w_log2: u8,
    pub(crate) block_h_log2: u8,
    pub(crate) style: u8,
    pub(crate) reversible: bool,
    /// Log2 of the precinct sides of each resolution.
    pub(crate) precincts: [(u8, u8); MAX_LEVELS + 1],
}
impl Coding {
    fn parse(s: &mut &[u8], user_precincts: bool) -> Result<Self, Error> {
        let fields = be(s, 5)?;
        let (levels, block_w_log2, block_h_log2) =
            (fields[0], (fields[1] & 15) + 2, (fields[2] & 15) + 2);
        if usize::from(levels) > MAX_LEVELS
            || block_w_log2 > MAX_BLOCK_SIDE_LOG2
            || block_h_log2 > MAX_BLOCK_SIDE_LOG2
            || block_w_log2 + block_h_log2 > MAX_BLOCK_AREA_LOG2
        {
            return Err(Malformed);
        }
        let mut precincts = [(WHOLE_PRECINCT, WHOLE_PRECINCT); MAX_LEVELS + 1];
        if user_precincts {
            for (r, p) in precincts[..=usize::from(levels)].iter_mut().enumerate() {
                let Ok(v) = be8(s) else { break };
                // Above the lowest resolution a precinct spans both bands.
                let least = u8::from(r > 0);
                *p = ((v & 15).max(least), (v >> 4).max(least));
            }
        }
        Ok(Self {
            levels,
            block_w_log2,
            block_h_log2,
            style: fields[3],
            reversible: fields[4] == 1,
            precincts,
        })
    }
}

/// Quantization of one component.
#[derive(Debug)]
pub(crate) struct Quantization {
    guard: u8,
    derived: bool,
    /// Exponent and mantissa of each band, lowest resolution first.
    steps: Vec<(u8, u16)>,
}
impl Quantization {
    fn parse(mut s: &[u8]) -> Result<Self, Error> {
        const MAX_BANDS: usize = 3 * MAX_LEVELS + 1;
        let style = be8(&mut s)?;
        let kind = style & 31;
        let steps: Vec<_> = if kind == 0 {
            s.iter().take(MAX_BANDS).map(|&v| (v >> 3, 0)).collect()
        } else {
            let steps = s.as_chunks::<2>().0.iter().take(MAX_BANDS);
            steps
                .map(|&v| u16::from_be_bytes(v))
                .map(|v| ((v >> 11) as u8, v & 0x7ff))
                .collect()
        };
        if steps.is_empty() {
            return Err(Malformed);
        }
        Ok(Self {
            guard: style >> 5,
            derived: kind == 1,
            steps,
        })
    }

    /// Magnitude bit planes, exponent and mantissa of a band. Band zero is
    /// the lowest one and three more follow for each resolution.
    pub(crate) fn band(&self, index: usize) -> (u8, u8, u16) {
        let (exponent, mantissa) = if self.derived {
            let (e, m) = self.steps[0];
            let above = index.saturating_sub(1) / 3;
            (e.saturating_sub(above as u8), m)
        } else {
            // A table that is too short repeats its last step.
            self.steps[index.min(self.steps.len() - 1)]
        };
        (
            (self.guard + exponent).saturating_sub(1),
            exponent,
            mantissa,
        )
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ComponentParams {
    pub(crate) coding: Option<Coding>,
    pub(crate) quant: Option<Arc<Quantization>>,
    /// Bits the region of interest was shifted up by.
    pub(crate) roi_shift: u8,
    own_coding: bool,
    own_quant: bool,
}

/// One entry of a progression order change, or the default progression.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Progression {
    pub(crate) order: u8,
    pub(crate) resolutions: (u8, u8),
    pub(crate) components: (u16, u16),
    pub(crate) layers: u16,
}

#[derive(Clone, Debug)]
pub(crate) struct Params {
    pub(crate) order: u8,
    pub(crate) layers: u16,
    pub(crate) transform: bool,
    pub(crate) components: Vec<ComponentParams>,
    pub(crate) changes: Vec<Progression>,
}
impl Params {
    fn new(components: usize) -> Self {
        let component = ComponentParams {
            coding: None,
            quant: None,
            roi_shift: 0,
            own_coding: false,
            own_quant: false,
        };
        Self {
            order: 0,
            layers: 1,
            transform: false,
            components: vec![component; components],
            changes: Vec::new(),
        }
    }

    fn component_index(&self, s: &mut &[u8]) -> Result<usize, Error> {
        if self.components.len() < 257 {
            be8(s).map(usize::from)
        } else {
            be16(s).map(usize::from)
        }
    }

    /// Apply one parameter marker segment. Others are ignored.
    fn apply(&mut self, marker: u16, mut s: &[u8]) -> Result<(), Error> {
        match marker {
            COD => {
                let fields = be(&mut s, 5)?;
                let coding = Coding::parse(&mut s, fields[0] & 1 != 0)?;
                self.order = fields[1];
                self.layers = u16::from_be_bytes([fields[2], fields[3]]).max(1);
                self.transform = fields[4] & 1 != 0;
                for c in self.components.iter_mut().filter(|c| !c.own_coding) {
                    c.coding = Some(coding);
                }
            }
            COC => {
                let index = self.component_index(&mut s)?;
                let style = be8(&mut s)?;
                let coding = Coding::parse(&mut s, style & 1 != 0)?;
                let c = self.components.get_mut(index).ok_or(Malformed)?;
                c.coding = Some(coding);
                c.own_coding = true;
            }
            QCD => {
                let quant = Arc::new(Quantization::parse(s)?);
                for c in self.components.iter_mut().filter(|c| !c.own_quant) {
                    c.quant = Some(quant.clone());
                }
            }
            QCC => {
                let index = self.component_index(&mut s)?;
                let quant = Quantization::parse(s)?;
                let c = self.components.get_mut(index).ok_or(Malformed)?;
                c.quant = Some(Arc::new(quant));
                c.own_quant = true;
            }
            RGN => {
                let index = self.component_index(&mut s)?;
                let style = be8(&mut s)?;
                let shift = be8(&mut s)?;
                let c = self.components.get_mut(index).ok_or(Malformed)?;
                if style == 0 {
                    c.roi_shift = shift;
                }
            }
            POC => {
                let wide = self.components.len() >= 257;
                while !s.is_empty() {
                    let r0 = be8(&mut s)?;
                    let c0 = self.component_index(&mut s)? as u16;
                    let layers = be16(&mut s)?;
                    let r1 = be8(&mut s)?;
                    let c1 = self.component_index(&mut s)? as u16;
                    let order = be8(&mut s)?;
                    // Zero stands for 256 in the narrow form.
                    let c1 = if c1 == 0 && !wide { 256 } else { c1 };
                    self.changes.push(Progression {
                        order,
                        resolutions: (r0, r1),
                        components: (c0, c1),
                        layers,
                    });
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Whether every component can be decoded.
    fn is_complete(&self) -> bool {
        let known = |c: &ComponentParams| c.coding.is_some() && c.quant.is_some();
        self.components.iter().all(known)
    }
}

/// Take the marker segment at the front: its marker and contents.
fn segment<'a>(s: &mut &'a [u8]) -> Result<(u16, &'a [u8]), Error> {
    let marker = be16(s)?;
    if matches!(marker, 0xff30..=0xff3f) {
        return Ok((marker, &[]));
    }
    if marker < 0xff00 {
        return Err(Malformed);
    }
    let n = usize::from(be16(s)?).checked_sub(2).ok_or(Malformed)?;
    let n = n.min(s.len());
    Ok((marker, be(s, n)?))
}

fn peek(s: &[u8]) -> Option<u16> {
    s.first_chunk().map(|&b| u16::from_be_bytes(b))
}

/// Offset of the next start-of-tile marker, or of the end marker if it comes
/// first. Coded data holds neither.
fn next_tile_part(s: &[u8]) -> Option<usize> {
    let mut from = 0;
    while let Some(i) = s[from..].iter().position(|&b| b == 0xff) {
        let at = from + i;
        match s.get(at + 1..) {
            Some([0x90, 0, 10, ..] | [0xd9, ..]) => return Some(at),
            _ => from = at + 1,
        }
    }
    None
}

pub(crate) struct Header<'a> {
    pub(crate) size: Size,
    pub(crate) params: Params,
    /// Packed packet headers of the whole image, by index.
    packed: Vec<(u8, &'a [u8])>,
    /// Everything from the first tile part on.
    rest: &'a [u8],
}

/// Read the main header.
pub(crate) fn header(mut s: &[u8]) -> Result<Header<'_>, Error> {
    if be16(&mut s)? != SOC {
        return Err(Malformed);
    }
    let mut found: Option<(Size, Params)> = None;
    let mut packed = Vec::new();
    while !matches!(peek(s), Some(SOT | EOC) | None) {
        let before = s;
        let Ok((marker, body)) = segment(&mut s) else {
            // Skip garbage up to the first tile part.
            s = &before[next_tile_part(before).ok_or(Malformed)?..];
            break;
        };
        match (marker, &mut found) {
            (SIZ, None) => {
                let size = Size::parse(body)?;
                let params = Params::new(size.components.len());
                found = Some((size, params));
            }
            (PPM, _) => {
                if let Some((&index, data)) = body.split_first() {
                    packed.push((index, data));
                }
            }
            // Parameters before the size cannot be interpreted. Damage in one
            // of them leaves the values that were there.
            (_, Some((_, params))) => {
                let _ = params.apply(marker, body);
            }
            _ => {}
        }
    }
    let (size, params) = found.ok_or(Malformed)?;
    Ok(Header {
        size,
        params,
        packed,
        rest: s,
    })
}

pub(crate) struct TilePart<'a> {
    tile: u32,
    /// Marker segments between the start of the tile part and its data.
    header: &'a [u8],
    data: &'a [u8],
    /// This part's packet headers within the packed headers of the image.
    packed: Range<usize>,
}

/// Every tile part, grouped by tile.
pub(crate) struct TileParts<'a> {
    parts: Vec<TilePart<'a>>,
    packed: Vec<u8>,
    /// Whether the end marker was where it should be.
    pub(crate) complete: bool,
}

/// One tile's own parameters and data.
pub(crate) struct Tile<'a, 'h> {
    pub(crate) index: u32,
    pub(crate) params: Cow<'h, Params>,
    pub(crate) data: Vec<&'a [u8]>,
    /// Packet headers, when they are not in front of the packets.
    pub(crate) packed: Option<Vec<u8>>,
}

impl<'a> TileParts<'a> {
    pub(crate) fn parse(header: &Header<'a>) -> Result<Self, Error> {
        let mut parts = Vec::new();
        let mut complete = true;
        let mut s = header.rest;
        loop {
            match peek(s) {
                Some(SOT) if s.len() >= SOT_BYTES => {}
                Some(EOC) => break,
                _ => {
                    complete = false;
                    match next_tile_part(s) {
                        Some(at) if peek(&s[at..]) == Some(SOT) && s.len() - at >= SOT_BYTES => {
                            s = &s[at..];
                        }
                        _ => break,
                    }
                }
            }
            if parts.len() == MAX_TILE_PARTS {
                return Err(Limit);
            }
            let (part, rest) = Self::part(s);
            if let Some(part) = part {
                parts.push(part);
            }
            debug_assert!(rest.len() < s.len());
            s = rest;
        }
        let mut packed = Vec::new();
        if !header.packed.is_empty() {
            let mut segments = header.packed.clone();
            segments.sort_by_key(|&(index, _)| index);
            for (_, data) in segments {
                packed.extend_from_slice(data);
            }
            // Each tile part has a length and that many bytes of headers.
            let mut at = 0;
            for part in &mut parts {
                let mut left = &packed[at..];
                let Ok(n) = be32(&mut left) else { break };
                let start = at + 4;
                at = start + left.len().min(n as usize);
                part.packed = start..at;
            }
        }
        // Tile parts of one tile keep their order.
        parts.sort_by_key(|p| p.tile);
        Ok(Self {
            parts,
            packed,
            complete,
        })
    }

    /// Split the tile part at the front from what follows it.
    fn part(s: &'a [u8]) -> (Option<TilePart<'a>>, &'a [u8]) {
        let tile = u32::from(u16::from_be_bytes([s[4], s[5]]));
        let length = u32::from_be_bytes([s[6], s[7], s[8], s[9]]) as usize;
        let header = &s[SOT_BYTES..];
        let mut cursor = header;
        let found = loop {
            match peek(cursor) {
                Some(SOD) => break true,
                Some(SOT | EOC) | None => break false,
                _ => {
                    if segment(&mut cursor).is_err() {
                        break false;
                    }
                }
            }
        };
        if !found {
            let from = next_tile_part(header).map_or(s.len(), |at| at + SOT_BYTES);
            return (None, &s[from..]);
        }
        let header = &header[..header.len() - cursor.len()];
        let start = s.len() - cursor.len() + 2;
        let end = match s.get(length..) {
            Some(rest) if length >= start && matches!(peek(rest), Some(SOT | EOC)) => length,
            // The last length may be absent, wrong or cut short.
            _ => next_tile_part(&s[start..]).map_or(s.len(), |at| start + at),
        };
        let part = TilePart {
            tile,
            header,
            data: &s[start..end],
            packed: 0..0,
        };
        (Some(part), &s[end..])
    }

    /// The tile parts of each tile that has any.
    pub(crate) fn groups(&self) -> impl Iterator<Item = &[TilePart<'a>]> {
        self.parts.chunk_by(|a, b| a.tile == b.tile)
    }

    pub(crate) fn data_bytes(&self) -> usize {
        self.parts.iter().map(|p| p.data.len()).sum()
    }

    /// Gather one tile, unless it lacks parameters.
    pub(crate) fn tile<'h>(
        &self,
        header: &'h Header<'a>,
        parts: &[TilePart<'a>],
    ) -> Option<Tile<'a, 'h>> {
        let mut params = Cow::Borrowed(&header.params);
        let mut packed_segments = Vec::new();
        let mut own_changes = false;
        for part in parts {
            let mut s = part.header;
            while let Ok((marker, body)) = segment(&mut s) {
                match marker {
                    PPT => {
                        if let Some((&index, data)) = body.split_first() {
                            packed_segments.push((index, data));
                        }
                    }
                    COD | COC | QCD | QCC | RGN | POC => {
                        if matches!(params, Cow::Borrowed(_)) {
                            // Any tile marker beats every main one.
                            for c in &mut params.to_mut().components {
                                c.own_coding = false;
                                c.own_quant = false;
                            }
                        }
                        let params = params.to_mut();
                        if marker == POC && !own_changes {
                            own_changes = true;
                            params.changes.clear();
                        }
                        // As in the main header, damage changes nothing.
                        let _ = params.apply(marker, body);
                    }
                    _ => {}
                }
            }
        }
        if !params.is_complete() {
            return None;
        }
        let packed = if !packed_segments.is_empty() {
            packed_segments.sort_by_key(|&(index, _)| index);
            let mut packed = Vec::new();
            for (_, data) in packed_segments {
                packed.extend_from_slice(data);
            }
            Some(packed)
        } else if !header.packed.is_empty() {
            let mut packed = Vec::new();
            for part in parts {
                packed.extend_from_slice(&self.packed[part.packed.clone()]);
            }
            Some(packed)
        } else {
            None
        };
        Some(Tile {
            index: parts.first()?.tile,
            params,
            data: parts.iter().map(|p| p.data).collect(),
            packed,
        })
    }
}
