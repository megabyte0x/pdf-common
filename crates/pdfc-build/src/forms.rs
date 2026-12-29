//! Form fields and annotations of tagged documents.
//!
//! Each gets its appearance here, drawn with the document's own fonts, so
//! that every viewer shows it and nothing depends on fonts it may lack.

use std::collections::HashMap;
use std::fmt::Write;

use pdfc_core::{Dictionary, Object, ObjectId, Stream};
use pdfc_ops::text::text_object;

use super::tags::{Kind, Tag, check_text};
use super::{Builder, Color, Error, Font, Result, paint, push_hex, valid};

/// Most form fields in one document, counting each radio button.
pub const FIELDS_MAX: usize = 1 << 16;
/// Most options of one choice field.
pub const FIELD_OPTIONS_MAX: usize = 4_096;
/// Longest field name in UTF-8 bytes.
pub const FIELD_NAME_BYTES_MAX: usize = 1_024;
/// Longest value of a text field in UTF-8 bytes.
pub const FIELD_VALUE_BYTES_MAX: usize = 32_767;
/// Most areas one text markup covers.
pub const MARKUP_AREAS_MAX: usize = 1_024;
/// Largest attached file.
pub const ATTACHMENT_BYTES_MAX: usize = 64 << 20;

/// Space between a field's edge and its text, in points.
const PADDING: f64 = 2.;
/// Distance of the baseline from the bottom of a line, in font sizes.
const BASELINE: f64 = 0.22;
/// Line distance, in font sizes.
const LEADING: f64 = 1.2;

const READ_ONLY: i64 = 1;
const REQUIRED: i64 = 1 << 1;
const MULTILINE: i64 = 1 << 12;
const NO_TOGGLE_OFF: i64 = 1 << 14;
const RADIO: i64 = 1 << 15;
const COMBO: i64 = 1 << 17;

/// What a form field asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FieldKind<'f> {
    /// Text, on one line or several.
    Text {
        /// What it holds at first. May be empty.
        value: &'f str,
        /// Several lines, wrapped at the field's width.
        multiline: bool,
        /// Most characters that can be typed.
        length_max: Option<u32>,
    },
    /// A box to tick.
    CheckBox {
        /// Ticked at first.
        checked: bool,
    },
    /// One button of a group in which at most one is on. Buttons with the
    /// same field name form the group.
    Radio {
        /// What the whole group asks, such as "Payment method".
        group: &'f str,
        /// The value of the field while this button is on. Not `Off`, and
        /// different for each button of the group.
        option: &'f str,
        /// On at first.
        selected: bool,
    },
    /// A choice from a list.
    Choice {
        /// What can be chosen, in order.
        options: &'f [&'f str],
        /// The option chosen at first.
        selected: Option<usize>,
        /// A menu that opens, instead of a list that is always shown.
        menu: bool,
    },
    /// An empty place for a digital signature.
    Signature,
}

/// A form field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field<'f> {
    /// The name the value is saved under. No full stops.
    pub name: &'f str,
    /// What to enter, as a screen reader says it.
    pub description: &'f str,
    /// What it asks for.
    pub kind: FieldKind<'f>,
    /// The form cannot be sent while the field is empty.
    pub required: bool,
    /// The value cannot be changed.
    pub read_only: bool,
}

/// How an annotation looks and what it does.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum Annotation<'n> {
    /// A note icon that opens its text.
    Comment,
    /// Text marked with a color.
    Highlight(Color),
    /// Underlined text.
    Underline(Color),
    /// Text struck out.
    StrikeOut(Color),
    /// A file to open, shown as a paper clip.
    Attachment {
        /// Its file name.
        name: &'n str,
        /// Its media type, such as `text/csv`.
        media_type: &'n str,
        /// Its content.
        data: &'n [u8],
    },
}

/// The fields of a document, by name.
#[derive(Default)]
pub(super) struct Forms {
    names: HashMap<String, Named>,
    /// Top-level fields in the order they were added.
    fields: Vec<ObjectId>,
    /// Resource names of the fonts that fields use.
    fonts: Vec<(ObjectId, String)>,
    count: usize,
    signatures: bool,
}

