//! `WordprocessingML` (DOCX) conversion: sections, styles, lists, spacing, tables,
//! headers, footers, inline images, and multi-page pagination.
mod styles;
mod table;

use crate::image::CropRect;
use crate::text::{Align, Canvas, FieldKind, FontKey, RunStyle, StyledRun, WrappedLine, wrap_runs};
use crate::xml::Node;
use crate::{Error, Package, Relations, Result, XmlPolicy, invalid};
use styles::{
    Borders, Numbering, ParaProps, ResolvedPara, RunProps, StyleSheet, parse_p_pr, parse_r_pr,
    toggle, twips_u64,
};

const MAX_INLINE_IMAGES: usize = 512;
const MAX_FIELD_INSTR_BYTES: usize = 1024;
const MAX_FIELD_NESTING: usize = 64;

/// Page geometry and header/footer bindings for one DOCX section.
#[derive(Clone, Debug)]
struct Section {
    width: f64,
    height: f64,
    margin_top: f64,
    margin_bottom: f64,
    margin_left: f64,
    margin_right: f64,
    header_dist: f64,
    footer_dist: f64,
    title_pg: bool,
    page_num_start: Option<u32>,
    header_default: Option<String>,
    header_first: Option<String>,
    header_even: Option<String>,
    footer_default: Option<String>,
    footer_first: Option<String>,
    footer_even: Option<String>,
}

impl Default for Section {
    fn default() -> Self {
        Self {
            width: 612.0,
            height: 792.0,
            margin_top: 54.0,
            margin_bottom: 54.0,
            margin_left: 54.0,
            margin_right: 54.0,
            header_dist: 36.0,
            footer_dist: 36.0,
            title_pg: false,
            page_num_start: None,
            header_default: None,
            header_first: None,
            header_even: None,
            footer_default: None,
            footer_first: None,
            footer_even: None,
        }
    }
}

/// Page and margin dimensions of one DOCX section.
#[derive(Clone, Copy, Debug)]
pub(super) struct SectionGeometry {
    pub width: f64,
    pub height: f64,
    pub margin_top: f64,
    pub margin_bottom: f64,
    pub margin_left: f64,
    pub margin_right: f64,
}

impl SectionGeometry {
    fn body_width(self) -> f64 {
        self.width - self.margin_left - self.margin_right
    }

    fn body_top(self) -> f64 {
        self.height - self.margin_top
    }

    fn body_bottom(self) -> f64 {
        self.margin_bottom
    }

    fn body_height(self) -> f64 {
        self.body_top() - self.body_bottom()
    }
}

impl Section {
    fn geometry(&self) -> SectionGeometry {
        SectionGeometry {
            width: self.width,
            height: self.height,
            margin_top: self.margin_top,
            margin_bottom: self.margin_bottom,
            margin_left: self.margin_left,
            margin_right: self.margin_right,
        }
    }

    fn body_width(&self) -> f64 {
        self.width - self.margin_left - self.margin_right
    }

    fn body_top(&self) -> f64 {
        self.height - self.margin_top
    }

    fn body_bottom(&self) -> f64 {
        self.margin_bottom
    }

    fn body_height(&self) -> f64 {
        self.body_top() - self.body_bottom()
    }
}

fn parse_section(sect_pr: &Node, rels: &Relations) -> Result<Section> {
    let mut s = Section::default();
    if let Some(pg_sz) = sect_pr.child("pgSz") {
        if let Some(w) = pg_sz.local_attr("w") {
            s.width = twips_u64(w)?;
        }
        if let Some(h) = pg_sz.local_attr("h") {
            s.height = twips_u64(h)?;
        }
    }
    if let Some(pg_mar) = sect_pr.child("pgMar") {
        if let Some(v) = pg_mar.local_attr("top") {
            s.margin_top = twips_u64(v)?;
        }
        if let Some(v) = pg_mar.local_attr("bottom") {
            s.margin_bottom = twips_u64(v)?;
        }
        if let Some(v) = pg_mar.local_attr("left") {
            s.margin_left = twips_u64(v)?;
        }
        if let Some(v) = pg_mar.local_attr("right") {
            s.margin_right = twips_u64(v)?;
        }
        if let Some(v) = pg_mar.local_attr("header") {
            s.header_dist = twips_u64(v)?;
        }
        if let Some(v) = pg_mar.local_attr("footer") {
            s.footer_dist = twips_u64(v)?;
        }
    }
    if let Some(tp) = sect_pr.child("titlePg") {
        s.title_pg = toggle(tp)?;
    }
    if let Some(pg_num) = sect_pr.child("pgNumType")
        && let Some(raw) = pg_num.local_attr("start")
    {
        s.page_num_start = Some(raw.trim().parse::<u32>().map_err(|_| invalid())?);
    }
    if !(36.0..=14400.0).contains(&s.width) || !(36.0..=14400.0).contains(&s.height) {
        return Err(Error::Invalid("section page size".into()));
    }
    if s.body_width() < 18.0 || s.body_height() < 18.0 {
        return Err(Error::Invalid("section margins exceed page size".into()));
    }
    for href in sect_pr.named("headerReference") {
        let rid = href.relation()?;
        let target = rels.target(rid)?.to_owned();
        match href.local_token("type").unwrap_or("default") {
            "first" => s.header_first = Some(target),
            "even" => s.header_even = Some(target),
            _ => s.header_default = Some(target),
        }
    }
    for fref in sect_pr.named("footerReference") {
        let rid = fref.relation()?;
        let target = rels.target(rid)?.to_owned();
        match fref.local_token("type").unwrap_or("default") {
            "first" => s.footer_first = Some(target),
            "even" => s.footer_even = Some(target),
            _ => s.footer_default = Some(target),
        }
    }
    Ok(s)
}

/// Loaded header or footer XML plus its local relationships and cached measurement.
struct HeaderFooterPart {
    root: Node,
    rels: Relations,
    measured: Option<(Vec<MeasuredPara>, f64)>,
}

struct LoadedSection {
    spec: Section,
    header_default: Option<HeaderFooterPart>,
    header_first: Option<HeaderFooterPart>,
    header_even: Option<HeaderFooterPart>,
    footer_default: Option<HeaderFooterPart>,
    footer_first: Option<HeaderFooterPart>,
    footer_even: Option<HeaderFooterPart>,
}

impl LoadedSection {
    fn load(spec: Section, pkg: &mut Package<'_>) -> Result<Self> {
        let mut load_part =
            |opt: &Option<String>, root_tag: &str| -> Result<Option<HeaderFooterPart>> {
                let Some(path) = opt.as_deref() else {
                    return Ok(None);
                };
                let root = pkg.xml_with_policy(path, root_tag, XmlPolicy::Word)?;
                let rels = pkg.relations_optional(path)?;
                Ok(Some(HeaderFooterPart {
                    root,
                    rels,
                    measured: None,
                }))
            };
        let header_default = load_part(&spec.header_default, "hdr")?;
        let header_first = load_part(&spec.header_first, "hdr")?;
        let header_even = load_part(&spec.header_even, "hdr")?;
        let footer_default = load_part(&spec.footer_default, "ftr")?;
        let footer_first = load_part(&spec.footer_first, "ftr")?;
        let footer_even = load_part(&spec.footer_even, "ftr")?;
        Ok(Self {
            spec,
            header_default,
            header_first,
            header_even,
            footer_default,
            footer_first,
            footer_even,
        })
    }

