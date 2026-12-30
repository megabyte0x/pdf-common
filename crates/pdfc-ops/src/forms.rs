//! Interactive forms (ISO 32000-2 §12.7): listing the fields of a form,
//! filling them in, and drawing what each field shows.
//!
//! PDF 2.0 retires `/NeedAppearances`, the flag that asked the reader to
//! draw the fields itself, and requires every field to carry its own
//! appearance. [`set_field`] therefore redraws the field it changes, and
//! [`generate_appearances`] redraws every field and removes the flag.
//!
//! What is drawn: text fields (one line, several lines, comb fields,
//! passwords as asterisks), choice fields (the chosen entry of a drop-down
//! list, the entries of a list box with the chosen ones highlighted),
//! and check boxes and radio buttons (switched to the right one of their
//! existing appearances, or given a check mark or dot when they have
//! none). A push button or a signature field that has an appearance keeps
//! it; one that has none gets one, because PDF 2.0 wants an appearance on
//! every widget with an area: the button its frame and caption, the
//! unsigned signature field an empty one.
//!
//! Text is set in the field's own font when that is one of the standard
//! 14 fonts with Windows encoding, and in Helvetica otherwise. Characters
//! outside Windows-1252 are drawn as `?` and counted in the report.
//! Scripts that format or compute values are never run, and rich text is
//! drawn as plain text.

use std::collections::{HashMap, HashSet};

use pdfc_core::{Dictionary, Document, Object, ObjectId, Stream};

use crate::error::{OpsError, OpsResult, invalid};
use crate::geom::push_number;
use crate::std14::StandardFont;
use crate::text::{decode_text, text_object_for};

/// Most fields read from one form.
pub const FIELDS_MAX: usize = 1 << 16;
/// Deepest nesting of fields.
pub const FIELD_DEPTH_MAX: usize = 64;
/// Most entries of a choice field.
pub const CHOICE_OPTIONS_MAX: usize = 1 << 16;
/// Longest text drawn in one field, in bytes.
pub const FIELD_TEXT_BYTES_MAX: usize = 1 << 20;

const FLAG_READ_ONLY: i64 = 1;
const FLAG_REQUIRED: i64 = 1 << 1;
const FLAG_MULTILINE: i64 = 1 << 12;
const FLAG_PASSWORD: i64 = 1 << 13;
const FLAG_RADIO: i64 = 1 << 15;
const FLAG_PUSH_BUTTON: i64 = 1 << 16;
const FLAG_COMBO: i64 = 1 << 17;
const FLAG_EDIT: i64 = 1 << 18;
const FLAG_MULTI_SELECT: i64 = 1 << 21;
const FLAG_COMB: i64 = 1 << 24;

/// The kind of a field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FieldKind {
    /// A text field.
    Text {
        /// Several lines.
        multiline: bool,
        /// The value is shown as asterisks.
        password: bool,
        /// The characters sit in equally wide cells.
        comb: bool,
    },
    /// A check box.
    CheckBox,
    /// A group of radio buttons.
    Radio,
    /// A push button. It has no value.
    PushButton,
    /// A choice field.
    Choice {
        /// A drop-down list; otherwise a list box.
        combo: bool,
        /// The user may type a value that is not in the list.
        editable: bool,
        /// Several entries may be chosen.
        multiple: bool,
    },
    /// A signature field.
    Signature,
    /// A field whose type is missing or unknown.
    Unknown,
}

/// The value of a field.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum FieldValue {
    /// No value.
    #[default]
    None,
    /// The text of a text field.
    Text(String),
    /// The state of a check box or radio group: the name of the chosen
    /// button, or `Off`.
    State(String),
    /// The chosen entries of a choice field, by their export values.
    Choices(Vec<String>),
}

/// One entry of a choice field, or one state of a check box or radio
/// group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChoiceOption {
    /// The value stored in the document when this entry is chosen.
    pub export: String,
    /// The text shown to the user.
    pub display: String,
}

/// One place where a field is shown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Widget {
    /// The widget annotation.
    pub id: ObjectId,
    /// The 0-based page it is on, when that can be told.
    pub page: Option<usize>,
    /// Its rectangle on the page: left, bottom, right, top.
    pub rect: [f64; 4],
}

/// One field of the form.
#[derive(Clone, Debug, PartialEq)]
pub struct FormField {
    /// The full name: the names of the field and its ancestors, joined
    /// with full stops.
    pub name: String,
    /// The kind of field.
    pub kind: FieldKind,
    /// The current value.
    pub value: FieldValue,
    /// The entries of a choice field, or the states (other than `Off`) of
    /// a check box or radio group.
    pub options: Vec<ChoiceOption>,
    /// The user may not change the field.
    pub read_only: bool,
    /// The field must have a value when the form is sent.
    pub required: bool,
    /// The longest text a text field takes, in characters.
    pub max_len: Option<usize>,
    /// Where the field is shown.
    pub widgets: Vec<Widget>,
    /// The field's object.
    pub id: ObjectId,
}

/// What [`generate_appearances`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppearanceReport {
    /// Fields in the form.
    pub fields: usize,
    /// Widgets that were drawn or switched to the right state.
    pub widgets_drawn: usize,
    /// Widgets left alone: push buttons and signature fields that already
    /// have an appearance, fields of an unknown kind, and widgets without
    /// a usable rectangle.
    pub widgets_skipped: usize,
    /// Characters that the font cannot show and that were drawn as `?`.
    pub characters_replaced: usize,
    /// Fields that carry a script to format, check or compute their
    /// value. Scripts are never run: the stored value is drawn as it is.
    pub fields_with_scripts: usize,
    /// `/NeedAppearances` was set and has been removed.
    pub need_appearances_removed: bool,
}

// ----- reading the field tree -------------------------------------------------

/// Attributes a field takes from its ancestors when it has none itself.
#[derive(Clone, Default)]
struct Inherited {
    name: String,
    field_type: Option<Vec<u8>>,
    flags: i64,
    value: Option<Object<'static>>,
    default_appearance: Option<Vec<u8>>,
    quadding: Option<i64>,
    max_len: Option<i64>,
    options: Option<Object<'static>>,
}

