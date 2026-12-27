//! Text: runs, paragraphs and text bodies (ECMA-376 Part 1, 21.1.2).

use crate::PptxError;
use crate::color::{Color, write_color};
use crate::rels::DrawCtx;
use crate::units::{EMU_PER_POINT, centipoints, emu_from_f64};
use crate::xml::Xml;

/// Where a hyperlink leads.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum HyperlinkTarget {
    /// An external address such as `https://example.com` or `mailto:`.
    Url(String),
    /// A slide of this presentation, numbered from 1.
    Slide(u32),
}

/// A clickable link on a run, shape or image.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Hyperlink {
    /// Destination.
    pub target: HyperlinkTarget,
    /// Text shown on hover.
    pub tooltip: Option<String>,
}

impl Hyperlink {
    /// A link to an external address.
    #[must_use]
    pub fn url(url: impl Into<String>) -> Self {
        Self {
            target: HyperlinkTarget::Url(url.into()),
            tooltip: None,
        }
    }

    /// A link to slide `number` (1-based) of this presentation.
    #[must_use]
    pub fn slide(number: u32) -> Self {
        Self {
            target: HyperlinkTarget::Slide(number),
            tooltip: None,
        }
    }

    /// Sets the hover text.
    #[must_use]
    pub fn tooltip(mut self, tooltip: impl Into<String>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }
}

/// Underline style (`ST_TextUnderlineType`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Underline {
    /// No underline (overrides an inherited one).
    None,
    /// Single line.
    Single,
    /// Double line.
    Double,
    /// Thick line.
    Heavy,
    /// Dotted line.
    Dotted,
    /// Dashed line.
    Dash,
    /// Long dashes.
    DashLong,
    /// Dot-dash.
    DotDash,
    /// Wavy line.
    Wavy,
    /// Words only, not spaces.
    Words,
}

impl Underline {
    fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Single => "sng",
            Self::Double => "dbl",
            Self::Heavy => "heavy",
            Self::Dotted => "dotted",
            Self::Dash => "dash",
            Self::DashLong => "dashLong",
            Self::DotDash => "dotDash",
            Self::Wavy => "wavy",
            Self::Words => "words",
        }
    }
}

/// Strike-through style (`ST_TextStrikeType`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Strike {
    /// No strike-through (overrides an inherited one).
    None,
    /// One line.
    Single,
    /// Two lines.
    Double,
}

impl Strike {
    fn as_str(self) -> &'static str {
        match self {
            Self::None => "noStrike",
            Self::Single => "sngStrike",
            Self::Double => "dblStrike",
        }
    }
}

/// Vertical offset of a run.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Baseline {
    /// Superscript (30 % up).
    Superscript,
    /// Subscript (25 % down).
    Subscript,
    /// Any offset in percent of the font size; positive is up.
    Offset(f64),
}

impl Baseline {
    /// The offset in 1000ths of a percent.
    fn value(self) -> i64 {
        match self {
            Self::Superscript => 30_000,
            Self::Subscript => -25_000,
            Self::Offset(pct) => emu_from_f64(pct * 1000.0).clamp(-1_000_000, 1_000_000),
        }
    }
}

/// Character formatting. Every field is optional; unset fields inherit
/// from the enclosing text body, table or master.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunStyle {
    /// Font family, for Latin, East Asian and complex scripts alike.
    pub font_face: Option<String>,
    /// Font size in points (1 to 4000).
    pub size_pt: Option<f64>,
    /// Bold.
    pub bold: Option<bool>,
    /// Italic.
    pub italic: Option<bool>,
    /// Underline.
    pub underline: Option<Underline>,
    /// Strike-through.
    pub strike: Option<Strike>,
    /// Text colour.
    pub color: Option<Color>,
    /// Highlight (marker) colour behind the text.
    pub highlight: Option<Color>,
    /// Superscript, subscript or a custom offset.
    pub baseline: Option<Baseline>,
    /// Extra spacing between characters, in points.
    pub char_spacing_pt: Option<f64>,
    /// Link opened when the text is clicked.
    pub hyperlink: Option<Hyperlink>,
    /// Language tag such as `en-US`.
    pub lang: Option<String>,
}

