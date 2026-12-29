//! Finds lines, paragraphs, headings, lists, tables and running heads in the
//! pieces of pages.

use std::collections::{BTreeMap, HashMap, HashSet};

use pdfc_core::ObjectId;

use super::read::{Area, Ink, NOWHERE, Piece, Sheet, Words, union};
use super::tables::{self, Grid};

/// A heading is at least this much larger than the text around it.
const HEADING_SIZE: f32 = 1.12;
/// Longest text taken for a heading, in characters.
const HEADING_CHARS_MAX: usize = 200;
/// Longest bold line in the size of the text taken for a heading.
const BOLD_HEADING_CHARS_MAX: usize = 100;
/// Part of the page height at its top and bottom where running heads stand.
const MARGIN: f32 = 0.12;
/// Most parts of a page that are put in order by the space between them.
const CUT_PARTS_MAX: usize = 2_048;
/// Most bullets and numbers of one page that are drawn apart from their text.
const LABELS_MAX: usize = 512;
/// Most figures of one page; what comes after belongs to the last one.
const FIGURES_MAX: usize = 256;
/// Most steps spent in one document on finding tables and on putting parts
/// in order. After that, tables are read as paragraphs and parts keep the
/// order of the content.
const STEPS_MAX: usize = 1 << 28;
/// Part of the page a picture covers to be its background.
const BACKGROUND: f32 = 0.8;
/// Pictures smaller than this in both directions are decoration.
const PICTURE_SIDE_MIN: f32 = 8.0;

/// A piece by page and place in it.
pub(super) type At = (u32, u32);

/// What a part of a page was taken for.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Found {
    Heading(u32),
    Paragraph,
    /// The first `label` pieces are its bullet or number.
    ListItem {
        label: usize,
        ordered: bool,
    },
    /// An entry of a table of contents.
    Entry,
    Figure,
    Table(Grid),
    Artifact,
}

#[derive(Clone, Debug)]
pub(super) struct Part {
    pub(super) found: Found,
    pub(super) page: u32,
    pub(super) bounds: Area,
    pub(super) text: String,
    pub(super) pieces: Vec<At>,
}

#[derive(Clone, Debug)]
struct Line {
    pieces: Vec<u32>,
    bounds: Area,
    baseline: f32,
    size: f32,
    bold: bool,
    upright: bool,
    text: String,
    /// Pieces of the bullet or number the line starts with, and whether it
    /// counts.
    label: Option<(usize, Option<u32>)>,
    /// An entry of a table of contents: a text and, far from it, its page.
    entry: bool,
}

/// Lines that belong together.
#[derive(Clone, Debug)]
struct Group {
    lines: Vec<Line>,
    bounds: Area,
}

fn overlap(a: (f32, f32), b: (f32, f32)) -> f32 {
    a.1.min(b.1) - a.0.max(b.0)
}

/// Adds `next` to the text of a line, with a space where there is a gap.
fn join(text: &mut String, next: &str, gap: bool) {
    let has = text.ends_with(char::is_whitespace) || next.starts_with(char::is_whitespace);
    if gap && !has && !text.is_empty() {
        text.push(' ');
    }
    text.push_str(next);
}

impl Line {
    fn new(index: u32, piece: &Piece, text: &Words) -> Self {
        Self {
            pieces: vec![index],
            bounds: piece.bounds,
            baseline: text.baseline,
            size: text.size,
            bold: text.bold,
            upright: text.upright,
            text: text.text.clone(),
            label: None,
            entry: false,
        }
    }

    /// Whether `next` is a number on its own further along the same line.
    fn ends_with_number(&self, next: &Self) -> bool {
        self.upright
            && next.upright
            && (self.baseline - next.baseline).abs() <= 0.1 * self.size
            && next.bounds[0] > self.bounds[2]
            && next.text.trim().len() <= 5
            && is_number(&next.text)
    }

    fn append(&mut self, next: Self) {
        join(&mut self.text, &next.text, true);
        self.pieces.extend(next.pieces);
        self.bounds = union(self.bounds, next.bounds);
        self.entry = true;
    }

