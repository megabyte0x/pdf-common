//! Text region decoding (T.88 §6.4), also used by aggregate symbols.

use super::{
    Budget, Custom, Error, MAX_SIDE,
    bitmap::{Bitmap, Operator, View},
    huffman::{Bits, SymbolCodes, Table},
    mq::{Decoder, Integer, symbol_id},
    refine::{self, Refinement},
    symbols::Glyphs,
};
use std::rc::Rc;

/// Work units of one symbol instance besides its pixels.
const INSTANCE_COST: u64 = 16;

/// How the instances of a region are placed.
#[derive(Clone, Copy)]
pub(super) struct Layout {
    pub(super) instances: u32,
    pub(super) strip_bits: u32,
    /// The instance position is the right or bottom edge of the symbol.
    pub(super) right: bool,
    pub(super) bottom: bool,
    pub(super) transposed: bool,
    pub(super) operator: Operator,
    /// Added to every distance between instances.
    pub(super) spacing: i64,
    pub(super) refinement: Option<refine::Template>,
}

impl Layout {
    /// The layout of an aggregate symbol (table 17).
    pub(super) fn aggregate(instances: u32, refinement: refine::Template) -> Self {
        Self {
            instances,
            strip_bits: 0,
            right: false,
            bottom: false,
            transposed: false,
            operator: Operator::Or,
            spacing: 0,
            refinement: Some(refinement),
        }
    }

    /// The layout in the flags of a segment.
    pub(super) fn segment(
        flags: u16,
        instances: u32,
        refinement: Option<refine::Template>,
    ) -> Self {
        Self {
            instances,
            strip_bits: u32::from(flags >> 2 & 3),
            right: flags & 0x20 != 0,
            bottom: flags & 0x10 == 0,
            transposed: flags & 0x40 != 0,
            operator: Operator::new((flags >> 7 & 3) as u8),
            // Five signed bits.
            spacing: i64::from((flags << 1) as i16 >> 11),
            refinement,
        }
    }
}

/// Contexts of the integers and symbol numbers in a text region.
pub(super) struct Contexts {
    strip: Integer,
    first: Integer,
    distance: Integer,
    within: Integer,
    refined: Integer,
    width: Integer,
    height: Integer,
    pub(super) dx: Integer,
    pub(super) dy: Integer,
    ids: Vec<u8>,
    id_bits: u32,
}

/// Bits that number `count` symbols.
pub(super) fn id_bits(count: usize) -> u32 {
    count.max(1).next_power_of_two().trailing_zeros()
}

impl Contexts {
    pub(super) fn new(symbols: usize) -> Self {
        debug_assert!(symbols <= super::symbols::MAX_SYMBOLS);
        let id_bits = id_bits(symbols);
        Self {
            strip: Integer::new(),
            first: Integer::new(),
            distance: Integer::new(),
            within: Integer::new(),
            refined: Integer::new(),
            width: Integer::new(),
            height: Integer::new(),
            dx: Integer::new(),
            dy: Integer::new(),
            ids: vec![0; 1 << id_bits],
            id_bits,
        }
    }

    pub(super) fn symbol(&mut self, d: &mut Decoder<'_>) -> usize {
        symbol_id(d, &mut self.ids, self.id_bits)
    }
}

/// Huffman tables of a text region.
pub(super) struct Tables {
    pub(super) first: Rc<Table>,
    pub(super) distance: Rc<Table>,
    pub(super) strip: Rc<Table>,
    pub(super) width: Rc<Table>,
    pub(super) height: Rc<Table>,
    pub(super) dx: Rc<Table>,
    pub(super) dy: Rc<Table>,
    pub(super) size: Rc<Table>,
}

impl Tables {
    /// The tables of aggregate symbols (table 17).
    pub(super) fn aggregate() -> Result<Self, Error> {
        let table = |number| Table::standard(number).map(Rc::new);
        let refined = table(15)?;
        Ok(Self {
            first: table(6)?,
            distance: table(8)?,
            strip: table(11)?,
            width: Rc::clone(&refined),
            height: Rc::clone(&refined),
            dx: Rc::clone(&refined),
            dy: refined,
            size: table(1)?,
        })
    }