/// Builder methods for character formatting, shared by every type that
/// carries a [`RunStyle`].
pub trait Styled: Sized {
    /// The style these methods change.
    fn run_style_mut(&mut self) -> &mut RunStyle;

    /// Sets the font family.
    #[must_use]
    fn font_face(mut self, face: impl Into<String>) -> Self {
        self.run_style_mut().font_face = Some(face.into());
        self
    }
    /// Sets the font size in points.
    #[must_use]
    fn font_size(mut self, points: f64) -> Self {
        self.run_style_mut().size_pt = Some(points);
        self
    }
    /// Makes the text bold.
    #[must_use]
    fn bold(mut self) -> Self {
        self.run_style_mut().bold = Some(true);
        self
    }
    /// Makes the text italic.
    #[must_use]
    fn italic(mut self) -> Self {
        self.run_style_mut().italic = Some(true);
        self
    }
    /// Underlines the text.
    #[must_use]
    fn underline(mut self, kind: Underline) -> Self {
        self.run_style_mut().underline = Some(kind);
        self
    }
    /// Strikes the text through.
    #[must_use]
    fn strike(mut self, kind: Strike) -> Self {
        self.run_style_mut().strike = Some(kind);
        self
    }
    /// Sets the text colour.
    #[must_use]
    fn color(mut self, color: Color) -> Self {
        self.run_style_mut().color = Some(color);
        self
    }
    /// Sets the highlight colour.
    #[must_use]
    fn highlight(mut self, color: Color) -> Self {
        self.run_style_mut().highlight = Some(color);
        self
    }
    /// Raises the text as superscript.
    #[must_use]
    fn superscript(mut self) -> Self {
        self.run_style_mut().baseline = Some(Baseline::Superscript);
        self
    }
    /// Lowers the text as subscript.
    #[must_use]
    fn subscript(mut self) -> Self {
        self.run_style_mut().baseline = Some(Baseline::Subscript);
        self
    }
    /// Sets character spacing in points.
    #[must_use]
    fn char_spacing(mut self, points: f64) -> Self {
        self.run_style_mut().char_spacing_pt = Some(points);
        self
    }
    /// Makes the text a link.
    #[must_use]
    fn hyperlink(mut self, link: Hyperlink) -> Self {
        self.run_style_mut().hyperlink = Some(link);
        self
    }
    /// Sets the language tag.
    #[must_use]
    fn lang(mut self, tag: impl Into<String>) -> Self {
        self.run_style_mut().lang = Some(tag.into());
        self
    }
}

impl Styled for RunStyle {
    fn run_style_mut(&mut self) -> &mut RunStyle {
        self
    }
}

/// What a run holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RunKind {
    /// Its text; a `\n` inside becomes a line break.
    #[default]
    Text,
    /// The current slide number (a `slidenum` field); the text is ignored.
    SlideNumber,
}

/// A span of text with one formatting.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Run {
    /// The characters.
    pub text: String,
    /// Formatting.
    pub style: RunStyle,
    /// Plain text or a field.
    pub kind: RunKind,
}

impl Run {
    /// A plain run.
    #[must_use]
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }

    /// A field showing the slide number.
    #[must_use]
    pub fn slide_number() -> Self {
        Self {
            kind: RunKind::SlideNumber,
            ..Self::default()
        }
    }
}

impl Styled for Run {
    fn run_style_mut(&mut self) -> &mut RunStyle {
        &mut self.style
    }
}

impl From<&str> for Run {
    fn from(text: &str) -> Self {
        Self::new(text)
    }
}

impl From<String> for Run {
    fn from(text: String) -> Self {
        Self::new(text)
    }
}

/// Horizontal alignment of a paragraph (`ST_TextAlignType`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Align {
    /// Left.
    Left,
    /// Centred.
    Center,
    /// Right.
    Right,
    /// Justified.
    Justify,
    /// Distributed (letters spread to fill the line).
    Distributed,
}

impl Align {
    fn as_str(self) -> &'static str {
        match self {
            Self::Left => "l",
            Self::Center => "ctr",
            Self::Right => "r",
            Self::Justify => "just",
            Self::Distributed => "dist",
        }
    }
}

/// Line spacing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Spacing {
    /// Exactly this many points.
    Points(f64),
    /// A multiple of single spacing (1.0 = single).
    Multiple(f64),
}

