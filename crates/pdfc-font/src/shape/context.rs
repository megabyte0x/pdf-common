//! Contextual and chained contextual rule matching (OpenType 1.9,
//! "Sequence Context Format 1/2/3" and "Chained Sequence Context Format
//! 1/2/3"), shared by GSUB types 5/6 and GPOS types 7/8.

use crate::reader::u16_at;
use crate::shape::accel::SubAccel;
use crate::shape::buffer::{Filter, Glyphs, Info, MATCH_MAX, Matched};

/// How the values of a rule's sequence arrays are compared with glyphs.
#[derive(Clone, Copy)]
enum By {
    /// Values are glyph ids.
    Glyph,
    /// Values are classes in the class definition at this offset.
    Class(usize),
    /// Values are offsets (from `base`) of coverage tables.
    Coverage(usize),
}

impl By {
    #[inline(always)]
    fn matches(self, acc: &SubAccel, data: &[u8], value: u16, info: &Info) -> bool {
        match self {
            Self::Glyph => info.glyph == value,
            Self::Class(at) => acc.class_of(data, at, info.glyph) == value,
            Self::Coverage(base) => acc
                .coverage(data, base + usize::from(value), info.glyph)
                .is_some(),
        }
    }
}

/// A sequence array: `count` 16-bit values at `at`.
#[derive(Clone, Copy)]
struct Seq {
    at: usize,
    count: usize,
    by: By,
}

impl Seq {
    #[inline(always)]
    fn value(&self, data: &[u8], k: usize) -> u16 {
        u16_at(data, self.at + 2 * k).unwrap_or(0)
    }
}

/// A successful match: input positions and the lookup records to apply.
pub(crate) struct Match {
    pub(crate) input: Matched,
    /// Absolute offset and count of the `SequenceLookupRecords`.
    pub(crate) records: (usize, usize),
}

/// Matches `input` (whose first element is the glyph at `cursor` and is
/// not stored), then `backtrack` and `lookahead`.
#[allow(clippy::too_many_arguments)]
fn match_rule<G: Glyphs + ?Sized>(
    data: &[u8],
    acc: &SubAccel,
    filter: &Filter<'_>,
    glyphs: &G,
    cursor: usize,
    backtrack: Option<Seq>,
    input: Seq,
    lookahead: Option<Seq>,
) -> Option<Matched> {
    if input.count + 1 > MATCH_MAX {
        return None;
    }
    let input_pred =
        |k: usize, info: &Info| input.by.matches(acc, data, input.value(data, k - 1), info);
    let last = filter.scan_forward(glyphs, cursor, input.count, input_pred)?;
    let context = filter.for_context();
    if let Some(b) = backtrack
        && b.count > 0
    {
        context.scan_backward(glyphs, cursor, b.count, |k, info| {
            b.by.matches(acc, data, b.value(data, k - 1), info)
        })?;
    }
    if let Some(l) = lookahead
        && l.count > 0
    {
        context.scan_forward(glyphs, last, l.count, |k, info| {
            l.by.matches(acc, data, l.value(data, k - 1), info)
        })?;
    }
    // The matched input positions, only now that the rule applies.
    let mut m = Matched::new(cursor);
    let collected = filter.collect_forward(glyphs, cursor, input.count, &mut m, input_pred);
    debug_assert!(collected && m.last() == last);
    collected.then_some(m)
}

/// Tries a (non-chained) sequence context subtable at `cursor`.
pub(crate) fn match_context<G: Glyphs + ?Sized>(
    data: &[u8],
    acc: &SubAccel,
    filter: &Filter<'_>,
    glyphs: &G,
    cursor: usize,
    sub: usize,
) -> Option<Match> {
    let first = glyphs.at(cursor);
    match u16_at(data, sub).ok()? {
        1 | 2 => {
            let format = u16_at(data, sub).ok()?;
            let cov = acc.coverage(
                data,
                sub + usize::from(u16_at(data, sub + 2).ok()?),
                first.glyph,
            )?;
            let (by, set_index, sets_at) = if format == 1 {
                (By::Glyph, cov, sub + 4)
            } else {
                let cd = sub + usize::from(u16_at(data, sub + 4).ok()?);
                (By::Class(cd), acc.class_of(data, cd, first.glyph), sub + 6)
            };
            let set_count = u16_at(data, sets_at).ok()?;
            if set_index >= set_count {
                return None;
            }
            let set_off = usize::from(u16_at(data, sets_at + 2 + 2 * usize::from(set_index)).ok()?);
            if set_off == 0 {
                return None;
            }
            let set = sub + set_off;
            let rules = usize::from(u16_at(data, set).ok()?);
            for r in 0..rules {
                filter.ops.spend(1).ok()?;
                let rule = set + usize::from(u16_at(data, set + 2 + 2 * r).ok()?);
                let glyph_count = usize::from(u16_at(data, rule).ok()?);
                let records = usize::from(u16_at(data, rule + 2).ok()?);
                if glyph_count == 0 {
                    continue;
                }
                let input = Seq {
                    at: rule + 4,
                    count: glyph_count - 1,
                    by,
                };
                if let Some(m) = match_rule(data, acc, filter, glyphs, cursor, None, input, None) {
                    let rec_at = rule + 4 + 2 * (glyph_count - 1);
                    return Some(Match {
                        input: m,
                        records: (rec_at, records),
                    });
                }
            }
            None
        }
        3 => {
            let glyph_count = usize::from(u16_at(data, sub + 2).ok()?);
            let records = usize::from(u16_at(data, sub + 4).ok()?);
            if glyph_count == 0 {
                return None;
            }
            let first_cov = sub + usize::from(u16_at(data, sub + 6).ok()?);
            acc.coverage(data, first_cov, first.glyph)?;
            let input = Seq {
                at: sub + 8,
                count: glyph_count - 1,
                by: By::Coverage(sub),
            };
            let m = match_rule(data, acc, filter, glyphs, cursor, None, input, None)?;
            Some(Match {
                input: m,
                records: (sub + 6 + 2 * glyph_count, records),
            })
        }
        _ => None,
    }
}

