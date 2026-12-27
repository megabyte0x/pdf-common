//! Page layout: text lines from connected components, geometric word
//! boxes, text blocks and reading order.
//!
//! The method: the median component height estimates the text size;
//! components of plausible character size ("seeds") are chained left to
//! right into lines by vertical overlap; fragments of one line are merged;
//! small marks (dots, accents, punctuation) join the line whose band they
//! fall in, and whatever is left over is treated as noise. Lines that
//! overlap horizontally and follow each other closely form blocks, and the
//! blocks are put in reading order by a recursive X-Y cut (G. Nagy and
//! S. Seth, "Hierarchical representation of optically scanned documents",
//! ICPR 1984): top to bottom, and left to right within a band.

use crate::components::Components;
use crate::image::Rect;
use crate::{Limits, OcrError};

/// How the page is divided into text, as in Tesseract's page
/// segmentation modes 3, 6 and 7.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PageSegMode {
    /// Find columns and blocks; read blocks in X-Y cut order.
    #[default]
    Auto,
    /// The page is one block of text: lines run across the full width.
    SingleBlock,
    /// The page is a single text line.
    SingleLine,
}

/// One text line found on the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextLine {
    /// Bounding box of the line's ink.
    pub bbox: Rect,
    /// Indexes into the page's [`Components`], left to right.
    pub components: Vec<usize>,
    /// Word boxes from the gaps between components.
    pub words: Vec<Rect>,
    /// Median height of the line's character-sized components.
    pub text_height: u32,
}

/// A block of lines, in reading order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextBlock {
    /// Bounding box of the lines.
    pub bbox: Rect,
    /// Lines, top to bottom.
    pub lines: Vec<TextLine>,
}

/// The layout of a page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Layout {
    /// Blocks in reading order.
    pub blocks: Vec<TextBlock>,
    /// Median height of character-sized components, in pixels (0 when the
    /// page has none).
    pub text_height: u32,
}

/// Deepest X-Y cut recursion before falling back to a plain sort.
const CUT_DEPTH_MAX: u32 = 64;

/// Finds lines, words and blocks among `components`.
///
/// # Errors
/// [`OcrError::LimitExceeded`] when more than `limits.lines_max` lines are
/// found.
pub fn analyze(
    components: &Components,
    mode: PageSegMode,
    limits: &Limits,
) -> Result<Layout, OcrError> {
    let Some(text_height) = median_text_height(components) else {
        return Ok(Layout::default());
    };
    let (seeds, marks) = classify(components, text_height, mode);
    let mut lines = if mode == PageSegMode::SingleLine {
        vec![seeds]
    } else {
        let max_gap = match mode {
            PageSegMode::Auto => Some(text_height * 3),
            _ => None,
        };
        merge_fragments(
            components,
            chain_lines(components, &seeds, max_gap),
            text_height,
            max_gap,
        )
    };
    lines.retain(|l| !l.is_empty());
    OcrError::check_limit(
        "text line count",
        lines.len() as u64,
        u64::from(limits.lines_max),
    )?;
    attach_marks(components, &mut lines, &marks, mode);
    let lines: Vec<TextLine> = lines
        .into_iter()
        .map(|l| build_line(components, l))
        .collect();
    let blocks = match mode {
        PageSegMode::Auto => group_blocks(lines),
        _ => vec![single_block(lines)],
    };
    let blocks = order_blocks(blocks);
    Ok(Layout {
        blocks,
        text_height,
    })
}

/// Median height of components that look like characters.
fn median_text_height(components: &Components) -> Option<u32> {
    let mut heights: Vec<u32> = components
        .all()
        .iter()
        .filter(|c| c.bbox.height() >= 4 && c.area >= 6 && c.bbox.width() <= 6 * c.bbox.height())
        .map(|c| c.bbox.height())
        .collect();
    if heights.is_empty() {
        return None;
    }
    let mid = heights.len() / 2;
    Some(*heights.select_nth_unstable(mid).1)
}

