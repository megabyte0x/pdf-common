//! Values for PDF font descriptors (ISO 32000-2, section 9.8): bounding
//! box, ascent and descent, cap height, italic angle, flags and a stem
//! width estimate, all in PDF glyph space (1/1000 em).

use crate::font::{Font, GlyphId};
use crate::tag::Tag;

/// PDF font descriptor flag bits (ISO 32000-2, table 121).
pub mod pdf_flags {
    /// All glyphs have the same width.
    pub const FIXED_PITCH: u32 = 1 << 0;
    /// Glyphs have serifs.
    pub const SERIF: u32 = 1 << 1;
    /// The font uses glyphs outside the standard Latin character set.
    pub const SYMBOLIC: u32 = 1 << 2;
    /// Glyphs resemble cursive handwriting.
    pub const SCRIPT: u32 = 1 << 3;
    /// The font uses only the standard Latin character set.
    pub const NONSYMBOLIC: u32 = 1 << 5;
    /// Glyphs have dominant vertical strokes that are slanted.
    pub const ITALIC: u32 = 1 << 6;
}

/// Font descriptor values in PDF glyph space (1/1000 em).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PdfMetrics {
    /// `FontBBox` from the `head` table: `[x_min, y_min, x_max, y_max]`.
    pub bbox: [f32; 4],
    /// `Ascent`: typographic ascender when `OS/2` asks for it, else the
    /// `hhea` ascender, else the box top.
    pub ascent: f32,
    /// `Descent` (zero or negative), chosen like `ascent`.
    pub descent: f32,
    /// `CapHeight`: `OS/2` capital height, else the top of `H`, else the
    /// ascent.
    pub cap_height: f32,
    /// `XHeight`: `OS/2` x-height, else the top of `x`, else 0.
    pub x_height: f32,
    /// `ItalicAngle` in degrees counter-clockwise from vertical.
    pub italic_angle: f32,
    /// `StemV`: the CFF `StdVW` when present, else an estimate from the
    /// `OS/2` weight class (`50 + (weight / 65)²`).
    pub stem_v: f32,
    /// `Flags`, see [`pdf_flags`]: fixed pitch, serif and script from
    /// `post`, `OS/2` and CFF data; symbolic when the font has no Unicode
    /// `cmap`, non-symbolic otherwise; italic from the angle or style bits.
    pub flags: u32,
}

impl Font<'_> {
    /// Factor from font units to PDF glyph space.
    fn pdf_scale(&self) -> f32 {
        1000.0 / f32::from(self.units_per_em().max(1))
    }

    /// The advance width of `glyph` in PDF glyph space (for `W` / `Widths`
    /// arrays); 0 for glyphs without metrics.
    #[must_use]
    pub fn pdf_width(&self, glyph: GlyphId) -> f32 {
        f32::from(self.advance_width(glyph).unwrap_or(0)) * self.pdf_scale()
    }

    /// The values of a PDF font descriptor for this font.
    #[must_use]
    pub fn pdf_metrics(&self) -> PdfMetrics {
        let scale = self.pdf_scale();
        let head = self.head();
        let bbox = [head.x_min, head.y_min, head.x_max, head.y_max].map(|v| f32::from(v) * scale);
        let use_typo = self.os2().is_some_and(|o| o.fs_selection & 0x80 != 0);
        let (mut ascent, mut descent) = match self.os2() {
            Some(o) if use_typo => (o.typo_ascender, o.typo_descender),
            _ => (self.hhea().ascender, self.hhea().descender),
        };
        if ascent == 0 && descent == 0 {
            (ascent, descent) = (head.y_max, head.y_min);
        }
        let ascent = f32::from(ascent) * scale;
        let descent = f32::from(descent.min(0)) * scale;
        let glyph_top = |c: char| -> Option<f32> {
            let g = self.glyph_for_char(c)?;
            let b = self.glyph_bbox(g).ok()??;
            Some(f32::from(b.y_max) * scale)
        };
        let cap_height = self
            .os2()
            .and_then(|o| o.cap_height)
            .filter(|&h| h > 0)
            .map(|h| f32::from(h) * scale)
            .or_else(|| glyph_top('H'))
            .unwrap_or(ascent);
        let x_height = self
            .os2()
            .and_then(|o| o.x_height)
            .filter(|&h| h > 0)
            .map(|h| f32::from(h) * scale)
            .or_else(|| glyph_top('x'))
            .unwrap_or(0.0);
        let cff_top = self.cff().map(|(c, _)| c.top.clone());
        let italic_angle = match (self.post(), &cff_top) {
            (Some(p), _) if p.italic_angle != 0.0 => p.italic_angle,
            (_, Some(t)) => t.italic_angle as f32,
            _ => 0.0,
        };
        let stem_v = self
            .cff()
            .and_then(|(c, _)| {
                c.private
                    .std_vw
                    .or_else(|| c.fd_privates.first().and_then(|p| p.std_vw))
            })
            .map_or_else(
                || {
                    let weight =
                        f32::from(self.os2().map_or(400, |o| o.weight_class).clamp(1, 1000));
                    50.0 + (weight / 65.0) * (weight / 65.0)
                },
                |w| w as f32 * scale,
            );
        PdfMetrics {
            bbox,
            ascent,
            descent,
            cap_height,
            x_height,
            italic_angle,
            stem_v,
            flags: self.pdf_flags(italic_angle, cff_top.is_some_and(|t| t.is_fixed_pitch)),
        }
    }

    /// The descriptor flags.
    fn pdf_flags(&self, italic_angle: f32, cff_fixed: bool) -> u32 {
        let mut flags = 0;
        let os2 = self.os2();
        let panose = os2.map(|o| o.panose);
        let fixed = self.post().is_some_and(|p| p.is_fixed_pitch)
            || cff_fixed
            || panose.is_some_and(|p| p[0] == 2 && p[3] == 9);
        if fixed {
            flags |= pdf_flags::FIXED_PITCH;
        }
        // sFamilyClass: the high byte is the class.
        let class = self
            .table(Tag::new(b"OS/2"))
            .and_then(|t| t.get(30))
            .copied()
            .unwrap_or(0);
        let serif_by_panose = panose.is_some_and(|p| p[0] == 2 && (2..=10).contains(&p[1]));
        if matches!(class, 1..=5 | 7) || (class == 0 && serif_by_panose) {
            flags |= pdf_flags::SERIF;
        }
        if class == 10 || panose.is_some_and(|p| p[0] == 3) {
            flags |= pdf_flags::SCRIPT;
        }
        flags |= if self.cmap.is_symbolic() {
            pdf_flags::SYMBOLIC
        } else {
            pdf_flags::NONSYMBOLIC
        };
        let italic_style =
            os2.is_some_and(|o| o.fs_selection & 1 != 0) || self.head().mac_style & 2 != 0;
        if italic_angle != 0.0 || italic_style {
            flags |= pdf_flags::ITALIC;
        }
        flags
    }
}