    fn header_for_mut(&mut self, page_in_section: usize) -> Option<&mut HeaderFooterPart> {
        if page_in_section == 0 && self.spec.title_pg {
            self.header_first.as_mut()
        } else if page_in_section % 2 == 1 && self.header_even.is_some() {
            self.header_even.as_mut()
        } else {
            self.header_default.as_mut()
        }
    }

    fn footer_for_mut(&mut self, page_in_section: usize) -> Option<&mut HeaderFooterPart> {
        if page_in_section == 0 && self.spec.title_pg {
            self.footer_first.as_mut()
        } else if page_in_section % 2 == 1 && self.footer_even.is_some() {
            self.footer_even.as_mut()
        } else {
            self.footer_default.as_mut()
        }
    }
}

/// Relationships for the XML part currently being laid out (`document.xml`, `header*.xml`, etc.).
pub(super) struct WordPartCtx<'a> {
    pub rels: &'a Relations,
}

/// Live pagination state while laying out a DOCX document.
pub(super) struct DocState<'a, 'b, 'c> {
    pub canvas: &'a mut Canvas<'b>,
    pub pkg: &'a mut Package<'c>,
    pub styles: &'a StyleSheet,
    pub numbering: &'a mut Numbering,
    section: LoadedSection,
    pub page: usize,
    page_in_section: usize,
    display_page_num: u32,
    pub y: f64,
    inline_images: usize,
}

