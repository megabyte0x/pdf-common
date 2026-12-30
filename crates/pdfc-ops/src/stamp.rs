//! Stamps: text (with page numbers, totals, labels and Bates numbers),
//! and another PDF page as a watermark, on top of or underneath page
//! content.
//!
//! Text uses one of the 14 standard fonts (ISO 32000-2 §9.6.2.2) with
//! their published widths, so alignment is exact. Opacity is set with an
//! `/ExtGState` (`/ca`, `/CA`, §8.4.5). Positions are measured on the page
//! as displayed (after `/Rotate`, within the crop box), so a stamp reads
//! upright whatever the page rotation. Pages that get the same stamp share
//! one content stream.
//!
//! In a tagged document a stamp is marked as an artifact: decoration that is
//! not part of the text, as PDF/UA asks of page numbers and watermarks. A
//! stamped page keeps a file fit for PDF/UA if its own fonts are embedded.
//! A text stamp does not, because the standard fonts are not embedded.

use std::collections::HashMap;

use pdfc_core::{Dictionary, Document, Object, ObjectId};

use crate::boxes::target_pages;
use crate::doc::{add_content_stream, add_resource, crop_box, rotation, wrap_contents};
use crate::error::{OpsResult, invalid};
use crate::geom::{Matrix, push_number};
use crate::labels::page_labels;
use crate::std14::StandardFont;
use crate::xobject::{PageForm, PageImporter, display_matrix, draw_as_one};

const HEX_DIGITS: &[u8; 16] = b"0123456789ABCDEF";

/// Longest stamp text, in bytes, after template expansion.
pub const MAX_STAMP_TEXT_BYTES: usize = 1 << 16;

/// Where a stamp sits on the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Anchor {
    /// Top-left corner.
    TopLeft,
    /// Top edge, centred.
    Top,
    /// Top-right corner.
    TopRight,
    /// Left edge, centred vertically.
    Left,
    /// Centre of the page.
    Center,
    /// Right edge, centred vertically.
    Right,
    /// Bottom-left corner.
    BottomLeft,
    /// Bottom edge, centred.
    Bottom,
    /// Bottom-right corner.
    BottomRight,
    /// Centred and turned along the diagonal from bottom-left to top-right
    /// (the stamp's own rotation is added).
    Diagonal,
}

impl Anchor {
    /// -1 (left/bottom), 0 (centre), 1 (right/top).
    const fn sides(self) -> (i8, i8) {
        match self {
            Self::TopLeft => (-1, 1),
            Self::Top => (0, 1),
            Self::TopRight => (1, 1),
            Self::Left => (-1, 0),
            Self::Center | Self::Diagonal => (0, 0),
            Self::Right => (1, 0),
            Self::BottomLeft => (-1, -1),
            Self::Bottom => (0, -1),
            Self::BottomRight => (1, -1),
        }
    }
}

/// Position, rotation, opacity and layer shared by every stamp.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    /// Reference point on the page.
    pub anchor: Anchor,
    /// Distance from the anchored edges towards the page centre, in points
    /// (`x`, `y`); for centred directions, a shift right and up.
    pub offset_pt: (f64, f64),
    /// Counter-clockwise rotation about the stamp's centre, in degrees.
    pub rotation_deg: f64,
    /// 0 (invisible) to 1 (opaque).
    pub opacity: f64,
    /// Draw before the page content instead of after it.
    pub underneath: bool,
}

impl Default for Placement {
    fn default() -> Self {
        Self {
            anchor: Anchor::Center,
            offset_pt: (0.0, 0.0),
            rotation_deg: 0.0,
            opacity: 1.0,
            underneath: false,
        }
    }
}

impl Placement {
    fn validate(&self) -> OpsResult<()> {
        let finite = [
            self.offset_pt.0,
            self.offset_pt.1,
            self.rotation_deg,
            self.opacity,
        ]
        .iter()
        .all(|v| v.is_finite());
        if !finite || !(0.0..=1.0).contains(&self.opacity) {
            return Err(invalid(
                "stamp offset, rotation and opacity must be finite, opacity 0 to 1",
            ));
        }
        Ok(())
    }

