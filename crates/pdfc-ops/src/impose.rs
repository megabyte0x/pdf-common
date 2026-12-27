//! Imposition: several pages per sheet (n-up) and saddle-stitched
//! booklets. Each source page becomes a form `XObject` (ISO 32000-2 §8.10)
//! placed on the sheet with a `cm` matrix, so page content is shared, not
//! copied or re-encoded. Annotations of the source pages are not carried
//! over to the sheets.

use std::collections::HashMap;

use pdfc_core::{Dictionary, Document, Object, ObjectId};

use crate::boxes::push_rect;
use crate::doc::{add_content_stream, page_list};
use crate::error::{OpsError, OpsResult, invalid};
use crate::geom::{Matrix, Rect};
use crate::pages::{PageSource, rebuild_pages};
use crate::xobject::{PageForm, page_to_form};

/// Most cells on one sheet.
pub const MAX_CELLS: usize = 256;

/// Where source pages go on each sheet.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NupOptions {
    /// Cells across.
    pub columns: usize,
    /// Cells down.
    pub rows: usize,
    /// Sheet size as `(width, height)` in points; `None` uses the first
    /// page's displayed size, turned to the orientation that gives the
    /// pages the most room.
    pub sheet_pt: Option<(f64, f64)>,
    /// Blank border around the sheet, in points.
    pub margin_pt: f64,
    /// Blank space between cells, in points.
    pub gap_pt: f64,
    /// Fill each row right to left (for right-to-left reading order).
    pub right_to_left: bool,
    /// Fill columns first (top to bottom) instead of rows.
    pub column_major: bool,
    /// Draw a thin frame around each cell.
    pub frame: bool,
}

impl NupOptions {
    /// `count` pages per sheet: 2 (side by side), 4 (2 x 2), 6 (3 x 2),
    /// 8 (4 x 2), 9 (3 x 3) or 16 (4 x 4); other counts give one row.
    #[must_use]
    pub fn per_sheet(count: usize) -> Self {
        let (columns, rows) = match count {
            4 => (2, 2),
            6 => (3, 2),
            8 => (4, 2),
            9 => (3, 3),
            16 => (4, 4),
            other => (other.max(1), 1),
        };
        Self {
            columns,
            rows,
            sheet_pt: None,
            margin_pt: 0.0,
            gap_pt: 0.0,
            right_to_left: false,
            column_major: false,
            frame: false,
        }
    }

    fn cells(&self) -> OpsResult<usize> {
        let cells = self.columns.saturating_mul(self.rows);
        if cells == 0 || cells > MAX_CELLS {
            return Err(OpsError::Limit("cells per sheet"));
        }
        let finite = [self.margin_pt, self.gap_pt]
            .iter()
            .all(|v| v.is_finite() && *v >= 0.0);
        if !finite {
            return Err(invalid("margin and gap must be non-negative and finite"));
        }
        Ok(cells)
    }
}

/// Puts the pages of `document` `options.columns x options.rows` to a
/// sheet, in page order; the last sheet may have empty cells.
///
/// # Errors
/// [`OpsError::Limit`] for a grid over [`MAX_CELLS`]; [`OpsError::Invalid`]
/// for a sheet too small for its margins or a document without pages.
pub fn n_up(document: &mut Document<'_>, options: &NupOptions) -> OpsResult<()> {
    let count = page_list(document)?.len();
    let sequence: Vec<Option<usize>> = (0..count).map(Some).collect();
    impose(document, &sequence, options)
}

/// Reorders the pages for a saddle-stitched booklet and puts two to a
/// sheet side by side: printed double-sided and folded, the sheets read
/// in order. Blank pages pad the count to a multiple of four.
///
/// # Errors
/// As [`n_up`].
pub fn booklet(document: &mut Document<'_>, sheet_pt: Option<(f64, f64)>) -> OpsResult<()> {
    let count = page_list(document)?.len();
    let mut options = NupOptions::per_sheet(2);
    options.sheet_pt = sheet_pt;
    impose(document, &booklet_order(count), &options)
}

