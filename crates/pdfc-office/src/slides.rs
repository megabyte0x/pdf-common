//! `PresentationML` (PPTX) conversion: master/layout/theme placeholder inheritance,
//! styled runs, nested group transforms, picture crop/rotate, preset shapes,
//! tables, and cached bar/line charts.
use crate::charts::render_chart;
use crate::color::{BLACK, Rgb, ThemeColors, resolve_dml_color};
use crate::image::{FillShape, ImageTransform, normalize_deg};
use crate::text::{Align, Canvas, RunStyle, StyledRun, wrap_runs};
use crate::word::parse_src_rect;
use crate::xml::Node;
use crate::{Error, Package, Relations, Result, XmlPolicy, invalid};
use std::collections::{BTreeMap, BTreeSet};

const MAX_TABLE_COLS: usize = 64;
const MAX_TABLE_ROWS: usize = 512;

/// 2D affine matrix in slide coordinates (Y pointing downward, units in points):
/// `x' = a*x + c*y + e`, `y' = b*x + d*y + f`.
#[derive(Clone, Copy, Debug)]
struct Affine {
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    e: f64,
    f: f64,
}

impl Affine {
    const IDENTITY: Self = Self {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: 0.0,
        f: 0.0,
    };

    fn translate(tx: f64, ty: f64) -> Self {
        Self {
            e: tx,
            f: ty,
            ..Self::IDENTITY
        }
    }

    fn scale(sx: f64, sy: f64) -> Self {
        Self {
            a: sx,
            d: sy,
            ..Self::IDENTITY
        }
    }

    /// Clockwise rotation by `deg` degrees in Y-down coordinates.
    fn rotate_cw(deg: f64) -> Self {
        let (s, c) = deg.to_radians().sin_cos();
        Self {
            a: c,
            b: s,
            c: -s,
            d: c,
            e: 0.0,
            f: 0.0,
        }
    }

    fn then(self, rhs: Self) -> Self {
        // Computes `self * rhs` (apply `rhs`, then `self`).
        Self {
            a: self.a * rhs.a + self.c * rhs.b,
            b: self.b * rhs.a + self.d * rhs.b,
            c: self.a * rhs.c + self.c * rhs.d,
            d: self.b * rhs.c + self.d * rhs.d,
            e: self.a * rhs.e + self.c * rhs.f + self.e,
            f: self.b * rhs.e + self.d * rhs.f + self.f,
        }
    }

    fn apply(self, [x, y]: [f64; 2]) -> [f64; 2] {
        [
            self.a * x + self.c * y + self.e,
            self.b * x + self.d * y + self.f,
        ]
    }
}

#[derive(Clone, Copy, Debug)]
struct BoxXfrm {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    rot_deg: f64,
    flip_h: bool,
    flip_v: bool,
}

/// Decomposed slide-space box after composing with parent group transforms.
#[derive(Clone, Copy, Debug)]
struct ResolvedBox {
    /// Unrotated center in slide Y-down coordinates.
    cx: f64,
    cy: f64,
    /// Unrotated width and height in slide points.
    w: f64,
    h: f64,
    /// Clockwise rotation in degrees in Y-down slide space.
    rot_deg: f64,
    flip_h: bool,
    flip_v: bool,
}

impl ResolvedBox {
    fn unrotated_rect(self) -> [f64; 4] {
        [
            self.cx - self.w * 0.5,
            self.cy - self.h * 0.5,
            self.w,
            self.h,
        ]
    }

    fn to_pdf_rect(self, slide_h: f64) -> [f64; 4] {
        let [x, y, w, h] = self.unrotated_rect();
        [x, slide_h - y - h, w, h]
    }

    /// Maps a local point `(lx, ly)` in `[-w/2..w/2, -h/2..h/2]` (Y-down) to PDF Y-up coordinates.
    fn local_to_pdf(self, lx: f64, ly: f64, slide_h: f64) -> [f64; 2] {
        let fx = if self.flip_h { -lx } else { lx };
        let fy = if self.flip_v { -ly } else { ly };
        let (s, c) = self.rot_deg.to_radians().sin_cos();
        let sx = self.cx + fx * c - fy * s;
        let sy = self.cy + fx * s + fy * c;
        [sx, slide_h - sy]
    }

    fn pdf_corners(self, slide_h: f64) -> [[f64; 2]; 4] {
        let hw = self.w * 0.5;
        let hh = self.h * 0.5;
        [
            self.local_to_pdf(-hw, -hh, slide_h),
            self.local_to_pdf(hw, -hh, slide_h),
            self.local_to_pdf(hw, hh, slide_h),
            self.local_to_pdf(-hw, hh, slide_h),
        ]
    }
}

fn emu_i64(node: &Node, key: &str) -> Result<f64> {
    let emu = node
        .required(key)?
        .trim()
        .parse::<i64>()
        .map_err(|_| invalid())?;
    let pt = emu as f64 / 12700.0;
    if !pt.is_finite() || pt.abs() > 14400.0 {
        return Err(Error::Limit("slide coordinate"));
    }
    Ok(pt)
}

fn emu_u64(node: &Node, key: &str) -> Result<f64> {
    let emu = node
        .required(key)?
        .trim()
        .parse::<u64>()
        .map_err(|_| invalid())?;
    let pt = emu as f64 / 12700.0;
    if !pt.is_finite() || pt > 14400.0 {
        return Err(Error::Limit("slide coordinate"));
    }
    Ok(pt)
}

fn parse_xfrm(xfrm: &Node) -> Result<BoxXfrm> {
    let off = xfrm.child("off").ok_or_else(invalid)?;
    let ext = xfrm.child("ext").ok_or_else(invalid)?;
    let x = emu_i64(off, "x")?;
    let y = emu_i64(off, "y")?;
    let w = emu_u64(ext, "cx")?;
    let h = emu_u64(ext, "cy")?;
    let rot_deg = match xfrm.attr("rot") {
        Some(raw) => {
            let sixty_k = raw.trim().parse::<i64>().map_err(|_| invalid())?;
            sixty_k as f64 / 60_000.0
        }
        None => 0.0,
    };
    let flip_h = xfrm.boolean("flipH", false)?;
    let flip_v = xfrm.boolean("flipV", false)?;
    Ok(BoxXfrm {
        x,
        y,
        w,
        h,
        rot_deg,
        flip_h,
        flip_v,
    })
}

fn resolve_box(
    bx: BoxXfrm,
    parent: Affine,
    slide_w: f64,
    slide_h: f64,
    allow_zero_axis: bool,
) -> Result<ResolvedBox> {
    if !allow_zero_axis && (bx.w <= 0.0 || bx.h <= 0.0) {
        return Err(Error::Unsupported("slide bounds"));
    }
    // Compose local box transform (around local center) with parent group affine matrix.
    let lcx = bx.x + bx.w * 0.5;
    let lcy = bx.y + bx.h * 0.5;
    let local_m = Affine::translate(lcx, lcy)
        .then(Affine::rotate_cw(bx.rot_deg))
        .then(Affine::scale(
            if bx.flip_h { -1.0 } else { 1.0 },
            if bx.flip_v { -1.0 } else { 1.0 },
        ));
    let m = parent.then(local_m);
    let [cx, cy] = m.apply([0.0, 0.0]);
    // Image of local X unit vector (1, 0) and local Y unit vector (0, 1) under linear part.
    let ux = [m.a, m.b];
    let uy = [m.c, m.d];
    let sx = (ux[0] * ux[0] + ux[1] * ux[1]).sqrt();
    let sy = (uy[0] * uy[0] + uy[1] * uy[1]).sqrt();
    let w = bx.w * sx;
    let h = bx.h * sy;
    if !allow_zero_axis && (w <= 0.0 || h <= 0.0) {
        return Err(Error::Unsupported("slide bounds"));
    }
    let det = m.a * m.d - m.b * m.c;
    let flip_h = det < 0.0;
    let rot_rad = if flip_h {
        (-ux[1]).atan2(-ux[0])
    } else {
        ux[1].atan2(ux[0])
    };
    let rot_deg = normalize_deg(rot_rad.to_degrees());

    let rb = ResolvedBox {
        cx,
        cy,
        w,
        h,
        rot_deg,
        flip_h,
        flip_v: false,
    };

    // Bounds check: unrotated shapes must fit within slide bounds (preserving strict checks);
    // rotated shapes are validated to stay finite and within slide bounds plus margin.
    let corners = rb.pdf_corners(slide_h);
    let tol = if rot_deg.abs() < 1e-3 {
        0.01
    } else {
        slide_w.max(slide_h) * 0.5
    };
    for [px, py] in corners {
        if !px.is_finite()
            || !py.is_finite()
            || px < -tol
            || px > slide_w + tol
            || py < -tol
            || py > slide_h + tol
        {
            return Err(Error::Unsupported("slide bounds"));
        }
    }
    Ok(rb)
}

