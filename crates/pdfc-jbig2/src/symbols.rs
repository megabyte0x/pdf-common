mod huffman;
use super::{
    Error, Segment, Size, Work,
    arithmetic::{Decoder, Integer},
    buffer,
    generic::Template,
    refinement::Refinement,
    short, word,
};
use huffman::{Bits, Codes};

const MAX_SYMBOLS: usize = 65536;
const MAX_INSTANCES: usize = 1 << 20;
const INITIAL_BATCH: usize = 256;

type GenericModel = (u8, [(i32, i32); 16]);
type RefinementModel = (bool, [(i64, i64); 4], [(i64, i64); 9]);

pub(super) struct Glyph {
    pub(super) size: Size,
    pub(super) pixels: Vec<u8>,
}
struct Dictionary {
    number: u32,
    exports: Vec<usize>,
    retained: Option<Contexts>,
}
struct Contexts {
    generic_model: GenericModel,
    refinement_model: Option<RefinementModel>,
    generic: Vec<u8>,
    refinement: Vec<u8>,
}
#[derive(Default)]
pub(super) struct Store {
    dictionaries: Vec<Dictionary>,
    glyphs: Vec<Glyph>,
}

impl Store {
    fn inputs(&self, seg: &Segment<'_>, work: &mut Work) -> Result<Vec<usize>, Error> {
        let mut ids = Vec::new();
        work.charge(seg.refs.len() * 4)?;
        for &number in &seg.refs {
            let index = self
                .dictionaries
                .binary_search_by_key(&number, |d| d.number)
                .map_err(|_| Error::Malformed)?;
            let exports = &self.dictionaries[index].exports;
            if ids.len() + exports.len() > MAX_SYMBOLS {
                return Err(Error::Limit);
            }
            work.charge(exports.len() * size_of::<usize>())?;
            ids.try_reserve(exports.len()).map_err(|_| Error::Limit)?;
            ids.extend_from_slice(exports);
        }
        Ok(ids)
    }
    pub(super) fn dictionary(&mut self, seg: &Segment<'_>, work: &mut Work) -> Result<(), Error> {
        let mut data = seg.body;
        let flags = short(&mut data)?;
        if (flags & 1 == 1 && flags & !0x15 != 0) || (flags & 1 == 0 && flags & !0x1f02 != 0) {
            return Err(Error::Unsupported);
        }
        let template = if flags & 1 == 1 {
            None
        } else {
            Some(Template::read(&mut data, ((flags >> 10) & 3) as u8, work)?)
        };
        let refinement = if flags & 2 != 0 {
            Some(Refinement::read(&mut data, flags & 4096 != 0, work)?)
        } else {
            None
        };
        let exported = word(&mut data)? as usize;
        let new = word(&mut data)? as usize;
        let mut ids = self.inputs(seg, work)?;
        if new > MAX_SYMBOLS - ids.len() || new > MAX_SYMBOLS - self.glyphs.len() {
            return Err(Error::Limit);
        }
        if exported > ids.len() + new {
            return Err(Error::Malformed);
        }
        if new > 0 && data.is_empty() {
            return Err(Error::Malformed);
        }
        work.charge(
            new * (size_of::<Glyph>() + size_of::<usize>()) + exported * size_of::<usize>(),
        )?;
        let initial = new.min(INITIAL_BATCH);
        self.glyphs.try_reserve(initial).map_err(|_| Error::Limit)?;
        ids.try_reserve(initial).map_err(|_| Error::Limit)?;
        let end = ids.len() + new;
        let mut retained = None;
        let exports = if let Some(mut template) = template {
            work.charge(3 * 512)?;
            let mut d = Decoder::new(data)?;
            let mut dh = Integer::new();
            let mut dw = Integer::new();

            let mut aggregate = if let Some(r) = refinement {
                work.charge(512)?;
                Some((Integer::new(), Text::new(end, Some(r), work)?))
            } else {
                None
            };
            let generic_model = template.model();
            let refinement_model = aggregate
                .as_ref()
                .and_then(|(_, text)| text.refinement.as_ref())
                .map(Refinement::model);
            if flags & 256 != 0 {
                let id = *seg.refs.last().ok_or(Error::Malformed)?;
                let previous = self
                    .dictionaries
                    .iter()
                    .find(|dict| dict.number == id)
                    .and_then(|dict| dict.retained.as_ref())
                    .filter(|ctx| {
                        ctx.generic_model == generic_model
                            && (refinement_model.is_none()
                                || ctx.refinement_model == refinement_model)
                    })
                    .ok_or(Error::Malformed)?;
                template.states.copy_from_slice(&previous.generic);
                if let Some(r) = aggregate
                    .as_mut()
                    .and_then(|(_, text)| text.refinement.as_mut())
                {
                    r.states.copy_from_slice(&previous.refinement);
                }
            }
            let mut height = 0;
            while ids.len() < end {
                height = dimension(height, dh.required(&mut d)?)?;
                let start = ids.len();
                let mut width = 0;
                while let Some(delta) = dw.read(&mut d)? {
                    if ids.len() == end {
                        return Err(Error::Malformed);
                    }
                    width = dimension(width, delta)?;
                    let size = Size { width, height };
                    if (width * height) as usize > super::MAX_PIXELS {
                        return Err(Error::Limit);
                    }
                    work.bitmap(size)?;
                    let pixels = if let Some((instances, text)) = &mut aggregate {
                        let count = usize::try_from(instances.required(&mut d)?)
                            .map_err(|_| Error::Malformed)?;
                        match count {
                            0 => return Err(Error::Malformed),
                            1 => {
                                let base = text.symbol(&mut d, &ids, &self.glyphs)?;
                                let dx = i64::from(text.dx.required(&mut d)?);
                                let dy = i64::from(text.dy.required(&mut d)?);
                                text.refinement.as_mut().ok_or(Error::Malformed)?.bitmap(
                                    &mut d,
                                    size,
                                    base,
                                    (dx, dy),
                                )?
                            }
                            _ => Source::Arithmetic(text, &mut d).render(
                                Layout {
                                    flags: 18,
                                    count,
                                    size,
                                    ids: &ids,
                                    glyphs: &self.glyphs,
                                },
                                work,
                            )?,
                        }
                    } else {
                        template.bitmap(&mut d, size, false)?
                    };
                    ids.try_reserve(1).map_err(|_| Error::Limit)?;
                    self.glyphs.try_reserve(1).map_err(|_| Error::Limit)?;
                    ids.push(self.glyphs.len());
                    self.glyphs.push(Glyph { size, pixels });
                }
                if ids.len() == start {
                    return Err(Error::Malformed);
                }
            }
            let mut runs = Integer::new();
            let exports = export_runs(&ids, exported, || {
                usize::try_from(runs.required(&mut d)?).map_err(|_| Error::Malformed)
            })?;
            d.finish()?;
            if flags & 512 != 0 {
                retained = Some(Contexts {
                    generic_model,
                    refinement_model,
                    generic: template.states,
                    refinement: aggregate
                        .and_then(|(_, text)| text.refinement)
                        .map_or_else(Vec::new, |r| r.states),
                });
            }
            exports
        } else {
            let mut bits = Bits::new(data);
            bits.glyphs(flags, &mut ids, end, &mut self.glyphs, work)?;
            let exports = export_runs(&ids, exported, || bits.unsigned())?;
            bits.finish()?;
            exports
        };

        self.dictionaries.try_reserve(1).map_err(|_| Error::Limit)?;
        self.dictionaries.push(Dictionary {
            number: seg.number,
            exports,
            retained,
        });
        Ok(())
    }