    /// Whether a piece goes on on this line.
    fn takes(&self, piece: &Piece, text: &Words) -> bool {
        if !self.upright || !text.upright {
            return false;
        }
        let larger = self.size.max(text.size);
        let smaller = self.size.min(text.size);
        // Raised and lowered text is smaller.
        let shift = if smaller < 0.85 * larger { 0.6 } else { 0.25 };
        let gap = piece.bounds[0] - self.bounds[2];
        (text.baseline - self.baseline).abs() <= shift * larger
            && gap <= 2.0 * larger
            && gap >= -larger
    }

    fn push(&mut self, index: u32, piece: &Piece, text: &Words) {
        let gap = piece.bounds[0] - self.bounds[2] > 0.15 * self.size.min(text.size);
        if self.label.is_none()
            && self.pieces.len() <= 2
            && let Some(number) = label(&self.text)
        {
            self.label = Some((self.pieces.len(), number));
        }
        join(&mut self.text, &text.text, gap);
        self.pieces.push(index);
        self.bounds = union(self.bounds, piece.bounds);
        self.bold &= text.bold || text.text.trim().is_empty();
        if text.size > self.size {
            self.size = text.size;
            self.baseline = text.baseline;
        }
    }

    /// The bullet or number the line starts with, also when it is shown
    /// together with the text.
    fn find_label(&mut self) {
        if self.label.is_some() {
            return;
        }
        if let Some((first, rest)) = self.text.trim_start().split_once(char::is_whitespace)
            && !rest.trim().is_empty()
            && let Some(number) = label(first)
        {
            self.label = Some((0, number));
        }
    }
}

/// Whether `text` is a page number, also a Roman one.
fn is_number(text: &str) -> bool {
    let text = text.trim();
    !text.is_empty()
        && (text.chars().all(|c| c.is_ascii_digit())
            || text
                .chars()
                .all(|c| matches!(c, 'i' | 'v' | 'x' | 'l' | 'c')))
}

/// Whether `text` is a bullet (`Some(None)`) or the number of a list item
/// (`Some(Some(n))`).
#[allow(clippy::option_option)] // no label, a bullet, or a number
fn label(text: &str) -> Option<Option<u32>> {
    let text = text.trim();
    let mut characters = text.chars();
    let first = characters.next()?;
    if characters.next().is_none()
        && matches!(
            first,
            '•' | '◦'
                | '▪'
                | '▫'
                | '■'
                | '□'
                | '●'
                | '○'
                | '‣'
                | '⁃'
                | '∙'
                | '·'
                | '–'
                | '—'
                | '-'
                | '*'
                | '➢'
                | '➤'
                | '✓'
                | '✔'
                | '❖'
                | '\u{F0B7}'
                | '\u{F0A7}'
        )
    {
        return Some(None);
    }
    let inner = text
        .strip_suffix(['.', ')'])
        .map(|text| text.strip_prefix('(').unwrap_or(text))?;
    if inner.is_empty() || inner.len() > 3 {
        return None;
    }
    if inner.bytes().all(|byte| byte.is_ascii_digit()) {
        return inner.parse().ok().map(Some);
    }
    match inner.as_bytes() {
        [letter @ (b'a'..=b'z' | b'A'..=b'Z')] => {
            Some(Some(u32::from(letter.to_ascii_lowercase() - b'a') + 1))
        }
        _ => None,
    }
}

fn lines(sheet: &Sheet, taken: &HashSet<u32>) -> Vec<Line> {
    let mut lines: Vec<Line> = Vec::new();
    for (index, piece) in sheet.pieces.iter().enumerate() {
        let index = index as u32;
        let Ink::Text(text) = &piece.ink else {
            continue;
        };
        if piece.artifact || taken.contains(&index) {
            continue;
        }
        if let Some(line) = lines.last_mut()
            && line.takes(piece, text)
        {
            line.push(index, piece, text);
        } else {
            lines.push(Line::new(index, piece, text));
        }
    }
    attach_labels(&mut lines);
    let mut out: Vec<Line> = Vec::with_capacity(lines.len());
    for mut line in lines {
        match out.last_mut() {
            Some(last) if last.ends_with_number(&line) => last.append(line),
            _ => {
                line.find_label();
                line.entry = line.text.contains(". . . .") || line.text.contains(".....");
                out.push(line);
            }
        }
    }
    out
}

