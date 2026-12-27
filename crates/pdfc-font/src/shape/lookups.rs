//! Decoded lookup lists of GSUB and GPOS, cached per font.

use crate::error::{FontError, Result};
use crate::reader::{u16_at, u32_at};
use crate::shape::accel::{AccelStore, LazyAccel, LookupAccel};
use crate::shape::buffer::MATCH_MAX;
use crate::tables::layout::{self, GlyphSet, LayoutTable, flag};

/// GSUB extension lookup type.
const GSUB_EXTENSION: u16 = 7;
/// GPOS extension lookup type.
const GPOS_EXTENSION: u16 = 9;

/// One lookup, with extension subtables resolved.
#[derive(Clone, Debug)]
pub(crate) struct Lookup {
    /// Lookup type (never the extension type).
    pub(crate) kind: u16,
    /// Lookup flags.
    pub(crate) flags: u16,
    /// Mark filtering set, when the flag asks for one.
    pub(crate) mark_set: u16,
    /// Absolute offsets of the subtables.
    pub(crate) subtables: Vec<usize>,
    /// Glyphs at which some subtable can start matching.
    pub(crate) first: GlyphSet,
    /// Dense copies of the subtables' coverage and class tables, made on
    /// first use.
    accel: LazyAccel,
}

impl Lookup {
    /// The accelerator of this lookup, built on the first call.
    #[inline]
    pub(crate) fn accel(&self, store: &AccelStore, data: &[u8], gpos: bool) -> &LookupAccel {
        self.accel.get_or_init(|| {
            LookupAccel::build(store, data, gpos, self.kind, &self.subtables, MATCH_MAX)
        })
    }
}

/// A GSUB or GPOS table with its lookups.
#[derive(Debug)]
pub(crate) struct LookupTable {
    pub(crate) table: LayoutTable,
    pub(crate) error: Option<FontError>,
    pub(crate) lookups: Vec<Lookup>,
    /// What remains of the table work budget, for lookup accelerators.
    pub(crate) store: AccelStore,
}

impl LookupTable {
    /// Decodes every lookup of the table at `base`, spending at most
    /// `max_work` units (see [`Limits::max_layout_table_work`]).
    ///
    /// [`Limits::max_layout_table_work`]: crate::Limits::max_layout_table_work
    pub(crate) fn parse(
        data: &[u8],
        base: usize,
        gpos: bool,
        num_glyphs: u16,
        max_work: usize,
    ) -> Result<Self> {
        let table = LayoutTable::parse(data, base)?;
        let count = table.lookup_count(data);
        let mut work = Work {
            left: max_work,
            error: None,
            set_words: usize::from(num_glyphs).div_ceil(64),
        };
        let mut lookups = Vec::with_capacity(usize::from(count));
        for i in 0..count {
            work.spend(1 + work.set_words)?;
            let lookup = match table.lookup_offset(data, i) {
                Some(at) => parse_lookup(data, at, gpos, num_glyphs, &mut work)?,
                None => None,
            };
            if lookup.is_none() {
                work.error.get_or_insert(FontError::Truncated);
            }
            lookups.push(lookup.unwrap_or_else(|| Lookup {
                kind: 0,
                flags: 0,
                mark_set: 0,
                subtables: Vec::new(),
                first: GlyphSet::new(num_glyphs),
                accel: LazyAccel::new(),
            }));
        }
        Ok(Self {
            table,
            lookups,
            error: work.error,
            store: AccelStore::new(num_glyphs, work.left),
        })
    }
}

/// The decoding budget of one lookup list.
struct Work {
    left: usize,
    error: Option<FontError>,
    /// Words of one glyph set.
    set_words: usize,
}

impl Work {
    fn spend(&mut self, units: usize) -> Result<()> {
        self.left = self
            .left
            .checked_sub(units)
            .ok_or(FontError::LimitExceeded("layout table size"))?;
        Ok(())
    }
}