/// Numbering scheme of a numbered list (a subset of `ST_TextAutonumberScheme`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NumberScheme {
    /// 1. 2. 3.
    ArabicPeriod,
    /// 1) 2) 3)
    ArabicParenRight,
    /// (1) (2) (3)
    ArabicParenBoth,
    /// 1 2 3
    ArabicPlain,
    /// a. b. c.
    AlphaLowerPeriod,
    /// A. B. C.
    AlphaUpperPeriod,
    /// a) b) c)
    AlphaLowerParenRight,
    /// i. ii. iii.
    RomanLowerPeriod,
    /// I. II. III.
    RomanUpperPeriod,
}

impl NumberScheme {
    fn as_str(self) -> &'static str {
        match self {
            Self::ArabicPeriod => "arabicPeriod",
            Self::ArabicParenRight => "arabicParenR",
            Self::ArabicParenBoth => "arabicParenBoth",
            Self::ArabicPlain => "arabicPlain",
            Self::AlphaLowerPeriod => "alphaLcPeriod",
            Self::AlphaUpperPeriod => "alphaUcPeriod",
            Self::AlphaLowerParenRight => "alphaLcParenR",
            Self::RomanLowerPeriod => "romanLcPeriod",
            Self::RomanUpperPeriod => "romanUcPeriod",
        }
    }
}

/// A paragraph's bullet.
#[derive(Clone, Debug, PartialEq)]
pub enum Bullet {
    /// No bullet (overrides an inherited one).
    None,
    /// A character, such as `•`, in an optional font and colour.
    Char {
        /// The bullet character.
        ch: char,
        /// Font of the bullet character.
        font: Option<String>,
        /// Colour of the bullet; the text colour when unset.
        color: Option<Color>,
    },
    /// Automatic numbering.
    Number {
        /// Style of the numbers.
        scheme: NumberScheme,
        /// First number (1 to 32767).
        start_at: u32,
    },
}

impl Bullet {
    /// The usual round bullet.
    #[must_use]
    pub fn dot() -> Self {
        Self::Char {
            ch: '\u{2022}',
            font: None,
            color: None,
        }
    }

    /// `1.`, `2.`, ... numbering.
    #[must_use]
    pub fn numbered() -> Self {
        Self::Number {
            scheme: NumberScheme::ArabicPeriod,
            start_at: 1,
        }
    }
}

/// Paragraph formatting; unset fields inherit.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParagraphProps {
    /// Horizontal alignment.
    pub align: Option<Align>,
    /// Space between lines.
    pub line_spacing: Option<Spacing>,
    /// Space above the paragraph, in points.
    pub space_before_pt: Option<f64>,
    /// Space below the paragraph, in points.
    pub space_after_pt: Option<f64>,
    /// Bullet or numbering.
    pub bullet: Option<Bullet>,
    /// Outline level, 0 to 8.
    pub level: Option<u8>,
    /// Hanging indent of a bulleted paragraph per level, in points
    /// (27 points when unset).
    pub bullet_indent_pt: Option<f64>,
    /// Right-to-left paragraph.
    pub rtl: Option<bool>,
}

/// Builder methods for paragraph formatting.
pub trait ParagraphStyled: Sized {
    /// The paragraph properties these methods change.
    fn paragraph_props_mut(&mut self) -> &mut ParagraphProps;

    /// Sets the alignment.
    #[must_use]
    fn align(mut self, align: Align) -> Self {
        self.paragraph_props_mut().align = Some(align);
        self
    }
    /// Sets the line spacing.
    #[must_use]
    fn line_spacing(mut self, spacing: Spacing) -> Self {
        self.paragraph_props_mut().line_spacing = Some(spacing);
        self
    }
    /// Sets the space before, in points.
    #[must_use]
    fn space_before(mut self, points: f64) -> Self {
        self.paragraph_props_mut().space_before_pt = Some(points);
        self
    }
    /// Sets the space after, in points.
    #[must_use]
    fn space_after(mut self, points: f64) -> Self {
        self.paragraph_props_mut().space_after_pt = Some(points);
        self
    }
    /// Sets the bullet.
    #[must_use]
    fn bullet(mut self, bullet: Bullet) -> Self {
        self.paragraph_props_mut().bullet = Some(bullet);
        self
    }
    /// Sets the outline level (0 to 8).
    #[must_use]
    fn level(mut self, level: u8) -> Self {
        self.paragraph_props_mut().level = Some(level);
        self
    }
    /// Makes the paragraph right-to-left.
    #[must_use]
    fn rtl(mut self) -> Self {
        self.paragraph_props_mut().rtl = Some(true);
        self
    }
}

