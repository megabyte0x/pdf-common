//! Annotations and form fields (Matterhorn checkpoint 28).

use std::rc::Rc;

use pdfc_content::Page;
use pdfc_core::{Dictionary, Object, ObjectId};
use pdfc_encoding::pdf::decode_text_string;

use crate::Checker;
use crate::kind::Kind;
use crate::report::Place;
use crate::rules::Rule;
use crate::structure::is_empty_text;
use crate::tree::Element;

/// Deepest form field nesting followed.
const FIELD_DEPTH_MAX: usize = 64;

/// Annotation flags (ISO 32000-2 Table 167).
const INVISIBLE: i64 = 1;
const HIDDEN: i64 = 1 << 1;
const NO_VIEW: i64 = 1 << 5;
const TOGGLE_NO_VIEW: i64 = 1 << 8;

/// Largest rich text compared with its plain text, in decoded bytes.
pub const RICH_TEXT_BYTES_MAX: usize = 4 << 20;

/// Annotations that comment on the page (ISO 32000-2 Table 171).
const MARKUP: [&[u8]; 17] = [
    b"Text",
    b"FreeText",
    b"Line",
    b"Square",
    b"Circle",
    b"Polygon",
    b"PolyLine",
    b"Highlight",
    b"Underline",
    b"Squiggly",
    b"StrikeOut",
    b"Caret",
    b"Stamp",
    b"Ink",
    b"FileAttachment",
    b"Redact",
    b"Projection",
];

fn rectangle(document: &pdfc_core::Document<'_>, dict: &Dictionary<'_>) -> Option<[f64; 4]> {
    let corners = dict.get_deref(b"Rect", document).ok()?.as_array().ok()?;
    let mut out = [0.0; 4];
    if corners.len() != 4 {
        return None;
    }
    for (value, corner) in out.iter_mut().zip(corners) {
        *value = document.dereference(corner).as_f64().ok()?;
    }
    Some([
        out[0].min(out[2]),
        out[1].min(out[3]),
        out[0].max(out[2]),
        out[1].max(out[3]),
    ])
}

/// Where a link leads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    /// A page or a structure element.
    Object(ObjectId),
    Address(Vec<u8>),
}

/// The text of a piece of XHTML, without its tags.
fn rich_text(markup: &str) -> String {
    let mut out = String::with_capacity(markup.len());
    let mut rest = markup;
    while let Some(at) = rest.find(['<', '&']) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = if rest.starts_with('<') { '>' } else { ';' };
        let Some(len) = rest.find(end) else {
            break;
        };
        if end == ';' {
            match entity(&rest[1..len]) {
                Some(character) => out.push(character),
                None => out.push_str(&rest[..=len]),
            }
        }
        rest = &rest[len + 1..];
    }
    if !rest.starts_with('<') {
        out.push_str(rest);
    }
    out
}

fn entity(name: &str) -> Option<char> {
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        _ => {
            let number = name.strip_prefix('#')?;
            let value = match number.strip_prefix(['x', 'X']) {
                Some(digits) => u32::from_str_radix(digits, 16),
                None => number.parse(),
            };
            char::from_u32(value.ok()?)?
        }
    })
}

/// One annotation with what the rules ask about it.
struct Annotation<'t, 'a> {
    dict: &'a Dictionary<'a>,
    kind: &'a [u8],
    place: Place,
    /// The structure element that holds it.
    element: Option<&'t Element<'a>>,
    flags: i64,
    /// Has a rectangle of no width and no height.
    empty: bool,
    /// Hidden or off the page, so that most rules do not apply.
    unseen: bool,
}

impl Annotation<'_, '_> {
    fn element_kind(&self) -> Option<Kind> {
        self.element.and_then(Element::kind)
    }
}

impl<'a> Checker<'a> {
    fn text<'s>(&self, dict: &'s Dictionary<'a>, key: &[u8]) -> Option<&'s [u8]>
    where
        'a: 's,
    {
        dict.get_deref(key, self.document).ok()?.as_str().ok()
    }

    pub(crate) fn check_annotations(&mut self, pages: &[ObjectId]) {
        for (index, &id) in pages.iter().enumerate() {
            let Ok(dict) = self.document.get_dictionary(id) else {
                continue;
            };
            let Some(list) = dict
                .get_deref(b"Annots", self.document)
                .and_then(Object::as_array)
                .ok()
                .filter(|list| !list.is_empty())
            else {
                continue;
            };
            let number = Some(index as u32 + 1);
            let tabs = dict
                .get_deref(b"Tabs", self.document)
                .and_then(Object::as_name)
                .unwrap_or_default();
            let ordered = tabs == b"S" || self.is_ua2() && matches!(tabs, b"A" | b"W");
            if !ordered {
                self.report.add(
                    Rule::TabOrder,
                    Place {
                        page: number,
                        object: Some(id),
                    },
                );
            }
            let bounds = Page::from_id(self.document, id)
                .ok()
                .map(|page| page.bounds.map(f64::from));
            for annotation in list {
                let Ok(dict) = self.document.dereference(annotation).as_dict() else {
                    continue;
                };
                let place = Place {
                    page: number,
                    object: annotation.as_reference().ok(),
                };
                self.check_annotation(dict, place, bounds);
            }
        }
    }

