//! `WordprocessingML` table layout, vertical/horizontal merges, and repeated-header pagination.
use super::styles::{
    BorderSide, Borders, StyleSheet, merge_borders, parse_borders, parse_cell_margins, toggle,
    twips_u64,
};
use super::{
    DocState, MeasuredPara, SectionGeometry, WordPartCtx, measure_paragraph,
    paint_measured_paragraph,
};
use crate::color::{Rgb, parse_hex_rgb};
use crate::text::Canvas;
use crate::xml::Node;
use crate::{Error, Result, invalid};

const MAX_TABLE_COLS: usize = 256;
const MAX_TABLE_ROWS: usize = 10_000;
const MAX_TABLE_DEPTH: usize = 3;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum VAlign {
    #[default]
    Top,
    Center,
    Bottom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VMerge {
    None,
    Restart,
    Continue,
}

enum CellItem {
    Para(MeasuredPara),
    Table(TableLayout),
}

struct CellLayout {
    col: usize,
    col_span: usize,
    row_span: usize,
    v_merge: VMerge,
    width: f64,
    margins: [f64; 4], // top, right, bottom, left
    v_align: VAlign,
    shading: Option<Rgb>,
    borders: Borders,
    items: Vec<CellItem>,
    content_height: f64,
}

struct RowLayout {
    is_header: bool,
    exact_height: Option<f64>,
    height: f64,
    cells: Vec<CellLayout>,
}

struct TableLayout {
    grid_cols: Vec<f64>,
    tbl_borders: Borders,
    rows: Vec<RowLayout>,
    total_height: f64,
}

fn parse_width_pt(node: &Node, avail: f64) -> Result<Option<f64>> {
    let Some(w_raw) = node.local_attr("w") else {
        return Ok(None);
    };
    let kind = node.local_token("type").unwrap_or("dxa");
    match kind {
        "dxa" => {
            let pt = twips_u64(w_raw)?;
            Ok((pt > 0.0).then_some(pt))
        }
        "pct" => {
            let pct = w_raw.trim().parse::<u64>().map_err(|_| invalid())?;
            if pct > 5000 {
                return Err(Error::Limit("table width percentage"));
            }
            Ok((pct > 0).then_some(avail * (pct as f64 / 5000.0)))
        }
        _ => Ok(None),
    }
}

/// Parses, measures, and paginates a `w:tbl` element into `state`.
pub(super) fn render_table(
    tbl: &Node,
    avail_width: f64,
    x_origin: f64,
    state: &mut DocState<'_, '_, '_>,
    part: &WordPartCtx<'_>,
) -> Result<()> {
    let mut total_rows_budget = 0usize;
    let Some(layout) = measure_table(tbl, avail_width, 1, &mut total_rows_budget, 0, state, part)?
    else {
        return Ok(());
    };
    let TableLayout {
        grid_cols,
        tbl_borders,
        rows,
        ..
    } = layout;
    let num_cols = grid_cols.len();

    // Identify leading repeated header rows.
    let header_count = rows.iter().take_while(|r| r.is_header).count();
    let header_height: f64 = rows[..header_count].iter().map(|r| r.height).sum();
    let body_avail_h = state.body_height();

    // Validate that no vMerge crosses the repeated header boundary and that no
    // single row or transitive inseparable vMerge chunk + repeated headers exceeds
    // the page body height.
    for (idx, row) in rows.iter().enumerate() {
        let overhead = if idx >= header_count {
            header_height
        } else {
            0.0
        };
        if row.height + overhead > body_avail_h + 0.01 {
            return Err(Error::Unsupported("oversized table cell"));
        }
        for cell in &row.cells {
            if cell.row_span > 1 {
                if idx < header_count && idx + cell.row_span > header_count {
                    return Err(Error::Unsupported("vMerge crosses table header"));
                }
                let group_h: f64 = rows[idx..idx + cell.row_span]
                    .iter()
                    .map(|r| r.height)
                    .sum();
                if group_h + overhead > body_avail_h + 0.01 {
                    return Err(Error::Unsupported("oversized table cell"));
                }
            }
        }
    }

    // Pre-compute and validate transitive inseparable chunks (staggered overlapping vMerge spans).
    let total_rows = rows.len();
    let mut chunks: Vec<(usize, usize, f64)> = Vec::new();
    {
        let mut r_idx = 0usize;
        while r_idx < total_rows {
            let mut chunk_end = r_idx + 1;
            let mut scan = r_idx;
            while scan < chunk_end {
                for cell in &rows[scan].cells {
                    if cell.row_span > 1 {
                        chunk_end = chunk_end.max(scan + cell.row_span);
                    }
                }
                scan += 1;
            }
            if r_idx < header_count && chunk_end > header_count {
                return Err(Error::Unsupported("vMerge crosses table header"));
            }
            let chunk_h: f64 = rows[r_idx..chunk_end].iter().map(|r| r.height).sum();
            let overhead = if r_idx >= header_count {
                header_height
            } else {
                0.0
            };
            if chunk_h + overhead > body_avail_h + 0.01 {
                return Err(Error::Unsupported("oversized table cell"));
            }
            chunks.push((r_idx, chunk_end, chunk_h));
            r_idx = chunk_end;
        }
    }

    // Paginate rows across pages, repeating header rows on continuation pages.
    let mut x_cols = Vec::with_capacity(num_cols + 1);
    let mut acc_x = x_origin;
    for &w in &grid_cols {
        x_cols.push(acc_x);
        acc_x += w;
    }
    x_cols.push(acc_x);

    let geom = state.geometry();
    for (row_idx, chunk_end, chunk_h) in chunks {
        // If starting a table or next row chunk does not fit, advance to a fresh page.
        if state.y - chunk_h < state.body_bottom() - 0.01 {
            state.new_page()?;
            // Repeat leading header rows on continuation page when drawing body rows.
            if row_idx >= header_count && header_count > 0 {
                for h_idx in 0..header_count {
                    draw_row_at(
                        &rows,
                        h_idx,
                        &x_cols,
                        &tbl_borders,
                        state.page,
                        &mut state.y,
                        state.canvas,
                        geom,
                        true,
                        h_idx + 1 == total_rows,
                    )?;
                }
            }
        }

        for idx in row_idx..chunk_end {
            let is_top = idx == 0 || (idx == header_count && header_count == 0);
            let is_bottom = idx + 1 == total_rows;
            draw_row_at(
                &rows,
                idx,
                &x_cols,
                &tbl_borders,
                state.page,
                &mut state.y,
                state.canvas,
                geom,
                is_top,
                is_bottom,
            )?;
        }
    }

    // Small spacing after table.
    state.y -= 4.0;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn measure_table(
    tbl: &Node,
    avail_width: f64,
    depth: usize,
    total_rows: &mut usize,
    stack_cols: usize,
    state: &mut DocState<'_, '_, '_>,
    part: &WordPartCtx<'_>,
) -> Result<Option<TableLayout>> {
    if depth > MAX_TABLE_DEPTH {
        return Err(Error::Limit("table nesting"));
    }

    let tbl_pr = tbl.child("tblPr");
    let tbl_style_id = tbl_pr
        .and_then(|p| p.child("tblStyle"))
        .and_then(|s| s.local_attr("val"));
    let (mut tbl_borders, style_margins) = state.styles.resolve_table_style(tbl_style_id)?;
    let mut cell_margins = style_margins.unwrap_or([2.0, 5.4, 2.0, 5.4]);
    let mut tbl_shading = None;
    let mut explicit_tbl_w = None;

    if let Some(pr) = tbl_pr {
        if let Some(b) = pr.child("tblBorders") {
            merge_borders(&mut tbl_borders, parse_borders(b)?);
        }
        if let Some(m) = pr.child("tblCellMar") {
            cell_margins = parse_cell_margins(m)?;
        }
        if let Some(shd) = pr.child("shd")
            && let Some(fill) = shd.local_token("fill")
            && !fill.eq_ignore_ascii_case("auto")
        {
            tbl_shading = parse_hex_rgb(fill);
        }
        if let Some(tw) = pr.child("tblW") {
            explicit_tbl_w = parse_width_pt(tw, avail_width)?;
        }
    }

    // Collect grid column widths from `w:tblGrid/w:gridCol`.
    let mut grid_cols: Vec<f64> = Vec::new();
    if let Some(grid) = tbl.child("tblGrid") {
        for col in grid.named("gridCol") {
            if stack_cols.saturating_add(grid_cols.len()) >= MAX_TABLE_COLS {
                return Err(Error::Limit("table columns"));
            }
            let w = col
                .local_attr("w")
                .map(twips_u64)
                .transpose()?
                .unwrap_or(0.0);
            grid_cols.push(w);
        }
    }

    // Count rows (skipping tracked-deleted rows `trPr/del`) and determine fallback column count if `tblGrid` was absent.
    let raw_rows: Vec<&Node> = tbl
        .named("tr")
        .filter(|tr| tr.child("trPr").and_then(|p| p.child("del")).is_none())
        .collect();
    if raw_rows.is_empty() {
        return Ok(None);
    }
    *total_rows = total_rows.saturating_add(raw_rows.len());
    if *total_rows > MAX_TABLE_ROWS {
        return Err(Error::Limit("table rows"));
    }
    if grid_cols.is_empty() {
        let mut max_cols = 0usize;
        for tr in &raw_rows {
            let mut count = 0usize;
            for tc in tr.named("tc") {
                let span = tc
                    .child("tcPr")
                    .and_then(|p| p.child("gridSpan"))
                    .and_then(|g| g.local_attr("val"))
                    .and_then(|v| v.trim().parse::<usize>().ok())
                    .unwrap_or(1)
                    .max(1);
                count = count.saturating_add(span);
            }
            max_cols = max_cols.max(count);
        }
        if max_cols == 0 || stack_cols.saturating_add(max_cols) > MAX_TABLE_COLS {
            return Err(Error::Limit("table columns"));
        }
        let target_w = explicit_tbl_w.unwrap_or(avail_width).min(avail_width);
        let col_w = target_w / max_cols as f64;
        grid_cols = vec![col_w; max_cols];
    }

    // Normalize column widths to fit within `avail_width`.
    let sum_grid: f64 = grid_cols.iter().sum();
    if sum_grid <= 0.0 {
        let col_w = avail_width / grid_cols.len() as f64;
        grid_cols.fill(col_w);
    } else if sum_grid > avail_width + 0.5 {
        if sum_grid > avail_width * 1.25 {
            return Err(Error::Unsupported("oversized table width"));
        }
        let scale = avail_width / sum_grid;
        for w in &mut grid_cols {
            *w *= scale;
        }
    }
    let num_cols = grid_cols.len();
    let child_stack_cols = stack_cols.saturating_add(num_cols);

    // Parse and measure every row.
    let mut rows: Vec<RowLayout> = Vec::with_capacity(raw_rows.len());
    for tr in &raw_rows {
        let tr_pr = tr.child("trPr");
        let is_header = tr_pr
            .and_then(|p| p.child("tblHeader"))
            .map(toggle)
            .transpose()?
            .unwrap_or(false);
        let (min_height, exact_height) = match tr_pr.and_then(|p| p.child("trHeight")) {
            Some(th) => {
                let h = th
                    .local_attr("val")
                    .map(twips_u64)
                    .transpose()?
                    .unwrap_or(0.0);
                let exact = th.local_token("hRule") == Some("exact");
                if exact && h > 0.0 {
                    (h, Some(h))
                } else {
                    (h, None)
                }
            }
            None => (0.0, None),
        };

        let mut cells = Vec::new();
        let mut col_idx = 0usize;
        for tc in tr.named("tc") {
            let tc_pr = tc.child("tcPr");
            let col_span = tc_pr
                .and_then(|p| p.child("gridSpan"))
                .and_then(|g| g.local_attr("val"))
                .map(|v| v.trim().parse::<usize>().map_err(|_| invalid()))
                .transpose()?
                .unwrap_or(1);
            if col_span == 0
                || col_idx
                    .checked_add(col_span)
                    .is_none_or(|end| end > num_cols)
            {
                return Err(Error::Invalid("table gridSpan out of range".into()));
            }
            let v_merge = match tc_pr.and_then(|p| p.child("vMerge")) {
                None => VMerge::None,
                Some(vm) => match vm.local_token("val") {
                    Some("restart") => VMerge::Restart,
                    None | Some("continue") => VMerge::Continue,
                    Some(_) => return Err(invalid()),
                },
            };
            let v_align = match tc_pr
                .and_then(|p| p.child("vAlign"))
                .and_then(|v| v.local_token("val"))
            {
                Some("center") => VAlign::Center,
                Some("bottom") => VAlign::Bottom,
                _ => VAlign::Top,
            };
            let margins = match tc_pr.and_then(|p| p.child("tcMar")) {
                Some(m) => parse_cell_margins(m)?,
                None => cell_margins,
            };
            let shading = tc_pr
                .and_then(|p| p.child("shd"))
                .and_then(|s| s.local_token("fill"))
                .filter(|f| !f.eq_ignore_ascii_case("auto"))
                .and_then(parse_hex_rgb)
                .or(tbl_shading);
            let borders = match tc_pr.and_then(|p| p.child("tcBorders")) {
                Some(b) => parse_borders(b)?,
                None => Borders::default(),
            };
            let cell_w: f64 = grid_cols[col_idx..col_idx + col_span].iter().sum();
            let inner_w = cell_w - margins[1] - margins[3];
            if inner_w < 4.0 {
                return Err(Error::Unsupported("narrow table cell"));
            }

            let mut items = Vec::new();
            let mut content_height = 0.0_f64;
            if v_merge != VMerge::Continue {
                for child in &tc.children {
                    match child.name.as_str() {
                        "p" => {
                            let mp = measure_paragraph(
                                child,
                                inner_w,
                                tbl_style_id,
                                true,
                                true,
                                state,
                                part,
                            )?;
                            if mp.has_page_break {
                                return Err(Error::Unsupported("page break inside table cell"));
                            }
                            content_height += mp.total_height;
                            items.push(CellItem::Para(mp));
                        }
                        "tbl" => {
                            if let Some(sub) = measure_table(
                                child,
                                inner_w,
                                depth + 1,
                                total_rows,
                                child_stack_cols,
                                state,
                                part,
                            )? {
                                if sub.total_height > state.body_height() + 0.01 {
                                    return Err(Error::Unsupported("oversized table cell"));
                                }
                                content_height += sub.total_height;
                                items.push(CellItem::Table(sub));
                            }
                        }
                        _ => (),
                    }
                }
            }

            cells.push(CellLayout {
                col: col_idx,
                col_span,
                row_span: 1,
                v_merge,
                width: cell_w,
                margins,
                v_align,
                shading,
                borders,
                items,
                content_height,
            });
            col_idx += col_span;
        }

        // Initial row height from non-vMerged cells + row min/exact height.
        let mut row_h = min_height.max(12.0);
        for cell in &cells {
            if cell.v_merge == VMerge::None {
                let needed = cell.content_height + cell.margins[0] + cell.margins[2];
                if let Some(exact) = exact_height {
                    if needed > exact + 1.0 {
                        return Err(Error::Unsupported("oversized table cell"));
                    }
                } else {
                    row_h = row_h.max(needed);
                }
            }
        }
        if let Some(exact) = exact_height {
            row_h = exact;
        }
        rows.push(RowLayout {
            is_header,
            exact_height,
            height: row_h,
            cells,
        });
    }

    // Resolve vertical merges (`vMerge="restart"` .. `vMerge="continue"`).
    for r in 0..rows.len() {
        let cell_count = rows[r].cells.len();
        for ci in 0..cell_count {
            if rows[r].cells[ci].v_merge != VMerge::Restart {
                continue;
            }
            let col = rows[r].cells[ci].col;
            let mut span = 1usize;
            while r + span < rows.len() {
                let continues = rows[r + span]
                    .cells
                    .iter()
                    .any(|c| c.col == col && c.v_merge == VMerge::Continue);
                if continues {
                    span += 1;
                } else {
                    break;
                }
            }
            rows[r].cells[ci].row_span = span;
            let needed = rows[r].cells[ci].content_height
                + rows[r].cells[ci].margins[0]
                + rows[r].cells[ci].margins[2];
            let spanned_h: f64 = rows[r..r + span].iter().map(|row| row.height).sum();
            if needed > spanned_h {
                let extra = needed - spanned_h;
                let last_row = &mut rows[r + span - 1];
                if last_row.exact_height.is_some() {
                    return Err(Error::Unsupported("oversized table cell"));
                }
                last_row.height += extra;
            }
        }
    }

    let total_height: f64 = rows.iter().map(|r| r.height).sum();
    Ok(Some(TableLayout {
        grid_cols,
        tbl_borders,
        rows,
        total_height,
    }))
}

fn paint_table_in_box(
    tbl: &TableLayout,
    x_origin: f64,
    cursor_y: &mut f64,
    page: usize,
    canvas: &mut Canvas<'_>,
    geom: SectionGeometry,
) -> Result<()> {
    let mut x_cols = Vec::with_capacity(tbl.grid_cols.len() + 1);
    let mut acc_x = x_origin;
    for &w in &tbl.grid_cols {
        x_cols.push(acc_x);
        acc_x += w;
    }
    x_cols.push(acc_x);

    let total_rows = tbl.rows.len();
    for idx in 0..total_rows {
        draw_row_at(
            &tbl.rows,
            idx,
            &x_cols,
            &tbl.tbl_borders,
            page,
            cursor_y,
            canvas,
            geom,
            idx == 0,
            idx + 1 == total_rows,
        )?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn draw_row_at(
    rows: &[RowLayout],
    row_idx: usize,
    x_cols: &[f64],
    tbl_borders: &Borders,
    page: usize,
    y_cursor: &mut f64,
    canvas: &mut Canvas<'_>,
    geom: SectionGeometry,
    is_top_row: bool,
    is_bottom_row: bool,
) -> Result<()> {
    let row = &rows[row_idx];
    let row_top = *y_cursor;
    let row_bottom = row_top - row.height;
    let num_cols = x_cols.len() - 1;

    for cell in &row.cells {
        if cell.v_merge == VMerge::Continue {
            continue;
        }
        let span_h: f64 = rows[row_idx..row_idx + cell.row_span]
            .iter()
            .map(|r| r.height)
            .sum();
        let x0 = x_cols[cell.col];
        let x1 = x_cols[cell.col + cell.col_span];
        let y_bot = row_top - span_h;
        let y_top = row_top;

        // 1. Cell shading
        if let Some(bg) = cell.shading {
            canvas.rect(page, [x0, y_bot, cell.width, span_h], bg, true)?;
        }

        // 2. Cell borders (cell override > table outer/inner border)
        let top_b = cell.borders.top.or(if is_top_row {
            tbl_borders.top
        } else {
            tbl_borders.inside_h.or(tbl_borders.top)
        });
        let bot_b =
            cell.borders
                .bottom
                .or(if is_bottom_row || row_idx + cell.row_span == rows.len() {
                    tbl_borders.bottom
                } else {
                    tbl_borders.inside_h.or(tbl_borders.bottom)
                });
        let left_b = cell.borders.left.or(if cell.col == 0 {
            tbl_borders.left
        } else {
            tbl_borders.inside_v.or(tbl_borders.left)
        });
        let right_b = cell
            .borders
            .right
            .or(if cell.col + cell.col_span == num_cols {
                tbl_borders.right
            } else {
                tbl_borders.inside_v.or(tbl_borders.right)
            });

        draw_border(canvas, page, [x0, y_top], [x1, y_top], top_b)?;
        draw_border(canvas, page, [x0, y_bot], [x1, y_bot], bot_b)?;
        draw_border(canvas, page, [x0, y_bot], [x0, y_top], left_b)?;
        draw_border(canvas, page, [x1, y_bot], [x1, y_top], right_b)?;

        // 3. Cell items (paragraphs and nested tables) with vertical alignment
        let inner_h = (span_h - cell.margins[0] - cell.margins[2]).max(0.0);
        let extra_v = (inner_h - cell.content_height).max(0.0);
        let start_y = match cell.v_align {
            VAlign::Top => y_top - cell.margins[0],
            VAlign::Center => y_top - cell.margins[0] - extra_v * 0.5,
            VAlign::Bottom => y_top - cell.margins[0] - extra_v,
        };
        let mut cursor_y = start_y;
        let inner_x = x0 + cell.margins[3];
        let inner_w = cell.width - cell.margins[1] - cell.margins[3];
        for item in &cell.items {
            match item {
                CellItem::Para(mp) => {
                    paint_measured_paragraph(
                        canvas,
                        page,
                        mp,
                        inner_x,
                        &mut cursor_y,
                        inner_w,
                        geom,
                        None,
                    )?;
                }
                CellItem::Table(sub) => {
                    paint_table_in_box(sub, inner_x, &mut cursor_y, page, canvas, geom)?;
                }
            }
        }
    }

    *y_cursor = row_bottom;
    Ok(())
}

fn draw_border(
    canvas: &mut Canvas<'_>,
    page: usize,
    p1: [f64; 2],
    p2: [f64; 2],
    side: Option<BorderSide>,
) -> Result<()> {
    if let Some(b) = side
        && b.width > 0.0
    {
        canvas.line(page, p1, p2, b.width, b.color)?;
    }
    Ok(())
}

#[allow(dead_code)]
fn _assert_style_sheet_used(_: &StyleSheet) {}