/// Decodes one lookup; `Ok(None)` for a malformed one.
fn parse_lookup(
    data: &[u8],
    at: usize,
    gpos: bool,
    num_glyphs: u16,
    work: &mut Work,
) -> Result<Option<Lookup>> {
    let header = || -> Option<(u16, u16, usize, u16)> {
        let kind = u16_at(data, at).ok()?;
        let flags = u16_at(data, at + 2).ok()?;
        let count = usize::from(u16_at(data, at + 4).ok()?);
        let mark_set = if flags & flag::USE_MARK_FILTERING_SET != 0 {
            u16_at(data, at + 6 + 2 * count).ok()?
        } else {
            0
        };
        Some((kind, flags, count, mark_set))
    };
    let Some((mut kind, flags, count, mark_set)) = header() else {
        return Ok(None);
    };
    let extension = if gpos { GPOS_EXTENSION } else { GSUB_EXTENSION };
    let is_extension = kind == extension;
    work.spend(count)?;
    let mut subtables = Vec::new();
    subtables
        .try_reserve_exact(count)
        .map_err(|_| FontError::LimitExceeded("lookup subtables"))?;
    let mut first = GlyphSet::new(num_glyphs);
    for i in 0..count {
        let Ok(off) = u16_at(data, at + 6 + 2 * i) else {
            return Ok(None);
        };
        let mut sub = at + usize::from(off);
        if is_extension {
            let (Ok(format), Ok(inner), Ok(ext)) = (
                u16_at(data, sub),
                u16_at(data, sub + 2),
                u32_at(data, sub + 4),
            ) else {
                return Ok(None);
            };
            if format != 1 {
                continue;
            }
            let Some(target) = sub.checked_add(ext as usize).filter(|&v| v < data.len()) else {
                return Ok(None);
            };
            sub = target;
            if kind == extension {
                kind = inner;
            } else if inner != kind {
                continue;
            }
        }
        add_first_glyphs(data, sub, kind, gpos, &mut first, work)?;
        subtables.push(sub);
    }
    if kind == extension {
        kind = 0;
    }
    Ok(Some(Lookup {
        kind,
        flags,
        mark_set,
        subtables,
        first,
        accel: LazyAccel::new(),
    }))
}

/// Adds the glyphs a subtable can start matching at.
fn add_first_glyphs(
    data: &[u8],
    sub: usize,
    kind: u16,
    gpos: bool,
    set: &mut GlyphSet,
    work: &mut Work,
) -> Result<()> {
    let Ok(format) = u16_at(data, sub) else {
        work.error.get_or_insert(FontError::Truncated);
        return Ok(());
    };
    let contextual = if gpos {
        matches!(kind, 7 | 8)
    } else {
        matches!(kind, 5 | 6)
    };
    let coverage_at = if contextual && format == 3 {
        let chained = if gpos { kind == 8 } else { kind == 6 };
        if chained {
            let backtrack = usize::from(u16_at(data, sub + 2).unwrap_or(0));
            let input_at = sub + 4 + 2 * backtrack;
            u16_at(data, input_at + 2).ok()
        } else {
            u16_at(data, sub + 6).ok()
        }
    } else {
        u16_at(data, sub + 2).ok()
    };
    let Some(off) = coverage_at else {
        work.error.get_or_insert(FontError::Truncated);
        work.spend(work.set_words)?;
        set.fill();
        return Ok(());
    };
    let at = sub + usize::from(off);
    // Format 1 lists glyphs, format 2 ranges; either costs its count, a
    // range also the words it fills.
    work.spend(usize::from(u16_at(data, at + 2).unwrap_or(0)))?;
    let result = layout::coverage_ranges(data, at, |start, end| {
        let first = usize::from(start) / 64;
        let after = (usize::from(end) / 64 + 1).min(work.set_words);
        work.spend(after.saturating_sub(first))?;
        set.insert_range(start, end);
        Ok(())
    });
    if let Err(error) = result {
        if matches!(error, FontError::LimitExceeded(_)) {
            return Err(error);
        }
        work.error.get_or_insert(error);
        work.spend(work.set_words)?;
        set.fill();
    }
    Ok(())
}
