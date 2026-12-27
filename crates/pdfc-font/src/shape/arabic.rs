//! Strict Arabic layout reads table-local slices. The general layout cache
//! tolerates damaged lookups and script fallback, both unsafe for joining.

use super::{GlyphRun, PositionedGlyph, gsub};
use crate::error::Result;
use crate::reader::{u16_at, u32_at};
use crate::tables::layout::{GlyphSet, coverage};
use crate::{Font, FontError, GlyphId, OutlineFormat, Tag};

const INVALID: FontError = FontError::Invalid("Arabic layout table");
const UNSUPPORTED: FontError = FontError::Unsupported("Arabic layout");
const LIMIT: FontError = FontError::LimitExceeded("Arabic layout work");

// Unicode 16.0.0, ucd/ArabicShaping.txt. Every allowed letter joins
// to its right. Only dual-joining letters can also join to their left.
fn dual(ch: char) -> Result<bool> {
    match ch {
        'ب' | 'ت' => Ok(true),
        'ا' | 'د' => Ok(false),
        _ => Err(UNSUPPORTED),
    }
}

/// The offset of the GDEF glyph class definition (validated as Arabic
/// layout requires), or None when there is no GDEF or no class table.
fn mark_classes(gdef: Option<&[u8]>) -> Result<Option<usize>> {
    let Some(data) = gdef else {
        return Ok(None);
    };
    if word(data, 4)? == 0 {
        return Ok(None);
    }
    let classes = child(data, 4, 12)?;
    match word(classes, 0)? {
        1 => {
            array(classes, 4, 2)?;
        }
        2 => {
            array(classes, 2, 6)?;
        }
        _ => return Err(INVALID),
    }
    Ok(Some(word(data, 4)?))
}

struct Slot {
    form: [u8; 4],
    nominal: u16,
    glyph: u16,
    applied: bool,
}

impl Font<'_> {
    /// Shape one unmarked Arabic word in logical order, with positive widths.
    /// Only beh, teh, alef and dal in TrueType fonts are supported. A caller
    /// places each glyph after subtracting its width from the right pen.
    ///
    /// # Errors
    ///
    /// Requires an explicit Arabic default language system and single
    /// substitutions for joined forms. Rejects missing glyphs, malformed
    /// selected layout data, unsupported lookups that may affect the word,
    /// nonpositive advances and exceeded layout budgets.
    pub fn layout_arabic(&self, text: &str) -> Result<GlyphRun> {
        let limits = self.limits();
        if text.len() > limits.max_layout_chars.min(u32::MAX as usize) {
            return Err(LIMIT);
        }
        if text.is_empty() || self.outline_format() != OutlineFormat::TrueType {
            return Err(UNSUPPORTED);
        }
        for ch in text.chars() {
            dual(ch)?;
        }
        let len = text.len() / 2;
        let mut slots = Vec::new();
        slots.try_reserve_exact(len).map_err(|_| LIMIT)?;
        let mut right = false;
        for (idx, ch) in text.chars().enumerate() {
            let left = dual(ch)? && idx + 1 < len;
            let form = match (right, left) {
                (false, false) => *b"isol",
                (true, false) => *b"fina",
                (true, true) => *b"medi",
                (false, true) => *b"init",
            };
            let nominal = self
                .glyph_for_char(ch)
                .ok_or(FontError::GlyphOutOfRange(0))?
                .0;
            slots.push(Slot {
                form,
                nominal,
                glyph: nominal,
                applied: false,
            });
            right = left;
        }
        let plan = self.arabic.get_or_init(|| ArabicPlan::record(self));
        let mut replay = Replay {
            gdef: self.table(Tag(*b"GDEF")),
            marks: &plan.marks,
            ops: len
                .checked_mul(limits.max_layout_ops_per_char)
                .ok_or(LIMIT)?,
            count: self.num_glyphs(),
        };
        let sub = self.table(Tag(*b"GSUB")).ok_or(UNSUPPORTED)?;
        replay.run(sub, &plan.gsub, &mut slots)?;
        let kern = match (self.table(Tag(*b"GPOS")), &plan.gpos) {
            (Some(pos), Some(steps)) => replay.run(pos, steps, &mut slots)?,
            _ => false,
        };
        if !kern && self.table(Tag(*b"kern")).is_some() {
            return Err(UNSUPPORTED);
        }
        let mut run = GlyphRun::default();
        run.glyphs.try_reserve_exact(len).map_err(|_| LIMIT)?;
        for (idx, slot) in slots.into_iter().enumerate() {
            if slot.form != *b"isol" && slot.glyph == slot.nominal {
                return Err(UNSUPPORTED);
            }
            let glyph = GlyphId(slot.glyph);
            let width = self.advance_width(glyph).ok_or(INVALID)?;
            if width == 0 {
                return Err(UNSUPPORTED);
            }
            run.glyphs.push(PositionedGlyph {
                glyph,
                cluster: (idx * 2) as u32,
                x_advance: i32::from(width),
                ..PositionedGlyph::default()
            });
        }
        Ok(run)
    }
}

