//! Finds tables by the lines drawn between their cells.

use super::layout::text_of;
use super::read::{Area, Ink, Sheet, union};

/// Most lines of one page looked at; a page with more is a drawing.
const EDGES_MAX: usize = 8_192;
/// Most rows and most columns of a table.
const LINES_MAX: usize = 512;
/// Most cells of a table, counting merged ones by their parts.
const CELLS_MAX: usize = 1 << 14;
/// Lines this close count as one, in points.
const NEAR: f32 = 2.5;
/// A line shorter than this says nothing.
const LENGTH_MIN: f32 = 4.0;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Cell {
    pub(super) columns: u32,
    pub(super) rows: u32,
    pub(super) pieces: Vec<u32>,
    pub(super) text: String,
}

/// The cells of a table that was found, row by row.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Grid {
    pub(super) bounds: Area,
    pub(super) rows: Vec<Vec<Cell>>,
}

impl Grid {
    pub(super) fn pieces(&self) -> impl Iterator<Item = u32> + '_ {
        self.rows
            .iter()
            .flatten()
            .flat_map(|cell| cell.pieces.iter().copied())
    }
}

/// A straight line: where it runs, and from where to where.
#[derive(Clone, Copy, Debug)]
struct Rule {
    at: f32,
    from: f32,
    to: f32,
}

/// Lines that hang together.
struct Mesh {
    bounds: Area,
    across: Vec<Rule>,
    down: Vec<Rule>,
}

/// Sorted positions, with those close to each other as one.
fn positions(rules: &[Rule]) -> Vec<f32> {
    let mut all: Vec<f32> = rules.iter().map(|rule| rule.at).collect();
    all.sort_by(f32::total_cmp);
    let mut out: Vec<f32> = Vec::new();
    for at in all {
        if out.last().is_none_or(|last| at - last > NEAR) {
            out.push(at);
        }
    }
    out
}

/// The lines at each position.
fn near(rules: &[Rule], positions: &[f32]) -> Vec<Vec<Rule>> {
    let mut out = vec![Vec::new(); positions.len()];
    for rule in rules {
        let first = positions.partition_point(|&at| at < rule.at - NEAR);
        for (place, &at) in out[first..].iter_mut().zip(&positions[first..]) {
            if at > rule.at + NEAR {
                break;
            }
            place.push(*rule);
        }
    }
    out
}

/// Whether `rules` run along at least half of `from` to `to`.
fn divides(rules: &[Rule], from: f32, to: f32) -> bool {
    let covered: f32 = rules
        .iter()
        .map(|rule| (rule.to.min(to) - rule.from.max(from)).max(0.0))
        .sum();
    covered >= 0.5 * (to - from)
}

fn meshes(sheet: &Sheet, steps: &mut usize) -> Vec<Mesh> {
    let mut edges: Vec<Area> = Vec::new();
    for piece in &sheet.pieces {
        if let Ink::Drawing { edges: own, .. } = &piece.ink {
            if edges.len() + own.len() > EDGES_MAX {
                return Vec::new();
            }
            edges.extend(
                own.iter()
                    .filter(|edge| (edge[2] - edge[0]).max(edge[3] - edge[1]) >= LENGTH_MIN),
            );
        }
    }
    // From top to bottom, so that lines of one table come together.
    edges.sort_by(|a, b| b[3].total_cmp(&a[3]));
    let mut meshes: Vec<Mesh> = Vec::new();
    for edge in edges {
        let near = [
            edge[0] - NEAR,
            edge[1] - NEAR,
            edge[2] + NEAR,
            edge[3] + NEAR,
        ];
        let mut mesh = Mesh {
            bounds: edge,
            across: Vec::new(),
            down: Vec::new(),
        };
        if edge[2] - edge[0] >= edge[3] - edge[1] {
            mesh.across.push(Rule {
                at: f32::midpoint(edge[1], edge[3]),
                from: edge[0],
                to: edge[2],
            });
        } else {
            mesh.down.push(Rule {
                at: f32::midpoint(edge[0], edge[2]),
                from: edge[1],
                to: edge[3],
            });
        }
        let touching = |other: &Mesh| {
            near[0] <= other.bounds[2]
                && other.bounds[0] <= near[2]
                && near[1] <= other.bounds[3]
                && other.bounds[1] <= near[3]
        };
        if *steps < meshes.len() {
            return Vec::new();
        }
        *steps -= meshes.len();
        let mut at = 0;
        while at < meshes.len() {
            if touching(&meshes[at]) {
                let mut other = meshes.swap_remove(at);
                other.across.append(&mut mesh.across);
                other.down.append(&mut mesh.down);
                other.bounds = union(other.bounds, mesh.bounds);
                mesh = other;
            } else {
                at += 1;
            }
        }
        meshes.push(mesh);
    }
    meshes
}

