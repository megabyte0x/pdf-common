//! Preset shapes, lines and their outline, fill and shadow
//! (ECMA-376 Part 1, 19.3.1.43 `sp`, 20.1.9.18 `prstGeom`, 20.1.2.2.24 `ln`).

use crate::PptxError;
use crate::color::{Color, Fill, write_color};
use crate::rels::DrawCtx;
use crate::text::Hyperlink;
use crate::text::{ParagraphProps, ParagraphStyled, RunStyle, Styled, TextBody, write_text_body};
use crate::units::{EMU_PER_POINT, Frame, Length, Rect, angle_60k, emu_from_f64};
use crate::xml::Xml;

macro_rules! shape_types {
    ($($(#[$doc:meta])* $variant:ident => $name:literal,)*) => {
        /// A preset geometry (every value of `ST_ShapeType`).
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
        pub enum ShapeType {
            /// Rectangle.
            #[default]
            Rect,
            $($(#[$doc])* #[doc = concat!("Preset `", $name, "`.")] $variant,)*
        }

        impl ShapeType {
            /// Every preset, in specification order.
            pub const ALL: &'static [ShapeType] = &[ShapeType::Rect, $(ShapeType::$variant,)*];

            /// The `ST_ShapeType` name, such as `roundRect`.
            #[must_use]
            pub fn as_str(self) -> &'static str {
                match self {
                    Self::Rect => "rect",
                    $(Self::$variant => $name,)*
                }
            }
        }
    };
}

shape_types! {
    Line => "line", LineInv => "lineInv", Triangle => "triangle", RtTriangle => "rtTriangle",
    Diamond => "diamond", Parallelogram => "parallelogram", Trapezoid => "trapezoid",
    NonIsoscelesTrapezoid => "nonIsoscelesTrapezoid", Pentagon => "pentagon", Hexagon => "hexagon",
    Heptagon => "heptagon", Octagon => "octagon", Decagon => "decagon", Dodecagon => "dodecagon",
    Star4 => "star4", Star5 => "star5", Star6 => "star6", Star7 => "star7", Star8 => "star8",
    Star10 => "star10", Star12 => "star12", Star16 => "star16", Star24 => "star24", Star32 => "star32",
    RoundRect => "roundRect", Round1Rect => "round1Rect", Round2SameRect => "round2SameRect",
    Round2DiagRect => "round2DiagRect", SnipRoundRect => "snipRoundRect", Snip1Rect => "snip1Rect",
    Snip2SameRect => "snip2SameRect", Snip2DiagRect => "snip2DiagRect", Plaque => "plaque",
    Ellipse => "ellipse", Teardrop => "teardrop", HomePlate => "homePlate", Chevron => "chevron",
    PieWedge => "pieWedge", Pie => "pie", BlockArc => "blockArc", Donut => "donut",
    NoSmoking => "noSmoking", RightArrow => "rightArrow", LeftArrow => "leftArrow",
    UpArrow => "upArrow", DownArrow => "downArrow", StripedRightArrow => "stripedRightArrow",
    NotchedRightArrow => "notchedRightArrow", BentUpArrow => "bentUpArrow",
    LeftRightArrow => "leftRightArrow", UpDownArrow => "upDownArrow", LeftUpArrow => "leftUpArrow",
    LeftRightUpArrow => "leftRightUpArrow", QuadArrow => "quadArrow",
    LeftArrowCallout => "leftArrowCallout", RightArrowCallout => "rightArrowCallout",
    UpArrowCallout => "upArrowCallout", DownArrowCallout => "downArrowCallout",
    LeftRightArrowCallout => "leftRightArrowCallout", UpDownArrowCallout => "upDownArrowCallout",
    QuadArrowCallout => "quadArrowCallout", BentArrow => "bentArrow", UturnArrow => "uturnArrow",
    CircularArrow => "circularArrow", LeftCircularArrow => "leftCircularArrow",
    LeftRightCircularArrow => "leftRightCircularArrow", CurvedRightArrow => "curvedRightArrow",
    CurvedLeftArrow => "curvedLeftArrow", CurvedUpArrow => "curvedUpArrow",
    CurvedDownArrow => "curvedDownArrow", SwooshArrow => "swooshArrow", Cube => "cube", Can => "can",
    LightningBolt => "lightningBolt", Heart => "heart", Sun => "sun", Moon => "moon",
    SmileyFace => "smileyFace", IrregularSeal1 => "irregularSeal1", IrregularSeal2 => "irregularSeal2",
    FoldedCorner => "foldedCorner", Bevel => "bevel", Frame => "frame", HalfFrame => "halfFrame",
    Corner => "corner", DiagStripe => "diagStripe", Chord => "chord", Arc => "arc",
    LeftBracket => "leftBracket", RightBracket => "rightBracket", LeftBrace => "leftBrace",
    RightBrace => "rightBrace", BracketPair => "bracketPair", BracePair => "bracePair",
    StraightConnector1 => "straightConnector1", BentConnector2 => "bentConnector2",
    BentConnector3 => "bentConnector3", BentConnector4 => "bentConnector4",
    BentConnector5 => "bentConnector5", CurvedConnector2 => "curvedConnector2",
    CurvedConnector3 => "curvedConnector3", CurvedConnector4 => "curvedConnector4",
    CurvedConnector5 => "curvedConnector5", Callout1 => "callout1", Callout2 => "callout2",
    Callout3 => "callout3", AccentCallout1 => "accentCallout1", AccentCallout2 => "accentCallout2",
    AccentCallout3 => "accentCallout3", BorderCallout1 => "borderCallout1",
    BorderCallout2 => "borderCallout2", BorderCallout3 => "borderCallout3",
    AccentBorderCallout1 => "accentBorderCallout1", AccentBorderCallout2 => "accentBorderCallout2",
    AccentBorderCallout3 => "accentBorderCallout3", WedgeRectCallout => "wedgeRectCallout",
    WedgeRoundRectCallout => "wedgeRoundRectCallout", WedgeEllipseCallout => "wedgeEllipseCallout",
    CloudCallout => "cloudCallout", Cloud => "cloud", Ribbon => "ribbon", Ribbon2 => "ribbon2",
    EllipseRibbon => "ellipseRibbon", EllipseRibbon2 => "ellipseRibbon2",
    LeftRightRibbon => "leftRightRibbon", VerticalScroll => "verticalScroll",
    HorizontalScroll => "horizontalScroll", Wave => "wave", DoubleWave => "doubleWave", Plus => "plus",
    FlowChartProcess => "flowChartProcess", FlowChartDecision => "flowChartDecision",
    FlowChartInputOutput => "flowChartInputOutput",
    FlowChartPredefinedProcess => "flowChartPredefinedProcess",
    FlowChartInternalStorage => "flowChartInternalStorage", FlowChartDocument => "flowChartDocument",
    FlowChartMultidocument => "flowChartMultidocument", FlowChartTerminator => "flowChartTerminator",
    FlowChartPreparation => "flowChartPreparation", FlowChartManualInput => "flowChartManualInput",
    FlowChartManualOperation => "flowChartManualOperation", FlowChartConnector => "flowChartConnector",
    FlowChartPunchedCard => "flowChartPunchedCard", FlowChartPunchedTape => "flowChartPunchedTape",
    FlowChartSummingJunction => "flowChartSummingJunction", FlowChartOr => "flowChartOr",
    FlowChartCollate => "flowChartCollate", FlowChartSort => "flowChartSort",
    FlowChartExtract => "flowChartExtract", FlowChartMerge => "flowChartMerge",
    FlowChartOfflineStorage => "flowChartOfflineStorage",
    FlowChartOnlineStorage => "flowChartOnlineStorage",
    FlowChartMagneticTape => "flowChartMagneticTape", FlowChartMagneticDisk => "flowChartMagneticDisk",
    FlowChartMagneticDrum => "flowChartMagneticDrum", FlowChartDisplay => "flowChartDisplay",
    FlowChartDelay => "flowChartDelay", FlowChartAlternateProcess => "flowChartAlternateProcess",
    FlowChartOffpageConnector => "flowChartOffpageConnector", ActionButtonBlank => "actionButtonBlank",
    ActionButtonHome => "actionButtonHome", ActionButtonHelp => "actionButtonHelp",
    ActionButtonInformation => "actionButtonInformation",
    ActionButtonForwardNext => "actionButtonForwardNext",
    ActionButtonBackPrevious => "actionButtonBackPrevious", ActionButtonEnd => "actionButtonEnd",
    ActionButtonBeginning => "actionButtonBeginning", ActionButtonReturn => "actionButtonReturn",
    ActionButtonDocument => "actionButtonDocument", ActionButtonSound => "actionButtonSound",
    ActionButtonMovie => "actionButtonMovie", Gear6 => "gear6", Gear9 => "gear9", Funnel => "funnel",
    MathPlus => "mathPlus", MathMinus => "mathMinus", MathMultiply => "mathMultiply",
    MathDivide => "mathDivide", MathEqual => "mathEqual", MathNotEqual => "mathNotEqual",
    CornerTabs => "cornerTabs", SquareTabs => "squareTabs", PlaqueTabs => "plaqueTabs",
    ChartX => "chartX", ChartStar => "chartStar", ChartPlus => "chartPlus",
}

/// Dash pattern of an outline (`ST_PresetLineDashVal`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Dash {
    /// Continuous.
    #[default]
    Solid,
    /// Dots.
    Dot,
    /// Dashes.
    Dash,
    /// Long dashes.
    LongDash,
    /// Dash-dot.
    DashDot,
    /// Long dash-dot.
    LongDashDot,
    /// Long dash-dot-dot.
    LongDashDotDot,
    /// Short system dashes.
    SysDash,
    /// Short system dots.
    SysDot,
}

impl Dash {
    fn as_str(self) -> &'static str {
        match self {
            Self::Solid => "solid",
            Self::Dot => "dot",
            Self::Dash => "dash",
            Self::LongDash => "lgDash",
            Self::DashDot => "dashDot",
            Self::LongDashDot => "lgDashDot",
            Self::LongDashDotDot => "lgDashDotDot",
            Self::SysDash => "sysDash",
            Self::SysDot => "sysDot",
        }
    }
}

/// Arrowhead at the start or end of a line (`ST_LineEndType`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ArrowHead {
    /// Filled triangle.
    Triangle,
    /// Swept-back "stealth" triangle.
    Stealth,
    /// Diamond.
    Diamond,
    /// Circle.
    Oval,
    /// Open arrow (two strokes).
    Arrow,
}

