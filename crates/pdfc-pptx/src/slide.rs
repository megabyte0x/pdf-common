//! Slides and the objects placed on them (ECMA-376 Part 1, 19.3.1.38 `sld`).

use std::sync::Arc;

use crate::PptxError;
use crate::chart::Chart;
use crate::color::{Color, Fill};
use crate::image::{Image, ImageData, write_blip_fill, write_picture};
use crate::master::{Placeholder, PlaceholderKind};
use crate::rels::{DrawCtx, PendingChart};
use crate::shape::{Shape, write_shape};
use crate::table::{Table, write_table};
use crate::text::{Align, ParagraphProps, Run, RunStyle, TextBody, write_text_body};
use crate::units::Rect;
use crate::xml::Xml;

/// Identifies a slide layout: the default one, or one made by
/// [`Presentation::define_master`](crate::Presentation::define_master).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct LayoutId(pub(crate) usize);

impl LayoutId {
    /// The built-in blank layout.
    pub const DEFAULT: Self = Self(0);
}

/// A slide or master background.
#[derive(Clone, Debug, PartialEq)]
pub enum Background {
    /// A solid colour.
    Color(Color),
    /// A picture stretched over the slide.
    Image(ImageData),
}

/// Where and how to show the slide number.
#[derive(Clone, Debug, PartialEq)]
pub struct SlideNumber {
    /// Position of the number's text box.
    pub rect: Rect,
    /// Character formatting.
    pub style: RunStyle,
    /// Alignment in the box.
    pub align: Option<Align>,
}

impl Default for SlideNumber {
    /// Bottom-right corner of a 10-inch-wide slide, right aligned.
    fn default() -> Self {
        Self {
            rect: Rect::percent(85.0, 90.0, 12.0, 7.0),
            style: RunStyle::default(),
            align: Some(Align::Right),
        }
    }
}

/// A table on a slide, possibly one page of an auto-paged table.
#[derive(Clone, Debug, PartialEq)]
pub struct TableObject {
    pub(crate) table: Arc<Table>,
    /// Rows shown, or all of them.
    pub(crate) rows: Option<Vec<usize>>,
    /// Top edge override for continuation pages, in EMU.
    pub(crate) top_emu: Option<i64>,
}

impl TableObject {
    /// The full table.
    #[must_use]
    pub fn table(&self) -> &Table {
        &self.table
    }

    /// Indices of the rows shown on this slide.
    #[must_use]
    pub fn rows_shown(&self) -> Vec<usize> {
        self.rows
            .clone()
            .unwrap_or_else(|| (0..self.table.rows.len()).collect())
    }
}

/// Anything placed on a slide.
#[derive(Clone, Debug, PartialEq)]
#[allow(
    clippy::large_enum_variant,
    reason = "slides hold few objects; boxing shapes would only add allocations"
)]
pub enum Object {
    /// A shape, text box or line.
    Shape(Shape),
    /// A picture.
    Image(Image),
    /// A table.
    Table(TableObject),
    /// A chart.
    Chart(Box<Chart>),
    /// Text for a placeholder of the slide's layout, by name.
    Placeholder {
        /// Name of the layout's placeholder.
        name: String,
        /// The text.
        text: TextBody,
    },
}

/// One slide.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Slide {
    /// Layout (master) the slide is based on.
    pub layout: LayoutId,
    /// Background; the layout's when unset.
    pub background: Option<Background>,
    /// Speaker notes.
    pub notes: Option<String>,
    /// Slide number shown on this slide.
    pub slide_number: Option<SlideNumber>,
    /// Hidden in slide shows.
    pub hidden: bool,
    pub(crate) objects: Vec<Object>,
}

impl Slide {
    /// A blank slide on the default layout.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A blank slide on `layout`.
    #[must_use]
    pub fn with_layout(layout: LayoutId) -> Self {
        Self {
            layout,
            ..Self::default()
        }
    }

    /// The objects, in drawing order.
    #[must_use]
    pub fn objects(&self) -> &[Object] {
        &self.objects
    }

    /// Adds a shape, text box or line.
    pub fn add_shape(&mut self, shape: Shape) -> &mut Self {
        self.objects.push(Object::Shape(shape));
        self
    }

    /// Adds a text box holding `text` at `rect`.
    pub fn add_text(&mut self, rect: Rect, text: impl Into<TextBody>) -> &mut Self {
        self.add_shape(Shape::text_box(rect, text))
    }

    /// Adds a picture.
    pub fn add_image(&mut self, image: Image) -> &mut Self {
        self.objects.push(Object::Image(image));
        self
    }

    /// Adds a table.
    pub fn add_table(&mut self, table: Table) -> &mut Self {
        self.objects.push(Object::Table(TableObject {
            table: Arc::new(table),
            rows: None,
            top_emu: None,
        }));
        self
    }

    /// Adds a chart.
    pub fn add_chart(&mut self, chart: Chart) -> &mut Self {
        self.objects.push(Object::Chart(Box::new(chart)));
        self
    }