/// Tries a chained sequence context subtable at `cursor`.
pub(crate) fn match_chain<G: Glyphs + ?Sized>(
    data: &[u8],
    acc: &SubAccel,
    filter: &Filter<'_>,
    glyphs: &G,
    cursor: usize,
    sub: usize,
) -> Option<Match> {
    let first = glyphs.at(cursor);
    let format = u16_at(data, sub).ok()?;
    match format {
        1 | 2 => {
            let cov = acc.coverage(
                data,
                sub + usize::from(u16_at(data, sub + 2).ok()?),
                first.glyph,
            )?;
            let (bys, set_index, sets_at) = if format == 1 {
                ([By::Glyph; 3], cov, sub + 4)
            } else {
                let cd = |o: usize| -> Option<usize> {
                    let off = usize::from(u16_at(data, sub + o).ok()?);
                    Some(if off == 0 { 0 } else { sub + off })
                };
                let (b, i, l) = (cd(4)?, cd(6)?, cd(8)?);
                (
                    [By::Class(b), By::Class(i), By::Class(l)],
                    acc.class_of(data, i, first.glyph),
                    sub + 10,
                )
            };
            let set_count = u16_at(data, sets_at).ok()?;
            if set_index >= set_count {
                return None;
            }
            let set_off = usize::from(u16_at(data, sets_at + 2 + 2 * usize::from(set_index)).ok()?);
            if set_off == 0 {
                return None;
            }
            let set = sub + set_off;
            let rules = usize::from(u16_at(data, set).ok()?);
            for r in 0..rules {
                filter.ops.spend(1).ok()?;
                let rule = set + usize::from(u16_at(data, set + 2 + 2 * r).ok()?);
                if let Some(found) = chain_rule(data, acc, filter, glyphs, cursor, rule, bys) {
                    return Some(found);
                }
            }
            None
        }
        3 => {
            let by = By::Coverage(sub);
            let bc = usize::from(u16_at(data, sub + 2).ok()?);
            let backtrack = Seq {
                at: sub + 4,
                count: bc,
                by,
            };
            let input_at = sub + 4 + 2 * bc;
            let ic = usize::from(u16_at(data, input_at).ok()?);
            if ic == 0 {
                return None;
            }
            let first_cov = sub + usize::from(u16_at(data, input_at + 2).ok()?);
            acc.coverage(data, first_cov, first.glyph)?;
            let input = Seq {
                at: input_at + 4,
                count: ic - 1,
                by,
            };
            let la_at = input_at + 2 + 2 * ic;
            let lc = usize::from(u16_at(data, la_at).ok()?);
            let lookahead = Seq {
                at: la_at + 2,
                count: lc,
                by,
            };
            let rec_at = la_at + 2 + 2 * lc;
            let records = usize::from(u16_at(data, rec_at).ok()?);
            let m = match_rule(
                data,
                acc,
                filter,
                glyphs,
                cursor,
                Some(backtrack),
                input,
                Some(lookahead),
            )?;
            Some(Match {
                input: m,
                records: (rec_at + 2, records),
            })
        }
        _ => None,
    }
}

/// Matches one `ChainedSequenceRule` (format 1 or 2).
fn chain_rule<G: Glyphs + ?Sized>(
    data: &[u8],
    acc: &SubAccel,
    filter: &Filter<'_>,
    glyphs: &G,
    cursor: usize,
    rule: usize,
    bys: [By; 3],
) -> Option<Match> {
    let bc = usize::from(u16_at(data, rule).ok()?);
    let backtrack = Seq {
        at: rule + 2,
        count: bc,
        by: bys[0],
    };
    let input_at = rule + 2 + 2 * bc;
    let ic = usize::from(u16_at(data, input_at).ok()?);
    if ic == 0 {
        return None;
    }
    let input = Seq {
        at: input_at + 2,
        count: ic - 1,
        by: bys[1],
    };
    let la_at = input_at + 2 + 2 * (ic - 1);
    let lc = usize::from(u16_at(data, la_at).ok()?);
    let lookahead = Seq {
        at: la_at + 2,
        count: lc,
        by: bys[2],
    };
    let rec_at = la_at + 2 + 2 * lc;
    let records = usize::from(u16_at(data, rec_at).ok()?);
    let m = match_rule(
        data,
        acc,
        filter,
        glyphs,
        cursor,
        Some(backtrack),
        input,
        Some(lookahead),
    )?;
    Some(Match {
        input: m,
        records: (rec_at + 2, records),
    })
}