impl ParagraphStyled for ParagraphProps {
    fn paragraph_props_mut(&mut self) -> &mut ParagraphProps {
        self
    }
}

/// A paragraph: runs that share paragraph formatting.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Paragraph {
    /// The runs, in order.
    pub runs: Vec<Run>,
    /// Paragraph formatting.
    pub props: ParagraphProps,
}

impl Paragraph {
    /// An empty paragraph.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A paragraph of one plain run.
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            runs: vec![Run::new(text)],
            props: ParagraphProps::default(),
        }
    }

    /// Appends a run.
    #[must_use]
    pub fn run(mut self, run: impl Into<Run>) -> Self {
        self.runs.push(run.into());
        self
    }
}

impl ParagraphStyled for Paragraph {
    fn paragraph_props_mut(&mut self) -> &mut ParagraphProps {
        &mut self.props
    }
}

/// Vertical anchoring of text in its box (`ST_TextAnchoringType`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Anchor {
    /// Top.
    Top,
    /// Middle.
    Middle,
    /// Bottom.
    Bottom,
}

impl Anchor {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Top => "t",
            Self::Middle => "ctr",
            Self::Bottom => "b",
        }
    }
}

/// Text direction (`ST_TextVerticalType`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextDirection {
    /// Normal horizontal text.
    Horizontal,
    /// Rotated 90° clockwise.
    Vertical,
    /// Rotated 270°.
    Vertical270,
    /// Letters stacked top to bottom.
    Stacked,
    /// East Asian vertical text.
    EastAsianVertical,
}

impl TextDirection {
    fn as_str(self) -> &'static str {
        match self {
            Self::Horizontal => "horz",
            Self::Vertical => "vert",
            Self::Vertical270 => "vert270",
            Self::Stacked => "wordArtVert",
            Self::EastAsianVertical => "eaVert",
        }
    }
}

/// What happens when text overflows its box.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Autofit {
    /// Nothing: the text overflows.
    None,
    /// The text shrinks to fit.
    Shrink,
    /// The shape grows to fit the text.
    Resize,
}

/// Text-box formatting; unset fields take the application defaults.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BodyProps {
    /// Vertical anchoring.
    pub anchor: Option<Anchor>,
    /// Insets left, top, right, bottom in points.
    pub margins_pt: Option<[f64; 4]>,
    /// Overflow behaviour.
    pub autofit: Option<Autofit>,
    /// Text direction.
    pub direction: Option<TextDirection>,
    /// Whether lines wrap at the box edge (default yes).
    pub wrap: Option<bool>,
    /// Number of text columns (1 to 16).
    pub columns: Option<u8>,
}

/// The text of a shape, placeholder or table cell.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextBody {
    /// Paragraphs, in order.
    pub paragraphs: Vec<Paragraph>,
    /// Box formatting.
    pub body: BodyProps,
    /// Character formatting for every run that does not set its own.
    pub style: RunStyle,
    /// Paragraph formatting for every paragraph that does not set its own.
    pub paragraph: ParagraphProps,
}

impl TextBody {
    /// An empty body.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Plain text; each line becomes a paragraph.
    #[must_use]
    pub fn plain(text: &str) -> Self {
        Self {
            paragraphs: text.split('\n').map(Paragraph::text).collect(),
            ..Self::default()
        }
    }

    /// One paragraph made of `runs`.
    #[must_use]
    pub fn runs(runs: impl IntoIterator<Item = Run>) -> Self {
        Self {
            paragraphs: vec![Paragraph {
                runs: runs.into_iter().collect(),
                props: ParagraphProps::default(),
            }],
            ..Self::default()
        }
    }

    /// Appends a paragraph.
    #[must_use]
    pub fn paragraph(mut self, paragraph: Paragraph) -> Self {
        self.paragraphs.push(paragraph);
        self
    }