/// A terminal field with everything needed to draw it.
struct Terminal {
    id: ObjectId,
    attributes: Inherited,
    widgets: Vec<ObjectId>,
    has_script: bool,
}

fn form_dictionary<'s, 'a>(document: &'s Document<'a>) -> Option<&'s Dictionary<'a>> {
    let catalog = document.catalog().ok()?;
    document
        .dereference(catalog.get(b"AcroForm").ok()?)
        .as_dict()
        .ok()
}

fn references(document: &Document<'_>, dict: &Dictionary<'_>, key: &[u8]) -> Vec<ObjectId> {
    dict.get(key)
        .map(|value| document.dereference(value))
        .and_then(Object::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|entry| entry.as_reference().ok())
                .collect()
        })
        .unwrap_or_default()
}

fn terminals(document: &Document<'_>) -> OpsResult<Vec<Terminal>> {
    let Some(form) = form_dictionary(document) else {
        return Ok(Vec::new());
    };
    let top = Inherited {
        default_appearance: form
            .get(b"DA")
            .and_then(Object::as_str)
            .ok()
            .map(<[u8]>::to_vec),
        quadding: form.get(b"Q").and_then(Object::as_i64).ok(),
        ..Inherited::default()
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut stack: Vec<(ObjectId, Inherited, usize)> = references(document, form, b"Fields")
        .into_iter()
        .rev()
        .map(|id| (id, top.clone(), 1))
        .collect();
    while let Some((id, parent, depth)) = stack.pop() {
        if depth > FIELD_DEPTH_MAX {
            return Err(OpsError::Limit("form field depth"));
        }
        if !seen.insert(id) {
            continue;
        }
        if seen.len() > FIELDS_MAX {
            return Err(OpsError::Limit("form fields"));
        }
        let Ok(dict) = document.get_dictionary(id) else {
            continue;
        };
        let mut own = parent;
        if let Ok(part) = dict.get(b"T").and_then(Object::as_str) {
            if !own.name.is_empty() {
                own.name.push('.');
            }
            own.name.push_str(&decode_text(part));
        }
        if let Ok(kind) = dict.get(b"FT").and_then(Object::as_name) {
            own.field_type = Some(kind.to_vec());
        }
        if let Ok(flags) = dict.get(b"Ff").and_then(Object::as_i64) {
            own.flags = flags;
        }
        if let Ok(value) = dict.get(b"V") {
            own.value = Some(document.dereference(value).clone().into_owned());
        }
        if let Ok(da) = dict.get(b"DA").and_then(Object::as_str) {
            own.default_appearance = Some(da.to_vec());
        }
        if let Ok(quadding) = dict.get(b"Q").and_then(Object::as_i64) {
            own.quadding = Some(quadding);
        }
        if let Ok(max_len) = dict.get(b"MaxLen").and_then(Object::as_i64) {
            own.max_len = Some(max_len);
        }
        if let Ok(options) = dict.get(b"Opt") {
            own.options = Some(document.dereference(options).clone().into_owned());
        }
        let kids = references(document, dict, b"Kids");
        let (fields, widgets): (Vec<ObjectId>, Vec<ObjectId>) = kids.into_iter().partition(|kid| {
            document
                .get_dictionary(*kid)
                .is_ok_and(|kid| kid.has(b"T") || kid.has(b"Kids"))
        });
        if !fields.is_empty() {
            for kid in fields.into_iter().rev() {
                stack.push((kid, own.clone(), depth + 1));
            }
            continue;
        }
        let widgets = if widgets.is_empty() && dict.has(b"Rect") {
            vec![id]
        } else {
            widgets
        };
        out.push(Terminal {
            id,
            attributes: own,
            widgets,
            has_script: dict.has(b"AA"),
        });
    }
    Ok(out)
}

fn kind_of(attributes: &Inherited) -> FieldKind {
    let flags = attributes.flags;
    let has = |flag: i64| flags & flag != 0;
    match attributes.field_type.as_deref() {
        Some(b"Tx") => FieldKind::Text {
            multiline: has(FLAG_MULTILINE),
            password: has(FLAG_PASSWORD),
            comb: has(FLAG_COMB)
                && !has(FLAG_MULTILINE)
                && !has(FLAG_PASSWORD)
                && attributes.max_len.is_some_and(|len| len > 0),
        },
        Some(b"Btn") if has(FLAG_PUSH_BUTTON) => FieldKind::PushButton,
        Some(b"Btn") if has(FLAG_RADIO) => FieldKind::Radio,
        Some(b"Btn") => FieldKind::CheckBox,
        Some(b"Ch") => FieldKind::Choice {
            combo: has(FLAG_COMBO),
            editable: has(FLAG_COMBO) && has(FLAG_EDIT),
            multiple: has(FLAG_MULTI_SELECT),
        },
        Some(b"Sig") => FieldKind::Signature,
        _ => FieldKind::Unknown,
    }
}

fn value_of(kind: FieldKind, value: Option<&Object<'_>>) -> FieldValue {
    match (kind, value) {
        (FieldKind::Text { .. }, Some(Object::String(bytes, _))) => {
            FieldValue::Text(decode_text(bytes))
        }
        (FieldKind::CheckBox | FieldKind::Radio, Some(Object::Name(name))) => {
            FieldValue::State(String::from_utf8_lossy(name).into_owned())
        }
        (FieldKind::Choice { .. }, Some(Object::String(bytes, _))) => {
            FieldValue::Choices(vec![decode_text(bytes)])
        }
        (FieldKind::Choice { .. }, Some(Object::Array(list))) => FieldValue::Choices(
            list.iter()
                .filter_map(|entry| entry.as_str().ok())
                .map(decode_text)
                .collect(),
        ),
        _ => FieldValue::None,
    }
}

fn choice_options(document: &Document<'_>, options: Option<&Object<'_>>) -> Vec<ChoiceOption> {
    let Some(Object::Array(list)) = options else {
        return Vec::new();
    };
    list.iter()
        .take(CHOICE_OPTIONS_MAX)
        .filter_map(|entry| match document.dereference(entry) {
            Object::String(bytes, _) => {
                let text = decode_text(bytes);
                Some(ChoiceOption {
                    export: text.clone(),
                    display: text,
                })
            }
            Object::Array(pair) => {
                let text = |index: usize| {
                    pair.get(index)
                        .map(|part| document.dereference(part))
                        .and_then(|part| part.as_str().ok())
                        .map(decode_text)
                };
                let export = text(0)?;
                Some(ChoiceOption {
                    display: text(1).unwrap_or_else(|| export.clone()),
                    export,
                })
            }
            _ => None,
        })
        .collect()
}

/// The states, other than `Off`, that the widgets of a button field have
/// appearances for.
fn button_states(document: &Document<'_>, widgets: &[ObjectId]) -> Vec<String> {
    let mut states: Vec<String> = Vec::new();
    for &widget in widgets {
        let Some(normal) = normal_appearances(document, widget) else {
            continue;
        };
        for (state, _) in normal.iter() {
            let state = String::from_utf8_lossy(state).into_owned();
            if state != "Off" && !states.contains(&state) {
                states.push(state);
            }
        }
    }
    states
}

/// The `/AP /N` dictionary of a widget, when it holds one appearance per
/// state.
fn normal_appearances<'s, 'a>(
    document: &'s Document<'a>,
    widget: ObjectId,
) -> Option<&'s Dictionary<'a>> {
    let dict = document.get_dictionary(widget).ok()?;
    let appearance = document.dereference(dict.get(b"AP").ok()?).as_dict().ok()?;
    document
        .dereference(appearance.get(b"N").ok()?)
        .as_dict()
        .ok()
}

fn rectangle(document: &Document<'_>, widget: ObjectId) -> Option<[f64; 4]> {
    let dict = document.get_dictionary(widget).ok()?;
    let array = document
        .dereference(dict.get(b"Rect").ok()?)
        .as_array()
        .ok()?;
    let [a, b, c, d] = array.as_slice() else {
        return None;
    };
    let (a, b, c, d) = (
        a.as_f64().ok()?,
        b.as_f64().ok()?,
        c.as_f64().ok()?,
        d.as_f64().ok()?,
    );
    [a, b, c, d]
        .iter()
        .all(|v| v.is_finite())
        .then(|| [a.min(c), b.min(d), a.max(c), b.max(d)])
}

fn pages_of_annotations(document: &Document<'_>) -> HashMap<ObjectId, usize> {
    let mut map = HashMap::new();
    for (index, page) in document.page_ids().into_iter().enumerate() {
        if let Ok(page) = document.get_dictionary(page) {
            for annotation in references(document, page, b"Annots") {
                map.entry(annotation).or_insert(index);
            }
        }
    }
    map
}

fn describe(
    document: &Document<'_>,
    terminal: &Terminal,
    pages: &HashMap<ObjectId, usize>,
) -> FormField {
    let attributes = &terminal.attributes;
    let kind = kind_of(attributes);
    let options = match kind {
        FieldKind::Choice { .. } => choice_options(document, attributes.options.as_ref()),
        FieldKind::CheckBox | FieldKind::Radio => button_states(document, &terminal.widgets)
            .into_iter()
            .map(|state| ChoiceOption {
                display: state.clone(),
                export: state,
            })
            .collect(),
        _ => Vec::new(),
    };
    FormField {
        name: attributes.name.clone(),
        kind,
        value: value_of(kind, attributes.value.as_ref()),
        options,
        read_only: attributes.flags & FLAG_READ_ONLY != 0,
        required: attributes.flags & FLAG_REQUIRED != 0,
        max_len: attributes
            .max_len
            .and_then(|len| usize::try_from(len).ok())
            .filter(|_| matches!(kind, FieldKind::Text { .. })),
        widgets: terminal
            .widgets
            .iter()
            .filter_map(|&id| {
                Some(Widget {
                    id,
                    page: pages.get(&id).copied(),
                    rect: rectangle(document, id)?,
                })
            })
            .collect(),
        id: terminal.id,
    }
}

/// The fields of the document's form, in the order of the form. A
/// document without a form yields an empty list.
///
/// # Errors
/// [`OpsError::Limit`] above [`FIELDS_MAX`] fields or [`FIELD_DEPTH_MAX`]
/// levels.
pub fn list_fields(document: &Document<'_>) -> OpsResult<Vec<FormField>> {
    let pages = pages_of_annotations(document);
    Ok(terminals(document)?
        .iter()
        .map(|terminal| describe(document, terminal, &pages))
        .collect())
}

// ----- drawing ------------------------------------------------------------------

/// Font, size and colour from a default appearance string (`/DA`).
struct Look {
    font_name: Vec<u8>,
    size: f64,
    color: Vec<u8>,
}

fn parse_look(da: Option<&[u8]>) -> Look {
    let mut look = Look {
        font_name: b"Helv".to_vec(),
        size: 0.0,
        color: b"0 g".to_vec(),
    };
    let mut operands: Vec<&[u8]> = Vec::new();
    let number = |token: &[u8]| {
        std::str::from_utf8(token)
            .ok()
            .and_then(|text| text.parse::<f64>().ok())
            .filter(|value| value.is_finite())
    };
    for token in da
        .unwrap_or_default()
        .split(u8::is_ascii_whitespace)
        .filter(|token| !token.is_empty())
        .take(256)
    {
        if !token[0].is_ascii_alphabetic() {
            operands.push(token);
            continue;
        }
        let wanted = match token {
            b"g" => 1,
            b"rg" => 3,
            b"k" => 4,
            _ => 0,
        };
        if token == b"Tf" && operands.len() >= 2 {
            let name = operands[operands.len() - 2];
            if let (Some(name), Some(size)) = (
                name.strip_prefix(b"/"),
                number(operands[operands.len() - 1]),
            ) {
                if !name.is_empty() && name.iter().all(|b| b.is_ascii_graphic() && *b != b'/') {
                    look.font_name = name.to_vec();
                }
                look.size = size.clamp(0.0, 1_000.0);
            }
        } else if wanted > 0 && operands.len() >= wanted {
            let parts = &operands[operands.len() - wanted..];
            if parts.iter().all(|part| number(part).is_some()) {
                let mut color = parts.join(&b' ');
                color.push(b' ');
                color.extend_from_slice(token);
                look.color = color;
            }
        }
        operands.clear();
    }
    look
}

/// The fonts appearances are set in, created once per call.
#[derive(Default)]
struct Fonts {
    helvetica: Option<ObjectId>,
    dingbats: Option<ObjectId>,
}

impl Fonts {
    fn helvetica(&mut self, document: &mut Document<'_>) -> ObjectId {
        *self
            .helvetica
            .get_or_insert_with(|| StandardFont::Helvetica.add_to(document))
    }

    fn dingbats(&mut self, document: &mut Document<'_>) -> ObjectId {
        *self
            .dingbats
            .get_or_insert_with(|| StandardFont::ZapfDingbats.add_to(document))
    }

    /// The font object and metrics for the font a field names. The
    /// field's own font is used when it is a standard Latin font with
    /// Windows encoding; Helvetica stands in otherwise.
    fn resolve(&mut self, document: &mut Document<'_>, name: &[u8]) -> (ObjectId, StandardFont) {
        let own = form_dictionary(document)
            .and_then(|form| document.dereference(form.get(b"DR").ok()?).as_dict().ok())
            .and_then(|resources| {
                document
                    .dereference(resources.get(b"Font").ok()?)
                    .as_dict()
                    .ok()
            })
            .and_then(|fonts| fonts.get(name).ok()?.as_reference().ok())
            .and_then(|id| {
                let font = document.get_dictionary(id).ok()?;
                let face = StandardFont::from_name(font.get(b"BaseFont").ok()?.as_name().ok()?)?;
                let windows = font
                    .get(b"Encoding")
                    .and_then(Object::as_name)
                    .is_ok_and(|encoding| encoding == b"WinAnsiEncoding");
                (windows && !face.is_symbolic() && font.has_type(b"Font")).then_some((id, face))
            });
        own.unwrap_or_else(|| (self.helvetica(document), StandardFont::Helvetica))
    }
}

/// Border and background of a widget, and its rotation.
struct Frame {
    width: f64,
    height: f64,
    rotation: i64,
    background: Option<Vec<u8>>,
    border: Option<Vec<u8>>,
    border_width: f64,
    dashed: bool,
    underline: bool,
}

fn color_operator(document: &Document<'_>, value: &Object<'_>, stroke: bool) -> Option<Vec<u8>> {
    let parts = document.dereference(value).as_array().ok()?;
    let operator: &[u8] = match (parts.len(), stroke) {
        (1, false) => b"g",
        (1, true) => b"G",
        (3, false) => b"rg",
        (3, true) => b"RG",
        (4, false) => b"k",
        (4, true) => b"K",
        _ => return None,
    };
    let mut out = Vec::new();
    for part in parts {
        let value = part.as_f64().ok().filter(|v| v.is_finite())?;
        push_number(&mut out, value.clamp(0.0, 1.0));
    }
    out.extend_from_slice(operator);
    Some(out)
}

fn frame(document: &Document<'_>, widget: ObjectId) -> Option<Frame> {
    let [left, bottom, right, top] = rectangle(document, widget)?;
    let (width, height) = (right - left, top - bottom);
    if !(width > 0.5 && height > 0.5 && width < 1e6 && height < 1e6) {
        return None;
    }
    let dict = document.get_dictionary(widget).ok()?;
    let marks = dict
        .get(b"MK")
        .ok()
        .and_then(|mk| document.dereference(mk).as_dict().ok());
    let style = dict
        .get(b"BS")
        .ok()
        .and_then(|bs| document.dereference(bs).as_dict().ok());
    let border = marks
        .and_then(|mk| mk.get(b"BC").ok())
        .and_then(|color| color_operator(document, color, true));
    let border_width = style
        .and_then(|bs| bs.get(b"W").and_then(Object::as_f64).ok())
        .filter(|w| w.is_finite())
        .map_or(1.0, |w| w.clamp(0.0, 12.0));
    let style_name = style.and_then(|bs| bs.get(b"S").and_then(Object::as_name).ok());
    Some(Frame {
        width,
        height,
        rotation: marks
            .and_then(|mk| mk.get(b"R").and_then(Object::as_i64).ok())
            .map_or(0, |r| r.rem_euclid(360)),
        background: marks
            .and_then(|mk| mk.get(b"BG").ok())
            .and_then(|color| color_operator(document, color, false)),
        border,
        border_width,
        dashed: style_name == Some(b"D".as_slice()),
        underline: style_name == Some(b"U".as_slice()),
    })
}

impl Frame {
    /// Width and height of the box the content is drawn in, before the
    /// rotation is applied.
    fn drawing_size(&self) -> (f64, f64) {
        if self.rotation == 90 || self.rotation == 270 {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        }
    }

    /// The matrix that turns the drawing box into the widget's rectangle.
    fn matrix(&self) -> Option<[f64; 6]> {
        match self.rotation {
            90 => Some([0.0, 1.0, -1.0, 0.0, self.width, 0.0]),
            180 => Some([-1.0, 0.0, 0.0, -1.0, self.width, self.height]),
            270 => Some([0.0, -1.0, 1.0, 0.0, 0.0, self.height]),
            _ => None,
        }
    }

    /// The distance kept clear between the edge and the text.
    fn inset(&self) -> f64 {
        let border = if self.border.is_some() {
            self.border_width
        } else {
            0.0
        };
        border.max(1.0) + 1.0
    }

    /// Background and border.
    fn paint(&self, out: &mut Vec<u8>) {
        let (width, height) = self.drawing_size();
        if let Some(background) = &self.background {
            out.extend_from_slice(background);
            out.extend_from_slice(b"\n0 0 ");
            push_number(out, width);
            push_number(out, height);
            out.extend_from_slice(b"re f\n");
        }
        if let Some(border) = &self.border
            && self.border_width > 0.0
        {
            out.extend_from_slice(border);
            out.push(b'\n');
            push_number(out, self.border_width);
            out.extend_from_slice(b"w ");
            if self.dashed {
                out.extend_from_slice(b"[3] 0 d ");
            }
            let half = self.border_width / 2.0;
            if self.underline {
                out.extend_from_slice(b"0 ");
                push_number(out, half);
                out.extend_from_slice(b"m ");
                push_number(out, width);
                push_number(out, half);
                out.extend_from_slice(b"l S\n");
            } else {
                push_number(out, half);
                push_number(out, half);
                push_number(out, width - self.border_width);
                push_number(out, height - self.border_width);
                out.extend_from_slice(b"re S\n");
            }
        }
    }
}

fn hex_string(out: &mut Vec<u8>, bytes: &[u8]) {
    const DIGITS: &[u8; 16] = b"0123456789ABCDEF";
    out.push(b'<');
    for &byte in bytes {
        out.push(DIGITS[usize::from(byte >> 4)]);
        out.push(DIGITS[usize::from(byte & 15)]);
    }
    out.push(b'>');
}

fn show(out: &mut Vec<u8>, x: f64, y: f64, encoded: &[u8]) {
    out.extend_from_slice(b"1 0 0 1 ");
    push_number(out, x);
    push_number(out, y);
    out.extend_from_slice(b"Tm ");
    hex_string(out, encoded);
    out.extend_from_slice(b" Tj\n");
}

/// Breaks one encoded paragraph into lines no wider than `width`.
fn wrap(font: StandardFont, paragraph: &[u8], size: f64, width: f64) -> Vec<Vec<u8>> {
    let mut lines = Vec::new();
    let mut line: Vec<u8> = Vec::new();
    for word in paragraph.split(|&b| b == b' ') {
        let mut candidate = line.clone();
        if !candidate.is_empty() {
            candidate.push(b' ');
        }
        candidate.extend_from_slice(word);
        if !line.is_empty() && font.text_width(&candidate, size) > width {
            lines.push(std::mem::take(&mut line));
            line.extend_from_slice(word);
        } else {
            line = candidate;
        }
    }
    lines.push(line);
    lines
}

/// What is drawn inside a text or choice widget.
struct TextJob<'t> {
    lines_of: &'t [String],
    /// Indices of highlighted lines (the chosen entries of a list box).
    highlighted: &'t [usize],
    multiline: bool,
    /// Cells of a comb field.
    comb: Option<usize>,
    quadding: i64,
    /// A list box: one entry per line, from the top.
    list: bool,
    /// First line shown, for a list box that is scrolled.
    first_line: usize,
}