/// Some programs draw the bullets of a list apart from its text. Puts them
/// in front of the line they stand beside.
fn attach_labels(lines: &mut Vec<Line>) {
    let alone: Vec<(usize, Option<u32>)> = lines
        .iter()
        .enumerate()
        .filter_map(|(at, line)| Some((at, label(&line.text)?)))
        .collect();
    if alone.is_empty() || alone.len() > LABELS_MAX {
        return;
    }
    // Lines by their height, to look for the one beside each label.
    let mut heights: Vec<(f32, usize)> = lines
        .iter()
        .enumerate()
        .filter(|(at, line)| {
            line.upright && alone.binary_search_by_key(at, |label| label.0).is_err()
        })
        .map(|(at, line)| (line.baseline, at))
        .collect();
    heights.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut used = HashSet::new();
    for (at, number) in alone {
        let mark = lines[at].clone();
        let reach = 0.3 * mark.size;
        let from = heights.partition_point(|&(height, _)| height < mark.baseline - reach);
        let beside = heights[from..]
            .iter()
            .take_while(|&&(height, _)| height <= mark.baseline + reach)
            .filter_map(|&(_, other)| {
                let gap = lines[other].bounds[0] - mark.bounds[2];
                (gap >= -1.0 && gap <= 3.0 * mark.size && lines[other].label.is_none())
                    .then_some((gap, other))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0));
        if let Some((_, other)) = beside {
            let line = &mut lines[other];
            let mut pieces = mark.pieces;
            line.label = Some((pieces.len(), number));
            pieces.append(&mut line.pieces);
            line.pieces = pieces;
            line.bounds = union(line.bounds, mark.bounds);
            let mut text = mark.text;
            join(&mut text, &line.text, true);
            line.text = text;
            used.insert(at);
        }
    }
    let mut at = 0;
    lines.retain(|_| {
        at += 1;
        !used.contains(&(at - 1))
    });
}

impl Group {
    fn takes(&self, next: &Line) -> bool {
        let Some(last) = self.lines.last() else {
            return false;
        };
        let first = &self.lines[0];
        if !last.upright || !next.upright {
            return false;
        }
        if last.entry
            || next.entry
            || next.label.is_some()
            || last.bold != next.bold && self.lines.len() == 1
        {
            return false;
        }
        let size = last.size.max(next.size);
        if last.size.min(next.size) < 0.9 * size {
            return false;
        }
        let step = last.baseline - next.baseline;
        if step < 0.5 * size || step > 2.0 * size {
            return false;
        }
        if let [.., before, last] = self.lines.as_slice() {
            let usual = before.baseline - last.baseline;
            if (step - usual).abs() > 0.25 * size {
                return false;
            }
            // Indented: a new paragraph, unless the whole block is.
            if next.bounds[0] > last.bounds[0] + 0.8 * size
                && (last.bounds[0] - before.bounds[0]).abs() < 0.3 * size
            {
                return false;
            }
        }
        let columns = |bounds: Area| (bounds[0], bounds[2]);
        if overlap(columns(self.bounds), columns(next.bounds)) <= 0.0 {
            return false;
        }
        // Back out under the bullet of a list item.
        first.label.is_none() || next.bounds[0] > first.bounds[0] + 0.3 * size
    }
}

fn groups(lines: Vec<Line>) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    for line in lines {
        if let Some(group) = groups.last_mut()
            && group.takes(&line)
        {
            group.bounds = union(group.bounds, line.bounds);
            group.lines.push(line);
        } else {
            groups.push(Group {
                bounds: line.bounds,
                lines: vec![line],
            });
        }
    }
    groups
}