struct Named {
    id: ObjectId,
    /// Values of the buttons, for a radio group.
    options: Option<Vec<String>>,
}

/// Size of a field and how its text is set.
struct Look<'f> {
    size: [f64; 2],
    font: &'f Font,
    text_size: f64,
}

fn rectangle([x, y, width, height]: [f64; 4]) -> Object<'static> {
    let corners = [x, y, x + width, y + height];
    Object::Array(corners.map(Object::from).to_vec())
}

fn check_area([x, y, width, height]: [f64; 4]) -> Result<()> {
    valid(&[x, y, width, height])?;
    if width <= 0. || height <= 0. {
        return Err(Error::Invalid("annotation area".into()));
    }
    Ok(())
}

/// A closed circle of four curves.
fn circle(out: &mut String, [x, y]: [f64; 2], radius: f64) {
    let bend = radius * 0.552_284_75;
    let _ = write!(out, "{} {y} m", x + radius);
    for [a, b, c, d, e, f] in [
        [radius, bend, bend, radius, 0., radius],
        [-bend, radius, -radius, bend, -radius, 0.],
        [-radius, -bend, -bend, -radius, 0., -radius],
        [bend, -radius, radius, -bend, radius, 0.],
    ] {
        let _ = write!(
            out,
            " {} {} {} {} {} {} c",
            x + a,
            y + b,
            x + c,
            y + d,
            x + e,
            y + f
        );
    }
    out.push_str(" h");
}

impl Look<'_> {
    /// Wraps `text` at the width of the field.
    fn wrap(&self, text: &str) -> Result<Vec<String>> {
        let room = self.size[0] - 2. * PADDING;
        let mut lines = Vec::new();
        for paragraph in text.split('\n') {
            let mut line = String::new();
            let mut advance = 0.;
            // Where the line can break: bytes and width up to there.
            let mut space = None;
            for ch in paragraph.chars() {
                let mut buffer = [0; 4];
                let step = self
                    .font
                    .width(ch.encode_utf8(&mut buffer), self.text_size)?;
                if advance + step > room && !line.is_empty() {
                    let (at, used) = space.take().unwrap_or((line.len(), advance));
                    let rest = line.split_off(at);
                    lines.push(std::mem::replace(&mut line, rest));
                    advance -= used;
                }
                line.push(ch);
                advance += step;
                if ch == ' ' {
                    space = Some((line.len(), advance));
                }
            }
            lines.push(line);
        }
        Ok(lines)
    }

    /// Text lines from `top` downward, for the inside of an appearance.
    fn lines(&self, pdf: &mut Builder, name: &str, lines: &[String], top: f64) -> Result<String> {
        let mut out = String::new();
        let _ = write!(out, "0 g BT {name} {} Tf", self.text_size);
        let leading = self.text_size * LEADING;
        for (index, line) in lines.iter().enumerate() {
            let (_, bytes) = self.font.encode(pdf, line)?;
            let (x, y) = if index == 0 {
                (PADDING, top - leading + self.text_size * BASELINE)
            } else {
                (0., -leading)
            };
            let _ = write!(out, " {x} {y} Td ");
            push_hex(&mut out, &bytes);
            out.push_str(" Tj");
        }
        out.push_str(" ET");
        Ok(out)
    }
}

