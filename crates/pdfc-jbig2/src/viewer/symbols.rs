//! Symbol dictionary decoding (T.88 §6.5).

use super::{
    Budget, Error, MmrRegion,
    bitmap::{self, Bitmap, View},
    decode_mmr,
    generic::{self, Region},
    huffman::{Bits, SymbolCodes, Table},
    mq::{Decoder, Integer},
    refine::{self, Refinement},
    text::{self, Coder, Contexts, Layout, Tables, dimension},
};
use std::rc::Rc;

/// Symbols that one dictionary or text region can use.
pub(super) const MAX_SYMBOLS: usize = 1 << 20;
/// Pixels of all symbols together, in bytes.
const MAX_SYMBOL_BYTES: usize = 64 * 1024 * 1024;
/// Storage grows by doubling up to this step, to bound the unused part.
const GROWTH_BYTES_MAX: usize = 8 * 1024 * 1024;
/// Runs of length zero in a row. The first two flags can be empty; more never
/// change what is exported.
const MAX_EMPTY_RUNS: u32 = 4;
/// Work units of a symbol or height class besides the pixels.
const SYMBOL_COST: u64 = 32;

#[derive(Clone, Copy, Debug)]
struct Glyph {
    width: u32,
    height: u32,
    offset: usize,
}

/// All symbols of the image, packed one after another.
#[derive(Default)]
pub(super) struct Glyphs {
    list: Vec<Glyph>,
    data: Vec<u8>,
}

impl Glyphs {
    /// The symbol that [`Glyphs::push`] listed as `id`.
    pub(super) fn view(&self, id: u32) -> View<'_> {
        let glyph = self.list[id as usize];
        let bytes = bitmap::stride(glyph.width) * glyph.height as usize;
        View::new(
            glyph.width,
            glyph.height,
            &self.data[glyph.offset..glyph.offset + bytes],
        )
    }

    /// Makes room for the pixels of one more symbol.
    fn reserve(&mut self, width: u32, height: u32) -> Result<(), Error> {
        let bytes = bitmap::size(width, height)?;
        let used = self.data.len();
        if bytes > MAX_SYMBOL_BYTES - used {
            return Err(Error::Limit);
        }
        if self.data.capacity() - used < bytes {
            let extra = bytes.max(used.min(GROWTH_BYTES_MAX));
            self.data
                .try_reserve_exact(extra)
                .map_err(|_| Error::Limit)?;
        }
        Ok(())
    }

    /// Lists the pixels after `offset` as a symbol.
    fn push(&mut self, width: u32, height: u32, offset: usize) -> Result<u32, Error> {
        debug_assert_eq!(
            offset + bitmap::stride(width) * height as usize,
            self.data.len()
        );
        let id = u32::try_from(self.list.len()).map_err(|_| Error::Limit)?;
        self.list.try_reserve(1).map_err(|_| Error::Limit)?;
        self.list.push(Glyph {
            width,
            height,
            offset,
        });
        Ok(id)
    }
}

/// Contexts that a later dictionary can continue with.
pub(super) struct Retained {
    generic: Vec<u8>,
    refinement: Vec<u8>,
}

/// A decoded dictionary.
pub(super) struct Dictionary {
    pub(super) exports: Vec<u32>,
    pub(super) retained: Option<Rc<Retained>>,
}

impl Dictionary {
    /// Bytes held besides the pixels of the symbols.
    pub(super) fn bytes(&self) -> usize {
        let retained = self.retained.as_ref();
        size_of_val(self.exports.as_slice())
            + retained.map_or(0, |r| r.generic.len() + r.refinement.len())
    }
}

/// Fields of a dictionary segment.
pub(super) struct Header {
    aggregate: Option<refine::Template>,
    /// Absent for Huffman coding.
    template: Option<generic::Template>,
    keep_contexts: bool,
    exported: usize,
    new: usize,
}

/// Huffman tables of a dictionary.
pub(super) struct DictionaryTables {
    pub(super) height: Rc<Table>,
    pub(super) width: Rc<Table>,
    pub(super) size: Rc<Table>,
    pub(super) instances: Rc<Table>,
    /// Present for aggregate symbols.
    pub(super) text: Option<Tables>,
    /// Table B.1, which codes the exported symbols.
    pub(super) runs: Rc<Table>,
}