    fn check_annotation(
        &mut self,
        dict: &'a Dictionary<'a>,
        place: Place,
        bounds: Option<[f64; 4]>,
    ) {
        let tree = Rc::clone(&self.tree);
        let parent = dict
            .get_deref(b"StructParent", self.document)
            .and_then(Object::as_i64)
            .ok()
            .and_then(|key| self.parent_tree.get(key));
        let flags = dict
            .get_deref(b"F", self.document)
            .and_then(Object::as_i64)
            .unwrap_or(0);
        let own = rectangle(self.document, dict);
        let outside = match (own, bounds) {
            (Some(own), Some(page)) => {
                // The page is only known this precisely.
                let own = own.map(|edge| f64::from(edge as f32));
                own[0] >= page[2] || own[2] <= page[0] || own[1] >= page[3] || own[3] <= page[1]
            }
            _ => false,
        };
        let annotation = Annotation {
            dict,
            kind: dict
                .get_deref(b"Subtype", self.document)
                .and_then(Object::as_name)
                .unwrap_or_default(),
            place,
            element: parent.and_then(|parent| tree.find(parent.as_reference().ok()?)),
            flags,
            empty: own.is_some_and(|own| own[0] >= own[2] && own[1] >= own[3]),
            unseen: flags & HIDDEN != 0 || outside,
        };
        if annotation.kind == b"Screen" {
            self.check_media_clip(dict, place);
        }
        if let Ok(language) = dict.get_deref(b"Lang", self.document) {
            self.check_language(language, place);
        }
        if self.is_ua2() {
            self.check_annotation_ua2(&annotation);
        } else {
            self.check_annotation_ua1(&annotation);
        }
    }

    fn check_annotation_ua1(&mut self, annotation: &Annotation<'_, 'a>) {
        let place = annotation.place;
        let contents = self.text(annotation.dict, b"Contents");
        let described = contents.is_some_and(|text| !is_empty_text(text));
        let alt = annotation.element.is_some_and(|element| {
            self.text(element.dict, b"Alt")
                .is_some_and(|text| !is_empty_text(text))
        });
        // The language of an element further out does not count: it speaks
        // of page content.
        let has_language = self.has_catalog_language
            || annotation
                .element
                .is_some_and(|element| element.dict.has(b"Lang"));
        if contents.is_some() && !has_language {
            self.report.add(Rule::AnnotationLanguage, place);
        }
        let kind = annotation.element_kind();
        let field = (annotation.kind == b"Widget").then(|| self.field(annotation.dict));
        if let Some(field) = &field
            && field.description.is_some()
            && !has_language
        {
            self.report.add(Rule::FieldLanguage, place);
        }
        if annotation.unseen {
            return;
        }
        match annotation.kind {
            b"Widget" => {
                if kind != Some(Kind::Form) {
                    self.report.add(Rule::WidgetParent, place);
                }
                let named = field.is_some_and(|field| {
                    !field.is_field || field.description.is_some_and(|text| !is_empty_text(text))
                });
                if !named && !alt {
                    self.report.add(Rule::WidgetAlt, place);
                }
                return;
            }
            b"Link" => {
                if kind != Some(Kind::Link) {
                    self.report.add(Rule::LinkParent, place);
                }
                if !described {
                    self.report.add(Rule::LinkContents, place);
                }
            }
            b"PrinterMark" => {
                if annotation.element.is_some() {
                    self.report.add(Rule::PrinterMarkTagged, place);
                }
            }
            other => {
                if other == b"TrapNet" {
                    self.report.add(Rule::TrapNet, place);
                }
                if kind != Some(Kind::Annot) {
                    self.report.add(Rule::AnnotationParent, place);
                }
            }
        }
        if !described && !alt {
            self.report.add(Rule::AnnotationAlt, place);
        }
    }

