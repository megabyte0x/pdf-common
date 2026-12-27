//! Glyph substitution (OpenType 1.9, "GSUB — Glyph Substitution Table"):
//! lookup types 1 to 8, applied to a [`SubstBuffer`].

use crate::error::{FontError, Result};
use crate::reader::u16_at;
use crate::shape::accel::{AccelStore, LigatureEntry, LigatureSets, SubAccel};
use crate::shape::buffer::{
    Candidate, Filter, Glyphs, Info, LIGATED, MASK_GLOBAL, MATCH_MAX, Matched, Skip, SubstBuffer,
};
use crate::shape::context::{self, Match};
use crate::shape::lookups::Lookup;
use crate::tables::gdef::{Gdef, props};

/// Applies GSUB lookups and keeps the work budget.
pub(crate) struct Gsub<'a> {
    pub(crate) data: &'a [u8],
    pub(crate) gdef: &'a Gdef,
    pub(crate) lookups: &'a [Lookup],
    /// Dense table copies for the lookups.
    pub(crate) store: &'a AccelStore,
    /// Remaining operations before layout gives up.
    pub(crate) ops: &'a super::Operations,
    pub(crate) gdef_data: &'a [u8],
    /// Largest number of glyphs the buffer may grow to.
    pub(crate) max_len: usize,
    /// Nesting allowed for contextual lookups.
    pub(crate) max_depth: u32,
}