    /// Maps stamp space (a `width x height` box centred on the origin) to
    /// page space for a page shown `page_w x page_h` by `display`.
    fn matrix(
        &self,
        width_pt: f64,
        height_pt: f64,
        page_w: f64,
        page_h: f64,
        display: &Matrix,
    ) -> Matrix {
        let (sx, sy) = self.anchor.sides();
        let centre = |side: i8, page: f64, size: f64, offset: f64| match side {
            -1 => offset + size / 2.0,
            1 => page - offset - size / 2.0,
            _ => page / 2.0 + offset,
        };
        let cx = centre(sx, page_w, width_pt, self.offset_pt.0);
        let cy = centre(sy, page_h, height_pt, self.offset_pt.1);
        let mut degrees = self.rotation_deg;
        if self.anchor == Anchor::Diagonal {
            degrees += page_h.atan2(page_w).to_degrees();
        }
        let to_page = display.inverse().unwrap_or(Matrix::IDENTITY);
        Matrix::rotate_degrees(degrees)
            .then(&Matrix::translate(cx, cy))
            .then(&to_page)
    }
}

/// A text stamp. `text` may hold several lines (`\n`) and these fields,
/// filled in per page: `{page}` (1-based number), `{total}` (page count),
/// `{label}` (the page label, see [`crate::labels`]) and `{bates}` (Bates
/// number: `bates_start` plus the position among stamped pages, padded to
/// `bates_digits`).
#[derive(Clone, Debug, PartialEq)]
pub struct TextStamp {
    /// The text or template.
    pub text: String,
    /// Typeface.
    pub font: StandardFont,
    /// Font size in points.
    pub size_pt: f64,
    /// Fill colour, RGB 0 to 1.
    pub color_rgb: [f64; 3],
    /// Distance between baselines, as a multiple of the font size.
    pub line_spacing: f64,
    /// Where and how to draw.
    pub placement: Placement,
    /// First Bates number.
    pub bates_start: u64,
    /// Minimum digits of a Bates number (zero padded).
    pub bates_digits: usize,
}

impl TextStamp {
    /// Black 12-point Helvetica, centred.
    #[must_use]
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            font: StandardFont::Helvetica,
            size_pt: 12.0,
            color_rgb: [0.0; 3],
            line_spacing: 1.2,
            placement: Placement::default(),
            bates_start: 1,
            bates_digits: 6,
        }
    }

    fn validate(&self) -> OpsResult<()> {
        self.placement.validate()?;
        let good_size = self.size_pt.is_finite() && self.size_pt > 0.0 && self.size_pt < 10_000.0;
        let good_colour = self.color_rgb.iter().all(|c| (0.0..=1.0).contains(c));
        let good_spacing = self.line_spacing.is_finite() && self.line_spacing >= 0.0;
        if !(good_size && good_colour && good_spacing) {
            return Err(invalid("stamp size must be 0 to 10000, colour 0 to 1"));
        }
        if self.text.len() > MAX_STAMP_TEXT_BYTES || self.bates_digits > 32 {
            return Err(crate::OpsError::Limit("stamp text"));
        }
        Ok(())
    }

    fn uses(&self, field: &str) -> bool {
        self.text.contains(field)
    }
}

/// Per-page values for template fields.
struct Fields<'l> {
    page: usize,
    total: usize,
    bates: u64,
    label: Option<&'l str>,
}

fn expand(stamp: &TextStamp, fields: &Fields<'_>) -> String {
    let mut text = stamp.text.clone();
    if text.contains('{') {
        let page = fields.page.to_string();
        text = text
            .replace("{page}", &page)
            .replace("{total}", &fields.total.to_string());
        let bates = format!("{:0width$}", fields.bates, width = stamp.bates_digits);
        text = text.replace("{bates}", &bates);
        text = text.replace("{label}", fields.label.unwrap_or(&page));
    }
    text
}

/// Resources a stamp needs on every page, created once per call.
pub(crate) struct Shared {
    font: Option<ObjectId>,
    state: Option<ObjectId>,
    open: Option<ObjectId>,
    streams: HashMap<Vec<u8>, ObjectId>,
    /// Whether the document is tagged, so that content which is not part of
    /// its text has to say so.
    tagged: bool,
}

impl Shared {
    pub(crate) fn new(
        document: &mut Document<'_>,
        font: Option<StandardFont>,
        opacity: f64,
        underneath: bool,
    ) -> Self {
        let font = font.map(|font| font.add_to(document));
        let tagged = crate::structure::is_tagged(document);
        let state = (opacity < 1.0).then(|| {
            let mut gs = Dictionary::with_capacity(3);
            gs.set("Type", Object::name("ExtGState"));
            gs.set("ca", opacity);
            gs.set("CA", opacity);
            document.add_object(gs)
        });
        // On top: the page content is wrapped in q ... Q so its graphics
        // state does not leak into the stamp.
        let open = (!underneath).then(|| add_content_stream(document, b"q\n".to_vec()));
        Self {
            font,
            state,
            open,
            streams: HashMap::new(),
            tagged,
        }
    }