/// Splits components into line seeds (character-sized) and marks (small
/// ones that may belong to a line); anything else is dropped.
fn classify(
    components: &Components,
    text_height: u32,
    mode: PageSegMode,
) -> (Vec<usize>, Vec<usize>) {
    let mut seeds = Vec::new();
    let mut marks = Vec::new();
    let tall_max = if mode == PageSegMode::SingleLine {
        u32::MAX
    } else {
        text_height * 4
    };
    for (index, c) in components.all().iter().enumerate() {
        let (w, h) = (c.bbox.width(), c.bbox.height());
        if h > tall_max || (w > 30 * text_height && h * 8 < w) {
            continue; // pictures, frames and rules
        }
        if 5 * h >= 2 * text_height && w <= 8 * text_height.max(h) {
            seeds.push(index);
        } else {
            marks.push(index);
        }
    }
    seeds.sort_by_key(|&i| (components.get(i).bbox.x0, components.get(i).bbox.y0));
    (seeds, marks)
}

/// A line while it is being built.
struct Chain {
    members: Vec<usize>,
    /// Vertical band of the last two seeds, for following slight slopes.
    band: (u32, u32),
    last: Rect,
    right: u32,
}

/// Chains seeds left to right into lines by vertical overlap with each
/// line's recent band. `max_gap` limits the horizontal gap inside a line.
fn chain_lines(components: &Components, seeds: &[usize], max_gap: Option<u32>) -> Vec<Vec<usize>> {
    let mut chains: Vec<Chain> = Vec::new();
    for &seed in seeds {
        let r = components.get(seed).bbox;
        let mut best: Option<(usize, f32)> = None;
        for (index, chain) in chains.iter().enumerate() {
            let gap = r.x0.saturating_sub(chain.right);
            if max_gap.is_some_and(|m| gap > m) {
                continue;
            }
            let band = Rect::new(r.x0, chain.band.0, r.x0, chain.band.1);
            let overlap = r.overlap_y(&band) as f32;
            let ratio = overlap / r.height().min(band.height()).max(1) as f32;
            let score = ratio - gap as f32 / (8.0 * r.height().max(1) as f32);
            if ratio >= 0.5 && best.is_none_or(|(_, s)| score > s) {
                best = Some((index, score));
            }
        }
        match best {
            Some((index, _)) => {
                let chain = &mut chains[index];
                chain.band = (chain.last.y0.min(r.y0), chain.last.y1.max(r.y1));
                chain.last = r;
                chain.right = chain.right.max(r.x1);
                chain.members.push(seed);
            }
            None => chains.push(Chain {
                members: vec![seed],
                band: (r.y0, r.y1),
                last: r,
                right: r.x1,
            }),
        }
    }
    chains.into_iter().map(|c| c.members).collect()
}

fn bbox_of(components: &Components, members: &[usize]) -> Rect {
    members.iter().fold(Rect::default(), |acc, &i| {
        acc.union(&components.get(i).bbox)
    })
}

/// Merges lines that are pieces of one line: strongly overlapping
/// vertically and close (or overlapping) horizontally. Two passes over the
/// pairs that overlap vertically, joined with a union-find structure.
fn merge_fragments(
    components: &Components,
    mut lines: Vec<Vec<usize>>,
    text_height: u32,
    max_gap: Option<u32>,
) -> Vec<Vec<usize>> {
    for _pass in 0..2 {
        let boxes: Vec<Rect> = lines.iter().map(|l| bbox_of(components, l)).collect();
        let mut order: Vec<usize> = (0..boxes.len()).collect();
        order.sort_by_key(|&i| boxes[i].y0);
        let mut parent: Vec<usize> = (0..boxes.len()).collect();
        for (position, &a) in order.iter().enumerate() {
            for &b in &order[position + 1..] {
                if boxes[b].y0 >= boxes[a].y1 {
                    break;
                }
                if mergeable(&boxes[a], &boxes[b], text_height, max_gap) {
                    let (ra, rb) = (root(&mut parent, a), root(&mut parent, b));
                    parent[ra.max(rb)] = ra.min(rb);
                }
            }
        }
        let mut merged: Vec<Vec<usize>> = (0..lines.len()).map(|_| Vec::new()).collect();
        for (index, line) in lines.into_iter().enumerate() {
            let r = root(&mut parent, index);
            merged[r].extend(line);
        }
        lines = merged.into_iter().filter(|l| !l.is_empty()).collect();
    }
    for line in &mut lines {
        line.sort_by_key(|&i| components.get(i).bbox.x0);
    }
    lines
}