/// The page order of a saddle-stitched booklet of `count` pages: each
/// group of four is (last, first, second, second-last) moving inwards;
/// `None` is a blank page.
#[must_use]
pub fn booklet_order(count: usize) -> Vec<Option<usize>> {
    let padded = count.div_ceil(4) * 4;
    let page = |index: usize| (index < count).then_some(index);
    let mut order = Vec::with_capacity(padded);
    for sheet in 0..padded / 4 {
        order.push(page(padded - 1 - 2 * sheet));
        order.push(page(2 * sheet));
        order.push(page(2 * sheet + 1));
        order.push(page(padded - 2 - 2 * sheet));
    }
    order
}

/// Places the pages named by `sequence` (0-based indices into the current
/// order, `None` for an empty cell) onto sheets, `columns x rows` cells
/// each, and makes the sheets the document's pages.
///
/// # Errors
/// As [`n_up`], plus [`OpsError::Invalid`] for an index out of range.
pub fn impose(
    document: &mut Document<'_>,
    sequence: &[Option<usize>],
    options: &NupOptions,
) -> OpsResult<()> {
    let cells = options.cells()?;
    let pages = page_list(document)?;
    if pages.is_empty() || sequence.iter().all(Option::is_none) {
        return Err(invalid("nothing to impose"));
    }
    let mut forms: HashMap<usize, PageForm> = HashMap::new();
    for &index in sequence.iter().flatten() {
        let page = *pages
            .get(index)
            .ok_or_else(|| invalid(format!("page index {index} is out of range")))?;
        if let std::collections::hash_map::Entry::Vacant(slot) = forms.entry(index) {
            slot.insert(page_to_form(document, page)?);
        }
    }
    let first = sequence
        .iter()
        .flatten()
        .next()
        .and_then(|index| forms.get(index))
        .copied()
        .ok_or_else(|| invalid("nothing to impose"))?;
    let (sheet_w, sheet_h) = sheet_size(options, &first);
    let cell_w =
        (sheet_w - 2.0 * options.margin_pt - options.gap_pt * (options.columns - 1) as f64)
            / options.columns as f64;
    let cell_h = (sheet_h - 2.0 * options.margin_pt - options.gap_pt * (options.rows - 1) as f64)
        / options.rows as f64;
    if !(cell_w > 0.0 && cell_h > 0.0 && cell_w.is_finite() && cell_h.is_finite()) {
        return Err(invalid("the sheet is too small for its margins and gaps"));
    }
    let mut sheets = Vec::with_capacity(sequence.len().div_ceil(cells));
    for group in sequence.chunks(cells) {
        let mut content = Vec::with_capacity(64 * cells);
        let mut xobjects = Dictionary::with_capacity(cells);
        for (slot, index) in group.iter().enumerate() {
            let (column, row) = cell_position(options, slot);
            let cell = Rect::from_size(
                options.margin_pt + column as f64 * (cell_w + options.gap_pt),
                sheet_h
                    - options.margin_pt
                    - (row + 1) as f64 * cell_h
                    - row as f64 * options.gap_pt,
                cell_w,
                cell_h,
            );
            if options.frame {
                content.extend_from_slice(b"q 0.5 w 0 G ");
                push_rect(&mut content, &cell);
                content.extend_from_slice(b"S Q\n");
            }
            let Some(form) = index.and_then(|index| forms.get(&index)) else {
                continue;
            };
            let name = format!("P{}", slot + 1);
            place_form(&mut content, name.as_bytes(), form, &cell);
            xobjects.set(name.into_bytes(), Object::Reference(form.id));
        }
        let contents = add_content_stream(document, content);
        sheets.push(PageSource::Object(new_sheet(
            document, sheet_w, sheet_h, xobjects, contents,
        )));
    }
    rebuild_pages(document, &sheets)
}

