//! `WordprocessingML` styles (`styles.xml`) with inheritance cycle checks, and lists (`numbering.xml`).
use crate::color::{BLACK, Rgb, parse_hex_rgb, word_highlight};
use crate::text::{Align, RunStyle};
use crate::xml::Node;
use crate::{Error, Result, invalid};
use std::collections::{BTreeMap, BTreeSet};

/// Line-height rule from `w:spacing`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum LineRule {
    Auto(f64),    // multiplier of font size (default 14/11 ≈ 1.2727)
    Exact(f64),   // exact line step in points
    AtLeast(f64), // minimum line step in points
}

impl Default for LineRule {
    fn default() -> Self {
        Self::Auto(14.0 / 11.0)
    }
}

/// Optional border side.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct BorderSide {
    pub width: f64,
    pub color: Rgb,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Borders {
    pub top: Option<BorderSide>,
    pub bottom: Option<BorderSide>,
    pub left: Option<BorderSide>,
    pub right: Option<BorderSide>,
    pub inside_h: Option<BorderSide>,
    pub inside_v: Option<BorderSide>,
}

/// Partial run properties merged according to OOXML style precedence.
#[derive(Clone, Debug, Default)]
pub(crate) struct RunProps {
    pub family: Option<String>,
    pub size: Option<f64>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub strike: Option<bool>,
    pub color: Option<Rgb>,
    pub highlight: Option<Rgb>,
}

impl RunProps {
    pub(crate) fn merge(&mut self, other: &Self) {
        if other.family.is_some() {
            self.family.clone_from(&other.family);
        }
        if other.size.is_some() {
            self.size = other.size;
        }
        if other.bold.is_some() {
            self.bold = other.bold;
        }
        if other.italic.is_some() {
            self.italic = other.italic;
        }
        if other.underline.is_some() {
            self.underline = other.underline;
        }
        if other.strike.is_some() {
            self.strike = other.strike;
        }
        if other.color.is_some() {
            self.color = other.color;
        }
        if other.highlight.is_some() {
            self.highlight = other.highlight;
        }
    }

    pub(crate) fn resolve(&self) -> RunStyle {
        RunStyle {
            family: self.family.clone(),
            size: self.size.unwrap_or(11.0),
            bold: self.bold.unwrap_or(false),
            italic: self.italic.unwrap_or(false),
            underline: self.underline.unwrap_or(false),
            strike: self.strike.unwrap_or(false),
            color: self.color.unwrap_or(BLACK),
            highlight: self.highlight,
        }
    }
}

/// Partial paragraph properties merged according to OOXML style precedence.
#[derive(Clone, Debug, Default)]
pub(crate) struct ParaProps {
    pub align: Option<Align>,
    pub space_before: Option<f64>,
    pub space_after: Option<f64>,
    pub line_rule: Option<LineRule>,
    pub indent_left: Option<f64>,
    pub indent_right: Option<f64>,
    pub indent_first: Option<f64>, // positive = first-line indent, negative = hanging
    pub page_break_before: Option<bool>,
    pub keep_lines: Option<bool>,
    pub keep_next: Option<bool>,
    pub shading: Option<Rgb>,
    pub borders: Option<Borders>,
    pub num_id: Option<u32>,
    pub num_ilvl: Option<u8>,
}

impl ParaProps {
    pub(crate) fn merge(&mut self, other: &Self) {
        if other.align.is_some() {
            self.align = other.align;
        }
        if other.space_before.is_some() {
            self.space_before = other.space_before;
        }
        if other.space_after.is_some() {
            self.space_after = other.space_after;
        }
        if other.line_rule.is_some() {
            self.line_rule = other.line_rule;
        }
        if other.indent_left.is_some() {
            self.indent_left = other.indent_left;
        }
        if other.indent_right.is_some() {
            self.indent_right = other.indent_right;
        }
        if other.indent_first.is_some() {
            self.indent_first = other.indent_first;
        }
        if other.page_break_before.is_some() {
            self.page_break_before = other.page_break_before;
        }
        if other.keep_lines.is_some() {
            self.keep_lines = other.keep_lines;
        }
        if other.keep_next.is_some() {
            self.keep_next = other.keep_next;
        }
        if other.shading.is_some() {
            self.shading = other.shading;
        }
        if other.borders.is_some() {
            self.borders = other.borders;
        }
        if other.num_id.is_some() {
            self.num_id = other.num_id;
        }
        if other.num_ilvl.is_some() {
            self.num_ilvl = other.num_ilvl;
        }
    }