/// Draws a text or choice widget; returns the content and how many
/// characters the font could not show.
fn text_appearance(
    frame: &Frame,
    look: &Look,
    font: StandardFont,
    job: &TextJob<'_>,
) -> (Vec<u8>, usize) {
    let (width, height) = frame.drawing_size();
    let inset = frame.inset();
    let inner_width = (width - 2.0 * inset).max(1.0);
    let inner_height = (height - 2.0 * inset).max(1.0);
    let (ascent, descent) = font.vertical_metrics();
    let (ascent, descent) = (ascent / 1000.0, descent / 1000.0);
    let line_factor = 1.15_f64.max(ascent - descent);

    // A field of several lines breaks at line ends; any other field
    // shows them as spaces.
    let paragraphs: Vec<String> = if job.multiline {
        job.lines_of
            .iter()
            .flat_map(|text| text.split('\n'))
            .map(|line| line.trim_end_matches('\r').to_owned())
            .collect()
    } else {
        job.lines_of
            .iter()
            .map(|text| text.replace(['\n', '\r'], " "))
            .collect()
    };
    let mut replaced = 0_usize;
    let encoded: Vec<Vec<u8>> = paragraphs
        .iter()
        .map(|line| {
            replaced += line
                .chars()
                .filter(|c| font.encode_checked(c.encode_utf8(&mut [0; 4])).is_none())
                .count();
            font.encode(line)
        })
        .collect();

    let fit_lines = |size: f64| -> Vec<Vec<u8>> {
        if job.multiline {
            encoded
                .iter()
                .flat_map(|text| wrap(font, text, size, inner_width))
                .collect()
        } else {
            encoded.clone()
        }
    };
    let list = job.list;
    let size = if look.size > 0.0 {
        look.size
    } else if job.multiline {
        let mut size = 12.0;
        while size > 4.0 && fit_lines(size).len() as f64 * size * line_factor > inner_height {
            size -= 1.0;
        }
        size
    } else if list {
        12.0_f64.min(inner_height / line_factor).max(4.0)
    } else {
        let by_height = inner_height / line_factor;
        let widest = encoded
            .iter()
            .map(|text| font.text_width(text, 1.0))
            .fold(0.0_f64, f64::max);
        let by_width = if widest > 0.0 && job.comb.is_none() {
            inner_width / widest
        } else {
            f64::MAX
        };
        by_height.min(by_width).clamp(4.0, 144.0)
    };
    let lines = fit_lines(size);
    let leading = size * line_factor;

    let mut out = Vec::with_capacity(256);
    frame.paint(&mut out);
    out.extend_from_slice(b"/Tx BMC\nq\n");
    push_number(&mut out, inset);
    push_number(&mut out, inset);
    push_number(&mut out, inner_width);
    push_number(&mut out, inner_height);
    out.extend_from_slice(b"re W n\n");

    let stacked = job.multiline || list;
    // The baseline of the first line.
    let first_baseline = if stacked {
        height - inset - ascent * size
    } else {
        (height - (ascent - descent) * size) / 2.0 - descent * size
    };
    if list {
        for &index in job.highlighted {
            if index < job.first_line {
                continue;
            }
            let row = (index - job.first_line) as f64;
            out.extend_from_slice(b"0.6 0.7569 0.8549 rg ");
            push_number(&mut out, inset);
            push_number(&mut out, first_baseline + descent * size - row * leading);
            push_number(&mut out, inner_width);
            push_number(&mut out, leading);
            out.extend_from_slice(b"re f\n");
        }
    }
    out.extend_from_slice(b"BT\n");
    out.extend_from_slice(&look.color);
    out.extend_from_slice(b"\n/");
    out.extend_from_slice(&look.font_name);
    out.push(b' ');
    push_number(&mut out, size);
    out.extend_from_slice(b"Tf\n");
    let skip = if list { job.first_line } else { 0 };
    for (row, line) in lines.iter().skip(skip).enumerate() {
        let y = first_baseline - row as f64 * leading;
        if stacked && y < -leading {
            break;
        }
        if let Some(cells) = job.comb {
            let cell = width / cells as f64;
            for (index, &code) in line.iter().take(cells).enumerate() {
                let glyph = font.text_width(&[code], size);
                show(
                    &mut out,
                    cell * index as f64 + (cell - glyph) / 2.0,
                    y,
                    &[code],
                );
            }
            continue;
        }
        let text_width = font.text_width(line, size);
        let x = match job.quadding {
            1 => inset + (inner_width - text_width) / 2.0,
            2 => inset + inner_width - text_width,
            _ => inset,
        };
        show(&mut out, x, y, line);
    }
    out.extend_from_slice(b"ET\nQ\nEMC\n");
    (out, replaced)
}