fn word(data: &[u8], offset: usize) -> Result<usize> {
    Ok(usize::from(u16_at(data, offset)?))
}

fn child(data: &[u8], field: usize, minimum: usize) -> Result<&[u8]> {
    let start = word(data, field)?;
    if start < minimum {
        return Err(INVALID);
    }
    data.get(start..).ok_or(FontError::Truncated)
}

fn array(data: &[u8], at: usize, stride: usize) -> Result<&[u8]> {
    let n = word(data, at)?;
    data.get(at + 2..at + 2 + n * stride)
        .ok_or(FontError::Truncated)
}

/// Validates a table once per font, recording what each word replays.
struct Work {
    tables: usize,
    count: u16,
    steps: Vec<Step>,
}

/// One step of the strict layout of a GSUB or GPOS table.
#[derive(Clone, Debug)]
enum Step {
    /// A lookup starts: one operation per character; marks clear.
    Lookup,
    /// A validated subtable at `sub` with coverage at `cov` (offsets in
    /// the table), for slots of `form` (any form when None).
    Subtable {
        sub: usize,
        cov: usize,
        /// The glyphs the (validated) coverage table lists.
        covered: GlyphSet,
        flags: u16,
        form: Option<[u8; 4]>,
    },
    /// After the GSUB lookups: isolated forms must have been substituted.
    IsolatedCheck,
    /// The table is done; whether it has a `kern` feature.
    Done(bool),
    /// Validation failed here.
    Fail(FontError),
}

/// The recorded strict layout of one font: validation depends on the font
/// and its limits only, so it runs once; each word replays the steps.
#[derive(Clone, Debug)]
pub(crate) struct ArabicPlan {
    gsub: Vec<Step>,
    /// None when the font has no GPOS table.
    gpos: Option<Vec<Step>>,
    /// [`mark_classes`] of the font, needed only when a lookup that skips
    /// marks covers a glyph of the word.
    marks: Result<Option<usize>>,
}

impl ArabicPlan {
    /// Validates the font's GSUB and then GPOS table, sharing one table
    /// work budget as one layout did, and records the steps.
    fn record(font: &Font<'_>) -> Self {
        let mut work = Work {
            tables: font.limits().max_layout_table_work,
            count: font.num_glyphs(),
            steps: Vec::new(),
        };
        let gsub = match font.table(Tag(*b"GSUB")) {
            Some(sub) => work.record(sub, false),
            None => vec![Step::Fail(UNSUPPORTED)],
        };
        let gpos = font.table(Tag(*b"GPOS")).map(|pos| work.record(pos, true));
        let marks = mark_classes(font.table(Tag(*b"GDEF")));
        Self { gsub, gpos, marks }
    }
}

/// Byte offset of `inner` within `outer`, of which it is a subslice.
fn offset_in(outer: &[u8], inner: &[u8]) -> usize {
    let offset = (inner.as_ptr() as usize).wrapping_sub(outer.as_ptr() as usize);
    debug_assert!(offset <= outer.len());
    offset
}

/// Applies recorded steps to the slots of one word.
struct Replay<'a> {
    gdef: Option<&'a [u8]>,
    marks: &'a Result<Option<usize>>,
    ops: usize,
    count: u16,
}