    fn check_annotation_ua2(&mut self, annotation: &Annotation<'_, 'a>) {
        let place = annotation.place;
        let kind = annotation.element_kind();
        let contents = self.text(annotation.dict, b"Contents");
        // An annotation outside the structure, or in an Artifact element,
        // is an artifact.
        let real = annotation.element.is_some() && kind != Some(Kind::Artifact);
        if let Some(contents) = contents
            && let Some(alt) = annotation
                .element
                .and_then(|element| self.text(element.dict, b"Alt"))
            && contents != alt
        {
            self.report.add(Rule::AnnotationAltDiffers, place);
        }
        let flags = annotation.flags;
        let relates = self.attachment_relates(annotation.dict);
        let mut add = |broken: bool, rule: Rule| {
            if broken {
                self.report.add(rule, place);
            }
        };
        add(real && flags & INVISIBLE != 0, Rule::AnnotationInvisible);
        add(
            real && flags & NO_VIEW != 0 && flags & TOGGLE_NO_VIEW == 0,
            Rule::AnnotationNoView,
        );
        let bare = contents.is_none();
        match annotation.kind {
            b"Link" => add(
                real && !matches!(kind, Some(Kind::Link | Kind::Reference)),
                Rule::LinkParent,
            ),
            b"PrinterMark" => add(real, Rule::PrinterMarkTagged),
            b"Popup" => add(annotation.element.is_some(), Rule::PopupTagged),
            b"TrapNet" => add(true, Rule::TrapNet),
            b"Sound" => add(true, Rule::SoundUsed),
            b"Movie" => add(true, Rule::MovieUsed),
            b"Stamp" => add(bare && !annotation.dict.has(b"Name"), Rule::StampContents),
            b"Ink" => add(bare, Rule::InkContents),
            b"Screen" => add(bare, Rule::ScreenContents),
            b"3D" => add(bare, Rule::ThreeDContents),
            b"RichMedia" => add(bare, Rule::RichMediaContents),
            b"FileAttachment" => add(!relates, Rule::AttachmentRelationship),
            b"Watermark" => add(real && kind != Some(Kind::Annot), Rule::WatermarkParent),
            b"Widget" => {
                add(real && annotation.empty, Rule::WidgetEmpty);
                let field = self.field(annotation.dict);
                if field.is_field {
                    self.check_field_value(annotation.dict, place);
                }
                if field.is_field && real {
                    if bare && annotation.dict.has(b"AA") {
                        self.report.add(Rule::WidgetActionContents, place);
                    }
                    if kind != Some(Kind::Form) {
                        self.report.add(Rule::WidgetParent, place);
                    }
                    let labelled = annotation.element.is_some_and(|element| {
                        self.tree.elements_of(self.tree.kids(element)).any(|kid| {
                            kid.kind() == Some(Kind::Lbl) && !self.tree.kids(kid).is_empty()
                        })
                    });
                    if contents.is_none() && !labelled {
                        self.report.add(Rule::WidgetAlt, place);
                    }
                }
            }
            _ => {}
        }
        if MARKUP.contains(&annotation.kind) {
            if real && kind != Some(Kind::Annot) {
                self.report.add(Rule::AnnotationParent, place);
            }
            if let (Some(contents), Some(rich)) = (contents, annotation.dict.get_optional(b"RC")) {
                self.check_rich_text(contents, rich, Rule::RichContentsDiffer, place);
            }
        }
        if annotation.kind == b"Link" {
            let destination = annotation.dict.get_optional(b"Dest");
            self.check_destination(destination, place);
            self.check_action(annotation.dict.get_optional(b"A"), place);
            self.check_link_target(annotation);
        }
    }

    /// Whether the file of an attachment, if it has one, names its
    /// relationship to the document.
    fn attachment_relates(&self, annotation: &Dictionary<'a>) -> bool {
        annotation
            .get_deref(b"FS", self.document)
            .ok()
            .is_none_or(|file| file.as_dict().is_ok_and(|file| file.has(b"AFRelationship")))
    }

    /// PDF/UA-2: the links of one element lead to one place.
    fn check_link_target(&mut self, link: &Annotation<'_, 'a>) {
        let Some(element) = link.element.and_then(|element| element.id) else {
            return;
        };
        let action = link
            .dict
            .get_deref(b"A", self.document)
            .and_then(Object::as_dict);
        let target = match (link.dict.get(b"Dest"), action) {
            (Ok(target), _) => self.destination_key(target),
            (_, Ok(action)) => action
                .get(b"SD")
                .or_else(|_| action.get(b"D"))
                .ok()
                .and_then(|target| self.destination_key(target))
                .or_else(|| {
                    let address = action.get_deref(b"URI", self.document).ok()?;
                    Some(Target::Address(address.as_str().ok()?.to_vec()))
                }),
            _ => None,
        };
        let Some(target) = target else {
            return;
        };
        let first = self
            .link_targets
            .entry(element)
            .or_insert_with(|| target.clone());
        if *first != target {
            self.report.add(Rule::LinkTargets, link.place);
        }
    }

    /// The object that a destination leads to.
    fn destination_key(&self, target: &Object<'_>) -> Option<Target> {
        let target = self.document.dereference(target);
        let name = target.as_name().or_else(|_| target.as_str()).ok();
        let target = match name {
            Some(name) => self.document.dereference(self.destinations.get(name)?),
            None => target,
        };
        let target = match target {
            Object::Dictionary(dict) => dict
                .get_deref(b"SD", self.document)
                .or_else(|_| dict.get_deref(b"D", self.document))
                .ok()?,
            other => other,
        };
        let first = target.as_array().ok()?.first()?;
        Some(Target::Object(first.as_reference().ok()?))
    }