fn mergeable(ra: &Rect, rb: &Rect, text_height: u32, max_gap: Option<u32>) -> bool {
    let overlap = ra.overlap_y(rb);
    let small = ra.height().min(rb.height());
    let gap = ra.x0.max(rb.x0).saturating_sub(ra.x1.min(rb.x1));
    let contained = small < text_height && overlap * 10 >= small * 8;
    let close = max_gap.is_none_or(|m| gap <= m);
    close && (overlap * 10 >= small * 7 || contained)
}

/// Adds each mark to the line whose vertical band (widened by half the
/// line height above and a third below) contains its centre and whose
/// horizontal extent is close; marks near no line are noise.
fn attach_marks(
    components: &Components,
    lines: &mut [Vec<usize>],
    marks: &[usize],
    mode: PageSegMode,
) {
    let boxes: Vec<Rect> = lines.iter().map(|l| bbox_of(components, l)).collect();
    for &mark in marks {
        let r = components.get(mark).bbox;
        let cy = u32::midpoint(r.y0, r.y1);
        let cx = u32::midpoint(r.x0, r.x1);
        let mut best: Option<(usize, u32)> = None;
        for (index, b) in boxes.iter().enumerate() {
            let h = b.height();
            let inside_y = cy + h / 2 >= b.y0 && cy <= b.y1 + h / 3;
            let inside_x = mode == PageSegMode::SingleLine || (cx + h >= b.x0 && cx <= b.x1 + h);
            if !(inside_y && inside_x) {
                continue;
            }
            let distance = cy.abs_diff(u32::midpoint(b.y0, b.y1));
            if best.is_none_or(|(_, d)| distance < d) {
                best = Some((index, distance));
            }
        }
        if let Some((index, _)) = best {
            lines[index].push(mark);
        }
    }
}

fn build_line(components: &Components, mut members: Vec<usize>) -> TextLine {
    members.sort_by_key(|&i| (components.get(i).bbox.x0, components.get(i).bbox.y0));
    let bbox = bbox_of(components, &members);
    let mut heights: Vec<u32> = members
        .iter()
        .map(|&i| components.get(i).bbox.height())
        .collect();
    heights.sort_unstable();
    let tall: Vec<u32> = heights
        .iter()
        .copied()
        .filter(|&h| 5 * h >= 2 * heights[heights.len() - 1])
        .collect();
    let text_height = tall.get(tall.len() / 2).copied().unwrap_or(bbox.height());
    let words = word_boxes(components, &members, text_height);
    TextLine {
        bbox,
        components: members,
        words,
        text_height,
    }
}

/// Groups the line's components into words: a horizontal gap of more
/// than a third of the text height starts a new word.
fn word_boxes(components: &Components, members: &[usize], text_height: u32) -> Vec<Rect> {
    let mut words: Vec<Rect> = Vec::new();
    for &index in members {
        let r = components.get(index).bbox;
        match words.last_mut() {
            Some(word) if 3 * r.x0 <= 3 * word.x1 + text_height => *word = word.union(&r),
            _ => words.push(r),
        }
    }
    words
}

