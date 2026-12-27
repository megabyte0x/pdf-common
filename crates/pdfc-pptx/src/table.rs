//! Tables (ECMA-376 Part 1, 21.1.3 `tbl`) and automatic paging of long
//! tables onto continuation slides.

use crate::PptxError;
use crate::color::{Color, Fill};
use crate::rels::DrawCtx;
use crate::shape::{Dash, LineStyle, write_cnvpr};
use crate::text::{
    Anchor, ParagraphProps, ParagraphStyled, RunStyle, Styled, TextBody, estimate_height_emu,
    write_paragraphs,
};
use crate::units::{EMU_PER_POINT, Frame, Length, Rect, emu_from_f64};
use crate::xml::Xml;

/// A cell border.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Border {
    /// Colour.
    pub color: Color,
    /// Width in points; 0 removes the border.
    pub width_pt: f64,
    /// Dash pattern.
    pub dash: Dash,
}

impl Border {
    /// A solid border.
    #[must_use]
    pub fn new(color: Color, width_pt: f64) -> Self {
        Self {
            color,
            width_pt,
            dash: Dash::Solid,
        }
    }
}

/// One table cell.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cell {
    /// Content and character/paragraph formatting.
    pub text: TextBody,
    /// Background.
    pub fill: Option<Fill>,
    /// Borders left, right, top, bottom; unset sides use the table's.
    pub borders: [Option<Border>; 4],
    /// Insets left, top, right, bottom in points.
    pub margins_pt: Option<[f64; 4]>,
    /// Vertical anchoring.
    pub anchor: Option<Anchor>,
    /// Columns this cell spans (at least 1).
    pub col_span: u32,
    /// Rows this cell spans (at least 1).
    pub row_span: u32,
}

impl Cell {
    /// A cell holding plain text.
    #[must_use]
    pub fn new(text: impl Into<TextBody>) -> Self {
        Self {
            text: text.into(),
            col_span: 1,
            row_span: 1,
            ..Self::default()
        }
    }

    /// Sets the background.
    #[must_use]
    pub fn fill(mut self, fill: Fill) -> Self {
        self.fill = Some(fill);
        self
    }

    /// Sets all four borders.
    #[must_use]
    pub fn border(mut self, border: Border) -> Self {
        self.borders = [Some(border); 4];
        self
    }

    /// Spans `cols` columns and `rows` rows.
    #[must_use]
    pub fn span(mut self, cols: u32, rows: u32) -> Self {
        self.col_span = cols.max(1);
        self.row_span = rows.max(1);
        self
    }

    /// Sets the vertical anchoring.
    #[must_use]
    pub fn anchor(mut self, anchor: Anchor) -> Self {
        self.anchor = Some(anchor);
        self
    }
}

impl Styled for Cell {
    fn run_style_mut(&mut self) -> &mut RunStyle {
        &mut self.text.style
    }
}

impl ParagraphStyled for Cell {
    fn paragraph_props_mut(&mut self) -> &mut ParagraphProps {
        &mut self.text.paragraph
    }
}

impl From<&str> for Cell {
    fn from(text: &str) -> Self {
        Self::new(text)
    }
}

impl From<String> for Cell {
    fn from(text: String) -> Self {
        Self::new(text)
    }
}

/// How a long table continues on new slides.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AutoPage {
    /// Leading rows repeated at the top of every continuation.
    pub repeat_header_rows: u32,
    /// Space kept free at the bottom of each slide.
    pub bottom_margin: Length,
    /// Top of the table on continuation slides; the original top when unset.
    pub continuation_y: Option<Length>,
}

impl Default for AutoPage {
    fn default() -> Self {
        Self {
            repeat_header_rows: 0,
            bottom_margin: Length::inches(0.5),
            continuation_y: None,
        }
    }
}