    pub(super) fn text(
        &self,
        seg: &Segment<'_>,
        mut data: &[u8],
        size: Size,
        work: &mut Work,
    ) -> Result<Vec<u8>, Error> {
        let flags = short(&mut data)?;
        if flags & 1 != 0 && (flags & 2 != 0 || short(&mut data)? != 0) {
            return Err(Error::Unsupported);
        }
        let refinement = if flags & 2 != 0 {
            Some(Refinement::read(&mut data, flags & 32768 != 0, work)?)
        } else {
            None
        };
        let count = word(&mut data)? as usize;
        let ids = self.inputs(seg, work)?;
        let layout = Layout {
            flags,
            count,
            size,
            ids: &ids,
            glyphs: &self.glyphs,
        };
        if flags & 1 != 0 {
            let mut bits = Bits::new(data);
            let codes = Codes::symbols(&mut bits, ids.len(), work)?;
            let out = Source::Huffman(&mut bits, &codes).render(layout, work)?;
            bits.finish()?;
            return Ok(out);
        }
        let mut text = Text::new(ids.len(), refinement, work)?;
        let mut d = Decoder::new(data)?;
        let out = Source::Arithmetic(&mut text, &mut d).render(layout, work)?;
        d.finish()?;
        Ok(out)
    }
}

