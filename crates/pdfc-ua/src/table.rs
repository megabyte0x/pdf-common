//! Table geometry and header cells (Matterhorn checkpoint 15).

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use pdfc_core::Object;

use crate::Checker;
use crate::kind::Kind;
use crate::report::Place;
use crate::rules::Rule;
use crate::tree::Element;

/// Most columns of a table that is checked.
pub const TABLE_COLUMNS_MAX: usize = 4_096;
/// Most rows of a table that is checked.
pub const TABLE_ROWS_MAX: usize = 1 << 17;
/// Most places of a table's grid, rows times columns.
pub const TABLE_GRID_MAX: usize = 1 << 22;
/// Most IDs in the `/Headers` of one cell.
const CELL_HEADERS_MAX: usize = 4_096;

struct Cell<'t, 'a> {
    element: &'t Element<'a>,
    row: usize,
    column: usize,
    /// The first row below and the first column after the cell.
    bottom: usize,
    end: usize,
}

impl Cell<'_, '_> {
    fn is_header(&self) -> bool {
        self.element.kind() == Some(Kind::TH)
    }
}

/// A row and the number of its row group, 0 for rows directly in the table.
type Row<'t, 'a> = (&'t Element<'a>, usize);

/// Cells placed on a grid whose width is the widest row's.
struct Grid<'t, 'a> {
    cells: Vec<Cell<'t, 'a>>,
    /// Columns covered in each row.
    lengths: Vec<usize>,
    overlaps: Vec<&'t Element<'a>>,
    /// The columns end in different rows below the last one.
    ragged: bool,
    /// Some cell reaches out of the row group it stands in.
    leaves_group: bool,
}

/// Places the cells of `rows` the way ISO 32000 lays out tables: each cell
/// takes the next free column of its row.
fn lay_out<'t, 'a>(
    checker: &'t Checker<'a>,
    rows: &[Row<'t, 'a>],
) -> Result<Grid<'t, 'a>, &'static str> {
    if rows.len() > TABLE_ROWS_MAX {
        return Err("a table has more rows than are checked");
    }
    let mut grid = Grid {
        cells: Vec::new(),
        lengths: Vec::with_capacity(rows.len()),
        overlaps: Vec::new(),
        ragged: false,
        leaves_group: false,
    };
    // For each column, the first row below everything placed in it.
    let mut free_from: Vec<usize> = Vec::new();
    let mut placed = 0usize;
    let mut group_end = 0;
    for (row, (element, group)) in rows.iter().enumerate() {
        // The first row after the group this one is in.
        if row >= group_end {
            group_end = row
                + rows[row..]
                    .iter()
                    .take_while(|other| other.1 == *group)
                    .count();
        }
        let mut column = 0;
        for cell in checker.tree.elements_of(checker.tree.kids(element)) {
            if !matches!(cell.kind(), Some(Kind::TH | Kind::TD)) {
                continue;
            }
            while free_from.get(column).is_some_and(|&free| free > row) {
                column += 1;
            }
            let span = |key: &[u8]| {
                checker
                    .tree
                    .attribute(cell, b"Table", key)
                    .and_then(|value| value.as_i64().ok())
                    .map_or(1, |value| usize::try_from(value).unwrap_or(0))
            };
            // A cell of no width leaves its row short.
            let (row_span, column_span) = (span(b"RowSpan").max(1), span(b"ColSpan"));
            let end = column.saturating_add(column_span);
            if end > TABLE_COLUMNS_MAX {
                return Err("a table has more columns than are checked");
            }
            placed = placed
                .checked_add(column_span)
                .filter(|&placed| placed <= TABLE_GRID_MAX)
                .ok_or("a table has more cells than are checked")?;
            if free_from.len() < end {
                free_from.resize(end, 0);
            }
            if free_from[column..end].iter().any(|&free| free > row) {
                grid.overlaps.push(cell);
            }
            let bottom = row.saturating_add(row_span);
            grid.leaves_group |= bottom > group_end;
            for free in &mut free_from[column..end] {
                *free = (*free).max(bottom);
            }
            grid.cells.push(Cell {
                element: cell,
                row,
                column,
                bottom,
                end,
            });
            column = end;
        }
        grid.lengths
            .push(free_from.iter().filter(|&&free| free > row).count());
    }
    let deepest = free_from.iter().copied().max().unwrap_or(0);
    grid.ragged = deepest > rows.len() && free_from.iter().any(|&free| free != deepest);
    if grid.lengths.len().saturating_mul(free_from.len()) > TABLE_GRID_MAX {
        return Err("a table has more cells than are checked");
    }
    Ok(grid)
}

