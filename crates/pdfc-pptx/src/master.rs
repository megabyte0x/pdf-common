//! Masters and layouts (ECMA-376 Part 1, 19.3.1.42 `sldMaster`,
//! 19.3.1.39 `sldLayout`, 19.3.1.36 `ph`).
//!
//! The package always holds one slide master carrying the text styles and
//! the default blank layout. Every custom master defined by the caller
//! becomes a further layout of that master, with its own background,
//! fixed objects, placeholders and slide-number position.

use crate::PptxError;
use crate::rels::DrawCtx;
use crate::shape::{Transform, write_xfrm};
use crate::slide::{
    Background, Object, SP_TREE_START, SlideNumber, write_background, write_objects,
};
use crate::text::{ParagraphProps, Run, RunStyle, Styled, TextBody, write_paragraphs};
use crate::units::Rect;
use crate::xml::{NS_A, NS_P, NS_R, Xml};

/// The role of a placeholder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PlaceholderKind {
    /// The slide title.
    Title,
    /// Body text.
    #[default]
    Body,
    /// A picture frame (shows its prompt until filled in an editor).
    Picture,
}

/// A placeholder on a custom master, filled per slide with
/// [`Slide::add_placeholder_text`](crate::Slide::add_placeholder_text).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Placeholder {
    /// Name used to fill it from slides; unique per master.
    pub name: String,
    /// Role.
    pub kind: PlaceholderKind,
    /// Position and size.
    pub rect: Rect,
    /// Prompt shown in an editor while empty.
    pub prompt: Option<String>,
    /// Default formatting of the text put in it.
    pub text: TextBody,
}

impl Placeholder {
    /// A placeholder.
    #[must_use]
    pub fn new(name: impl Into<String>, kind: PlaceholderKind, rect: Rect) -> Self {
        Self {
            name: name.into(),
            kind,
            rect,
            ..Self::default()
        }
    }

    /// Sets the prompt.
    #[must_use]
    pub fn prompt(mut self, prompt: impl Into<String>) -> Self {
        self.prompt = Some(prompt.into());
        self
    }
}

impl Styled for Placeholder {
    fn run_style_mut(&mut self) -> &mut RunStyle {
        &mut self.text.style
    }
}

/// A custom master: a named layout with a background, fixed objects
/// (shapes, pictures, tables), placeholders and a slide number.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SlideMaster {
    /// Layout name.
    pub name: String,
    /// Background of slides using it.
    pub background: Option<Background>,
    /// Placeholders.
    pub placeholders: Vec<Placeholder>,
    /// Slide-number position on slides using it.
    pub slide_number: Option<SlideNumber>,
    pub(crate) objects: Vec<Object>,
}

impl SlideMaster {
    /// An empty master called `name`.
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Self::default()
        }
    }

    /// Sets the background.
    #[must_use]
    pub fn background(mut self, background: Background) -> Self {
        self.background = Some(background);
        self
    }

    /// Adds a fixed object; charts and placeholder fills are not allowed.
    ///
    /// # Errors
    ///
    /// [`PptxError::UnsupportedOnMaster`] for a chart or placeholder fill.
    pub fn object(mut self, object: Object) -> Result<Self, PptxError> {
        match object {
            Object::Chart(_) => return Err(PptxError::UnsupportedOnMaster("a chart")),
            Object::Placeholder { .. } => {
                return Err(PptxError::UnsupportedOnMaster("a placeholder fill"));
            }
            other => self.objects.push(other),
        }
        Ok(self)
    }

    /// Adds a placeholder.
    #[must_use]
    pub fn placeholder(mut self, placeholder: Placeholder) -> Self {
        self.placeholders.push(placeholder);
        self
    }

    /// Shows the slide number on every slide using this master.
    #[must_use]
    pub fn slide_number(mut self, number: SlideNumber) -> Self {
        self.slide_number = Some(number);
        self
    }

    /// The fixed objects.
    #[must_use]
    pub fn objects(&self) -> &[Object] {
        &self.objects
    }
}

/// `idx` of the slide-number placeholder (the usual value).
pub(crate) const SLIDE_NUMBER_IDX: i64 = 12;
/// First `idx` of custom placeholders.
const CUSTOM_IDX_BASE: i64 = 100;