impl ArrowHead {
    fn as_str(self) -> &'static str {
        match self {
            Self::Triangle => "triangle",
            Self::Stealth => "stealth",
            Self::Diamond => "diamond",
            Self::Oval => "oval",
            Self::Arrow => "arrow",
        }
    }
}

/// An outline or line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LineStyle {
    /// Colour.
    pub color: Color,
    /// Transparency in percent.
    pub transparency_pct: f64,
    /// Width in points.
    pub width_pt: f64,
    /// Dash pattern.
    pub dash: Dash,
    /// Arrowhead at the start.
    pub head: Option<ArrowHead>,
    /// Arrowhead at the end.
    pub tail: Option<ArrowHead>,
}

impl Default for LineStyle {
    /// A 1-point solid black line.
    fn default() -> Self {
        Self {
            color: Color::BLACK,
            transparency_pct: 0.0,
            width_pt: 1.0,
            dash: Dash::Solid,
            head: None,
            tail: None,
        }
    }
}

impl LineStyle {
    /// A solid line of `color` and `width_pt` points.
    #[must_use]
    pub fn new(color: Color, width_pt: f64) -> Self {
        Self {
            color,
            width_pt,
            ..Self::default()
        }
    }

    /// Sets the dash pattern.
    #[must_use]
    pub fn dash(mut self, dash: Dash) -> Self {
        self.dash = dash;
        self
    }

