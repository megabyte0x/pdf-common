//! Glyph positioning (OpenType 1.9, "GPOS — Glyph Positioning Table"):
//! single, pair, cursive, mark-to-base, mark-to-mark and (chained)
//! contextual positioning. Ligature anchors use the component skipped by GSUB.

use crate::error::{FontError, Result};

use crate::reader::{i16_at, u16_at};
use crate::shape::accel::{AccelStore, PairHeader, SubAccel, value_len};
use crate::shape::buffer::{Filter, Info, MATCH_MAX};
use crate::shape::context::{self, Match};
use crate::shape::lookups::Lookup;
use crate::tables::gdef::Gdef;
use crate::tables::layout::flag;

pub(super) const POSITION_LIMIT: FontError = FontError::LimitExceeded("glyph position");

/// Attachment kinds recorded on a glyph.
pub(crate) const ATTACH_MARK: u8 = 1;
/// Cursive attachment.
pub(crate) const ATTACH_CURSIVE: u8 = 2;

/// Position of one glyph, in font units.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Pos {
    pub(crate) x_advance: i32,
    pub(crate) y_advance: i32,
    pub(crate) x_offset: i32,
    pub(crate) y_offset: i32,
    /// Relative index of the glyph this one is attached to (0: none).
    pub(crate) chain: i32,
    /// [`ATTACH_MARK`] or [`ATTACH_CURSIVE`].
    pub(crate) attach: u8,
}

/// Applies GPOS lookups.
pub(crate) struct Gpos<'a> {
    pub(crate) data: &'a [u8],
    pub(crate) gdef: &'a Gdef,
    pub(crate) lookups: &'a [Lookup],
    /// Dense table copies for the lookups.
    pub(crate) store: &'a AccelStore,
    pub(crate) ops: &'a super::Operations,
    pub(crate) gdef_data: &'a [u8],
    pub(crate) max_depth: u32,
    /// Set once any attachment was made.
    pub(crate) attached: bool,
    pub(crate) rtl: bool,
    /// The second glyph of a pair at a cursor position, with the glyphs
    /// visited to find it, shared by the subtables of one lookup there.
    pub(crate) pair_next: Option<(usize, Option<usize>, usize)>,
}

/// The glyphs being positioned and the cursor.
pub(crate) struct PosBuffer<'b> {
    pub(crate) info: &'b [Info],
    pub(crate) pos: &'b mut [Pos],
    pub(crate) idx: usize,
}

