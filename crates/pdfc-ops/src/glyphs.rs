//! Glyph widths and heights of a font resource, enough to place each
//! glyph of a text-showing operator (ISO 32000-2 §9.2.4, §9.4.4): simple
//! fonts by `/FirstChar` and `/Widths` (or the standard 14 metrics),
//! composite fonts by the descendant's `/W` and `/DW`, Type 3 fonts
//! through their `/FontMatrix`.

use std::collections::HashMap;

use pdfc_core::{Dictionary, Document, Object};

use crate::geom::Matrix;
use crate::std14::StandardFont;

/// Most entries read from a `/W` array.
const MAX_W_ENTRIES: usize = 1 << 16;

/// How the codes of a string are split.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CodeLength {
    /// One byte per code (simple fonts).
    One,
    /// Two bytes per code (`Identity-H`/`-V` and 2-byte `CMaps`).
    Two,
    /// Unknown: the string is treated as one unit.
    Opaque,
}

/// One glyph (or, for an unknown encoding, a whole string).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Unit {
    /// Advance in thousandths of text space.
    pub(crate) width: f64,
    /// Byte range in the string.
    pub(crate) start: usize,
    pub(crate) end: usize,
    /// A single-byte code 32, which word spacing applies to.
    pub(crate) space: bool,
}

/// Placement metrics of one font, in thousandths of text space.
#[derive(Clone, Debug)]
pub(crate) struct GlyphMetrics {
    pub(crate) length: CodeLength,
    widths: HashMap<u32, f64>,
    default_width: f64,
    pub(crate) ascent: f64,
    pub(crate) descent: f64,
}

impl GlyphMetrics {
    /// Metrics used when a font cannot be read: half-em glyphs.
    pub(crate) fn fallback() -> Self {
        Self {
            length: CodeLength::One,
            widths: HashMap::new(),
            default_width: 500.0,
            ascent: 800.0,
            descent: -200.0,
        }
    }

    /// Advance of `code` in thousandths of text space.
    pub(crate) fn width(&self, code: u32) -> f64 {
        self.widths
            .get(&code)
            .copied()
            .unwrap_or(self.default_width)
    }

    /// Splits `bytes` into glyph units.
    pub(crate) fn units(&self, bytes: &[u8]) -> Vec<Unit> {
        match self.length {
            CodeLength::One => bytes
                .iter()
                .enumerate()
                .map(|(i, &b)| Unit {
                    width: self.width(u32::from(b)),
                    start: i,
                    end: i + 1,
                    space: b == b' ',
                })
                .collect(),
            CodeLength::Two => bytes
                .chunks(2)
                .enumerate()
                .map(|(i, pair)| {
                    let code = pair.iter().fold(0_u32, |acc, &b| (acc << 8) | u32::from(b));
                    Unit {
                        width: self.width(code),
                        start: 2 * i,
                        end: 2 * i + pair.len(),
                        space: false,
                    }
                })
                .collect(),
            CodeLength::Opaque => vec![Unit {
                width: bytes.len().div_ceil(2) as f64 * self.default_width,
                start: 0,
                end: bytes.len(),
                space: false,
            }],
        }
    }

    /// Reads the font dictionary `font`.
    pub(crate) fn read(document: &Document<'_>, font: &Dictionary<'_>) -> Self {
        let subtype = font
            .get_deref(b"Subtype", document)
            .ok()
            .and_then(|s| s.as_name().ok())
            .unwrap_or(b"Type1");
        match subtype {
            b"Type0" => composite(document, font),
            b"Type3" => type3(document, font),
            _ => simple(document, font),
        }
    }
}

fn number(document: &Document<'_>, object: &Object<'_>) -> Option<f64> {
    document
        .dereference(object)
        .as_f64()
        .ok()
        .filter(|v| v.is_finite())
}