impl Header {
    pub(super) fn read(data: &mut &[u8], flags: u16) -> Result<Self, Error> {
        let template = if flags & 1 == 0 {
            let index = (flags >> 10 & 3) as u8;
            Some(generic::Template::read(data, index, false)?)
        } else {
            None
        };
        let aggregate = if flags & 2 == 0 {
            None
        } else {
            Some(refine::Template::read(data, flags & 0x1000 != 0)?)
        };
        Ok(Self {
            template,
            aggregate,
            keep_contexts: flags & 0x200 != 0,
            exported: super::word(data)? as usize,
            new: super::word(data)? as usize,
        })
    }
}

/// A buffer of contexts, continued from `previous` if it fits.
fn contexts(len: usize, previous: Option<&Vec<u8>>) -> Result<Vec<u8>, Error> {
    let mut contexts = Vec::new();
    contexts.try_reserve_exact(len).map_err(|_| Error::Limit)?;
    match previous.filter(|previous| previous.len() == len) {
        Some(previous) => contexts.extend_from_slice(previous),
        None => contexts.resize(len, 0),
    }
    Ok(contexts)
}

/// State shared by the symbols of a dictionary.
struct Work<'a> {
    glyphs: &'a mut Glyphs,
    /// Input symbols followed by the new ones.
    symbols: Vec<u32>,
    end: usize,
    generic: Vec<u8>,
    refinement: Vec<u8>,
    budget: &'a mut Budget,
}

/// Decodes a dictionary. After an error, the symbols that are missing stay
/// blank, and the second value has the error.
pub(super) fn decode(
    header: &Header,
    data: &[u8],
    inputs: Vec<u32>,
    previous: Option<&Retained>,
    tables: Option<&DictionaryTables>,
    glyphs: &mut Glyphs,
    budget: &mut Budget,
) -> Result<(Dictionary, Option<Error>), Error> {
    if header.new > MAX_SYMBOLS - inputs.len() {
        return Err(Error::Limit);
    }
    budget.spend(header.new as u64)?;
    let end = inputs.len() + header.new;
    let generic_len = header.template.map_or(0, |template| template.contexts());
    let refinement_len = header.aggregate.map_or(0, |_| refine::CONTEXTS);
    budget.spend((generic_len + refinement_len) as u64 / 16)?;
    let mut work = Work {
        glyphs,
        symbols: inputs,
        end,
        generic: contexts(generic_len, previous.map(|p| &p.generic))?,
        refinement: contexts(refinement_len, previous.map(|p| &p.refinement))?,
        budget,
    };
    let result = match (&header.template, tables) {
        (Some(template), _) => work.arithmetic(data, template, header.aggregate),
        (None, Some(tables)) => work.huffman(data, tables, header.aggregate),
        (None, None) => Err(Error::Malformed),
    };
    let mut symbols = work.symbols;
    let retained = header.keep_contexts.then(|| {
        Rc::new(Retained {
            generic: work.generic,
            refinement: work.refinement,
        })
    });
    let (exports, error) = match result {
        Ok(exports) => (exports, None),
        Err(error) => {
            if symbols.len() == end - header.new {
                return Err(error);
            }
            // Text refers to symbols by number. Blank ones keep the numbers
            // of those decoded so far.
            let blank = glyphs.push(0, 0, glyphs.data.len())?;
            symbols
                .try_reserve(end - symbols.len())
                .map_err(|_| Error::Limit)?;
            symbols.resize(end, blank);
            // Dictionaries export all symbols or, commonly, the new ones.
            let skipped = end.saturating_sub(header.exported);
            (symbols.split_off(skipped), Some(error))
        }
    };
    Ok((Dictionary { exports, retained }, error))
}