    /// Sets the vertical anchoring.
    #[must_use]
    pub fn anchor(mut self, anchor: Anchor) -> Self {
        self.body.anchor = Some(anchor);
        self
    }

    /// Sets the insets (left, top, right, bottom) in points.
    #[must_use]
    pub fn margins(mut self, margins_pt: [f64; 4]) -> Self {
        self.body.margins_pt = Some(margins_pt);
        self
    }

    /// Sets the overflow behaviour.
    #[must_use]
    pub fn autofit(mut self, autofit: Autofit) -> Self {
        self.body.autofit = Some(autofit);
        self
    }

    /// Sets the text direction.
    #[must_use]
    pub fn direction(mut self, direction: TextDirection) -> Self {
        self.body.direction = Some(direction);
        self
    }

    /// Turns word wrap on or off.
    #[must_use]
    pub fn wrap(mut self, wrap: bool) -> Self {
        self.body.wrap = Some(wrap);
        self
    }

    /// All the text, paragraphs joined by `\n` (fields excluded).
    #[must_use]
    pub fn to_plain_text(&self) -> String {
        let mut out = String::new();
        for (i, p) in self.paragraphs.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            for r in p.runs.iter().filter(|r| r.kind == RunKind::Text) {
                out.push_str(&r.text);
            }
        }
        out
    }
}

impl Styled for TextBody {
    fn run_style_mut(&mut self) -> &mut RunStyle {
        &mut self.style
    }
}

impl ParagraphStyled for TextBody {
    fn paragraph_props_mut(&mut self) -> &mut ParagraphProps {
        &mut self.paragraph
    }
}

impl From<&str> for TextBody {
    fn from(text: &str) -> Self {
        Self::plain(text)
    }
}

impl From<String> for TextBody {
    fn from(text: String) -> Self {
        Self::plain(&text)
    }
}

/// Identifier of the slide-number field (any GUID works; one is enough).
const SLIDE_NUMBER_FIELD_ID: &str = "{8D1A3D5E-6B0C-4F2E-9A47-5C3B2E1F0A11}";
/// Default hanging indent of bulleted paragraphs: 27 points.
const BULLET_INDENT_EMU_DEFAULT: i64 = 27 * EMU_PER_POINT;
/// Largest font size `DrawingML` allows, in hundredths of a point.
const FONT_SIZE_MAX: i64 = 400_000;
/// Smallest font size `DrawingML` allows, in hundredths of a point.
const FONT_SIZE_MIN: i64 = 100;

/// Writes `<a:bodyPr .../>` for `props`.
pub(crate) fn write_body_pr(x: &mut Xml, props: &BodyProps) {
    x.raw("<a:bodyPr");
    if let Some(wrap) = props.wrap {
        x.raw(if wrap {
            " wrap=\"square\""
        } else {
            " wrap=\"none\""
        });
    }
    if let Some([l, t, r, b]) = props.margins_pt {
        for (name, v) in [("lIns", l), ("tIns", t), ("rIns", r), ("bIns", b)] {
            x.attr_int(name, emu_from_f64(v * EMU_PER_POINT as f64).max(0));
        }
    }
    if let Some(cols) = props.columns {
        x.attr_int("numCol", i64::from(cols.clamp(1, 16)));
    }
    x.raw(" rtlCol=\"0\"");
    if let Some(anchor) = props.anchor {
        x.attr("anchor", anchor.as_str());
    }
    if let Some(dir) = props.direction {
        x.attr("vert", dir.as_str());
    }
    match props.autofit {
        None => x.raw("/>"),
        Some(fit) => {
            x.raw(match fit {
                Autofit::None => "><a:noAutofit/>",
                Autofit::Shrink => "><a:normAutofit/>",
                Autofit::Resize => "><a:spAutoFit/>",
            });
            x.raw("</a:bodyPr>");
        }
    }
}

/// First value found along a chain of styles, nearest first.
fn pick<'s, T>(chain: &[&'s RunStyle], f: impl Fn(&'s RunStyle) -> Option<T>) -> Option<T> {
    chain.iter().find_map(|s| f(s))
}