#[derive(Clone, Copy)]
struct Layout<'a> {
    flags: u16,
    count: usize,
    size: Size,
    ids: &'a [usize],
    glyphs: &'a [Glyph],
}
struct Text {
    iaid: Vec<u8>,
    dt: Integer,
    fs: Integer,
    ds: Integer,
    it: Integer,
    ri: Integer,
    dw: Integer,
    dh: Integer,
    dx: Integer,
    dy: Integer,
    refinement: Option<Refinement>,
}
impl Text {
    fn new(symbols: usize, refinement: Option<Refinement>, work: &mut Work) -> Result<Self, Error> {
        let limit = symbols.next_power_of_two();
        work.charge(limit + 512 * if refinement.is_some() { 9 } else { 4 })?;
        Ok(Self {
            iaid: buffer(limit)?,
            dt: Integer::new(),
            fs: Integer::new(),
            ds: Integer::new(),
            it: Integer::new(),
            ri: Integer::new(),
            dw: Integer::new(),
            dh: Integer::new(),
            dx: Integer::new(),
            dy: Integer::new(),
            refinement,
        })
    }
    fn symbol<'a>(
        &mut self,
        d: &mut Decoder<'_>,
        ids: &[usize],
        glyphs: &'a [Glyph],
    ) -> Result<&'a Glyph, Error> {
        let mut code = 1;
        let limit = self.iaid.len();
        while code < limit {
            code = code * 2 + usize::from(d.bit(&mut self.iaid[code]));
        }
        Ok(&glyphs[*ids.get(code - limit).ok_or(Error::Malformed)?])
    }
    fn refine(
        &mut self,
        d: &mut Decoder<'_>,
        base: &Glyph,
        work: &mut Work,
    ) -> Result<Option<Glyph>, Error> {
        let Some(r) = &mut self.refinement else {
            return Ok(None);
        };
        match self.ri.required(d)? {
            0 => return Ok(None),
            1 => {}
            _ => return Err(Error::Malformed),
        }
        let dw = self.dw.required(d)?;
        let dh = self.dh.required(d)?;
        let size = Size {
            width: dimension(base.size.width, dw)?,
            height: dimension(base.size.height, dh)?,
        };
        if (size.width * size.height) as usize > super::MAX_PIXELS {
            return Err(Error::Limit);
        }
        let dx = i64::from(dw >> 1) + i64::from(self.dx.required(d)?);
        let dy = i64::from(dh >> 1) + i64::from(self.dy.required(d)?);
        work.bitmap(size)?;
        let pixels = r.bitmap(d, size, base, (dx, dy))?;
        Ok(Some(Glyph { size, pixels }))
    }
}
enum Source<'a, 'b> {
    Arithmetic(&'a mut Text, &'a mut Decoder<'b>),
    Huffman(&'a mut Bits<'b>, &'a Codes),
}
impl Source<'_, '_> {
    fn dt(&mut self) -> Result<i32, Error> {
        match self {
            Self::Arithmetic(text, d) => text.dt.required(d),
            Self::Huffman(b, _) => b.value(huffman::DT)?.ok_or(Error::Malformed),
        }
    }
    fn render(&mut self, layout: Layout<'_>, work: &mut Work) -> Result<Vec<u8>, Error> {
        let Layout {
            flags,
            count,
            size,
            ids,
            glyphs,
        } = layout;
        if count > MAX_INSTANCES {
            return Err(Error::Limit);
        }
        work.charge(count)?;
        let strips = 1i64 << ((flags >> 2) & 3);
        let right = flags & 32 != 0;
        let bottom = flags & 16 == 0;
        let transpose = flags & 64 != 0;
        let op = (flags >> 7) & 3;
        let offset = i64::from(((flags << 1) as i16) >> 11);
        let mut out = buffer(size.bytes())?;
        if flags & 512 != 0 {
            out.fill(255);
            for row in out.chunks_exact_mut(size.stride()) {
                row[size.stride() - 1] &= 255 << ((8 - size.width % 8) % 8);
            }
        }
        let mut t = -i64::from(self.dt()?) * strips;
        let mut first = 0i64;
        let mut placed = 0;
        while placed < count {
            t += i64::from(self.dt()?) * strips;
            first += i64::from(match self {
                Self::Arithmetic(text, d) => text.fs.required(d)?,
                Self::Huffman(b, _) => b.value(huffman::FS)?.ok_or(Error::Malformed)?,
            });
            let mut s = first;
            loop {
                if placed == count {
                    return Err(Error::Malformed);
                }
                let within = if strips == 1 {
                    0
                } else {
                    i64::from(match self {
                        Self::Arithmetic(text, d) => text.it.required(d)?,
                        Self::Huffman(b, _) => b.take(((flags >> 2) & 3) as u8)? as i32,
                    })
                };
                if !(0..strips).contains(&within) {
                    return Err(Error::Malformed);
                }
                let (base, refined) = match self {
                    Self::Arithmetic(text, d) => {
                        let base = text.symbol(d, ids, glyphs)?;
                        (base, text.refine(d, base, work)?)
                    }
                    Self::Huffman(b, codes) => (
                        &glyphs[*ids.get(codes.read(b)?).ok_or(Error::Malformed)?],
                        None,
                    ),
                };
                let glyph = refined.as_ref().unwrap_or(base);
                work.bitmap(glyph.size)?;
                let w = i64::from(glyph.size.width) - 1;
                let h = i64::from(glyph.size.height) - 1;
                let (x, y) = if transpose {
                    (t + within - i64::from(right) * w, s)
                } else {
                    (s, t + within - i64::from(bottom) * h)
                };
                glyph.paint(&mut out, size, x, y, op);
                s += if transpose { h } else { w };
                placed += 1;
                let Some(delta) = (match self {
                    Self::Arithmetic(text, d) => text.ds.read(d)?,
                    Self::Huffman(b, _) => b.value(huffman::DS)?,
                }) else {
                    break;
                };
                s += i64::from(delta) + offset;
            }
        }
        Ok(out)
    }
}

fn dimension(last: u32, delta: i32) -> Result<u32, Error> {
    let n = last
        .checked_add_signed(delta)
        .filter(|&v| v != 0)
        .ok_or(Error::Malformed)?;
    if n > super::MAX_SIDE {
        return Err(Error::Limit);
    }
    Ok(n)
}

impl Glyph {
    /// Combines the glyph with a region at a signed position, clipped.
    fn paint(&self, out: &mut [u8], size: Size, x: i64, y: i64, op: u16) {
        match op {
            0 => self.combine(out, size, (x, y), |old, new| old | new),
            1 => self.combine(out, size, (x, y), |old, new| old & new),
            2 => self.combine(out, size, (x, y), |old, new| old ^ new),
            _ => self.combine(out, size, (x, y), |old, new| !(old ^ new)),
        }
    }

    #[inline]
    fn combine(&self, out: &mut [u8], size: Size, (x, y): (i64, i64), op: impl Fn(u8, u8) -> u8) {
        let left = x.max(0);
        let right = (x + i64::from(self.size.width)).min(i64::from(size.width));
        let top = y.max(0);
        let bottom = (y + i64::from(self.size.height)).min(i64::from(size.height));
        if left >= right || top >= bottom {
            return;
        }
        let first = left as usize / 8;
        let last = (right as usize - 1) / 8;
        let first_mask = 0xff_u8 >> (left % 8);
        let last_mask = 0xff_u8 << (7 - (right - 1) % 8);
        // Glyph pixel under the first target byte. It is negative when the
        // glyph starts inside that byte.
        let start = first as i64 * 8 - x;
        let shift = start.rem_euclid(8) as u32;
        let skipped = start.div_euclid(8);
        debug_assert!(skipped >= -1);
        let targets = out.chunks_exact_mut(size.stride()).skip(top as usize);
        let sources = self.pixels.chunks_exact(self.size.stride());
        let rows = targets.zip(sources.skip((top - y) as usize));
        for (target, source) in rows.take((bottom - top) as usize) {
            let byte = |index: i64| {
                let index = usize::try_from(index).ok();
                index
                    .and_then(|i| source.get(i))
                    .map_or(0, |&b| u32::from(b))
            };
            let mut bits = byte(skipped);
            for (index, old) in target[first..=last].iter_mut().enumerate() {
                bits = (bits << 8) | byte(skipped + 1 + index as i64);
                let new = op(*old, (bits << shift >> 8) as u8);
                let mut mask = 0xff;
                if index == 0 {
                    mask &= first_mask;
                }
                if index == last - first {
                    mask &= last_mask;
                }
                *old = (*old & !mask) | (new & mask);
            }
        }
    }
}

fn export_runs(
    ids: &[usize],
    exported: usize,
    mut next: impl FnMut() -> Result<usize, Error>,
) -> Result<Vec<usize>, Error> {
    let mut exports = Vec::new();
    exports
        .try_reserve(exported.min(INITIAL_BATCH))
        .map_err(|_| Error::Limit)?;
    let mut pos = 0;
    let mut include = false;
    while pos < ids.len() {
        let n = next()?;
        if (n == 0 && (pos != 0 || include)) || n > ids.len() - pos {
            return Err(Error::Malformed);
        }
        if include {
            if n > exported - exports.len() {
                return Err(Error::Malformed);
            }
            exports.try_reserve(n).map_err(|_| Error::Limit)?;
            exports.extend_from_slice(&ids[pos..pos + n]);
        }
        pos += n;
        include = !include;
    }
    if exports.len() != exported {
        return Err(Error::Malformed);
    }
    Ok(exports)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(row: &[u8], x: usize) -> bool {
        row[x / 8] & (128 >> (x % 8)) != 0
    }

    #[test]
    fn painting_matches_pixels_at_every_clip() {
        let region = Size {
            width: 21,
            height: 5,
        };
        let background: Vec<u8> = (0..15_u8).map(|i| i.wrapping_mul(73) ^ 0x5a).collect();
        for width in [1_u32, 7, 8, 9, 16, 19, 33] {
            let size = Size { width, height: 3 };
            let pixels = (0..size.bytes())
                .map(|i| (i as u8).wrapping_mul(151) ^ 0xc6)
                .collect();
            let glyph = Glyph { size, pixels };
            for op in 0..4 {
                for y in -4..=6 {
                    for x in -35..=23 {
                        let mut actual = background.clone();
                        glyph.paint(&mut actual, region, x, y, op);
                        for (row, (new, old)) in
                            actual.chunks(3).zip(background.chunks(3)).enumerate()
                        {
                            for column in 0..24 {
                                let (i, j) = (column as i64 - x, row as i64 - y);
                                let inside = column < 21
                                    && (0..i64::from(width)).contains(&i)
                                    && (0..3).contains(&j);
                                let old = pixel(old, column);
                                let expected = if inside {
                                    let source = pixel(
                                        &glyph.pixels[j as usize * size.stride()..],
                                        i as usize,
                                    );
                                    [source | old, source & old, source ^ old, source == old]
                                        [op as usize]
                                } else {
                                    old
                                };
                                assert_eq!(pixel(new, column), expected, "{width} {op} {x} {y}");
                            }
                        }
                    }
                }
            }
        }
    }
}