    /// Sets the arrowheads at the start and end.
    #[must_use]
    pub fn arrows(mut self, head: Option<ArrowHead>, tail: Option<ArrowHead>) -> Self {
        self.head = head;
        self.tail = tail;
        self
    }

    /// Writes `<a:ln>` (or `tag`).
    pub(crate) fn write(&self, x: &mut Xml, tag: &str) {
        x.raw("<");
        x.raw(tag);
        x.attr_int(
            "w",
            emu_from_f64(self.width_pt * EMU_PER_POINT as f64).clamp(0, 20_116_800),
        );
        x.raw("><a:solidFill>");
        write_color(x, self.color, self.transparency_pct);
        x.raw("</a:solidFill>");
        if self.dash != Dash::Solid {
            x.raw("<a:prstDash");
            x.attr("val", self.dash.as_str());
            x.raw("/>");
        }
        for (end, head) in [("<a:headEnd", self.head), ("<a:tailEnd", self.tail)] {
            if let Some(h) = head {
                x.raw(end);
                x.attr("type", h.as_str());
                x.raw("/>");
            }
        }
        x.raw("</");
        x.raw(tag);
        x.raw(">");
    }
}

/// A drop shadow.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    /// Inside the shape instead of behind it.
    pub inner: bool,
    /// Colour.
    pub color: Color,
    /// Transparency in percent.
    pub transparency_pct: f64,
    /// Blur radius in points.
    pub blur_pt: f64,
    /// Offset distance in points.
    pub distance_pt: f64,
    /// Direction of the offset in degrees (0 = right, 90 = down).
    pub angle_deg: f64,
}