fn single_block(lines: Vec<TextLine>) -> TextBlock {
    let mut lines = lines;
    lines.sort_by_key(|l| (l.bbox.y0 + l.bbox.y1, l.bbox.x0));
    let bbox = lines
        .iter()
        .fold(Rect::default(), |acc, l| acc.union(&l.bbox));
    TextBlock { bbox, lines }
}

/// Lines that overlap horizontally and are vertically close, with similar
/// heights, belong to the same block.
fn group_blocks(lines: Vec<TextLine>) -> Vec<TextBlock> {
    let n = lines.len();
    let mut parent: Vec<usize> = (0..n).collect();
    for a in 0..n {
        for b in a + 1..n {
            if same_block(&lines[a], &lines[b]) {
                let (ra, rb) = (root(&mut parent, a), root(&mut parent, b));
                parent[ra.max(rb)] = ra.min(rb);
            }
        }
    }
    let mut groups: Vec<Vec<TextLine>> = (0..n).map(|_| Vec::new()).collect();
    for (index, line) in lines.into_iter().enumerate() {
        let r = root(&mut parent, index);
        groups[r].push(line);
    }
    groups
        .into_iter()
        .filter(|g| !g.is_empty())
        .map(single_block)
        .collect()
}

fn root(parent: &mut [usize], mut node: usize) -> usize {
    for _ in 0..parent.len() {
        if parent[node] == node {
            break;
        }
        parent[node] = parent[parent[node]];
        node = parent[node];
    }
    node
}

fn same_block(a: &TextLine, b: &TextLine) -> bool {
    let (ra, rb) = (a.bbox, b.bbox);
    let narrow = ra.width().min(rb.width());
    let overlap_x = ra.overlap_x(&rb);
    let gap_y = ra.y0.max(rb.y0).saturating_sub(ra.y1.min(rb.y1));
    let (ha, hb) = (a.text_height.max(1), b.text_height.max(1));
    let similar = ha.max(hb) <= 2 * ha.min(hb);
    similar && overlap_x * 5 >= narrow && gap_y <= ha.max(hb) + ha.max(hb) / 2
}

/// Puts blocks in reading order with a recursive X-Y cut.
fn order_blocks(blocks: Vec<TextBlock>) -> Vec<TextBlock> {
    let mut out = Vec::with_capacity(blocks.len());
    cut(blocks, 0, &mut out);
    out
}

fn cut(mut blocks: Vec<TextBlock>, depth: u32, out: &mut Vec<TextBlock>) {
    if blocks.len() <= 1 || depth >= CUT_DEPTH_MAX {
        blocks.sort_by_key(|b| (b.bbox.y0, b.bbox.x0));
        out.extend(blocks);
        return;
    }
    for horizontal in [true, false] {
        let groups = split_on_gaps(&mut blocks, horizontal);
        if groups.len() > 1 {
            for group in groups {
                cut(group, depth + 1, out);
            }
            return;
        }
        blocks = groups.into_iter().flatten().collect();
    }
    blocks.sort_by_key(|b| (b.bbox.y0, b.bbox.x0));
    out.extend(blocks);
}