/// A table. Rows list their cells left to right; a cell that spans
/// several rows or columns covers grid positions, and later rows skip the
/// positions already covered (as in HTML).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Table {
    /// Position and width; the height is the sum of the rows.
    pub rect: Rect,
    /// Rows of cells.
    pub rows: Vec<Vec<Cell>>,
    /// Column widths; equal shares of the width when unset.
    pub col_widths: Option<Vec<Length>>,
    /// Row heights; estimated from the text when unset (rows grow to fit
    /// their text when shown in any case).
    pub row_heights: Option<Vec<Length>>,
    /// Default border of every cell side.
    pub border: Option<Border>,
    /// Default cell background.
    pub fill: Option<Fill>,
    /// Default character formatting.
    pub style: RunStyle,
    /// Default paragraph formatting.
    pub paragraph: ParagraphProps,
    /// Default cell insets left, top, right, bottom in points.
    pub margins_pt: Option<[f64; 4]>,
    /// Split onto continuation slides when it runs off the slide.
    pub auto_page: Option<AutoPage>,
    /// Name shown in the selection pane.
    pub name: Option<String>,
}

impl Table {
    /// A table at `rect` with the given rows.
    #[must_use]
    pub fn new(rect: Rect, rows: Vec<Vec<Cell>>) -> Self {
        Self {
            rect,
            rows,
            ..Self::default()
        }
    }

    /// Sets the column widths.
    #[must_use]
    pub fn col_widths(mut self, widths: Vec<Length>) -> Self {
        self.col_widths = Some(widths);
        self
    }

    /// Sets the row heights.
    #[must_use]
    pub fn row_heights(mut self, heights: Vec<Length>) -> Self {
        self.row_heights = Some(heights);
        self
    }

    /// Sets the default border.
    #[must_use]
    pub fn border(mut self, border: Border) -> Self {
        self.border = Some(border);
        self
    }

    /// Turns on automatic paging.
    #[must_use]
    pub fn auto_page(mut self, auto_page: AutoPage) -> Self {
        self.auto_page = Some(auto_page);
        self
    }
}

impl Styled for Table {
    fn run_style_mut(&mut self) -> &mut RunStyle {
        &mut self.style
    }
}

impl ParagraphStyled for Table {
    fn paragraph_props_mut(&mut self) -> &mut ParagraphProps {
        &mut self.paragraph
    }
}

/// What occupies one grid position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    /// Nothing was given: an empty cell is written.
    Empty,
    /// The top-left corner of cell `(row, index in row)`.
    Anchor(usize, usize),
    /// Covered by a span from the left and/or above.
    Covered { h: bool, v: bool },
}

/// Cells placed on the grid.
#[derive(Debug)]
pub(crate) struct Grid {
    cols: usize,
    slots: Vec<Slot>,
}

impl Grid {
    /// Number of grid columns.
    pub(crate) fn cols(&self) -> usize {
        self.cols
    }

    fn at(&self, row: usize, col: usize) -> Slot {
        self.slots[row * self.cols + col]
    }
}

/// Places every cell, honouring spans.
pub(crate) fn place(table: &Table, max_cells: usize) -> Result<Grid, PptxError> {
    let rows = table.rows.len();
    let mut cols = 0usize;
    // A first pass bounds the width: spans of row 0 plus all later rows.
    for row in &table.rows {
        let w: usize = row.iter().map(|c| c.col_span.max(1) as usize).sum();
        cols = cols.max(w);
    }
    if rows == 0 || cols == 0 {
        return Err(PptxError::InvalidTable("a table needs at least one cell"));
    }
    // Rows may be pushed right by spans from above; this bounds the shift.
    let cols_bound = cols.saturating_mul(2);
    if rows.saturating_mul(cols_bound) > max_cells.saturating_mul(2) {
        return Err(PptxError::LimitExceeded {
            what: "table cells",
            limit: max_cells as u64,
        });
    }
    let mut slots = vec![Slot::Empty; rows * cols_bound];
    let mut used_cols = 0usize;
    for (r, row) in table.rows.iter().enumerate() {
        let mut c = 0usize;
        for (i, cell) in row.iter().enumerate() {
            while c < cols_bound && slots[r * cols_bound + c] != Slot::Empty {
                c += 1;
            }
            let cs = cell.col_span.max(1) as usize;
            let rs = (cell.row_span.max(1) as usize).min(rows - r);
            if c + cs > cols_bound {
                return Err(PptxError::InvalidTable(
                    "row spans push cells too far right",
                ));
            }
            for dr in 0..rs {
                for dc in 0..cs {
                    let slot = &mut slots[(r + dr) * cols_bound + c + dc];
                    if *slot != Slot::Empty {
                        return Err(PptxError::InvalidTable("overlapping cell spans"));
                    }
                    *slot = if dr == 0 && dc == 0 {
                        Slot::Anchor(r, i)
                    } else {
                        Slot::Covered {
                            h: dc > 0,
                            v: dr > 0,
                        }
                    };
                }
            }
            c += cs;
            used_cols = used_cols.max(c);
        }
    }
    let cols = used_cols.max(1);
    if rows.saturating_mul(cols) > max_cells {
        return Err(PptxError::LimitExceeded {
            what: "table cells",
            limit: max_cells as u64,
        });
    }
    let mut compact = Vec::with_capacity(rows * cols);
    for r in 0..rows {
        compact.extend_from_slice(&slots[r * cols_bound..r * cols_bound + cols]);
    }
    Ok(Grid {
        cols,
        slots: compact,
    })
}