impl Default for Shadow {
    /// A soft outer shadow down and to the right.
    fn default() -> Self {
        Self {
            inner: false,
            color: Color::BLACK,
            transparency_pct: 60.0,
            blur_pt: 4.0,
            distance_pt: 3.0,
            angle_deg: 45.0,
        }
    }
}

impl Shadow {
    pub(crate) fn write(&self, x: &mut Xml) {
        let tag = if self.inner {
            "a:innerShdw"
        } else {
            "a:outerShdw"
        };
        x.raw("<a:effectLst><");
        x.raw(tag);
        x.attr_int(
            "blurRad",
            emu_from_f64(self.blur_pt * EMU_PER_POINT as f64).max(0),
        );
        x.attr_int(
            "dist",
            emu_from_f64(self.distance_pt * EMU_PER_POINT as f64).max(0),
        );
        x.attr_int("dir", angle_60k(self.angle_deg));
        if !self.inner {
            x.raw(" algn=\"tl\" rotWithShape=\"0\"");
        }
        x.raw(">");
        write_color(x, self.color, self.transparency_pct);
        x.raw("</");
        x.raw(tag);
        x.raw("></a:effectLst>");
    }
}

/// Rotation and mirroring of an object.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Transform {
    /// Clockwise rotation in degrees.
    pub rotation_deg: f64,
    /// Mirrored left-right.
    pub flip_h: bool,
    /// Mirrored top-bottom.
    pub flip_v: bool,
}

/// Writes `<a:xfrm>` (or `tag`) for a frame.
pub(crate) fn write_xfrm(x: &mut Xml, tag: &str, f: Frame, t: Transform) {
    x.raw("<");
    x.raw(tag);
    let rot = angle_60k(t.rotation_deg);
    if rot != 0 {
        x.attr_int("rot", rot);
    }
    if t.flip_h {
        x.raw(" flipH=\"1\"");
    }
    if t.flip_v {
        x.raw(" flipV=\"1\"");
    }
    x.raw("><a:off");
    x.attr_int("x", f.x);
    x.attr_int("y", f.y);
    x.raw("/><a:ext");
    x.attr_int("cx", f.w);
    x.attr_int("cy", f.h);
    x.raw("/></");
    x.raw(tag);
    x.raw(">");
}

