//! Annotations and form fields (Matterhorn checkpoint 28).

use std::rc::Rc;

use pdfc_content::Page;
use pdfc_core::{Dictionary, Object, ObjectId};

use crate::Checker;
use crate::kind::Kind;
use crate::report::Place;
use crate::rules::Rule;
use crate::tree::Element;

/// Deepest form field nesting followed.
const FIELD_DEPTH_MAX: usize = 64;

const HIDDEN: i64 = 1 << 1;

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

/// One annotation with what the rules ask about it.
struct Annotation<'t, 'a> {
    dict: &'a Dictionary<'a>,
    kind: &'a [u8],
    place: Place,
    /// The structure element that holds it.
    element: Option<&'t Element<'a>>,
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
        let outside = match (rectangle(self.document, dict), bounds) {
            (Some(own), Some(page)) => {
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
        let described = contents.is_some_and(|text| !text.is_empty());
        let alt = annotation.element.is_some_and(|element| {
            self.text(element.dict, b"Alt")
                .is_some_and(|text| !text.is_empty())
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
                    !field.is_field || field.description.is_some_and(|text| !text.is_empty())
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
        let mut add = |broken: bool, rule: Rule| {
            if broken {
                self.report.add(rule, place);
            }
        };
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
            b"Widget" => {
                let field = self.field(annotation.dict);
                if field.is_field && real {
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
            other if MARKUP.contains(&other) => {
                add(real && kind != Some(Kind::Annot), Rule::AnnotationParent);
            }
            _ => {}
        }
        if annotation.kind == b"Link" {
            let destination = annotation.dict.get_optional(b"Dest");
            self.check_destination(destination, place);
            self.check_action(annotation.dict.get_optional(b"A"), place);
        }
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
                field.description = dict
                    .get_deref(b"TU", self.document)
                    .and_then(Object::as_str)
                    .ok();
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
