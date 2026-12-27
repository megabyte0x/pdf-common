//! Horizontal shaping, clustered script runs and mixed-direction line planning.
//! See [`shape_complex`] (including Devanagari syllable shaping) and
//! [`shape_bidi`] for shared clusters.
//!
//! Positions use unscaled font units with positive y upward. Each glyph
//! maps to exactly one nonempty source range, possibly a ligature.
//! Callers combining runs must also check mapping consistency across runs.

use std::{collections::HashMap, fmt, ops::Range};

use pdfc_font::{Feature, Font, FontError, GlyphId, Limits, PositionedGlyph};

const MAX_FONT_BYTES: usize = 16 << 20;
const MAX_TEXT_BYTES: usize = 65_536;
const MAX_FEATURES: usize = 64;
const MAX_DISTINCT_GLYPHS: usize = 8192;
/// Runs of at most this many glyphs check repeated glyphs against a
/// small array instead of a hash map.
const SHORT_RUN_GLYPHS: usize = 32;

/// A measured line fragment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Run {
    /// Glyphs in source order.
    pub glyphs: Vec<Glyph>,
    /// Final pen position, excluding placement offsets.
    pub advance: i64,
}

/// A glyph positioned relative to the run origin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Glyph {
    /// Original font glyph ID, before subsetting.
    pub glyph: GlyphId,
    /// Half-open UTF-8 byte range in the input.
    pub cluster: Range<usize>,
    /// Horizontal origin including placement.
    pub x: i64,
    /// Vertical origin including placement.
    pub y: i64,
    /// Pen movement after this glyph, including kerning.
    pub x_advance: i32,
    /// Horizontal placement relative to the pen.
    pub x_offset: i32,
    /// Vertical placement relative to the baseline.
    pub y_offset: i32,
}

/// Reason a run cannot be represented.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// Font layout failed.
    Font(FontError),
    /// Layout produced the missing glyph.
    MissingGlyph,
    /// Layout did not partition the input at UTF-8 boundaries.
    InvalidCluster,
    /// Unsupported text, direction or cluster structure.
    Unsupported,
    /// A glyph would need two distinct Unicode mappings.
    AmbiguousGlyph,
    /// Input, layout work, output or allocation limit.
    Limit,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Font(e) => return e.fmt(f),
            Self::MissingGlyph => "missing glyph",
            Self::InvalidCluster => "invalid UTF-8 cluster range",
            Self::Unsupported => "unsupported text or glyph layout",
            Self::AmbiguousGlyph => "glyph maps to multiple source strings",
            Self::Limit => "shaping limit exceeded",
        })
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Font(e) => Some(e),
            _ => None,
        }
    }
}

/// Plan one horizontal run using [`Font::layout_checked`] and its feature defaults.
/// Pass `Feature::new(b"liga", 0)` or `Feature::new(b"kern", 0)` to
/// disable standard ligatures or kerning. Empty input yields an empty run.
///
/// Accepts printable ASCII, common Latin letters and accents, selected
/// punctuation, currency symbols and Latin presentation ligatures.
/// Bound the original container before parsing compressed fonts.
///
/// # Errors
///
/// Rejects missing or ambiguous glyphs, multiple glyphs per cluster and
/// lookup-list decoding errors. Limits are 16 MiB of decoded font, 65,536 input bytes,
/// 64 feature settings and 8,192 distinct output glyphs. Layout growth,
/// lookup depth and work settings must be at most the font defaults.
pub fn shape(font: &Font<'_>, text: &str, features: &[Feature]) -> Result<Run, Error> {
    check_limits(font, text, features.len())?;
    if !text.chars().all(supported) {
        return Err(Error::Unsupported);
    }
    let layout = font
        .layout_checked(text, features)
        .map_err(|error| match error {
            FontError::LimitExceeded(_) => Error::Limit,
            other => Error::Font(other),
        })?;
    measure(text, &layout.glyphs, font.num_glyphs())
}

