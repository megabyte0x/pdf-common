//! Text with its place on the page.

use std::collections::HashMap;

use pdfc_content::Page;
use pdfc_core::{Dictionary, Document, Object, ObjectId};
use pdfc_ops::std14::StandardFont;
use pdfc_raster::{Point, Transform};
use pdfc_text::{ReadingOrder, Sink, TextOptions};
use pyo3::prelude::*;

use crate::failure::{Failure, Outcome};

/// Most fonts whose metrics are kept for one document.
const FONTS_MAX: usize = 65_536;
/// What a letter without a Unicode value is given as.
const REPLACEMENT: &str = "\u{FFFD}";

/// How far the letters of a font reach above and below the line, in ems.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct VerticalMetrics {
    ascent: f32,
    descent: f32,
}

/// For a font that doesn't say: about what most text fonts have.
const USUAL: VerticalMetrics = VerticalMetrics {
    ascent: 0.8,
    descent: -0.2,
};

type Metrics = HashMap<Vec<u8>, VerticalMetrics>;

/// Reads the metrics of every font descriptor in the document.
pub(crate) fn vertical_metrics(document: &Document<'_>) -> Metrics {
    let mut metrics = Metrics::new();
    for object in document.objects.values() {
        let Object::Dictionary(dict) = object else {
            continue;
        };
        if !dict.has(b"FontName") || metrics.len() >= FONTS_MAX {
            continue;
        }
        let Ok(name) = dict
            .get_deref(b"FontName", document)
            .and_then(Object::as_name)
        else {
            continue;
        };
        if let Some(found) = descriptor_metrics(document, dict) {
            metrics.insert(name.to_vec(), found);
        }
    }
    metrics
}

/// The metrics of a font descriptor, or `None` where they can't be true:
/// many files have 0, and some have them in the wrong unit.
fn descriptor_metrics(document: &Document<'_>, dict: &Dictionary<'_>) -> Option<VerticalMetrics> {
    let read = |key: &[u8]| {
        let value = dict
            .get_deref(key, document)
            .and_then(Object::as_f64)
            .ok()?;
        Some(value as f32 / 1000.0)
    };
    let ascent = read(b"Ascent")?;
    // Some writers leave the sign out.
    let descent = -read(b"Descent")?.abs();
    let plausible = (0.3..=2.0).contains(&ascent) && (-1.0..=0.0).contains(&descent);
    plausible.then_some(VerticalMetrics { ascent, descent })
}

fn metrics_of(metrics: &Metrics, font: &[u8]) -> VerticalMetrics {
    if let Some(found) = metrics.get(font) {
        return *found;
    }
    StandardFont::from_name(font).map_or(USUAL, |standard| {
        let (ascent, descent) = standard.vertical_metrics();
        if ascent <= 0.0 {
            return USUAL;
        }
        VerticalMetrics {
            ascent: ascent as f32 / 1000.0,
            descent: descent as f32 / 1000.0,
        }
    })
}

/// A box on the page: left, bottom, right, top.
type Bounds = (f32, f32, f32, f32);

/// The box around `width` by the height of the letters, both in the space
/// that `matrix` maps to the page.
fn bounds(matrix: Transform, width: f32, vertical: VerticalMetrics) -> Bounds {
    let corners = [
        (0.0, vertical.descent),
        (width, vertical.descent),
        (0.0, vertical.ascent),
        (width, vertical.ascent),
    ]
    .map(|(x, y)| matrix.apply(Point::new(x, y)));
    let mut out = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for corner in corners {
        out.0 = out.0.min(corner.x);
        out.1 = out.1.min(corner.y);
        out.2 = out.2.max(corner.x);
        out.3 = out.3.max(corner.y);
    }
    out
}

fn font_name(base: &[u8]) -> String {
    String::from_utf8_lossy(base).into_owned()
}

/// The height of an em on the page.
fn size(matrix: Transform) -> f32 {
    matrix.c.hypot(matrix.d)
}