/// Writes an `<a:rPr>` (or `tag`) element for the style resolved along
/// `chain`.
pub(crate) fn write_run_props(
    x: &mut Xml,
    tag: &str,
    chain: &[&RunStyle],
    ctx: &mut DrawCtx<'_>,
) -> Result<(), PptxError> {
    x.raw("<");
    x.raw(tag);
    if let Some(lang) = pick(chain, |s| s.lang.as_deref()) {
        x.attr("lang", lang);
    }
    if let Some(size) = pick(chain, |s| s.size_pt) {
        x.attr_int("sz", centipoints(size, FONT_SIZE_MIN, FONT_SIZE_MAX));
    }
    if let Some(b) = pick(chain, |s| s.bold) {
        x.raw(if b { " b=\"1\"" } else { " b=\"0\"" });
    }
    if let Some(i) = pick(chain, |s| s.italic) {
        x.raw(if i { " i=\"1\"" } else { " i=\"0\"" });
    }
    if let Some(u) = pick(chain, |s| s.underline) {
        x.attr("u", u.as_str());
    }
    if let Some(st) = pick(chain, |s| s.strike) {
        x.attr("strike", st.as_str());
    }
    if let Some(spc) = pick(chain, |s| s.char_spacing_pt) {
        x.attr_int("spc", centipoints(spc, -400_000, 400_000));
    }
    if let Some(base) = pick(chain, |s| s.baseline) {
        x.attr_int("baseline", base.value());
    }
    let color = pick(chain, |s| s.color);
    let highlight = pick(chain, |s| s.highlight);
    let face = pick(chain, |s| s.font_face.as_deref());
    let link = pick(chain, |s| s.hyperlink.as_ref());
    if color.is_none() && highlight.is_none() && face.is_none() && link.is_none() {
        x.raw(" dirty=\"0\"/>");
        return Ok(());
    }
    x.raw(" dirty=\"0\">");
    if let Some(c) = color {
        x.raw("<a:solidFill>");
        write_color(x, c, 0.0);
        x.raw("</a:solidFill>");
    }
    if let Some(h) = highlight {
        x.raw("<a:highlight>");
        write_color(x, h, 0.0);
        x.raw("</a:highlight>");
    }
    if let Some(face) = face {
        for tag in ["<a:latin", "<a:ea", "<a:cs"] {
            x.raw(tag);
            x.attr("typeface", face);
            x.raw("/>");
        }
    }
    if let Some(link) = link {
        ctx.write_hlink(x, link)?;
    }
    x.raw("</");
    x.raw(tag);
    x.raw(">");
    Ok(())
}