impl Builder {
    /// Adds a form field in `area` (`[x, y, width, height]`) on page `i` to
    /// a [`Role::Form`](super::Role::Form) tag, which holds one field only.
    /// The label next to it is drawn like other text, in another tag.
    ///
    /// `font` shows the value, so it needs the characters that people will
    /// type. Its size is `text_size`.
    ///
    /// # Errors
    /// Rejects other tags, a second field in a tag, names in use, empty
    /// descriptions, options that do not exist, characters missing from the
    /// font, invalid geometry and exhausted limits.
    pub fn field(
        &mut self,
        i: usize,
        tag: Tag,
        area: [f64; 4],
        (font, text_size): (&Font, f64),
        field: &Field<'_>,
    ) -> Result<()> {
        self.page(i)?;
        check_area(area)?;
        if !(1.0..=1_000.).contains(&text_size) {
            return Err(Error::Invalid("text size".into()));
        }
        self.annotated(tag, Kind::Form)?;
        check_text(field.description, "field description")?;
        check_text(field.name, "field name")?;
        if field.name.len() > FIELD_NAME_BYTES_MAX {
            return Err(Error::Limit("field name"));
        }
        if field.name.contains('.') {
            return Err(Error::Invalid("full stop in a field name".into()));
        }
        let forms = &self.tags()?.forms;
        if forms.count >= FIELDS_MAX {
            return Err(Error::Limit("form fields"));
        }
        let known = forms.names.get(field.name);
        let fresh = match (&field.kind, known.map(|named| &named.options)) {
            (_, None) => true,
            (FieldKind::Radio { option, .. }, Some(Some(options)))
                if !options.iter().any(|other| other == option) =>
            {
                false
            }
            _ => return Err(Error::Invalid("field name in use".into())),
        };
        let look = Look {
            size: [area[2], area[3]],
            font,
            text_size,
        };
        self.charge(8_192 + field.description.len() * 4)?;
        let mut widget = Dictionary::from_iter([
            ("Type", Object::name("Annot")),
            ("Subtype", Object::name("Widget")),
            ("Rect", rectangle(area)),
            ("F", Object::Integer(4)),
            ("Contents", text_object(field.description)),
        ]);
        let mut flags = if field.required { REQUIRED } else { 0 };
        if field.read_only {
            flags |= READ_ONLY;
        }
        if let FieldKind::Radio {
            group,
            option,
            selected,
        } = field.kind
        {
            return self.radio(i, tag, widget, field.name, (group, option, selected), flags);
        }
        debug_assert!(fresh);
        flags |= self.describe_field(&look, field.kind, &mut widget)?;
        widget.set("T", text_object(field.name));
        widget.set("TU", text_object(field.description));
        widget.set("Ff", flags);
        let id = self.attach(i, tag, widget)?;
        let forms = &mut self.tags()?.forms;
        forms.count += 1;
        forms.fields.push(id);
        forms
            .names
            .insert(field.name.into(), Named { id, options: None });
        Ok(())
    }

