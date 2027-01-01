//! Positioned text items, lossy decoding diagnostics and basic reading order.
use crate::reader::Faces;
use crate::{Lines, MAX_MARK_SPANS, run};
use pdfc_content::Page;
use pdfc_core::{Document, Result};
use pdfc_raster::Transform;

/// Most distinct unmapped codes listed in [`ExtractReport::unmapped_codes`].
pub const UNMAPPED_CODES_MAX: usize = 64;

/// What to do with character codes that have no Unicode mapping.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Unmapped {
    /// U+FFFD per glyph, counted in the report.
    #[default]
    Replace,
    /// Fail like [`crate::extract_text`].
    Error,
}

/// Item order in [`TextContent`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReadingOrder {
    /// Content stream order.
    #[default]
    Content,
    /// Lines ordered top-to-bottom, left-to-right within each line.
    TopDown,
}

/// Options for [`text_content`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct TextOptions {
    /// Honour marked-content `/ActualText` replacement strings once per span.
    pub actual_text: bool,
    /// Policy for glyphs or codes with no Unicode mapping.
    pub unmapped: Unmapped,
    /// Order of items in [`TextContent`].
    pub order: ReadingOrder,
}

impl Default for TextOptions {
    fn default() -> Self {
        Self {
            actual_text: true,
            unmapped: Unmapped::Replace,
            order: ReadingOrder::Content,
        }
    }
}

impl TextOptions {
    /// Creates default extraction options (`actual_text: true`,
    /// [`Unmapped::Replace`], [`ReadingOrder::Content`]).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets whether `/ActualText` replacement strings are honoured.
    #[must_use]
    pub fn actual_text(mut self, on: bool) -> Self {
        self.actual_text = on;
        self
    }

    /// Sets how unmapped character codes are handled.
    #[must_use]
    pub fn unmapped(mut self, u: Unmapped) -> Self {
        self.unmapped = u;
        self
    }

    /// Sets the item ordering mode.
    #[must_use]
    pub fn order(mut self, o: ReadingOrder) -> Self {
        self.order = o;
        self
    }
}

/// A run of text on one baseline in one font and size, like pdf.js `TextItem`.
#[derive(Clone, Debug, PartialEq)]
pub struct TextItem {
    /// Text including a trailing space when the next item on the line follows a gap.
    pub text: String,
    /// Matrix of the first glyph (em space to unrotated page space).
    pub transform: Transform,
    /// Distance from the first glyph origin to the end of the last advance, in page units.
    pub width: f32,
    /// Em height in page units: `hypot(c, d)` of `transform`.
    pub height: f32,
    /// A line break follows this item (pdf.js `hasEOL`).
    pub has_eol: bool,
    /// `BaseFont`, lossily decoded, at most 256 bytes.
    pub font: String,
}

/// Extraction diagnostics returned in [`TextContent`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExtractReport {
    /// Glyphs replaced with U+FFFD because the font has no Unicode for them.
    pub unmapped_glyphs: u32,
    /// Code byte sequences outside every code space or without a CID (each also U+FFFD).
    pub invalid_codes: u32,
    /// First distinct unmapped character codes, at most [`UNMAPPED_CODES_MAX`], ascending.
    pub unmapped_codes: Vec<u32>,
    /// `/ActualText` replacements applied.
    pub actual_text_spans: u32,
    /// `true` when [`ReadingOrder::TopDown`] was requested and applied.
    pub reordered: bool,
}

/// Positioned text items and diagnostics for a page.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextContent {
    /// Extracted text items.
    pub items: Vec<TextItem>,
    /// Extraction diagnostics.
    pub report: ExtractReport,
}

impl TextContent {
    /// Items joined, `\n` after each `has_eol` item.
    #[must_use]
    pub fn text(&self) -> String {
        let cap: usize = self
            .items
            .iter()
            .map(|item| item.text.len() + usize::from(item.has_eol))
            .sum();
        let mut out = String::with_capacity(cap);
        for item in &self.items {
            out.push_str(&item.text);
            if item.has_eol {
                out.push('\n');
            }
        }
        out
    }
}