/// Column widths in EMU, summing to (about) the table width.
pub(crate) fn column_widths(table: &Table, cols: usize, frame: Frame, slide_w: i64) -> Vec<i64> {
    if let Some(given) = &table.col_widths
        && !given.is_empty()
    {
        let mut widths: Vec<i64> = given.iter().map(|w| w.to_emu(slide_w).max(0)).collect();
        let last = *widths.last().unwrap_or(&0);
        widths.resize(cols, last);
        widths.truncate(cols);
        return widths;
    }
    let share = frame.w / cols as i64;
    vec![share.max(0); cols]
}

/// Default insets of a cell: 0.1" left and right, 0.05" top and bottom.
const CELL_MARGINS_PT: [f64; 4] = [7.2, 3.6, 7.2, 3.6];
/// Font size assumed when estimating row heights without one set.
const DEFAULT_FONT_PT: f64 = 18.0;

/// Row heights in EMU: given ones, or estimates from the text.
pub(crate) fn row_heights(table: &Table, grid: &Grid, widths: &[i64], slide_h: i64) -> Vec<i64> {
    let rows = table.rows.len();
    let given = table.row_heights.as_deref().unwrap_or(&[]);
    let mut heights = Vec::with_capacity(rows);
    for r in 0..rows {
        if let Some(h) = given.get(r).or(given.last()) {
            heights.push(h.to_emu(slide_h).max(0));
            continue;
        }
        let mut tallest = 0i64;
        for c in 0..grid.cols {
            let Slot::Anchor(ar, ai) = grid.at(r, c) else {
                continue;
            };
            let cell = &table.rows[ar][ai];
            if cell.row_span > 1 {
                continue;
            }
            let span_w: i64 = widths[c..(c + cell.col_span.max(1) as usize).min(grid.cols)]
                .iter()
                .sum();
            let m = cell
                .margins_pt
                .or(table.margins_pt)
                .unwrap_or(CELL_MARGINS_PT);
            let pad = |a: f64, b: f64| emu_from_f64((a + b) * EMU_PER_POINT as f64).max(0);
            let fallback = table.style.size_pt.unwrap_or(DEFAULT_FONT_PT);
            let text_h = estimate_height_emu(&cell.text, span_w - pad(m[0], m[2]), fallback);
            tallest = tallest.max(text_h + pad(m[1], m[3]));
        }
        heights.push(tallest.max(1));
    }
    heights
}

/// Splits rows into pages that fit; returns the row ranges of each page
/// (header rows are not included in later ranges).
pub(crate) fn paginate(
    grid: &Grid,
    heights: &[i64],
    first_avail: i64,
    later_avail: i64,
    header_rows: usize,
) -> Vec<(usize, usize)> {
    let rows = heights.len();
    // A page may end before row r only if no cell spans across it.
    let can_break_before =
        |r: usize| (0..grid.cols).all(|c| !matches!(grid.at(r, c), Slot::Covered { v: true, .. }));
    let header_h: i64 = heights[..header_rows.min(rows)].iter().sum();
    let mut pages = Vec::new();
    let mut start = 0usize;
    let mut avail = first_avail;
    while start < rows {
        let mut used = 0i64;
        let mut end = start;
        let mut last_break = None;
        // Each pass adds one row.
        while end < rows {
            if end > start && can_break_before(end) {
                last_break = Some(end);
            }
            if end > start && used + heights[end] > avail {
                break;
            }
            used += heights[end];
            end += 1;
        }
        if end < rows {
            if let Some(b) = last_break.filter(|&b| b > start) {
                end = b;
            }
        } else {
            end = rows;
        }
        pages.push((start, end));
        start = end;
        avail = (later_avail - header_h).max(1);
    }
    pages
}