    pub(crate) fn resolve(&self) -> ResolvedPara {
        ResolvedPara {
            align: self.align.unwrap_or(Align::Left),
            space_before: self.space_before.unwrap_or(0.0),
            space_after: self.space_after.unwrap_or(5.0),
            line_rule: self.line_rule.unwrap_or_default(),
            indent_left: self.indent_left.unwrap_or(0.0),
            indent_right: self.indent_right.unwrap_or(0.0),
            indent_first: self.indent_first.unwrap_or(0.0),
            page_break_before: self.page_break_before.unwrap_or(false),
            keep_lines: self.keep_lines.unwrap_or(false),
            shading: self.shading,
            borders: self.borders.unwrap_or_default(),
        }
    }
}

/// Resolved paragraph layout properties.
#[derive(Clone, Debug)]
pub(crate) struct ResolvedPara {
    pub align: Align,
    pub space_before: f64,
    pub space_after: f64,
    pub line_rule: LineRule,
    pub indent_left: f64,
    pub indent_right: f64,
    pub indent_first: f64,
    pub page_break_before: bool,
    pub keep_lines: bool,
    pub shading: Option<Rgb>,
    pub borders: Borders,
}

impl ResolvedPara {
    pub(crate) fn line_step(&self, font_size: f64) -> f64 {
        match self.line_rule {
            LineRule::Auto(mult) => (font_size * mult).max(font_size * 1.05),
            LineRule::Exact(pt) => pt.max(1.0),
            LineRule::AtLeast(pt) => pt.max(font_size * 1.15),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StyleKind {
    Paragraph,
    Character,
    Table,
    Other,
}

#[derive(Clone, Debug)]
struct StyleDef {
    kind: StyleKind,
    based_on: Option<String>,
    p_pr: ParaProps,
    r_pr: RunProps,
    tbl_borders: Option<Borders>,
    tbl_cell_margins: Option<[f64; 4]>, // top, right, bottom, left
}

/// Parsed Word stylesheet (`word/styles.xml`).
#[derive(Clone, Debug, Default)]
pub(crate) struct StyleSheet {
    default_r_pr: RunProps,
    default_p_pr: ParaProps,
    default_para_style: Option<String>,
    default_tbl_style: Option<String>,
    styles: BTreeMap<String, StyleDef>,
    max_depth: u8,
}

impl StyleSheet {
    pub(crate) fn empty(max_depth: u8) -> Self {
        Self {
            max_depth,
            ..Self::default()
        }
    }

    pub(crate) fn parse(root: &Node, max_depth: u8) -> Result<Self> {
        let mut sheet = Self::empty(max_depth);
        if let Some(defaults) = root.child("docDefaults") {
            if let Some(r_pr) = defaults.child("rPrDefault").and_then(|n| n.child("rPr")) {
                sheet.default_r_pr = parse_r_pr(r_pr)?;
            }
            if let Some(p_pr) = defaults.child("pPrDefault").and_then(|n| n.child("pPr")) {
                sheet.default_p_pr = parse_p_pr(p_pr)?;
            }
        }
        for style in root.named("style") {
            let Some(id) = style.local_attr("styleId") else {
                return Err(invalid());
            };
            let kind = match style.local_attr("type").unwrap_or("paragraph") {
                "paragraph" => StyleKind::Paragraph,
                "character" => StyleKind::Character,
                "table" => StyleKind::Table,
                _ => StyleKind::Other,
            };
            let is_default = style.local_boolean("default", false)?;
            if is_default {
                match kind {
                    StyleKind::Paragraph => sheet.default_para_style = Some(id.to_owned()),
                    StyleKind::Table => sheet.default_tbl_style = Some(id.to_owned()),
                    _ => (),
                }
            }
            let based_on = style
                .child("basedOn")
                .and_then(|b| b.local_attr("val"))
                .map(str::to_owned);
            let p_pr = match style.child("pPr") {
                Some(n) => parse_p_pr(n)?,
                None => ParaProps::default(),
            };
            let r_pr = match style.child("rPr") {
                Some(n) => parse_r_pr(n)?,
                None => RunProps::default(),
            };
            let tbl_borders = style
                .child("tblPr")
                .and_then(|t| t.child("tblBorders"))
                .map(parse_borders)
                .transpose()?;
            let tbl_cell_margins = style
                .child("tblPr")
                .and_then(|t| t.child("tblCellMar"))
                .map(parse_cell_margins)
                .transpose()?;
            sheet.styles.insert(
                id.to_owned(),
                StyleDef {
                    kind,
                    based_on,
                    p_pr,
                    r_pr,
                    tbl_borders,
                    tbl_cell_margins,
                },
            );
        }
        // Validate every style's inheritance chain upfront so cycles always fail.
        for id in sheet.styles.keys() {
            sheet.chain(id)?;
        }
        Ok(sheet)
    }

    /// Returns style IDs from root ancestor down to `id`, rejecting cycles and excessive depth.
    fn chain<'a>(&'a self, id: &'a str) -> Result<Vec<&'a StyleDef>> {
        let mut chain = Vec::new();
        let mut visited = BTreeSet::new();
        let mut cur = id;
        loop {
            if !visited.insert(cur) {
                return Err(Error::Invalid("style inheritance cycle".into()));
            }
            if chain.len() >= usize::from(self.max_depth.max(1)) {
                return Err(Error::Limit("style inheritance depth"));
            }
            let Some(def) = self.styles.get(cur) else {
                break;
            };
            chain.push(def);
            match def.based_on.as_deref() {
                Some(parent) => cur = parent,
                None => break,
            }
        }
        chain.reverse();
        Ok(chain)
    }

    /// Resolves paragraph properties and base run properties for a paragraph.
    pub(crate) fn resolve_paragraph(
        &self,
        p_style: Option<&str>,
        direct_p_pr: &ParaProps,
        table_style: Option<&str>,
        in_table: bool,
        numbering: &Numbering,
    ) -> Result<(ParaProps, RunProps)> {
        let mut p_pr = self.default_p_pr.clone();
        let mut r_pr = self.default_r_pr.clone();

        // 1. Default paragraph style
        if let Some(def_id) = self.default_para_style.as_deref() {
            for def in self.chain(def_id)? {
                if def.kind == StyleKind::Paragraph {
                    p_pr.merge(&def.p_pr);
                    r_pr.merge(&def.r_pr);
                }
            }
        }

        // 2. Table style (only when inside a table)
        let effective_tbl_style = if in_table {
            table_style.or(self.default_tbl_style.as_deref())
        } else {
            None
        };
        if let Some(tbl_id) = effective_tbl_style {
            for def in self.chain(tbl_id)? {
                if def.kind == StyleKind::Table {
                    p_pr.merge(&def.p_pr);
                    r_pr.merge(&def.r_pr);
                }
            }
        }

        // 3. Explicit paragraph style
        if let Some(style_id) = p_style {
            for def in self.chain(style_id)? {
                if def.kind == StyleKind::Paragraph {
                    p_pr.merge(&def.p_pr);
                    r_pr.merge(&def.r_pr);
                }
            }
        }

        // 4. Numbering level properties (if paragraph or its style references a list)
        let num_id = direct_p_pr.num_id.or(p_pr.num_id);
        let num_ilvl = direct_p_pr.num_ilvl.or(p_pr.num_ilvl).unwrap_or(0);
        if let Some(nid) = num_id
            && let Some(lvl) = numbering.level(nid, num_ilvl)
        {
            p_pr.merge(&lvl.p_pr);
            r_pr.merge(&lvl.r_pr);
        }

        // 5. Direct paragraph properties
        p_pr.merge(direct_p_pr);

        Ok((p_pr, r_pr))
    }

    /// Resolves character style + direct run properties on top of paragraph base run properties.
    pub(crate) fn resolve_run(
        &self,
        para_r_pr: &RunProps,
        r_style: Option<&str>,
        direct_r_pr: &RunProps,
    ) -> Result<RunStyle> {
        let mut r_pr = para_r_pr.clone();
        if let Some(style_id) = r_style {
            for def in self.chain(style_id)? {
                if def.kind == StyleKind::Character {
                    r_pr.merge(&def.r_pr);
                }
            }
        }
        r_pr.merge(direct_r_pr);
        Ok(r_pr.resolve())
    }

    /// Resolves table-level borders and default cell margins from a table style.
    pub(crate) fn resolve_table_style(
        &self,
        style_id: Option<&str>,
    ) -> Result<(Borders, Option<[f64; 4]>)> {
        let mut borders = Borders::default();
        let mut margins = None;
        if let Some(id) = style_id.or(self.default_tbl_style.as_deref()) {
            for def in self.chain(id)? {
                if def.kind == StyleKind::Table {
                    if let Some(b) = def.tbl_borders {
                        merge_borders(&mut borders, b);
                    }
                    if def.tbl_cell_margins.is_some() {
                        margins = def.tbl_cell_margins;
                    }
                }
            }
        }
        Ok((borders, margins))
    }
}

pub(crate) fn merge_borders(dst: &mut Borders, src: Borders) {
    if src.top.is_some() {
        dst.top = src.top;
    }
    if src.bottom.is_some() {
        dst.bottom = src.bottom;
    }
    if src.left.is_some() {
        dst.left = src.left;
    }
    if src.right.is_some() {
        dst.right = src.right;
    }
    if src.inside_h.is_some() {
        dst.inside_h = src.inside_h;
    }
    if src.inside_v.is_some() {
        dst.inside_v = src.inside_v;
    }
}

/// Parses twips (`dxa`) into points (`val / 20.0`).
pub(crate) fn twips_i64(raw: &str) -> Result<f64> {
    let v = raw.trim().parse::<i64>().map_err(|_| invalid())?;
    let pt = v as f64 / 20.0;
    if !pt.is_finite() || pt.abs() > 14400.0 {
        return Err(Error::Limit("Word dimension"));
    }
    Ok(pt)
}

pub(crate) fn twips_u64(raw: &str) -> Result<f64> {
    let v = raw.trim().parse::<u64>().map_err(|_| invalid())?;
    let pt = v as f64 / 20.0;
    if !pt.is_finite() || pt > 14400.0 {
        return Err(Error::Limit("Word dimension"));
    }
    Ok(pt)
}

/// Parses a Word toggle element (`w:b`, `w:i`, `w:strike`, `w:pageBreakBefore`, etc.).
/// An empty element `<w:b/>` means `true`; `<w:b w:val="0"/>` or `"false"` means `false`.
pub(crate) fn toggle(node: &Node) -> Result<bool> {
    match node.local_token("val") {
        None | Some("1" | "true" | "on") => Ok(true),
        Some("0" | "false" | "off") => Ok(false),
        Some(_) => Err(invalid()),
    }
}

pub(crate) fn parse_r_pr(node: &Node) -> Result<RunProps> {
    let mut props = RunProps::default();
    for child in &node.children {
        match child.name.as_str() {
            "rFonts" => {
                if let Some(f) = child
                    .local_attr("ascii")
                    .or_else(|| child.local_attr("hAnsi"))
                    .or_else(|| child.local_attr("cs"))
                    .filter(|s| !s.is_empty())
                {
                    props.family = Some(f.to_owned());
                }
            }
            "sz" => {
                if let Some(raw) = child.local_attr("val") {
                    let hp = raw.trim().parse::<u32>().map_err(|_| invalid())?;
                    let pt = f64::from(hp) / 2.0;
                    if !(1.0..=400.0).contains(&pt) {
                        return Err(Error::Limit("Word font size"));
                    }
                    props.size = Some(pt);
                }
            }
            "b" => props.bold = Some(toggle(child)?),
            "i" => props.italic = Some(toggle(child)?),
            "u" => {
                let val = child.local_token("val").unwrap_or("single");
                props.underline = Some(val != "none");
            }
            "strike" | "dstrike" => props.strike = Some(toggle(child)?),
            "color" => {
                if let Some(val) = child.local_token("val") {
                    if val.eq_ignore_ascii_case("auto") {
                        props.color = Some(BLACK);
                    } else if let Some(rgb) = parse_hex_rgb(val) {
                        props.color = Some(rgb);
                    }
                }
            }
            "highlight" => {
                if let Some(val) = child.local_token("val")
                    && val != "none"
                    && let Some(rgb) = word_highlight(val)
                {
                    props.highlight = Some(rgb);
                }
            }
            "shd" => {
                if props.highlight.is_none()
                    && let Some(fill) = child.local_token("fill")
                    && !fill.eq_ignore_ascii_case("auto")
                    && let Some(rgb) = parse_hex_rgb(fill)
                {
                    props.highlight = Some(rgb);
                }
            }
            _ => (),
        }
    }
    Ok(props)
}

pub(crate) fn parse_p_pr(node: &Node) -> Result<ParaProps> {
    let mut props = ParaProps::default();
    for child in &node.children {
        match child.name.as_str() {
            "jc" => {
                if let Some(val) = child.local_token("val") {
                    props.align = Some(match val {
                        "center" => Align::Center,
                        "right" | "end" => Align::Right,
                        "both" | "distribute" => Align::Justify,
                        _ => Align::Left,
                    });
                }
            }
            "spacing" => {
                if let Some(before) = child.local_attr("before") {
                    props.space_before = Some(twips_u64(before)?);
                }
                if let Some(after) = child.local_attr("after") {
                    props.space_after = Some(twips_u64(after)?);
                }
                if let Some(line_raw) = child.local_attr("line") {
                    let line_val = line_raw.trim().parse::<u32>().map_err(|_| invalid())?;
                    let rule = match child.local_token("lineRule").unwrap_or("auto") {
                        "exact" => LineRule::Exact((f64::from(line_val) / 20.0).max(1.0)),
                        "atLeast" => LineRule::AtLeast(f64::from(line_val) / 20.0),
                        _ => LineRule::Auto((f64::from(line_val) / 240.0).clamp(0.5, 10.0)),
                    };
                    props.line_rule = Some(rule);
                }
            }
            "ind" => {
                if let Some(l) = child
                    .local_attr("left")
                    .or_else(|| child.local_attr("start"))
                {
                    props.indent_left = Some(twips_i64(l)?.max(0.0));
                }
                if let Some(r) = child
                    .local_attr("right")
                    .or_else(|| child.local_attr("end"))
                {
                    props.indent_right = Some(twips_i64(r)?.max(0.0));
                }
                if let Some(fl) = child.local_attr("firstLine") {
                    props.indent_first = Some(twips_u64(fl)?);
                } else if let Some(h) = child.local_attr("hanging") {
                    props.indent_first = Some(-twips_u64(h)?);
                }
            }
            "pageBreakBefore" => props.page_break_before = Some(toggle(child)?),
            "keepLines" => props.keep_lines = Some(toggle(child)?),
            "keepNext" => props.keep_next = Some(toggle(child)?),
            "shd" => {
                if let Some(fill) = child.local_token("fill")
                    && !fill.eq_ignore_ascii_case("auto")
                    && let Some(rgb) = parse_hex_rgb(fill)
                {
                    props.shading = Some(rgb);
                }
            }
            "pBdr" => props.borders = Some(parse_borders(child)?),
            "numPr" => {
                if let Some(nid) = child
                    .child("numId")
                    .and_then(|n| n.local_attr("val"))
                    .and_then(|v| v.trim().parse::<u32>().ok())
                {
                    props.num_id = Some(nid);
                }
                if let Some(ilvl) = child
                    .child("ilvl")
                    .and_then(|n| n.local_attr("val"))
                    .and_then(|v| v.trim().parse::<u8>().ok())
                {
                    props.num_ilvl = Some(ilvl.min(8));
                }
            }
            _ => (),
        }
    }
    Ok(props)
}

pub(crate) fn parse_borders(node: &Node) -> Result<Borders> {
    let mut b = Borders::default();
    for child in &node.children {
        let side = parse_border_side(child)?;
        match child.name.as_str() {
            "top" => b.top = side,
            "bottom" => b.bottom = side,
            "left" | "start" => b.left = side,
            "right" | "end" => b.right = side,
            "insideH" => b.inside_h = side,
            "insideV" => b.inside_v = side,
            _ => (),
        }
    }
    Ok(b)
}

fn parse_border_side(node: &Node) -> Result<Option<BorderSide>> {
    let style = node.local_token("val").unwrap_or("none");
    if matches!(style, "none" | "nil") {
        return Ok(None);
    }
    let width = match node.local_attr("sz") {
        Some(raw) => {
            let eighths = raw.trim().parse::<u32>().map_err(|_| invalid())?;
            (f64::from(eighths) / 8.0).clamp(0.25, 24.0)
        }
        None => 0.5,
    };
    let color = node
        .local_token("color")
        .filter(|c| !c.eq_ignore_ascii_case("auto"))
        .and_then(parse_hex_rgb)
        .unwrap_or(BLACK);
    Ok(Some(BorderSide { width, color }))
}

/// Parses `w:tblCellMar` or `w:tcMar` as `[top, right, bottom, left]` in points.
pub(crate) fn parse_cell_margins(node: &Node) -> Result<[f64; 4]> {
    let mut m = [2.0, 5.4, 2.0, 5.4]; // Word defaults (~108 twips = 5.4 pt L/R)
    for child in &node.children {
        if let Some(w) = child.local_attr("w") {
            let pt = twips_u64(w)?;
            match child.name.as_str() {
                "top" => m[0] = pt,
                "right" | "end" => m[1] = pt,
                "bottom" => m[2] = pt,
                "left" | "start" => m[3] = pt,
                _ => (),
            }
        }
    }
    Ok(m)
}

/// One level definition inside `w:abstractNum`.
#[derive(Clone, Debug)]
pub(crate) struct ListLevel {
    pub start: u32,
    pub num_fmt: String,
    pub lvl_text: String,
    pub p_pr: ParaProps,
    pub r_pr: RunProps,
}

#[derive(Clone, Debug)]
struct AbstractNum {
    levels: BTreeMap<u8, ListLevel>,
}

#[derive(Clone, Debug)]
struct NumDef {
    abstract_id: u32,
    start_overrides: BTreeMap<u8, u32>,
}

/// Parsed Word numbering definitions (`word/numbering.xml`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Numbering {
    abstracts: BTreeMap<u32, AbstractNum>,
    nums: BTreeMap<u32, NumDef>,
    counters: BTreeMap<(u32, u8), u32>,
}

impl Numbering {
    pub(crate) fn parse(root: &Node) -> Result<Self> {
        let mut out = Self::default();
        for abs in root.named("abstractNum") {
            let id = abs
                .local_attr("abstractNumId")
                .ok_or_else(invalid)?
                .trim()
                .parse::<u32>()
                .map_err(|_| invalid())?;
            let mut levels = BTreeMap::new();
            for lvl in abs.named("lvl") {
                let ilvl = lvl
                    .local_attr("ilvl")
                    .ok_or_else(invalid)?
                    .trim()
                    .parse::<u8>()
                    .map_err(|_| invalid())?;
                if ilvl > 8 {
                    continue;
                }
                let start = lvl
                    .child("start")
                    .and_then(|s| s.local_attr("val"))
                    .and_then(|v| v.trim().parse::<u32>().ok())
                    .unwrap_or(1);
                let num_fmt = lvl
                    .child("numFmt")
                    .and_then(|s| s.local_token("val"))
                    .unwrap_or("decimal")
                    .to_owned();
                let lvl_text = lvl
                    .child("lvlText")
                    .and_then(|s| s.local_attr("val"))
                    .unwrap_or("%1.")
                    .to_owned();
                let p_pr = match lvl.child("pPr") {
                    Some(n) => parse_p_pr(n)?,
                    None => ParaProps::default(),
                };
                let r_pr = match lvl.child("rPr") {
                    Some(n) => parse_r_pr(n)?,
                    None => RunProps::default(),
                };
                levels.insert(
                    ilvl,
                    ListLevel {
                        start,
                        num_fmt,
                        lvl_text,
                        p_pr,
                        r_pr,
                    },
                );
            }
            out.abstracts.insert(id, AbstractNum { levels });
        }
        for num in root.named("num") {
            let num_id = num
                .local_attr("numId")
                .ok_or_else(invalid)?
                .trim()
                .parse::<u32>()
                .map_err(|_| invalid())?;
            let abstract_id = num
                .child("abstractNumId")
                .and_then(|a| a.local_attr("val"))
                .ok_or_else(invalid)?
                .trim()
                .parse::<u32>()
                .map_err(|_| invalid())?;
            let mut start_overrides = BTreeMap::new();
            for ov in num.named("lvlOverride") {
                if let Some(ilvl) = ov
                    .local_attr("ilvl")
                    .and_then(|v| v.trim().parse::<u8>().ok())
                    && let Some(start) = ov
                        .child("startOverride")
                        .and_then(|s| s.local_attr("val"))
                        .and_then(|v| v.trim().parse::<u32>().ok())
                {
                    start_overrides.insert(ilvl, start);
                }
            }
            out.nums.insert(
                num_id,
                NumDef {
                    abstract_id,
                    start_overrides,
                },
            );
        }
        Ok(out)
    }

    pub(crate) fn level(&self, num_id: u32, ilvl: u8) -> Option<&ListLevel> {
        let num = self.nums.get(&num_id)?;
        let abs = self.abstracts.get(&num.abstract_id)?;
        abs.levels.get(&ilvl)
    }

    /// Advances the list counter for `(num_id, ilvl)` and formats the rendered marker text.
    pub(crate) fn next_marker(&mut self, num_id: u32, ilvl: u8) -> Option<String> {
        if num_id == 0 {
            return None;
        }
        let num = self.nums.get(&num_id)?.clone();
        let abs = self.abstracts.get(&num.abstract_id)?.clone();
        let lvl = abs.levels.get(&ilvl)?;
        if lvl.num_fmt == "none" {
            return None;
        }

        // Advance this level's counter and reset deeper levels.
        let start = num.start_overrides.get(&ilvl).copied().unwrap_or(lvl.start);
        let entry = self.counters.entry((num_id, ilvl));
        match entry {
            std::collections::btree_map::Entry::Vacant(v) => {
                v.insert(start);
            }
            std::collections::btree_map::Entry::Occupied(mut o) => {
                *o.get_mut() = o.get().saturating_add(1);
            }
        }
        for deeper in (ilvl + 1)..=8 {
            self.counters.remove(&(num_id, deeper));
        }

        if lvl.num_fmt == "bullet" {
            let bullet = normalize_bullet(&lvl.lvl_text);
            return Some(format!("{bullet} "));
        }

        // Expand %1..%9 placeholders in `lvl_text`.
        let mut out = String::new();
        let mut chars = lvl.lvl_text.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '%'
                && let Some(&digit) = chars.peek()
                && ('1'..='9').contains(&digit)
            {
                chars.next();
                let ref_lvl = (digit as u8) - b'1';
                let val = self
                    .counters
                    .get(&(num_id, ref_lvl))
                    .copied()
                    .or_else(|| abs.levels.get(&ref_lvl).map(|l| l.start))
                    .unwrap_or(1);
                let fmt = abs
                    .levels
                    .get(&ref_lvl)
                    .map_or(lvl.num_fmt.as_str(), |l| l.num_fmt.as_str());
                out.push_str(&format_counter(val, fmt));
            } else {
                out.push(ch);
            }
        }
        out.push(' ');
        Some(out)
    }
}

fn normalize_bullet(raw: &str) -> &str {
    match raw {
        "" | "\u{F0B7}" | "\u{2022}" | "\u{F0A7}" => "•",
        "\u{F0D8}" | "\u{25AA}" | "\u{25CF}" | "o" => "-",
        other
            if other
                .chars()
                .all(|c| !('\u{E000}'..='\u{F8FF}').contains(&c)) =>
        {
            other
        }
        _ => "•",
    }
}

fn format_counter(n: u32, fmt: &str) -> String {
    match fmt {
        "lowerLetter" => format_alpha(n, false),
        "upperLetter" => format_alpha(n, true),
        "lowerRoman" => format_roman(n).to_ascii_lowercase(),
        "upperRoman" => format_roman(n),
        _ => n.to_string(),
    }
}

fn format_alpha(n: u32, upper: bool) -> String {
    if n == 0 {
        return "0".to_owned();
    }
    let idx = ((n - 1) % 26) as u8;
    let repeat = ((n - 1) / 26 + 1).min(8) as usize;
    let ch = char::from(if upper { b'A' } else { b'a' } + idx);
    std::iter::repeat_n(ch, repeat).collect()
}

fn format_roman(mut n: u32) -> String {
    const MAP: [(u32, &str); 13] = [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    if n == 0 || n >= 4000 {
        return n.to_string();
    }
    let mut out = String::new();
    for (val, sym) in MAP {
        while n >= val {
            out.push_str(sym);
            n -= val;
        }
    }
    out
}