/// Writes `<p:ph>` for the `index`-th placeholder of a layout.
pub(crate) fn write_ph(x: &mut Xml, kind: PlaceholderKind, index: usize) {
    match kind {
        PlaceholderKind::Title => x.raw("<p:ph type=\"title\"/>"),
        PlaceholderKind::Body | PlaceholderKind::Picture => {
            x.raw(if kind == PlaceholderKind::Body {
                "<p:ph type=\"body\""
            } else {
                "<p:ph type=\"pic\""
            });
            x.attr_int("idx", CUSTOM_IDX_BASE + index as i64);
            x.raw("/>");
        }
    }
}

/// The three namespaces of `PresentationML` parts.
pub(crate) fn write_namespaces(x: &mut Xml) {
    x.raw(" xmlns:a=\"");
    x.raw(NS_A);
    x.raw("\" xmlns:r=\"");
    x.raw(NS_R);
    x.raw("\" xmlns:p=\"");
    x.raw(NS_P);
    x.raw("\"");
}

/// A layout's or slide's slide-number placeholder holding the field.
pub(crate) fn write_slide_number_ph(
    x: &mut Xml,
    number: Option<&SlideNumber>,
    ctx: &mut DrawCtx<'_>,
) -> Result<(), PptxError> {
    let id = ctx.shape_id();
    x.raw("<p:sp><p:nvSpPr><p:cNvPr");
    x.attr_int("id", i64::from(id));
    x.raw(" name=\"Slide Number Placeholder\"/><p:cNvSpPr><a:spLocks noGrp=\"1\"/></p:cNvSpPr><p:nvPr><p:ph type=\"sldNum\" sz=\"quarter\"");
    x.attr_int("idx", SLIDE_NUMBER_IDX);
    x.raw("/></p:nvPr></p:nvSpPr>");
    let style = number.map(|n| n.style.clone()).unwrap_or_default();
    match number {
        Some(n) => {
            x.raw("<p:spPr>");
            let f = n.rect.resolve(ctx.slide_width_emu, ctx.slide_height_emu);
            write_xfrm(x, "a:xfrm", f, Transform::default());
            x.raw("</p:spPr>");
        }
        None => x.raw("<p:spPr/>"),
    }
    let mut run = Run::slide_number();
    run.style = style;
    let body = TextBody {
        paragraphs: vec![crate::text::Paragraph {
            runs: vec![run],
            props: ParagraphProps {
                align: number.and_then(|n| n.align),
                ..ParagraphProps::default()
            },
        }],
        ..TextBody::default()
    };
    x.raw("<p:txBody><a:bodyPr/><a:lstStyle/>");
    write_paragraphs(x, &body, &[], &[], ctx)?;
    x.raw("</p:txBody></p:sp>");
    Ok(())
}

/// A layout part: the default blank layout when `master` is `None`.
pub(crate) fn layout_xml<'p>(
    master: Option<&'p SlideMaster>,
    ctx: &mut DrawCtx<'p>,
    max_table_cells: usize,
) -> Result<String, PptxError> {
    let mut x = Xml::document(4096);
    x.raw("<p:sldLayout");
    write_namespaces(&mut x);
    let Some(m) = master else {
        x.raw(" preserve=\"1\" type=\"blank\"><p:cSld name=\"Blank\">");
        x.raw(SP_TREE_START);
        x.raw("</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sldLayout>");
        return Ok(x.finish());
    };
    x.raw(" preserve=\"1\" userDrawn=\"1\"><p:cSld");
    x.attr("name", &m.name);
    x.raw(">");
    if let Some(bg) = &m.background {
        write_background(&mut x, bg, ctx)?;
    }
    x.raw(SP_TREE_START);
    write_objects(&mut x, &m.objects, &[], ctx, max_table_cells)?;
    for (i, ph) in m.placeholders.iter().enumerate() {
        write_layout_placeholder(&mut x, ph, i, ctx)?;
    }
    if let Some(n) = &m.slide_number {
        write_slide_number_ph(&mut x, Some(n), ctx)?;
    }
    x.raw("</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sldLayout>");
    Ok(x.finish())
}