/// Wraps content in a form `XObject` and returns its object.
fn appearance_stream(
    document: &mut Document<'_>,
    frame: &Frame,
    content: Vec<u8>,
    font: Option<(&[u8], ObjectId)>,
) -> ObjectId {
    let (width, height) = frame.drawing_size();
    let mut dict = Dictionary::with_capacity(6);
    dict.set("Type", Object::name("XObject"));
    dict.set("Subtype", Object::name("Form"));
    dict.set(
        "BBox",
        Object::Array(vec![
            Object::Integer(0),
            Object::Integer(0),
            crate::geom::number(width),
            crate::geom::number(height),
        ]),
    );
    if let Some(matrix) = frame.matrix() {
        dict.set(
            "Matrix",
            Object::Array(matrix.iter().map(|&v| crate::geom::number(v)).collect()),
        );
    }
    let mut resources = Dictionary::with_capacity(1);
    if let Some((name, id)) = font {
        let mut fonts = Dictionary::with_capacity(1);
        fonts.set(name.to_vec(), Object::Reference(id));
        resources.set("Font", fonts);
    }
    dict.set("Resources", resources);
    let mut stream = Stream::new(dict, content);
    stream.compress(6);
    document.add_object(stream)
}

/// Stores `normal` as the widget's normal appearance, keeping its other
/// appearances.
fn set_normal_appearance(document: &mut Document<'_>, widget: ObjectId, normal: Object<'static>) {
    let existing = document
        .get_dictionary(widget)
        .ok()
        .and_then(|dict| dict.get(b"AP").ok())
        .and_then(|ap| document.dereference(ap).as_dict().ok())
        .cloned()
        .unwrap_or_default();
    let mut appearance = existing.into_owned();
    appearance.set("N", normal);
    if let Ok(dict) = document.get_dictionary_mut(widget) {
        dict.set("AP", Object::Dictionary(appearance));
    }
}

