//! Dense per-glyph copies of the coverage and class definition tables of
//! a lookup, built when the lookup first applies.
//!
//! A copy is made only for a table whose binary search is well defined
//! (fully readable, sorted, disjoint ranges), so a lookup through the copy
//! answers exactly what [`layout::coverage`] or [`layout::class_of`] would.
//! Glyphs at or above the glyph count, tables that fail validation and
//! tables past the font's [`Limits::max_layout_table_work`] budget use the
//! binary search.
//!
//! [`Limits::max_layout_table_work`]: crate::Limits::max_layout_table_work

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::reader::u16_at;
use crate::tables::layout::{self, GlyphSet};

/// Coverage indices plus one (0: not covered), or classes, by glyph.
type Dense = Arc<[u16]>;

/// Tables enumerated for one lookup before the rest use the binary search.
const LOOKUP_TABLES_MAX: usize = 4096;

/// What a dense copy is made of.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Kind {
    Coverage,
    Class,
}

/// Shared state for building the copies of one GSUB or GPOS table.
#[derive(Debug)]
pub(crate) struct AccelStore {
    num_glyphs: u16,
    /// Remaining table work units: one per glyph slot filled and per table
    /// entry read.
    budget: AtomicUsize,
    /// Copies already made, by absolute offset, so lookups share them.
    made: Mutex<HashMap<(usize, Kind), Option<Dense>>>,
}

impl AccelStore {
    pub(crate) fn new(num_glyphs: u16, budget: usize) -> Self {
        Self {
            num_glyphs,
            budget: AtomicUsize::new(budget),
            made: Mutex::new(HashMap::new()),
        }
    }

    /// Takes `units` from the budget; false when not enough is left.
    fn spend(&self, units: usize) -> bool {
        // A retry happens only when another thread's spend succeeded, which
        // lowered the budget, so the loop ends once the budget is used up.
        let mut left = self.budget.load(Ordering::Relaxed);
        loop {
            let Some(rest) = left.checked_sub(units) else {
                return false;
            };
            match self.budget.compare_exchange_weak(
                left,
                rest,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => return true,
                Err(now) => left = now,
            }
        }
    }

    fn dense(&self, data: &[u8], at: usize, kind: Kind) -> Option<Dense> {
        let key = (at, kind);
        if let Ok(made) = self.made.lock()
            && let Some(found) = made.get(&key)
        {
            return found.clone();
        }
        let dense = match kind {
            Kind::Coverage => self.coverage(data, at),
            Kind::Class => self.classes(data, at),
        };
        if let Ok(mut made) = self.made.lock() {
            made.insert(key, dense.clone());
        }
        dense
    }

    /// A dense coverage table, or None when the search must be used.
    fn coverage(&self, data: &[u8], at: usize) -> Option<Dense> {
        let format = u16_at(data, at).ok()?;
        let count = usize::from(u16_at(data, at + 2).ok()?);
        let n = usize::from(self.num_glyphs);
        if !self.spend(count.saturating_add(n)) {
            return None;
        }
        let mut out = vec![0u16; n];
        match format {
            1 => {
                let mut previous = None;
                for i in 0..count {
                    let glyph = u16_at(data, at + 4 + 2 * i).ok()?;
                    if previous.is_some_and(|p| p >= glyph) {
                        return None;
                    }
                    previous = Some(glyph);
                    if let Some(slot) = out.get_mut(usize::from(glyph)) {
                        // count <= 0xFFFF, so i + 1 fits.
                        *slot = (i + 1) as u16;
                    }
                }
            }
            2 => {
                let mut previous_end = None;
                for i in 0..count {
                    let p = at + 4 + 6 * i;
                    let start = u16_at(data, p).ok()?;
                    let end = u16_at(data, p + 2).ok()?;
                    let base = u16_at(data, p + 4).ok()?;
                    if start > end || previous_end.is_some_and(|e| e >= start) {
                        return None;
                    }
                    previous_end = Some(end);
                    for glyph in start..=end {
                        let index = base.wrapping_add(glyph - start);
                        if index == u16::MAX {
                            return None;
                        }
                        let Some(slot) = out.get_mut(usize::from(glyph)) else {
                            break;
                        };
                        *slot = index + 1;
                    }
                }
            }
            _ => return None,
        }
        Some(out.into())
    }