    /// Reports `rule` unless rich text says the same as `plain`. White space
    /// is left out of the comparison: where paragraphs end is written
    /// differently in the two.
    fn check_rich_text(&mut self, plain: &[u8], rich: &Object<'_>, rule: Rule, place: Place) {
        let decoded;
        let rich = match self.document.dereference(rich) {
            Object::String(..) => self.document.dereference(rich).as_str().unwrap_or_default(),
            Object::Stream(stream) => {
                let Ok(bytes) = pdfc_content::data(stream, RICH_TEXT_BYTES_MAX) else {
                    self.report.skip("rich text that cannot be decoded", place);
                    return;
                };
                decoded = bytes;
                decoded.as_ref()
            }
            _ => return,
        };
        let squeeze = |text: String| {
            text.chars()
                .filter(|c| !c.is_whitespace())
                .collect::<String>()
        };
        let plain = squeeze(decode_text_string(plain).text);
        if squeeze(rich_text(&decode_text_string(rich).text)) != plain {
            self.report.add(rule, place);
        }
    }

    /// PDF/UA-2: the rich text of text fields equals their value.
    fn check_field_value(&mut self, widget: &'a Dictionary<'a>, place: Place) {
        let mut found: [Option<&'a Object<'a>>; 3] = [None; 3];
        let mut dict = widget;
        for _ in 0..FIELD_DEPTH_MAX {
            for (slot, key) in found.iter_mut().zip([b"FT".as_slice(), b"V", b"RV"]) {
                *slot = slot.or(dict.get(key).ok());
            }
            match dict
                .get_deref(b"Parent", self.document)
                .and_then(Object::as_dict)
            {
                Ok(parent) => dict = parent,
                Err(_) => break,
            }
        }
        let [Some(kind), value, Some(rich)] = found else {
            return;
        };
        if self.document.dereference(kind).as_name().ok() != Some(b"Tx") {
            return;
        }
        let value = value
            .and_then(|value| self.document.dereference(value).as_str().ok())
            .unwrap_or_default();
        self.check_rich_text(value, rich, Rule::RichValueDiffers, place);
    }

    /// The form field a widget shows: itself or one of its parents.
    fn field(&self, widget: &'a Dictionary<'a>) -> Field<'a> {
        let mut field = Field {
            is_field: false,
            description: None,
        };
        let mut dict = widget;
        for _ in 0..FIELD_DEPTH_MAX {
            field.is_field |= dict.has(b"FT");
            if field.description.is_none() {
                // A dictionary without a name under a field only shows it.
                let is_own = dict.has(b"T") || !dict.has(b"Parent");
                field.description = is_own
                    .then_some(dict)
                    .and_then(|dict| dict.get_deref(b"TU", self.document).ok()?.as_str().ok());
            }
            match dict
                .get_deref(b"Parent", self.document)
                .and_then(Object::as_dict)
            {
                Ok(parent) => dict = parent,
                Err(_) => break,
            }
        }
        field
    }

    /// The media clip that a screen annotation plays.
    fn check_media_clip(&mut self, annotation: &'a Dictionary<'a>, place: Place) {
        let step = |dict: &'a Dictionary<'a>, key: &[u8]| {
            dict.get_deref(key, self.document)
                .and_then(Object::as_dict)
                .ok()
        };
        let Some(clip) = step(annotation, b"A")
            .and_then(|action| step(action, b"R"))
            .and_then(|rendition| step(rendition, b"C"))
        else {
            return;
        };
        let (typed, described) = (clip.has(b"CT"), clip.has(b"Alt"));
        if !typed {
            self.report.add(Rule::MediaClipType, place);
        }
        if !described {
            self.report.add(Rule::MediaClipAlt, place);
        }
    }
}

struct Field<'a> {
    is_field: bool,
    description: Option<&'a [u8]>,
}

#[cfg(test)]
mod tests {
    use super::rich_text;

    #[test]
    fn rich_text_loses_its_tags() {
        assert_eq!(
            rich_text("<?xml version=\"1.0\"?><body><p>a<b>b</b> &amp; &#99;&#x64;</p></body>"),
            "ab & cd"
        );
        assert_eq!(rich_text("a & b"), "a & b");
        assert_eq!(rich_text("a &nope; b"), "a &nope; b");
        assert_eq!(rich_text("a<b"), "a");
        assert_eq!(
            rich_text("&#xD800;&#99999999999;"),
            "&#xD800;&#99999999999;"
        );
        assert_eq!(rich_text(""), "");
    }
}