/// Writes a table's `<p:graphicFrame>` showing `rows` (indices into the
/// table; header rows of continuations are passed in front).
pub(crate) fn write_table(
    x: &mut Xml,
    table: &Table,
    rows: &[usize],
    top_emu: Option<i64>,
    ctx: &mut DrawCtx<'_>,
    max_cells: usize,
) -> Result<(), PptxError> {
    let grid = place(table, max_cells)?;
    let (sw, sh) = (ctx.slide_width_emu, ctx.slide_height_emu);
    let mut frame = table.rect.resolve(sw, sh);
    if let Some(top) = top_emu {
        frame.y = top;
    }
    let widths = column_widths(table, grid.cols, frame, sw);
    let heights = row_heights(table, &grid, &widths, sh);
    frame.w = widths.iter().sum();
    frame.h = rows.iter().map(|&r| heights[r]).sum();
    let id = ctx.shape_id();
    x.raw("<p:graphicFrame><p:nvGraphicFramePr>");
    write_cnvpr(x, id, table.name.as_deref(), "Table", None, None, ctx)?;
    x.raw("<p:cNvGraphicFramePr><a:graphicFrameLocks noGrp=\"1\"/></p:cNvGraphicFramePr><p:nvPr/></p:nvGraphicFramePr>");
    crate::shape::write_xfrm(x, "p:xfrm", frame, crate::shape::Transform::default());
    x.raw("<a:graphic><a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/table\"><a:tbl><a:tblPr/><a:tblGrid>");
    for w in &widths {
        x.raw("<a:gridCol");
        x.attr_int("w", *w);
        x.raw("/>");
    }
    x.raw("</a:tblGrid>");
    for (pos, &r) in rows.iter().enumerate() {
        // Spans from rows not shown on this page are cut at the page top.
        let first_shown = pos == 0 || rows[pos - 1] + 1 != r;
        x.raw("<a:tr");
        x.attr_int("h", heights[r]);
        x.raw(">");
        for c in 0..grid.cols {
            write_slot(x, table, &grid, rows, pos, r, c, first_shown, ctx)?;
        }
        x.raw("</a:tr>");
    }
    x.raw("</a:tbl></a:graphicData></a:graphic></p:graphicFrame>");
    Ok(())
}

/// Rows of `rows[pos..]` that continue directly from `r` (for clipping a
/// row span to the rows shown).
fn shown_run(rows: &[usize], pos: usize) -> usize {
    let mut n = 1;
    while pos + n < rows.len() && rows[pos + n] == rows[pos + n - 1] + 1 {
        n += 1;
    }
    n
}

#[allow(clippy::too_many_arguments)]
fn write_slot(
    x: &mut Xml,
    table: &Table,
    grid: &Grid,
    rows: &[usize],
    pos: usize,
    r: usize,
    c: usize,
    first_shown: bool,
    ctx: &mut DrawCtx<'_>,
) -> Result<(), PptxError> {
    match grid.at(r, c) {
        Slot::Anchor(ar, ai) => {
            let cell = &table.rows[ar][ai];
            let row_span = (cell.row_span.max(1) as usize).min(shown_run(rows, pos));
            write_cell(
                x,
                table,
                Some(cell),
                cell.col_span.max(1),
                row_span as u32,
                (false, false),
                ctx,
            )
        }
        Slot::Covered { v: true, .. } if first_shown => {
            // The anchor is on an earlier page: this row starts the span anew.
            let (mut ar, mut ac) = (r, c);
            while ar > 0 && matches!(grid.at(ar, ac), Slot::Covered { v: true, .. }) {
                ar -= 1;
            }
            while ac > 0 && matches!(grid.at(ar, ac), Slot::Covered { h: true, .. }) {
                ac -= 1;
            }
            if let Slot::Anchor(sr, si) = grid.at(ar, ac) {
                let cell = &table.rows[sr][si];
                let rest = (sr + cell.row_span.max(1) as usize).saturating_sub(r);
                let span = rest.min(shown_run(rows, pos)).max(1) as u32;
                let hmerge = c > ac;
                if hmerge {
                    return write_cell(x, table, None, 1, 1, (true, false), ctx);
                }
                return write_cell(
                    x,
                    table,
                    Some(cell),
                    cell.col_span.max(1),
                    span,
                    (false, false),
                    ctx,
                );
            }
            write_cell(x, table, None, 1, 1, (false, false), ctx)
        }
        Slot::Covered { h, v } => write_cell(x, table, None, 1, 1, (h, v), ctx),
        Slot::Empty => write_cell(x, table, None, 1, 1, (false, false), ctx),
    }
}