    /// Type, value and appearance of a field that is its own widget.
    /// Returns the flags of its type.
    fn describe_field(
        &mut self,
        look: &Look<'_>,
        kind: FieldKind<'_>,
        widget: &mut Dictionary<'static>,
    ) -> Result<i64> {
        let [width, height] = look.size;
        match kind {
            FieldKind::Text {
                value,
                multiline,
                length_max,
            } => {
                if value.len() > FIELD_VALUE_BYTES_MAX {
                    return Err(Error::Limit("field value"));
                }
                if length_max.is_some_and(|most| value.chars().count() > most as usize) {
                    return Err(Error::Invalid("field value is too long".into()));
                }
                if !multiline && value.contains('\n') {
                    return Err(Error::Invalid("line break in a one-line field".into()));
                }
                self.charge(value.len() * 8)?;
                let lines = if multiline {
                    look.wrap(value)?
                } else {
                    vec![value.to_owned()]
                };
                let top = if multiline {
                    height - PADDING
                } else {
                    f64::midpoint(height, look.text_size * LEADING)
                };
                self.text_look(look, widget, &lines, top, "")?;
                widget.set("FT", Object::name("Tx"));
                widget.set("V", text_object(value));
                widget.set("DV", text_object(value));
                if let Some(most) = length_max {
                    widget.set("MaxLen", i64::from(most));
                }
                Ok(if multiline { MULTILINE } else { 0 })
            }
            FieldKind::CheckBox { checked } => {
                let side = width.min(height);
                let [x, y] = [(width - side) / 2., (height - side) / 2.];
                let frame = format!(
                    "0 G 1 w {} {} {} {} re S",
                    x + 0.5,
                    y + 0.5,
                    side - 1.,
                    side - 1.
                );
                let tick = format!(
                    "{frame} {} w {} {} m {} {} l {} {} l S",
                    side * 0.12,
                    x + side * 0.22,
                    y + side * 0.52,
                    x + side * 0.42,
                    y + side * 0.28,
                    x + side * 0.78,
                    y + side * 0.76
                );
                self.switch(widget, look.size, "Yes", checked, (&tick, &frame));
                widget.set("FT", Object::name("Btn"));
                let state = Object::name(if checked { "Yes" } else { "Off" });
                widget.set("V", state.clone());
                widget.set("DV", state);
                Ok(0)
            }
            FieldKind::Choice {
                options,
                selected,
                menu,
            } => {
                if options.len() > FIELD_OPTIONS_MAX {
                    return Err(Error::Limit("field options"));
                }
                let chosen = selected
                    .map(|index| {
                        let option = options.get(index).copied();
                        option.ok_or_else(|| Error::Invalid("option that does not exist".into()))
                    })
                    .transpose()?;
                for option in options {
                    check_text(option, "option")?;
                    self.charge(option.len() * 8 + 64)?;
                }
                let leading = look.text_size * LEADING;
                if menu {
                    let line = [chosen.unwrap_or_default().to_owned()];
                    self.text_look(look, widget, &line, f64::midpoint(height, leading), "")?;
                } else {
                    // The lines that fit, from the first or so that the
                    // chosen one is last.
                    let shown = ((height - 2. * PADDING) / leading).max(1.) as usize;
                    let first = selected.map_or(0, |index| (index + 1).saturating_sub(shown));
                    let lines: Vec<String> = options[first..]
                        .iter()
                        .take(shown)
                        .map(|&option| option.to_owned())
                        .collect();
                    let mark = selected.map_or(String::new(), |index| {
                        let y = height - PADDING - (index - first + 1) as f64 * leading;
                        format!("0.7 0.8 0.95 rg 1 {y} {} {leading} re f ", width - 2.)
                    });
                    self.text_look(look, widget, &lines, height - PADDING, &mark)?;
                    widget.set("TI", first);
                }
                widget.set("FT", Object::name("Ch"));
                let list = options.iter().map(|option| text_object(option)).collect();
                widget.set("Opt", Object::Array(list));
                if let Some(option) = chosen {
                    widget.set("V", text_object(option));
                    widget.set("DV", text_object(option));
                }
                Ok(if menu { COMBO } else { 0 })
            }
            FieldKind::Signature => {
                let frame = format!("0 G 0.5 w 0.5 0.5 {} {} re S", width - 1., height - 1.);
                let look = self.appearance(look.size, frame, Dictionary::new());
                widget.set("AP", Dictionary::from_iter([("N", look)]));
                widget.set("FT", Object::name("Sig"));
                self.tags()?.forms.signatures = true;
                Ok(0)
            }
            FieldKind::Radio { .. } => Err(Error::Invalid("a radio button needs a group".into())),
        }
    }

    /// Frame, clip and text of a text or choice field.
    fn text_look(
        &mut self,
        look: &Look<'_>,
        widget: &mut Dictionary<'static>,
        lines: &[String],
        top: f64,
        under: &str,
    ) -> Result<()> {
        let [width, height] = look.size;
        let (font, _) = look.font.encode(self, "")?;
        let fonts = &mut self.tags()?.forms.fonts;
        let name = if let Some((_, name)) = fonts.iter().find(|(id, _)| *id == font) {
            name.clone()
        } else {
            let name = format!("F{}", fonts.len() + 1);
            fonts.push((font, name.clone()));
            name
        };
        let text = look.lines(self, &format!("/{name}"), lines, top)?;
        let ops = format!(
            "0 G 0.5 w 0.25 0.25 {} {} re S /Tx BMC q 1 1 {} {} re W n {under}{text} Q EMC",
            width - 0.5,
            height - 0.5,
            width - 2.,
            height - 2.
        );
        self.charge(ops.len())?;
        let fonts = Dictionary::from_iter([(name.clone(), Object::Reference(font))]);
        let resources = Dictionary::from_iter([("Font", fonts)]);
        let shown = self.appearance(look.size, ops, resources);
        widget.set("AP", Dictionary::from_iter([("N", shown)]));
        widget.set(
            "DA",
            Object::string_literal(format!("/{name} {} Tf 0 g", look.text_size)),
        );
        Ok(())
    }