    /// A dense class definition, or None when the search must be used.
    fn classes(&self, data: &[u8], at: usize) -> Option<Dense> {
        if at == 0 {
            return None;
        }
        let format = u16_at(data, at).ok()?;
        let n = usize::from(self.num_glyphs);
        let mut out = vec![0u16; n];
        match format {
            1 => {
                let start = u16_at(data, at + 2).unwrap_or(0);
                let count = u16_at(data, at + 4).unwrap_or(0);
                if !self.spend(usize::from(count).saturating_add(n)) {
                    return None;
                }
                for i in 0..count {
                    let Some(glyph) = start.checked_add(i) else {
                        break;
                    };
                    let Some(slot) = out.get_mut(usize::from(glyph)) else {
                        break;
                    };
                    *slot = u16_at(data, at + 6 + 2 * usize::from(i)).unwrap_or(0);
                }
            }
            2 => {
                let count = usize::from(u16_at(data, at + 2).ok()?);
                if !self.spend(count.saturating_add(n)) {
                    return None;
                }
                let mut previous_end = None;
                for i in 0..count {
                    let p = at + 4 + 6 * i;
                    let start = u16_at(data, p).ok()?;
                    let end = u16_at(data, p + 2).ok()?;
                    let class = u16_at(data, p + 4).ok()?;
                    if start > end || previous_end.is_some_and(|e| e >= start) {
                        return None;
                    }
                    previous_end = Some(end);
                    let last = usize::from(end).min(n.saturating_sub(1));
                    for slot in out.iter_mut().take(last + 1).skip(usize::from(start)) {
                        *slot = class;
                    }
                }
            }
            _ => return None,
        }
        Some(out.into())
    }
}

/// The header fields of a GPOS pair adjustment subtable.
#[derive(Clone, Debug)]
pub(crate) struct PairHeader {
    pub(crate) format: u16,
    /// Absolute offset of the coverage table.
    pub(crate) coverage: usize,
    pub(crate) value_format1: u16,
    pub(crate) value_format2: u16,
    /// Format 1: number of pair sets (0 when unreadable).
    pub(crate) set_count: u16,
    /// Format 2: class definition offsets (relative to the subtable) and
    /// class counts, or None when unreadable.
    pub(crate) classes: Option<[u16; 4]>,
    /// Format 1: every second glyph below the glyph count in any pair set,
    /// when all pair sets were readable.
    pub(crate) seconds: Option<GlyphSet>,
    /// Format 1: the pair sets decoded, when all were readable.
    pub(crate) sets: Option<PairSets>,
}

/// The second glyphs of every pair set of a format 1 pair subtable.
#[derive(Clone, Debug, Default)]
pub(crate) struct PairSets {
    /// Per coverage index: absolute offset of the set and its range in
    /// `seconds`.
    sets: Vec<(usize, u32, u32)>,
    seconds: Vec<u16>,
}

impl PairSets {
    /// The same search as `gpos::find_pair` over the decoded second glyphs
    /// of set `index` (whose offset is `set`): the offset of the values
    /// of the record for `second`. Records of `record` bytes.
    #[inline]
    pub(crate) fn find(&self, index: usize, second: u16, record: usize) -> Option<usize> {
        let &(set, start, end) = self.sets.get(index)?;
        let seconds = self.seconds.get(start as usize..end as usize)?;
        let (mut lo, mut hi) = (0, seconds.len());
        while lo < hi {
            let mid = usize::midpoint(lo, hi);
            match seconds[mid].cmp(&second) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => return Some(set + 2 + mid * record + 2),
            }
        }
        None
    }
}

impl PairHeader {
    /// Reads the header of the pair subtable at `sub`; None when its
    /// first four fields are unreadable.
    pub(crate) fn read(data: &[u8], sub: usize) -> Option<Self> {
        let field = |o: usize| u16_at(data, sub + o).ok();
        Some(Self {
            format: field(0)?,
            coverage: sub + usize::from(field(2)?),
            value_format1: field(4)?,
            value_format2: field(6)?,
            set_count: field(8).unwrap_or(0),
            classes: (|| Some([field(8)?, field(10)?, field(12)?, field(14)?]))(),
            seconds: None,
            sets: None,
        })
    }