impl Replay<'_> {
    /// Runs the steps recorded from table `data`; returns whether the
    /// table has a `kern` feature.
    fn run(&mut self, data: &[u8], steps: &[Step], slots: &mut [Slot]) -> Result<bool> {
        for step in steps {
            match step {
                Step::Lookup => {
                    self.ops = self.ops.checked_sub(slots.len()).ok_or(LIMIT)?;
                    for slot in slots.iter_mut() {
                        slot.applied = false;
                    }
                }
                Step::Subtable {
                    sub,
                    cov,
                    covered,
                    flags,
                    form,
                } => {
                    let sub = data.get(*sub..).ok_or(INVALID)?;
                    let cov = data.get(*cov..).ok_or(INVALID)?;
                    self.ops = self.ops.checked_sub(slots.len()).ok_or(LIMIT)?;
                    self.subtable(sub, cov, covered, *flags, form.as_ref(), slots)?;
                }
                Step::IsolatedCheck => {
                    if slots
                        .iter()
                        .any(|s| s.form == *b"isol" && s.glyph == s.nominal)
                    {
                        return Err(UNSUPPORTED);
                    }
                }
                Step::Done(kern) => return Ok(*kern),
                Step::Fail(error) => return Err(error.clone()),
            }
        }
        Err(INVALID)
    }

    /// Whether GDEF classes `glyph` as a mark.
    fn is_mark(&self, glyph: u16) -> Result<bool> {
        match (self.marks, self.gdef) {
            (Err(error), _) => Err(error.clone()),
            (Ok(Some(at)), Some(data)) => {
                Ok(crate::tables::layout::class_of(data, *at, glyph) == 3)
            }
            _ => Ok(false),
        }
    }

    fn subtable(
        &self,
        sub: &[u8],
        cov: &[u8],
        covered: &GlyphSet,
        flags: u16,
        form: Option<&[u8; 4]>,
        slots: &mut [Slot],
    ) -> Result<()> {
        for slot in slots.iter_mut() {
            if slot.applied
                || form.is_some_and(|tag| *tag != slot.form)
                || !covered.contains(slot.glyph)
            {
                debug_assert!(
                    slot.applied
                        || coverage(cov, 0, slot.glyph).is_none()
                        || form.is_some_and(|tag| *tag != slot.form)
                );
                continue;
            }
            if let Some(index) = coverage(cov, 0, slot.glyph) {
                if form.is_none() {
                    return Err(UNSUPPORTED);
                }
                if flags & 8 != 0 && self.is_mark(slot.glyph)? {
                    return Err(UNSUPPORTED);
                }
                slot.glyph = gsub::single_target(sub, slot.glyph, usize::from(index))?;
                if slot.glyph == 0 || slot.glyph >= self.count {
                    return Err(FontError::GlyphOutOfRange(slot.glyph));
                }
                slot.applied = true;
            }
        }
        Ok(())
    }
}

// The four form masks are disjoint. Other enabled features must be
// provably irrelevant to this word at the stage where they run.
const STAGES: [&[u8; 4]; 14] = [
    b"ccmp", b"locl", b"isol", b"fina", b"medi", b"init", b"rlig", b"calt", b"liga", b"clig",
    b"kern", b"mark", b"mkmk", b"dist",
];

impl Work {
    fn spend(&mut self, n: usize) -> Result<()> {
        self.tables = self.tables.checked_sub(n).ok_or(LIMIT)?;
        Ok(())
    }

    /// The steps of table `data`, ending with its result or first error.
    fn record(&mut self, data: &[u8], pos: bool) -> Vec<Step> {
        self.steps.clear();
        let end = match self.apply(data, pos) {
            Ok(kern) => Step::Done(kern),
            Err(error) => Step::Fail(error),
        };
        self.steps.push(end);
        std::mem::take(&mut self.steps)
    }