    /// The two appearances of a check box or radio button.
    fn switch(
        &mut self,
        widget: &mut Dictionary<'static>,
        size: [f64; 2],
        on: &str,
        is_on: bool,
        (ticked, empty): (&str, &str),
    ) {
        let ticked = self.appearance(size, ticked.to_owned(), Dictionary::new());
        let empty = self.appearance(size, empty.to_owned(), Dictionary::new());
        let states = Dictionary::from_iter([(on, ticked), ("Off", empty)]);
        widget.set("AP", Dictionary::from_iter([("N", states)]));
        widget.set("AS", Object::name(if is_on { on } else { "Off" }));
    }

    /// A form `XObject` that draws `ops` in a box of `size`.
    fn appearance(
        &mut self,
        [width, height]: [f64; 2],
        ops: String,
        resources: Dictionary<'static>,
    ) -> Object<'static> {
        let header = Dictionary::from_iter([
            ("Type", Object::name("XObject")),
            ("Subtype", Object::name("Form")),
            ("BBox", rectangle([0., 0., width, height])),
            ("Resources", Object::Dictionary(resources)),
        ]);
        let mut stream = Stream::new(header, ops.into_bytes());
        stream.compress(6);
        self.pdf.add_object(stream).into()
    }

    fn radio(
        &mut self,
        i: usize,
        tag: Tag,
        mut widget: Dictionary<'static>,
        name: &str,
        (group, option, selected): (&str, &str, bool),
        flags: i64,
    ) -> Result<()> {
        check_text(group, "group description")?;
        check_text(option, "option")?;
        if option == "Off" || option.len() > 127 {
            return Err(Error::Invalid("radio button value".into()));
        }
        let corners = widget.get(b"Rect")?.as_array()?;
        let corner = |index: usize| corners[index].as_f64();
        let size = [corner(2)? - corner(0)?, corner(3)? - corner(1)?];
        let known = self.tags()?.forms.names.get(name).map(|named| named.id);
        let id = if let Some(id) = known {
            id
        } else {
            self.charge(1_024 + group.len() * 4)?;
            let id = self.pdf.add_object(Dictionary::from_iter([
                ("FT", Object::name("Btn")),
                ("T", text_object(name)),
                ("TU", text_object(group)),
                ("Ff", Object::Integer(flags | RADIO | NO_TOGGLE_OFF)),
                ("Kids", Object::Array(Vec::new())),
                ("V", Object::name("Off")),
                ("DV", Object::name("Off")),
            ]));
            let options = Some(Vec::new());
            let forms = &mut self.tags()?.forms;
            forms.fields.push(id);
            forms.names.insert(name.into(), Named { id, options });
            id
        };
        let parent = self.pdf.get_dictionary_mut(id)?;
        if selected {
            if parent.get(b"V")?.as_name()? != b"Off" {
                return Err(Error::Invalid("two radio buttons are on".into()));
            }
            parent.set("V", Object::name(option));
            parent.set("DV", Object::name(option));
        }
        let center = size.map(|side| side / 2.);
        let radius = center[0].min(center[1]);
        let mut ring = String::from("0 G 1 w ");
        circle(&mut ring, center, (radius - 0.5).max(0.1));
        ring.push_str(" S");
        let mut dot = ring.clone();
        dot.push_str(" 0 g ");
        circle(&mut dot, center, radius * 0.5);
        dot.push_str(" f");
        self.switch(&mut widget, size, option, selected, (&dot, &ring));
        widget.set("Parent", id);
        // The group has the only name, so each button says what it stands
        // for on its tag as well.
        let description = widget.get(b"Contents")?.clone();
        let button = self.attach(i, tag, widget)?;
        let kids = self.pdf.get_dictionary_mut(id)?.get_mut(b"Kids")?;
        kids.as_array_mut()?.push(button.into());
        self.set_entry(tag, "Alt", description)?;
        let forms = &mut self.tags()?.forms;
        forms.count += 1;
        if let Some(Named {
            options: Some(options),
            ..
        }) = forms.names.get_mut(name)
        {
            options.push(option.into());
        }
        Ok(())
    }

    /// Adds an annotation to a [`Role::Annotation`](super::Role::Annotation)
    /// tag on page `i`. `areas` are `[x, y, width, height]`: the icon's
    /// place, or each line of marked text. Draw the marked text itself into
    /// the same tag. `description` is what the note says, why the text is
    /// marked, or what the file holds.
    ///
    /// # Errors
    /// Rejects other tags, an empty description, invalid geometry, colors
    /// and file names, more than one area for an icon, and exhausted limits.
    pub fn annotate(
        &mut self,
        i: usize,
        tag: Tag,
        areas: &[[f64; 4]],
        annotation: Annotation<'_>,
        description: &str,
    ) -> Result<()> {
        self.page(i)?;
        self.annotated(tag, Kind::Annotation)?;
        check_text(description, "description")?;
        if areas.len() > MARKUP_AREAS_MAX {
            return Err(Error::Limit("marked areas"));
        }
        let icon = matches!(
            annotation,
            Annotation::Comment | Annotation::Attachment { .. }
        );
        if areas.is_empty() || icon && areas.len() > 1 {
            return Err(Error::Invalid("annotation area".into()));
        }
        let mut bounds = [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ];
        for &area in areas {
            check_area(area)?;
            let [x, y, width, height] = area;
            bounds = [
                bounds[0].min(x),
                bounds[1].min(y),
                bounds[2].max(x + width),
                bounds[3].max(y + height),
            ];
        }
        let size = [bounds[2] - bounds[0], bounds[3] - bounds[1]];
        self.charge(8_192 + description.len() * 4 + areas.len() * 256)?;
        let mut dict = Dictionary::from_iter([
            ("Type", Object::name("Annot")),
            ("Rect", Object::Array(bounds.map(Object::from).to_vec())),
            ("F", Object::Integer(4)),
            ("Contents", text_object(description)),
        ]);
        let mut resources = Dictionary::new();
        let (subtype, ops) = match annotation {
            Annotation::Comment => {
                dict.set("Name", Object::name("Comment"));
                ("Text", comment_icon(size))
            }
            Annotation::Highlight(color) => {
                let state = Dictionary::from_iter([("BM", Object::name("Multiply"))]);
                let states = Dictionary::from_iter([("G", state)]);
                resources.set("ExtGState", states);
                let ops = format!("/G gs {}", paint(color, false)?);
                let ops = areas.iter().fold(ops, |mut ops, [x, y, width, height]| {
                    let (x, y) = (x - bounds[0], y - bounds[1]);
                    let _ = write!(ops, " {x} {y} {width} {height} re f");
                    ops
                });
                ("Highlight", ops)
            }
            Annotation::Underline(color) => (
                "Underline",
                rules(areas, [bounds[0], bounds[1]], paint(color, true)?, 0.08),
            ),
            Annotation::StrikeOut(color) => (
                "StrikeOut",
                rules(areas, [bounds[0], bounds[1]], paint(color, true)?, 0.45),
            ),
            Annotation::Attachment {
                name,
                media_type,
                data,
            } => {
                let file = self.attached_file(name, media_type, data, description)?;
                dict.set("FS", file);
                dict.set("Name", Object::name("Paperclip"));
                ("FileAttachment", clip_icon(size))
            }
        };
        dict.set("Subtype", Object::name(subtype));
        if let Annotation::Highlight(color)
        | Annotation::Underline(color)
        | Annotation::StrikeOut(color) = annotation
        {
            dict.set("C", Object::Array(color.map(Object::from).to_vec()));
            let corners = areas.iter().flat_map(|&[x, y, width, height]| {
                let (right, top) = (x + width, y + height);
                [x, top, right, top, x, y, right, y].map(Object::from)
            });
            dict.set("QuadPoints", Object::Array(corners.collect()));
        }
        self.charge(ops.len())?;
        let look = self.appearance(size, ops, resources);
        dict.set("AP", Dictionary::from_iter([("N", look)]));
        self.attach(i, tag, dict)?;
        Ok(())
    }

    /// An embedded file with its specification.
    fn attached_file(
        &mut self,
        name: &str,
        media_type: &str,
        data: &[u8],
        description: &str,
    ) -> Result<ObjectId> {
        check_text(name, "file name")?;
        if name.contains(['/', '\\', '\0']) {
            return Err(Error::Invalid("file name".into()));
        }
        let halves = media_type.split('/').count() == 2;
        if !halves || !media_type.bytes().all(|b| b.is_ascii_graphic()) || media_type.len() > 127 {
            return Err(Error::Invalid("media type".into()));
        }
        if data.len() > ATTACHMENT_BYTES_MAX {
            return Err(Error::Limit("attached file"));
        }
        self.charge(data.len() + name.len() * 8)?;
        let size = Dictionary::from_iter([("Size", data.len())]);
        let header = Dictionary::from_iter([
            ("Type", Object::name("EmbeddedFile")),
            ("Subtype", Object::name(media_type)),
            ("Params", Object::Dictionary(size)),
        ]);
        let mut stream = Stream::new(header, data.to_vec());
        stream.compress(6);
        let stream = self.pdf.add_object(stream);
        let files = Dictionary::from_iter([("F", stream), ("UF", stream)]);
        Ok(self.pdf.add_object(Dictionary::from_iter([
            ("Type", Object::name("Filespec")),
            ("F", text_object(name)),
            ("UF", text_object(name)),
            ("Desc", text_object(description)),
            // PDF/UA-2 asks for it. What the file is to the document only
            // the author knows, and the description says it.
            ("AFRelationship", Object::name("Unspecified")),
            ("EF", Object::Dictionary(files)),
        ])))
    }

    /// Writes the form dictionary into the catalog.
    pub(super) fn finish_forms(&mut self, forms: &Forms) -> Result<()> {
        if forms.fields.is_empty() {
            return Ok(());
        }
        let fields = forms.fields.iter().map(|&id| id.into()).collect();
        let mut form = Dictionary::from_iter([("Fields", Object::Array(fields))]);
        if let Some((_, name)) = forms.fonts.first() {
            let fonts = forms.fonts.iter();
            let fonts =
                Dictionary::from_iter(fonts.map(|(id, name)| (name.clone(), Object::from(*id))));
            form.set("DR", Dictionary::from_iter([("Font", fonts)]));
            form.set("DA", Object::string_literal(format!("/{name} 0 Tf 0 g")));
        }
        if forms.signatures {
            // The document has signature fields.
            form.set("SigFlags", 1);
        }
        let form = self.pdf.add_object(form);
        let catalog = self.pdf.trailer.get(b"Root")?.as_reference()?;
        self.pdf.get_dictionary_mut(catalog)?.set("AcroForm", form);
        Ok(())
    }
}