fn hidden(shape: &Node) -> Result<bool> {
    let header_tag = match shape.name.as_str() {
        "spTree" | "grpSp" => "nvGrpSpPr",
        "sp" => "nvSpPr",
        "pic" => "nvPicPr",
        "cxnSp" => "nvCxnSpPr",
        "graphicFrame" => "nvGraphicFramePr",
        _ => return Ok(false),
    };
    let mut is_hidden = false;
    for header in shape.named(header_tag) {
        for obj in header.named("cNvPr") {
            is_hidden |= obj.boolean("hidden", false)?;
        }
    }
    Ok(is_hidden)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PhKey {
    ph_type: Option<String>,
    idx: Option<String>,
}

fn placeholder_key(shape: &Node) -> Option<PhKey> {
    let nv = shape
        .child("nvSpPr")
        .or_else(|| shape.child("nvPicPr"))
        .or_else(|| shape.child("nvGraphicFramePr"))?;
    let ph = nv.child("nvPr")?.child("ph")?;
    Some(PhKey {
        ph_type: ph.attr("type").map(str::to_owned),
        idx: ph.attr("idx").map(str::to_owned),
    })
}

fn normalize_ph_type(t: &str) -> &str {
    match t {
        "ctrTitle" => "title",
        "subTitle" => "body",
        other => other,
    }
}

#[derive(Clone, Debug)]
enum BulletSpec {
    None,
    Char(String),
}

#[derive(Clone, Copy, Debug)]
enum FillSpec {
    None,
    Solid(Rgb),
}

/// Level text defaults extracted from `lstStyle`, `txStyles`, or `defaultTextStyle`.
#[derive(Clone, Debug, Default)]
struct LevelTextDefaults {
    size: Option<f64>,
    bold: Option<bool>,
    italic: Option<bool>,
    color: Option<Rgb>,
    family: Option<String>,
    align: Option<Align>,
    mar_l: Option<f64>,
    indent: Option<f64>,
    bullet: Option<BulletSpec>,
}

impl LevelTextDefaults {
    fn merge(&mut self, other: &Self) {
        if other.size.is_some() {
            self.size = other.size;
        }
        if other.bold.is_some() {
            self.bold = other.bold;
        }
        if other.italic.is_some() {
            self.italic = other.italic;
        }
        if other.color.is_some() {
            self.color = other.color;
        }
        if other.family.is_some() {
            self.family.clone_from(&other.family);
        }
        if other.align.is_some() {
            self.align = other.align;
        }
        if other.mar_l.is_some() {
            self.mar_l = other.mar_l;
        }
        if other.indent.is_some() {
            self.indent = other.indent;
        }
        if other.bullet.is_some() {
            self.bullet.clone_from(&other.bullet);
        }
    }
}

#[derive(Clone, Debug, Default)]
struct TextStyleLevels {
    levels: [LevelTextDefaults; 9],
}

impl TextStyleLevels {
    fn merge(&mut self, other: &Self) {
        for i in 0..9 {
            self.levels[i].merge(&other.levels[i]);
        }
    }
}

fn parse_p_pr_defaults(p_pr: &Node, theme: &ThemeColors) -> Result<LevelTextDefaults> {
    let mut d = LevelTextDefaults::default();
    if let Some(algn) = p_pr.token("algn") {
        d.align = Some(match algn {
            "ctr" => Align::Center,
            "r" => Align::Right,
            "just" | "dist" => Align::Justify,
            _ => Align::Left,
        });
    }
    if let Some(ml) = p_pr.attr("marL")
        && let Ok(v) = ml.trim().parse::<i64>()
    {
        d.mar_l = Some((v as f64 / 12700.0).max(0.0));
    }
    if let Some(ind) = p_pr.attr("indent")
        && let Ok(v) = ind.trim().parse::<i64>()
    {
        d.indent = Some(v as f64 / 12700.0);
    }
    if p_pr.child("buNone").is_some() {
        d.bullet = Some(BulletSpec::None);
    } else if let Some(bc) = p_pr.child("buChar")
        && let Some(ch) = bc.attr("char")
    {
        d.bullet = Some(BulletSpec::Char(ch.to_owned()));
    }
    if let Some(def_rpr) = p_pr.child("defRPr") {
        parse_rpr_into_defaults(def_rpr, theme, &mut d)?;
    }
    Ok(d)
}

fn parse_rpr_into_defaults(
    rpr: &Node,
    theme: &ThemeColors,
    d: &mut LevelTextDefaults,
) -> Result<()> {
    if let Some(raw) = rpr.attr("sz") {
        let sz = f64::from(raw.trim().parse::<u32>().map_err(|_| invalid())?) / 100.0;
        if !(1.0..=400.0).contains(&sz) {
            return Err(Error::Limit("slide font size"));
        }
        d.size = Some(sz);
    }
    if rpr.attr("b").is_some() {
        d.bold = Some(rpr.boolean("b", false)?);
    }
    if rpr.attr("i").is_some() {
        d.italic = Some(rpr.boolean("i", false)?);
    }
    if let Some(fill) = rpr.child("solidFill")
        && let Some(rgb) = resolve_dml_color(fill, theme)
    {
        d.color = Some(rgb);
    }
    if let Some(latin) = rpr.child("latin").and_then(|l| l.attr("typeface"))
        && let Some(resolved) = theme.resolve_font(latin)
    {
        d.family = Some(resolved.to_owned());
    }
    Ok(())
}

fn parse_list_style(node: &Node, theme: &ThemeColors) -> Result<TextStyleLevels> {
    let mut out = TextStyleLevels::default();
    if let Some(def) = node.child("defPPr") {
        let d = parse_p_pr_defaults(def, theme)?;
        for lvl in &mut out.levels {
            lvl.merge(&d);
        }
    }
    for (i, level) in out.levels.iter_mut().enumerate() {
        let tag = format!("lvl{}pPr", i + 1);
        if let Some(n) = node.child(&tag) {
            level.merge(&parse_p_pr_defaults(n, theme)?);
        }
    }
    Ok(out)
}

/// Placeholder template extracted from a layout or master.
#[derive(Clone, Debug)]
struct PhTemplate {
    key: PhKey,
    xfrm: Option<BoxXfrm>,
    fill: Option<FillSpec>,
    stroke: Option<(Rgb, f64)>,
    prst: Option<String>,
    lst_style: TextStyleLevels,
}

fn collect_placeholders(tree: &Node, theme: &ThemeColors) -> Result<Vec<PhTemplate>> {
    let mut out = Vec::new();
    for shape in &tree.children {
        if shape.name != "sp" {
            continue;
        }
        let Some(key) = placeholder_key(shape) else {
            continue;
        };
        let sp_pr = shape.child("spPr");
        let xfrm = sp_pr
            .and_then(|p| p.child("xfrm"))
            .map(parse_xfrm)
            .transpose()?;
        let fill = sp_pr.and_then(|p| extract_shape_fill(p, shape.child("style"), theme));
        let stroke = sp_pr.and_then(|p| extract_shape_stroke(p, shape.child("style"), theme));
        let prst = sp_pr
            .and_then(|p| p.child("prstGeom"))
            .and_then(|g| g.attr("prst"))
            .map(str::to_owned);
        let lst_style = shape
            .child("txBody")
            .and_then(|tb| tb.child("lstStyle"))
            .map(|ls| parse_list_style(ls, theme))
            .transpose()?
            .unwrap_or_default();
        out.push(PhTemplate {
            key,
            xfrm,
            fill,
            stroke,
            prst,
            lst_style,
        });
    }
    Ok(out)
}

fn match_placeholder<'a>(templates: &'a [PhTemplate], key: &PhKey) -> Option<&'a PhTemplate> {
    if let Some(idx) = key.idx.as_deref()
        && let Some(found) = templates.iter().find(|t| t.key.idx.as_deref() == Some(idx))
    {
        return Some(found);
    }
    if let Some(ty) = key.ph_type.as_deref() {
        let norm = normalize_ph_type(ty);
        if let Some(found) = templates.iter().find(|t| {
            t.key
                .ph_type
                .as_deref()
                .is_some_and(|cand| normalize_ph_type(cand) == norm)
        }) {
            return Some(found);
        }
    }
    None
}