    /// Fills the layout placeholder called `name` with `text`.
    pub fn add_placeholder_text(
        &mut self,
        name: impl Into<String>,
        text: impl Into<TextBody>,
    ) -> &mut Self {
        self.objects.push(Object::Placeholder {
            name: name.into(),
            text: text.into(),
        });
        self
    }

    /// Sets the speaker notes.
    pub fn set_notes(&mut self, notes: impl Into<String>) -> &mut Self {
        self.notes = Some(notes.into());
        self
    }

    /// Sets the background.
    pub fn set_background(&mut self, background: Background) -> &mut Self {
        self.background = Some(background);
        self
    }

    pub(crate) fn push_object(&mut self, object: Object) {
        self.objects.push(object);
    }
}

/// Writes `<p:bg>`.
pub(crate) fn write_background(
    x: &mut Xml,
    background: &Background,
    ctx: &mut DrawCtx<'_>,
) -> Result<(), PptxError> {
    x.raw("<p:bg><p:bgPr>");
    match background {
        Background::Color(c) => Fill::solid(*c).write(x),
        Background::Image(data) => write_blip_fill(x, "a:blipFill", data, 0.0, None, ctx)?,
    }
    x.raw("<a:effectLst/></p:bgPr></p:bg>");
    Ok(())
}

/// The opening of every shape tree: its group properties.
pub(crate) const SP_TREE_START: &str = "<p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"0\" cy=\"0\"/><a:chOff x=\"0\" y=\"0\"/><a:chExt cx=\"0\" cy=\"0\"/></a:xfrm></p:grpSpPr>";

/// Writes the objects of a slide, layout or master.
pub(crate) fn write_objects<'p>(
    x: &mut Xml,
    objects: &'p [Object],
    placeholders: &[Placeholder],
    ctx: &mut DrawCtx<'p>,
    max_table_cells: usize,
) -> Result<(), PptxError> {
    for object in objects {
        match object {
            Object::Shape(s) => write_shape(x, s, ctx)?,
            Object::Image(i) => write_picture(x, i, ctx)?,
            Object::Table(t) => {
                let all: Vec<usize>;
                let rows = if let Some(r) = &t.rows {
                    r.as_slice()
                } else {
                    all = (0..t.table.rows.len()).collect();
                    &all
                };
                write_table(x, &t.table, rows, t.top_emu, ctx, max_table_cells)?;
            }
            Object::Chart(chart) => {
                if !ctx.charts_allowed {
                    return Err(PptxError::UnsupportedOnMaster("a chart"));
                }
                let number = ctx.next_chart;
                ctx.next_chart += 1;
                let rid = ctx.rels.add(
                    crate::rels::kind::CHART,
                    format!("../charts/chart{number}.xml"),
                );
                ctx.charts.push(PendingChart { number, chart });
                crate::chart::write_chart_frame(x, chart, rid, ctx)?;
            }
            Object::Placeholder { name, text } => {
                let Some((index, ph)) = placeholders
                    .iter()
                    .enumerate()
                    .find(|(_, p)| p.name == *name)
                else {
                    return Err(PptxError::UnknownPlaceholder(name.clone()));
                };
                write_placeholder_fill(x, ph, index, text, ctx)?;
            }
        }
    }
    Ok(())
}

/// A slide's shape that fills a layout placeholder; position and
/// formatting are inherited.
fn write_placeholder_fill(
    x: &mut Xml,
    ph: &Placeholder,
    index: usize,
    text: &TextBody,
    ctx: &mut DrawCtx<'_>,
) -> Result<(), PptxError> {
    let id = ctx.shape_id();
    x.raw("<p:sp><p:nvSpPr><p:cNvPr");
    x.attr_int("id", i64::from(id));
    x.attr("name", &ph.name);
    x.raw("/><p:cNvSpPr><a:spLocks noGrp=\"1\"/></p:cNvSpPr><p:nvPr>");
    crate::master::write_ph(x, ph.kind, index);
    x.raw("</p:nvPr></p:nvSpPr><p:spPr/>");
    if ph.kind == PlaceholderKind::Picture {
        x.raw("<p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:endParaRPr dirty=\"0\"/></a:p></p:txBody></p:sp>");
        return Ok(());
    }
    write_text_body(x, "p:txBody", text, ctx)?;
    x.raw("</p:sp>");
    Ok(())
}

/// Writes a slide number in a text box of its own.
pub(crate) fn write_slide_number_box(
    x: &mut Xml,
    number: &SlideNumber,
    ctx: &mut DrawCtx<'_>,
) -> Result<(), PptxError> {
    let mut run = Run::slide_number();
    run.style = number.style.clone();
    let body = TextBody {
        paragraphs: vec![crate::text::Paragraph {
            runs: vec![run],
            props: ParagraphProps {
                align: number.align,
                ..ParagraphProps::default()
            },
        }],
        ..TextBody::default()
    };
    let shape = Shape::text_box(number.rect, body).name("Slide Number");
    write_shape(x, &shape, ctx)
}