    /// The tables in the Huffman flags of a segment.
    pub(super) fn segment(flags: u16, custom: &mut Custom<'_>) -> Result<Self, Error> {
        let mut pick = |shift: u32, standard: &[usize]| custom.pick(flags >> shift & 3, standard);
        Ok(Self {
            first: pick(0, &[6, 7])?,
            distance: pick(2, &[8, 9, 10])?,
            strip: pick(4, &[11, 12, 13])?,
            width: pick(6, &[14, 15])?,
            height: pick(8, &[14, 15])?,
            dx: pick(10, &[14, 15])?,
            dy: pick(12, &[14, 15])?,
            size: custom.pick(3 * (flags >> 14 & 1), &[1])?,
        })
    }
}

/// Where the values of a text region come from.
pub(super) enum Coder<'a, 'd> {
    Arithmetic(&'a mut Decoder<'d>, &'a mut Contexts),
    Huffman(&'a mut Bits<'d>, &'a Tables, &'a SymbolCodes),
}

impl Coder<'_, '_> {
    fn strip(&mut self) -> Result<i64, Error> {
        match self {
            Self::Arithmetic(d, contexts) => contexts.strip.read(d).ok_or(Error::Malformed),
            Self::Huffman(bits, tables, _) => tables.strip.required(bits),
        }
    }

    fn first(&mut self) -> Result<i64, Error> {
        match self {
            Self::Arithmetic(d, contexts) => contexts.first.read(d).ok_or(Error::Malformed),
            Self::Huffman(bits, tables, _) => tables.first.required(bits),
        }
    }

    fn distance(&mut self) -> Result<Option<i64>, Error> {
        match self {
            Self::Arithmetic(d, contexts) => Ok(contexts.distance.read(d)),
            Self::Huffman(bits, tables, _) => tables.distance.read(bits),
        }
    }

    fn within(&mut self, strip_bits: u32) -> Result<i64, Error> {
        if strip_bits == 0 {
            return Ok(0);
        }
        match self {
            Self::Arithmetic(d, contexts) => contexts.within.read(d).ok_or(Error::Malformed),
            Self::Huffman(bits, ..) => bits.take(strip_bits).map(i64::from),
        }
    }

    fn symbol(&mut self) -> Result<usize, Error> {
        match self {
            Self::Arithmetic(d, contexts) => Ok(contexts.symbol(d)),
            Self::Huffman(bits, _, codes) => codes.read(bits),
        }
    }

    fn refined(&mut self) -> Result<bool, Error> {
        match self {
            Self::Arithmetic(d, contexts) => {
                Ok(contexts.refined.read(d).ok_or(Error::Malformed)? != 0)
            }
            Self::Huffman(bits, ..) => Ok(bits.take(1)? != 0),
        }
    }

    /// Changes of width and height and offsets of a refined symbol.
    fn refinement(&mut self) -> Result<[i64; 4], Error> {
        Ok(match self {
            Self::Arithmetic(d, contexts) => [
                contexts.width.read(d).ok_or(Error::Malformed)?,
                contexts.height.read(d).ok_or(Error::Malformed)?,
                contexts.dx.read(d).ok_or(Error::Malformed)?,
                contexts.dy.read(d).ok_or(Error::Malformed)?,
            ],
            Self::Huffman(bits, tables, _) => [
                tables.width.required(bits)?,
                tables.height.required(bits)?,
                tables.dx.required(bits)?,
                tables.dy.required(bits)?,
            ],
        })
    }