/// Words of a text without what varies between a heading and its bookmark.
fn plain(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// The size most of the text has.
fn body_size(sheets: &[Sheet]) -> f32 {
    let mut sizes: BTreeMap<u32, usize> = BTreeMap::new();
    for piece in sheets.iter().flat_map(|sheet| &sheet.pieces) {
        if let Ink::Text(text) = &piece.ink
            && !piece.artifact
        {
            *sizes.entry((text.size * 4.0).round() as u32).or_default() += text.text.len();
        }
    }
    sizes
        .into_iter()
        .max_by_key(|&(size, count)| (count, size))
        .map_or(0.0, |(size, _)| size as f32 / 4.0)
}

/// Texts that stand at the same place at the top or bottom of many pages,
/// and page numbers.
struct Running {
    seen: HashMap<(i32, String), HashSet<u32>>,
    pages: usize,
    /// Lowest and highest baseline of each page.
    ends: Vec<(f32, f32)>,
}

impl Running {
    /// The text with its numbers left open, and its height on the page.
    fn key(sheet: &Sheet, line: &Line) -> Option<(i32, String)> {
        let edge = MARGIN * sheet.height;
        if line.bounds[1] > edge && line.bounds[3] < sheet.height - edge {
            return None;
        }
        let roman = is_number(&line.text);
        let mut text = String::new();
        for c in line.text.chars().filter(|c| !c.is_whitespace()) {
            let c = if c.is_numeric() || roman { '#' } else { c };
            if c != '#' || !text.ends_with('#') {
                text.push(c);
            }
        }
        Some(((line.baseline / 4.0).round() as i32, text))
    }

    fn holds(&self, page: usize, sheet: &Sheet, line: &Line) -> bool {
        let Some((height, text)) = Self::key(sheet, line) else {
            return false;
        };
        let number = matches!(
            text.to_ascii_lowercase().as_str(),
            "#" | "-#-" | "–#–" | "page#" | "page#of#" | "#/#" | "p.#"
        );
        // A page number is the first or last thing on its page.
        let (lowest, highest) = self.ends[page];
        let outermost = line.baseline <= lowest + 2.0 || line.baseline >= highest - 2.0;
        let count = (height - 1..=height + 1)
            .filter_map(|height| self.seen.get(&(height, text.clone())))
            .map(HashSet::len)
            .max()
            .unwrap_or(0);
        // The name of a chapter stands on its pages only.
        outermost && (number || count >= 3)
            || count >= 3.max(self.pages / 4)
            || count >= 2 && count == self.pages
    }
}

/// Pictures that come back on many pages, such as a logo.
fn repeated_pictures(sheets: &[Sheet]) -> HashSet<ObjectId> {
    let mut pages: HashMap<ObjectId, HashSet<usize>> = HashMap::new();
    for (page, sheet) in sheets.iter().enumerate() {
        for piece in &sheet.pieces {
            if let Ink::Picture(Some(id)) = piece.ink {
                pages.entry(id).or_default().insert(page);
            }
        }
    }
    let enough = 3.max(sheets.len() / 2);
    pages
        .into_iter()
        .filter(|(_, pages)| pages.len() >= enough)
        .map(|(id, _)| id)
        .collect()
}

pub(super) struct Finder<'s> {
    sheets: &'s [Sheet],
    body: f32,
    /// Levels of bookmarks by page and text.
    bookmarks: HashMap<(u32, String), u32>,
}

impl<'s> Finder<'s> {
    /// `bookmarks` holds the page, title and level of each bookmark.
    pub(super) fn new(sheets: &'s [Sheet], bookmarks: &[(u32, String, u32)]) -> Self {
        Self {
            sheets,
            body: body_size(sheets),
            bookmarks: bookmarks
                .iter()
                .map(|(page, title, level)| ((*page, plain(title)), *level))
                .filter(|((_, title), _)| !title.is_empty())
                .collect(),
        }
    }

