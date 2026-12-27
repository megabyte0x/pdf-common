//! `SpreadsheetML` (XLSX) conversion: styles, 1900/1904 dates, number formats from
//! cached values, sparse row/column sizes, hidden columns, merged cells, print
//! areas, repeated print titles, and page splits.
use crate::color::{BLACK, Rgb, ThemeColors, apply_excel_tint, excel_indexed_color, parse_hex_rgb};
use crate::numfmt::{builtin_format, format_iso_date, format_number, format_text};
use crate::text::{Align, Canvas, FontCatalog, FontKey, RunStyle, StyledRun, wrap_runs};
use crate::xml::Node;
use crate::{Error, Package, Result, XmlPolicy, invalid};
use std::collections::{BTreeMap, BTreeSet};

const MAX_ROWS: u32 = 1_048_576;
const MAX_COLS: u32 = 16_384;
const DEFAULT_COL_W: f64 = 120.0;
const DEFAULT_ROW_H: f64 = 17.0;
/// Smallest row height in points, matching the `defaultRowHeight` lower bound.
const MIN_ROW_H: f64 = 4.0;
const GRID_COLOR: Rgb = [0.75, 0.75, 0.75];
const MAX_MERGES: usize = 65_536;
const SPILL_CELLS_MAX: usize = 64;

fn parse_col_letters(letters: &str) -> Result<u32> {
    if !(1..=3).contains(&letters.len()) || !letters.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(invalid());
    }
    let mut col = 0u32;
    for b in letters.bytes() {
        col = col * 26 + u32::from(b - b'A' + 1);
    }
    if col == 0 || col > MAX_COLS {
        return Err(invalid());
    }
    Ok(col - 1)
}