fn descriptor_heights(document: &Document<'_>, font: &Dictionary<'_>) -> Option<(f64, f64)> {
    let descriptor = font
        .get_deref(b"FontDescriptor", document)
        .ok()?
        .as_dict()
        .ok()?;
    let ascent = descriptor
        .get(b"Ascent")
        .ok()
        .and_then(|v| number(document, v))?;
    let descent = descriptor
        .get(b"Descent")
        .ok()
        .and_then(|v| number(document, v))?;
    (ascent > descent).then_some((ascent, descent))
}

fn missing_width(document: &Document<'_>, font: &Dictionary<'_>) -> Option<f64> {
    let descriptor = font
        .get_deref(b"FontDescriptor", document)
        .ok()?
        .as_dict()
        .ok()?;
    descriptor
        .get(b"MissingWidth")
        .ok()
        .and_then(|v| number(document, v))
}

fn simple(document: &Document<'_>, font: &Dictionary<'_>) -> GlyphMetrics {
    let standard = font
        .get_deref(b"BaseFont", document)
        .ok()
        .and_then(|n| n.as_name().ok())
        .map(|n| n.rsplit(|&b| b == b'+').next().unwrap_or(n))
        .and_then(StandardFont::from_name);
    let mut metrics = GlyphMetrics::fallback();
    if let Some(standard) = standard {
        for code in 0..=255_u8 {
            metrics
                .widths
                .insert(u32::from(code), f64::from(standard.width(code)));
        }
        let (ascent, descent) = standard.vertical_metrics();
        (metrics.ascent, metrics.descent) = (ascent, descent);
    }
    let first = font
        .get_deref(b"FirstChar", document)
        .ok()
        .and_then(|v| v.as_i64().ok())
        .and_then(|v| u32::try_from(v).ok());
    let widths = font
        .get_deref(b"Widths", document)
        .ok()
        .and_then(|v| v.as_array().ok());
    if let (Some(first), Some(widths)) = (first, widths) {
        if let Some(missing) = missing_width(document, font) {
            metrics.default_width = missing;
        }
        for (offset, width) in widths.iter().take(256).enumerate() {
            if let Some(width) = number(document, width) {
                metrics
                    .widths
                    .insert(first.saturating_add(offset as u32), width);
            }
        }
    }
    if let Some(heights) = descriptor_heights(document, font) {
        (metrics.ascent, metrics.descent) = heights;
    }
    metrics
}

fn composite(document: &Document<'_>, font: &Dictionary<'_>) -> GlyphMetrics {
    let encoding = font
        .get_deref(b"Encoding", document)
        .ok()
        .and_then(|e| e.as_name().ok());
    let two_byte = matches!(encoding, Some(name) if name.starts_with(b"Identity") || name.ends_with(b"UCS2-H") || name.ends_with(b"UCS2-V") || name.ends_with(b"UTF16-H") || name.ends_with(b"UTF16-V"));
    let mut metrics = GlyphMetrics::fallback();
    metrics.length = if two_byte {
        CodeLength::Two
    } else {
        CodeLength::Opaque
    };
    metrics.default_width = 1000.0;
    let descendant = font
        .get_deref(b"DescendantFonts", document)
        .ok()
        .and_then(|d| d.as_array().ok())
        .and_then(|d| d.first())
        .and_then(|d| document.dereference(d).as_dict().ok());
    let Some(descendant) = descendant else {
        return metrics;
    };
    if let Some(dw) = descendant.get(b"DW").ok().and_then(|v| number(document, v)) {
        metrics.default_width = dw;
    }
    if let Ok(w) = descendant
        .get_deref(b"W", document)
        .and_then(Object::as_array)
    {
        read_w(document, w, &mut metrics.widths);
    }
    if let Some(heights) = descriptor_heights(document, descendant) {
        (metrics.ascent, metrics.descent) = heights;
    }
    metrics
}