    /// Decodes the second glyphs of a format 1 subtable at `sub`.
    fn with_seconds(mut self, store: &AccelStore, data: &[u8], sub: usize) -> Self {
        if self.format != 1 {
            return self;
        }
        let record = 2 + value_len(self.value_format1) + value_len(self.value_format2);
        let mut seconds = GlyphSet::new(store.num_glyphs);
        let mut decoded = PairSets::default();
        for index in 0..usize::from(self.set_count) {
            let Ok(off) = u16_at(data, sub + 10 + 2 * index) else {
                return self;
            };
            let set = sub + usize::from(off);
            let Ok(count) = u16_at(data, set) else {
                return self;
            };
            if !store.spend(usize::from(count) + 1) {
                return self;
            }
            let start = decoded.seconds.len() as u32;
            for k in 0..usize::from(count) {
                let Ok(glyph) = u16_at(data, set + 2 + k * record) else {
                    return self;
                };
                seconds.insert_range(glyph, glyph);
                decoded.seconds.push(glyph);
            }
            decoded
                .sets
                .push((set, start, decoded.seconds.len() as u32));
        }
        self.seconds = Some(seconds);
        self.sets = Some(decoded);
        self
    }
}

/// Size in bytes of a GPOS value record of `format`.
pub(crate) fn value_len(format: u16) -> usize {
    2 * format.count_ones() as usize
}

/// Ligatures decoded by [`LigatureSets::read`] at most, per subtable.
const LIGATURES_MAX: usize = 1 << 16;

/// One ligature of a set, as GSUB ligature substitution reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LigatureEntry {
    /// Its offset is unreadable: the set ends without a match.
    Stop,
    /// Unreadable, or with no or too many components: never applies.
    Skip,
    /// One component: applies at once.
    Single(u16),
    /// The ligature table at `at`, whose second component is `second`
    /// (None when unreadable).
    Many { at: usize, second: Option<u16> },
}

/// One decoded ligature set.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LigatureSet {
    start: u32,
    end: u32,
    /// Number of [`LigatureEntry::Many`] entries.
    pub(crate) many: u32,
    /// Whether some entry is [`LigatureEntry::Stop`] or
    /// [`LigatureEntry::Single`], which end the set without a scan.
    pub(crate) special: bool,
}

/// The ligature sets of a GSUB ligature subtable (format 1), by coverage
/// index.
#[derive(Clone, Debug, Default)]
pub(crate) struct LigatureSets {
    /// Per coverage index; None when the set's offset is unreadable.
    sets: Vec<Option<LigatureSet>>,
    entries: Vec<LigatureEntry>,
    /// Every second component below the glyph count, over all sets.
    pub(crate) seconds: GlyphSet,
}

impl LigatureSets {
    /// Decodes the sets of the subtable at `sub`; None when it is not
    /// format 1 or holds more than [`LIGATURES_MAX`] ligatures.
    fn read(store: &AccelStore, data: &[u8], sub: usize, max_components: usize) -> Option<Self> {
        if u16_at(data, sub).ok()? != 1 {
            return None;
        }
        let count = usize::from(u16_at(data, sub + 4).unwrap_or(0));
        if !store.spend(count) {
            return None;
        }
        let mut out = Self {
            sets: Vec::with_capacity(count),
            entries: Vec::new(),
            seconds: GlyphSet::new(store.num_glyphs),
        };
        for index in 0..count {
            let Ok(off) = u16_at(data, sub + 6 + 2 * index) else {
                out.sets.push(None);
                continue;
            };
            let set = sub + usize::from(off);
            let ligs = usize::from(u16_at(data, set).unwrap_or(0));
            if out.entries.len() + ligs > LIGATURES_MAX || !store.spend(ligs) {
                return None;
            }
            let start = out.entries.len() as u32;
            let (mut many, mut special) = (0u32, false);
            for i in 0..ligs {
                let Ok(off) = u16_at(data, set + 2 + 2 * i) else {
                    out.entries.push(LigatureEntry::Stop);
                    special = true;
                    break;
                };
                let lig = set + usize::from(off);
                let entry = match (u16_at(data, lig), u16_at(data, lig + 2)) {
                    (Ok(glyph), Ok(1)) => LigatureEntry::Single(glyph),
                    (Ok(_), Ok(comps)) if comps != 0 && usize::from(comps) <= max_components => {
                        LigatureEntry::Many {
                            at: lig,
                            second: u16_at(data, lig + 4).ok(),
                        }
                    }
                    _ => LigatureEntry::Skip,
                };
                match entry {
                    LigatureEntry::Single(_) => special = true,
                    LigatureEntry::Many { second, .. } => {
                        many += 1;
                        if let Some(g) = second {
                            out.seconds.insert_range(g, g);
                        }
                    }
                    _ => {}
                }
                out.entries.push(entry);
            }
            out.sets.push(Some(LigatureSet {
                start,
                end: out.entries.len() as u32,
                many,
                special,
            }));
        }
        Some(out)
    }