/// Totals of one drawing pass.
#[derive(Default)]
struct Tally {
    drawn: usize,
    skipped: usize,
    replaced: usize,
}

fn draw_terminal(
    document: &mut Document<'_>,
    terminal: &Terminal,
    fonts: &mut Fonts,
    tally: &mut Tally,
) {
    let attributes = &terminal.attributes;
    let kind = kind_of(attributes);
    let value = value_of(kind, attributes.value.as_ref());
    match kind {
        FieldKind::Text {
            multiline,
            password,
            comb,
        } => {
            let mut text = match value {
                FieldValue::Text(text) => text,
                _ => String::new(),
            };
            if text.len() > FIELD_TEXT_BYTES_MAX {
                tally.skipped += terminal.widgets.len();
                return;
            }
            if password {
                text = "*".repeat(text.chars().count());
            }
            let cells = comb
                .then(|| attributes.max_len.and_then(|len| usize::try_from(len).ok()))
                .flatten()
                .filter(|&cells| cells > 0 && cells <= 4_096);
            let lines = [text];
            let job = TextJob {
                lines_of: &lines,
                highlighted: &[],
                multiline,
                comb: cells,
                quadding: attributes.quadding.unwrap_or(0),
                list: false,
                first_line: 0,
            };
            draw_text_widgets(document, terminal, fonts, tally, &job);
        }
        FieldKind::Choice { combo, .. } => {
            let options = choice_options(document, attributes.options.as_ref());
            let chosen = match value {
                FieldValue::Choices(chosen) => chosen,
                _ => Vec::new(),
            };
            let display = |export: &String| {
                options
                    .iter()
                    .find(|option| option.export == *export)
                    .map_or_else(|| export.clone(), |option| option.display.clone())
            };
            if combo {
                let lines = [chosen.first().map(display).unwrap_or_default()];
                let job = TextJob {
                    lines_of: &lines,
                    highlighted: &[],
                    multiline: false,
                    comb: None,
                    quadding: attributes.quadding.unwrap_or(0),
                    list: false,
                    first_line: 0,
                };
                draw_text_widgets(document, terminal, fonts, tally, &job);
            } else {
                let lines: Vec<String> = options.iter().map(|o| o.display.clone()).collect();
                let highlighted: Vec<usize> = options
                    .iter()
                    .enumerate()
                    .filter(|(_, option)| chosen.contains(&option.export))
                    .map(|(index, _)| index)
                    .collect();
                let first_line = document
                    .get_dictionary(terminal.id)
                    .ok()
                    .and_then(|dict| dict.get(b"TI").and_then(Object::as_i64).ok())
                    .and_then(|top| usize::try_from(top).ok())
                    .filter(|&top| top < lines.len())
                    .unwrap_or(0);
                let job = TextJob {
                    lines_of: &lines,
                    highlighted: &highlighted,
                    multiline: false,
                    comb: None,
                    quadding: attributes.quadding.unwrap_or(0),
                    list: true,
                    first_line,
                };
                draw_text_widgets(document, terminal, fonts, tally, &job);
            }
        }
        FieldKind::CheckBox | FieldKind::Radio => {
            let state = match value {
                FieldValue::State(state) => state,
                _ => "Off".to_owned(),
            };
            for &widget in &terminal.widgets {
                if switch_button(document, widget, &state, kind == FieldKind::Radio, fonts) {
                    tally.drawn += 1;
                } else {
                    tally.skipped += 1;
                }
            }
        }
        FieldKind::PushButton => {
            // A push button shows the same thing whatever happens to the
            // form, so one that has an appearance keeps it. PDF 2.0 wants
            // every widget with an area to have one: a button without gets
            // its frame and its caption.
            let look = parse_look(terminal.attributes.default_appearance.as_deref());
            for &widget in &terminal.widgets {
                let frame = if has_normal_appearance(document, widget) {
                    None
                } else {
                    frame(document, widget)
                };
                let Some(frame) = frame else {
                    tally.skipped += 1;
                    continue;
                };
                let lines = [caption(document, widget)];
                let job = TextJob {
                    lines_of: &lines,
                    highlighted: &[],
                    multiline: false,
                    comb: None,
                    quadding: 1,
                    list: false,
                    first_line: 0,
                };
                let (font_id, font) = fonts.resolve(document, &look.font_name);
                let (content, replaced) = text_appearance(&frame, &look, font, &job);
                let font = Some((look.font_name.as_slice(), font_id));
                let stream = appearance_stream(document, &frame, content, font);
                set_normal_appearance(document, widget, Object::Reference(stream));
                tally.drawn += 1;
                tally.replaced += replaced;
            }
        }
        FieldKind::Signature => {
            // A signature draws its own appearance when it is made. Until
            // then the field shows nothing: an empty appearance says so.
            for &widget in &terminal.widgets {
                let frame = if has_normal_appearance(document, widget) {
                    None
                } else {
                    frame(document, widget)
                };
                if let Some(frame) = frame {
                    let stream = appearance_stream(document, &frame, Vec::new(), None);
                    set_normal_appearance(document, widget, Object::Reference(stream));
                    tally.drawn += 1;
                } else {
                    tally.skipped += 1;
                }
            }
        }
        FieldKind::Unknown => {
            tally.skipped += terminal.widgets.len();
        }
    }
}

