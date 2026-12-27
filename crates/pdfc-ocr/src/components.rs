//! Connected components of ink (8-connected), found by labelling
//! horizontal runs and joining overlapping runs of adjacent rows with a
//! union-find structure.

use crate::OcrError;
use crate::binary::BinaryImage;
use crate::image::Rect;

/// One connected component.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Component {
    /// Bounding box.
    pub bbox: Rect,
    /// Number of ink pixels.
    pub area: u32,
}

/// A horizontal run of ink pixels `x0..x1` on row `y`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    /// Row.
    pub y: u32,
    /// First ink pixel.
    pub x0: u32,
    /// One past the last ink pixel.
    pub x1: u32,
    /// Index of the component the run belongs to.
    pub component: usize,
}

/// The components of a bilevel image and the runs they are made of.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Components {
    list: Vec<Component>,
    /// Runs in row-major order.
    runs: Vec<Run>,
    /// Index of the first run of each row, plus one final entry.
    row_starts: Vec<usize>,
}

impl Components {
    /// Labels the ink of `binary`, failing when there are more than
    /// `components_max` components.
    ///
    /// # Errors
    /// [`OcrError::LimitExceeded`] when the component count is over the
    /// limit.
    pub fn find(binary: &BinaryImage, components_max: u32) -> Result<Self, OcrError> {
        let (runs, row_starts) = collect_runs(binary);
        let mut parent: Vec<u32> = (0..runs.len() as u32).collect();
        for y in 1..binary.height() as usize {
            let previous = row_starts[y - 1]..row_starts[y];
            let current = row_starts[y]..row_starts[y + 1];
            join_rows(&runs, previous, current, &mut parent);
        }
        let mut label = vec![u32::MAX; runs.len()];
        let mut components: Vec<Component> = Vec::new();
        let mut labelled = Vec::with_capacity(runs.len());
        for (index, run) in runs.iter().enumerate() {
            let root = find_root(&mut parent, index as u32) as usize;
            if label[root] == u32::MAX {
                OcrError::check_limit(
                    "component count",
                    components.len() as u64 + 1,
                    u64::from(components_max),
                )?;
                label[root] = components.len() as u32;
                components.push(Component {
                    bbox: Rect::new(run.0, run.2, run.1, run.2 + 1),
                    area: 0,
                });
            }
            let id = label[root] as usize;
            let c = &mut components[id];
            c.bbox = c.bbox.union(&Rect::new(run.0, run.2, run.1, run.2 + 1));
            c.area += run.1 - run.0;
            labelled.push(Run {
                y: run.2,
                x0: run.0,
                x1: run.1,
                component: id,
            });
        }
        Ok(Self {
            list: components,
            runs: labelled,
            row_starts,
        })
    }

    /// Number of components.
    #[must_use]
    pub fn len(&self) -> usize {
        self.list.len()
    }

    /// Whether there are no components.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// Component `index`.
    #[must_use]
    pub fn get(&self, index: usize) -> &Component {
        &self.list[index]
    }

    /// All components.
    #[must_use]
    pub fn all(&self) -> &[Component] {
        &self.list
    }

    /// All runs, row by row.
    #[must_use]
    pub fn runs(&self) -> &[Run] {
        &self.runs
    }

    /// The runs of rows `y0..y1` (clipped to the image).
    #[must_use]
    pub fn runs_in_rows(&self, y0: u32, y1: u32) -> &[Run] {
        let last = self.row_starts.len().saturating_sub(1);
        let a = (y0 as usize).min(last);
        let b = (y1 as usize).clamp(a, last);
        &self.runs[self.row_starts[a]..self.row_starts[b]]
    }
}

/// Runs as (x0, x1, y), and the index of each row's first run.
fn collect_runs(binary: &BinaryImage) -> (Vec<(u32, u32, u32)>, Vec<usize>) {
    let mut runs = Vec::new();
    let mut row_starts = Vec::with_capacity(binary.height() as usize + 1);
    for y in 0..binary.height() {
        row_starts.push(runs.len());
        let row = binary.row(y);
        let mut x = 0usize;
        while x < row.len() {
            if row[x] == 0 {
                x += 1;
                continue;
            }
            let start = x;
            while x < row.len() && row[x] != 0 {
                x += 1;
            }
            runs.push((start as u32, x as u32, y));
        }
    }
    row_starts.push(runs.len());
    (runs, row_starts)
}

/// Unites each run of `current` with the runs of `previous` that touch it
/// (including diagonally).
fn join_rows(
    runs: &[(u32, u32, u32)],
    previous: std::ops::Range<usize>,
    current: std::ops::Range<usize>,
    parent: &mut [u32],
) {
    let mut p = previous.start;
    for c in current {
        let (cx0, cx1, _) = runs[c];
        while p < previous.end && runs[p].1 < cx0 {
            p += 1;
        }
        let mut q = p;
        while q < previous.end && runs[q].0 <= cx1 {
            union(parent, c as u32, q as u32);
            q += 1;
        }
    }
}

fn find_root(parent: &mut [u32], mut node: u32) -> u32 {
    // Path halving; each step moves strictly up the tree, which is at most
    // `parent.len()` deep.
    for _ in 0..parent.len() {
        let up = parent[node as usize];
        if up == node {
            break;
        }
        parent[node as usize] = parent[up as usize];
        node = parent[node as usize];
    }
    node
}

fn union(parent: &mut [u32], a: u32, b: u32) {
    let (ra, rb) = (find_root(parent, a), find_root(parent, b));
    if ra != rb {
        let (low, high) = if ra < rb { (ra, rb) } else { (rb, ra) };
        parent[high as usize] = low;
    }
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::panic
)]
mod tests {
    use super::*;

    fn binary(rows: &[&str]) -> BinaryImage {
        let width = rows[0].len() as u32;
        let ink = rows
            .iter()
            .flat_map(|r| r.bytes().map(|b| u8::from(b == b'#')))
            .collect();
        BinaryImage::from_ink(width, rows.len() as u32, ink)
    }

    #[test]
    fn diagonal_pixels_join_and_gaps_separate() {
        let b = binary(&["#...#", ".#..#", "..#..", ".....", "##.##"]);
        let c = Components::find(&b, 100).expect("few components");
        assert_eq!(c.len(), 4);
        assert_eq!(c.get(0).bbox, Rect::new(0, 0, 3, 3));
        assert_eq!(c.get(0).area, 3);
        assert_eq!(c.get(1).bbox, Rect::new(4, 0, 5, 2));
        assert_eq!(c.runs_in_rows(4, 5).len(), 2);
    }

    #[test]
    fn u_shapes_merge_late() {
        let b = binary(&["#.#.#", "#.#.#", "#####"]);
        let c = Components::find(&b, 100).expect("one component");
        assert_eq!(c.len(), 1);
        assert_eq!(c.get(0).area, 11);
    }

    #[test]
    fn component_limit_is_enforced() {
        let b = binary(&["#.#.#.#"]);
        assert!(Components::find(&b, 3).is_err());
        assert_eq!(Components::find(&b, 4).map(|c| c.len()), Ok(4));
    }
}