fn supported(c: char) -> bool {
    matches!(c as u32,
        0x20..=0x7e | 0xa0..=0xac | 0xae..=0x24f | 0x300..=0x36f |
        0x1e00..=0x1eff | 0x2000..=0x200a | 0x2010..=0x2027 |
        0x202f..=0x205e | 0x20a0..=0x20c0 | 0x2122 | 0xfb00..=0xfb06)
}

fn measure(text: &str, items: &[PositionedGlyph], count: u16) -> Result<Run, Error> {
    if items.first().map(|g| g.cluster) != (!text.is_empty()).then_some(0) {
        return Err(Error::InvalidCluster);
    }
    if items.len() > text.len() {
        return Err(Error::Unsupported);
    }
    let mut mappings = Mappings::new(items.len());
    let mut run = Run::default();
    run.glyphs
        .try_reserve_exact(items.len())
        .map_err(|_| Error::Limit)?;
    for (index, item) in items.iter().enumerate() {
        let end = items
            .get(index + 1)
            .map_or(text.len(), |next| next.cluster as usize);
        let cluster = item.cluster as usize..end;
        let source = text.get(cluster.clone()).ok_or(Error::InvalidCluster)?;
        if source.is_empty() || item.y_advance != 0 {
            return Err(Error::Unsupported);
        }
        if item.glyph.0 == 0 {
            return Err(Error::MissingGlyph);
        }
        if item.glyph.0 >= count {
            return Err(Error::Font(FontError::GlyphOutOfRange(item.glyph.0)));
        }
        mappings.check(item.glyph, source)?;
        // At most 65,536 signed 32-bit advances and one offset fit in i64.
        run.glyphs.push(Glyph {
            glyph: item.glyph,
            cluster,
            x: run.advance + i64::from(item.x_offset),
            y: i64::from(item.y_offset),
            x_advance: item.x_advance,
            x_offset: item.x_offset,
            y_offset: item.y_offset,
        });
        run.advance += i64::from(item.x_advance);
    }
    Ok(run)
}