fn sheet_size(options: &NupOptions, first: &PageForm) -> (f64, f64) {
    if let Some(size) = options.sheet_pt {
        return size;
    }
    let (w, h) = (first.width_pt, first.height_pt);
    let fit = |sheet_w: f64, sheet_h: f64| {
        let cell_w = sheet_w / options.columns as f64;
        let cell_h = sheet_h / options.rows as f64;
        (cell_w / w).min(cell_h / h)
    };
    if fit(h, w) > fit(w, h) {
        (h, w)
    } else {
        (w, h)
    }
}

fn cell_position(options: &NupOptions, slot: usize) -> (usize, usize) {
    let (column, row) = if options.column_major {
        (slot / options.rows, slot % options.rows)
    } else {
        (slot % options.columns, slot / options.columns)
    };
    let column = if options.right_to_left {
        options.columns - 1 - column
    } else {
        column
    };
    debug_assert!(column < options.columns && row < options.rows);
    (column, row)
}

/// `q <scale and centre in cell> cm /name Do Q`.
fn place_form(content: &mut Vec<u8>, name: &[u8], form: &PageForm, cell: &Rect) {
    let scale = (cell.width() / form.width_pt).min(cell.height() / form.height_pt);
    let x = cell.x0 + (cell.width() - form.width_pt * scale) / 2.0;
    let y = cell.y0 + (cell.height() - form.height_pt * scale) / 2.0;
    content.extend_from_slice(b"q ");
    Matrix::scale(scale, scale)
        .then(&Matrix::translate(x, y))
        .push_cm(content);
    content.push(b'/');
    content.extend_from_slice(name);
    content.extend_from_slice(b" Do Q\n");
}

fn new_sheet(
    document: &mut Document<'_>,
    width_pt: f64,
    height_pt: f64,
    xobjects: Dictionary<'static>,
    contents: ObjectId,
) -> ObjectId {
    let mut resources = Dictionary::with_capacity(1);
    resources.set("XObject", xobjects);
    let mut page = Dictionary::with_capacity(4);
    page.set("Type", Object::name("Page"));
    page.set(
        "MediaBox",
        Rect::from_size(0.0, 0.0, width_pt, height_pt).to_object(),
    );
    page.set("Resources", resources);
    page.set("Contents", Object::Reference(contents));
    document.add_object(page)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::doc::tests_support::pages_document;

    #[test]
    fn booklet_order_pads_and_folds() {
        assert_eq!(
            booklet_order(8),
            [7, 0, 1, 6, 5, 2, 3, 4].map(Some).to_vec()
        );
        assert_eq!(booklet_order(3), vec![None, Some(0), Some(1), Some(2)]);
        assert_eq!(booklet_order(0).len(), 0);
    }

    #[test]
    fn four_up_places_forms() {
        let mut document = pages_document(6);
        n_up(&mut document, &NupOptions::per_sheet(4)).unwrap();
        let pages = page_list(&document).unwrap();
        assert_eq!(pages.len(), 2);
        let content = crate::doc::page_content(&document, pages[1]);
        let text = String::from_utf8_lossy(&content);
        assert_eq!(text.matches(" Do Q").count(), 2, "{text}");
        assert!(
            text.starts_with("q 0.5 0 0 0.5 0 396 cm\n/P1 Do Q"),
            "{text}"
        );
        crate::doc::remove_unused_objects(&mut document);
        let saved = crate::doc::save(&document);
        let reloaded = Document::load(&saved).unwrap();
        assert_eq!(reloaded.page_ids().len(), 2);
    }

    #[test]
    fn two_up_turns_the_sheet() {
        let mut document = pages_document(2);
        n_up(&mut document, &NupOptions::per_sheet(2)).unwrap();
        assert_eq!(
            crate::boxes::page_size(&document, 0).unwrap(),
            (792.0, 612.0)
        );
        let mut bad = NupOptions::per_sheet(4);
        bad.margin_pt = 400.0;
        assert!(n_up(&mut document, &bad).is_err());
        assert!(
            n_up(
                &mut document,
                &NupOptions {
                    columns: 1000,
                    ..NupOptions::per_sheet(2)
                }
            )
            .is_err()
        );
    }
}