impl<'a> Checker<'a> {
    /// The elements in `element`, looking through groupings.
    pub(crate) fn significant_kids(&self, element: &Element<'_>) -> Vec<&Element<'a>> {
        let mut found = Vec::new();
        let mut pending: Vec<&Element<'a>> = self
            .tree
            .elements_of(self.tree.kids(element))
            .rev()
            .collect();
        while let Some(next) = pending.pop() {
            if next.kind().is_some_and(Kind::is_transparent) {
                pending.extend(self.tree.elements_of(self.tree.kids(next)).rev());
            } else {
                found.push(next);
            }
        }
        found
    }

    /// Checks the grid of `table` and how its cells reach their headers.
    pub(crate) fn check_table(&mut self, table: &Element<'a>) {
        let mut rows = Vec::new();
        let mut groups = 0usize;
        for kid in self.significant_kids(table) {
            match kid.kind() {
                Some(Kind::TR) => rows.push((kid, 0)),
                Some(Kind::THead | Kind::TBody | Kind::TFoot) => {
                    groups += 1;
                    rows.extend(
                        self.significant_kids(kid)
                            .into_iter()
                            .filter(|row| row.kind() == Some(Kind::TR))
                            .map(|row| (row, groups)),
                    );
                }
                _ => {}
            }
        }
        let place = self.place_of(table);
        let grid = match lay_out(self, &rows) {
            Ok(grid) => grid,
            Err(reason) => return self.report.skip(reason, place),
        };
        let mut found: Vec<(Rule, Place)> = grid
            .overlaps
            .iter()
            .map(|cell| (Rule::CellOverlap, self.place_of(cell)))
            .collect();
        if grid.ragged || self.is_ua2() && grid.leaves_group {
            found.push((Rule::ColumnLength, place));
        } else {
            let first = grid.lengths.first().copied().unwrap_or(0);
            for (row, &length) in rows.iter().zip(&grid.lengths) {
                match length.cmp(&first) {
                    Ordering::Less => found.push((Rule::RowShorter, self.place_of(row.0))),
                    Ordering::Greater => found.push((Rule::RowLonger, self.place_of(row.0))),
                    Ordering::Equal => {}
                }
            }
        }
        self.check_headers(&grid, &mut found);
        for (rule, place) in found {
            self.report.add(rule, place);
        }
    }

    /// Header cells must say what they stand for, unless every other cell
    /// names its headers.
    fn check_headers(&self, grid: &Grid<'_, 'a>, found: &mut Vec<(Rule, Place)>) {
        let unclear: Vec<&Cell<'_, 'a>> = grid
            .cells
            .iter()
            .filter(|cell| cell.is_header())
            .filter(|cell| {
                let scope = self
                    .tree
                    .attribute(cell.element, b"Table", b"Scope")
                    .and_then(|value| value.as_name().ok());
                !matches!(scope, Some(b"Row" | b"Column" | b"Both"))
            })
            .collect();
        if unclear.is_empty() {
            return;
        }
        let ids: HashSet<&[u8]> = grid
            .cells
            .iter()
            .filter(|cell| cell.is_header())
            .filter_map(|cell| cell.element.dict.get_deref(b"ID", self.document).ok())
            .filter_map(|id| id.as_str().ok())
            .collect();
        // PDF 2.0 finds headers without a scope by looking along the row and
        // up the column.
        let mut in_row = vec![usize::MAX; grid.lengths.len()];
        let mut in_column = HashMap::new();
        if self.is_ua2() {
            for cell in grid.cells.iter().filter(|cell| cell.is_header()) {
                // The cells of a table cover each place of the grid once, or
                // overlap within its limit.
                for beside in in_row.iter_mut().take(cell.bottom).skip(cell.row) {
                    *beside = cell.column.min(*beside);
                }
                for column in cell.column..cell.end {
                    let first = in_column.entry(column).or_insert(cell.row);
                    *first = cell.row.min(*first);
                }
            }
        }
        let mut unnamed = false;
        for cell in grid.cells.iter().filter(|cell| !cell.is_header()) {
            let named = self.headers(cell.element);
            let reached = in_row[cell.row] < cell.column
                || in_column
                    .get(&cell.column)
                    .is_some_and(|&row| row < cell.row);
            if reached {
                continue;
            }
            unnamed |= named.is_empty();
            if named.iter().any(|id| !ids.contains(id)) {
                found.push((Rule::HeaderUnknown, self.place_of(cell.element)));
            }
        }
        if unnamed {
            for cell in unclear {
                found.push((Rule::HeaderMissing, self.place_of(cell.element)));
            }
        }
    }

    /// The IDs in the `/Headers` of a cell.
    fn headers(&self, cell: &Element<'a>) -> Vec<&'a [u8]> {
        match self.tree.attribute(cell, b"Table", b"Headers") {
            Some(Object::Array(items)) => items
                .iter()
                .take(CELL_HEADERS_MAX)
                .filter_map(|item| self.document.dereference(item).as_str().ok())
                .collect(),
            Some(single) => single.as_str().into_iter().collect(),
            None => Vec::new(),
        }
    }
}