/// Writes one `<a:tc>`; `merged` is (hMerge, vMerge) for covered cells.
fn write_cell(
    x: &mut Xml,
    table: &Table,
    cell: Option<&Cell>,
    col_span: u32,
    row_span: u32,
    merged: (bool, bool),
    ctx: &mut DrawCtx<'_>,
) -> Result<(), PptxError> {
    x.raw("<a:tc");
    if col_span > 1 {
        x.attr_int("gridSpan", i64::from(col_span));
    }
    if row_span > 1 {
        x.attr_int("rowSpan", i64::from(row_span));
    }
    if merged.0 {
        x.raw(" hMerge=\"1\"");
    }
    if merged.1 {
        x.raw(" vMerge=\"1\"");
    }
    x.raw("><a:txBody><a:bodyPr/><a:lstStyle/>");
    let empty = Cell::default();
    let content = cell.unwrap_or(&empty);
    write_paragraphs(x, &content.text, &[&table.style], &[&table.paragraph], ctx)?;
    x.raw("</a:txBody><a:tcPr");
    if let Some(m) = content.margins_pt.or(table.margins_pt) {
        for (name, v) in [
            ("marL", m[0]),
            ("marR", m[2]),
            ("marT", m[1]),
            ("marB", m[3]),
        ] {
            x.attr_int(name, emu_from_f64(v * EMU_PER_POINT as f64).max(0));
        }
    }
    if let Some(a) = content.anchor {
        x.attr("anchor", a.as_str());
    }
    x.raw(">");
    // Schema order: left, right, top, bottom.
    for (i, tag) in ["a:lnL", "a:lnR", "a:lnT", "a:lnB"].into_iter().enumerate() {
        if let Some(b) = content.borders[i].or(table.border) {
            write_border(x, tag, b);
        }
    }
    if let Some(fill) = content.fill.or(table.fill) {
        fill.write(x);
    }
    x.raw("</a:tcPr></a:tc>");
    Ok(())
}

fn write_border(x: &mut Xml, tag: &str, b: Border) {
    if b.width_pt <= 0.0 {
        x.raw("<");
        x.raw(tag);
        x.raw(" w=\"0\"><a:noFill/></");
        x.raw(tag);
        x.raw(">");
        return;
    }
    LineStyle::new(b.color, b.width_pt)
        .dash(b.dash)
        .write(x, tag);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(rows: Vec<Vec<Cell>>) -> Table {
        Table::new(Rect::inches(0.0, 0.0, 6.0, 1.0), rows)
    }

    #[test]
    fn spans_are_placed_like_html() {
        let table = t(vec![
            vec![Cell::new("a").span(2, 2), Cell::new("b")],
            vec![Cell::new("c")],
            vec![Cell::new("d"), Cell::new("e"), Cell::new("f")],
        ]);
        let g = place(&table, 1000).unwrap_or_else(|_| unreachable!());
        assert_eq!(g.cols, 3);
        assert_eq!(g.at(0, 0), Slot::Anchor(0, 0));
        assert_eq!(g.at(0, 1), Slot::Covered { h: true, v: false });
        assert_eq!(g.at(1, 0), Slot::Covered { h: false, v: true });
        assert_eq!(g.at(1, 1), Slot::Covered { h: true, v: true });
        assert_eq!(g.at(1, 2), Slot::Anchor(1, 0));
        assert_eq!(g.at(2, 2), Slot::Anchor(2, 2));
    }

    #[test]
    fn pages_break_between_rows() {
        let table = t((0..10).map(|i| vec![Cell::new(i.to_string())]).collect());
        let g = place(&table, 1000).unwrap_or_else(|_| unreachable!());
        let heights = vec![10; 10];
        let pages = paginate(&g, &heights, 35, 45, 1);
        assert_eq!(pages, vec![(0, 3), (3, 6), (6, 9), (9, 10)]);
    }
}