    /// Every part of every page, in reading order.
    pub(super) fn parts(&self) -> Vec<Part> {
        let mut steps = STEPS_MAX;
        let mut pages: Vec<(Vec<Part>, Vec<Group>)> = Vec::with_capacity(self.sheets.len());
        let mut running = Running {
            seen: HashMap::new(),
            pages: self.sheets.len(),
            ends: Vec::with_capacity(self.sheets.len()),
        };
        for (page, sheet) in self.sheets.iter().enumerate() {
            let page = page as u32;
            let mut parts = Vec::new();
            let mut taken = HashSet::new();
            for grid in tables::find(sheet, &mut steps) {
                taken.extend(grid.pieces());
                parts.push(self.table(page, grid));
            }
            let lines = lines(sheet, &taken);
            let mut ends = (f32::MAX, f32::MIN);
            for line in lines.iter().filter(|line| !line.text.trim().is_empty()) {
                ends = (ends.0.min(line.baseline), ends.1.max(line.baseline));
            }
            running.ends.push(ends);
            for line in &lines {
                if let Some(key) = Running::key(sheet, line) {
                    running.seen.entry(key).or_default().insert(page);
                }
            }
            pages.push((parts, groups(lines)));
        }
        let repeated = repeated_pictures(self.sheets);
        let mut sizes: Vec<u32> = Vec::new();
        let mut out = Vec::new();
        for (page, (mut parts, groups)) in pages.into_iter().enumerate() {
            let sheet = &self.sheets[page];
            let number = page as u32;
            for group in groups {
                let (aside, rest): (Vec<Line>, Vec<Line>) =
                    group.lines.into_iter().partition(|line| {
                        running.holds(page, sheet, line) || line.text.trim().is_empty()
                    });
                if !aside.is_empty() {
                    parts.push(part(Found::Artifact, number, &aside));
                }
                if rest.is_empty() {
                    continue;
                }
                let found = self.judge(number, &rest);
                if let Found::Heading(0) = found {
                    let size = quarter(&rest);
                    if let Err(at) = sizes.binary_search(&size) {
                        sizes.insert(at, size);
                    }
                }
                parts.push(part(found, number, &rest));
            }
            Self::pictures(number, sheet, &repeated, &mut parts);
            order(sheet, &mut parts, &mut steps);
            out.append(&mut parts);
        }
        self.level(&mut out, &sizes);
        self.repeated_figures(&mut out);
        keep_real_lists(&mut out);
        out
    }

    fn table(&self, page: u32, grid: Grid) -> Part {
        let sheet = &self.sheets[page as usize];
        let text = |piece: u32| match &sheet.pieces[piece as usize].ink {
            Ink::Text(text) => text.text.trim(),
            _ => "",
        };
        let words: Vec<&str> = grid
            .pieces()
            .map(text)
            .filter(|text| !text.is_empty())
            .collect();
        Part {
            page,
            bounds: grid.bounds,
            text: words.join(" "),
            pieces: grid.pieces().map(|piece| (page, piece)).collect(),
            found: Found::Table(grid),
        }
    }

    /// What lines of text are. Headings by size get level 0 until all sizes
    /// are known.
    fn judge(&self, page: u32, lines: &[Line]) -> Found {
        let text = join_lines(lines);
        if let Some(&level) = self.bookmarks.get(&(page, plain(&text))) {
            return Found::Heading(level);
        }
        let first = &lines[0];
        let characters = text.chars().count();
        let words = text.chars().any(char::is_alphabetic);
        let size = lines.iter().map(|line| line.size).fold(f32::MAX, f32::min);
        if first.entry {
            return Found::Entry;
        }
        if words && first.upright && characters <= HEADING_CHARS_MAX {
            let bold = lines.iter().all(|line| line.bold);
            let ends = text.trim_end().ends_with(['.', ',', ';', ':']);
            if size > HEADING_SIZE * self.body
                || bold
                    && size >= 0.98 * self.body
                    && lines.len() <= 2
                    && characters <= BOLD_HEADING_CHARS_MAX
                    && !ends
                    && !matches!(first.label, Some((_, None)))
            {
                return Found::Heading(0);
            }
        }
        match first.label {
            Some((label, number)) => Found::ListItem {
                label,
                ordered: number.is_some(),
            },
            None => Found::Paragraph,
        }
    }

