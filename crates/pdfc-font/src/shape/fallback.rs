//! Mark positioning for fonts without GPOS: marks are placed over or
//! under their base from glyph bounding boxes and the marks' canonical
//! combining classes (Unicode Standard Annex #44), so stacked diacritics
//! remain legible.

use crate::font::{Font, GlyphId};
use crate::shape::buffer::Info;
use crate::shape::gpos::Pos;
use crate::shape::unicode::{self, combining_class};

/// Glyph extents: left side, top, width, and height (negative, downward).
#[derive(Clone, Copy, Debug, Default)]
struct Extents {
    x_bearing: i32,
    y_bearing: i32,
    width: i32,
    height: i32,
}

/// Combining classes used for placement (UAX #44, table 9).
mod ccc {
    pub(super) const ATTACHED_BELOW_LEFT: u8 = 200;
    pub(super) const ATTACHED_BELOW: u8 = 202;
    pub(super) const ATTACHED_ABOVE: u8 = 214;
    pub(super) const ATTACHED_ABOVE_RIGHT: u8 = 216;
    pub(super) const BELOW_LEFT: u8 = 218;
    pub(super) const BELOW: u8 = 220;
    pub(super) const BELOW_RIGHT: u8 = 222;
    pub(super) const ABOVE_LEFT: u8 = 228;
    pub(super) const ABOVE: u8 = 230;
    pub(super) const ABOVE_RIGHT: u8 = 232;
    pub(super) const DOUBLE_BELOW: u8 = 233;
    pub(super) const DOUBLE_ABOVE: u8 = 234;
}

fn is_mark(info: &Info) -> bool {
    unicode::is_mark(info.codepoint)
}

fn class(info: &Info) -> u8 {
    if is_mark(info) {
        combining_class(info.codepoint)
    } else {
        0
    }
}

impl Font<'_> {
    fn extents(&self, glyph: u16) -> Option<Extents> {
        match self.glyph_bbox(GlyphId(glyph)) {
            Ok(Some(r)) => Some(Extents {
                x_bearing: i32::from(r.x_min),
                y_bearing: i32::from(r.y_max),
                width: i32::from(r.x_max) - i32::from(r.x_min),
                height: i32::from(r.y_min) - i32::from(r.y_max),
            }),
            Ok(None) if self.glyf().is_some() => Some(Extents::default()),
            _ => None,
        }
    }

    /// Positions every run of marks around the glyph before it.
    pub(crate) fn fallback_mark_positions(&self, infos: &[Info], pos: &mut [Pos], rtl: bool) {
        let mut start = 0;
        for i in 1..=infos.len() {
            if i == infos.len() || !is_mark(&infos[i]) {
                self.position_cluster(infos, pos, start, i, rtl);
                start = i;
            }
        }
    }

    fn position_cluster(
        &self,
        infos: &[Info],
        pos: &mut [Pos],
        start: usize,
        end: usize,
        rtl: bool,
    ) {
        if end - start < 2 {
            return;
        }
        let mut i = start;
        while i < end {
            if is_mark(&infos[i]) {
                i += 1;
                continue;
            }
            let mut j = i + 1;
            while j < end && is_mark(&infos[j]) {
                j += 1;
            }
            self.position_around_base(infos, pos, i, j, rtl);
            i = j;
        }
    }

    fn position_around_base(
        &self,
        infos: &[Info],
        pos: &mut [Pos],
        base: usize,
        end: usize,
        rtl: bool,
    ) {
        let Some(mut base_extents) = self.extents(infos[base].glyph) else {
            for k in base + 1..end {
                if unicode::is_nonspacing_mark(infos[k].codepoint) {
                    pos[k].x_offset -= pos[k].x_advance;
                    pos[k].y_offset -= pos[k].y_advance;
                    pos[k].x_advance = 0;
                    pos[k].y_advance = 0;
                }
            }
            return;
        };
        base_extents.y_bearing += pos[base].y_offset;
        base_extents.x_bearing = 0;
        base_extents.width = i32::from(self.advance_width(GlyphId(infos[base].glyph)).unwrap_or(0));
        let mut x_offset = if rtl { 0 } else { -pos[base].x_advance };
        let mut y_offset = -pos[base].y_advance;
        let mut last_class = 255u8;
        let mut cluster = base_extents;
        for k in base + 1..end {
            let c = class(&infos[k]);
            if c == 0 {
                x_offset -= pos[k].x_advance;
                y_offset -= pos[k].y_advance;
                continue;
            }
            if c != last_class {
                last_class = c;
                cluster = base_extents;
            }
            self.position_mark(infos[k].glyph, &mut cluster, &mut pos[k], c);
            pos[k].x_advance = 0;
            pos[k].y_advance = 0;
            pos[k].x_offset += x_offset;
            pos[k].y_offset += y_offset;
        }
    }

    fn position_mark(&self, glyph: u16, base: &mut Extents, pos: &mut Pos, class: u8) {
        let Some(mark) = self.extents(glyph) else {
            return;
        };
        let y_gap = i32::from(self.units_per_em()) / 16;
        pos.x_offset = 0;
        pos.y_offset = 0;
        pos.x_offset += match class {
            ccc::DOUBLE_BELOW | ccc::DOUBLE_ABOVE => {
                base.x_bearing + base.width - mark.width / 2 - mark.x_bearing
            }
            ccc::ATTACHED_BELOW_LEFT | ccc::BELOW_LEFT | ccc::ABOVE_LEFT => {
                base.x_bearing - mark.x_bearing
            }
            ccc::ATTACHED_ABOVE_RIGHT | ccc::BELOW_RIGHT | ccc::ABOVE_RIGHT => {
                base.x_bearing + base.width - mark.width - mark.x_bearing
            }
            _ => base.x_bearing + (base.width - mark.width) / 2 - mark.x_bearing,
        };
        match class {
            ccc::DOUBLE_BELOW
            | ccc::BELOW_LEFT
            | ccc::BELOW
            | ccc::BELOW_RIGHT
            | ccc::ATTACHED_BELOW_LEFT
            | ccc::ATTACHED_BELOW => {
                if class != ccc::ATTACHED_BELOW_LEFT && class != ccc::ATTACHED_BELOW {
                    base.height -= y_gap;
                }
                pos.y_offset = base.y_bearing + base.height - mark.y_bearing;
                if (y_gap > 0) == (pos.y_offset > 0) {
                    base.height -= pos.y_offset;
                    pos.y_offset = 0;
                }
                base.height += mark.height;
            }
            ccc::DOUBLE_ABOVE
            | ccc::ABOVE_LEFT
            | ccc::ABOVE
            | ccc::ABOVE_RIGHT
            | ccc::ATTACHED_ABOVE
            | ccc::ATTACHED_ABOVE_RIGHT => {
                if class != ccc::ATTACHED_ABOVE && class != ccc::ATTACHED_ABOVE_RIGHT {
                    base.y_bearing += y_gap;
                    base.height -= y_gap;
                }
                pos.y_offset = base.y_bearing - (mark.y_bearing + mark.height);
                if (y_gap > 0) != (pos.y_offset > 0) {
                    let correction = -pos.y_offset / 2;
                    base.y_bearing += correction;
                    base.height -= correction;
                    pos.y_offset += correction;
                }
                base.y_bearing -= mark.height;
                base.height += mark.height;
            }
            _ => {}
        }
    }
}