struct LoadedMaster {
    path: String,
    node: Node,
    rels: Relations,
    theme: ThemeColors,
    placeholders: Vec<PhTemplate>,
    title_style: TextStyleLevels,
    body_style: TextStyleLevels,
    other_style: TextStyleLevels,
}

struct LoadedLayout {
    path: String,
    node: Node,
    rels: Relations,
    master_path: Option<String>,
    placeholders: Vec<PhTemplate>,
}

struct SlideContext<'a> {
    slide_w: f64,
    slide_h: f64,
    slide_number: usize,
    theme: &'a ThemeColors,
    default_text_style: &'a TextStyleLevels,
    master: Option<&'a LoadedMaster>,
    layout: Option<&'a LoadedLayout>,
    max_group_depth: u8,
}

impl SlideContext<'_> {
    fn resolve_placeholder_xfrm(&self, key: &PhKey) -> Option<BoxXfrm> {
        self.layout
            .and_then(|l| match_placeholder(&l.placeholders, key))
            .and_then(|p| p.xfrm)
            .or_else(|| {
                self.master
                    .and_then(|m| match_placeholder(&m.placeholders, key))
                    .and_then(|p| p.xfrm)
            })
    }

    fn resolve_placeholder_style(
        &self,
        key: Option<&PhKey>,
        shape_lst: Option<&TextStyleLevels>,
    ) -> TextStyleLevels {
        let mut out = self.default_text_style.clone();
        let layout_ph = self
            .layout
            .and_then(|l| key.and_then(|k| match_placeholder(&l.placeholders, k)));
        let effective_key = key.map(|k| PhKey {
            ph_type: k
                .ph_type
                .clone()
                .or_else(|| layout_ph.and_then(|lp| lp.key.ph_type.clone())),
            idx: k.idx.clone(),
        });
        let master_ph = self.master.and_then(|m| {
            effective_key
                .as_ref()
                .and_then(|k| match_placeholder(&m.placeholders, k))
        });
        let eff_type = effective_key
            .as_ref()
            .and_then(|k| k.ph_type.as_deref())
            .or_else(|| master_ph.and_then(|mp| mp.key.ph_type.as_deref()));

        if let Some(m) = self.master {
            let role_style = match eff_type {
                Some("title" | "ctrTitle") => &m.title_style,
                Some("body" | "subTitle" | "obj" | "tbl" | "chart") => &m.body_style,
                _ => &m.other_style,
            };
            out.merge(role_style);
            if let Some(mp) = master_ph {
                out.merge(&mp.lst_style);
            }
        }
        if let Some(lp) = layout_ph {
            out.merge(&lp.lst_style);
        }
        if let Some(ls) = shape_lst {
            out.merge(ls);
        }
        out
    }
}

pub(crate) fn render(canvas: &mut Canvas<'_>, pkg: &mut Package<'_>) -> Result<()> {
    let path = "ppt/presentation.xml";
    let deck = pkg.xml_with_policy(path, "presentation", XmlPolicy::Slide)?;
    let links = pkg.relations(path)?;
    let size = deck.child("sldSz").ok_or_else(invalid)?;
    let (width, height) = (emu_u64(size, "cx")?, emu_u64(size, "cy")?);
    if width <= 0.0 || height <= 0.0 {
        return Err(Error::Invalid("slide size".into()));
    }

    // Optional presentation-level theme fallback.
    let pres_theme = if let Some(tp) = links.first_by_type_suffix("/theme")? {
        let tree = pkg.xml_with_policy(tp, "theme", XmlPolicy::Plain)?;
        ThemeColors::from_theme_xml(&tree)
    } else {
        ThemeColors::default()
    };

    let default_text_style = deck
        .child("defaultTextStyle")
        .map(|n| parse_list_style(n, &pres_theme))
        .transpose()?
        .unwrap_or_default();

    let mut masters: BTreeMap<String, LoadedMaster> = BTreeMap::new();
    let mut layouts: BTreeMap<String, LoadedLayout> = BTreeMap::new();
    let mut visible_slide_num = 0usize;

    for id in deck.child("sldIdLst").ok_or_else(invalid)?.named("sldId") {
        let target = links.target(id.relation()?)?.to_owned();
        let slide = pkg.xml_with_policy(&target, "sld", XmlPolicy::Slide)?;
        if !slide.boolean("show", true)? {
            continue;
        }
        visible_slide_num += 1;
        let slide_rels = pkg.relations_optional(&target)?;

        // Follow slide -> layout -> master -> theme with cycle detection!
        let mut visited = BTreeSet::new();
        visited.insert(target.clone());

        let layout_path = slide_rels
            .first_by_type_suffix("/slideLayout")?
            .map(str::to_owned);
        if let Some(ref lp) = layout_path {
            if !visited.insert(lp.clone()) {
                return Err(Error::Invalid("slide inheritance cycle".into()));
            }
            if !layouts.contains_key(lp) {
                let layout_node = pkg.xml_with_policy(lp, "sldLayout", XmlPolicy::Slide)?;
                let layout_rels = pkg.relations_optional(lp)?;
                let master_path = layout_rels
                    .first_by_type_suffix("/slideMaster")?
                    .map(str::to_owned);
                if let Some(ref mp) = master_path {
                    if !visited.insert(mp.clone()) {
                        return Err(Error::Invalid("slide inheritance cycle".into()));
                    }
                    if !masters.contains_key(mp) {
                        let master_node = pkg.xml_with_policy(mp, "sldMaster", XmlPolicy::Slide)?;
                        let master_rels = pkg.relations_optional(mp)?;
                        let mut theme =
                            if let Some(tp) = master_rels.first_by_type_suffix("/theme")? {
                                if !visited.insert(tp.to_owned()) {
                                    return Err(Error::Invalid("slide inheritance cycle".into()));
                                }
                                let t_node = pkg.xml_with_policy(tp, "theme", XmlPolicy::Plain)?;
                                ThemeColors::from_theme_xml(&t_node)
                            } else {
                                pres_theme.clone()
                            };
                        if let Some(clr_map) = master_node.child("clrMap") {
                            theme.apply_clr_map(clr_map);
                        }
                        let m_tree = master_node.child("cSld").and_then(|c| c.child("spTree"));
                        let placeholders = match m_tree {
                            Some(t) => collect_placeholders(t, &theme)?,
                            None => Vec::new(),
                        };
                        let tx_styles = master_node.child("txStyles");
                        let title_style = tx_styles
                            .and_then(|ts| ts.child("titleStyle"))
                            .map(|s| parse_list_style(s, &theme))
                            .transpose()?
                            .unwrap_or_default();
                        let body_style = tx_styles
                            .and_then(|ts| ts.child("bodyStyle"))
                            .map(|s| parse_list_style(s, &theme))
                            .transpose()?
                            .unwrap_or_default();
                        let other_style = tx_styles
                            .and_then(|ts| ts.child("otherStyle"))
                            .map(|s| parse_list_style(s, &theme))
                            .transpose()?
                            .unwrap_or_default();
                        masters.insert(
                            mp.clone(),
                            LoadedMaster {
                                path: mp.clone(),
                                node: master_node,
                                rels: master_rels,
                                theme,
                                placeholders,
                                title_style,
                                body_style,
                                other_style,
                            },
                        );
                    }
                }
                let eff_theme = master_path
                    .as_deref()
                    .and_then(|mp| masters.get(mp))
                    .map_or(&pres_theme, |m| &m.theme);
                let l_tree = layout_node.child("cSld").and_then(|c| c.child("spTree"));
                let placeholders = match l_tree {
                    Some(t) => collect_placeholders(t, eff_theme)?,
                    None => Vec::new(),
                };
                layouts.insert(
                    lp.clone(),
                    LoadedLayout {
                        path: lp.clone(),
                        node: layout_node,
                        rels: layout_rels,
                        master_path,
                        placeholders,
                    },
                );
            }
        }

        let layout = layout_path.as_deref().and_then(|p| layouts.get(p));
        let master = layout
            .and_then(|l| l.master_path.as_deref())
            .and_then(|mp| masters.get(mp));

        let mut slide_theme = master.map_or_else(|| pres_theme.clone(), |m| m.theme.clone());
        if let Some(l) = layout
            && let Some(ovr) = l
                .node
                .child("clrMapOvr")
                .and_then(|c| c.child("overrideClrMapping"))
        {
            slide_theme.apply_clr_map(ovr);
        }
        if let Some(ovr) = slide
            .child("clrMapOvr")
            .and_then(|c| c.child("overrideClrMapping"))
        {
            slide_theme.apply_clr_map(ovr);
        }

        let tree = slide
            .child("cSld")
            .and_then(|n| n.child("spTree"))
            .ok_or_else(invalid)?;
        let page = canvas.add_page(width, height)?;

        let ctx = SlideContext {
            slide_w: width,
            slide_h: height,
            slide_number: visible_slide_num,
            theme: &slide_theme,
            default_text_style: &default_text_style,
            master,
            layout,
            max_group_depth: pkg.limits.max_group_depth,
        };

        // 1. Background (slide > layout > master)
        paint_background(canvas, pkg, page, &slide, &slide_rels, &ctx)?;

        // 2. Non-placeholder master & layout shapes (bottom z-order).
        // Per ECMA-376 §19.3.1.39, `showMasterSp="0"` on the slide layout hides only the
        // master's shapes, while keeping the layout's own shapes visible unless the slide
        // itself sets `showMasterSp="0"`.
        let show_master_slide = slide.boolean("showMasterSp", true)?;
        let show_master_layout = layout
            .map(|l| l.node.boolean("showMasterSp", true))
            .transpose()?
            .unwrap_or(true);
        if show_master_slide
            && show_master_layout
            && let Some(m) = master
            && let Some(m_tree) = m.node.child("cSld").and_then(|c| c.child("spTree"))
            && !hidden(m_tree)?
        {
            let _ = &m.path;
            render_tree(
                canvas,
                pkg,
                page,
                m_tree,
                &m.rels,
                &ctx,
                Affine::IDENTITY,
                0,
                true,
            )?;
        }
        if show_master_slide
            && let Some(l) = layout
            && let Some(l_tree) = l.node.child("cSld").and_then(|c| c.child("spTree"))
            && !hidden(l_tree)?
        {
            let _ = &l.path;
            render_tree(
                canvas,
                pkg,
                page,
                l_tree,
                &l.rels,
                &ctx,
                Affine::IDENTITY,
                0,
                true,
            )?;
        }

        // 3. Slide shapes (top z-order)
        if !hidden(tree)? {
            render_tree(
                canvas,
                pkg,
                page,
                tree,
                &slide_rels,
                &ctx,
                Affine::IDENTITY,
                0,
                false,
            )?;
        }
    }
    Ok(())
}