/// Whether the widget has a normal appearance (`/AP /N`).
fn has_normal_appearance(document: &Document<'_>, widget: ObjectId) -> bool {
    document
        .get_dictionary(widget)
        .ok()
        .and_then(|dict| dict.get(b"AP").ok())
        .and_then(|ap| document.dereference(ap).as_dict().ok())
        .is_some_and(|ap| ap.has(b"N"))
}

/// The caption of a push button (`/MK /CA`), empty when it has none.
fn caption(document: &Document<'_>, widget: ObjectId) -> String {
    document
        .get_dictionary(widget)
        .ok()
        .and_then(|dict| dict.get(b"MK").ok())
        .and_then(|mk| document.dereference(mk).as_dict().ok())
        .and_then(|mk| mk.get(b"CA").ok())
        .and_then(|caption| document.dereference(caption).as_str().ok())
        .map(decode_text)
        .unwrap_or_default()
}

fn draw_text_widgets(
    document: &mut Document<'_>,
    terminal: &Terminal,
    fonts: &mut Fonts,
    tally: &mut Tally,
    job: &TextJob<'_>,
) {
    let look = parse_look(terminal.attributes.default_appearance.as_deref());
    let (font_id, font) = fonts.resolve(document, &look.font_name);
    for &widget in &terminal.widgets {
        let Some(frame) = frame(document, widget) else {
            tally.skipped += 1;
            continue;
        };
        let (content, replaced) = text_appearance(&frame, &look, font, job);
        let stream = appearance_stream(
            document,
            &frame,
            content,
            Some((look.font_name.as_slice(), font_id)),
        );
        set_normal_appearance(document, widget, Object::Reference(stream));
        if let Ok(dict) = document.get_dictionary_mut(widget) {
            dict.remove(b"AS");
        }
        tally.drawn += 1;
        tally.replaced += replaced;
    }
}