    /// Adds the stamp `drawing` to `page` (reusing an identical stream). In a
    /// tagged document it is marked as an artifact (ISO 32000-2 §14.8.2.2),
    /// which readers for the blind pass over.
    fn attach(
        &mut self,
        document: &mut Document<'_>,
        page: ObjectId,
        drawing: &[u8],
    ) -> OpsResult<()> {
        let mut content = Vec::with_capacity(drawing.len() + 24);
        if self.open.is_some() {
            // Ends what `open` began. The page may end without white space.
            content.extend_from_slice(b"\nQ\n");
        }
        if self.tagged {
            content.extend_from_slice(b"/Artifact BMC\n");
        }
        content.extend_from_slice(drawing);
        if self.tagged {
            content.extend_from_slice(b"EMC\n");
        }
        let id = if let Some(&id) = self.streams.get(&content) {
            id
        } else {
            let id = add_content_stream(document, content.clone());
            self.streams.insert(content, id);
            id
        };
        match self.open {
            Some(open) => wrap_contents(document, page, &[open], &[id]),
            None => wrap_contents(document, page, &[id], &[]),
        }
    }

    fn state_name(
        &self,
        document: &mut Document<'_>,
        page: ObjectId,
    ) -> OpsResult<Option<Vec<u8>>> {
        self.state
            .map(|id| add_resource(document, page, b"ExtGState", "GSs", Object::Reference(id)))
            .transpose()
    }
}

/// Stamps `stamp` on the pages at `indices` (`None`: every page).
///
/// # Errors
/// [`crate::OpsError::Invalid`] for bad sizes, colours or opacity, or an
/// index out of range.
pub fn stamp_text(
    document: &mut Document<'_>,
    indices: Option<&[usize]>,
    stamp: &TextStamp,
) -> OpsResult<()> {
    stamp.validate()?;
    let all_pages = crate::doc::page_list(document)?;
    let pages = target_pages(document, indices)?;
    let labels = if stamp.uses("{label}") {
        page_labels(document)
    } else {
        Vec::new()
    };
    let mut shared = Shared::new(
        document,
        Some(stamp.font),
        stamp.placement.opacity,
        stamp.placement.underneath,
    );
    let font_id = shared
        .font
        .unwrap_or_else(|| unreachable!("a font was requested"));
    let numbers: HashMap<ObjectId, usize> = all_pages
        .iter()
        .enumerate()
        .map(|(number, &page)| (page, number))
        .collect();
    for (position, page) in pages.into_iter().enumerate() {
        let number = numbers.get(&page).copied().unwrap_or(0);
        let fields = Fields {
            page: number + 1,
            total: all_pages.len(),
            bates: stamp.bates_start.saturating_add(position as u64),
            label: labels.get(number).map(String::as_str),
        };
        let text = expand(stamp, &fields);
        let font_name = add_resource(document, page, b"Font", "Fs", Object::Reference(font_id))?;
        let state_name = shared.state_name(document, page)?;
        let content = text_content(
            document,
            page,
            stamp,
            &text,
            &font_name,
            state_name.as_deref(),
        );
        shared.attach(document, page, &content)?;
    }
    Ok(())
}

fn text_content(
    document: &Document<'_>,
    page: ObjectId,
    stamp: &TextStamp,
    text: &str,
    font_name: &[u8],
    state_name: Option<&[u8]>,
) -> Vec<u8> {
    let size = stamp.size_pt;
    let lines: Vec<Vec<u8>> = text
        .split('\n')
        .map(|line| stamp.font.encode(line))
        .collect();
    let widths: Vec<f64> = lines
        .iter()
        .map(|line| stamp.font.text_width(line, size))
        .collect();
    let block_w = widths.iter().copied().fold(0.0_f64, f64::max);
    let (ascent, descent) = stamp.font.vertical_metrics();
    let (ascent, descent) = (ascent * size / 1000.0, descent * size / 1000.0);
    let leading = size * stamp.line_spacing;
    let block_h = ascent - descent + leading * (lines.len() - 1) as f64;
    let crop = crop_box(document, page);
    let rotate = rotation(document, page);
    let display = display_matrix(&crop, rotate);
    let (page_w, page_h) = if rotate % 180 == 0 {
        (crop.width(), crop.height())
    } else {
        (crop.height(), crop.width())
    };
    let matrix = stamp
        .placement
        .matrix(block_w, block_h, page_w, page_h, &display);
    let mut out = Vec::with_capacity(96 + text.len() * 2);
    out.extend_from_slice(b"q ");
    matrix.push_cm(&mut out);
    if let Some(name) = state_name {
        push_name(&mut out, name);
        out.extend_from_slice(b" gs ");
    }
    for c in stamp.color_rgb {
        push_number(&mut out, c);
    }
    out.extend_from_slice(b"rg BT ");
    push_name(&mut out, font_name);
    out.push(b' ');
    push_number(&mut out, size);
    out.extend_from_slice(b"Tf\n");
    let (horizontal, _) = stamp.placement.anchor.sides();
    for (index, (line, width)) in lines.iter().zip(&widths).enumerate() {
        let x = match horizontal {
            -1 => -block_w / 2.0,
            1 => block_w / 2.0 - width,
            _ => -width / 2.0,
        };
        let y = block_h / 2.0 - ascent - leading * index as f64;
        out.extend_from_slice(b"1 0 0 1 ");
        push_number(&mut out, x);
        push_number(&mut out, y);
        out.extend_from_slice(b"Tm <");
        for &byte in line {
            out.push(HEX_DIGITS[usize::from(byte >> 4)]);
            out.push(HEX_DIGITS[usize::from(byte & 15)]);
        }
        out.extend_from_slice(b"> Tj\n");
    }
    out.extend_from_slice(b"ET Q\n");
    out
}