impl<'a> Gsub<'a> {
    fn filter(&self, lookup: &Lookup) -> Filter<'a> {
        Filter {
            data: self.gdef_data,
            ops: self.ops,
            gdef: self.gdef,
            flags: lookup.flags,
            mark_set: lookup.mark_set,
            ignore_zwnj: false,
            ignore_hidden: false,
        }
    }

    /// Applies lookup `index` to the whole buffer; `value` is the feature
    /// value (alternate number for type 3).
    pub(crate) fn apply_lookup(
        &mut self,
        index: u16,
        value: u32,
        buf: &mut SubstBuffer,
        form: Option<u8>,
        mask: u8,
    ) -> Result<()> {
        let lookups = self.lookups;
        let Some(lookup) = lookups.get(usize::from(index)) else {
            return Ok(());
        };
        if lookup.subtables.is_empty() {
            return Ok(());
        }
        if lookup.kind == 8 {
            return self.apply_reverse(lookup, buf, form, mask);
        }
        if !buf.info.iter().any(|g| lookup.first.contains(g.glyph)) {
            self.ops.spend(buf.info.len())?;
            return Ok(());
        }
        let filter = self.filter(lookup);
        let check_mask = mask != MASK_GLOBAL;
        buf.start_pass();
        while buf.has_current() {
            // Glyphs no subtable starts at cost one operation each.
            let outside = buf.run_outside(&lookup.first);
            if outside > 0 {
                self.ops.spend(outside)?;
                buf.next_glyphs(outside);
                if !buf.has_current() {
                    break;
                }
            }
            self.ops.spend(1)?;
            let cur = buf.cur();
            if (!check_mask || cur.mask & mask != 0)
                && form.is_none_or(|f| f == cur.form)
                && filter.accepts(cur)
                && self.apply_at(lookup, value, buf, self.max_depth)?
            {
                continue;
            }
            buf.next_glyph();
        }
        buf.finish_pass();
        Ok(())
    }

    /// Tries the subtables of `lookup` at the cursor.
    fn apply_at(
        &mut self,
        lookup: &Lookup,
        value: u32,
        buf: &mut SubstBuffer,
        depth: u32,
    ) -> Result<bool> {
        let accel = lookup.accel(self.store, self.data, false);
        for (index, &sub) in lookup.subtables.iter().enumerate() {
            self.ops.spend(1)?;
            let acc = accel.subtable(index);
            if self.apply_subtable(lookup, sub, acc, value, buf, depth)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn apply_subtable(
        &mut self,
        lookup: &Lookup,
        sub: usize,
        acc: &SubAccel,
        value: u32,
        buf: &mut SubstBuffer,
        depth: u32,
    ) -> Result<bool> {
        let data = self.data;
        let glyph = buf.cur().glyph;
        match lookup.kind {
            1..=4 => {
                let Some(cov) = u16_at(data, sub + 2)
                    .ok()
                    .and_then(|o| acc.coverage(data, sub + usize::from(o), glyph))
                else {
                    return Ok(false);
                };
                let cov = usize::from(cov);
                Ok(match lookup.kind {
                    1 => self.single(sub, cov, buf),
                    2 => self.multiple(sub, cov, buf)?,
                    3 => self.alternate(sub, cov, value, buf),
                    _ => self.ligature(lookup, sub, acc, cov, buf)?,
                })
            }
            5 | 6 => {
                let filter = self.filter(lookup);
                let found = if lookup.kind == 5 {
                    context::match_context(data, acc, &filter, buf, buf.out_len(), sub)
                } else {
                    context::match_chain(data, acc, &filter, buf, buf.out_len(), sub)
                };
                let Some(found) = found else {
                    return Ok(false);
                };
                self.apply_records(&found, value, buf, depth)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Sets the glyph under the cursor, updating its class.
    fn set_glyph(&self, info: &mut Info, glyph: u16, class_guess: u16) {
        info.glyph = glyph;
        if self.gdef.has_glyph_classes() {
            info.props = self
                .gdef
                .glyph_props
                .get(usize::from(glyph))
                .copied()
                .unwrap_or(0);
        } else if class_guess != 0 {
            info.props = class_guess;
        }
    }

    fn single(&self, sub: usize, cov: usize, buf: &mut SubstBuffer) -> bool {
        let Ok(new) = single_target(&self.data[sub..], buf.cur().glyph, cov) else {
            return false;
        };
        let mut info = *buf.cur();
        self.set_glyph(&mut info, new, 0);
        *buf.cur_mut() = info;
        buf.next_glyph();
        true
    }

    fn multiple(&mut self, sub: usize, cov: usize, buf: &mut SubstBuffer) -> Result<bool> {
        let data = self.data;
        let count = usize::from(u16_at(data, sub + 4).unwrap_or(0));
        if u16_at(data, sub).ok() != Some(1) || cov >= count {
            return Ok(false);
        }
        let Ok(off) = u16_at(data, sub + 6 + 2 * cov) else {
            return Ok(false);
        };
        let seq = sub + usize::from(off);
        let Ok(n) = u16_at(data, seq) else {
            return Ok(false);
        };
        let n = usize::from(n);
        if u16_at(data, seq + 2 * n).is_err() {
            return Ok(false);
        }
        match n {
            0 => buf.delete_glyph(self.ops)?,
            1 => {
                let mut info = *buf.cur();
                self.set_glyph(&mut info, u16_at(data, seq + 2).unwrap_or(0), 0);
                *buf.cur_mut() = info;
                buf.next_glyph();
            }
            _ => {
                if buf.count() + n - 1 > self.max_len {
                    return Err(FontError::LimitExceeded("layout glyph count"));
                }
                let cur = *buf.cur();
                let guess = if cur.props & props::LIGATURE != 0 {
                    props::BASE
                } else {
                    0
                };
                self.ops.spend(n)?;
                let items = (0..n).map(|k| {
                    let mut info = cur;
                    self.set_glyph(&mut info, u16_at(data, seq + 2 + 2 * k).unwrap_or(0), guess);
                    info
                });
                let items: Vec<Info> = items.collect();
                buf.replace_with(items.into_iter());
            }
        }
        Ok(true)
    }

    fn alternate(&self, sub: usize, cov: usize, value: u32, buf: &mut SubstBuffer) -> bool {
        let data = self.data;
        let count = usize::from(u16_at(data, sub + 4).unwrap_or(0));
        if u16_at(data, sub).ok() != Some(1) || cov >= count {
            return false;
        }
        let Ok(off) = u16_at(data, sub + 6 + 2 * cov) else {
            return false;
        };
        let set = sub + usize::from(off);
        let n = u16_at(data, set).unwrap_or(0);
        if value == 0 || value > u32::from(n) {
            return false;
        }
        let Ok(glyph) = u16_at(data, set + 2 * value as usize) else {
            return false;
        };
        let mut info = *buf.cur();
        self.set_glyph(&mut info, glyph, 0);
        *buf.cur_mut() = info;
        buf.next_glyph();
        true
    }

    fn ligature(
        &mut self,
        lookup: &Lookup,
        sub: usize,
        acc: &SubAccel,
        cov: usize,
        buf: &mut SubstBuffer,
    ) -> Result<bool> {
        if let Some(sets) = &acc.ligatures {
            return self.ligature_decoded(lookup, sets, cov, buf);
        }
        let data = self.data;
        let count = usize::from(u16_at(data, sub + 4).unwrap_or(0));
        if u16_at(data, sub).ok() != Some(1) || cov >= count {
            return Ok(false);
        }
        let Ok(off) = u16_at(data, sub + 6 + 2 * cov) else {
            return Ok(false);
        };
        let set = sub + usize::from(off);
        let ligs = usize::from(u16_at(data, set).unwrap_or(0));
        let filter = self.filter(lookup);
        let cursor = buf.out_len();
        // Every ligature's second component is first compared with the
        // same glyph: find it once.
        let second = filter.first_after(buf, cursor);
        for i in 0..ligs {
            self.ops.spend(1)?;
            let Ok(off) = u16_at(data, set + 2 + 2 * i) else {
                return Ok(false);
            };
            let lig = set + usize::from(off);
            let (Ok(glyph), Ok(comps)) = (u16_at(data, lig), u16_at(data, lig + 2)) else {
                continue;
            };
            let comps = usize::from(comps);
            if comps == 0 || comps > MATCH_MAX {
                continue;
            }
            if comps == 1 {
                self.single_component(glyph, buf);
                return Ok(true);
            }
            // scan_forward fails at the second component, spending one
            // operation per glyph visited; spend the same, as it would
            // ignore running out.
            if fails_at_second(second, u16_at(data, lig + 4).ok()) {
                let _ = self.ops.spend(second.visited);
                continue;
            }
            if self.try_ligature(&filter, buf, cursor, lig)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// [`Gsub::ligature`] over decoded sets. Ligatures that fail before
    /// one is tried in full are charged together: the same operations
    /// as one by one, and exhaustion fails the layout either way.
    fn ligature_decoded(
        &mut self,
        lookup: &Lookup,
        sets: &LigatureSets,
        cov: usize,
        buf: &mut SubstBuffer,
    ) -> Result<bool> {
        let Some((summary, entries)) = sets.set(cov) else {
            return Ok(false);
        };
        let filter = self.filter(lookup);
        let cursor = buf.out_len();
        let candidate = filter.first_after(buf, cursor);
        // No ligature of the set has the next glyph as second component:
        // all fail, each charged what the walk below would charge.
        let none_match = !summary.special
            && match candidate.glyph {
                None => true,
                Some((glyph, Skip::No)) => {
                    sets.seconds.covers(glyph) && !sets.seconds.contains(glyph)
                }
                Some(_) => false,
            };
        if none_match {
            let many = summary.many as usize;
            self.ops.spend(
                entries
                    .len()
                    .saturating_add(many.saturating_mul(candidate.visited)),
            )?;
            return Ok(false);
        }
        let mut owed = 0usize;
        for &entry in entries {
            match entry {
                LigatureEntry::Stop => {
                    self.ops.spend(owed.saturating_add(1))?;
                    return Ok(false);
                }
                LigatureEntry::Skip => owed = owed.saturating_add(1),
                LigatureEntry::Single(glyph) => {
                    self.ops.spend(owed.saturating_add(1))?;
                    self.single_component(glyph, buf);
                    return Ok(true);
                }
                LigatureEntry::Many {
                    at,
                    second: component,
                } => {
                    if fails_at_second(candidate, component) {
                        owed = owed.saturating_add(1).saturating_add(candidate.visited);
                        continue;
                    }
                    self.ops.spend(owed.saturating_add(1))?;
                    owed = 0;
                    if self.try_ligature(&filter, buf, cursor, at)? {
                        return Ok(true);
                    }
                }
            }
        }
        self.ops.spend(owed)?;
        Ok(false)
    }

    /// Replaces the glyph under the cursor by a one-component ligature.
    fn single_component(&self, glyph: u16, buf: &mut SubstBuffer) {
        let mut info = *buf.cur();
        self.set_glyph(&mut info, glyph, 0);
        *buf.cur_mut() = info;
        buf.next_glyph();
    }

    /// Matches the ligature table at `lig` (two or more components) at the
    /// cursor and ligates on success.
    fn try_ligature(
        &mut self,
        filter: &Filter<'_>,
        buf: &mut SubstBuffer,
        cursor: usize,
        lig: usize,
    ) -> Result<bool> {
        let data = self.data;
        let (Ok(glyph), Ok(comps)) = (u16_at(data, lig), u16_at(data, lig + 2)) else {
            return Ok(false);
        };
        let comps = usize::from(comps);
        debug_assert!((2..=MATCH_MAX).contains(&comps));
        let component =
            |k: usize, info: &Info| u16_at(data, lig + 2 + 2 * k).is_ok_and(|g| g == info.glyph);
        if filter
            .scan_forward(buf, cursor, comps - 1, component)
            .is_none()
        {
            return Ok(false);
        }
        // The component positions, only now that the ligature applies.
        let mut m = Matched::new(cursor);
        if !filter.collect_forward(buf, cursor, comps - 1, &mut m, component) {
            return Ok(false);
        }
        let first = buf.at(m.at[0]);
        let mut is_mark = first.is_mark();
        let mut is_base = first.props & props::BASE != 0;
        for &position in &m.at[1..m.len] {
            if !buf.at(position).is_mark() {
                is_mark = false;
                is_base = false;
                break;
            }
        }
        let guess = if !is_mark && !is_base {
            props::LIGATURE
        } else {
            0
        };
        let mut info = *buf.cur();
        self.set_glyph(&mut info, glyph, guess);
        info.flags |= LIGATED;
        buf.ligate(&m, info, self.ops)?;
        Ok(true)
    }

    /// Applies the lookup records of a contextual match.
    fn apply_records(
        &mut self,
        found: &Match,
        value: u32,
        buf: &mut SubstBuffer,
        depth: u32,
    ) -> Result<()> {
        let data = self.data;
        let mut pos = found.input.at;
        let mut count = found.input.len as isize;
        let mut end = found.input.last() as isize + 1;
        let (rec_at, records) = found.records;
        for r in 0..records {
            self.ops.spend(1)?;
            let (Ok(seq), Ok(index)) = (
                u16_at(data, rec_at + 4 * r),
                u16_at(data, rec_at + 4 * r + 2),
            ) else {
                break;
            };
            let idx = usize::from(seq);
            if idx as isize >= count {
                continue;
            }
            let orig_len = buf.count();
            if pos[idx] >= orig_len {
                continue;
            }
            buf.move_to(pos[idx], self.ops)?;
            if depth == 0 || !self.apply_nested(index, value, buf, depth - 1)? {
                continue;
            }
            let mut delta = buf.count() as isize - orig_len as isize;
            if delta == 0 {
                continue;
            }
            end += delta;
            if end < pos[idx] as isize {
                delta += pos[idx] as isize - end;
                end = pos[idx] as isize;
            }
            let mut next = idx as isize + 1;
            if delta > 0 {
                if delta + count > MATCH_MAX as isize {
                    break;
                }
            } else {
                delta = delta.max(next - count);
                next -= delta;
            }
            let (from, to) = (next as usize, (next + delta) as usize);
            let tail = (count - next) as usize;
            pos.copy_within(from..from + tail, to);
            next += delta;
            count += delta;
            for j in idx + 1..next as usize {
                pos[j] = pos[j - 1] + 1;
            }
            for p in &mut pos[next as usize..count as usize] {
                *p = (*p as isize + delta) as usize;
            }
        }
        buf.move_to(end.max(0) as usize, self.ops)?;
        Ok(())
    }

    /// Applies lookup `index` once at the cursor (from a contextual rule).
    fn apply_nested(
        &mut self,
        index: u16,
        value: u32,
        buf: &mut SubstBuffer,
        depth: u32,
    ) -> Result<bool> {
        self.ops.spend(1)?;
        let lookups = self.lookups;
        let Some(lookup) = lookups.get(usize::from(index)) else {
            return Ok(false);
        };
        if lookup.kind == 8 || !buf.has_current() || !lookup.first.contains(buf.cur().glyph) {
            return Ok(false);
        }
        self.apply_at(lookup, value, buf, depth)
    }

    /// Lookup type 8, applied from the end of the buffer to the start.
    fn apply_reverse(
        &mut self,
        lookup: &Lookup,
        buf: &mut SubstBuffer,
        form: Option<u8>,
        mask: u8,
    ) -> Result<()> {
        let data = self.data;
        buf.start_pass();
        let filter = self.filter(lookup);
        let check_mask = mask != MASK_GLOBAL;
        let mut i = buf.info.len();
        while i > 0 {
            i -= 1;
            self.ops.spend(1)?;
            let cur = &buf.info[i];
            if !lookup.first.contains(cur.glyph)
                || (check_mask && cur.mask & mask == 0)
                || form.is_some_and(|f| f != cur.form)
                || !filter.accepts(cur)
            {
                continue;
            }
            let cur = *cur;
            let accel = lookup.accel(self.store, data, false);
            for (index, &sub) in lookup.subtables.iter().enumerate() {
                self.ops.spend(1)?;
                let acc = accel.subtable(index);
                if let Some(glyph) = reverse_match(data, acc, &filter, &buf.info, i, sub) {
                    let mut info = cur;
                    self.set_glyph(&mut info, glyph, 0);
                    buf.info[i] = info;
                    break;
                }
            }
        }
        Ok(())
    }
}

/// Whether a forward scan for a ligature whose second component is
/// `component` stops at its first candidate glyph without a match.
fn fails_at_second(candidate: Candidate, component: Option<u16>) -> bool {
    match candidate.glyph {
        None => true,
        Some((glyph, Skip::No)) => component != Some(glyph),
        Some(_) => false,
    }
}

/// Matches a reverse chaining single substitution subtable at `i`.
fn reverse_match(
    data: &[u8],
    acc: &SubAccel,
    filter: &Filter<'_>,
    info: &[Info],
    i: usize,
    sub: usize,
) -> Option<u16> {
    if u16_at(data, sub).ok()? != 1 {
        return None;
    }
    let cov = acc.coverage(
        data,
        sub + usize::from(u16_at(data, sub + 2).ok()?),
        info[i].glyph,
    )?;
    let bc = usize::from(u16_at(data, sub + 4).ok()?);
    let la_at = sub + 6 + 2 * bc;
    let lc = usize::from(u16_at(data, la_at).ok()?);
    let subst_at = la_at + 2 + 2 * lc;
    let n = u16_at(data, subst_at).ok()?;
    if cov >= n {
        return None;
    }
    let ctx = filter.for_context();
    let test = |at: usize| {
        move |k: usize, g: &Info| {
            u16_at(data, at + 2 * (k - 1)).is_ok_and(|off| {
                acc.coverage(data, sub + usize::from(off), g.glyph)
                    .is_some()
            })
        }
    };
    if bc > 0 {
        ctx.scan_backward(info, i, bc, test(sub + 6))?;
    }
    if lc > 0 {
        ctx.scan_forward(info, i, lc, test(la_at + 2))?;
    }
    u16_at(data, subst_at + 2 + 2 * usize::from(cov)).ok()
}

/// `SingleSubst` format 1 uses addition modulo 65536. The strict caller
/// additionally checks the result against the face's glyph count.
pub(super) fn single_target(data: &[u8], glyph: u16, index: usize) -> Result<u16> {
    match u16_at(data, 0)? {
        1 => Ok(glyph.wrapping_add(u16_at(data, 4)?)),
        2 if index < usize::from(u16_at(data, 4)?) => u16_at(data, 6 + 2 * index),
        _ => Err(FontError::Invalid("single substitution")),
    }
}