/// Lines across `areas`, at `height` of each.
fn rules(areas: &[[f64; 4]], [left, bottom]: [f64; 2], color: String, height: f64) -> String {
    areas.iter().fold(color, |mut ops, area| {
        let (x, y) = (area[0] - left, area[1] - bottom + area[3] * height);
        let _ = write!(
            ops,
            " {} w {x} {y} m {} {y} l S",
            (area[3] * 0.06).max(0.25),
            x + area[2]
        );
        ops
    })
}

/// A sheet with three lines.
fn comment_icon([width, height]: [f64; 2]) -> String {
    let mut ops = format!(
        "1 0.9 0.4 rg 0 G {} w {} {} {} {} re B",
        width.min(height) * 0.05,
        width * 0.1,
        height * 0.1,
        width * 0.8,
        height * 0.8
    );
    for line in [0.3, 0.5, 0.7] {
        let y = height * line;
        let _ = write!(ops, " {} {y} m {} {y} l S", width * 0.25, width * 0.75);
    }
    ops
}

/// A paper clip: two nested loops.
fn clip_icon([width, height]: [f64; 2]) -> String {
    let point = |x: f64, y: f64| format!("{} {}", width * x, height * y);
    format!(
        "0 G {} w {} m {} l {} {} {} c {} l {} {} {} c {} l S",
        width.min(height) * 0.07,
        point(0.65, 0.7),
        point(0.65, 0.3),
        point(0.65, 0.1),
        point(0.3, 0.1),
        point(0.3, 0.3),
        point(0.3, 0.75),
        point(0.3, 0.95),
        point(0.5, 0.95),
        point(0.5, 0.75),
        point(0.5, 0.35)
    )
}