fn coordinate(address: &str) -> Result<(u32, u32)> {
    let clean = address.trim();
    let split = clean.bytes().take_while(u8::is_ascii_uppercase).count();
    if !(1..=3).contains(&split) || clean.len() > 10 {
        return Err(invalid());
    }
    let col = parse_col_letters(&clean[..split])?;
    let row = clean[split..].parse::<u32>().map_err(|_| invalid())?;
    if !(1..=MAX_ROWS).contains(&row) {
        return Err(invalid());
    }
    Ok((row - 1, col))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CellRange {
    r0: u32,
    c0: u32,
    r1: u32,
    c1: u32,
}

impl CellRange {
    fn contains(self, r: u32, c: u32) -> bool {
        (self.r0..=self.r1).contains(&r) && (self.c0..=self.c1).contains(&c)
    }
}

fn parse_cell_range(raw: &str) -> Result<CellRange> {
    let clean = raw.replace('$', "");
    let (a, b) = clean.split_once(':').unwrap_or((&clean, &clean));
    let (r0, c0) = coordinate(a)?;
    let (r1, c1) = coordinate(b)?;
    if r0 > r1 || c0 > c1 {
        return Err(invalid());
    }
    Ok(CellRange { r0, c0, r1, c1 })
}

#[derive(Clone, Copy, Debug)]
struct BorderEdge {
    width: f64,
    color: Rgb,
}

#[derive(Clone, Copy, Debug, Default)]
struct CellBorders {
    left: Option<BorderEdge>,
    right: Option<BorderEdge>,
    top: Option<BorderEdge>,
    bottom: Option<BorderEdge>,
}

impl CellBorders {
    fn any(self) -> bool {
        self.left.is_some() || self.right.is_some() || self.top.is_some() || self.bottom.is_some()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum VAlign {
    Top,
    Center,
    #[default]
    Bottom,
}

#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, Debug)]
struct XfFont {
    family: Option<String>,
    size: f64,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    color: Rgb,
}

impl Default for XfFont {
    fn default() -> Self {
        Self {
            family: None,
            size: 9.0,
            bold: false,
            italic: false,
            underline: false,
            strike: false,
            color: BLACK,
        }
    }
}

#[derive(Clone, Debug, Default)]
struct CellXf {
    num_fmt_id: u32,
    font_id: usize,
    fill_id: usize,
    border_id: usize,
    h_align: Option<Align>,
    v_align: VAlign,
    wrap_text: bool,
}

#[derive(Clone, Debug, Default)]
struct SheetStyles {
    custom_fmts: BTreeMap<u32, String>,
    fonts: Vec<XfFont>,
    fills: Vec<Option<Rgb>>,
    borders: Vec<CellBorders>,
    xfs: Vec<CellXf>,
}

impl SheetStyles {
    fn parse(root: &Node, theme: &ThemeColors) -> Result<Self> {
        let mut s = Self::default();
        if let Some(num_fmts) = root.child("numFmts") {
            for nf in num_fmts.named("numFmt") {
                let id = nf
                    .attr("numFmtId")
                    .ok_or_else(invalid)?
                    .parse::<u32>()
                    .map_err(|_| invalid())?;
                let code = nf.attr("formatCode").ok_or_else(invalid)?;
                s.custom_fmts.insert(id, code.to_owned());
            }
        }
        if let Some(fonts) = root.child("fonts") {
            for f in fonts.named("font") {
                let mut xf = XfFont::default();
                if let Some(sz) = f.child("sz").and_then(|n| n.attr("val")) {
                    let pt = sz.parse::<f64>().map_err(|_| invalid())?;
                    if !(1.0..=400.0).contains(&pt) {
                        return Err(Error::Limit("sheet font size"));
                    }
                    xf.size = pt;
                }
                if let Some(name) = f.child("name").and_then(|n| n.attr("val"))
                    && !name.is_empty()
                {
                    xf.family = Some(name.to_owned());
                }
                if let Some(b) = f.child("b") {
                    xf.bold = b.boolean("val", true)?;
                }
                if let Some(i) = f.child("i") {
                    xf.italic = i.boolean("val", true)?;
                }
                if let Some(u) = f.child("u") {
                    xf.underline = u.token("val") != Some("none");
                }
                if let Some(st) = f.child("strike") {
                    xf.strike = st.boolean("val", true)?;
                }
                if let Some(col) = f.child("color")
                    && let Some(rgb) = parse_xl_color(col, theme)
                {
                    xf.color = rgb;
                }
                s.fonts.push(xf);
            }
        }
        if let Some(fills) = root.child("fills") {
            for fill in fills.named("fill") {
                let rgb = fill
                    .child("patternFill")
                    .filter(|pf| pf.attr("patternType") == Some("solid"))
                    .and_then(|pf| pf.child("fgColor"))
                    .and_then(|c| parse_xl_color(c, theme));
                s.fills.push(rgb);
            }
        }
        if let Some(borders) = root.child("borders") {
            for b in borders.named("border") {
                s.borders.push(CellBorders {
                    left: b.child("left").and_then(|e| parse_xl_border(e, theme)),
                    right: b.child("right").and_then(|e| parse_xl_border(e, theme)),
                    top: b.child("top").and_then(|e| parse_xl_border(e, theme)),
                    bottom: b.child("bottom").and_then(|e| parse_xl_border(e, theme)),
                });
            }
        }
        if let Some(cell_xfs) = root.child("cellXfs") {
            for xf in cell_xfs.named("xf") {
                let num_fmt_id = xf
                    .attr("numFmtId")
                    .and_then(|v| v.parse::<u32>().ok())
                    .unwrap_or(0);
                let font_id = xf
                    .attr("fontId")
                    .and_then(|v| v.parse::<usize>().ok())
                    .unwrap_or(0);
                let fill_id = xf
                    .attr("fillId")
                    .and_then(|v| v.parse::<usize>().ok())
                    .unwrap_or(0);
                let border_id = xf
                    .attr("borderId")
                    .and_then(|v| v.parse::<usize>().ok())
                    .unwrap_or(0);
                let mut h_align = None;
                let mut v_align = VAlign::Bottom;
                let mut wrap_text = false;
                if let Some(al) = xf.child("alignment") {
                    h_align = match al.token("horizontal") {
                        Some("left") => Some(Align::Left),
                        Some("center" | "centerContinuous") => Some(Align::Center),
                        Some("right") => Some(Align::Right),
                        Some("justify") => Some(Align::Justify),
                        _ => None,
                    };
                    v_align = match al.token("vertical") {
                        Some("top") => VAlign::Top,
                        Some("center") => VAlign::Center,
                        _ => VAlign::Bottom,
                    };
                    wrap_text = al.boolean("wrapText", false)?;
                }
                s.xfs.push(CellXf {
                    num_fmt_id,
                    font_id,
                    fill_id,
                    border_id,
                    h_align,
                    v_align,
                    wrap_text,
                });
            }
        }
        Ok(s)
    }

    fn format_code(&self, num_fmt_id: u32) -> &str {
        self.custom_fmts
            .get(&num_fmt_id)
            .map(String::as_str)
            .or_else(|| builtin_format(num_fmt_id))
            .unwrap_or("General")
    }

    fn xf(&self, style_idx: Option<usize>) -> Option<&CellXf> {
        style_idx.and_then(|i| self.xfs.get(i))
    }

    fn font(&self, xf: Option<&CellXf>) -> XfFont {
        xf.and_then(|x| self.fonts.get(x.font_id))
            .cloned()
            .unwrap_or_default()
    }

    fn fill(&self, xf: Option<&CellXf>) -> Option<Rgb> {
        xf.and_then(|x| self.fills.get(x.fill_id))
            .copied()
            .flatten()
    }

    fn border(&self, xf: Option<&CellXf>) -> CellBorders {
        xf.and_then(|x| self.borders.get(x.border_id))
            .copied()
            .unwrap_or_default()
    }
}

fn parse_xl_color(node: &Node, theme: &ThemeColors) -> Option<Rgb> {
    let base = if let Some(rgb) = node.attr("rgb") {
        parse_hex_rgb(rgb)?
    } else if let Some(t) = node.attr("theme").and_then(|v| v.parse::<usize>().ok()) {
        theme.excel_theme_index(t)?
    } else {
        let idx = node.attr("indexed").and_then(|v| v.parse::<usize>().ok())?;
        excel_indexed_color(idx)?
    };
    if let Some(tint) = node.attr("tint").and_then(|v| v.parse::<f64>().ok()) {
        Some(apply_excel_tint(base, tint))
    } else {
        Some(base)
    }
}

fn parse_xl_border(node: &Node, theme: &ThemeColors) -> Option<BorderEdge> {
    let width = match node.token("style") {
        None | Some("none") => return None,
        Some("hair" | "dotted") => 0.4,
        Some("medium" | "mediumDashed" | "mediumDashDot" | "mediumDashDotDot" | "slantDashDot") => {
            1.2
        }
        Some("thick" | "double") => 1.8,
        Some(_) => 0.6,
    };
    let color = node
        .child("color")
        .and_then(|c| parse_xl_color(c, theme))
        .unwrap_or(BLACK);
    Some(BorderEdge { width, color })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CellKind {
    Number,
    String,
    Bool,
    Date,
    Error,
}

#[derive(Clone, Debug)]
struct CellData {
    text: String,
    kind: CellKind,
    style_idx: Option<usize>,
    color_override: Option<Rgb>,
}

/// Sparse column span from `<cols><col .../>`.
#[derive(Clone, Copy, Debug)]
struct ColDef {
    min: u32, // 0-based inclusive
    max: u32, // 0-based inclusive
    width: Option<f64>,
    hidden: bool,
}

/// Print settings extracted from `<definedNames>` (`_xlnm.Print_Area`, `_xlnm.Print_Titles`).
#[derive(Clone, Debug, Default)]
struct SheetPrintDef {
    print_area: Option<CellRange>,
    title_rows: Option<(u32, u32)>,
    title_cols: Option<(u32, u32)>,
}

fn parse_defined_names(book: &Node) -> BTreeMap<usize, SheetPrintDef> {
    let mut out: BTreeMap<usize, SheetPrintDef> = BTreeMap::new();
    let Some(names) = book.child("definedNames") else {
        return out;
    };
    for dn in names.named("definedName") {
        let Some(name) = dn.attr("name") else {
            continue;
        };
        let Some(local_id) = dn
            .attr("localSheetId")
            .and_then(|v| v.trim().parse::<usize>().ok())
        else {
            continue;
        };
        let formula = dn.text.trim();
        let entry = out.entry(local_id).or_default();
        if name == "_xlnm.Print_Area" {
            // Take first valid range (comma-separated ranges supported by picking first or union).
            for part in formula.split(',') {
                let range_str = strip_sheet_prefix(part.trim());
                if let Ok(r) = parse_cell_range(range_str) {
                    entry.print_area = Some(r);
                    break;
                }
            }
        } else if name == "_xlnm.Print_Titles" {
            for part in formula.split(',') {
                let spec = strip_sheet_prefix(part.trim()).replace('$', "");
                let Some((a, b)) = spec.split_once(':') else {
                    continue;
                };
                if a.bytes().all(|c| c.is_ascii_digit()) && b.bytes().all(|c| c.is_ascii_digit()) {
                    if let (Ok(r0), Ok(r1)) = (a.parse::<u32>(), b.parse::<u32>())
                        && (1..=MAX_ROWS).contains(&r0)
                        && (r0..=MAX_ROWS).contains(&r1)
                    {
                        entry.title_rows = Some((r0 - 1, r1 - 1));
                    }
                } else if a.bytes().all(|c| c.is_ascii_uppercase())
                    && b.bytes().all(|c| c.is_ascii_uppercase())
                    && let (Ok(c0), Ok(c1)) = (parse_col_letters(a), parse_col_letters(b))
                    && c0 <= c1
                {
                    entry.title_cols = Some((c0, c1));
                }
            }
        }
    }
    out
}

fn strip_sheet_prefix(raw: &str) -> &str {
    raw.rsplit_once('!').map_or(raw, |(_, rhs)| rhs)
}

/// Uniform run along a sparse 1D axis (`0..MAX_ROWS` or `0..MAX_COLS`).
#[derive(Clone, Copy, Debug)]
struct AxisRun {
    start: u32,
    end: u32, // exclusive
    size: f64,
    hidden: bool,
    /// Starting page index for the first item in this run.
    first_page: u32,
    /// Starting coordinate offset on `first_page`.
    first_offset: f64,
    /// Number of items that fit on `first_page` from `first_offset`.
    fit_on_first: u32,
    /// Number of items that fit on each full subsequent page.
    per_full_page: u32,
}

/// Sparse O(1)-per-run axis paginator supporting up to 1,048,576 rows or 16,384 columns
/// without dense allocations or empty-cell iteration.
struct AxisMap {
    runs: Vec<AxisRun>,
    page_limit: f64,
}

impl AxisMap {
    /// Builds a sparse axis map over `[range_start, range_end)` given custom sizes,
    /// hidden spans, manual breaks (1-based IDs after which a break occurs), and `page_limit`.
    fn build(
        range_start: u32,
        range_end: u32,
        default_size: f64,
        spans: &[(u32, u32, Option<f64>, bool)], // (start, end_excl, custom_size, hidden)
        breaks: &BTreeSet<u32>,                  // 0-based index where a new page starts
        page_limit: f64,
    ) -> Result<Self> {
        if page_limit < 4.0 {
            return Err(Error::Unsupported("sheet printable area too small"));
        }
        // Collect all split boundaries within `[range_start, range_end]`.
        let mut pts = BTreeSet::new();
        pts.insert(range_start);
        pts.insert(range_end);
        // Build O(S log S) sweep-line events for spans.
        // Event: `(pos, is_start, span_idx, custom_size, hidden)`.
        // Processing `is_start == false` (end) before `is_start == true` (start) at the same `pos`
        // keeps active sets minimal.
        let mut events: Vec<(u32, bool, usize, Option<f64>, bool)> =
            Vec::with_capacity(spans.len().saturating_mul(2));
        for (idx, &(s, e, custom, hid)) in spans.iter().enumerate() {
            let cs = s.clamp(range_start, range_end);
            let ce = e.clamp(range_start, range_end);
            if cs < ce {
                pts.insert(cs);
                pts.insert(ce);
                events.push((cs, true, idx, custom, hid));
                events.push((ce, false, idx, custom, hid));
            }
        }
        events.sort_unstable_by_key(|&(pos, is_start, idx, _, _)| (pos, is_start, idx));

        for &b in breaks {
            if b > range_start && b < range_end {
                pts.insert(b);
            }
        }
        let boundaries: Vec<u32> = pts.into_iter().collect();

        let mut runs = Vec::with_capacity(boundaries.len());
        let mut cur_page = 0u32;
        let mut cur_off = 0.0_f64;
        let mut active_hidden: BTreeMap<usize, bool> = BTreeMap::new();
        let mut active_custom: BTreeMap<usize, f64> = BTreeMap::new();
        let mut ev_idx = 0usize;
        let max_axis = MAX_ROWS.max(MAX_COLS);

        for win in boundaries.windows(2) {
            let start = win[0];
            let end = win[1];
            let count = end - start;
            if count == 0 {
                continue;
            }
            while ev_idx < events.len() && events[ev_idx].0 <= start {
                let (_, is_start, idx, custom, hid) = events[ev_idx];
                if is_start {
                    active_hidden.insert(idx, hid);
                    if let Some(w) = custom {
                        active_custom.insert(idx, w);
                    }
                } else {
                    active_hidden.remove(&idx);
                    active_custom.remove(&idx);
                }
                ev_idx += 1;
            }
            // Latest matching span wins (standard SpreadsheetML `<col>` order).
            let hidden = active_hidden.last_key_value().is_some_and(|(_, &h)| h);
            let size = active_custom
                .last_key_value()
                .map_or(default_size, |(_, &w)| w);
            if breaks.contains(&start) && cur_off > 0.0 {
                cur_page += 1;
                cur_off = 0.0;
            }
            if hidden {
                runs.push(AxisRun {
                    start,
                    end,
                    size: 0.0,
                    hidden: true,
                    first_page: cur_page,
                    first_offset: cur_off,
                    fit_on_first: count,
                    per_full_page: count,
                });
                continue;
            }
            if size <= 0.0 || size > page_limit + 0.01 {
                return Err(Error::Unsupported("oversized row or column"));
            }
            let per_full = ((page_limit + 1e-6) / size)
                .floor()
                .clamp(1.0, f64::from(max_axis)) as u32;
            let rem_space = page_limit - cur_off;
            let mut fit_first = if rem_space + 1e-6 >= size {
                ((rem_space + 1e-6) / size)
                    .floor()
                    .clamp(0.0, f64::from(max_axis)) as u32
            } else {
                0
            };
            if fit_first == 0 {
                if cur_off > 0.0 {
                    cur_page += 1;
                    cur_off = 0.0;
                }
                // At `cur_off == 0.0`, an item within `page_limit + 0.01` must fit on the page.
                fit_first = per_full;
            }
            let run = AxisRun {
                start,
                end,
                size,
                hidden: false,
                first_page: cur_page,
                first_offset: cur_off,
                fit_on_first: fit_first,
                per_full_page: per_full,
            };
            runs.push(run);

            // Advance `(cur_page, cur_off)` past all `count` items in O(1).
            if count <= fit_first {
                cur_off += f64::from(count) * size;
            } else {
                let after_first = count - fit_first;
                let full_pages = (after_first - 1) / per_full;
                let on_last = (after_first - 1) % per_full + 1;
                cur_page += 1 + full_pages;
                cur_off = f64::from(on_last) * size;
            }
        }
        Ok(Self { runs, page_limit })
    }

    /// Maps index `idx` to `(page, offset_on_page, size)`, or `None` if hidden or out of range.
    fn locate(&self, idx: u32) -> Option<(u32, f64, f64)> {
        let pos = self.runs.partition_point(|r| r.end <= idx);
        let run = self.runs.get(pos)?;
        if idx < run.start || idx >= run.end || run.hidden {
            return None;
        }
        let delta = idx - run.start;
        if delta < run.fit_on_first {
            Some((
                run.first_page,
                run.first_offset + f64::from(delta) * run.size,
                run.size,
            ))
        } else {
            let rem = delta - run.fit_on_first;
            let extra_pages = rem / run.per_full_page;
            let pos_in_page = rem % run.per_full_page;
            Some((
                run.first_page + 1 + extra_pages,
                f64::from(pos_in_page) * run.size,
                run.size,
            ))
        }
    }

    fn is_hidden(&self, idx: u32) -> bool {
        let pos = self.runs.partition_point(|r| r.end <= idx);
        self.runs
            .get(pos)
            .is_some_and(|r| idx >= r.start && idx < r.end && r.hidden)
    }

    /// Returns total visible size across `[start, end]` inclusive.
    fn visible_span_size(&self, start: u32, end: u32) -> f64 {
        let mut total = 0.0;
        let mut pos = self.runs.partition_point(|r| r.end <= start);
        while let Some(run) = self.runs.get(pos) {
            if run.start > end {
                break;
            }
            if !run.hidden {
                let lo = run.start.max(start);
                let hi = run.end.min(end + 1);
                if hi > lo {
                    total += f64::from(hi - lo) * run.size;
                }
            }
            pos += 1;
        }
        total
    }

    /// Collects visible `(index, size)` entries across `[start, end]` inclusive,
    /// skipping hidden runs in O(runs + visible).
    fn visible_entries_in(&self, start: u32, end: u32) -> Vec<(u32, f64)> {
        let mut out = Vec::new();
        let mut pos = self.runs.partition_point(|r| r.end <= start);
        while let Some(run) = self.runs.get(pos) {
            if run.start > end {
                break;
            }
            if !run.hidden {
                let lo = run.start.max(start);
                let hi = run.end.min(end + 1);
                for idx in lo..hi {
                    out.push((idx, run.size));
                }
            }
            pos += 1;
        }
        out
    }

    /// First index that starts a given `page` (for the page header `R.. C..` label).
    fn first_index_on_page(&self, page: u32) -> Option<u32> {
        for run in &self.runs {
            if run.hidden {
                continue;
            }
            let count = run.end - run.start;
            let last_page = if count <= run.fit_on_first {
                run.first_page
            } else {
                let rem = count - run.fit_on_first;
                run.first_page + 1 + (rem - 1) / run.per_full_page
            };
            if page < run.first_page || page > last_page {
                continue;
            }
            if page == run.first_page {
                return Some(run.start);
            }
            let delta = run.fit_on_first + (page - run.first_page - 1) * run.per_full_page;
            return Some(run.start + delta);
        }
        None
    }
}

fn paper_size_pt(code: u32) -> (f64, f64) {
    match code {
        5 => (612.0, 1008.0),   // Legal
        9 => (595.28, 841.89),  // A4
        11 => (419.53, 595.28), // A5
        _ => (612.0, 792.0),    // Letter
    }
}

fn format_cell_value(
    cell: &Node,
    strings: &[String],
    styles: &SheetStyles,
    date1904: bool,
) -> Result<CellData> {
    let cached = cell.child("v");
    if cell.child("f").is_some() && cached.is_none_or(|v| v.text.is_empty()) {
        return Err(Error::Unsupported("formula without cached value"));
    }
    let style_idx = cell
        .attr("s")
        .map(|s| s.trim().parse::<usize>().map_err(|_| invalid()))
        .transpose()?;
    let num_fmt_id = styles.xf(style_idx).map_or(0, |x| x.num_fmt_id);
    let fmt_code = styles.format_code(num_fmt_id);
    let raw = cached.map_or("", |v| v.text.as_str());
    match cell.attr("t").unwrap_or("n") {
        "s" => {
            let idx = raw.parse::<usize>().map_err(|_| invalid())?;
            let text = strings.get(idx).cloned().ok_or_else(invalid)?;
            let f = format_text(&text, fmt_code);
            Ok(CellData {
                text: f.text,
                kind: CellKind::String,
                style_idx,
                color_override: f.color,
            })
        }
        "inlineStr" => {
            let text = cell.child("is").ok_or_else(invalid)?.content()?;
            let f = format_text(&text, fmt_code);
            Ok(CellData {
                text: f.text,
                kind: CellKind::String,
                style_idx,
                color_override: f.color,
            })
        }
        "b" => {
            let text = match raw {
                "1" => "TRUE",
                "0" => "FALSE",
                _ => return Err(invalid()),
            };
            Ok(CellData {
                text: text.to_owned(),
                kind: CellKind::Bool,
                style_idx,
                color_override: None,
            })
        }
        "str" => {
            let f = format_text(raw, fmt_code);
            Ok(CellData {
                text: f.text,
                kind: CellKind::String,
                style_idx,
                color_override: f.color,
            })
        }
        "e" => Ok(CellData {
            text: raw.to_owned(),
            kind: CellKind::Error,
            style_idx,
            color_override: None,
        }),
        "d" => {
            let f = format_iso_date(raw, fmt_code);
            Ok(CellData {
                text: f.text,
                kind: CellKind::Date,
                style_idx,
                color_override: f.color,
            })
        }
        "n" => {
            if raw.is_empty() {
                return Ok(CellData {
                    text: String::new(),
                    kind: CellKind::Number,
                    style_idx,
                    color_override: None,
                });
            }
            if num_fmt_id == 0 && fmt_code == "General" {
                // Keep exact raw representation when unformatted (preserves existing behavior).
                Ok(CellData {
                    text: raw.to_owned(),
                    kind: CellKind::Number,
                    style_idx,
                    color_override: None,
                })
            } else {
                let val = raw.trim().parse::<f64>().map_err(|_| invalid())?;
                let f = format_number(val, fmt_code, date1904);
                Ok(CellData {
                    text: f.text,
                    kind: CellKind::Number,
                    style_idx,
                    color_override: f.color,
                })
            }
        }
        _ => Err(Error::Unsupported("cell type")),
    }
}

pub(crate) fn render(canvas: &mut Canvas<'_>, pkg: &mut Package<'_>) -> Result<()> {
    let path = "xl/workbook.xml";
    let book = pkg.xml_with_policy(path, "workbook", XmlPolicy::Sheet)?;
    let links = pkg.relations(path)?;

    let date1904 = book
        .child("workbookPr")
        .map(|pr| pr.boolean("date1904", false))
        .transpose()?
        .unwrap_or(false);

    let print_defs = parse_defined_names(&book);

    // Optional theme colors.
    let theme = if let Some(tp) = links
        .first_by_type_suffix("/theme")?
        .map(str::to_owned)
        .or_else(|| {
            pkg.has("xl/theme/theme1.xml")
                .then(|| "xl/theme/theme1.xml".to_owned())
        }) {
        let tree = pkg.xml_with_policy(&tp, "theme", XmlPolicy::Plain)?;
        ThemeColors::from_theme_xml(&tree)
    } else {
        ThemeColors::default()
    };

    // Optional styles.
    let styles = if let Some(sp) = links
        .first_by_type_suffix("/styles")?
        .map(str::to_owned)
        .or_else(|| pkg.has("xl/styles.xml").then(|| "xl/styles.xml".to_owned()))
    {
        let tree = pkg.xml_with_policy(&sp, "styleSheet", XmlPolicy::Plain)?;
        SheetStyles::parse(&tree, &theme)?
    } else {
        SheetStyles::default()
    };

    // Optional shared strings.
    let mut strings = Vec::new();
    let sst_path = links
        .first_by_type_suffix("/sharedStrings")?
        .map(str::to_owned)
        .or_else(|| {
            pkg.has("xl/sharedStrings.xml")
                .then(|| "xl/sharedStrings.xml".to_owned())
        });
    if let Some(sp) = sst_path {
        let table = pkg.xml_with_policy(&sp, "sst", XmlPolicy::Plain)?;
        for item in table.named("si") {
            strings.push(item.content()?);
        }
    }

    let mut remaining_bytes = pkg.limits.max_cell_text_bytes;
    let mut remaining_cells = pkg.limits.max_cells;

    for (sheet_idx, sheet) in book
        .child("sheets")
        .ok_or_else(invalid)?
        .named("sheet")
        .enumerate()
    {
        match sheet.token("state") {
            Some("hidden" | "veryHidden") => continue,
            None | Some("visible") => (),
            Some(_) => return Err(invalid()),
        }
        let target = links.target(sheet.relation()?)?.to_owned();
        let tree = pkg.xml_with_policy(&target, "worksheet", XmlPolicy::Sheet)?;
        let title = sheet.required("name")?;
        if title.len() > 128 {
            return Err(invalid());
        }

        // Page setup and margins.
        let mut default_row_h = DEFAULT_ROW_H;
        for format in tree.named("sheetFormatPr") {
            if format.boolean("zeroHeight", false)? {
                return Err(Error::Unsupported("hidden rows by default"));
            }
            if let Some(rh) = format.attr("defaultRowHeight") {
                let h = rh.parse::<f64>().map_err(|_| invalid())?;
                if (MIN_ROW_H..=500.0).contains(&h) && format.boolean("customHeight", false)? {
                    default_row_h = h;
                }
            }
        }

        let (mut page_w, mut page_h) = (792.0, 612.0); // Default Letter landscape (preserves existing layout).
        if let Some(ps) = tree.child("pageSetup") {
            let (pw, ph) = ps
                .attr("paperSize")
                .and_then(|v| v.parse::<u32>().ok())
                .map_or((612.0, 792.0), paper_size_pt);
            if let Some("portrait") = ps.token("orientation") {
                page_w = pw;
                page_h = ph;
            } else {
                page_w = ph;
                page_h = pw;
            }
        }
        let (mut m_left, mut m_right, mut m_top, mut m_bottom) = (36.0, 36.0, 36.0, 36.0);
        if let Some(pm) = tree.child("pageMargins") {
            let inches = |key: &str, def: f64| -> Result<f64> {
                match pm.attr(key) {
                    None => Ok(def),
                    Some(raw) => {
                        let v = raw.parse::<f64>().map_err(|_| invalid())?;
                        if !v.is_finite() || !(0.0..=10.0).contains(&v) {
                            return Err(invalid());
                        }
                        Ok(v * 72.0)
                    }
                }
            };
            m_left = inches("left", m_left)?;
            m_right = inches("right", m_right)?;
            m_top = inches("top", m_top)?;
            m_bottom = inches("bottom", m_bottom)?;
        }
        let header_h = 28.0;
        let printable_w = page_w - m_left - m_right;
        let printable_h = page_h - m_top - m_bottom - header_h;
        if printable_w < 24.0 || printable_h < 24.0 {
            return Err(Error::Invalid("sheet margins exceed page size".into()));
        }

        // Parse column definitions (`<cols><col .../>`).
        let mut col_defs: Vec<ColDef> = Vec::new();
        for cols in tree.named("cols") {
            for col in cols.named("col") {
                let hidden = col.boolean("hidden", false)?;
                let min_raw = col.attr("min");
                let max_raw = col.attr("max");
                if hidden && (min_raw.is_none() || max_raw.is_none()) {
                    return Err(invalid());
                }
                if let (Some(mn), Some(mx)) = (min_raw, max_raw) {
                    let min = mn.parse::<u32>().map_err(|_| invalid())?;
                    let max = mx.parse::<u32>().map_err(|_| invalid())?;
                    if min == 0 || min > max || max > MAX_COLS {
                        return Err(invalid());
                    }
                    let width = match col.attr("width") {
                        Some(w_raw) => {
                            let chars = w_raw.parse::<f64>().map_err(|_| invalid())?;
                            if !chars.is_finite() || !(0.0..=1000.0).contains(&chars) {
                                return Err(invalid());
                            }
                            if chars == 0.0 {
                                None
                            } else {
                                Some((chars * 6.0).max(12.0))
                            }
                        }
                        None => None,
                    };
                    let eff_hidden = hidden || col.attr("width").is_some_and(|w| w == "0");
                    col_defs.push(ColDef {
                        min: min - 1,
                        max: max - 1,
                        width,
                        hidden: eff_hidden,
                    });
                }
            }
        }

        // Parse manual page breaks (`<rowBreaks>`, `<colBreaks>`).
        let mut row_breaks = BTreeSet::new();
        if let Some(rb) = tree.child("rowBreaks") {
            for brk in rb.named("brk") {
                if let Some(id) = brk.attr("id").and_then(|v| v.parse::<u32>().ok())
                    && id > 0
                    && id < MAX_ROWS
                {
                    row_breaks.insert(id);
                }
            }
        }
        let mut col_breaks = BTreeSet::new();
        if let Some(cb) = tree.child("colBreaks") {
            for brk in cb.named("brk") {
                if let Some(id) = brk.attr("id").and_then(|v| v.parse::<u32>().ok())
                    && id > 0
                    && id < MAX_COLS
                {
                    col_breaks.insert(id);
                }
            }
        }

        // Parse merged cells and reject overlapping merges!
        let mut merges: Vec<CellRange> = Vec::new();
        if let Some(mc) = tree.child("mergeCells") {
            for m in mc.named("mergeCell") {
                if merges.len() >= MAX_MERGES {
                    return Err(Error::Limit("merged cells"));
                }
                merges.push(parse_cell_range(m.required("ref")?)?);
            }
        }
        check_overlapping_merges(&mut merges)?;

        // Parse rows and cells.
        let mut row_spans: Vec<(u32, u32, Option<f64>, bool)> = Vec::new();
        let mut cells: BTreeMap<(u32, u32), CellData> = BTreeMap::new();
        for row in tree.child("sheetData").ok_or_else(invalid)?.named("row") {
            let hidden = row.boolean("hidden", false)?;
            let explicit_r = row
                .attr("r")
                .map(|v| v.parse::<u32>().map_err(|_| invalid()))
                .transpose()?;
            if let Some(r_num) = explicit_r {
                if !(1..=MAX_ROWS).contains(&r_num) {
                    return Err(invalid());
                }
                let r0 = r_num - 1;
                let custom_ht = match row.attr("ht") {
                    Some(ht_raw) => {
                        let h = ht_raw.parse::<f64>().map_err(|_| invalid())?;
                        if !h.is_finite() || !(0.0..=4096.0).contains(&h) {
                            return Err(invalid());
                        }
                        if h == 0.0 {
                            None
                        } else {
                            Some(h.max(MIN_ROW_H))
                        }
                    }
                    None => None,
                };
                if hidden || custom_ht.is_some() {
                    row_spans.push((r0, r0 + 1, custom_ht, hidden));
                }
            }
            if hidden {
                continue;
            }
            for cell in row.named("c") {
                remaining_cells = remaining_cells
                    .checked_sub(1)
                    .ok_or(Error::Limit("spreadsheet cells"))?;
                let (r, c) = coordinate(cell.required("r")?)?;
                let data = format_cell_value(cell, &strings, &styles, date1904)?;
                remaining_bytes = remaining_bytes
                    .checked_sub(data.text.len() + 64)
                    .ok_or(Error::Limit("cell text"))?;
                if cells.insert((r, c), data).is_some() {
                    return Err(invalid());
                }
            }
        }

        // Convert `col_defs` to `(start, end_excl, width, hidden)` spans.
        let col_spans: Vec<(u32, u32, Option<f64>, bool)> = col_defs
            .iter()
            .map(|d| (d.min, d.max + 1, d.width, d.hidden))
            .collect();

        let print_def = print_defs.get(&sheet_idx).cloned().unwrap_or_default();

        // Build base axis maps first to compute title sizes and validate merges.
        let full_col_map = AxisMap::build(
            0,
            MAX_COLS,
            DEFAULT_COL_W,
            &col_spans,
            &BTreeSet::new(),
            printable_w,
        )?;
        let full_row_map = AxisMap::build(
            0,
            MAX_ROWS,
            default_row_h,
            &row_spans,
            &BTreeSet::new(),
            printable_h,
        )?;

        // Compute repeated title overhead.
        let title_rows_h = print_def
            .title_rows
            .map_or(0.0, |(r0, r1)| full_row_map.visible_span_size(r0, r1));
        let title_cols_w = print_def
            .title_cols
            .map_or(0.0, |(c0, c1)| full_col_map.visible_span_size(c0, c1));
        if title_rows_h > printable_h - 16.0 || title_cols_w > printable_w - 16.0 {
            return Err(Error::Unsupported("oversized print titles"));
        }

        // Restrict coordinate range to print area if specified.
        let (r_start, r_end, c_start, c_end) = match print_def.print_area {
            Some(area) => (area.r0, area.r1 + 1, area.c0, area.c1 + 1),
            None => (0, MAX_ROWS, 0, MAX_COLS),
        };
        let body_w_per_page = (printable_w - title_cols_w).max(16.0);
        let body_h_per_page = (printable_h - title_rows_h).max(16.0);

        let col_map = AxisMap::build(
            c_start,
            c_end,
            DEFAULT_COL_W,
            &col_spans,
            &col_breaks,
            body_w_per_page,
        )?;
        let row_map = AxisMap::build(
            r_start,
            r_end,
            default_row_h,
            &row_spans,
            &row_breaks,
            body_h_per_page,
        )?;

        // Validate merge dimensions and index merges by top-left & slave lookup.
        let mut merge_by_origin: BTreeMap<(u32, u32), CellRange> = BTreeMap::new();
        for &m in &merges {
            let mw = full_col_map.visible_span_size(m.c0, m.c1);
            let mh = full_row_map.visible_span_size(m.r0, m.r1);
            if mw > printable_w + 0.01 || mh > printable_h + 0.01 {
                return Err(Error::Unsupported("oversized merged cell"));
            }
            if mw > 0.0 && mh > 0.0 {
                merge_by_origin.insert((m.r0, m.c0), m);
            }
        }

        draw_sheet(
            canvas,
            title,
            page_w,
            page_h,
            m_left,
            m_top,
            header_h,
            &cells,
            &styles,
            &col_map,
            &row_map,
            &full_col_map,
            &full_row_map,
            &merges,
            &merge_by_origin,
            &print_def,
            title_rows_h,
            title_cols_w,
        )?;
    }
    Ok(())
}

fn check_overlapping_merges(merges: &mut [CellRange]) -> Result<()> {
    if merges.len() < 2 {
        return Ok(());
    }
    merges.sort_unstable_by_key(|m| (m.r0, m.c0, m.r1, m.c1));
    // O(M log M) row sweep-line over disjoint column intervals.
    // Kind 0 = add at `r0`, kind 1 = remove at `r1` (processed after adds on the same row).
    let mut events: Vec<(u32, u8, usize)> = Vec::with_capacity(merges.len().saturating_mul(2));
    for (idx, m) in merges.iter().enumerate() {
        events.push((m.r0, 0, idx));
        events.push((m.r1, 1, idx));
    }
    events.sort_unstable();

    // Active merges keyed by `c0` -> `c1`. All intervals in `active` are pairwise disjoint.
    let mut active: BTreeMap<u32, u32> = BTreeMap::new();
    for (_, kind, idx) in events {
        let m = merges[idx];
        if kind == 0 {
            if let Some((_, &prev_c1)) = active.range(..=m.c0).next_back()
                && prev_c1 >= m.c0
            {
                return Err(Error::Invalid("overlapping merged cells".into()));
            }
            if let Some((&next_c0, _)) = active.range(m.c0..).next()
                && next_c0 <= m.c1
            {
                return Err(Error::Invalid("overlapping merged cells".into()));
            }
            active.insert(m.c0, m.c1);
        } else {
            active.remove(&m.c0);
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn draw_sheet(
    canvas: &mut Canvas<'_>,
    title: &str,
    page_w: f64,
    page_h: f64,
    m_left: f64,
    m_top: f64,
    header_h: f64,
    cells: &BTreeMap<(u32, u32), CellData>,
    styles: &SheetStyles,
    col_map: &AxisMap,
    row_map: &AxisMap,
    full_col_map: &AxisMap,
    full_row_map: &AxisMap,
    merges: &[CellRange],
    merge_by_origin: &BTreeMap<(u32, u32), CellRange>,
    print_def: &SheetPrintDef,
    title_rows_h: f64,
    title_cols_w: f64,
) -> Result<()> {
    type PageCell = (u32, u32, f64, f64, f64, f64);

    // Group visible cells by `(page_y, page_x)` in deterministic reading order.
    // Use an O((M + C) log M) sweep-line over the sorted `cells` keys to skip merge slaves.
    let mut merge_events: Vec<(u32, u8, usize)> =
        Vec::with_capacity(merges.len().saturating_mul(2));
    for (idx, m) in merges.iter().enumerate() {
        merge_events.push((m.r0, 0, idx));
        merge_events.push((m.r1, 1, idx));
    }
    merge_events.sort_unstable();
    let mut merge_ev_idx = 0usize;
    let mut active_merges: BTreeMap<u32, (u32, u32)> = BTreeMap::new();

    let mut pages_cells: BTreeMap<(u32, u32), Vec<PageCell>> = BTreeMap::new();
    for &(r, c) in cells.keys() {
        while merge_ev_idx < merge_events.len() {
            let (ev_row, ev_kind, idx) = merge_events[merge_ev_idx];
            if ev_row < r || (ev_row == r && ev_kind == 0) {
                let m = merges[idx];
                if ev_kind == 0 {
                    active_merges.insert(m.c0, (m.c1, m.r0));
                } else {
                    active_merges.remove(&m.c0);
                }
                merge_ev_idx += 1;
            } else {
                break;
            }
        }
        if let Some(area) = print_def.print_area
            && !area.contains(r, c)
        {
            continue;
        }
        if col_map.is_hidden(c) || row_map.is_hidden(r) {
            continue;
        }
        if let Some((&mc0, &(mc1, mr0))) = active_merges.range(..=c).next_back()
            && c <= mc1
            && (r != mr0 || c != mc0)
        {
            continue;
        }
        let Some((py, y_off, mut rh)) = row_map.locate(r) else {
            continue;
        };
        let Some((px, x_off, mut cw)) = col_map.locate(c) else {
            continue;
        };
        if let Some(&m) = merge_by_origin.get(&(r, c)) {
            cw = full_col_map
                .visible_span_size(m.c0, m.c1)
                .min((col_map.page_limit - x_off).max(cw));
            rh = full_row_map
                .visible_span_size(m.r0, m.r1)
                .min((row_map.page_limit - y_off).max(rh));
        }
        pages_cells
            .entry((py, px))
            .or_default()
            .push((r, c, x_off, y_off, cw, rh));
    }

    let title_font = canvas.catalog.resolve(None, false, false, title)?;
    let title_y = page_h - m_top + 4.0;

    if pages_cells.is_empty() {
        let page = canvas.add_page(page_w, page_h)?;
        canvas.text(page, title_font, 12.0, [m_left, title_y], BLACK, title)?;
        return Ok(());
    }

    let grid_top = page_h - m_top - header_h;

    // Precompute visible repeated title entries once per sheet so hidden ranges are skipped.
    let visible_title_rows: Vec<(u32, f64)> = print_def
        .title_rows
        .map(|(tr0, tr1)| full_row_map.visible_entries_in(tr0, tr1))
        .unwrap_or_default();
    let visible_title_cols: Vec<(u32, f64)> = print_def
        .title_cols
        .map(|(tc0, tc1)| full_col_map.visible_entries_in(tc0, tc1))
        .unwrap_or_default();

    for ((py, px), items) in pages_cells {
        let page = canvas.add_page(page_w, page_h)?;
        let first_r = row_map.first_index_on_page(py).unwrap_or(0);
        let first_c = col_map.first_index_on_page(px).unwrap_or(0);
        let label = format!("{title}   R{} C{}", first_r + 1, first_c + 1);
        let label_font = canvas.catalog.resolve(None, false, false, &label)?;
        canvas.text(page, label_font, 12.0, [m_left, title_y], BLACK, &label)?;

        // Determine if repeated title rows / columns should be rendered on this page.
        let show_title_rows = print_def
            .title_rows
            .is_some_and(|(_, tr1)| first_r > tr1 && title_rows_h > 0.0);
        let show_title_cols = print_def
            .title_cols
            .is_some_and(|(_, tc1)| first_c > tc1 && title_cols_w > 0.0);
        let body_origin_x = m_left + if show_title_cols { title_cols_w } else { 0.0 };
        let body_origin_top = grid_top - if show_title_rows { title_rows_h } else { 0.0 };

        // Paint repeated title rows across the columns visible on this page.
        if show_title_rows {
            // First item per column, in item order, as the per-row scan chose before.
            let mut seen_cols = BTreeSet::new();
            let page_cols: Vec<(u32, f64, f64)> = items
                .iter()
                .filter(|&&(_, c, ..)| seen_cols.insert(c))
                .map(|&(_, c, x_off, _, cw, _)| (c, x_off, cw))
                .collect();
            let mut ry = grid_top;
            for &(tr, trh) in &visible_title_rows {
                // Draw corner intersection if both title rows & title cols are active.
                if show_title_cols {
                    let mut cx = m_left;
                    for &(tc, tcw) in &visible_title_cols {
                        if let Some(cell) = cells.get(&(tr, tc)) {
                            draw_cell(
                                canvas,
                                page,
                                [cx, ry - trh, tcw, trh],
                                cell,
                                styles,
                                None,
                                None,
                            )?;
                        }
                        cx += tcw;
                    }
                }
                // Draw title row cells aligned with columns present on this page.
                for &(c, x_off, cw) in &page_cols {
                    if let Some(cell) = cells.get(&(tr, c)) {
                        draw_cell(
                            canvas,
                            page,
                            [body_origin_x + x_off, ry - trh, cw, trh],
                            cell,
                            styles,
                            None,
                            None,
                        )?;
                    }
                }
                ry -= trh;
            }
        }

        // Paint repeated title columns along the rows visible on this page.
        if show_title_cols {
            let mut seen_rows = BTreeSet::new();
            for &(r, _, _, y_off, _, rh) in &items {
                if !seen_rows.insert(r) {
                    continue;
                }
                let mut cx = m_left;
                for &(tc, tcw) in &visible_title_cols {
                    if let Some(cell) = cells.get(&(r, tc)) {
                        draw_cell(
                            canvas,
                            page,
                            [cx, body_origin_top - y_off - rh, tcw, rh],
                            cell,
                            styles,
                            None,
                            None,
                        )?;
                    }
                    cx += tcw;
                }
            }
        }

        // Paint page body cells in row order; spilled text is deferred to a second pass per row
        // so neighbour fills and borders do not overdraw it.
        let mut page_merge_ev_idx = 0usize;
        let mut row_active_merges: BTreeMap<u32, u32> = BTreeMap::new();
        let mut deferred_spills: Vec<DeferredSpill> = Vec::new();
        let mut row_start = 0usize;
        while row_start < items.len() {
            let row_r = items[row_start].0;
            let mut row_end = row_start + 1;
            while row_end < items.len() && items[row_end].0 == row_r {
                row_end += 1;
            }
            while page_merge_ev_idx < merge_events.len() {
                let (ev_row, ev_kind, idx) = merge_events[page_merge_ev_idx];
                if ev_row < row_r || (ev_row == row_r && ev_kind == 0) {
                    let m = merges[idx];
                    if ev_kind == 0 {
                        row_active_merges.insert(m.c0, m.c1);
                    } else {
                        row_active_merges.remove(&m.c0);
                    }
                    page_merge_ev_idx += 1;
                } else {
                    break;
                }
            }
            deferred_spills.clear();
            for &(r, c, x_off, y_off, cw, rh) in &items[row_start..row_end] {
                if let Some(cell) = cells.get(&(r, c)) {
                    let x = body_origin_x + x_off;
                    let y = body_origin_top - y_off - rh;
                    let spill_ctx = SpillContext {
                        row: r,
                        col: c,
                        page_x: px,
                        is_merged: merge_by_origin.contains_key(&(r, c)),
                        cells,
                        col_map,
                        active_merges: &row_active_merges,
                        print_area: print_def.print_area,
                    };
                    draw_cell(
                        canvas,
                        page,
                        [x, y, cw, rh],
                        cell,
                        styles,
                        Some(&spill_ctx),
                        Some(&mut deferred_spills),
                    )?;
                }
            }
            for spill in &deferred_spills {
                paint_single_line_text(
                    canvas,
                    page,
                    spill.font_key,
                    spill.size,
                    spill.pos,
                    spill.color,
                    &spill.text,
                    spill.final_w,
                    spill.underline,
                    spill.strike,
                )?;
            }
            row_start = row_end;
        }
    }
    Ok(())
}

struct SpillContext<'a> {
    row: u32,
    col: u32,
    page_x: u32,
    is_merged: bool,
    cells: &'a BTreeMap<(u32, u32), CellData>,
    col_map: &'a AxisMap,
    active_merges: &'a BTreeMap<u32, u32>,
    print_area: Option<CellRange>,
}

struct DeferredSpill {
    font_key: FontKey,
    size: f64,
    pos: [f64; 2],
    color: Rgb,
    text: String,
    final_w: f64,
    underline: bool,
    strike: bool,
}

fn col_in_merge(active_merges: &BTreeMap<u32, u32>, c: u32) -> bool {
    active_merges
        .range(..=c)
        .next_back()
        .is_some_and(|(_, &c1)| c <= c1)
}

fn compute_spill_extra(ctx: &SpillContext<'_>, spill_right: bool, needed_extra: f64) -> f64 {
    let mut extra = 0.0_f64;
    for step in 1..=SPILL_CELLS_MAX {
        let Some(nc) = (if spill_right {
            ctx.col.checked_add(step as u32)
        } else {
            ctx.col.checked_sub(step as u32)
        }) else {
            break;
        };
        if let Some(area) = ctx.print_area
            && !area.contains(ctx.row, nc)
        {
            break;
        }
        let Some((npc, _, ncw)) = ctx.col_map.locate(nc) else {
            break;
        };
        if npc != ctx.page_x {
            break;
        }
        if col_in_merge(ctx.active_merges, nc) {
            break;
        }
        if ctx
            .cells
            .get(&(ctx.row, nc))
            .is_some_and(|c| !c.text.is_empty())
        {
            break;
        }
        extra += ncw;
        if extra >= needed_extra {
            break;
        }
    }
    extra
}

fn truncate_to_width<'a>(
    catalog: &FontCatalog<'_>,
    font_key: FontKey,
    text: &'a str,
    size: f64,
    max_w: f64,
) -> Result<&'a str> {
    let mut boundaries: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    boundaries.push(text.len());
    let mut lo = 0usize;
    let mut hi = boundaries.len() - 1;
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        let w = catalog.width(font_key, &text[..boundaries[mid]], size)?;
        if w <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    Ok(&text[..boundaries[lo]])
}

#[allow(clippy::too_many_arguments)]
fn paint_single_line_text(
    canvas: &mut Canvas<'_>,
    page: usize,
    font_key: FontKey,
    size: f64,
    [tx, ty]: [f64; 2],
    color: Rgb,
    text: &str,
    final_w: f64,
    underline: bool,
    strike: bool,
) -> Result<()> {
    if text.is_empty() {
        return Ok(());
    }
    canvas.text(page, font_key, size, [tx, ty], color, text)?;
    let rule_w = (size * 0.06).max(0.5);
    if underline {
        canvas.line(
            page,
            [tx, ty - size * 0.12],
            [tx + final_w, ty - size * 0.12],
            rule_w,
            color,
        )?;
    }
    if strike {
        canvas.line(
            page,
            [tx, ty + size * 0.30],
            [tx + final_w, ty + size * 0.30],
            rule_w,
            color,
        )?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn draw_cell(
    canvas: &mut Canvas<'_>,
    page: usize,
    rect: [f64; 4],
    cell: &CellData,
    styles: &SheetStyles,
    spill_ctx: Option<&SpillContext<'_>>,
    deferred_spills: Option<&mut Vec<DeferredSpill>>,
) -> Result<()> {
    let [x, y, w, h] = rect;
    let xf = styles.xf(cell.style_idx);

    // 1. Background fill
    if let Some(bg) = styles.fill(xf) {
        canvas.rect(page, rect, bg, true)?;
    }

    // 2. Borders (custom style borders, or light gray gridline fallback)
    let borders = styles.border(xf);
    if borders.any() {
        if let Some(e) = borders.top {
            canvas.line(page, [x, y + h], [x + w, y + h], e.width, e.color)?;
        }
        if let Some(e) = borders.bottom {
            canvas.line(page, [x, y], [x + w, y], e.width, e.color)?;
        }
        if let Some(e) = borders.left {
            canvas.line(page, [x, y], [x, y + h], e.width, e.color)?;
        }
        if let Some(e) = borders.right {
            canvas.line(page, [x + w, y], [x + w, y + h], e.width, e.color)?;
        }
    } else {
        canvas.rect(page, rect, GRID_COLOR, false)?;
    }

    if cell.text.is_empty() {
        return Ok(());
    }

    let font_def = styles.font(xf);
    let color = cell.color_override.unwrap_or(font_def.color);
    let align = xf.and_then(|x| x.h_align).unwrap_or(match cell.kind {
        CellKind::Number | CellKind::Date => Align::Right,
        CellKind::Bool | CellKind::Error => Align::Center,
        CellKind::String => Align::Left,
    });
    let v_align = xf.map_or(VAlign::Bottom, |x| x.v_align);
    let wrap_text = xf.is_some_and(|x| x.wrap_text);

    let pad_x = 3.0;
    let pad_y = 2.0;
    let inner_w = w - 2.0 * pad_x;
    let inner_h = h - 2.0 * pad_y;
    if inner_w < 2.0 || inner_h < 2.0 {
        return Err(Error::Unsupported("cell text overflow"));
    }

    if wrap_text {
        let style = RunStyle {
            family: font_def.family,
            size: font_def.size,
            bold: font_def.bold,
            italic: font_def.italic,
            underline: font_def.underline,
            strike: font_def.strike,
            color,
            highlight: None,
        };
        let lines = wrap_runs(
            &canvas.catalog,
            &[StyledRun {
                text: cell.text.clone(),
                style,
                field: None,
            }],
            font_def.size,
            inner_w,
            inner_w,
        )?;
        let line_h = font_def.size * 1.2;
        let total_h = lines.len() as f64 * line_h;
        if total_h > inner_h + 1.0 {
            return Err(Error::Unsupported("cell text overflow"));
        }
        let extra_v = (inner_h - total_h).max(0.0);
        let mut cursor_y = match v_align {
            VAlign::Top => y + h - pad_y,
            VAlign::Center => y + h - pad_y - extra_v * 0.5,
            VAlign::Bottom => y + h - pad_y - extra_v,
        };
        for line in &lines {
            let baseline = cursor_y - font_def.size;
            canvas.draw_wrapped_line(page, line, x + pad_x, baseline, inner_w, align)?;
            cursor_y -= line_h;
        }
        return Ok(());
    }

    // Single-line cell: newlines without wrapText still fail.
    if cell.text.contains('\n') {
        return Err(Error::Unsupported("cell text overflow"));
    }
    let font_key = canvas.catalog.resolve(
        font_def.family.as_deref(),
        font_def.bold,
        font_def.italic,
        &cell.text,
    )?;
    let base_size = font_def.size.min(inner_h.max(4.0));
    let width = canvas.catalog.width(font_key, &cell.text, base_size)?;

    let mut eff_x = x;
    let mut eff_inner_w = inner_w;
    let mut did_spill = false;
    if width > inner_w
        && cell.kind == CellKind::String
        && matches!(align, Align::Left | Align::Right)
        && let Some(ctx) = spill_ctx
        && !ctx.is_merged
    {
        let spill_right = align == Align::Left;
        let extra = compute_spill_extra(ctx, spill_right, width - inner_w);
        if extra > 0.0 {
            eff_inner_w += extra;
            if !spill_right {
                eff_x -= extra;
            }
            did_spill = true;
        }
    }

    let (size, drawn_text) = if width <= eff_inner_w {
        (base_size, cell.text.as_str())
    } else {
        let shrunk = base_size * eff_inner_w / width;
        if shrunk >= 4.0 {
            (shrunk, cell.text.as_str())
        } else {
            let trunc = truncate_to_width(&canvas.catalog, font_key, &cell.text, 4.0, eff_inner_w)?;
            (4.0, trunc)
        }
    };
    let final_w = canvas.catalog.width(font_key, drawn_text, size)?;
    let tx = match align {
        Align::Left | Align::Justify => eff_x + pad_x,
        Align::Center => eff_x + pad_x + ((eff_inner_w - final_w) * 0.5).max(0.0),
        Align::Right => eff_x + pad_x + (eff_inner_w - final_w).max(0.0),
    };
    let ty = match v_align {
        VAlign::Top => y + h - pad_y - size,
        VAlign::Center => y + (h - size) * 0.5 + size * 0.15,
        VAlign::Bottom => y + 5.0_f64.min((h - size) * 0.5 + 1.0).max(1.5),
    };

    if did_spill && let Some(spills) = deferred_spills {
        spills.push(DeferredSpill {
            font_key,
            size,
            pos: [tx, ty],
            color,
            text: drawn_text.to_owned(),
            final_w,
            underline: font_def.underline,
            strike: font_def.strike,
        });
    } else {
        paint_single_line_text(
            canvas,
            page,
            font_key,
            size,
            [tx, ty],
            color,
            drawn_text,
            final_w,
            font_def.underline,
            font_def.strike,
        )?;
    }
    Ok(())
}