fn push_name(out: &mut Vec<u8>, name: &[u8]) {
    out.push(b'/');
    out.extend_from_slice(name);
}

/// Numbers pages with `template` (for example `"Page {page} of {total}"`),
/// 10-point Helvetica centred 20 points above the bottom edge.
///
/// # Errors
/// As [`stamp_text`].
pub fn add_page_numbers(
    document: &mut Document<'_>,
    indices: Option<&[usize]>,
    template: &str,
) -> OpsResult<()> {
    let mut stamp = TextStamp::new(template);
    stamp.size_pt = 10.0;
    stamp.placement.anchor = Anchor::Bottom;
    stamp.placement.offset_pt = (0.0, 20.0);
    stamp_text(document, indices, &stamp)
}

/// Adds Bates numbers (`prefix` followed by `start`, `start + 1`, ...
/// padded to `digits`) at the bottom right of every page.
///
/// # Errors
/// As [`stamp_text`].
pub fn add_bates_numbers(
    document: &mut Document<'_>,
    prefix: &str,
    start: u64,
    digits: usize,
) -> OpsResult<()> {
    let mut stamp = TextStamp::new(format!("{prefix}{{bates}}"));
    stamp.size_pt = 10.0;
    stamp.bates_start = start;
    stamp.bates_digits = digits;
    stamp.placement.anchor = Anchor::BottomRight;
    stamp.placement.offset_pt = (20.0, 20.0);
    stamp_text(document, None, &stamp)
}

/// How another PDF page is stamped.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageStamp {
    /// Where and how to draw.
    pub placement: Placement,
    /// Scale the stamp to fit inside each page (keeping its aspect ratio);
    /// otherwise draw it at its own size.
    pub fit: bool,
    /// Extra scale factor applied after fitting.
    pub scale: f64,
}

impl Default for PageStamp {
    fn default() -> Self {
        Self {
            placement: Placement::default(),
            fit: false,
            scale: 1.0,
        }
    }
}

/// Stamps page `stamp_page` (0-based) of `source` onto the pages at
/// `indices` (`None`: every page) of `document`, as a shared form `XObject`.
///
/// What the page shows comes along, with the state of its layers. Its
/// links, notes and form fields do not. To put the pages of `source` on the
/// pages of `document` one by one, see [`crate::overlay`].
///
/// # Errors
/// [`crate::OpsError::Invalid`] for a missing page, bad placement or a
/// non-positive scale, and [`crate::OpsError::Unsupported`] when `source`
/// is still encrypted.
pub fn stamp_page(
    document: &mut Document<'_>,
    source: &Document<'_>,
    stamp_page: usize,
    indices: Option<&[usize]>,
    options: &PageStamp,
) -> OpsResult<()> {
    options.validate()?;
    let pages = target_pages(document, indices)?;
    let mut importer = PageImporter::new(source)?;
    let form = importer.form(document, stamp_page)?;
    importer.finish(document)?;
    if options.placement.opacity < 1.0 {
        draw_as_one(document, form.id);
    }
    let mut shared = Shared::new(
        document,
        None,
        options.placement.opacity,
        options.placement.underneath,
    );
    for page in pages {
        draw_form(document, &mut shared, page, &form, options)?;
    }
    Ok(())
}

impl PageStamp {
    pub(crate) fn validate(&self) -> OpsResult<()> {
        self.placement.validate()?;
        if !(self.scale.is_finite() && self.scale > 0.0) {
            return Err(invalid("stamp scale must be positive and finite"));
        }
        Ok(())
    }
}