    /// Gives headings found by their size a level, and leaves none out.
    fn level(&self, parts: &mut [Part], sizes: &[u32]) {
        let mut before = 0;
        for part in parts {
            let Found::Heading(level) = &mut part.found else {
                continue;
            };
            if *level == 0 {
                let own = part
                    .pieces
                    .iter()
                    .filter_map(|&(page, piece)| {
                        match &self.sheets[page as usize].pieces[piece as usize].ink {
                            Ink::Text(text) => Some((text.size * 4.0).round() as u32),
                            _ => None,
                        }
                    })
                    .max()
                    .unwrap_or(0);
                let larger = sizes.len() - sizes.partition_point(|&size| size <= own);
                *level = (larger as u32 + 1).min(6);
            }
            *level = (*level).min(before + 1);
            before = *level;
        }
    }

    /// Drawings that stand at the same place at the edge of many pages.
    fn repeated_figures(&self, parts: &mut [Part]) {
        let key = |part: &Part| {
            let sheet = &self.sheets[part.page as usize];
            let edge = MARGIN * sheet.height;
            (part.found == Found::Figure
                && (part.bounds[1] >= sheet.height - edge || part.bounds[3] <= edge))
                .then(|| part.bounds.map(|side| (side / 4.0).round() as i32))
        };
        let mut pages: HashMap<[i32; 4], HashSet<u32>> = HashMap::new();
        for part in parts.iter() {
            if let Some(key) = key(part) {
                pages.entry(key).or_default().insert(part.page);
            }
        }
        let enough = 3.max(self.sheets.len() / 4);
        for part in parts {
            let count = key(part)
                .and_then(|key| pages.get(&key))
                .map_or(0, HashSet::len);
            if count >= enough {
                part.found = Found::Artifact;
            }
        }
    }

    fn pictures(page: u32, sheet: &Sheet, repeated: &HashSet<ObjectId>, parts: &mut Vec<Part>) {
        let has_text = sheet
            .pieces
            .iter()
            .any(|piece| matches!(&piece.ink, Ink::Text(text) if !text.text.trim().is_empty()));
        let mut figures: Vec<Part> = Vec::new();
        let mut rest: Option<Part> = None;
        for (index, piece) in sheet.pieces.iter().enumerate() {
            let at = (page, index as u32);
            let bounds = piece.bounds;
            let (width, height) = (bounds[2] - bounds[0], bounds[3] - bounds[1]);
            let covers = width * height >= BACKGROUND * sheet.width * sheet.height;
            let decoration = match &piece.ink {
                Ink::Text(_) => continue,
                Ink::Picture(id) => {
                    id.is_some_and(|id| repeated.contains(&id)) || covers && has_text
                }
                Ink::Drawing { plain, .. } => *plain || covers,
            } || width < PICTURE_SIDE_MIN && height < PICTURE_SIDE_MIN;
            if piece.artifact || decoration {
                match &mut rest {
                    Some(rest) => {
                        rest.pieces.push(at);
                        rest.bounds = union(rest.bounds, bounds);
                    }
                    None => rest = Some(picture(Found::Artifact, at, bounds)),
                }
                continue;
            }
            // Parts of one drawing touch each other.
            let near = [
                bounds[0] - 4.0,
                bounds[1] - 4.0,
                bounds[2] + 4.0,
                bounds[3] + 4.0,
            ];
            let full = figures.len() == FIGURES_MAX;
            let mut merged = picture(Found::Figure, at, bounds);
            let mut other = 0;
            while other < figures.len() {
                if full || touches(near, figures[other].bounds) {
                    let figure = figures.swap_remove(other);
                    // The shorter list goes to the longer one, so that
                    // no piece moves often.
                    let mut pieces = figure.pieces;
                    if pieces.len() < merged.pieces.len() {
                        std::mem::swap(&mut pieces, &mut merged.pieces);
                    }
                    pieces.append(&mut merged.pieces);
                    merged.pieces = pieces;
                    merged.bounds = union(merged.bounds, figure.bounds);
                } else {
                    other += 1;
                }
            }
            figures.push(merged);
        }
        for figure in &mut figures {
            figure.pieces.sort_unstable();
        }
        parts.append(&mut figures);
        parts.extend(rest);
    }
}