/// First paragraph property found along a chain, nearest first.
fn pick_p<'s, T>(
    chain: &[&'s ParagraphProps],
    f: impl Fn(&'s ParagraphProps) -> Option<T>,
) -> Option<T> {
    chain.iter().find_map(|s| f(s))
}

fn write_spacing(x: &mut Xml, tag: &str, spacing: Spacing) {
    x.raw("<");
    x.raw(tag);
    match spacing {
        Spacing::Points(pt) => {
            x.raw("><a:spcPts");
            x.attr_int("val", centipoints(pt, 0, 158_400));
        }
        Spacing::Multiple(m) => {
            x.raw("><a:spcPct");
            x.attr_int("val", emu_from_f64(m * 100_000.0).clamp(0, 13_200_000));
        }
    }
    x.raw("/></");
    x.raw(tag);
    x.raw(">");
}

/// Writes `<a:pPr>` resolved along `chain`, or nothing when every
/// property is inherited.
fn write_paragraph_props(x: &mut Xml, chain: &[&ParagraphProps]) {
    let align = pick_p(chain, |p| p.align);
    let line = pick_p(chain, |p| p.line_spacing);
    let before = pick_p(chain, |p| p.space_before_pt);
    let after = pick_p(chain, |p| p.space_after_pt);
    let bullet = pick_p(chain, |p| p.bullet.as_ref());
    let level = pick_p(chain, |p| p.level).map(|l| l.min(8));
    let rtl = pick_p(chain, |p| p.rtl);
    if align.is_none()
        && line.is_none()
        && before.is_none()
        && after.is_none()
        && bullet.is_none()
        && level.is_none()
        && rtl.is_none()
    {
        return;
    }
    x.raw("<a:pPr");
    if let Some(Bullet::Char { .. } | Bullet::Number { .. }) = bullet {
        let indent = pick_p(chain, |p| p.bullet_indent_pt)
            .map_or(BULLET_INDENT_EMU_DEFAULT, |pt| {
                emu_from_f64(pt * EMU_PER_POINT as f64).clamp(0, 51_206_400 / 9)
            });
        x.attr_int("marL", indent * (i64::from(level.unwrap_or(0)) + 1));
        x.attr_int("indent", -indent);
    }
    if let Some(l) = level {
        x.attr_int("lvl", i64::from(l));
    }
    if let Some(a) = align {
        x.attr("algn", a.as_str());
    }
    if let Some(r) = rtl {
        x.raw(if r { " rtl=\"1\"" } else { " rtl=\"0\"" });
    }
    x.raw(">");
    if let Some(s) = line {
        write_spacing(x, "a:lnSpc", s);
    }
    if let Some(pt) = before {
        write_spacing(x, "a:spcBef", Spacing::Points(pt));
    }
    if let Some(pt) = after {
        write_spacing(x, "a:spcAft", Spacing::Points(pt));
    }
    if let Some(b) = bullet {
        write_bullet(x, b);
    }
    x.raw("</a:pPr>");
}

fn write_bullet(x: &mut Xml, bullet: &Bullet) {
    match bullet {
        Bullet::None => x.raw("<a:buNone/>"),
        Bullet::Char { ch, font, color } => {
            if let Some(c) = color {
                x.raw("<a:buClr>");
                write_color(x, *c, 0.0);
                x.raw("</a:buClr>");
            }
            if let Some(f) = font {
                x.raw("<a:buFont");
                x.attr("typeface", f);
                x.raw("/>");
            }
            x.raw("<a:buChar");
            let mut buf = [0u8; 4];
            x.attr("char", ch.encode_utf8(&mut buf));
            x.raw("/>");
        }
        Bullet::Number { scheme, start_at } => {
            x.raw("<a:buAutoNum");
            x.attr("type", scheme.as_str());
            if *start_at != 1 {
                x.attr_int("startAt", i64::from((*start_at).clamp(1, 32_767)));
            }
            x.raw("/>");
        }
    }
}

/// Writes one run, turning embedded line feeds into `<a:br>`.
fn write_run(
    x: &mut Xml,
    run: &Run,
    chain: &[&RunStyle],
    ctx: &mut DrawCtx<'_>,
) -> Result<(), PptxError> {
    let mut full: [&RunStyle; 4] = [&run.style; 4];
    let depth = chain.len().min(3);
    full[1..=depth].copy_from_slice(&chain[..depth]);
    let styles = &full[..=depth];
    if run.kind == RunKind::SlideNumber {
        x.raw("<a:fld id=\"");
        x.raw(SLIDE_NUMBER_FIELD_ID);
        x.raw("\" type=\"slidenum\">");
        write_run_props(x, "a:rPr", styles, ctx)?;
        x.raw("<a:t>");
        match ctx.current_slide {
            Some(n) => x.int(i64::from(n)),
            None => x.raw("\u{2039}#\u{203A}"),
        }
        x.raw("</a:t></a:fld>");
        return Ok(());
    }
    for (i, line) in run.text.split('\n').enumerate() {
        if i > 0 {
            x.raw("<a:br>");
            write_run_props(x, "a:rPr", styles, ctx)?;
            x.raw("</a:br>");
        }
        if line.is_empty() && i > 0 {
            continue;
        }
        x.raw("<a:r>");
        write_run_props(x, "a:rPr", styles, ctx)?;
        x.raw("<a:t>");
        x.text(line);
        x.raw("</a:t></a:r>");
    }
    Ok(())
}

/// Writes the paragraphs of `body` (at least one `<a:p>`), with character
/// and paragraph defaults inherited from `outer_styles` / `outer_paras`
/// (nearest first) after the body's own.
pub(crate) fn write_paragraphs(
    x: &mut Xml,
    body: &TextBody,
    outer_styles: &[&RunStyle],
    outer_paras: &[&ParagraphProps],
    ctx: &mut DrawCtx<'_>,
) -> Result<(), PptxError> {
    let mut styles: [&RunStyle; 3] = [&body.style; 3];
    let s_depth = outer_styles.len().min(2);
    styles[1..=s_depth].copy_from_slice(&outer_styles[..s_depth]);
    let styles = &styles[..=s_depth];
    if body.paragraphs.is_empty() {
        x.raw("<a:p>");
        write_end_props(x, styles);
        x.raw("</a:p>");
        return Ok(());
    }
    for para in &body.paragraphs {
        let mut paras: [&ParagraphProps; 4] = [&para.props; 4];
        paras[1] = &body.paragraph;
        let p_depth = outer_paras.len().min(2);
        paras[2..2 + p_depth].copy_from_slice(&outer_paras[..p_depth]);
        x.raw("<a:p>");
        write_paragraph_props(x, &paras[..2 + p_depth]);
        for run in &para.runs {
            write_run(x, run, styles, ctx)?;
        }
        let end_style = para.runs.first().map_or(&body.style, |r| &r.style);
        let mut end: [&RunStyle; 4] = [end_style; 4];
        end[1..=styles.len()].copy_from_slice(styles);
        write_end_props(x, &end[..=styles.len()]);
        x.raw("</a:p>");
    }
    Ok(())
}

/// `<a:endParaRPr>` keeps the size of the last line; links are not
/// repeated on it.
fn write_end_props(x: &mut Xml, chain: &[&RunStyle]) {
    x.raw("<a:endParaRPr");
    if let Some(lang) = pick(chain, |s| s.lang.as_deref()) {
        x.attr("lang", lang);
    }
    if let Some(size) = pick(chain, |s| s.size_pt) {
        x.attr_int("sz", centipoints(size, FONT_SIZE_MIN, FONT_SIZE_MAX));
    }
    x.raw(" dirty=\"0\"/>");
}

/// Writes a complete `<p:txBody>` (or `tag`) for a shape.
pub(crate) fn write_text_body(
    x: &mut Xml,
    tag: &str,
    body: &TextBody,
    ctx: &mut DrawCtx<'_>,
) -> Result<(), PptxError> {
    x.raw("<");
    x.raw(tag);
    x.raw(">");
    write_body_pr(x, &body.body);
    x.raw("<a:lstStyle/>");
    write_paragraphs(x, body, &[], &[], ctx)?;
    x.raw("</");
    x.raw(tag);
    x.raw(">");
    Ok(())
}

/// A rough height of `body` laid out in a box `width_emu` wide, used to
/// size table rows and page long tables. Assumes an average glyph width of
/// half the font size and 1.2 line height.
pub(crate) fn estimate_height_emu(body: &TextBody, width_emu: i64, fallback_size_pt: f64) -> i64 {
    let size_pt = body
        .style
        .size_pt
        .unwrap_or(fallback_size_pt)
        .clamp(1.0, 4000.0);
    let glyph_emu = (size_pt * 0.5 * EMU_PER_POINT as f64).max(1.0);
    let per_line = ((width_emu.max(1) as f64) / glyph_emu).floor().max(1.0);
    let lines_of = |chars: usize| (chars as f64 / per_line).ceil().max(1.0);
    let mut lines = 0.0f64;
    for para in body.paragraphs.iter().take(100_000) {
        let mut chars = 0usize;
        for run in &para.runs {
            for (i, seg) in run.text.split('\n').enumerate() {
                if i > 0 {
                    lines += lines_of(chars);
                    chars = 0;
                }
                chars = chars.saturating_add(seg.chars().count());
            }
        }
        lines += lines_of(chars);
    }
    emu_from_f64(lines.max(1.0) * size_pt * 1.2 * EMU_PER_POINT as f64)
}

/// Writes `<a:lvl1pPr>` holding a placeholder's default formatting, as
/// inherited by the slides that fill it.
pub(crate) fn write_run_props_level1(
    x: &mut Xml,
    body: &TextBody,
    ctx: &mut DrawCtx<'_>,
) -> Result<(), PptxError> {
    if body.style == RunStyle::default() && body.paragraph.align.is_none() {
        return Ok(());
    }
    x.raw("<a:lvl1pPr");
    if let Some(a) = body.paragraph.align {
        x.attr("algn", a.as_str());
    }
    x.raw(">");
    write_run_props(x, "a:defRPr", &[&body.style], ctx)?;
    x.raw("</a:lvl1pPr>");
    Ok(())
}