/// Splits blocks where a horizontal (or vertical) band of empty space
/// crosses all of them; returns one group when there is no such band.
fn split_on_gaps(blocks: &mut Vec<TextBlock>, horizontal: bool) -> Vec<Vec<TextBlock>> {
    let span = |b: &TextBlock| {
        if horizontal {
            (b.bbox.y0, b.bbox.y1)
        } else {
            (b.bbox.x0, b.bbox.x1)
        }
    };
    blocks.sort_by_key(|b| span(b));
    let mut groups: Vec<Vec<TextBlock>> = Vec::new();
    let mut reach = 0u32;
    for block in blocks.drain(..) {
        let (start, end) = span(&block);
        match groups.last_mut() {
            Some(group) if start < reach => group.push(block),
            _ => groups.push(vec![block]),
        }
        reach = reach.max(end);
    }
    groups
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
    use crate::binary::BinaryImage;

    /// Draws filled boxes into a bilevel page.
    fn page(width: u32, height: u32, boxes: &[Rect]) -> Components {
        let mut ink = vec![0u8; (width * height) as usize];
        for b in boxes {
            for y in b.y0..b.y1 {
                for x in b.x0..b.x1 {
                    ink[(y * width + x) as usize] = 1;
                }
            }
        }
        Components::find(&BinaryImage::from_ink(width, height, ink), 100_000).expect("small page")
    }

    /// Glyph-like boxes for words of `letters` letters, 10 px wide, 20 px
    /// tall, 4 px apart, 12 px between words.
    fn text_line(x: u32, y: u32, words: &[u32]) -> Vec<Rect> {
        let mut out = Vec::new();
        let mut cx = x;
        for &letters in words {
            for _ in 0..letters {
                out.push(Rect::new(cx, y, cx + 10, y + 20));
                cx += 14;
            }
            cx += 12;
        }
        out
    }

    #[test]
    fn lines_words_and_dots() {
        let mut boxes = text_line(10, 10, &[3, 2, 4]);
        boxes.extend(text_line(10, 50, &[5, 5]));
        boxes.push(Rect::new(12, 3, 15, 6)); // a dot above the first line
        boxes.push(Rect::new(300, 150, 301, 151)); // noise far away
        let c = page(400, 200, &boxes);
        let layout = analyze(&c, PageSegMode::SingleBlock, &Limits::default()).expect("layout");
        assert_eq!(layout.blocks.len(), 1);
        let lines = &layout.blocks[0].lines;
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].words.len(), 3);
        assert_eq!(lines[1].words.len(), 2);
        assert_eq!(lines[0].bbox.y0, 3);
        assert_eq!(layout.text_height, 20);
    }

    #[test]
    fn columns_are_read_one_after_the_other() {
        let mut boxes = Vec::new();
        for row in 0..4 {
            boxes.extend(text_line(10, 10 + row * 30, &[4, 3]));
            boxes.extend(text_line(300, 10 + row * 30, &[3, 4]));
        }
        let c = page(500, 200, &boxes);
        let auto = analyze(&c, PageSegMode::Auto, &Limits::default()).expect("layout");
        assert_eq!(auto.blocks.len(), 2);
        assert!(auto.blocks[0].bbox.x1 < auto.blocks[1].bbox.x0);
        assert_eq!(auto.blocks[0].lines.len(), 4);
        let single = analyze(&c, PageSegMode::SingleBlock, &Limits::default()).expect("layout");
        assert_eq!(single.blocks[0].lines.len(), 4);
        let one = analyze(&c, PageSegMode::SingleLine, &Limits::default()).expect("layout");
        assert_eq!(one.blocks[0].lines.len(), 1);
    }

    #[test]
    fn title_above_columns_comes_first() {
        let mut boxes = text_line(100, 5, &[5]);
        for row in 0..3 {
            boxes.extend(text_line(10, 60 + row * 30, &[4, 3]));
            boxes.extend(text_line(300, 60 + row * 30, &[3, 4]));
        }
        let c = page(500, 200, &boxes);
        let layout = analyze(&c, PageSegMode::Auto, &Limits::default()).expect("layout");
        assert_eq!(layout.blocks.len(), 3);
        assert_eq!(layout.blocks[0].bbox.y0, 5);
        assert_eq!(layout.blocks[1].bbox.x0, 10);
    }

    #[test]
    fn empty_and_limited_pages() {
        let c = page(50, 50, &[]);
        let layout = analyze(&c, PageSegMode::Auto, &Limits::default()).expect("layout");
        assert_eq!(layout.blocks.len(), 0);
        let mut boxes = Vec::new();
        for row in 0..5 {
            boxes.extend(text_line(10, 10 + row * 30, &[2]));
        }
        let c = page(100, 200, &boxes);
        let limits = Limits {
            lines_max: 3,
            ..Limits::default()
        };
        assert!(analyze(&c, PageSegMode::Auto, &limits).is_err());
    }
}