/// Extracts positioned text items for a one-based page.
/// # Errors
/// Invalid content, exceeded limits, and (with [`Unmapped::Error`]) the errors of
/// [`crate::extract_text_with`].
pub fn text_content(doc: &Document<'_>, page: u32, options: &TextOptions) -> Result<TextContent> {
    page_content(&Page::new(doc, page)?, &mut Faces::default(), *options)
}

pub(crate) fn page_content<'a>(
    page: &Page<'a>,
    faces: &mut Faces<'a>,
    options: TextOptions,
) -> Result<TextContent> {
    let mut lines = Lines {
        text: String::with_capacity(1024),
        previous: None,
        actual_text: options.actual_text,
        marks: Vec::new(),
        form_bases: Vec::new(),
        active_actual: None,
        spans_left: MAX_MARK_SPANS,
        items: Some(Vec::with_capacity(64)),
        lossy: options.unmapped == Unmapped::Replace,
        report: ExtractReport::default(),
        current_font: None,
        current_font_name: String::new(),
        item_font: None,
    };
    run(page, faces, &mut lines, |l| Some(l))?;
    let mut items = lines.items.unwrap_or_default();
    let mut report = lines.report;
    if options.order == ReadingOrder::TopDown {
        report.reordered = order_top_down(&mut items);
    }
    Ok(TextContent { items, report })
}

fn is_upright(t: Transform) -> bool {
    t.a > 0. && t.d > 0. && t.b.abs() <= 1e-3 * t.a.abs() && t.c.abs() <= 1e-3 * t.d.abs()
}

fn order_top_down(items: &mut Vec<TextItem>) -> bool {
    if !items.iter().all(|item| is_upright(item.transform)) {
        return false;
    }
    if items.is_empty() {
        return true;
    }
    let mut indices: Vec<usize> = (0..items.len()).collect();
    indices.sort_by(|&i, &j| {
        let a = items[i].transform;
        let b = items[j].transform;
        (-a.f).total_cmp(&(-b.f)).then_with(|| a.e.total_cmp(&b.e))
    });
    let mut lines: Vec<std::ops::Range<usize>> = Vec::new();
    let mut start = 0;
    while start < indices.len() {
        let first = &items[indices[start]];
        let line_f = first.transform.f;
        let line_h = first.height;
        let mut end = start + 1;
        while end < indices.len() {
            let cur = &items[indices[end]];
            let tol = 0.5 * cur.height.min(line_h);
            if (cur.transform.f - line_f).abs() <= tol {
                end += 1;
            } else {
                break;
            }
        }
        indices[start..end].sort_by(|&i, &j| items[i].transform.e.total_cmp(&items[j].transform.e));
        lines.push(start..end);
        start = end;
    }
    let mut slots: Vec<Option<TextItem>> = items.drain(..).map(Some).collect();
    let line_count = lines.len();
    for (line_idx, range) in lines.into_iter().enumerate() {
        let line_start = items.len();
        for &idx in &indices[range] {
            if let Some(mut item) = slots[idx].take() {
                item.has_eol = false;
                items.push(item);
            }
        }
        let line_end = items.len();
        if line_start < line_end {
            for i in line_start..line_end - 1 {
                let gap = items[i + 1].transform.e - (items[i].transform.e + items[i].width);
                if gap > 0.2 * items[i].height
                    && !items[i].text.ends_with(' ')
                    && !items[i + 1].text.starts_with(' ')
                {
                    items[i].text.push(' ');
                }
            }
            let last = &mut items[line_end - 1];
            if last.text.ends_with(' ') {
                last.text.pop();
            }
            if line_idx + 1 < line_count {
                last.has_eol = true;
            }
        }
    }
    true
}