/// Writes `<a:prstGeom>` with optional adjust values.
pub(crate) fn write_geometry(x: &mut Xml, kind: ShapeType, adjust: &[(String, i64)]) {
    x.raw("<a:prstGeom prst=\"");
    x.raw(kind.as_str());
    if adjust.is_empty() {
        x.raw("\"><a:avLst/></a:prstGeom>");
        return;
    }
    x.raw("\"><a:avLst>");
    for (name, value) in adjust {
        x.raw("<a:gd");
        x.attr("name", name);
        x.raw(" fmla=\"val ");
        x.int(*value);
        x.raw("\"/>");
    }
    x.raw("</a:avLst></a:prstGeom>");
}

/// Adjust value of `roundRect` for a corner radius in a frame.
pub(crate) fn corner_adjust(radius: Length, frame: Frame, slide: (i64, i64)) -> i64 {
    let r = radius.to_emu(slide.0).max(0);
    let short = frame.w.min(frame.h);
    if short <= 0 {
        return 0;
    }
    ((i128::from(r) * 100_000 / i128::from(short)).min(50_000)) as i64
}

/// A preset shape, text box or line.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shape {
    /// Geometry.
    pub kind: ShapeType,
    /// Position and size.
    pub rect: Rect,
    /// Interior.
    pub fill: Fill,
    /// Outline; none when unset.
    pub line: Option<LineStyle>,
    /// Shadow.
    pub shadow: Option<Shadow>,
    /// Rotation and flips.
    pub transform: Transform,
    /// Raw adjust values (`adj`, `adj1`, ...) of the preset, in its units.
    pub adjust: Vec<(String, i64)>,
    /// Corner radius of a `roundRect`, overriding `adj`.
    pub corner_radius: Option<Length>,
    /// Text inside the shape.
    pub text: Option<TextBody>,
    /// Link opened when the shape is clicked.
    pub hyperlink: Option<Hyperlink>,
    /// Name shown in the selection pane.
    pub name: Option<String>,
    /// Alternative text for accessibility.
    pub alt_text: Option<String>,
    /// Marks the shape as a text box.
    pub text_box: bool,
}

impl Shape {
    /// A preset shape without text.
    #[must_use]
    pub fn new(kind: ShapeType, rect: Rect) -> Self {
        Self {
            kind,
            rect,
            ..Self::default()
        }
    }

    /// A text box holding `text`.
    #[must_use]
    pub fn text_box(rect: Rect, text: impl Into<TextBody>) -> Self {
        Self {
            rect,
            text: Some(text.into()),
            text_box: true,
            ..Self::default()
        }
    }

    /// A straight line across `rect`, from its top-left to its bottom-right
    /// corner (flip to change direction).
    #[must_use]
    pub fn line(rect: Rect, style: LineStyle) -> Self {
        Self {
            kind: ShapeType::Line,
            rect,
            line: Some(style),
            ..Self::default()
        }
    }

    /// Sets the fill.
    #[must_use]
    pub fn fill(mut self, fill: Fill) -> Self {
        self.fill = fill;
        self
    }

    /// Sets the outline.
    #[must_use]
    pub fn outline(mut self, line: LineStyle) -> Self {
        self.line = Some(line);
        self
    }

    /// Adds a shadow.
    #[must_use]
    pub fn shadow(mut self, shadow: Shadow) -> Self {
        self.shadow = Some(shadow);
        self
    }

    /// Rotates clockwise by `degrees`.
    #[must_use]
    pub fn rotate(mut self, degrees: f64) -> Self {
        self.transform.rotation_deg = degrees;
        self
    }

    /// Mirrors horizontally and/or vertically.
    #[must_use]
    pub fn flip(mut self, horizontal: bool, vertical: bool) -> Self {
        self.transform.flip_h = horizontal;
        self.transform.flip_v = vertical;
        self
    }

    /// Sets the text.
    #[must_use]
    pub fn text(mut self, text: impl Into<TextBody>) -> Self {
        self.text = Some(text.into());
        self
    }

    /// Sets the corner radius (for [`ShapeType::RoundRect`]).
    #[must_use]
    pub fn corner_radius(mut self, radius: Length) -> Self {
        self.corner_radius = Some(radius);
        self
    }