    fn is_past_end(&self) -> bool {
        match self {
            Self::Arithmetic(d, _) => d.is_past_end(),
            // Such a read has failed already.
            Self::Huffman(..) => false,
        }
    }
}

/// Adds a decoded difference to a dimension.
pub(super) fn dimension(last: u32, delta: i64) -> Result<u32, Error> {
    let sum = i64::from(last).saturating_add(delta);
    let sum = u32::try_from(sum).map_err(|_| Error::Malformed)?;
    if sum > MAX_SIDE {
        return Err(Error::Limit);
    }
    Ok(sum)
}

/// Draws the instances of a region into `out`. After an error, `out` has the
/// instances before it.
pub(super) fn decode(
    coder: &mut Coder<'_, '_>,
    refinement_contexts: &mut [u8],
    layout: &Layout,
    symbols: &[u32],
    glyphs: &Glyphs,
    out: &mut Bitmap,
    budget: &mut Budget,
) -> Result<(), Error> {
    let strip_scale = 1 << layout.strip_bits;
    let mut strip = coder.strip()?.saturating_mul(-strip_scale);
    let mut first = 0_i64;
    let mut placed = 0;
    let mut refined = Vec::new();
    while placed < layout.instances {
        strip = strip.saturating_add(coder.strip()?.saturating_mul(strip_scale));
        first = first.saturating_add(coder.first()?);
        let mut along = first;
        loop {
            let across = strip.saturating_add(coder.within(layout.strip_bits)?);
            let id = coder.symbol()?;
            let mut view = glyphs.view(*symbols.get(id).ok_or(Error::Malformed)?);
            if let Some(template) = layout.refinement
                && coder.refined()?
            {
                refined.clear();
                view = refine_glyph(
                    coder,
                    refinement_contexts,
                    template,
                    view,
                    &mut refined,
                    budget,
                )?;
            }
            // Distances run to the far edge of a symbol, whichever edge the
            // position names.
            let width = i64::from(view.width) - 1;
            let height = i64::from(view.height) - 1;
            let (extent, far) = if layout.transposed {
                (height, layout.bottom)
            } else {
                (width, layout.right)
            };
            if far {
                along = along.saturating_add(extent);
            }
            let (x, y) = if layout.transposed {
                (across, along)
            } else {
                (along, across)
            };
            let x = x.saturating_sub(if layout.right { width } else { 0 });
            let y = y.saturating_sub(if layout.bottom { height } else { 0 });
            let words = out.combine(view, x, y, layout.operator);
            budget.spend(INSTANCE_COST + words)?;
            if coder.is_past_end() {
                budget.spend_past_end(INSTANCE_COST)?;
            }
            if !far {
                along = along.saturating_add(extent);
            }
            placed += 1;
            // The last strip ends with an out-of-band distance as well. Its
            // absence matters only to what follows in a dictionary.
            let distance = coder.distance();
            if placed == layout.instances {
                break;
            }
            let Some(distance) = distance? else {
                break;
            };
            along = along
                .saturating_add(distance)
                .saturating_add(layout.spacing);
        }
    }
    Ok(())
}

/// Decodes the refinement of one instance.
fn refine_glyph<'a>(
    coder: &mut Coder<'_, '_>,
    contexts: &mut [u8],
    template: refine::Template,
    base: View<'_>,
    out: &'a mut Vec<u8>,
    budget: &mut Budget,
) -> Result<View<'a>, Error> {
    let [dw, dh, dx, dy] = coder.refinement()?;
    let width = dimension(base.width, dw)?;
    let height = dimension(base.height, dh)?;
    let region = Refinement {
        width,
        height,
        reference: base,
        dx: (dw >> 1).saturating_add(dx),
        dy: (dh >> 1).saturating_add(dy),
        typical: false,
    };
    // Reserving the bitmap must not exceed what may be held at all.
    let bytes = super::bitmap::size(width, height)?;
    budget.allocate(bytes)?;
    let result = match coder {
        Coder::Arithmetic(d, _) => refine::decode(d, contexts, template, region, out, budget),
        Coder::Huffman(bits, tables, _) => {
            let size = usize::try_from(tables.size.required(bits)?).unwrap_or(0);
            let mut d = Decoder::new(bits.bytes(size));
            refine::decode(&mut d, contexts, template, region, out, budget)
        }
    };
    budget.release(bytes);
    result?;
    Ok(View::new(width, height, out))
}