/// Slot of `value` between sorted `edges`.
fn slot(edges: &[f32], value: f32) -> Option<usize> {
    let after = edges.partition_point(|&edge| edge <= value);
    (after > 0 && after < edges.len()).then(|| after - 1)
}

fn grid(sheet: &Sheet, mesh: &Mesh) -> Option<Grid> {
    let xs = positions(&mesh.down);
    let ys = positions(&mesh.across);
    if xs.len() < 3 || ys.len() < 3 || xs.len() > LINES_MAX || ys.len() > LINES_MAX {
        return None;
    }
    let (columns, rows) = (xs.len() - 1, ys.len() - 1);
    if columns * rows > CELLS_MAX {
        return None;
    }
    let (down, across) = (near(&mesh.down, &xs), near(&mesh.across, &ys));
    // Pieces by slot, rows from the top.
    let mut slots: Vec<Vec<u32>> = vec![Vec::new(); columns * rows];
    for (index, piece) in sheet.pieces.iter().enumerate() {
        let (Ink::Text(_), false) = (&piece.ink, piece.artifact) else {
            continue;
        };
        let x = f32::midpoint(piece.bounds[0], piece.bounds[2]);
        let y = f32::midpoint(piece.bounds[1], piece.bounds[3]);
        if let (Some(column), Some(row)) = (slot(&xs, x), slot(&ys, y)) {
            slots[(rows - 1 - row) * columns + column].push(index as u32);
        }
    }
    let low = |row: usize| ys[rows - 1 - row];
    let high = |row: usize| ys[rows - row];
    let open_right = |row: usize, column: usize| !divides(&down[column + 1], low(row), high(row));
    let open_below =
        |row: usize, column: usize| !divides(&across[rows - 1 - row], xs[column], xs[column + 1]);
    let mut used = vec![false; slots.len()];
    let mut out = Vec::with_capacity(rows);
    for row in 0..rows {
        let mut cells = Vec::new();
        for column in 0..columns {
            if used[row * columns + column] {
                continue;
            }
            let mut wide = 1;
            while column + wide < columns
                && !used[row * columns + column + wide]
                && open_right(row, column + wide - 1)
            {
                wide += 1;
            }
            let mut tall = 1;
            while row + tall < rows
                && (column..column + wide).all(|column| {
                    !used[(row + tall) * columns + column] && open_below(row + tall - 1, column)
                })
                && (column + 1..column + wide).all(|column| open_right(row + tall, column - 1))
            {
                tall += 1;
            }
            let mut pieces = Vec::new();
            for row in row..row + tall {
                for column in column..column + wide {
                    used[row * columns + column] = true;
                    pieces.append(&mut slots[row * columns + column]);
                }
            }
            pieces.sort_unstable();
            cells.push(Cell {
                columns: wide as u32,
                rows: tall as u32,
                text: text_of(sheet, &pieces),
                pieces,
            });
        }
        out.push(cells);
    }
    drop_covered(&mut out);
    // Frames around text and empty boxes to write in are no table.
    let cells = out.iter().flatten().count();
    let filled = out
        .iter()
        .flatten()
        .filter(|cell| !cell.text.trim().is_empty())
        .count();
    let wide = out.iter().filter(|row| row.len() >= 2).count();
    if wide < 2 || filled < 3 || 2 * filled < cells {
        return None;
    }
    Some(Grid {
        bounds: mesh.bounds,
        rows: out,
    })
}