    /// Sets a click link.
    #[must_use]
    pub fn link(mut self, link: Hyperlink) -> Self {
        self.hyperlink = Some(link);
        self
    }

    /// Sets the name.
    #[must_use]
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Sets the alternative text.
    #[must_use]
    pub fn alt_text(mut self, text: impl Into<String>) -> Self {
        self.alt_text = Some(text.into());
        self
    }
}

impl Styled for Shape {
    fn run_style_mut(&mut self) -> &mut RunStyle {
        &mut self.text.get_or_insert_with(TextBody::default).style
    }
}

impl ParagraphStyled for Shape {
    fn paragraph_props_mut(&mut self) -> &mut ParagraphProps {
        &mut self.text.get_or_insert_with(TextBody::default).paragraph
    }
}

/// Writes `<p:cNvPr>` with an optional click link.
pub(crate) fn write_cnvpr(
    x: &mut Xml,
    id: u32,
    name: Option<&str>,
    default_name: &str,
    alt: Option<&str>,
    link: Option<&Hyperlink>,
    ctx: &mut DrawCtx<'_>,
) -> Result<(), PptxError> {
    x.raw("<p:cNvPr");
    x.attr_int("id", i64::from(id));
    if let Some(n) = name {
        x.attr("name", n);
    } else {
        x.raw(" name=\"");
        x.raw(default_name);
        x.raw(" ");
        x.int(i64::from(id) - 1);
        x.raw("\"");
    }
    if let Some(a) = alt {
        x.attr("descr", a);
    }
    match link {
        Some(l) => {
            x.raw(">");
            ctx.write_hlink(x, l)?;
            x.raw("</p:cNvPr>");
        }
        None => x.raw("/>"),
    }
    Ok(())
}

/// Writes a `<p:sp>` element.
pub(crate) fn write_shape(
    x: &mut Xml,
    shape: &Shape,
    ctx: &mut DrawCtx<'_>,
) -> Result<(), PptxError> {
    let slide = (ctx.slide_width_emu, ctx.slide_height_emu);
    let frame = shape.rect.resolve(slide.0, slide.1);
    let id = ctx.shape_id();
    x.raw("<p:sp><p:nvSpPr>");
    let default_name = if shape.text_box { "TextBox" } else { "Shape" };
    write_cnvpr(
        x,
        id,
        shape.name.as_deref(),
        default_name,
        shape.alt_text.as_deref(),
        shape.hyperlink.as_ref(),
        ctx,
    )?;
    x.raw(if shape.text_box {
        "<p:cNvSpPr txBox=\"1\"/><p:nvPr/></p:nvSpPr><p:spPr>"
    } else {
        "<p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr>"
    });
    write_xfrm(x, "a:xfrm", frame, shape.transform);
    match shape.corner_radius {
        Some(r) if shape.kind == ShapeType::RoundRect => {
            let adj = [("adj".to_owned(), corner_adjust(r, frame, slide))];
            write_geometry(x, shape.kind, &adj);
        }
        _ => write_geometry(x, shape.kind, &shape.adjust),
    }
    shape.fill.write(x);
    if let Some(line) = &shape.line {
        line.write(x, "a:ln");
    }
    if let Some(shadow) = &shape.shadow {
        shadow.write(x);
    }
    x.raw("</p:spPr>");
    if let Some(text) = &shape.text {
        write_text_body(x, "p:txBody", text, ctx)?;
    }
    x.raw("</p:sp>");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_names_are_unique_and_complete() {
        let mut names: Vec<&str> = ShapeType::ALL.iter().map(|s| s.as_str()).collect();
        assert_eq!(names.len(), 187);
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), 187);
    }

    #[test]
    fn corner_adjust_is_bounded() {
        let f = Frame {
            x: 0,
            y: 0,
            w: 1000,
            h: 400,
        };
        assert_eq!(corner_adjust(Length::emu(100), f, (1, 1)), 25_000);
        assert_eq!(corner_adjust(Length::emu(10_000), f, (1, 1)), 50_000);
        assert_eq!(corner_adjust(Length::emu(10), Frame::default(), (1, 1)), 0);
    }
}