    fn apply(&mut self, data: &[u8], pos: bool) -> Result<bool> {
        if u32_at(data, 0)? != 0x0001_0000 {
            return Err(UNSUPPORTED);
        }
        let scripts = child(data, 4, 10)?;
        let features = child(data, 6, 10)?;
        let lookups = child(data, 8, 10)?;
        let records = array(scripts, 0, 6)?;
        self.spend(1 + records.len() / 6)?;
        let mut arab = None;
        for (i, record) in records.as_chunks::<6>().0.iter().enumerate() {
            if &record[..4] == b"arab" {
                if arab.is_some() {
                    return Err(INVALID);
                }
                arab = Some(child(scripts, 6 + i * 6, 2 + records.len())?);
            }
        }
        let script = arab.ok_or(UNSUPPORTED)?;
        let languages = array(script, 2, 6)?;
        let lang = child(script, 0, 4 + languages.len())?;
        if word(lang, 0)? != 0 || word(lang, 2)? != 0xffff {
            return Err(UNSUPPORTED);
        }
        let indices = array(lang, 4, 2)?;
        let directory = array(features, 0, 6)?;
        let offsets = array(lookups, 0, 2)?;
        self.spend(indices.len() / 2)?;
        let mut plan = [None; STAGES.len()];
        for entry in indices.as_chunks::<2>().0 {
            let start = word(entry, 0)? * 6;
            let tag = directory.get(start..start + 4).ok_or(INVALID)?;
            let stage = STAGES.iter().position(|&t| t == tag).ok_or(UNSUPPORTED)?;
            if (stage >= 10) != pos {
                return Err(UNSUPPORTED);
            }
            let feature = child(features, start + 6, 2 + directory.len())?;
            if word(feature, 0)? != 0 || plan[stage].replace(array(feature, 2, 2)?).is_some() {
                return Err(INVALID);
            }
        }
        for (stage, list) in plan.iter().enumerate() {
            let Some(list) = list else { continue };
            if list.is_empty() {
                return Err(INVALID);
            }
            self.spend(list.len() / 2)?;
            let mut previous = None;
            for index in list.as_chunks::<2>().0 {
                let id = word(index, 0)?;
                if id >= offsets.len() / 2 || previous.is_some_and(|last| id <= last) {
                    return Err(INVALID);
                }
                previous = Some(id);
                let lookup = child(lookups, 2 + 2 * id, 2 + offsets.len())?;
                let form = (2..=5).contains(&stage).then_some(STAGES[stage]);
                self.lookup(data, lookup, pos, form)?;
            }
        }
        if !pos && plan[2].is_some() {
            self.steps.push(Step::IsolatedCheck);
        }
        Ok(plan[10].is_some())
    }

    fn lookup(
        &mut self,
        table: &[u8],
        lookup: &[u8],
        pos: bool,
        form: Option<&[u8; 4]>,
    ) -> Result<()> {
        let kind = word(lookup, 0)?;
        let flags = word(lookup, 2)?;
        let offsets = array(lookup, 4, 2)?;
        if flags & !9 != 0 || offsets.is_empty() || (form.is_some() && kind != 1) {
            return Err(UNSUPPORTED);
        }
        self.spend(offsets.len() / 2)?;
        self.steps.push(Step::Lookup);
        for i in 0..offsets.len() / 2 {
            let sub = child(lookup, 6 + i * 2, 6 + offsets.len())?;
            let format = word(sub, 0)?;
            // These formats all put first-input coverage at byte two.
            let header = match (pos, kind, format) {
                (_, 1, 1) => 6,
                (false, 1, 2) | (false, 4, 1) => 6 + array(sub, 4, 2)?.len(),
                (false, 6, 2) => 12 + array(sub, 10, 2)?.len(),
                (true, 2, 1) => 10 + array(sub, 8, 2)?.len(),
                (true, 2, 2) => 16,
                (true, 4..=6, 1) => 12,
                _ => return Err(UNSUPPORTED),
            };
            let cov = child(sub, 2, header)?;
            let covered = self.validate_coverage(cov, (!pos && kind == 1).then_some(sub))?;
            self.steps.push(Step::Subtable {
                sub: offset_in(table, sub),
                cov: offset_in(table, cov),
                covered,
                flags: flags as u16,
                form: form.copied(),
            });
        }
        Ok(())
    }

    /// Validates a coverage table and returns the glyphs it covers.
    fn validate_coverage(&mut self, cov: &[u8], single: Option<&[u8]>) -> Result<GlyphSet> {
        let stride = match word(cov, 0)? {
            1 => 2,
            2 => 6,
            _ => return Err(INVALID),
        };
        let records = array(cov, 2, stride)?;
        self.spend(1 + records.len() / stride)?;
        let mut total = 0;
        let mut previous = None;
        let mut covered = GlyphSet::new(self.count);
        for record in records.chunks_exact(stride) {
            let first = u16_at(record, 0)?;
            let last = if stride == 6 {
                if word(record, 4)? != total {
                    return Err(INVALID);
                }
                u16_at(record, 2)?
            } else {
                first
            };
            if first > last || last >= self.count || previous.is_some_and(|p| p >= first) {
                return Err(INVALID);
            }
            let length = usize::from(last - first) + 1;
            if let Some(sub) = single {
                self.spend(length)?;
                for (i, glyph) in (first..=last).enumerate() {
                    let target = gsub::single_target(sub, glyph, total + i)?;
                    if target == 0 || target >= self.count {
                        return Err(FontError::GlyphOutOfRange(target));
                    }
                }
            }
            covered.insert_range(first, last);
            total += length;
            previous = Some(last);
        }
        if let Some(sub) = single
            && word(sub, 0)? == 2
            && word(sub, 4)? != total
        {
            return Err(INVALID);
        }
        Ok(covered)
    }
}