fn write_layout_placeholder(
    x: &mut Xml,
    ph: &Placeholder,
    index: usize,
    ctx: &mut DrawCtx<'_>,
) -> Result<(), PptxError> {
    let id = ctx.shape_id();
    x.raw("<p:sp><p:nvSpPr><p:cNvPr");
    x.attr_int("id", i64::from(id));
    x.attr("name", &ph.name);
    x.raw("/><p:cNvSpPr><a:spLocks noGrp=\"1\"/></p:cNvSpPr><p:nvPr>");
    write_ph(x, ph.kind, index);
    x.raw("</p:nvPr></p:nvSpPr><p:spPr>");
    let f = ph.rect.resolve(ctx.slide_width_emu, ctx.slide_height_emu);
    write_xfrm(x, "a:xfrm", f, Transform::default());
    x.raw("</p:spPr><p:txBody>");
    crate::text::write_body_pr(x, &ph.text.body);
    // The list style carries the formatting slides inherit.
    x.raw("<a:lstStyle>");
    crate::text::write_run_props_level1(x, &ph.text, ctx)?;
    x.raw("</a:lstStyle>");
    let prompt = TextBody {
        paragraphs: vec![crate::text::Paragraph::text(
            ph.prompt.clone().unwrap_or_default(),
        )],
        ..TextBody::default()
    };
    write_paragraphs(x, &prompt, &[], &[], ctx)?;
    x.raw("</p:txBody></p:sp>");
    Ok(())
}

/// Color map from theme slots to their roles; the usual light mapping.
pub(crate) const CLR_MAP: &str = "bg1=\"lt1\" tx1=\"dk1\" bg2=\"lt2\" tx2=\"dk2\" accent1=\"accent1\" accent2=\"accent2\" accent3=\"accent3\" accent4=\"accent4\" accent5=\"accent5\" accent6=\"accent6\" hlink=\"hlink\" folHlink=\"folHlink\"";

/// First id of slide layouts in the master's list (ids of masters and
/// layouts share one space starting at 2^31).
pub(crate) const LAYOUT_ID_BASE: i64 = 2_147_483_649;
/// Id of the slide master.
pub(crate) const MASTER_ID: i64 = 2_147_483_648;

/// The slide master part; layouts are its relationships `rId1..=rIdN`,
/// the theme is `rId(N+1)`.
pub(crate) fn master_xml(layout_count: usize, size: (i64, i64)) -> String {
    let (w, h) = size;
    let mut x = Xml::document(8192);
    x.raw("<p:sldMaster");
    write_namespaces(&mut x);
    x.raw("><p:cSld><p:bg><p:bgRef idx=\"1001\"><a:schemeClr val=\"bg1\"/></p:bgRef></p:bg>");
    x.raw(SP_TREE_START);
    let margin_x = w / 12;
    let title = crate::units::Frame {
        x: margin_x,
        y: h / 24,
        w: w - 2 * margin_x,
        h: h / 6,
    };
    let body = crate::units::Frame {
        x: margin_x,
        y: h / 4,
        w: w - 2 * margin_x,
        h: h * 3 / 5,
    };
    let number = crate::units::Frame {
        x: w * 3 / 4,
        y: h * 9 / 10,
        w: w / 6,
        h: h / 18,
    };
    write_master_ph(
        &mut x,
        2,
        "Title Placeholder 1",
        "<p:ph type=\"title\"/>",
        title,
    );
    write_master_ph(
        &mut x,
        3,
        "Text Placeholder 2",
        "<p:ph type=\"body\" idx=\"1\"/>",
        body,
    );
    write_master_ph(
        &mut x,
        4,
        "Slide Number Placeholder 3",
        "<p:ph type=\"sldNum\" sz=\"quarter\" idx=\"12\"/>",
        number,
    );
    x.raw("</p:spTree></p:cSld><p:clrMap ");
    x.raw(CLR_MAP);
    x.raw("/><p:sldLayoutIdLst>");
    for i in 0..layout_count {
        x.raw("<p:sldLayoutId");
        x.attr_int("id", LAYOUT_ID_BASE + i as i64);
        crate::rels::write_rid(&mut x, "r:id", i as u32 + 1);
        x.raw("/>");
    }
    x.raw("</p:sldLayoutIdLst><p:txStyles>");
    crate::theme::write_text_styles(&mut x);
    x.raw("</p:txStyles></p:sldMaster>");
    x.finish()
}

fn write_master_ph(x: &mut Xml, id: i64, name: &str, ph: &str, f: crate::units::Frame) {
    x.raw("<p:sp><p:nvSpPr><p:cNvPr");
    x.attr_int("id", id);
    x.attr("name", name);
    x.raw("/><p:cNvSpPr><a:spLocks noGrp=\"1\"/></p:cNvSpPr><p:nvPr>");
    x.raw(ph);
    x.raw("</p:nvPr></p:nvSpPr><p:spPr>");
    write_xfrm(x, "a:xfrm", f, Transform::default());
    x.raw("<a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></p:spPr><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:endParaRPr lang=\"en-US\" dirty=\"0\"/></a:p></p:txBody></p:sp>");
}