/// Shows the right state of a check box or radio button; draws its two
/// appearances first when it has none. Returns whether the widget is in
/// order.
fn switch_button(
    document: &mut Document<'_>,
    widget: ObjectId,
    state: &str,
    radio: bool,
    fonts: &mut Fonts,
) -> bool {
    let mut states = button_states(document, &[widget]);
    if normal_appearances(document, widget).is_none() {
        let Some(frame) = frame(document, widget) else {
            return false;
        };
        let on = if state == "Off" || state.is_empty() {
            "Yes".to_owned()
        } else {
            state.to_owned()
        };
        let dingbats = fonts.dingbats(document);
        let (width, height) = frame.drawing_size();
        let size = (width.min(height) * 0.8).max(1.0);
        // ZapfDingbats: `4` is a check mark and `l` a filled circle.
        let glyph = if radio { b'l' } else { b'4' };
        let glyph_width = StandardFont::ZapfDingbats.text_width(&[glyph], size);
        let mut on_content = Vec::new();
        frame.paint(&mut on_content);
        on_content.extend_from_slice(b"q BT 0 g /ZaDb ");
        push_number(&mut on_content, size);
        on_content.extend_from_slice(b"Tf ");
        show(
            &mut on_content,
            (width - glyph_width) / 2.0,
            (height - size * 0.7) / 2.0,
            &[glyph],
        );
        on_content.extend_from_slice(b"ET Q\n");
        let mut off_content = Vec::new();
        frame.paint(&mut off_content);
        let on_stream = appearance_stream(document, &frame, on_content, Some((b"ZaDb", dingbats)));
        let off_stream = appearance_stream(document, &frame, off_content, None);
        let mut normal = Dictionary::with_capacity(2);
        normal.set(on.as_bytes(), Object::Reference(on_stream));
        normal.set("Off", Object::Reference(off_stream));
        set_normal_appearance(document, widget, Object::Dictionary(normal));
        states = vec![on];
    }
    let shown = if states.iter().any(|known| known == state) {
        state
    } else {
        "Off"
    };
    if let Ok(dict) = document.get_dictionary_mut(widget) {
        dict.set("AS", Object::name(shown.as_bytes()));
    }
    true
}

/// Draws every field of the form from its stored value and removes
/// `/NeedAppearances`, so that the document shows the same in every
/// reader and meets the PDF 2.0 rule that fields carry their appearance.
///
/// # Errors
/// [`OpsError::Limit`] above [`FIELDS_MAX`] fields or [`FIELD_DEPTH_MAX`]
/// levels.
pub fn generate_appearances(document: &mut Document<'_>) -> OpsResult<AppearanceReport> {
    let fields = terminals(document)?;
    let mut fonts = Fonts::default();
    let mut tally = Tally::default();
    for terminal in &fields {
        draw_terminal(document, terminal, &mut fonts, &mut tally);
    }
    let need_appearances_removed = remove_need_appearances(document);
    Ok(AppearanceReport {
        fields: fields.len(),
        widgets_drawn: tally.drawn,
        widgets_skipped: tally.skipped,
        characters_replaced: tally.replaced,
        fields_with_scripts: fields.iter().filter(|field| field.has_script).count(),
        need_appearances_removed,
    })
}