impl DocState<'_, '_, '_> {
    pub(super) fn body_bottom(&self) -> f64 {
        self.section.spec.body_bottom()
    }

    pub(super) fn body_height(&self) -> f64 {
        self.section.spec.body_height()
    }

    pub(super) fn body_width(&self) -> f64 {
        self.section.spec.body_width()
    }

    pub(super) fn margin_left(&self) -> f64 {
        self.section.spec.margin_left
    }

    pub(super) fn geometry(&self) -> SectionGeometry {
        self.section.spec.geometry()
    }

    fn start_section(&mut self, next: LoadedSection) -> Result<()> {
        self.section = next;
        self.page_in_section = 0;
        self.display_page_num = match self.section.spec.page_num_start {
            Some(start) => start,
            None => self.display_page_num.saturating_add(1),
        };
        self.open_page()
    }

    pub(super) fn new_page(&mut self) -> Result<()> {
        self.page_in_section += 1;
        self.display_page_num = self.display_page_num.saturating_add(1);
        self.open_page()
    }

    fn open_page(&mut self) -> Result<()> {
        let w = self.section.spec.width;
        let h = self.section.spec.height;
        self.page = self.canvas.add_page(w, h)?;
        self.y = self.section.spec.body_top();
        self.paint_header_footer()?;
        Ok(())
    }

    fn paint_header_footer(&mut self) -> Result<()> {
        let page = self.page;
        let display_page_num = self.display_page_num;
        let geom = self.section.spec.geometry();
        let left = geom.margin_left;
        let avail_w = geom.body_width();
        let page_h = geom.height;
        let body_top = geom.body_top();
        let margin_top = geom.margin_top;
        let header_dist = self.section.spec.header_dist;
        let margin_bottom = geom.margin_bottom;
        let footer_dist = self.section.spec.footer_dist;

        // Render header inside top margin area, measuring each variant at most once per section.
        if let Some(hdr) = self.section.header_for_mut(self.page_in_section) {
            let max_h = (margin_top - header_dist * 0.5).max(margin_top);
            if hdr.measured.is_none() {
                let paras = measure_hf_blocks(
                    &hdr.root,
                    &hdr.rels,
                    avail_w,
                    geom,
                    self.canvas,
                    self.pkg,
                    self.styles,
                    self.numbering,
                    &mut self.inline_images,
                )?;
                let total_h: f64 = paras.iter().map(|p| p.total_height).sum();
                if total_h > max_h + 1.0 {
                    return Err(Error::Unsupported("header overflow"));
                }
                hdr.measured = Some((paras, total_h));
            }
            if let Some((paras, total_h)) = hdr.measured.as_ref() {
                let mut cursor_y = (page_h - header_dist)
                    .min(page_h - 4.0)
                    .max(body_top + *total_h);
                for mp in paras {
                    paint_measured_paragraph(
                        self.canvas,
                        page,
                        mp,
                        left,
                        &mut cursor_y,
                        avail_w,
                        geom,
                        Some(display_page_num),
                    )?;
                }
            }
        }

        // Render footer inside bottom margin area, measuring each variant at most once per section.
        if let Some(ftr) = self.section.footer_for_mut(self.page_in_section) {
            let max_h = margin_bottom;
            if ftr.measured.is_none() {
                let paras = measure_hf_blocks(
                    &ftr.root,
                    &ftr.rels,
                    avail_w,
                    geom,
                    self.canvas,
                    self.pkg,
                    self.styles,
                    self.numbering,
                    &mut self.inline_images,
                )?;
                let total_h: f64 = paras.iter().map(|p| p.total_height).sum();
                if total_h > max_h + 1.0 {
                    return Err(Error::Unsupported("footer overflow"));
                }
                ftr.measured = Some((paras, total_h));
            }
            if let Some((paras, total_h)) = ftr.measured.as_ref() {
                let mut cursor_y = (footer_dist + *total_h).min(margin_bottom);
                for mp in paras {
                    paint_measured_paragraph(
                        self.canvas,
                        page,
                        mp,
                        left,
                        &mut cursor_y,
                        avail_w,
                        geom,
                        Some(display_page_num),
                    )?;
                }
            }
        }

        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn measure_hf_blocks(
    root: &Node,
    rels: &Relations,
    avail_w: f64,
    geom: SectionGeometry,
    canvas: &mut Canvas<'_>,
    pkg: &mut Package<'_>,
    styles: &StyleSheet,
    numbering: &mut Numbering,
    inline_images: &mut usize,
) -> Result<Vec<MeasuredPara>> {
    let mut out = Vec::new();
    for child in &root.children {
        if child.name == "p" {
            let mp = measure_paragraph_inner(
                child,
                avail_w,
                geom,
                None,
                false,
                true,
                true,
                canvas,
                pkg,
                styles,
                numbering,
                rels,
                inline_images,
            )?;
            out.push(mp);
        }
    }
    Ok(out)
}

/// Embedded inline image placed inside a paragraph.
pub(super) struct InlineImage {
    pub graphic_idx: usize,
    pub width: f64,
    pub height: f64,
    pub crop: CropRect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AnchorWrap {
    None,
    Block,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AnchorRelH {
    Page,
    Margin,
    Column,
    Character,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AnchorRelV {
    Page,
    Margin,
    Paragraph,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AlignH {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AlignV {
    Top,
    Center,
    Bottom,
}

#[derive(Clone, Copy, Debug)]
enum AnchorPosH {
    Offset(f64),
    Align(AlignH),
}

#[derive(Clone, Copy, Debug)]
enum AnchorPosV {
    Offset(f64),
    Align(AlignV),
}

/// Anchored drawing image attached to a paragraph.
pub(super) struct AnchoredImage {
    graphic_idx: usize,
    width: f64,
    height: f64,
    crop: CropRect,
    behind_doc: bool,
    wrap: AnchorWrap,
    rel_h: AnchorRelH,
    pos_h: AnchorPosH,
    rel_v: AnchorRelV,
    pos_v: AnchorPosV,
    dist_t: f64,
    dist_b: f64,
}

impl AnchoredImage {
    fn is_block_wrap(&self) -> bool {
        self.wrap == AnchorWrap::Block && !self.behind_doc
    }

    fn resolve_x(&self, geom: SectionGeometry, para_left: f64, para_w: f64) -> f64 {
        let (ref_x, ref_w) = match self.rel_h {
            AnchorRelH::Page => (0.0, geom.width),
            AnchorRelH::Margin | AnchorRelH::Column => (geom.margin_left, geom.body_width()),
            AnchorRelH::Character => (para_left, para_w),
        };
        match self.pos_h {
            AnchorPosH::Offset(off) => ref_x + off,
            AnchorPosH::Align(AlignH::Left) => ref_x,
            AnchorPosH::Align(AlignH::Center) => ref_x + (ref_w - self.width) * 0.5,
            AnchorPosH::Align(AlignH::Right) => ref_x + ref_w - self.width,
        }
    }

    fn resolve_y(&self, geom: SectionGeometry, para_top: f64, para_h: f64) -> f64 {
        let (ref_top, ref_h) = match self.rel_v {
            AnchorRelV::Page => (geom.height, geom.height),
            AnchorRelV::Margin => (geom.body_top(), geom.body_height()),
            AnchorRelV::Paragraph => (para_top, para_h),
        };
        match self.pos_v {
            AnchorPosV::Offset(off) => ref_top - off - self.height,
            AnchorPosV::Align(AlignV::Top) => ref_top - self.height,
            AnchorPosV::Align(AlignV::Center) => ref_top - f64::midpoint(ref_h, self.height),
            AnchorPosV::Align(AlignV::Bottom) => ref_top - ref_h,
        }
    }
}

/// One paragraph piece split by explicit page breaks or inline images.
pub(super) enum ParaPiece {
    Lines {
        lines: Vec<WrappedLine>,
        marker: Option<(String, FontKey, f64, [f64; 3])>,
        marker_x_offset: f64,
    },
    Image(InlineImage),
    PageBreak,
}

/// Measured paragraph ready to paginate or draw inside a table cell.
pub(super) struct MeasuredPara {
    pub para: ResolvedPara,
    pub pieces: Vec<ParaPiece>,
    pub anchors: Vec<AnchoredImage>,
    pub has_page_break: bool,
    pub total_height: f64,
}

pub(super) fn measure_paragraph(
    p: &Node,
    avail_w: f64,
    table_style: Option<&str>,
    in_table: bool,
    in_container: bool,
    state: &mut DocState<'_, '_, '_>,
    part: &WordPartCtx<'_>,
) -> Result<MeasuredPara> {
    let geom = state.geometry();
    measure_paragraph_inner(
        p,
        avail_w,
        geom,
        table_style,
        in_table,
        in_container,
        false,
        state.canvas,
        state.pkg,
        state.styles,
        state.numbering,
        part.rels,
        &mut state.inline_images,
    )
}

fn is_page_instr(instr: &str) -> bool {
    instr
        .split_whitespace()
        .next()
        .is_some_and(|w| w.eq_ignore_ascii_case("PAGE"))
}

struct ActiveField {
    instr: String,
    in_result: bool,
    is_page: bool,
    page_text: String,
    page_style: Option<RunStyle>,
}

#[derive(Default)]
struct FieldStack {
    frames: Vec<ActiveField>,
}

impl FieldStack {
    fn begin(&mut self) -> Result<()> {
        if self.frames.len() >= MAX_FIELD_NESTING {
            return Err(Error::Limit("field nesting"));
        }
        self.frames.push(ActiveField {
            instr: String::new(),
            in_result: false,
            is_page: false,
            page_text: String::new(),
            page_style: None,
        });
        Ok(())
    }

    fn push_instr(&mut self, text: &str) -> Result<()> {
        if let Some(top) = self.frames.last_mut() {
            if !top.in_result {
                if top.instr.len().saturating_add(text.len()) > MAX_FIELD_INSTR_BYTES {
                    return Err(Error::Limit("field instruction"));
                }
                top.instr.push_str(text);
            }
        } else if text.len() > MAX_FIELD_INSTR_BYTES {
            return Err(Error::Limit("field instruction"));
        }
        Ok(())
    }

    fn separate(&mut self, in_hf: bool, style: &RunStyle) {
        if let Some(top) = self.frames.last_mut() {
            top.in_result = true;
            if in_hf && is_page_instr(&top.instr) {
                top.is_page = true;
                top.page_style = Some(style.clone());
            }
        }
    }

    /// Returns `true` if `text` was consumed or suppressed by an active field.
    fn capture_text(&mut self, text: &str, style: &RunStyle) -> bool {
        if self.frames.is_empty() {
            return false;
        }
        // Any frame still in its instruction phase suppresses visible text.
        if self.frames.iter().any(|f| !f.in_result) {
            return true;
        }
        if let Some(top) = self.frames.last_mut()
            && top.is_page
        {
            top.page_text.push_str(text);
            top.page_style = Some(style.clone());
            return true;
        }
        false
    }

    /// Pops the innermost field frame and returns `(cached_text, style)` if it emits a `PAGE` field.
    fn end(&mut self, in_hf: bool, fallback_style: &RunStyle) -> Option<(String, RunStyle)> {
        let frame = self.frames.pop()?;
        let emits_page =
            frame.is_page || (!frame.in_result && in_hf && is_page_instr(&frame.instr));
        if emits_page && self.frames.iter().all(|f| f.in_result) {
            let text = if frame.page_text.is_empty() {
                "0".to_owned()
            } else {
                frame.page_text
            };
            let style = frame.page_style.unwrap_or_else(|| fallback_style.clone());
            Some((text, style))
        } else {
            None
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn measure_paragraph_inner(
    p: &Node,
    avail_w: f64,
    section_geom: SectionGeometry,
    table_style: Option<&str>,
    in_table: bool,
    in_container: bool,
    in_hf: bool,
    canvas: &mut Canvas<'_>,
    pkg: &mut Package<'_>,
    styles: &StyleSheet,
    numbering: &mut Numbering,
    rels: &Relations,
    inline_images: &mut usize,
) -> Result<MeasuredPara> {
    let p_pr_node = p.child("pPr");
    let p_style = p_pr_node
        .and_then(|n| n.child("pStyle"))
        .and_then(|s| s.local_attr("val"));
    let direct_p_pr = match p_pr_node {
        Some(n) => parse_p_pr(n)?,
        None => ParaProps::default(),
    };
    let (merged_p_pr, mut para_r_pr) =
        styles.resolve_paragraph(p_style, &direct_p_pr, table_style, in_table, numbering)?;
    if let Some(p_rpr) = p_pr_node.and_then(|n| n.child("rPr")) {
        para_r_pr.merge(&parse_r_pr(p_rpr)?);
    }

    let mut para = merged_p_pr.resolve();
    if in_container && merged_p_pr.space_after.is_none() {
        para.space_after = 2.0;
    }

    // Resolve list marker if paragraph participates in a list.
    let mut marker_text = None;
    if let Some(num_id) = merged_p_pr.num_id {
        let ilvl = merged_p_pr.num_ilvl.unwrap_or(0);
        if let Some(m) = numbering.next_marker(num_id, ilvl) {
            marker_text = Some(m);
            // Provide a sensible default indent if the list definition did not set one.
            if merged_p_pr.indent_left.is_none() {
                para.indent_left = 18.0 * f64::from(ilvl + 1);
            }
            if merged_p_pr.indent_first.is_none() {
                para.indent_first = -14.0;
            }
        }
    }

    let cont_w = (avail_w - para.indent_left - para.indent_right).max(0.0);
    let first_w = if para.indent_first > 0.0 {
        (cont_w - para.indent_first).max(0.0)
    } else {
        cont_w
    };
    if cont_w < 4.0 || first_w < 4.0 {
        return Err(Error::Unsupported("narrow paragraph box"));
    }

    let base_style = para_r_pr.resolve();
    let mut pieces: Vec<ParaPiece> = Vec::new();
    let mut cur_runs: Vec<StyledRun> = Vec::new();
    let mut text_bytes = 0usize;
    let mut has_page_break = para.page_break_before;
    let mut marker_pending = marker_text;

    let flush_runs = |pieces: &mut Vec<ParaPiece>,
                      runs: &mut Vec<StyledRun>,
                      marker_pending: &mut Option<String>,
                      canvas: &Canvas<'_>|
     -> Result<()> {
        let marker = if let Some(m) = marker_pending.take() {
            let font = canvas.catalog.resolve(
                base_style.family.as_deref(),
                base_style.bold,
                base_style.italic,
                &m,
            )?;
            Some((m, font, base_style.size, base_style.color))
        } else {
            None
        };
        let wrapped = wrap_runs(&canvas.catalog, runs, base_style.size, first_w, cont_w)?;
        runs.clear();
        pieces.push(ParaPiece::Lines {
            lines: wrapped,
            marker,
            marker_x_offset: para.indent_first.min(0.0),
        });
        Ok(())
    };

    let mut fields = FieldStack::default();
    let mut anchors: Vec<AnchoredImage> = Vec::new();

    // Walk paragraph children in source order.
    for child in &p.children {
        match child.name.as_str() {
            "pPr" | "bookmarkStart" | "bookmarkEnd" | "proofErr" | "del" | "moveFrom"
            | "rPrChange" | "pPrChange" | "tblPrChange" | "sectPrChange" => (),
            "p" => return Err(Error::Unsupported("nested paragraph")),
            "r" | "hyperlink" | "sdt" | "ins" | "moveTo" | "fldSimple" => {
                collect_run_container(
                    child,
                    &para_r_pr,
                    styles,
                    canvas,
                    pkg,
                    rels,
                    avail_w,
                    section_geom,
                    in_hf,
                    inline_images,
                    &mut fields,
                    &mut cur_runs,
                    &mut text_bytes,
                    &mut pieces,
                    &mut anchors,
                    &mut has_page_break,
                    &mut marker_pending,
                    &flush_runs,
                )?;
            }
            // Support direct `<t>` / `<tab>` / `<br>` inside `<p>` (minimal synthetic fixtures).
            "t" => {
                text_bytes = text_bytes.saturating_add(child.text.len());
                if text_bytes > 65_535 {
                    return Err(Error::Limit("paragraph"));
                }
                push_run(&mut cur_runs, &child.text, &base_style);
            }
            "tab" => {
                text_bytes = text_bytes.saturating_add(4);
                push_run(&mut cur_runs, "    ", &base_style);
            }
            "br" if child.local_token("type") == Some("page") => {
                has_page_break = true;
                flush_runs(&mut pieces, &mut cur_runs, &mut marker_pending, canvas)?;
                pieces.push(ParaPiece::PageBreak);
            }
            "br" | "cr" => {
                push_run(&mut cur_runs, "\n", &base_style);
            }
            "drawing" => {
                return Err(Error::Unsupported("drawing outside run"));
            }
            _ => {
                // Reject nested `<p>` or hidden objects anywhere inside unknown wrappers.
                child.visit(&mut |n| {
                    if n.name == "p" {
                        return Err(Error::Unsupported("nested paragraph"));
                    }
                    if n.name == "drawing" {
                        return Err(Error::Unsupported("unsupported drawing"));
                    }
                    Ok(())
                })?;
            }
        }
    }

    if !cur_runs.is_empty() || pieces.is_empty() || marker_pending.is_some() {
        flush_runs(&mut pieces, &mut cur_runs, &mut marker_pending, canvas)?;
    }

    // Compute total vertical height for table cell / header / footer measurement.
    let mut total_height = para.space_before + para.space_after;
    for piece in &pieces {
        match piece {
            ParaPiece::Lines { lines, .. } => {
                for line in lines {
                    total_height += para.line_step(line.max_size);
                }
            }
            ParaPiece::Image(img) => {
                total_height += img.height + 4.0;
            }
            ParaPiece::PageBreak => (),
        }
    }
    for anchor in &anchors {
        if anchor.is_block_wrap() {
            total_height += anchor.dist_t + anchor.height + anchor.dist_b;
        }
    }

    Ok(MeasuredPara {
        para,
        pieces,
        anchors,
        has_page_break,
        total_height,
    })
}

#[allow(clippy::too_many_arguments)]
fn collect_run_container<F>(
    node: &Node,
    para_r_pr: &RunProps,
    styles: &StyleSheet,
    canvas: &mut Canvas<'_>,
    pkg: &mut Package<'_>,
    rels: &Relations,
    avail_w: f64,
    section_geom: SectionGeometry,
    in_hf: bool,
    inline_images: &mut usize,
    fields: &mut FieldStack,
    cur_runs: &mut Vec<StyledRun>,
    text_bytes: &mut usize,
    pieces: &mut Vec<ParaPiece>,
    anchors: &mut Vec<AnchoredImage>,
    has_page_break: &mut bool,
    marker_pending: &mut Option<String>,
    flush_runs: &F,
) -> Result<()>
where
    F: Fn(&mut Vec<ParaPiece>, &mut Vec<StyledRun>, &mut Option<String>, &Canvas<'_>) -> Result<()>,
{
    if node.name == "fldSimple" {
        let instr = node.local_attr("instr").unwrap_or("");
        if instr.len() > MAX_FIELD_INSTR_BYTES {
            return Err(Error::Limit("field instruction"));
        }
        if in_hf && is_page_instr(instr) {
            let (cached, style) = extract_simple_field_cached(node, para_r_pr, styles)?;
            let text = if cached.is_empty() {
                "0".to_owned()
            } else {
                cached
            };
            *text_bytes = text_bytes.saturating_add(text.len());
            if *text_bytes > 65_535 {
                return Err(Error::Limit("paragraph"));
            }
            push_field_run(cur_runs, &text, &style, FieldKind::Page);
            return Ok(());
        }
    }

    if matches!(
        node.name.as_str(),
        "hyperlink" | "sdt" | "ins" | "moveTo" | "fldSimple"
    ) {
        let container = if node.name == "sdt" {
            node.child("sdtContent").unwrap_or(node)
        } else {
            node
        };
        for child in &container.children {
            match child.name.as_str() {
                "r" | "hyperlink" | "sdt" | "ins" | "moveTo" | "fldSimple" => {
                    collect_run_container(
                        child,
                        para_r_pr,
                        styles,
                        canvas,
                        pkg,
                        rels,
                        avail_w,
                        section_geom,
                        in_hf,
                        inline_images,
                        fields,
                        cur_runs,
                        text_bytes,
                        pieces,
                        anchors,
                        has_page_break,
                        marker_pending,
                        flush_runs,
                    )?;
                }
                "p" => return Err(Error::Unsupported("nested paragraph")),
                // Skip tracked deletions (`del`, `moveFrom`), change records, and other non-run tags.
                _ => (),
            }
        }
        return Ok(());
    }

    // `w:r`
    let r_pr_node = node.child("rPr");
    let r_style = r_pr_node
        .and_then(|n| n.child("rStyle"))
        .and_then(|s| s.local_attr("val"));
    let direct_r_pr = match r_pr_node {
        Some(n) => parse_r_pr(n)?,
        None => RunProps::default(),
    };
    let style = styles.resolve_run(para_r_pr, r_style, &direct_r_pr)?;

    for child in &node.children {
        match child.name.as_str() {
            "fldChar" => match child.local_token("fldCharType") {
                Some("begin") => fields.begin()?,
                Some("separate") => fields.separate(in_hf, &style),
                Some("end") => {
                    if let Some((text, st)) = fields.end(in_hf, &style) {
                        *text_bytes = text_bytes.saturating_add(text.len());
                        if *text_bytes > 65_535 {
                            return Err(Error::Limit("paragraph"));
                        }
                        push_field_run(cur_runs, &text, &st, FieldKind::Page);
                    }
                }
                _ => (),
            },
            "instrText" => {
                fields.push_instr(&child.text)?;
            }
            "t" => {
                if !fields.capture_text(&child.text, &style) {
                    *text_bytes = text_bytes.saturating_add(child.text.len());
                    if *text_bytes > 65_535 {
                        return Err(Error::Limit("paragraph"));
                    }
                    push_run(cur_runs, &child.text, &style);
                }
            }
            "tab" => {
                *text_bytes = text_bytes.saturating_add(4);
                push_run(cur_runs, "    ", &style);
            }
            "br" if child.local_token("type") == Some("page") => {
                *has_page_break = true;
                flush_runs(pieces, cur_runs, marker_pending, canvas)?;
                pieces.push(ParaPiece::PageBreak);
            }
            "br" | "cr" => {
                push_run(cur_runs, "\n", &style);
            }
            "drawing" => {
                if child.child("anchor").is_some() {
                    let anchored = parse_anchored_drawing(
                        child,
                        rels,
                        pkg,
                        canvas,
                        section_geom,
                        inline_images,
                    )?;
                    anchors.push(anchored);
                } else {
                    let img =
                        parse_inline_drawing(child, rels, pkg, canvas, avail_w, inline_images)?;
                    if !cur_runs.is_empty() {
                        flush_runs(pieces, cur_runs, marker_pending, canvas)?;
                    }
                    pieces.push(ParaPiece::Image(img));
                }
            }
            "p" => return Err(Error::Unsupported("nested paragraph")),
            _ => (),
        }
    }
    Ok(())
}

fn extract_simple_field_cached(
    fld: &Node,
    para_r_pr: &RunProps,
    styles: &StyleSheet,
) -> Result<(String, RunStyle)> {
    let mut text = String::new();
    let mut first_style: Option<RunStyle> = None;
    for child in &fld.children {
        if child.name == "r" {
            if first_style.is_none() {
                let r_pr_node = child.child("rPr");
                let r_style = r_pr_node
                    .and_then(|n| n.child("rStyle"))
                    .and_then(|s| s.local_attr("val"));
                let direct_r_pr = match r_pr_node {
                    Some(n) => parse_r_pr(n)?,
                    None => RunProps::default(),
                };
                first_style = Some(styles.resolve_run(para_r_pr, r_style, &direct_r_pr)?);
            }
            for sub in &child.children {
                if sub.name == "t" {
                    text.push_str(&sub.text);
                }
            }
        }
    }
    Ok((text, first_style.unwrap_or_else(|| para_r_pr.resolve())))
}

fn push_run(runs: &mut Vec<StyledRun>, text: &str, style: &RunStyle) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = runs.last_mut()
        && last.field.is_none()
        && last.style == *style
    {
        last.text.push_str(text);
        return;
    }
    runs.push(StyledRun {
        text: text.to_owned(),
        style: style.clone(),
        field: None,
    });
}

fn push_field_run(runs: &mut Vec<StyledRun>, text: &str, style: &RunStyle, field: FieldKind) {
    runs.push(StyledRun {
        text: text.to_owned(),
        style: style.clone(),
        field: Some(field),
    });
}

fn embed_blip_fill(
    container: &Node,
    rels: &Relations,
    pkg: &mut Package<'_>,
    canvas: &mut Canvas<'_>,
) -> Result<(usize, CropRect)> {
    let blip_fill = container
        .descendant("blipFill")
        .ok_or(Error::Unsupported("drawing without picture"))?;
    let blip = blip_fill.child("blip").ok_or_else(invalid)?;
    if blip.rel_link().is_some() {
        return Err(Error::Unsupported("external image"));
    }
    let rid = blip.rel_embed().ok_or_else(invalid)?;
    let target = rels.target(rid)?.to_owned();
    let crop = parse_src_rect(blip_fill.child("srcRect"))?;
    let data = pkg.read(&target)?;
    let graphic_idx = canvas.embed_inline_image(&data)?;
    Ok((graphic_idx, crop))
}

fn parse_inline_drawing(
    drawing: &Node,
    rels: &Relations,
    pkg: &mut Package<'_>,
    canvas: &mut Canvas<'_>,
    avail_w: f64,
    inline_images: &mut usize,
) -> Result<InlineImage> {
    if drawing.child("anchor").is_some() {
        return Err(Error::Unsupported("anchored drawing"));
    }
    let inline = drawing
        .child("inline")
        .ok_or(Error::Unsupported("unsupported drawing"))?;
    let extent = inline.child("extent").ok_or_else(invalid)?;
    let cx = extent
        .local_attr("cx")
        .ok_or_else(invalid)?
        .trim()
        .parse::<u64>()
        .map_err(|_| invalid())?;
    let cy = extent
        .local_attr("cy")
        .ok_or_else(invalid)?
        .trim()
        .parse::<u64>()
        .map_err(|_| invalid())?;
    let w = cx as f64 / 12700.0;
    let h = cy as f64 / 12700.0;
    if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 || w > 14400.0 || h > 14400.0 {
        return Err(Error::Invalid("inline image size".into()));
    }
    if w > avail_w + 0.5 {
        return Err(Error::Unsupported("oversized inline image"));
    }
    if *inline_images >= MAX_INLINE_IMAGES {
        return Err(Error::Limit("inline images"));
    }
    *inline_images += 1;

    let (graphic_idx, crop) = embed_blip_fill(inline, rels, pkg, canvas)?;
    Ok(InlineImage {
        graphic_idx,
        width: w,
        height: h,
        crop,
    })
}

fn parse_anchored_drawing(
    drawing: &Node,
    rels: &Relations,
    pkg: &mut Package<'_>,
    canvas: &mut Canvas<'_>,
    section_geometry: SectionGeometry,
    inline_images: &mut usize,
) -> Result<AnchoredImage> {
    let anchor = drawing
        .child("anchor")
        .ok_or(Error::Unsupported("unsupported drawing"))?;
    let behind_doc = matches!(
        anchor.local_attr("behindDoc").map(str::trim),
        Some("1" | "true")
    );
    let parse_dist = |key: &str| -> Result<f64> {
        match anchor.local_attr(key) {
            None => Ok(0.0),
            Some(raw) => {
                let v = raw.trim().parse::<u64>().map_err(|_| invalid())?;
                let pt = v as f64 / 12700.0;
                if !pt.is_finite() || pt > 14400.0 {
                    return Err(Error::Invalid("anchor distance".into()));
                }
                Ok(pt)
            }
        }
    };
    let dist_t = parse_dist("distT")?;
    let dist_b = parse_dist("distB")?;

    let wrap = if anchor.child("wrapNone").is_some() {
        AnchorWrap::None
    } else if anchor.child("wrapTopAndBottom").is_some()
        || anchor.child("wrapSquare").is_some()
        || anchor.child("wrapTight").is_some()
        || anchor.child("wrapThrough").is_some()
    {
        AnchorWrap::Block
    } else {
        return Err(Error::Unsupported("anchor wrap"));
    };

    let ph = anchor
        .child("positionH")
        .ok_or(Error::Unsupported("anchor position"))?;
    let rel_h = match ph.local_token("relativeFrom") {
        Some("page") => AnchorRelH::Page,
        Some("margin") => AnchorRelH::Margin,
        Some("column") => AnchorRelH::Column,
        Some("character") => AnchorRelH::Character,
        _ => return Err(Error::Unsupported("anchor position")),
    };
    let pos_h = if let Some(off) = ph.child("posOffset") {
        let emu = off.text.trim().parse::<i64>().map_err(|_| invalid())?;
        AnchorPosH::Offset(emu as f64 / 12700.0)
    } else if let Some(al) = ph.child("align") {
        match al.text.trim() {
            "left" => AnchorPosH::Align(AlignH::Left),
            "center" => AnchorPosH::Align(AlignH::Center),
            "right" => AnchorPosH::Align(AlignH::Right),
            _ => return Err(Error::Unsupported("anchor position")),
        }
    } else {
        return Err(Error::Unsupported("anchor position"));
    };

    let pv = anchor
        .child("positionV")
        .ok_or(Error::Unsupported("anchor position"))?;
    let rel_v = match pv.local_token("relativeFrom") {
        Some("page") => AnchorRelV::Page,
        Some("margin") => AnchorRelV::Margin,
        Some("paragraph") => AnchorRelV::Paragraph,
        _ => return Err(Error::Unsupported("anchor position")),
    };
    let pos_v = if let Some(off) = pv.child("posOffset") {
        let emu = off.text.trim().parse::<i64>().map_err(|_| invalid())?;
        AnchorPosV::Offset(emu as f64 / 12700.0)
    } else if let Some(al) = pv.child("align") {
        match al.text.trim() {
            "top" => AnchorPosV::Align(AlignV::Top),
            "center" => AnchorPosV::Align(AlignV::Center),
            "bottom" => AnchorPosV::Align(AlignV::Bottom),
            _ => return Err(Error::Unsupported("anchor position")),
        }
    } else {
        return Err(Error::Unsupported("anchor position"));
    };

    let extent = anchor.child("extent").ok_or_else(invalid)?;
    let cx = extent
        .local_attr("cx")
        .ok_or_else(invalid)?
        .trim()
        .parse::<u64>()
        .map_err(|_| invalid())?;
    let cy = extent
        .local_attr("cy")
        .ok_or_else(invalid)?
        .trim()
        .parse::<u64>()
        .map_err(|_| invalid())?;
    let w = cx as f64 / 12700.0;
    let h = cy as f64 / 12700.0;
    if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 || w > 14400.0 || h > 14400.0 {
        return Err(Error::Invalid("anchored image size".into()));
    }
    if w > section_geometry.width + 0.5 || h > section_geometry.height + 0.5 {
        return Err(Error::Unsupported("anchored image outside page"));
    }
    if *inline_images >= MAX_INLINE_IMAGES {
        return Err(Error::Limit("inline images"));
    }
    *inline_images += 1;

    let (graphic_idx, crop) = embed_blip_fill(anchor, rels, pkg, canvas)?;
    Ok(AnchoredImage {
        graphic_idx,
        width: w,
        height: h,
        crop,
        behind_doc,
        wrap,
        rel_h,
        pos_h,
        rel_v,
        pos_v,
        dist_t,
        dist_b,
    })
}

fn check_anchor_on_page(geom: SectionGeometry, x: f64, y: f64, w: f64, h: f64) -> Result<()> {
    if !x.is_finite()
        || !y.is_finite()
        || x < -0.5
        || y < -0.5
        || x + w > geom.width + 0.5
        || y + h > geom.height + 0.5
    {
        return Err(Error::Unsupported("anchored image outside page"));
    }
    Ok(())
}

pub(crate) fn parse_src_rect(node: Option<&Node>) -> Result<CropRect> {
    let Some(n) = node else {
        return Ok(CropRect::default());
    };
    let frac = |key: &str| -> Result<f64> {
        match n.local_attr(key) {
            None => Ok(0.0),
            Some(raw) => {
                let v = raw.trim().parse::<i64>().map_err(|_| invalid())?;
                if !(0..100_000).contains(&v) {
                    return Err(Error::Invalid("image crop out of range".into()));
                }
                Ok(v as f64 / 100_000.0)
            }
        }
    };
    let c = CropRect {
        left: frac("l")?,
        top: frac("t")?,
        right: frac("r")?,
        bottom: frac("b")?,
    };
    if c.left + c.right >= 1.0 || c.top + c.bottom >= 1.0 {
        return Err(Error::Invalid("image crop leaves empty area".into()));
    }
    Ok(c)
}

/// Paints a pre-measured paragraph inside a fixed box (table cell, header, or footer).
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_measured_paragraph(
    canvas: &mut Canvas<'_>,
    page: usize,
    mp: &MeasuredPara,
    x: f64,
    cursor_y: &mut f64,
    avail_w: f64,
    geom: SectionGeometry,
    page_num: Option<u32>,
) -> Result<()> {
    *cursor_y -= mp.para.space_before;
    let para_top = *cursor_y;
    let base_x = x + mp.para.indent_left;
    let cont_w = (avail_w - mp.para.indent_left - mp.para.indent_right).max(1.0);
    let first_x = base_x + mp.para.indent_first.max(0.0);
    let first_w = (cont_w - mp.para.indent_first.max(0.0)).max(1.0);

    // Optional paragraph shading across full box.
    if let Some(bg) = mp.para.shading {
        let h = (mp.total_height - mp.para.space_before - mp.para.space_after).max(0.0);
        if h > 0.0 {
            canvas.rect(page, [x, para_top - h, avail_w, h], bg, true)?;
        }
    }

    let mut is_first_line = true;
    for piece in &mp.pieces {
        match piece {
            ParaPiece::Lines {
                lines,
                marker,
                marker_x_offset,
            } => {
                for (li, line) in lines.iter().enumerate() {
                    let step = mp.para.line_step(line.max_size);
                    let baseline = *cursor_y - line.max_size;
                    if li == 0
                        && let Some((m_text, m_font, m_size, m_color)) = marker
                    {
                        let mx = (base_x + *marker_x_offset).max(x);
                        canvas.text(page, *m_font, *m_size, [mx, baseline], *m_color, m_text)?;
                    }
                    let (lx, lw) = if is_first_line {
                        (first_x, first_w)
                    } else {
                        (base_x, cont_w)
                    };
                    canvas.draw_wrapped_line_with_page(
                        page,
                        line,
                        lx,
                        baseline,
                        lw,
                        mp.para.align,
                        page_num,
                    )?;
                    *cursor_y -= step;
                    is_first_line = false;
                }
            }
            ParaPiece::Image(img) => {
                let ix = match mp.para.align {
                    Align::Center => base_x + ((cont_w - img.width) * 0.5).max(0.0),
                    Align::Right => base_x + (cont_w - img.width).max(0.0),
                    _ => base_x,
                };
                canvas.draw_inline_image(
                    page,
                    img.graphic_idx,
                    [ix, *cursor_y - img.height, img.width, img.height],
                    img.crop,
                )?;
                *cursor_y -= img.height + 4.0;
                is_first_line = false;
            }
            ParaPiece::PageBreak => (),
        }
    }

    draw_para_borders(
        canvas,
        page,
        x,
        para_top,
        *cursor_y,
        avail_w,
        mp.para.borders,
    )?;

    let para_h = (para_top - *cursor_y).max(0.0);
    for anchor in &mp.anchors {
        let ax = anchor.resolve_x(geom, base_x, cont_w);
        if anchor.is_block_wrap() {
            let ay = *cursor_y - anchor.dist_t - anchor.height;
            check_anchor_on_page(geom, ax, ay, anchor.width, anchor.height)?;
            canvas.draw_inline_image(
                page,
                anchor.graphic_idx,
                [ax, ay, anchor.width, anchor.height],
                anchor.crop,
            )?;
            *cursor_y -= anchor.dist_t + anchor.height + anchor.dist_b;
        } else {
            let ay = anchor.resolve_y(geom, para_top, para_h);
            check_anchor_on_page(geom, ax, ay, anchor.width, anchor.height)?;
            if anchor.behind_doc {
                canvas.draw_inline_image_behind(
                    page,
                    anchor.graphic_idx,
                    [ax, ay, anchor.width, anchor.height],
                    anchor.crop,
                )?;
            } else {
                canvas.draw_inline_image(
                    page,
                    anchor.graphic_idx,
                    [ax, ay, anchor.width, anchor.height],
                    anchor.crop,
                )?;
            }
        }
    }

    *cursor_y -= mp.para.space_after;
    Ok(())
}

/// Paginates a measured body paragraph across pages in `state`.
fn paginate_paragraph(mp: &MeasuredPara, state: &mut DocState<'_, '_, '_>) -> Result<()> {
    let x = state.margin_left();
    let avail_w = state.body_width();
    let base_x = x + mp.para.indent_left;
    let cont_w = (avail_w - mp.para.indent_left - mp.para.indent_right).max(1.0);
    let first_x = base_x + mp.para.indent_first.max(0.0);
    let first_w = (cont_w - mp.para.indent_first.max(0.0)).max(1.0);

    if mp.para.page_break_before && (state.y - state.section.spec.body_top()).abs() > 0.01 {
        state.new_page()?;
    }

    // Apply space_before (skip at very top of page).
    if (state.y - state.section.spec.body_top()).abs() > 0.01 {
        state.y -= mp.para.space_before;
    }

    // If `keepLines` is set and the paragraph fits on a fresh page but not remaining space, break first.
    if mp.para.keep_lines
        && !mp.has_page_break
        && mp.total_height <= state.body_height()
        && state.y - (mp.total_height - mp.para.space_before) < state.body_bottom()
    {
        state.new_page()?;
    }

    let mut is_first_line = true;
    let anchor_page = state.page;
    let para_top_y = state.y;
    let geom = state.geometry();
    let mut seg_top = state.y;
    let mut seg_has_content = false;
    let mut is_first_seg = true;
    let borders = mp.para.borders;
    let has_borders = borders.top.is_some()
        || borders.bottom.is_some()
        || borders.left.is_some()
        || borders.right.is_some();

    let flush_segment_borders = |state: &mut DocState<'_, '_, '_>,
                                 seg_top: f64,
                                 seg_has_content: bool,
                                 is_first: bool,
                                 is_last: bool|
     -> Result<()> {
        if has_borders && seg_has_content {
            let seg_borders = Borders {
                top: if is_first { borders.top } else { None },
                bottom: if is_last { borders.bottom } else { None },
                left: borders.left,
                right: borders.right,
                inside_h: None,
                inside_v: None,
            };
            draw_para_borders(
                state.canvas,
                state.page,
                x,
                seg_top,
                state.y,
                avail_w,
                seg_borders,
            )?;
        }
        Ok(())
    };

    for (piece_idx, piece) in mp.pieces.iter().enumerate() {
        match piece {
            ParaPiece::PageBreak => {
                let has_more_content = mp.pieces[piece_idx + 1..].iter().any(|p| match p {
                    ParaPiece::Lines { lines, .. } => !lines.is_empty(),
                    ParaPiece::Image(_) => true,
                    ParaPiece::PageBreak => false,
                });
                flush_segment_borders(
                    state,
                    seg_top,
                    seg_has_content,
                    is_first_seg,
                    !has_more_content,
                )?;
                state.new_page()?;
                seg_top = state.y;
                if seg_has_content {
                    is_first_seg = false;
                }
                seg_has_content = false;
                is_first_line = true;
            }
            ParaPiece::Image(img) => {
                if img.height > state.body_height() + 0.01 {
                    return Err(Error::Unsupported("oversized inline image"));
                }
                if state.y - img.height < state.body_bottom() - 0.01 {
                    flush_segment_borders(state, seg_top, seg_has_content, is_first_seg, false)?;
                    state.new_page()?;
                    seg_top = state.y;
                    if seg_has_content {
                        is_first_seg = false;
                    }
                }
                let ix = match mp.para.align {
                    Align::Center => base_x + ((cont_w - img.width) * 0.5).max(0.0),
                    Align::Right => base_x + (cont_w - img.width).max(0.0),
                    _ => base_x,
                };
                state.canvas.draw_inline_image(
                    state.page,
                    img.graphic_idx,
                    [ix, state.y - img.height, img.width, img.height],
                    img.crop,
                )?;
                state.y -= img.height + 4.0;
                seg_has_content = true;
                is_first_line = false;
            }
            ParaPiece::Lines {
                lines,
                marker,
                marker_x_offset,
            } => {
                for (li, line) in lines.iter().enumerate() {
                    let step = mp.para.line_step(line.max_size);
                    if state.y - line.max_size < state.body_bottom() - 0.01 {
                        flush_segment_borders(
                            state,
                            seg_top,
                            seg_has_content,
                            is_first_seg,
                            false,
                        )?;
                        state.new_page()?;
                        seg_top = state.y;
                        if seg_has_content {
                            is_first_seg = false;
                        }
                    }
                    let baseline = state.y - line.max_size;
                    if let Some(bg) = mp.para.shading {
                        state.canvas.rect(
                            state.page,
                            [x, state.y - step, avail_w, step],
                            bg,
                            true,
                        )?;
                    }
                    if li == 0
                        && let Some((m_text, m_font, m_size, m_color)) = marker
                    {
                        let mx = (base_x + *marker_x_offset).max(x);
                        state.canvas.text(
                            state.page,
                            *m_font,
                            *m_size,
                            [mx, baseline],
                            *m_color,
                            m_text,
                        )?;
                    }
                    let (lx, lw) = if is_first_line {
                        (first_x, first_w)
                    } else {
                        (base_x, cont_w)
                    };
                    state.canvas.draw_wrapped_line(
                        state.page,
                        line,
                        lx,
                        baseline,
                        lw,
                        mp.para.align,
                    )?;
                    state.y -= step;
                    seg_has_content = true;
                    is_first_line = false;
                }
            }
        }
    }

    flush_segment_borders(state, seg_top, seg_has_content, is_first_seg, true)?;

    let para_h = (para_top_y - state.y).max(0.0);
    for anchor in &mp.anchors {
        let ax = anchor.resolve_x(geom, base_x, cont_w);
        if anchor.is_block_wrap() {
            let need = anchor.dist_t + anchor.height + anchor.dist_b;
            if need > state.body_height() + 0.01 {
                return Err(Error::Unsupported("anchored image outside page"));
            }
            if state.y - need < state.body_bottom() - 0.01 {
                state.new_page()?;
            }
            let ay = state.y - anchor.dist_t - anchor.height;
            check_anchor_on_page(geom, ax, ay, anchor.width, anchor.height)?;
            state.canvas.draw_inline_image(
                state.page,
                anchor.graphic_idx,
                [ax, ay, anchor.width, anchor.height],
                anchor.crop,
            )?;
            state.y -= need;
        } else {
            let ay = anchor.resolve_y(geom, para_top_y, para_h);
            check_anchor_on_page(geom, ax, ay, anchor.width, anchor.height)?;
            if anchor.behind_doc {
                state.canvas.draw_inline_image_behind(
                    anchor_page,
                    anchor.graphic_idx,
                    [ax, ay, anchor.width, anchor.height],
                    anchor.crop,
                )?;
            } else {
                state.canvas.draw_inline_image(
                    anchor_page,
                    anchor.graphic_idx,
                    [ax, ay, anchor.width, anchor.height],
                    anchor.crop,
                )?;
            }
        }
    }

    state.y -= mp.para.space_after;
    Ok(())
}

fn draw_para_borders(
    canvas: &mut Canvas<'_>,
    page: usize,
    x: f64,
    y_top: f64,
    y_bot: f64,
    w: f64,
    borders: Borders,
) -> Result<()> {
    if let Some(b) = borders.top {
        canvas.line(page, [x, y_top], [x + w, y_top], b.width, b.color)?;
    }
    if let Some(b) = borders.bottom {
        canvas.line(page, [x, y_bot], [x + w, y_bot], b.width, b.color)?;
    }
    if let Some(b) = borders.left {
        canvas.line(page, [x, y_bot], [x, y_top], b.width, b.color)?;
    }
    if let Some(b) = borders.right {
        canvas.line(page, [x + w, y_bot], [x + w, y_top], b.width, b.color)?;
    }
    Ok(())
}

/// Entry point for DOCX conversion.
pub(crate) fn render(canvas: &mut Canvas<'_>, pkg: &mut Package<'_>) -> Result<()> {
    let doc_path = "word/document.xml";
    let root = pkg.xml_with_policy(doc_path, "document", XmlPolicy::Word)?;
    let rels = pkg.relations_optional(doc_path)?;

    // Load optional `styles.xml`.
    let styles_path = rels
        .first_by_type_suffix("/styles")?
        .map(str::to_owned)
        .or_else(|| {
            pkg.has("word/styles.xml")
                .then(|| "word/styles.xml".to_owned())
        });
    let styles = match styles_path {
        Some(path) => {
            let tree = pkg.xml_with_policy(&path, "styles", XmlPolicy::Plain)?;
            StyleSheet::parse(&tree, pkg.limits.max_style_depth)?
        }
        None => StyleSheet::empty(pkg.limits.max_style_depth),
    };

    // Load optional `numbering.xml`.
    let num_path = rels
        .first_by_type_suffix("/numbering")?
        .map(str::to_owned)
        .or_else(|| {
            pkg.has("word/numbering.xml")
                .then(|| "word/numbering.xml".to_owned())
        });
    let mut numbering = match num_path {
        Some(path) => {
            let tree = pkg.xml_with_policy(&path, "numbering", XmlPolicy::Plain)?;
            Numbering::parse(&tree)?
        }
        None => Numbering::default(),
    };

    let body = root.child("body").ok_or_else(invalid)?;

    // Split body blocks into sections based on `p/pPr/sectPr` and trailing `body/sectPr`.
    let mut section_groups: Vec<(Vec<&Node>, Section)> = Vec::new();
    let mut current_blocks: Vec<&Node> = Vec::new();
    let mut trailing_sect: Option<Section> = None;

    for child in &body.children {
        match child.name.as_str() {
            "sectPr" => {
                trailing_sect = Some(parse_section(child, &rels)?);
            }
            "p" => {
                let p_sect = child
                    .child("pPr")
                    .and_then(|p| p.child("sectPr"))
                    .map(|s| parse_section(s, &rels))
                    .transpose()?;
                current_blocks.push(child);
                if let Some(spec) = p_sect {
                    section_groups.push((std::mem::take(&mut current_blocks), spec));
                }
            }
            "tbl" => {
                current_blocks.push(child);
            }
            "sdt" => {
                if let Some(content) = child.child("sdtContent") {
                    for sub in &content.children {
                        if matches!(sub.name.as_str(), "p" | "tbl") {
                            current_blocks.push(sub);
                        }
                    }
                }
            }
            "drawing" => return Err(Error::Unsupported("Office object or revision")),
            _ => (),
        }
    }

    if !current_blocks.is_empty() || section_groups.is_empty() {
        section_groups.push((current_blocks, trailing_sect.unwrap_or_default()));
    }

    let part = WordPartCtx { rels: &rels };
    let mut group_iter = section_groups.into_iter();
    let (first_blocks, first_spec) = group_iter.next().ok_or_else(invalid)?;
    let first_loaded = LoadedSection::load(first_spec, pkg)?;

    let initial_page_num = first_loaded.spec.page_num_start.unwrap_or(1);
    let mut state = DocState {
        canvas,
        pkg,
        styles: &styles,
        numbering: &mut numbering,
        section: first_loaded,
        page: 0,
        page_in_section: 0,
        display_page_num: initial_page_num,
        y: 0.0,
        inline_images: 0,
    };
    state.open_page()?;

    render_blocks(&first_blocks, &mut state, &part)?;

    for (blocks, spec) in group_iter {
        let loaded = LoadedSection::load(spec, state.pkg)?;
        state.start_section(loaded)?;
        render_blocks(&blocks, &mut state, &part)?;
    }

    Ok(())
}

fn render_blocks(
    blocks: &[&Node],
    state: &mut DocState<'_, '_, '_>,
    part: &WordPartCtx<'_>,
) -> Result<()> {
    for &block in blocks {
        match block.name.as_str() {
            "p" => {
                let avail_w = state.body_width();
                let mp = measure_paragraph(block, avail_w, None, false, false, state, part)?;
                paginate_paragraph(&mp, state)?;
            }
            "tbl" => {
                let avail_w = state.body_width();
                let x = state.margin_left();
                table::render_table(block, avail_w, x, state, part)?;
            }
            _ => (),
        }
    }
    Ok(())
}