impl<'a> Gpos<'a> {
    fn filter(&self, flags: u16, mark_set: u16) -> Filter<'a> {
        Filter {
            data: self.gdef_data,
            ops: self.ops,
            gdef: self.gdef,
            flags,
            mark_set,
            ignore_zwnj: true,
            ignore_hidden: true,
        }
    }

    /// Applies lookup `index` to the whole buffer.
    pub(crate) fn apply_lookup(&mut self, index: u16, buf: &mut PosBuffer<'_>) -> Result<()> {
        let lookups = self.lookups;
        let Some(lookup) = lookups.get(usize::from(index)) else {
            return Ok(());
        };
        if lookup.subtables.is_empty() {
            return Ok(());
        }
        let len = buf.info.len();
        if !buf.info.iter().any(|g| lookup.first.contains(g.glyph)) {
            self.ops.spend(len)?;
            return Ok(());
        }
        let filter = self.filter(lookup.flags, lookup.mark_set);
        buf.idx = 0;
        while buf.idx < len {
            // Glyphs no subtable starts at cost one operation each.
            let outside = buf.info[buf.idx..]
                .iter()
                .position(|g| lookup.first.contains(g.glyph))
                .unwrap_or(len - buf.idx);
            if outside > 0 {
                self.ops.spend(outside)?;
                buf.idx += outside;
                if buf.idx >= len {
                    break;
                }
            }
            self.ops.spend(1)?;
            if filter.accepts(&buf.info[buf.idx]) && self.apply_at(lookup, buf, self.max_depth)? {
                continue;
            }
            buf.idx += 1;
        }
        Ok(())
    }

    fn apply_at(&mut self, lookup: &Lookup, buf: &mut PosBuffer<'_>, depth: u32) -> Result<bool> {
        let accel = lookup.accel(self.store, self.data, true);
        self.pair_next = None;
        for (index, &sub) in lookup.subtables.iter().enumerate() {
            self.ops.spend(1)?;
            let acc = accel.subtable(index);
            let applied = match lookup.kind {
                1 => self.single(sub, acc, buf)?,
                2 => self.pair(lookup, sub, acc, buf)?,
                3 => self.cursive(lookup, sub, acc, buf)?,
                4 | 5 => self.mark_base(sub, acc, buf, lookup.kind == 5),
                6 => self.mark_mark(lookup, sub, acc, buf),
                7 | 8 => {
                    let filter = self.filter(lookup.flags, lookup.mark_set);
                    let found = if lookup.kind == 7 {
                        context::match_context(self.data, acc, &filter, buf.info, buf.idx, sub)
                    } else {
                        context::match_chain(self.data, acc, &filter, buf.info, buf.idx, sub)
                    };
                    match found {
                        Some(found) => {
                            self.apply_records(&found, buf, depth)?;
                            true
                        }
                        None => false,
                    }
                }
                _ => false,
            };
            if applied {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn apply_records(&mut self, found: &Match, buf: &mut PosBuffer<'_>, depth: u32) -> Result<()> {
        let data = self.data;
        let (rec_at, records) = found.records;
        let end = found.input.last() + 1;
        for r in 0..records {
            self.ops.spend(1)?;
            let (Ok(seq), Ok(index)) = (
                u16_at(data, rec_at + 4 * r),
                u16_at(data, rec_at + 4 * r + 2),
            ) else {
                break;
            };
            let seq = usize::from(seq);
            if seq >= found.input.len.min(MATCH_MAX) {
                continue;
            }
            let at = found.input.at[seq];
            if at >= buf.info.len() {
                continue;
            }
            buf.idx = at;
            if depth == 0 {
                continue;
            }
            self.ops.spend(1)?;
            let lookups = self.lookups;
            if let Some(lookup) = lookups.get(usize::from(index))
                && lookup.first.contains(buf.info[at].glyph)
            {
                self.apply_at(lookup, buf, depth - 1)?;
            }
        }
        buf.idx = end;
        Ok(())
    }

    /// Horizontal layout ignores vertical advances and device offsets.
    /// Nested lookups may adjust the same field many times.
    #[inline]
    fn apply_value(&self, format: u16, at: usize, pos: &mut Pos) -> Result<()> {
        if format == 0 {
            return Ok(());
        }
        if format & 7 == 4 {
            // The usual kerning record: horizontal advance only.
            let v = i32::from(i16_at(self.data, at).unwrap_or(0));
            pos.x_advance = pos.x_advance.checked_add(v).ok_or(POSITION_LIMIT)?;
            return Ok(());
        }
        let mut p = at;
        for (bit, target) in [
            (1, &mut pos.x_offset),
            (2, &mut pos.y_offset),
            (4, &mut pos.x_advance),
        ] {
            if format & bit != 0 {
                let v = i32::from(i16_at(self.data, p).unwrap_or(0));
                *target = target.checked_add(v).ok_or(POSITION_LIMIT)?;
                p += 2;
            }
        }
        Ok(())
    }

    fn single(&self, sub: usize, acc: &SubAccel, buf: &mut PosBuffer<'_>) -> Result<bool> {
        let data = self.data;
        let glyph = buf.info[buf.idx].glyph;
        let (Ok(format), Ok(cov_off), Ok(vf)) = (
            u16_at(data, sub),
            u16_at(data, sub + 2),
            u16_at(data, sub + 4),
        ) else {
            return Ok(false);
        };
        let Some(cov) = acc.coverage(data, sub + usize::from(cov_off), glyph) else {
            return Ok(false);
        };
        let at = match format {
            1 => sub + 6,
            2 => {
                let count = u16_at(data, sub + 6).unwrap_or(0);
                if cov >= count {
                    return Ok(false);
                }
                sub + 8 + value_len(vf) * usize::from(cov)
            }
            _ => return Ok(false),
        };
        self.apply_value(vf, at, &mut buf.pos[buf.idx])?;
        buf.idx += 1;
        Ok(true)
    }

    fn pair(
        &mut self,
        lookup: &Lookup,
        sub: usize,
        acc: &SubAccel,
        buf: &mut PosBuffer<'_>,
    ) -> Result<bool> {
        let data = self.data;
        let first = buf.info[buf.idx].glyph;
        let read;
        let header = match &acc.pair {
            Some(header) => header,
            None => match PairHeader::read(data, sub) {
                Some(header) => {
                    read = header;
                    &read
                }
                None => return Ok(false),
            },
        };
        let (vf1, vf2) = (header.value_format1, header.value_format2);
        let Some(cov) = acc.coverage(data, header.coverage, first) else {
            return Ok(false);
        };
        // Filter::next spends one operation per glyph visited and gives
        // up when they run out: spend the same for a cached answer.
        let (j, visited) = match self.pair_next {
            Some((at, j, visited)) if at == buf.idx => (j, visited),
            _ => {
                let (j, visited) = self
                    .filter(lookup.flags, lookup.mark_set)
                    .next_counted(buf.info, buf.idx);
                self.pair_next = Some((buf.idx, j, visited));
                (j, visited)
            }
        };
        if self.ops.spend(visited).is_err() {
            return Ok(false);
        }
        let Some(j) = j else {
            return Ok(false);
        };
        let second = buf.info[j].glyph;
        let (len1, len2) = (value_len(vf1), value_len(vf2));
        let values = match header.format {
            1 => {
                if cov >= header.set_count {
                    return Ok(false);
                }
                // No pair set lists the second glyph: the search fails.
                if header
                    .seconds
                    .as_ref()
                    .is_some_and(|s| s.covers(second) && !s.contains(second))
                {
                    let read = u16_at(data, sub + 10 + 2 * usize::from(cov));
                    debug_assert!(
                        read.is_err()
                            || read.is_ok_and(|off| {
                                find_pair(data, sub + usize::from(off), second, 2 + len1 + len2)
                                    .is_none()
                            })
                    );
                    return Ok(false);
                }
                let record = 2 + len1 + len2;
                let found = if let Some(sets) = &header.sets {
                    let found = sets.find(usize::from(cov), second, record);
                    debug_assert_eq!(found, {
                        let off = u16_at(data, sub + 10 + 2 * usize::from(cov));
                        off.ok()
                            .and_then(|o| find_pair(data, sub + usize::from(o), second, record))
                    });
                    found
                } else {
                    let Ok(off) = u16_at(data, sub + 10 + 2 * usize::from(cov)) else {
                        return Ok(false);
                    };
                    find_pair(data, sub + usize::from(off), second, record)
                };
                let Some(v) = found else {
                    return Ok(false);
                };
                v
            }
            2 => {
                let Some([cd1, cd2, c1n, c2n]) = header.classes else {
                    return Ok(false);
                };
                let c1 = acc.class_of(data, sub + usize::from(cd1), first);
                let c2 = acc.class_of(data, sub + usize::from(cd2), second);
                if c1 >= c1n || c2 >= c2n {
                    return Ok(false);
                }
                let record = usize::from(c1) * usize::from(c2n) + usize::from(c2);
                let Some(at) = record
                    .checked_mul(len1 + len2)
                    .and_then(|offset| (sub + 16).checked_add(offset))
                    .filter(|&at| at <= data.len())
                else {
                    return Ok(false);
                };
                at
            }
            _ => return Ok(false),
        };
        let idx = buf.idx;
        self.apply_value(vf1, values, &mut buf.pos[idx])?;
        self.apply_value(vf2, values + len1, &mut buf.pos[j])?;
        buf.idx = if len2 != 0 { j + 1 } else { j };
        Ok(true)
    }

    fn cursive(
        &mut self,
        lookup: &Lookup,
        sub: usize,
        acc: &SubAccel,
        buf: &mut PosBuffer<'_>,
    ) -> Result<bool> {
        let data = self.data;
        let j = buf.idx;
        let record = |glyph: u16| -> Option<usize> {
            let cov = acc.coverage(data, sub + usize::from(u16_at(data, sub + 2).ok()?), glyph)?;
            if cov >= u16_at(data, sub + 4).ok()? {
                return None;
            }
            Some(sub + 6 + 4 * usize::from(cov))
        };
        let anchor = |rec: Option<usize>, field: usize| -> Option<usize> {
            let off = usize::from(u16_at(data, rec? + field).ok()?);
            (off != 0).then_some(sub + off)
        };
        let Some(entry) = anchor(record(buf.info[j].glyph), 0) else {
            return Ok(false);
        };
        let filter = self.filter(lookup.flags, lookup.mark_set);
        let Some(i) = filter.prev(buf.info, j) else {
            return Ok(false);
        };
        let Some(exit) = anchor(record(buf.info[i].glyph), 2) else {
            return Ok(false);
        };
        let (Some((exit_x, exit_y)), Some((entry_x, entry_y))) =
            (read_anchor(data, exit), read_anchor(data, entry))
        else {
            return Ok(false);
        };
        let pos = &mut *buf.pos;
        if self.rtl {
            let d = exit_x.checked_add(pos[i].x_offset).ok_or(POSITION_LIMIT)?;
            pos[i].x_advance = pos[i].x_advance.checked_sub(d).ok_or(POSITION_LIMIT)?;
            pos[i].x_offset = -exit_x;
            pos[j].x_advance = entry_x.checked_add(pos[j].x_offset).ok_or(POSITION_LIMIT)?;
        } else {
            pos[i].x_advance = exit_x.checked_add(pos[i].x_offset).ok_or(POSITION_LIMIT)?;
            let d = entry_x.checked_add(pos[j].x_offset).ok_or(POSITION_LIMIT)?;
            pos[j].x_advance = pos[j].x_advance.checked_sub(d).ok_or(POSITION_LIMIT)?;
            pos[j].x_offset = -entry_x;
        }
        let (mut child, mut parent) = (i, j);
        let mut y_offset = entry_y - exit_y;
        if lookup.flags & flag::RIGHT_TO_LEFT == 0 {
            std::mem::swap(&mut child, &mut parent);
            y_offset = -y_offset;
        }
        reverse_cursive_chain(pos, child, parent, self.ops)?;
        pos[child].attach = ATTACH_CURSIVE;
        pos[child].chain =
            i32::try_from(parent as i64 - child as i64).map_err(|_| POSITION_LIMIT)?;
        pos[child].y_offset = y_offset;
        if pos[child].chain.checked_neg() == Some(pos[parent].chain) {
            pos[parent].chain = 0;
            pos[parent].y_offset = 0;
        }
        self.attached = true;
        buf.idx += 1;
        Ok(true)
    }

    fn mark_base(
        &mut self,
        sub: usize,
        acc: &SubAccel,
        buf: &mut PosBuffer<'_>,
        lig: bool,
    ) -> bool {
        let filter = self.filter(flag::IGNORE_MARKS, 0);
        let Some(base) = filter.prev(buf.info, buf.idx) else {
            return false;
        };
        self.attach_mark(sub, acc, buf, base, lig)
    }

    fn mark_mark(
        &mut self,
        lookup: &Lookup,
        sub: usize,
        acc: &SubAccel,
        buf: &mut PosBuffer<'_>,
    ) -> bool {
        let filter = self.filter(lookup.flags & !flag::IGNORE_FLAGS, lookup.mark_set);
        let Some(prev) = filter.prev(buf.info, buf.idx) else {
            return false;
        };
        if !buf.info[prev].is_mark() || buf.info[prev].component != buf.info[buf.idx].component {
            return false;
        }
        self.attach_mark(sub, acc, buf, prev, false)
    }

    /// Shared tail of mark-to-base and mark-to-mark: both subtables have
    /// the same layout (mark coverage, base coverage, class count, mark
    /// array, base array).
    fn attach_mark(
        &mut self,
        sub: usize,
        acc: &SubAccel,
        buf: &mut PosBuffer<'_>,
        target: usize,
        lig: bool,
    ) -> bool {
        let data = self.data;
        let mark = buf.idx;
        let found = (|| -> Option<(i32, i32)> {
            if u16_at(data, sub).ok()? != 1 {
                return None;
            }
            let mark_index = acc.coverage(
                data,
                sub + usize::from(u16_at(data, sub + 2).ok()?),
                buf.info[mark].glyph,
            )?;
            let base_index = acc.coverage(
                data,
                sub + usize::from(u16_at(data, sub + 4).ok()?),
                buf.info[target].glyph,
            )?;
            let class_count = usize::from(u16_at(data, sub + 6).ok()?);
            let marks = sub + usize::from(u16_at(data, sub + 8).ok()?);
            let bases = sub + usize::from(u16_at(data, sub + 10).ok()?);
            if mark_index >= u16_at(data, marks).ok()? {
                return None;
            }
            let record = marks + 2 + 4 * usize::from(mark_index);
            let class = usize::from(u16_at(data, record).ok()?);
            let mark_anchor = marks + usize::from(u16_at(data, record + 2).ok()?);
            if base_index >= u16_at(data, bases).ok()? || class >= class_count {
                return None;
            }
            let (bases, base_index) = if lig {
                let delta = u16_at(data, bases + 2 + 2 * usize::from(base_index)).ok()?;
                if delta == 0 {
                    return None;
                }
                let array = bases + usize::from(delta);
                let last = u16_at(data, array).ok()?.checked_sub(1)?;
                (array, buf.info[mark].component.unwrap_or(last).min(last))
            } else {
                (bases, base_index)
            };
            let cell = (bases + 2)
                .checked_add(2usize.checked_mul(usize::from(base_index) * class_count + class)?)?;
            let off = usize::from(u16_at(data, cell).ok()?);
            if off == 0 {
                return None;
            }
            let (bx, by) = read_anchor(data, bases + off)?;
            let (mx, my) = read_anchor(data, mark_anchor)?;
            Some((bx - mx, by - my))
        })();
        let Some((dx, dy)) = found else {
            return false;
        };
        let p = &mut buf.pos[mark];
        p.x_offset = dx;
        p.y_offset = dy;
        p.attach = ATTACH_MARK;
        p.chain = target as i32 - mark as i32;
        self.attached = true;
        buf.idx += 1;
        true
    }
}

/// Finds `second` in a `PairSet`, returning the offset of its values.
fn find_pair(data: &[u8], set: usize, second: u16, record: usize) -> Option<usize> {
    let count = usize::from(u16_at(data, set).ok()?);
    let (mut lo, mut hi) = (0, count);
    while lo < hi {
        let mid = usize::midpoint(lo, hi);
        let at = set + 2 + mid * record;
        let g = u16_at(data, at).ok()?;
        match g.cmp(&second) {
            std::cmp::Ordering::Less => lo = mid + 1,
            std::cmp::Ordering::Greater => hi = mid,
            std::cmp::Ordering::Equal => return Some(at + 2),
        }
    }
    None
}

/// Reads an anchor's design coordinates (formats 1 to 3; contour points
/// and device tables do not apply at design resolution).
fn read_anchor(data: &[u8], at: usize) -> Option<(i32, i32)> {
    let format = u16_at(data, at).ok()?;
    if !(1..=3).contains(&format) {
        return None;
    }
    Some((
        i32::from(i16_at(data, at + 2).ok()?),
        i32::from(i16_at(data, at + 4).ok()?),
    ))
}

/// Before `child` attaches to `new_parent`, reverses the cursive chain it
/// currently heads so the old chain hangs from it.
fn reverse_cursive_chain(
    pos: &mut [Pos],
    child: usize,
    new_parent: usize,
    ops: &super::Operations,
) -> Result<()> {
    let mut path = Vec::new();
    let mut i = child;
    loop {
        let (chain, attach) = (pos[i].chain, pos[i].attach);
        if chain == 0 || attach & ATTACH_CURSIVE == 0 {
            break;
        }
        pos[i].chain = 0;
        let j = (i as i64 + i64::from(chain)) as usize;
        if j == new_parent || j >= pos.len() {
            break;
        }
        ops.spend(1)?;
        path.push((i, j, chain, attach));
        i = j;
    }
    for &(i, j, chain, attach) in path.iter().rev() {
        pos[j].y_offset = pos[i].y_offset.checked_neg().ok_or(POSITION_LIMIT)?;
        pos[j].chain = chain.checked_neg().ok_or(POSITION_LIMIT)?;
        pos[j].attach = attach;
    }
    Ok(())
}

/// Adds the offsets of the glyphs each attached glyph hangs from (after
/// all lookups ran).
pub(crate) fn propagate_attachments(
    pos: &mut [Pos],
    ops: &super::Operations,
    rtl: bool,
) -> Result<()> {
    const NESTING_MAX: usize = 64;
    let len = pos.len();
    let mut path = Vec::with_capacity(NESTING_MAX);
    for start in 0..len {
        path.clear();
        let mut i = start;
        while pos[i].chain != 0 && path.len() < NESTING_MAX {
            let chain = pos[i].chain;
            let attach = pos[i].attach;
            pos[i].chain = 0;
            let j = i as i64 + i64::from(chain);
            if j < 0 || j as usize >= len {
                break;
            }
            path.push((i, j as usize, attach));
            i = j as usize;
        }
        for &(i, j, attach) in path.iter().rev() {
            pos[i].y_offset = pos[i]
                .y_offset
                .checked_add(pos[j].y_offset)
                .ok_or(POSITION_LIMIT)?;
            if attach & ATTACH_CURSIVE == 0 {
                pos[i].x_offset = pos[i]
                    .x_offset
                    .checked_add(pos[j].x_offset)
                    .ok_or(POSITION_LIMIT)?;
                ops.spend(i.saturating_sub(j))?;
                for k in j..i {
                    if rtl {
                        pos[i].x_offset = pos[i]
                            .x_offset
                            .checked_add(pos[k + 1].x_advance)
                            .ok_or(POSITION_LIMIT)?;
                        continue;
                    }
                    pos[i].x_offset = pos[i]
                        .x_offset
                        .checked_sub(pos[k].x_advance)
                        .ok_or(POSITION_LIMIT)?;
                    pos[i].y_offset = pos[i]
                        .y_offset
                        .checked_sub(pos[k].y_advance)
                        .ok_or(POSITION_LIMIT)?;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shape::Operations;

    #[test]
    fn attachment_math_rejects_overflow_in_either_direction() {
        let ops = Operations(std::cell::Cell::new(Some(100)));
        for (edge, step) in [(i32::MAX, 1), (i32::MIN, -1)] {
            let mut pos = [
                Pos {
                    y_offset: step,
                    ..Pos::default()
                },
                Pos {
                    chain: -1,
                    attach: ATTACH_CURSIVE,
                    y_offset: edge,
                    ..Pos::default()
                },
            ];
            assert_eq!(
                propagate_attachments(&mut pos, &ops, false),
                Err(POSITION_LIMIT)
            );
            let mut pos = [
                Pos {
                    x_advance: -step,
                    ..Pos::default()
                },
                Pos {
                    chain: -1,
                    attach: ATTACH_MARK,
                    x_offset: edge,
                    ..Pos::default()
                },
            ];
            assert_eq!(
                propagate_attachments(&mut pos, &ops, false),
                Err(POSITION_LIMIT)
            );
        }
        let mut pos = [
            Pos {
                chain: 1,
                attach: ATTACH_CURSIVE,
                y_offset: i32::MIN,
                ..Pos::default()
            },
            Pos::default(),
            Pos::default(),
        ];
        assert_eq!(
            reverse_cursive_chain(&mut pos, 0, 2, &ops),
            Err(POSITION_LIMIT)
        );
    }
}