impl Work<'_> {
    fn arithmetic(
        &mut self,
        data: &[u8],
        template: &generic::Template,
        aggregate: Option<refine::Template>,
    ) -> Result<Vec<u32>, Error> {
        let mut decoder = Decoder::new(data);
        let d = &mut decoder;
        let mut heights = Integer::new();
        let mut widths = Integer::new();
        let mut counts = Integer::new();
        let mut contexts = match aggregate {
            Some(_) => {
                self.budget.spend(self.end as u64 / 16)?;
                Some(Contexts::new(self.end))
            }
            None => None,
        };
        let mut height = 0;
        while self.symbols.len() < self.end {
            let delta = heights.read(d).ok_or(Error::Malformed)?;
            height = dimension(height, delta)?;
            self.charge(d)?;
            let mut width = 0;
            while let Some(delta) = widths.read(d) {
                if self.symbols.len() == self.end {
                    return Err(Error::Malformed);
                }
                width = dimension(width, delta)?;
                self.charge(d)?;
                self.glyphs.reserve(width, height)?;
                let offset = self.glyphs.data.len();
                let result = match (aggregate, &mut contexts) {
                    (Some(template), Some(contexts)) => {
                        let count = counts.read(d).ok_or(Error::Malformed)?;
                        if count == 1 {
                            let id = contexts.symbol(d);
                            let dx = contexts.dx.read(d).ok_or(Error::Malformed)?;
                            let dy = contexts.dy.read(d).ok_or(Error::Malformed)?;
                            self.refined(d, template, (width, height), id, (dx, dy))
                        } else {
                            let mut coder = Coder::Arithmetic(d, contexts);
                            self.aggregate(&mut coder, template, (width, height), count)
                        }
                    }
                    _ => generic::decode(
                        d,
                        &mut self.generic,
                        template,
                        Region {
                            width,
                            height,
                            typical: false,
                            skip: None,
                        },
                        &mut self.glyphs.data,
                        self.budget,
                    ),
                };
                self.add(width, height, offset, result)?;
            }
        }
        let mut runs = Integer::new();
        self.exports(|| runs.read(d).ok_or(Error::Malformed))
    }

    /// Lists a decoded symbol, or removes what an error left of it.
    fn add(
        &mut self,
        width: u32,
        height: u32,
        offset: usize,
        result: Result<(), Error>,
    ) -> Result<(), Error> {
        if let Err(error) = result {
            self.glyphs.data.truncate(offset);
            return Err(error);
        }
        let id = self.glyphs.push(width, height, offset)?;
        self.symbols.try_reserve(1).map_err(|_| Error::Limit)?;
        self.symbols.push(id);
        Ok(())
    }

    fn charge(&mut self, d: &Decoder<'_>) -> Result<(), Error> {
        self.budget.spend(SYMBOL_COST)?;
        if d.is_past_end() {
            self.budget.spend_past_end(SYMBOL_COST)?;
        }
        Ok(())
    }

    /// Appends a symbol that refines another one.
    fn refined(
        &mut self,
        d: &mut Decoder<'_>,
        template: refine::Template,
        (width, height): (u32, u32),
        id: usize,
        (dx, dy): (i64, i64),
    ) -> Result<(), Error> {
        let base = *self.symbols.get(id).ok_or(Error::Malformed)?;
        let mut out = Vec::new();
        let region = Refinement {
            width,
            height,
            reference: self.glyphs.view(base),
            dx,
            dy,
            typical: false,
        };
        refine::decode(
            d,
            &mut self.refinement,
            template,
            region,
            &mut out,
            self.budget,
        )?;
        self.glyphs.data.extend_from_slice(&out);
        Ok(())
    }

    /// Appends a symbol drawn from instances of others.
    fn aggregate(
        &mut self,
        coder: &mut Coder<'_, '_>,
        template: refine::Template,
        (width, height): (u32, u32),
        count: i64,
    ) -> Result<(), Error> {
        let count = u32::try_from(count).map_err(|_| Error::Malformed)?;
        let mut out = Bitmap::new(width, height, false, self.budget)?;
        let result = text::decode(
            coder,
            &mut self.refinement,
            &Layout::aggregate(count, template),
            &self.symbols,
            self.glyphs,
            &mut out,
            self.budget,
        );
        self.budget.release(out.data.len());
        result?;
        self.glyphs.data.extend_from_slice(&out.data);
        Ok(())
    }

    fn huffman(
        &mut self,
        data: &[u8],
        tables: &DictionaryTables,
        aggregate: Option<refine::Template>,
    ) -> Result<Vec<u32>, Error> {
        let mut bits = Bits::new(data);
        let codes = SymbolCodes::Fixed(text::id_bits(self.end));
        let mut height = 0;
        while self.symbols.len() < self.end {
            height = dimension(height, tables.height.required(&mut bits)?)?;
            self.budget.spend(SYMBOL_COST)?;
            let mut width = 0;
            let mut total = 0;
            let mut widths = Vec::new();
            while let Some(delta) = tables.width.read(&mut bits)? {
                if self.symbols.len() + widths.len() == self.end {
                    return Err(Error::Malformed);
                }
                width = dimension(width, delta)?;
                self.budget.spend(SYMBOL_COST)?;
                let (Some(template), Some(text)) = (aggregate, &tables.text) else {
                    total = dimension(total, width.into())?;
                    widths.try_reserve(1).map_err(|_| Error::Limit)?;
                    widths.push(width);
                    continue;
                };
                self.glyphs.reserve(width, height)?;
                let offset = self.glyphs.data.len();
                let count = tables.instances.required(&mut bits)?;
                let result = if count == 1 {
                    let id = codes.read(&mut bits)?;
                    let dx = text.dx.required(&mut bits)?;
                    let dy = text.dy.required(&mut bits)?;
                    let size = text.size.required(&mut bits)?;
                    let mut d = Decoder::new(bits.bytes(usize::try_from(size).unwrap_or(0)));
                    self.refined(&mut d, template, (width, height), id, (dx, dy))
                } else {
                    let mut coder = Coder::Huffman(&mut bits, text, &codes);
                    self.aggregate(&mut coder, template, (width, height), count)
                };
                self.add(width, height, offset, result)?;
            }
            if aggregate.is_none() {
                self.collective(&mut bits, tables, &widths, total, height)?;
            }
        }
        self.exports(|| tables.runs.required(&mut bits))
    }

    /// Splits the bitmap that holds all symbols of a height class.
    fn collective(
        &mut self,
        bits: &mut Bits<'_>,
        tables: &DictionaryTables,
        widths: &[u32],
        total: u32,
        height: u32,
    ) -> Result<(), Error> {
        let size = usize::try_from(tables.size.required(bits)?).unwrap_or(0);
        let bytes = bitmap::size(total, height)?;
        let bitmap = if size == 0 {
            let mut data = Vec::new();
            let raw = bits.bytes(bytes);
            data.try_reserve_exact(raw.len())
                .map_err(|_| Error::Limit)?;
            data.extend_from_slice(raw);
            // Drop an incomplete last row.
            data.truncate(raw.len() - raw.len() % bitmap::stride(total).max(1));
            let mut bitmap = Bitmap::from_rows(total, data);
            bitmap.clear_padding();
            bitmap
        } else {
            let region = MmrRegion {
                width: total,
                height,
            };
            decode_mmr(bits.bytes(size), region, self.budget)?.0
        };
        let mut left = 0_i64;
        for &width in widths {
            self.glyphs.reserve(width, height)?;
            let offset = self.glyphs.data.len();
            let stride = bitmap::stride(width);
            self.budget
                .spend(bitmap::size(width, height)? as u64 / 4 + u64::from(height))?;
            self.glyphs
                .data
                .resize(offset + stride * height as usize, 0);
            if stride > 0 {
                let rows = self.glyphs.data[offset..].chunks_exact_mut(stride);
                for (y, row) in (0..).zip(rows) {
                    bitmap::align(row, bitmap.view().row(y), left);
                    if !width.is_multiple_of(8) {
                        row[stride - 1] &= 0xff << (8 - width % 8);
                    }
                }
            }
            self.add(width, height, offset, Ok(()))?;
            left += i64::from(width);
        }
        if bitmap.height < height && total > 0 {
            return Err(Error::Malformed);
        }
        Ok(())
    }

    /// Selects the exported symbols by alternating runs (§6.5.10).
    fn exports(&mut self, mut next: impl FnMut() -> Result<i64, Error>) -> Result<Vec<u32>, Error> {
        let mut exports = Vec::new();
        let mut at = 0;
        let mut exported = false;
        let mut empty = 0;
        while at < self.symbols.len() {
            let run = usize::try_from(next()?).map_err(|_| Error::Malformed)?;
            empty = if run == 0 { empty + 1 } else { 0 };
            let runs = self.symbols.get(at..at.saturating_add(run));
            let run = runs.filter(|_| empty <= MAX_EMPTY_RUNS);
            let run = run.ok_or(Error::Malformed)?;
            if exported {
                exports.try_reserve(run.len()).map_err(|_| Error::Limit)?;
                exports.extend_from_slice(run);
            }
            at += run.len();
            exported = !exported;
        }
        Ok(exports)
    }
}