fn picture(found: Found, at: At, bounds: Area) -> Part {
    Part {
        found,
        page: at.0,
        bounds,
        text: String::new(),
        pieces: vec![at],
    }
}

fn touches(a: Area, b: Area) -> bool {
    a[0] <= b[2] && b[0] <= a[2] && a[1] <= b[3] && b[1] <= a[3]
}

fn quarter(lines: &[Line]) -> u32 {
    let size = lines.iter().map(|line| line.size).fold(0.0, f32::max);
    (size * 4.0).round() as u32
}

/// The text of lines, with words put back together that a hyphen divides.
fn join_lines(lines: &[Line]) -> String {
    let mut text = String::new();
    for line in lines {
        let next = line.text.trim();
        let divided = text.ends_with('-')
            && text.chars().rev().nth(1).is_some_and(char::is_alphabetic)
            && next.starts_with(char::is_lowercase);
        if divided {
            text.pop();
            text.push_str(next);
        } else {
            join(&mut text, next, true);
        }
    }
    text
}

/// What pieces that follow each other say, without looking at gaps.
pub(super) fn text_at(sheets: &[Sheet], pieces: &[At]) -> String {
    pieces
        .iter()
        .filter_map(
            |&(page, piece)| match &sheets[page as usize].pieces[piece as usize].ink {
                Ink::Text(text) => Some(text.text.as_str()),
                _ => None,
            },
        )
        .collect()
}

/// What some pieces of a page say.
pub(super) fn text_of(sheet: &Sheet, pieces: &[u32]) -> String {
    let mut lines: Vec<Line> = Vec::new();
    for &index in pieces {
        let piece = &sheet.pieces[index as usize];
        let Ink::Text(text) = &piece.ink else {
            continue;
        };
        match lines.last_mut() {
            Some(line) if line.takes(piece, text) => line.push(index, piece, text),
            _ => lines.push(Line::new(index, piece, text)),
        }
    }
    join_lines(&lines)
}

fn part(found: Found, page: u32, lines: &[Line]) -> Part {
    Part {
        found,
        page,
        bounds: lines
            .iter()
            .fold(NOWHERE, |bounds, line| union(bounds, line.bounds)),
        text: join_lines(lines),
        pieces: lines
            .iter()
            .flat_map(|line| line.pieces.iter().map(|&piece| (page, piece)))
            .collect(),
    }
}

/// Numbers alone, such as `1.` before one paragraph, make no list, and one
/// line with a number at its end makes no table of contents.
fn keep_real_lists(parts: &mut [Part]) {
    let real: Vec<usize> = (0..parts.len())
        .filter(|&at| !matches!(parts[at].found, Found::Artifact))
        .collect();
    let kind = |part: &Part| match part.found {
        Found::ListItem { ordered, .. } => Some(u8::from(ordered)),
        Found::Entry => Some(2),
        _ => None,
    };
    let lonely: Vec<usize> = real
        .iter()
        .enumerate()
        .filter(|&(place, &at)| {
            let beside = |other: Option<&usize>| {
                other.is_some_and(|&other| kind(&parts[other]) == kind(&parts[at]))
            };
            matches!(kind(&parts[at]), Some(1 | 2))
                && !beside(place.checked_sub(1).and_then(|before| real.get(before)))
                && !beside(real.get(place + 1))
        })
        .map(|(_, &at)| at)
        .collect();
    for at in lonely {
        parts[at].found = Found::Paragraph;
    }
}