    /// Set `index` and its ligatures: None when the set's offset is
    /// unreadable or `index` is out of range (no match either way).
    #[inline]
    pub(crate) fn set(&self, index: usize) -> Option<(LigatureSet, &[LigatureEntry])> {
        let set = (*self.sets.get(index)?)?;
        Some((set, self.entries.get(set.start as usize..set.end as usize)?))
    }
}

/// Dense copies of the tables one subtable reads, by absolute offset.
#[derive(Clone, Debug, Default)]
pub(crate) struct SubAccel {
    coverages: Vec<(usize, Dense)>,
    classes: Vec<(usize, Dense)>,
    /// The decoded header of a GPOS pair subtable.
    pub(crate) pair: Option<PairHeader>,
    /// The decoded sets of a GSUB ligature subtable.
    pub(crate) ligatures: Option<LigatureSets>,
}

/// Finds the copy of the table at `at`.
#[inline(always)]
fn find(tables: &[(usize, Dense)], at: usize) -> Option<&Dense> {
    tables.iter().find(|t| t.0 == at).map(|t| &t.1)
}

impl SubAccel {
    /// [`layout::coverage`] through the dense copy when there is one.
    #[inline(always)]
    pub(crate) fn coverage(&self, data: &[u8], at: usize, glyph: u16) -> Option<u16> {
        if let Some(dense) = find(&self.coverages, at)
            && let Some(&value) = dense.get(usize::from(glyph))
        {
            debug_assert_eq!(value.checked_sub(1), layout::coverage(data, at, glyph));
            return value.checked_sub(1);
        }
        layout::coverage(data, at, glyph)
    }

    /// [`layout::class_of`] through the dense copy when there is one.
    #[inline(always)]
    pub(crate) fn class_of(&self, data: &[u8], at: usize, glyph: u16) -> u16 {
        if let Some(dense) = find(&self.classes, at)
            && let Some(&value) = dense.get(usize::from(glyph))
        {
            debug_assert_eq!(value, layout::class_of(data, at, glyph));
            return value;
        }
        layout::class_of(data, at, glyph)
    }

    fn add(&mut self, store: &AccelStore, data: &[u8], at: usize, kind: Kind) {
        let tables = match kind {
            Kind::Coverage => &mut self.coverages,
            Kind::Class => &mut self.classes,
        };
        if find(tables, at).is_some() {
            return;
        }
        if let Some(dense) = store.dense(data, at, kind) {
            tables.push((at, dense));
        }
    }
}

/// The copies of every subtable of one lookup, in subtable order.
#[derive(Clone, Debug, Default)]
pub(crate) struct LookupAccel {
    pub(crate) subtables: Vec<SubAccel>,
}

/// Lazily built [`LookupAccel`] of one lookup.
pub(crate) type LazyAccel = OnceLock<LookupAccel>;

/// An empty accelerator: every query uses the binary search.
pub(crate) static NO_ACCEL: SubAccel = SubAccel {
    coverages: Vec::new(),
    classes: Vec::new(),
    pair: None,
    ligatures: None,
};