/// The source text of each distinct glyph seen so far.
///
/// One value lives on the stack for one `measure` call; boxing the short
/// array would bring back the allocation this type avoids.
#[allow(clippy::large_enum_variant)]
enum Mappings<'t> {
    Short(usize, [(GlyphId, &'t str); SHORT_RUN_GLYPHS]),
    Long(HashMap<GlyphId, &'t str>),
}

impl<'t> Mappings<'t> {
    fn new(glyphs: usize) -> Self {
        if glyphs <= SHORT_RUN_GLYPHS {
            Self::Short(0, [(GlyphId(0), ""); SHORT_RUN_GLYPHS])
        } else {
            Self::Long(HashMap::new())
        }
    }

    /// Records that `glyph` draws `source`; fails when it already drew other
    /// text or when there are too many distinct glyphs.
    fn check(&mut self, glyph: GlyphId, source: &'t str) -> Result<(), Error> {
        let previous = match self {
            Self::Short(len, seen) => seen[..*len].iter().find(|s| s.0 == glyph).map(|s| s.1),
            Self::Long(seen) => seen.get(&glyph).copied(),
        };
        if let Some(previous) = previous {
            return if previous == source {
                Ok(())
            } else {
                Err(Error::AmbiguousGlyph)
            };
        }
        match self {
            Self::Short(len, seen) => {
                // Runs of at most SHORT_RUN_GLYPHS glyphs have as many distinct ones.
                let slot = seen.get_mut(*len).ok_or(Error::Limit)?;
                *slot = (glyph, source);
                *len += 1;
            }
            Self::Long(seen) => {
                if seen.len() >= MAX_DISTINCT_GLYPHS {
                    return Err(Error::Limit);
                }
                seen.try_reserve(1).map_err(|_| Error::Limit)?;
                seen.insert(glyph, source);
            }
        }
        Ok(())
    }
}

fn check_limits(font: &Font<'_>, text: &str, feature_count: usize) -> Result<(), Error> {
    let limits = font.limits();
    if font.data().len() > MAX_FONT_BYTES
        || text.len() > MAX_TEXT_BYTES
        || feature_count > MAX_FEATURES
        || limits.max_layout_growth > Limits::DEFAULT.max_layout_growth
        || limits.max_layout_ops_per_char > Limits::DEFAULT.max_layout_ops_per_char
        || limits.max_layout_table_work > Limits::DEFAULT.max_layout_table_work
        || limits.max_lookup_depth > Limits::DEFAULT.max_lookup_depth
    {
        return Err(Error::Limit);
    }
    Ok(())
}

/// Plan one logical-order, unmarked Arabic word containing only beh,
/// teh, alef and dal. Positions are relative to the right baseline.
/// Each origin already includes the subtraction of that glyph's width.
/// The returned advance is the positive width of the whole word.
///
/// # Errors
///
/// Applies the limits and mapping checks of [`shape`]. Rejects empty
/// input, other characters, and fonts outside [`Font::layout_arabic`].
pub fn shape_arabic(font: &Font<'_>, text: &str) -> Result<Run, Error> {
    check_limits(font, text, 0)?;
    let layout = font.layout_arabic(text).map_err(|error| match error {
        FontError::LimitExceeded(_) => Error::Limit,
        FontError::Unsupported(_) => Error::Unsupported,
        FontError::GlyphOutOfRange(0) => Error::MissingGlyph,
        other => Error::Font(other),
    })?;
    let mut run = measure(text, &layout.glyphs, font.num_glyphs())?;
    for glyph in &mut run.glyphs {
        glyph.x = -glyph.x - i64::from(glyph.x_advance);
    }
    Ok(run)
}
#[cfg(test)]
mod tests {
    use super::*;

    fn item(cluster: u32, id: u16) -> PositionedGlyph {
        PositionedGlyph {
            glyph: GlyphId(id),
            cluster,
            ..PositionedGlyph::default()
        }
    }

    #[test]
    fn malformed_and_repeated_boundaries() {
        let first = item(0, 1);
        for items in [
            vec![],
            vec![item(1, 1)],
            vec![first, item(1, 2)],
            vec![first, item(u32::MAX, 2)],
            vec![first, item(3, 2), item(2, 3)],
        ] {
            assert_eq!(measure("ÅAV", &items, 4), Err(Error::InvalidCluster));
        }
        assert_eq!(measure("Å", &[first, first], 4), Err(Error::Unsupported));
        assert_eq!(
            measure("A", &[first], 1),
            Err(Error::Font(FontError::GlyphOutOfRange(1)))
        );
    }

    #[test]
    fn distinct_glyph_limit() {
        let items: Vec<_> = (0..=8192u16).map(|i| item(u32::from(i), i + 1)).collect();
        let text = "A".repeat(items.len());
        assert!(measure(&text[..8192], &items[..8192], 8194).is_ok());
        assert_eq!(measure(&text, &items, 8194), Err(Error::Limit));
    }

    #[test]
    fn extreme_advances_use_a_wide_pen() -> Result<(), Error> {
        for value in [i32::MIN, i32::MAX] {
            let mut items = [item(0, 1), item(1, 1)];
            for g in &mut items {
                g.x_advance = value;
                g.x_offset = value;
            }
            let run = measure("AA", &items, 2)?;
            assert_eq!(run.advance, 2 * i64::from(value));
            assert_eq!(run.glyphs[1].x, run.advance);
        }
        Ok(())
    }
}

mod complex;
pub use complex::{
    Direction, Layout, Line, ParagraphOptions, VisualRun, shape_bidi, shape_complex,
    shape_paragraph,
};
pub use pdfc_font::ComplexScript;