fn remove_need_appearances(document: &mut Document<'_>) -> bool {
    let Some(catalog) = document
        .trailer
        .get(b"Root")
        .and_then(Object::as_reference)
        .ok()
    else {
        return false;
    };
    let holder = document
        .get_dictionary(catalog)
        .ok()
        .and_then(|catalog| catalog.get(b"AcroForm").ok())
        .cloned();
    match holder {
        Some(Object::Reference(id)) => document
            .get_dictionary_mut(id)
            .is_ok_and(|form| form.remove(b"NeedAppearances").is_some()),
        Some(Object::Dictionary(_)) => document
            .get_dictionary_mut(catalog)
            .ok()
            .and_then(|catalog| catalog.get_mut(b"AcroForm").ok())
            .and_then(|form| form.as_dict_mut().ok())
            .is_some_and(|form| form.remove(b"NeedAppearances").is_some()),
        _ => false,
    }
}

// ----- filling in -----------------------------------------------------------------

/// Sets the value of the field named `name` (its full name, see
/// [`FormField::name`]) and redraws it. Returns how many characters the
/// field's font could not show.
///
/// * A text field takes [`FieldValue::Text`].
/// * A check box or radio group takes [`FieldValue::State`] with the name
///   of one of its states (see [`FormField::options`]) or `Off`.
/// * A choice field takes [`FieldValue::Choices`] with export values from
///   its list; a drop-down list that is editable takes any single value.
/// * [`FieldValue::None`] clears any of them.
///
/// Read-only fields can be set: the flag binds the person filling in the
/// form, not the program that prepares it.
///
/// # Errors
/// [`OpsError::Invalid`] when there is no such field, the value is of
/// the wrong kind for the field, text is longer than the field allows, a
/// state or choice is not one the field has, or several choices are
/// given to a field that takes one; [`OpsError::Unsupported`] for push
/// buttons and signature fields; [`OpsError::Limit`] as in
/// [`list_fields`] and above [`FIELD_TEXT_BYTES_MAX`].
pub fn set_field(document: &mut Document<'_>, name: &str, value: &FieldValue) -> OpsResult<usize> {
    let mut terminal = terminals(document)?
        .into_iter()
        .find(|terminal| terminal.attributes.name == name)
        .ok_or_else(|| invalid(format!("there is no field named {name:?}")))?;
    let kind = kind_of(&terminal.attributes);
    let stored: Option<Object<'static>> = match (kind, value) {
        (FieldKind::PushButton, _) => {
            return Err(OpsError::Unsupported("a push button has no value"));
        }
        (FieldKind::Signature, _) => {
            return Err(OpsError::Unsupported(
                "a signature field is filled by signing",
            ));
        }
        (FieldKind::Unknown, _) => return Err(invalid("the field has no known type")),
        (_, FieldValue::None) => None,
        (FieldKind::Text { .. }, FieldValue::Text(text)) => {
            if text.len() > FIELD_TEXT_BYTES_MAX {
                return Err(OpsError::Limit("field text"));
            }
            let limit = terminal
                .attributes
                .max_len
                .and_then(|len| usize::try_from(len).ok());
            if limit.is_some_and(|limit| text.chars().count() > limit) {
                return Err(invalid("the text is longer than the field allows"));
            }
            Some(text_object_for(document, text))
        }
        (FieldKind::CheckBox | FieldKind::Radio, FieldValue::State(state)) => {
            let known = button_states(document, &terminal.widgets);
            let fresh = terminal
                .widgets
                .iter()
                .all(|&widget| normal_appearances(document, widget).is_none());
            let usable =
                !state.is_empty() && state.bytes().all(|b| b.is_ascii_graphic() && b != b'/');
            if state != "Off" && !known.contains(state) && !(fresh && usable) {
                return Err(invalid("the field has no such state"));
            }
            Some(Object::name(state.as_bytes()))
        }
        (
            FieldKind::Choice {
                editable, multiple, ..
            },
            FieldValue::Choices(chosen),
        ) => {
            let options = choice_options(document, terminal.attributes.options.as_ref());
            if chosen.len() > 1 && !multiple {
                return Err(invalid("the field takes one choice"));
            }
            let listed = |value: &String| options.iter().any(|option| option.export == *value);
            if !chosen.iter().all(|value| listed(value) || editable) {
                return Err(invalid("a choice is not in the field's list"));
            }
            match chosen.as_slice() {
                [] => None,
                [single] => Some(text_object_for(document, single)),
                several => Some(Object::Array(
                    several
                        .iter()
                        .map(|value| text_object_for(document, value))
                        .collect(),
                )),
            }
        }
        _ => return Err(invalid("the value is of the wrong kind for the field")),
    };
    // A list box also records the positions of the chosen entries.
    let indices = match (kind, value) {
        (FieldKind::Choice { .. }, FieldValue::Choices(chosen)) if chosen.len() > 1 => {
            let options = choice_options(document, terminal.attributes.options.as_ref());
            let mut indices: Vec<usize> = options
                .iter()
                .enumerate()
                .filter(|(_, option)| chosen.contains(&option.export))
                .map(|(index, _)| index)
                .collect();
            indices.sort_unstable();
            Some(indices)
        }
        _ => None,
    };
    let dict = document
        .get_dictionary_mut(terminal.id)
        .map_err(|_| invalid("the field is not a dictionary"))?;
    match &stored {
        Some(value) => dict.set("V", value.clone()),
        None => {
            dict.remove(b"V");
        }
    }
    match indices {
        Some(indices) => dict.set(
            "I",
            Object::Array(indices.into_iter().map(Object::from).collect()),
        ),
        None => {
            dict.remove(b"I");
        }
    }
    // Rich text would now disagree with the plain value.
    dict.remove(b"RV");
    terminal.attributes.value = stored;
    let mut fonts = Fonts::default();
    let mut tally = Tally::default();
    draw_terminal(document, &terminal, &mut fonts, &mut tally);
    Ok(tally.replaced)
}