/// `/W [c [w1 w2 ...] cfirst clast w ...]`.
fn read_w(document: &Document<'_>, w: &[Object<'_>], widths: &mut HashMap<u32, f64>) {
    let mut index = 0;
    while index + 1 < w.len() && widths.len() < MAX_W_ENTRIES {
        let Some(first) = number(document, &w[index]).and_then(|v| (v >= 0.0).then_some(v as u32))
        else {
            return;
        };
        match document.dereference(&w[index + 1]) {
            Object::Array(list) => {
                for (offset, width) in list.iter().take(MAX_W_ENTRIES).enumerate() {
                    if let Some(width) = number(document, width) {
                        widths.insert(first.saturating_add(offset as u32), width);
                    }
                }
                index += 2;
            }
            last => {
                let (Some(last), Some(width)) = (
                    number(document, last),
                    w.get(index + 2).and_then(|v| number(document, v)),
                ) else {
                    return;
                };
                let last = (last.max(0.0) as u32).min(first.saturating_add(MAX_W_ENTRIES as u32));
                for code in first..=last {
                    widths.insert(code, width);
                }
                index += 3;
            }
        }
    }
}

fn type3(document: &Document<'_>, font: &Dictionary<'_>) -> GlyphMetrics {
    let matrix = font
        .get_deref(b"FontMatrix", document)
        .ok()
        .and_then(|m| m.as_array().ok())
        .and_then(|m| Matrix::from_numbers(m))
        .unwrap_or(Matrix::scale(0.001, 0.001));
    let mut metrics = simple(document, font);
    // Widths are in glyph space; bring them to thousandths of text space.
    let scale_x = matrix.a * 1000.0;
    for width in metrics.widths.values_mut() {
        *width *= scale_x;
    }
    metrics.default_width *= scale_x;
    if let Some(bbox) = font
        .get_deref(b"FontBBox", document)
        .ok()
        .and_then(|b| crate::geom::Rect::from_object(document, b))
    {
        let mapped = bbox.transform(&matrix);
        if mapped.y1 > mapped.y0 {
            metrics.ascent = mapped.y1 * 1000.0;
            metrics.descent = mapped.y0 * 1000.0;
        }
    }
    metrics
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn widths_from_each_kind() {
        let document = Document::new();
        let helvetica = StandardFont::Helvetica.font_dictionary();
        let metrics = GlyphMetrics::read(&document, &helvetica);
        assert!((metrics.width(u32::from(b'A')) - 667.0).abs() < 1e-9);
        let mut custom = Dictionary::new();
        custom.set("Subtype", Object::name("TrueType"));
        custom.set("FirstChar", 65);
        custom.set("Widths", Object::Array(vec![Object::Integer(321)]));
        let metrics = GlyphMetrics::read(&document, &custom);
        assert_eq!(
            (metrics.width(65) as i64, metrics.width(66) as i64),
            (321, 500)
        );
        let mut cid = Dictionary::new();
        cid.set(
            "W",
            Object::Array(vec![
                1.into(),
                Object::Array(vec![100.into(), 200.into()]),
                10.into(),
                12.into(),
                300.into(),
            ]),
        );
        let mut type0 = Dictionary::new();
        type0.set("Subtype", Object::name("Type0"));
        type0.set("Encoding", Object::name("Identity-H"));
        type0.set(
            "DescendantFonts",
            Object::Array(vec![Object::Dictionary(cid)]),
        );
        let metrics = GlyphMetrics::read(&document, &type0);
        assert_eq!(metrics.length, CodeLength::Two);
        assert_eq!(
            [metrics.width(2), metrics.width(11), metrics.width(5)].map(|w| w as i64),
            [200, 300, 1000]
        );
        let units = metrics.units(&[0, 1, 0, 2, 9]);
        let ranges: Vec<_> = units.iter().map(|u| (u.width, u.start, u.end)).collect();
        assert_eq!(ranges, vec![(100.0, 0, 2), (200.0, 2, 4), (1000.0, 4, 5)]);
    }
}