/// Takes out rows in which no cell starts, because merged cells of rows
/// above cover them.
fn drop_covered(rows: &mut Vec<Vec<Cell>>) {
    let covered: Vec<bool> = rows.iter().map(Vec::is_empty).collect();
    for (at, row) in rows.iter_mut().enumerate() {
        for cell in row {
            let below = &covered[at + 1..at + cell.rows as usize];
            cell.rows -= below.iter().filter(|&&covered| covered).count() as u32;
        }
    }
    rows.retain(|row| !row.is_empty());
}

/// The tables of a page. `steps` is what may still be spent on looking for
/// them; without any left, none are found.
pub(super) fn find(sheet: &Sheet, steps: &mut usize) -> Vec<Grid> {
    let mut grids: Vec<Grid> = Vec::new();
    for mesh in meshes(sheet, steps) {
        if mesh.across.len() < 3 || mesh.down.len() < 3 {
            continue;
        }
        let cost = grids.len() + sheet.pieces.len();
        if *steps < cost {
            break;
        }
        *steps -= cost;
        // A piece belongs to one table only.
        let apart = grids.iter().all(|other| {
            other.bounds[0] > mesh.bounds[2]
                || mesh.bounds[0] > other.bounds[2]
                || other.bounds[1] > mesh.bounds[3]
                || mesh.bounds[1] > other.bounds[3]
        });
        if apart {
            grids.extend(grid(sheet, &mesh));
        }
    }
    grids
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tagging::read::{Piece, Words};

    fn sheet(edges: &[Area], texts: &[(&str, f32, f32)]) -> Sheet {
        let mut pieces = vec![Piece {
            source: 0,
            operations: 0..1,
            bounds: [0.0, 0.0, 300.0, 300.0],
            artifact: false,
            ink: Ink::Drawing {
                edges: edges.to_vec(),
                plain: true,
            },
        }];
        pieces.extend(texts.iter().map(|&(text, x, y)| Piece {
            source: 0,
            operations: 1..2,
            bounds: [x, y, x + 10.0, y + 10.0],
            artifact: false,
            ink: Ink::Text(Words {
                text: text.to_string(),
                size: 10.0,
                bold: false,
                baseline: y + 2.0,
                upright: true,
            }),
        }));
        Sheet {
            pieces,
            width: 300.0,
            height: 300.0,
            ..Sheet::default()
        }
    }

    #[test]
    fn merged_cells_are_seen() {
        // Three columns and three rows of 50 by 20; the first row's last two
        // cells and the first column's last two are one each.
        let edges = [
            [0.0, 60.0, 150.0, 60.0],
            [0.0, 40.0, 150.0, 40.0],
            [50.0, 20.0, 150.0, 20.0],
            [0.0, 0.0, 150.0, 0.0],
            [0.0, 0.0, 0.0, 60.0],
            [50.0, 0.0, 50.0, 60.0],
            [100.0, 0.0, 100.0, 40.0],
            [150.0, 0.0, 150.0, 60.0],
        ];
        let texts = [
            ("a", 10.0, 45.0),
            ("b", 95.0, 45.0),
            ("c", 10.0, 15.0),
            ("d", 60.0, 25.0),
            ("e", 110.0, 25.0),
            ("f", 60.0, 5.0),
        ];
        let grids = find(&sheet(&edges, &texts), &mut 1_000);
        assert_eq!(grids.len(), 1);
        let cells: Vec<Vec<(&str, u32, u32)>> = grids[0]
            .rows
            .iter()
            .map(|row| {
                row.iter()
                    .map(|cell| (cell.text.as_str(), cell.columns, cell.rows))
                    .collect()
            })
            .collect();
        assert_eq!(
            cells,
            [
                vec![("a", 1, 1), ("b", 2, 1)],
                vec![("c", 1, 2), ("d", 1, 1), ("e", 1, 1)],
                vec![("f", 1, 1), ("", 1, 1)],
            ]
        );
        assert_eq!(find(&sheet(&edges[..1], &texts), &mut 1_000), []);
        assert_eq!(find(&sheet(&edges, &texts[..1]), &mut 1_000), []);
    }
}