/// One glyph on a page.
#[pyclass(module = "pdfc", frozen, get_all)]
pub(crate) struct Glyph {
    /// The character, or several for a ligature.
    text: String,
    /// Left, bottom, right and top in PDF coordinates.
    bounds: (f32, f32, f32, f32),
    /// Where the glyph stands on its line.
    origin: (f32, f32),
    /// Font size in points, as it appears on the page.
    size: f32,
    /// The font's name in the file.
    font: String,
}

#[pymethods]
impl Glyph {
    fn __repr__(&self) -> String {
        format!("<pdfc.Glyph {:?} at {:?}>", self.text, self.bounds)
    }
}

struct Collect<'m> {
    metrics: &'m Metrics,
    glyphs: Vec<Glyph>,
}

impl Sink for Collect<'_> {
    fn glyph(
        &mut self,
        glyph: pdfc_text::Glyph,
        source: pdfc_text::Source<'_>,
    ) -> pdfc_core::Result<()> {
        self.glyph_ref(glyph.as_ref(), source)
    }

    fn glyph_ref(
        &mut self,
        glyph: pdfc_text::Glyph<&str>,
        source: pdfc_text::Source<'_>,
    ) -> pdfc_core::Result<()> {
        let vertical = metrics_of(self.metrics, source.base);
        let text = if glyph.text.is_empty() {
            REPLACEMENT
        } else {
            glyph.text
        };
        self.glyphs.push(Glyph {
            text: text.to_owned(),
            bounds: bounds(glyph.matrix, glyph.width, vertical),
            origin: (glyph.matrix.e, glyph.matrix.f),
            size: size(glyph.matrix),
            font: font_name(source.base),
        });
        Ok(())
    }
}

/// The glyphs of a page in the order they are drawn.
pub(crate) fn glyphs(
    document: &Document<'_>,
    page: ObjectId,
    metrics: &Metrics,
) -> Outcome<Vec<Glyph>> {
    let mut collect = Collect {
        metrics,
        glyphs: Vec::new(),
    };
    pdfc_text::interpret(&Page::from_id(document, page)?, &mut collect)?;
    Ok(collect.glyphs)
}

/// A piece of text in one font and size on one line.
#[pyclass(module = "pdfc", frozen, get_all)]
pub(crate) struct TextSpan {
    /// The text. It ends in a space when more follows on the line.
    text: String,
    /// Left, bottom, right and top in PDF coordinates.
    bounds: (f32, f32, f32, f32),
    /// Font size in points, as it appears on the page.
    size: f32,
    /// The font's name in the file.
    font: String,
    /// Whether the line ends after this piece.
    line_break: bool,
}

#[pymethods]
impl TextSpan {
    fn __repr__(&self) -> String {
        format!("<pdfc.TextSpan {:?} at {:?}>", self.text, self.bounds)
    }
}

/// The text spans of a page, numbered from 1.
pub(crate) fn spans(
    document: &Document<'_>,
    number: u32,
    options: TextOptions,
    metrics: &Metrics,
) -> Outcome<Vec<TextSpan>> {
    let content = pdfc_text::text_content(document, number, &options)?;
    let spans = content.items.into_iter().map(|item| {
        let matrix = item.transform;
        // The width is in points; the matrix wants it in ems.
        let em = matrix.a.hypot(matrix.b);
        let width = if em > 0.0 { item.width / em } else { 0.0 };
        TextSpan {
            bounds: bounds(matrix, width, metrics_of(metrics, item.font.as_bytes())),
            size: size(matrix),
            text: item.text,
            font: item.font,
            line_break: item.has_eol,
        }
    });
    Ok(spans.collect())
}

/// The options for an order named in Python.
pub(crate) fn options(order: &str) -> Outcome<TextOptions> {
    let order = match order {
        "content" => ReadingOrder::Content,
        "top-down" => ReadingOrder::TopDown,
        other => {
            return Err(Failure::Value(format!(
                "order is \"content\" or \"top-down\", not {other:?}"
            )));
        }
    };
    Ok(TextOptions::new().order(order))
}
