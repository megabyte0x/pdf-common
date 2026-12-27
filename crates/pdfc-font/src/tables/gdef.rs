//! The `GDEF` table (OpenType 1.9, "GDEF — Glyph Definition Table"):
//! glyph classes, mark attachment classes and mark glyph sets.

use crate::reader::{u16_at, u32_at};
use crate::tables::layout;

/// Glyph property bits, chosen to line up with the lookup flag bits they
/// are tested against.
pub(crate) mod props {
    /// A base glyph (GDEF class 1).
    pub(crate) const BASE: u16 = 0x0002;
    /// A ligature (GDEF class 2).
    pub(crate) const LIGATURE: u16 = 0x0004;
    /// A mark (GDEF class 3); the mark attachment class is in the high byte.
    pub(crate) const MARK: u16 = 0x0008;
}

/// Decoded GDEF data.
#[derive(Clone, Debug, Default)]
pub(crate) struct Gdef {
    /// Property bits of every glyph, from the glyph class and mark
    /// attachment class definitions; empty when GDEF has no glyph classes.
    pub(crate) glyph_props: Vec<u16>,
    /// Absolute offsets of the mark glyph set coverage tables.
    pub(crate) mark_sets: Vec<usize>,
}

impl Gdef {
    /// Parses the GDEF table at `base`.
    pub(crate) fn parse(data: &[u8], base: usize, num_glyphs: u16) -> Self {
        let mut gdef = Self::default();
        let Ok(minor) = u16_at(data, base + 2) else {
            return gdef;
        };
        let class_def = usize::from(u16_at(data, base + 4).unwrap_or(0));
        let attach_class_def = usize::from(u16_at(data, base + 10).unwrap_or(0));
        if class_def != 0 {
            let classes = layout::class_array(data, base + class_def, num_glyphs);
            let attach = if attach_class_def != 0 {
                layout::class_array(data, base + attach_class_def, num_glyphs)
            } else {
                vec![0; usize::from(num_glyphs)]
            };
            gdef.glyph_props = classes
                .iter()
                .zip(&attach)
                .map(|(&c, &a)| match c {
                    1 => props::BASE,
                    2 => props::LIGATURE,
                    3 => props::MARK | ((a & 0xFF) << 8),
                    _ => 0,
                })
                .collect();
        }
        if minor >= 2 {
            let sets = usize::from(u16_at(data, base + 12).unwrap_or(0));
            if sets != 0 {
                let at = base + sets;
                let count = usize::from(u16_at(data, at + 2).unwrap_or(0));
                gdef.mark_sets = (0..count)
                    .filter_map(|i| u32_at(data, at + 4 + 4 * i).ok())
                    .map(|o| at + o as usize)
                    .collect();
            }
        }
        gdef
    }

    /// Whether GDEF classifies glyphs.
    pub(crate) fn has_glyph_classes(&self) -> bool {
        !self.glyph_props.is_empty()
    }

    /// Whether mark glyph set `set` contains `glyph`.
    pub(crate) fn mark_set_contains(&self, data: &[u8], set: u16, glyph: u16) -> bool {
        self.mark_sets
            .get(usize::from(set))
            .is_some_and(|&at| layout::coverage(data, at, glyph).is_some())
    }
}