/// Puts the parts of a page in reading order. The order of the content
/// stands when it goes down the page, column by column.
fn order(sheet: &Sheet, parts: &mut Vec<Part>, steps: &mut usize) {
    let (mut aside, mut real): (Vec<Part>, Vec<Part>) = std::mem::take(parts)
        .into_iter()
        .partition(|part| matches!(part.found, Found::Artifact));
    // Tables and pictures were found apart from the text.
    real.sort_by_cached_key(|part| part.pieces.iter().min().copied());
    let slack = 2.0;
    let back = real
        .windows(2)
        .filter(|pair| {
            let (a, b) = (pair[0].bounds, pair[1].bounds);
            let above = b[1] >= a[3] - slack;
            let left = b[2] <= a[0] + slack;
            let beside = overlap((a[1], a[3]), (b[1], b[3])) > slack;
            above && b[0] < a[2] - slack || left && beside
        })
        .count();
    if 10 * back > real.len() && real.len() <= CUT_PARTS_MAX {
        let bounds: Vec<Area> = real.iter().map(|part| part.bounds).collect();
        let mut sequence = Vec::with_capacity(real.len());
        cut(
            &bounds,
            (0..real.len()).collect(),
            sheet,
            &mut sequence,
            steps,
        );
        let mut slots: Vec<Option<Part>> = real.into_iter().map(Some).collect();
        real = sequence
            .into_iter()
            .filter_map(|at| slots[at].take())
            .collect();
    }
    parts.append(&mut real);
    parts.append(&mut aside);
}

/// Splits boxes at the empty space between them: into columns where a gap
/// runs through all of them, and otherwise takes off the topmost row.
fn cut(
    bounds: &[Area],
    mut items: Vec<usize>,
    sheet: &Sheet,
    out: &mut Vec<usize>,
    steps: &mut usize,
) {
    let mut pending: Vec<Vec<usize>> = Vec::new();
    loop {
        // Both sorts and both walks.
        let cost = items.len() * (4 + items.len().max(1).ilog2() as usize);
        if items.len() <= 1 || *steps < cost {
            out.append(&mut items);
            match pending.pop() {
                Some(next) => items = next,
                None => return,
            }
            continue;
        }
        *steps -= cost;
        items.sort_by(|&a, &b| bounds[a][0].total_cmp(&bounds[b][0]));
        let gutter = 0.01 * sheet.width;
        let mut reach = f32::MIN;
        let column = items.iter().position(|&item| {
            let starts = reach > f32::MIN && bounds[item][0] > reach + gutter;
            if !starts {
                reach = reach.max(bounds[item][2]);
            }
            starts
        });
        if let Some(at) = column {
            pending.push(items.split_off(at));
            continue;
        }
        items.sort_by(|&a, &b| bounds[b][3].total_cmp(&bounds[a][3]));
        let mut reach = f32::MAX;
        let row = items.iter().position(|&item| {
            let starts = reach < f32::MAX && bounds[item][3] < reach + 0.5;
            if !starts {
                reach = reach.min(bounds[item][1]);
            }
            starts
        });
        match row {
            Some(at) => pending.push(items.split_off(at)),
            None => out.append(&mut items),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels() {
        assert_eq!(label("•"), Some(None));
        assert_eq!(label("-"), Some(None));
        assert_eq!(label("12."), Some(Some(12)));
        assert_eq!(label("(b)"), Some(Some(2)));
        assert_eq!(label("2026."), None);
        assert_eq!(label("ab)"), None);
        assert_eq!(label("a"), None);
        assert_eq!(label(""), None);
    }

    #[test]
    fn columns_are_read_one_after_the_other() {
        let sheet = Sheet {
            width: 600.0,
            height: 800.0,
            ..Sheet::default()
        };
        // A title over two columns of two blocks each, given out of order.
        let bounds = [
            [320.0, 500.0, 560.0, 700.0],
            [40.0, 100.0, 280.0, 480.0],
            [40.0, 720.0, 560.0, 760.0],
            [40.0, 500.0, 280.0, 700.0],
            [320.0, 100.0, 560.0, 480.0],
        ];
        let mut out = Vec::new();
        cut(&bounds, (0..5).collect(), &sheet, &mut out, &mut 1_000);
        assert_eq!(out, [2, 3, 1, 0, 4]);
    }
}