/// Draws `form` on `page` as `options` say.
pub(crate) fn draw_form(
    document: &mut Document<'_>,
    shared: &mut Shared,
    page: ObjectId,
    form: &PageForm,
    options: &PageStamp,
) -> OpsResult<()> {
    let crop = crop_box(document, page);
    let rotate = rotation(document, page);
    let (page_w, page_h) = if rotate % 180 == 0 {
        (crop.width(), crop.height())
    } else {
        (crop.height(), crop.width())
    };
    let fit = if options.fit {
        (page_w / form.width_pt).min(page_h / form.height_pt)
    } else {
        1.0
    };
    let scale = fit * options.scale;
    let (w, h) = (form.width_pt * scale, form.height_pt * scale);
    let place = options
        .placement
        .matrix(w, h, page_w, page_h, &display_matrix(&crop, rotate));
    let matrix = Matrix::translate(-form.width_pt / 2.0, -form.height_pt / 2.0)
        .then(&Matrix::scale(scale, scale))
        .then(&place);
    let name = add_resource(document, page, b"XObject", "Xs", Object::Reference(form.id))?;
    let state = shared.state_name(document, page)?;
    let mut content = b"q ".to_vec();
    matrix.push_cm(&mut content);
    if let Some(state) = state {
        push_name(&mut content, &state);
        content.extend_from_slice(b" gs ");
    }
    push_name(&mut content, &name);
    content.extend_from_slice(b" Do Q\n");
    shared.attach(document, page, &content)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::doc::{page_content, page_list, tests_support::pages_document};

    fn content_text(document: &Document<'_>, index: usize) -> String {
        let page = page_list(document).unwrap()[index];
        String::from_utf8_lossy(&page_content(document, page)).into_owned()
    }

    #[test]
    fn page_numbers_and_shared_streams() {
        let mut document = pages_document(3);
        add_page_numbers(&mut document, None, "{page}/{total}").unwrap();
        let text = content_text(&document, 1);
        assert!(text.starts_with("q\n"), "{text}");
        assert!(text.contains("<322F33> Tj"), "{text}"); // "2/3"
        let before = document.objects.len();
        let mut same = TextStamp::new("DRAFT");
        same.placement.opacity = 0.5;
        same.placement.anchor = Anchor::Diagonal;
        stamp_text(&mut document, None, &same).unwrap();
        // One font, one state, one opener, one shared stamp stream.
        assert_eq!(document.objects.len(), before + 4);
        assert!(content_text(&document, 2).contains("/GSs1 gs"));
    }

    #[test]
    fn alignment_uses_font_widths() {
        let mut document = pages_document(1);
        let mut stamp = TextStamp::new("AA");
        stamp.size_pt = 10.0;
        stamp.placement.anchor = Anchor::BottomRight;
        stamp.placement.offset_pt = (10.0, 10.0);
        stamp_text(&mut document, None, &stamp).unwrap();
        // Block 13.34 wide, centre at 612 - 10 - 6.67.
        let text = content_text(&document, 0);
        assert!(text.contains("cm\n") && text.contains("595.33"), "{text}");
        assert!(stamp_text(&mut document, Some(&[5]), &stamp).is_err());
        stamp.placement.opacity = 2.0;
        assert!(stamp_text(&mut document, None, &stamp).is_err());
    }

    #[test]
    fn bates_and_watermark() {
        let mut document = pages_document(2);
        add_bates_numbers(&mut document, "ABC", 7, 4).unwrap();
        assert!(content_text(&document, 1).contains(&hex("ABC0008")));
        let source = pages_document(1);
        let options = PageStamp {
            fit: true,
            placement: Placement {
                underneath: true,
                ..Placement::default()
            },
            ..PageStamp::default()
        };
        stamp_page(&mut document, &source, 0, None, &options).unwrap();
        let text = content_text(&document, 0);
        assert!(text.starts_with("q 1 0 0 1 0 0 cm\n/Xs1 Do Q"), "{text}");
        let saved = crate::doc::save(&document);
        assert_eq!(Document::load(&saved).unwrap().page_ids().len(), 2);
        assert!(stamp_page(&mut document, &source, 3, None, &options).is_err());
    }

    fn hex(text: &str) -> String {
        text.bytes().fold(String::new(), |mut out, b| {
            out.push(char::from(b"0123456789ABCDEF"[usize::from(b >> 4)]));
            out.push(char::from(b"0123456789ABCDEF"[usize::from(b & 15)]));
            out
        })
    }
}