fn paint_background(
    canvas: &mut Canvas<'_>,
    pkg: &mut Package<'_>,
    page: usize,
    slide: &Node,
    slide_rels: &Relations,
    ctx: &SlideContext<'_>,
) -> Result<()> {
    let sources: [Option<(&Node, &Relations)>; 3] = [
        slide
            .child("cSld")
            .and_then(|c| c.child("bg"))
            .map(|b| (b, slide_rels)),
        ctx.layout.and_then(|l| {
            l.node
                .child("cSld")
                .and_then(|c| c.child("bg"))
                .map(|b| (b, &l.rels))
        }),
        ctx.master.and_then(|m| {
            m.node
                .child("cSld")
                .and_then(|c| c.child("bg"))
                .map(|b| (b, &m.rels))
        }),
    ];
    for src in sources.into_iter().flatten() {
        let (bg, rels) = src;
        if let Some(bg_pr) = bg.child("bgPr") {
            if let Some(fill) = bg_pr.child("solidFill")
                && let Some(rgb) = resolve_dml_color(fill, ctx.theme)
            {
                canvas.rect(page, [0.0, 0.0, ctx.slide_w, ctx.slide_h], rgb, true)?;
                return Ok(());
            }
            if let Some(bf) = bg_pr.child("blipFill")
                && let Some(blip) = bf.child("blip")
            {
                if blip.rel_link().is_some() {
                    return Err(Error::Unsupported("external image"));
                }
                if let Some(rid) = blip.rel_embed() {
                    let target = rels.target(rid)?.to_owned();
                    let data = pkg.read(&target)?;
                    let crop = parse_src_rect(bf.child("srcRect"))?;
                    let (g_idx, placement) = canvas.embed_transformed_image(
                        &data,
                        [0.0, 0.0, ctx.slide_w, ctx.slide_h],
                        ctx.slide_h,
                        ImageTransform {
                            crop,
                            ..ImageTransform::default()
                        },
                    )?;
                    canvas.draw_graphic_placed(page, g_idx, placement)?;
                    return Ok(());
                }
            }
        }
        if let Some(bg_ref) = bg.child("bgRef")
            && let Some(rgb) = resolve_dml_color(bg_ref, ctx.theme)
        {
            canvas.rect(page, [0.0, 0.0, ctx.slide_w, ctx.slide_h], rgb, true)?;
            return Ok(());
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn render_tree(
    canvas: &mut Canvas<'_>,
    pkg: &mut Package<'_>,
    page: usize,
    tree: &Node,
    rels: &Relations,
    ctx: &SlideContext<'_>,
    parent_xfrm: Affine,
    depth: u8,
    skip_placeholders: bool,
) -> Result<()> {
    for shape in &tree.children {
        if hidden(shape)? {
            continue;
        }
        if skip_placeholders
            && let Some(ph) = placeholder_key(shape)
            && ph.ph_type.as_deref() != Some("sldNum")
        {
            continue;
        }
        match shape.name.as_str() {
            "nvGrpSpPr" | "grpSpPr" | "extLst" => (),
            "grpSp" => {
                if depth >= ctx.max_group_depth {
                    return Err(Error::Limit("group nesting depth"));
                }
                let grp_affine = parse_group_affine(shape)?;
                let composed = parent_xfrm.then(grp_affine);
                render_tree(
                    canvas,
                    pkg,
                    page,
                    shape,
                    rels,
                    ctx,
                    composed,
                    depth + 1,
                    skip_placeholders,
                )?;
            }
            "sp" => render_shape(canvas, page, shape, ctx, parent_xfrm, false)?,
            "cxnSp" => render_shape(canvas, page, shape, ctx, parent_xfrm, true)?,
            "pic" => render_picture(canvas, pkg, page, shape, rels, ctx, parent_xfrm)?,
            "graphicFrame" => {
                render_graphic_frame(canvas, pkg, page, shape, rels, ctx, parent_xfrm)?;
            }
            _ => return Err(Error::Unsupported("slide shape")),
        }
    }
    Ok(())
}

fn parse_group_affine(grp: &Node) -> Result<Affine> {
    let xfrm = grp
        .child("grpSpPr")
        .and_then(|p| p.child("xfrm"))
        .ok_or_else(invalid)?;
    let bx = parse_xfrm(xfrm)?;
    if bx.w <= 0.0 || bx.h <= 0.0 {
        return Err(Error::Unsupported("group bounds"));
    }
    let ch_off = xfrm.child("chOff").ok_or_else(invalid)?;
    let ch_ext = xfrm.child("chExt").ok_or_else(invalid)?;
    let cx = emu_i64(ch_off, "x")?;
    let cy = emu_i64(ch_off, "y")?;
    let cw = emu_u64(ch_ext, "cx")?;
    let ch = emu_u64(ch_ext, "cy")?;
    if cw <= 0.0 || ch <= 0.0 {
        return Err(Error::Invalid("group child extent".into()));
    }
    let sx = bx.w / cw;
    let sy = bx.h / ch;
    let gcx = bx.x + bx.w * 0.5;
    let gcy = bx.y + bx.h * 0.5;
    // Map child space -> group local [0..w, 0..h] -> centered -> flip -> rotate -> translate to group center.
    let m = Affine::translate(gcx, gcy)
        .then(Affine::rotate_cw(bx.rot_deg))
        .then(Affine::scale(
            if bx.flip_h { -1.0 } else { 1.0 },
            if bx.flip_v { -1.0 } else { 1.0 },
        ))
        .then(Affine::translate(-bx.w * 0.5, -bx.h * 0.5))
        .then(Affine::scale(sx, sy))
        .then(Affine::translate(-cx, -cy));
    Ok(m)
}

fn extract_shape_fill(sp_pr: &Node, style: Option<&Node>, theme: &ThemeColors) -> Option<FillSpec> {
    if sp_pr.child("noFill").is_some() {
        return Some(FillSpec::None);
    }
    if let Some(sf) = sp_pr.child("solidFill") {
        return resolve_dml_color(sf, theme).map(FillSpec::Solid);
    }
    if let Some(fill_ref) = style.and_then(|s| s.child("fillRef")) {
        let idx = fill_ref
            .attr("idx")
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or(0);
        if idx > 0 {
            return resolve_dml_color(fill_ref, theme).map(FillSpec::Solid);
        }
    }
    None
}

fn extract_shape_stroke(
    sp_pr: &Node,
    style: Option<&Node>,
    theme: &ThemeColors,
) -> Option<(Rgb, f64)> {
    if let Some(ln) = sp_pr.child("ln") {
        if ln.child("noFill").is_some() {
            return None;
        }
        let width = ln
            .attr("w")
            .and_then(|v| v.parse::<u64>().ok())
            .map_or(0.75, |emu| (emu as f64 / 12700.0).clamp(0.25, 36.0));
        if let Some(sf) = ln.child("solidFill")
            && let Some(rgb) = resolve_dml_color(sf, theme)
        {
            return Some((rgb, width));
        }
    }
    if let Some(ln_ref) = style.and_then(|s| s.child("lnRef")) {
        let idx = ln_ref
            .attr("idx")
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or(0);
        if idx > 0
            && let Some(rgb) = resolve_dml_color(ln_ref, theme)
        {
            return Some((rgb, 0.75));
        }
    }
    None
}

fn render_shape(
    canvas: &mut Canvas<'_>,
    page: usize,
    shape: &Node,
    ctx: &SlideContext<'_>,
    parent_xfrm: Affine,
    is_connector: bool,
) -> Result<()> {
    let ph_key = placeholder_key(shape);
    let sp_pr = shape.child("spPr");

    let bx = match sp_pr.and_then(|p| p.child("xfrm")) {
        Some(x) => parse_xfrm(x)?,
        None => ph_key
            .as_ref()
            .and_then(|k| ctx.resolve_placeholder_xfrm(k))
            .ok_or(Error::Unsupported("inherited slide geometry"))?,
    };

    if sp_pr.and_then(|p| p.child("custGeom")).is_some() {
        return Err(Error::Unsupported("custom shape geometry"));
    }

    let prst = sp_pr
        .and_then(|p| p.child("prstGeom"))
        .and_then(|g| g.attr("prst"))
        .map(str::to_owned)
        .or_else(|| {
            ph_key.as_ref().and_then(|k| {
                ctx.layout
                    .and_then(|l| match_placeholder(&l.placeholders, k))
                    .and_then(|p| p.prst.clone())
                    .or_else(|| {
                        ctx.master
                            .and_then(|m| match_placeholder(&m.placeholders, k))
                            .and_then(|p| p.prst.clone())
                    })
            })
        })
        .unwrap_or_else(|| {
            if is_connector {
                "line".to_owned()
            } else {
                "rect".to_owned()
            }
        });

    let is_line = matches!(prst.as_str(), "line" | "straightConnector1");
    let rb = resolve_box(bx, parent_xfrm, ctx.slide_w, ctx.slide_h, is_line)?;

    // Resolve fill and stroke (shape > layout ph > master ph).
    let fill = sp_pr
        .and_then(|p| extract_shape_fill(p, shape.child("style"), ctx.theme))
        .or_else(|| {
            ph_key.as_ref().and_then(|k| {
                ctx.layout
                    .and_then(|l| match_placeholder(&l.placeholders, k))
                    .and_then(|p| p.fill)
                    .or_else(|| {
                        ctx.master
                            .and_then(|m| match_placeholder(&m.placeholders, k))
                            .and_then(|p| p.fill)
                    })
            })
        })
        .and_then(|spec| match spec {
            FillSpec::None => None,
            FillSpec::Solid(rgb) => Some(rgb),
        });
    let stroke = sp_pr
        .and_then(|p| extract_shape_stroke(p, shape.child("style"), ctx.theme))
        .or_else(|| {
            ph_key.as_ref().and_then(|k| {
                ctx.layout
                    .and_then(|l| match_placeholder(&l.placeholders, k))
                    .and_then(|p| p.stroke)
                    .or_else(|| {
                        ctx.master
                            .and_then(|m| match_placeholder(&m.placeholders, k))
                            .and_then(|p| p.stroke)
                    })
            })
        });

    let adj = sp_pr
        .and_then(|p| p.child("prstGeom"))
        .and_then(|g| g.child("avLst"))
        .and_then(|av| av.child("gd"))
        .and_then(|gd| gd.attr("fmla"))
        .and_then(|f| f.strip_prefix("val "))
        .and_then(|v| v.parse::<f64>().ok())
        .map(|v| (v / 100_000.0).clamp(0.0, 0.5));

    // 1. Paint shape geometry (fill then stroke).
    if is_line {
        if let Some((color, width)) = stroke {
            let p1 = rb.local_to_pdf(-rb.w * 0.5, -rb.h * 0.5, ctx.slide_h);
            let p2 = rb.local_to_pdf(rb.w * 0.5, rb.h * 0.5, ctx.slide_h);
            canvas.line(page, p1, p2, width, color)?;
        }
    } else if fill.is_some() || stroke.is_some() {
        paint_preset_shape(canvas, page, rb, ctx.slide_h, &prst, adj, fill, stroke)?;
    }

    // 2. Paint text body on top of shape.
    if let Some(tx_body) = shape.child("txBody") {
        let shape_lst = tx_body
            .child("lstStyle")
            .map(|ls| parse_list_style(ls, ctx.theme))
            .transpose()?;
        let inherited = ctx.resolve_placeholder_style(ph_key.as_ref(), shape_lst.as_ref());
        let pdf_rect = rb.to_pdf_rect(ctx.slide_h);
        paint_text_body(canvas, page, tx_body, pdf_rect, &inherited, ctx)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn paint_preset_shape(
    canvas: &mut Canvas<'_>,
    page: usize,
    rb: ResolvedBox,
    slide_h: f64,
    prst: &str,
    adj: Option<f64>,
    fill: Option<Rgb>,
    stroke: Option<(Rgb, f64)>,
) -> Result<()> {
    let unrotated = rb.rot_deg.abs() < 1e-3;
    // Fast vector path for axis-aligned rectangles.
    if prst == "rect" && unrotated {
        let rect = rb.to_pdf_rect(slide_h);
        if let Some(bg) = fill {
            canvas.rect(page, rect, bg, true)?;
        }
        if let Some((col, w)) = stroke {
            canvas.stroke_rect(page, rect, w, col)?;
        }
        return Ok(());
    }

    let hw = rb.w * 0.5;
    let hh = rb.h * 0.5;
    let pdf_center = [rb.cx, slide_h - rb.cy];
    let rot_ccw_rad = (-rb.rot_deg).to_radians();

    // Build outline vertices in PDF space + optional rasterized fill shape.
    let (outline_pts, fill_kind_poly): (Vec<[f64; 2]>, Option<Vec<[f64; 2]>>) = match prst {
        "ellipse" => {
            let n = 40;
            let pts: Vec<[f64; 2]> = (0..n)
                .map(|i| {
                    let a = 2.0 * std::f64::consts::PI * (i as f64) / (n as f64);
                    rb.local_to_pdf(hw * a.cos(), hh * a.sin(), slide_h)
                })
                .collect();
            (pts, None)
        }
        "roundRect" => {
            let r = (rb.w.min(rb.h) * adj.unwrap_or(0.16667)).min(hw).min(hh);
            let pts = rounded_rect_points(rb, r, slide_h);
            (pts, None)
        }
        _ => {
            let local_poly = preset_polygon_local(prst, hw, hh);
            let pts: Vec<[f64; 2]> = local_poly
                .iter()
                .map(|&[lx, ly]| rb.local_to_pdf(lx, ly, slide_h))
                .collect();
            (pts.clone(), Some(pts))
        }
    };

    if let Some(bg) = fill {
        let (mut min_x, mut min_y) = (f64::INFINITY, f64::INFINITY);
        let (mut max_x, mut max_y) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
        for &[px, py] in &outline_pts {
            min_x = min_x.min(px);
            min_y = min_y.min(py);
            max_x = max_x.max(px);
            max_y = max_y.max(py);
        }
        let bw = (max_x - min_x).max(1.0);
        let bh = (max_y - min_y).max(1.0);
        let bounds = [min_x, min_y, bw, bh];
        let shape_fill = if prst == "ellipse" {
            FillShape::Ellipse
        } else if prst == "roundRect" {
            let r = (rb.w.min(rb.h) * adj.unwrap_or(0.16667)).min(hw).min(hh);
            FillShape::RoundRect {
                radius_x: r,
                radius_y: r,
            }
        } else {
            FillShape::Polygon(fill_kind_poly.as_deref().unwrap_or(&outline_pts))
        };
        let g_idx = canvas.embed_filled_shape(
            bounds,
            pdf_center,
            [rb.w, rb.h],
            rot_ccw_rad,
            shape_fill,
            bg,
        )?;
        canvas.draw_graphic(page, g_idx, bounds)?;
    }

    if let Some((col, w)) = stroke
        && outline_pts.len() >= 2
    {
        for i in 0..outline_pts.len() {
            let a = outline_pts[i];
            let b = outline_pts[(i + 1) % outline_pts.len()];
            canvas.line(page, a, b, w, col)?;
        }
    }
    Ok(())
}

fn rounded_rect_points(rb: ResolvedBox, r: f64, slide_h: f64) -> Vec<[f64; 2]> {
    let hw = rb.w * 0.5;
    let hh = rb.h * 0.5;
    let ix = (hw - r).max(0.0);
    let iy = (hh - r).max(0.0);
    let corners = [
        (ix, -iy, -std::f64::consts::FRAC_PI_2, 0.0),
        (ix, iy, 0.0, std::f64::consts::FRAC_PI_2),
        (-ix, iy, std::f64::consts::FRAC_PI_2, std::f64::consts::PI),
        (-ix, -iy, std::f64::consts::PI, 1.5 * std::f64::consts::PI),
    ];
    let steps = 6;
    let mut pts = Vec::with_capacity(4 * (steps + 1));
    for (cx, cy, a0, a1) in corners {
        for s in 0..=steps {
            let a = a0 + (a1 - a0) * (s as f64 / steps as f64);
            pts.push(rb.local_to_pdf(cx + r * a.cos(), cy + r * a.sin(), slide_h));
        }
    }
    pts
}

fn preset_polygon_local(prst: &str, hw: f64, hh: f64) -> Vec<[f64; 2]> {
    match prst {
        "triangle" => vec![[0.0, -hh], [hw, hh], [-hw, hh]],
        "rtTriangle" => vec![[-hw, -hh], [hw, hh], [-hw, hh]],
        "diamond" => vec![[0.0, -hh], [hw, 0.0], [0.0, hh], [-hw, 0.0]],
        "parallelogram" => {
            let s = hw * 0.35;
            vec![[-hw + s, -hh], [hw, -hh], [hw - s, hh], [-hw, hh]]
        }
        "trapezoid" => {
            let s = hw * 0.3;
            vec![[-hw + s, -hh], [hw - s, -hh], [hw, hh], [-hw, hh]]
        }
        "pentagon" => regular_poly(5, hw, hh, -std::f64::consts::FRAC_PI_2),
        "hexagon" => regular_poly(6, hw, hh, 0.0),
        "octagon" => regular_poly(8, hw, hh, std::f64::consts::FRAC_PI_8),
        "chevron" => {
            let tip = hw * 0.4;
            vec![
                [-hw, -hh],
                [hw - tip, -hh],
                [hw, 0.0],
                [hw - tip, hh],
                [-hw, hh],
                [-hw + tip, 0.0],
            ]
        }
        "rightArrow" => {
            let shaft = hh * 0.5;
            let head = hw * 0.35;
            vec![
                [-hw, -shaft],
                [hw - head, -shaft],
                [hw - head, -hh],
                [hw, 0.0],
                [hw - head, hh],
                [hw - head, shaft],
                [-hw, shaft],
            ]
        }
        "leftArrow" => {
            let shaft = hh * 0.5;
            let head = hw * 0.35;
            vec![
                [hw, -shaft],
                [-hw + head, -shaft],
                [-hw + head, -hh],
                [-hw, 0.0],
                [-hw + head, hh],
                [-hw + head, shaft],
                [hw, shaft],
            ]
        }
        "upArrow" => {
            let shaft = hw * 0.5;
            let head = hh * 0.35;
            vec![
                [0.0, -hh],
                [hw, -hh + head],
                [shaft, -hh + head],
                [shaft, hh],
                [-shaft, hh],
                [-shaft, -hh + head],
                [-hw, -hh + head],
            ]
        }
        "downArrow" => {
            let shaft = hw * 0.5;
            let head = hh * 0.35;
            vec![
                [-shaft, -hh],
                [shaft, -hh],
                [shaft, hh - head],
                [hw, hh - head],
                [0.0, hh],
                [-hw, hh - head],
                [-shaft, hh - head],
            ]
        }
        "plus" => {
            let ax = hw * 0.35;
            let ay = hh * 0.35;
            vec![
                [-ax, -hh],
                [ax, -hh],
                [ax, -ay],
                [hw, -ay],
                [hw, ay],
                [ax, ay],
                [ax, hh],
                [-ax, hh],
                [-ax, ay],
                [-hw, ay],
                [-hw, -ay],
                [-ax, -ay],
            ]
        }
        _ => vec![[-hw, -hh], [hw, -hh], [hw, hh], [-hw, hh]],
    }
}

fn regular_poly(n: usize, hw: f64, hh: f64, start_angle: f64) -> Vec<[f64; 2]> {
    (0..n)
        .map(|i| {
            let a = start_angle + 2.0 * std::f64::consts::PI * (i as f64) / (n as f64);
            [hw * a.cos(), hh * a.sin()]
        })
        .collect()
}

fn render_picture(
    canvas: &mut Canvas<'_>,
    pkg: &mut Package<'_>,
    page: usize,
    shape: &Node,
    rels: &Relations,
    ctx: &SlideContext<'_>,
    parent_xfrm: Affine,
) -> Result<()> {
    let fill = shape.child("blipFill").ok_or_else(invalid)?;
    let blip = fill.child("blip").ok_or_else(invalid)?;
    if blip.rel_link().is_some() {
        return Err(Error::Unsupported("external image"));
    }
    let key = blip.rel_embed().ok_or_else(invalid)?;
    let target = rels.target(key)?.to_owned();
    let crop = parse_src_rect(fill.child("srcRect"))?;

    let ph_key = placeholder_key(shape);
    let bx = match shape.child("spPr").and_then(|p| p.child("xfrm")) {
        Some(x) => parse_xfrm(x)?,
        None => ph_key
            .as_ref()
            .and_then(|k| ctx.resolve_placeholder_xfrm(k))
            .ok_or(Error::Unsupported("inherited slide geometry"))?,
    };
    let rb = resolve_box(bx, parent_xfrm, ctx.slide_w, ctx.slide_h, false)?;

    let data = pkg.read(&target)?;
    let (g_idx, placement) = canvas.embed_transformed_image(
        &data,
        rb.unrotated_rect(),
        ctx.slide_h,
        ImageTransform {
            crop,
            rot_deg: rb.rot_deg,
            flip_h: rb.flip_h,
            flip_v: rb.flip_v,
        },
    )?;
    canvas.draw_graphic_placed(page, g_idx, placement)
}

fn render_graphic_frame(
    canvas: &mut Canvas<'_>,
    pkg: &mut Package<'_>,
    page: usize,
    frame: &Node,
    rels: &Relations,
    ctx: &SlideContext<'_>,
    parent_xfrm: Affine,
) -> Result<()> {
    let ph_key = placeholder_key(frame);
    let bx = match frame.child("xfrm") {
        Some(x) => parse_xfrm(x)?,
        None => ph_key
            .as_ref()
            .and_then(|k| ctx.resolve_placeholder_xfrm(k))
            .ok_or(Error::Unsupported("inherited slide geometry"))?,
    };
    let rb = resolve_box(bx, parent_xfrm, ctx.slide_w, ctx.slide_h, false)?;
    let pdf_rect = rb.to_pdf_rect(ctx.slide_h);

    let gdata = frame
        .child("graphic")
        .and_then(|g| g.child("graphicData"))
        .ok_or_else(invalid)?;
    if let Some(tbl) = gdata.child("tbl") {
        render_slide_table(canvas, page, tbl, pdf_rect, ctx)
    } else if let Some(ch) = gdata.child("chart") {
        let rid = ch.relation()?;
        let target = rels.target(rid)?.to_owned();
        let chart_space = pkg.xml_with_policy(&target, "chartSpace", XmlPolicy::Chart)?;
        render_chart(canvas, page, pdf_rect, &chart_space, ctx.theme)
    } else {
        Err(Error::Unsupported("slide graphicFrame"))
    }
}

fn render_slide_table(
    canvas: &mut Canvas<'_>,
    page: usize,
    tbl: &Node,
    [tx, ty, tw, th]: [f64; 4],
    ctx: &SlideContext<'_>,
) -> Result<()> {
    let mut col_widths = Vec::new();
    if let Some(grid) = tbl.child("tblGrid") {
        for gc in grid.named("gridCol") {
            if col_widths.len() >= MAX_TABLE_COLS {
                return Err(Error::Limit("slide table columns"));
            }
            col_widths.push(emu_u64(gc, "w")?);
        }
    }
    if col_widths.is_empty() {
        return Err(invalid());
    }
    let sum_w: f64 = col_widths.iter().sum();
    if sum_w <= 0.0 {
        return Err(invalid());
    }
    if (sum_w - tw).abs() > 1.0 && tw > 0.0 {
        let scale = tw / sum_w;
        for w in &mut col_widths {
            *w *= scale;
        }
    }

    let rows: Vec<&Node> = tbl.named("tr").collect();
    if rows.is_empty() || rows.len() > MAX_TABLE_ROWS {
        return Err(Error::Limit("slide table rows"));
    }
    let mut row_heights = Vec::with_capacity(rows.len());
    for tr in &rows {
        let h = emu_u64(tr, "h")?;
        row_heights.push(h.max(12.0));
    }

    let mut x_cols = Vec::with_capacity(col_widths.len() + 1);
    let mut acc_x = tx;
    for &w in &col_widths {
        x_cols.push(acc_x);
        acc_x += w;
    }
    x_cols.push(acc_x);

    let mut y_top = ty + th;
    let default_styles = TextStyleLevels::default();

    for (r_idx, tr) in rows.iter().enumerate() {
        let row_h = row_heights[r_idx];
        let cells: Vec<&Node> = tr.named("tc").collect();
        for (c_idx, tc) in cells.iter().enumerate() {
            if c_idx >= col_widths.len() {
                break;
            }
            if tc.boolean("hMerge", false)? || tc.boolean("vMerge", false)? {
                continue;
            }
            let col_span = tc
                .attr("gridSpan")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(1)
                .max(1);
            let row_span = tc
                .attr("rowSpan")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(1)
                .max(1);
            if c_idx
                .checked_add(col_span)
                .is_none_or(|end| end > col_widths.len())
                || r_idx
                    .checked_add(row_span)
                    .is_none_or(|end| end > rows.len())
            {
                return Err(Error::Invalid("slide table span out of range".into()));
            }
            let cx = x_cols[c_idx];
            let cw = x_cols[c_idx + col_span] - cx;
            let ch: f64 = row_heights[r_idx..r_idx + row_span].iter().sum();
            let cy = y_top - ch;
            if cy < -0.5 {
                return Err(Error::Unsupported("slide table overflow"));
            }

            let tc_pr = tc.child("tcPr");
            if let Some(bg) = tc_pr
                .and_then(|p| p.child("solidFill"))
                .and_then(|f| resolve_dml_color(f, ctx.theme))
            {
                canvas.rect(page, [cx, cy, cw, ch], bg, true)?;
            }

            // Cell borders (lnL/lnR/lnT/lnB) or default subtle border.
            let mut drew_any = false;
            if let Some(pr) = tc_pr {
                for (tag, p1, p2) in [
                    ("lnL", [cx, cy], [cx, cy + ch]),
                    ("lnR", [cx + cw, cy], [cx + cw, cy + ch]),
                    ("lnT", [cx, cy + ch], [cx + cw, cy + ch]),
                    ("lnB", [cx, cy], [cx + cw, cy]),
                ] {
                    if let Some(ln) = pr.child(tag) {
                        drew_any = true;
                        if ln.child("noFill").is_none()
                            && let Some(col) = ln
                                .child("solidFill")
                                .and_then(|f| resolve_dml_color(f, ctx.theme))
                        {
                            let w = ln
                                .attr("w")
                                .and_then(|v| v.parse::<u64>().ok())
                                .map_or(0.75, |e| (e as f64 / 12700.0).clamp(0.25, 12.0));
                            canvas.line(page, p1, p2, w, col)?;
                        }
                    }
                }
            }
            if !drew_any {
                canvas.stroke_rect(page, [cx, cy, cw, ch], 0.5, [0.75, 0.75, 0.75])?;
            }

            if let Some(tb) = tc.child("txBody") {
                const MAX_MARGIN_EMU: u64 = 18_288_000; // 20 inches
                let cell_margin = |key: &str, default: f64| -> Result<f64> {
                    match tc_pr.and_then(|p| p.attr(key)) {
                        None => Ok(default),
                        Some(v) => {
                            let emu = v.parse::<u64>().map_err(|_| invalid())?;
                            if emu > MAX_MARGIN_EMU {
                                return Err(Error::Invalid(
                                    "slide table cell margin out of range".into(),
                                ));
                            }
                            Ok(emu as f64 / 12700.0)
                        }
                    }
                };
                let mar_l = cell_margin("marL", 4.0)?;
                let mar_r = cell_margin("marR", 4.0)?;
                let mar_t = cell_margin("marT", 2.0)?;
                let mar_b = cell_margin("marB", 2.0)?;
                let inner_w = cw - mar_l - mar_r;
                let inner_h = ch - mar_t - mar_b;
                if inner_w < 2.0 || inner_h < 2.0 {
                    return Err(Error::Unsupported("narrow table cell"));
                }
                paint_text_body_inner(
                    canvas,
                    page,
                    tb,
                    [cx + mar_l, cy + mar_b, inner_w, inner_h],
                    tc_pr.and_then(|p| p.token("anchor")),
                    &default_styles,
                    ctx,
                    11.0,
                )?;
            }
        }
        y_top -= row_h;
    }
    Ok(())
}

fn paint_text_body(
    canvas: &mut Canvas<'_>,
    page: usize,
    body: &Node,
    [x, y, w, h]: [f64; 4],
    inherited: &TextStyleLevels,
    ctx: &SlideContext<'_>,
) -> Result<()> {
    let body_pr = body.child("bodyPr");
    let inset = |key: &str| -> f64 {
        body_pr
            .and_then(|b| b.attr(key))
            .and_then(|v| v.parse::<u64>().ok())
            .map_or(0.0, |e| e as f64 / 12700.0)
    };
    let l_ins = inset("lIns");
    let r_ins = inset("rIns");
    let t_ins = inset("tIns");
    let b_ins = inset("bIns");
    let inner_w = w - l_ins - r_ins;
    let inner_h = h - t_ins - b_ins;
    if inner_w < 2.0 || inner_h < 2.0 {
        return Err(Error::Unsupported("narrow text box"));
    }
    let anchor = body_pr.and_then(|b| b.token("anchor"));
    paint_text_body_inner(
        canvas,
        page,
        body,
        [x + l_ins, y + b_ins, inner_w, inner_h],
        anchor,
        inherited,
        ctx,
        14.0,
    )
}

#[allow(clippy::too_many_arguments)]
fn paint_text_body_inner(
    canvas: &mut Canvas<'_>,
    page: usize,
    body: &Node,
    [x, y, w, h]: [f64; 4],
    anchor: Option<&str>,
    inherited: &TextStyleLevels,
    ctx: &SlideContext<'_>,
    fallback_size: f64,
) -> Result<()> {
    struct MeasuredSlidePara {
        lines: Vec<crate::text::WrappedLine>,
        empty_h: f64,
        align: Align,
        mar_l: f64,
        spc_bef: f64,
        spc_aft: f64,
        line_mult: f64,
        bullet: Option<(String, RunStyle)>,
    }

    let mut paras = Vec::new();
    let mut total_h = 0.0_f64;
    let mut auto_num = [0u32; 9];

    for p in body.named("p") {
        let p_pr = p.child("pPr");
        let lvl = p_pr
            .and_then(|n| n.attr("lvl"))
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(0)
            .min(8);
        let mut def = inherited.levels[lvl].clone();
        if let Some(pp) = p_pr {
            def.merge(&parse_p_pr_defaults(pp, ctx.theme)?);
        }

        let align = def.align.unwrap_or(Align::Left);
        let mar_l = def.mar_l.unwrap_or(0.0).min((w - 8.0).max(0.0));
        let default_size = def.size.unwrap_or(fallback_size);
        let base_run = RunStyle {
            family: def.family.clone(),
            size: default_size,
            bold: def.bold.unwrap_or(false),
            italic: def.italic.unwrap_or(false),
            underline: false,
            strike: false,
            color: def.color.unwrap_or(BLACK),
            highlight: None,
        };

        let spc_bef = parse_dml_spacing(p_pr.and_then(|n| n.child("spcBef")), default_size);
        let spc_aft = parse_dml_spacing(p_pr.and_then(|n| n.child("spcAft")), default_size);
        let line_mult = parse_dml_line_mult(p_pr.and_then(|n| n.child("lnSpc"))).unwrap_or(1.2);

        // Bullet or auto-number prefix.
        let bullet_str = if let Some(pp) = p_pr
            && pp.child("buAutoNum").is_some()
        {
            auto_num[lvl] += 1;
            Some(format!("{}. ", auto_num[lvl]))
        } else if let Some(BulletSpec::Char(ch)) = def.bullet {
            let clean = if ch.chars().all(|c| !('\u{E000}'..='\u{F8FF}').contains(&c)) {
                ch
            } else {
                "•".to_owned()
            };
            Some(format!("{clean} "))
        } else {
            None
        };

        let mut runs: Vec<StyledRun> = Vec::new();
        let mut text_bytes = 0usize;
        for child in &p.children {
            match child.name.as_str() {
                "r" => {
                    let style = parse_dml_run_style(child.child("rPr"), &base_run, ctx.theme)?;
                    for sub in &child.children {
                        if sub.name == "t" {
                            text_bytes += sub.text.len();
                            if text_bytes > 65_535 {
                                return Err(Error::Limit("slide text"));
                            }
                            push_slide_run(&mut runs, &sub.text, &style);
                        }
                    }
                }
                "fld" => {
                    let style = parse_dml_run_style(child.child("rPr"), &base_run, ctx.theme)?;
                    let val = if child.attr("type") == Some("slidenum") {
                        ctx.slide_number.to_string()
                    } else {
                        child
                            .child("t")
                            .map_or_else(String::new, |t| t.text.clone())
                    };
                    push_slide_run(&mut runs, &val, &style);
                }
                "br" => {
                    push_slide_run(&mut runs, "\n", &base_run);
                }
                _ => (),
            }
        }

        // Blank paragraph: reserve a consistent line height in both measurement and drawing.
        if runs.is_empty() && p.child("r").is_none() && p.child("fld").is_none() {
            let empty_h = default_size * line_mult;
            total_h += spc_bef + empty_h + spc_aft;
            paras.push(MeasuredSlidePara {
                lines: Vec::new(),
                empty_h,
                align,
                mar_l,
                spc_bef,
                spc_aft,
                line_mult,
                bullet: None,
            });
            continue;
        }

        let eff_w = (w - mar_l).max(2.0);
        let lines = wrap_runs(&canvas.catalog, &runs, default_size, eff_w, eff_w)?;
        let mut ph = spc_bef + spc_aft;
        for line in &lines {
            ph += line.max_size * line_mult;
        }
        total_h += ph;
        paras.push(MeasuredSlidePara {
            lines,
            empty_h: 0.0,
            align,
            mar_l,
            spc_bef,
            spc_aft,
            line_mult,
            bullet: bullet_str.map(|b| (b, base_run)),
        });
    }

    if paras.is_empty() {
        return Ok(());
    }

    // Strict overflow check (matching existing `slides.rs` behavior).
    if total_h > h + 0.5 {
        return Err(Error::Unsupported("slide text overflow"));
    }

    let extra_v = (h - total_h).max(0.0);
    let mut top = match anchor {
        Some("ctr") => y + h - extra_v * 0.5,
        Some("b") => y + h - extra_v,
        _ => y + h,
    };

    for mp in &paras {
        top -= mp.spc_bef;
        let eff_x = x + mp.mar_l;
        let eff_w = (w - mp.mar_l).max(2.0);
        if mp.lines.is_empty() {
            top -= mp.empty_h;
        }
        for (li, line) in mp.lines.iter().enumerate() {
            let baseline = top - line.max_size;
            if baseline < y - 0.5 {
                return Err(Error::Unsupported("slide text overflow"));
            }
            if li == 0
                && let Some((b_text, b_style)) = &mp.bullet
            {
                let font = canvas.catalog.resolve(
                    b_style.family.as_deref(),
                    b_style.bold,
                    b_style.italic,
                    b_text,
                )?;
                let bw = canvas.catalog.width(font, b_text, b_style.size)?;
                let bx = (eff_x - bw).max(x);
                canvas.text(
                    page,
                    font,
                    b_style.size,
                    [bx, baseline],
                    b_style.color,
                    b_text,
                )?;
            }
            canvas.draw_wrapped_line(page, line, eff_x, baseline, eff_w, mp.align)?;
            top -= line.max_size * mp.line_mult;
        }
        top -= mp.spc_aft;
    }

    Ok(())
}

fn push_slide_run(runs: &mut Vec<StyledRun>, text: &str, style: &RunStyle) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = runs.last_mut()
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

fn parse_dml_run_style(
    rpr: Option<&Node>,
    base: &RunStyle,
    theme: &ThemeColors,
) -> Result<RunStyle> {
    let mut s = base.clone();
    let Some(rpr) = rpr else {
        return Ok(s);
    };
    if let Some(raw) = rpr.attr("sz") {
        let sz = f64::from(raw.trim().parse::<u32>().map_err(|_| invalid())?) / 100.0;
        if !(1.0..=400.0).contains(&sz) {
            return Err(Error::Limit("slide font size"));
        }
        s.size = sz;
    }
    if rpr.attr("b").is_some() {
        s.bold = rpr.boolean("b", s.bold)?;
    }
    if rpr.attr("i").is_some() {
        s.italic = rpr.boolean("i", s.italic)?;
    }
    if let Some(u) = rpr.token("u") {
        s.underline = u != "none";
    }
    if let Some(st) = rpr.token("strike") {
        s.strike = st != "noStrike";
    }
    if let Some(fill) = rpr.child("solidFill")
        && let Some(rgb) = resolve_dml_color(fill, theme)
    {
        s.color = rgb;
    }
    if let Some(hl) = rpr.child("highlight")
        && let Some(rgb) = resolve_dml_color(hl, theme)
    {
        s.highlight = Some(rgb);
    }
    if let Some(latin) = rpr.child("latin").and_then(|l| l.attr("typeface"))
        && let Some(resolved) = theme.resolve_font(latin)
    {
        s.family = Some(resolved.to_owned());
    }
    Ok(s)
}

fn parse_dml_spacing(node: Option<&Node>, font_size: f64) -> f64 {
    let Some(n) = node else {
        return 0.0;
    };
    if let Some(pts) = n
        .child("spcPts")
        .and_then(|c| c.attr("val"))
        .and_then(|v| v.parse::<u32>().ok())
    {
        return (f64::from(pts) / 100.0).clamp(0.0, 200.0);
    }
    if let Some(pct) = n
        .child("spcPct")
        .and_then(|c| c.attr("val"))
        .and_then(|v| v.parse::<u32>().ok())
    {
        return (font_size * f64::from(pct) / 100_000.0).clamp(0.0, 200.0);
    }
    0.0
}

fn parse_dml_line_mult(node: Option<&Node>) -> Option<f64> {
    let n = node?;
    if let Some(pct) = n
        .child("spcPct")
        .and_then(|c| c.attr("val"))
        .and_then(|v| v.parse::<u32>().ok())
    {
        return Some((f64::from(pct) / 100_000.0 * 1.2).clamp(0.8, 5.0));
    }
    None
}