impl LookupAccel {
    /// Copies the coverage and class tables of each subtable. `gpos`
    /// selects the lookup type numbering; `kind` is the resolved type.
    /// `max_components` is the longest ligature GSUB applies.
    pub(crate) fn build(
        store: &AccelStore,
        data: &[u8],
        gpos: bool,
        kind: u16,
        subtables: &[usize],
        max_components: usize,
    ) -> Self {
        let mut tables = 0usize;
        let subtables = subtables
            .iter()
            .map(|&sub| {
                let mut accel = SubAccel {
                    pair: (gpos && kind == 2)
                        .then(|| PairHeader::read(data, sub))
                        .flatten()
                        .map(|header| header.with_seconds(store, data, sub)),
                    ligatures: (!gpos && kind == 4)
                        .then(|| LigatureSets::read(store, data, sub, max_components))
                        .flatten(),
                    ..SubAccel::default()
                };
                for (at, k) in subtable_tables(data, gpos, kind, sub) {
                    tables += 1;
                    if tables > LOOKUP_TABLES_MAX || !store.spend(1) {
                        break;
                    }
                    accel.add(store, data, at, k);
                }
                accel
            })
            .collect();
        Self { subtables }
    }

    /// The accelerator of subtable `index`, or an empty one.
    #[inline(always)]
    pub(crate) fn subtable(&self, index: usize) -> &SubAccel {
        self.subtables.get(index).unwrap_or(&NO_ACCEL)
    }
}

/// Absolute offsets of the coverage (and class) tables a subtable reads.
fn subtable_tables(
    data: &[u8],
    gpos: bool,
    kind: u16,
    sub: usize,
) -> impl Iterator<Item = (usize, Kind)> + '_ {
    let off = move |o: usize| -> Option<usize> {
        let v = usize::from(u16_at(data, sub + o).ok()?);
        (v != 0).then_some(sub + v)
    };
    let format = u16_at(data, sub).unwrap_or(0);
    let mut out: Vec<(usize, Kind)> = Vec::new();
    let mut push = |at: Option<usize>, k| {
        if let Some(at) = at {
            out.push((at, k));
        }
    };
    let (context, chain) = if gpos {
        (kind == 7, kind == 8)
    } else {
        (kind == 5, kind == 6)
    };
    let reverse = !gpos && kind == 8;
    // Offsets of coverage tables listed in a counted array at `at`.
    let listed = |at: usize, count: usize| {
        (0..count.min(LOOKUP_TABLES_MAX)).filter_map(move |k| {
            let v = usize::from(u16_at(data, at + 2 * k).ok()?);
            Some((sub + v, Kind::Coverage))
        })
    };
    if context {
        match format {
            1 => push(off(2), Kind::Coverage),
            2 => {
                push(off(2), Kind::Coverage);
                push(off(4), Kind::Class);
            }
            3 => {
                let count = usize::from(u16_at(data, sub + 2).unwrap_or(0));
                out.extend(listed(sub + 6, count));
            }
            _ => {}
        }
    } else if chain {
        match format {
            1 => push(off(2), Kind::Coverage),
            2 => {
                push(off(2), Kind::Coverage);
                push(off(4), Kind::Class);
                push(off(6), Kind::Class);
                push(off(8), Kind::Class);
            }
            3 => {
                let backtrack = usize::from(u16_at(data, sub + 2).unwrap_or(0));
                out.extend(listed(sub + 4, backtrack));
                let input_at = sub + 4 + 2 * backtrack;
                let input = usize::from(u16_at(data, input_at).unwrap_or(0));
                out.extend(listed(input_at + 2, input));
                let ahead_at = input_at + 2 + 2 * input;
                let ahead = usize::from(u16_at(data, ahead_at).unwrap_or(0));
                out.extend(listed(ahead_at + 2, ahead));
            }
            _ => {}
        }
    } else if reverse {
        push(off(2), Kind::Coverage);
        let backtrack = usize::from(u16_at(data, sub + 4).unwrap_or(0));
        out.extend(listed(sub + 6, backtrack));
        let ahead_at = sub + 6 + 2 * backtrack;
        let ahead = usize::from(u16_at(data, ahead_at).unwrap_or(0));
        out.extend(listed(ahead_at + 2, ahead));
    } else {
        push(off(2), Kind::Coverage);
        if gpos && kind == 2 && format == 2 {
            push(off(8), Kind::Class);
            push(off(10), Kind::Class);
        }
        if gpos && matches!(kind, 4..=6) {
            push(off(4), Kind::Coverage);
        }
    }
    out.into_iter()
}
