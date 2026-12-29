//! Page content: what is tagged, what is an artifact, and which characters
//! of which fonts are shown.

use std::collections::HashMap;

use pdfc_content::{Context, Event, Page, WalkBudget, WalkOptions, walk_stream};
use pdfc_core::content::Operation;
use pdfc_core::{Dictionary, Object, ObjectId, Stream};
use pdfc_raster::Transform;

use crate::Checker;
use crate::cmap::{CMap, Code};
use crate::report::Place;
use crate::rules::Rule;

/// Most fonts that are looked at.
pub const FONTS_MAX: usize = 1 << 16;
/// Most marked-content sections open at once.
pub const MARKS_OPEN_MAX: usize = 4_096;

/// A set of character codes.
#[derive(Debug, Default)]
pub(crate) struct Codes {
    /// One bit for each code of one or two bytes; empty until used.
    bits: Vec<u64>,
    /// Longer codes, and codes of fonts that mix lengths.
    others: std::collections::BTreeSet<Code>,
}

impl Codes {
    fn insert_short(&mut self, code: u16, wide: bool) {
        if self.bits.is_empty() {
            self.bits.resize(if wide { 1024 } else { 4 }, 0);
        }
        if let Some(word) = self.bits.get_mut(usize::from(code >> 6)) {
            *word |= 1 << (code & 63);
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.bits.is_empty() && self.others.is_empty()
    }

    pub(crate) fn contains(&self, code: Code) -> bool {
        self.others.contains(&code)
            || (code.0 == if self.bits.len() == 4 { 1 } else { 2 }
                && self
                    .bits
                    .get(code.1 as usize >> 6)
                    .is_some_and(|word| word >> (code.1 & 63) & 1 == 1))
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = Code> + '_ {
        let len = if self.bits.len() == 4 { 1 } else { 2 };
        self.bits
            .iter()
            .enumerate()
            .flat_map(move |(at, &word)| {
                (0..64)
                    .filter(move |bit| word >> bit & 1 == 1)
                    .map(move |bit| (len, (at as u32) << 6 | bit))
            })
            .chain(self.others.iter().copied())
    }
}

/// How the bytes of a shown string split into codes.
#[derive(Debug)]
pub(crate) enum Splitting {
    One,
    Two,
    Mapped(Box<CMap>),
    /// A predefined `CMap` for a character collection.
    Unknown,
}

/// A font and the codes shown with it.
#[derive(Debug)]
pub(crate) struct FontUse<'a> {
    pub(crate) id: Option<ObjectId>,
    pub(crate) dict: &'a Dictionary<'a>,
    pub(crate) page: Option<u32>,
    pub(crate) splitting: Splitting,
    /// Codes that are painted.
    pub(crate) painted: Codes,
    /// Codes shown in text rendering mode 3.
    pub(crate) invisible: Codes,
    /// Codes in content that has no replacement text (PDF/UA-2 only).
    pub(crate) unreplaced: Codes,
}

/// What the open marked-content sections say about the content in them.
#[derive(Clone, Copy, Debug, Default)]
#[allow(clippy::struct_excessive_bools)] // independent facts
struct Mark {
    tagged: bool,
    artifact: bool,
    language: bool,
    replaced: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct TextState {
    font: Option<usize>,
    invisible: bool,
}

#[derive(Debug, Default)]
struct FormUse {
    drawn: u32,
    /// Holds content that the structure tree points to.
    tagged: bool,
    refers: bool,
}

/// Findings of the page walk, applied to the report afterwards because the
/// walk borrows the document.
pub(crate) struct Usage<'a> {
    pub(crate) fonts: Vec<FontUse<'a>>,
    font_ids: HashMap<*const Dictionary<'a>, usize>,
    forms: HashMap<*const Dictionary<'a>, (FormUse, Place)>,
}

/// State of one content stream walk.
struct Walk<'w, 'a> {
    checker: &'w mut Checker<'a>,
    usage: &'w mut Usage<'a>,
    page: Option<u32>,
    /// Elements by marked-content identifier, for the current stream.
    parents: Option<&'a Object<'a>>,
    marks: Vec<Mark>,
    text: TextState,
    saved: Vec<TextState>,
    forms: Vec<OpenForm<'a>>,
    /// Look at tags and languages, not only at fonts.
    whole: bool,
}

struct OpenForm<'a> {
    parents: Option<&'a Object<'a>>,
    marks: usize,
    dict: *const Dictionary<'a>,
    text: TextState,
}

/// Entries of a property list that stand in for the content.
fn replaces(properties: &Dictionary<'_>) -> bool {
    properties.has(b"ActualText") || properties.has(b"Alt")
}

impl<'a> Walk<'_, 'a> {
    fn place(&self) -> Place {
        Place {
            page: self.page,
            object: None,
        }
    }

    fn mark(&self) -> Mark {
        self.marks.last().copied().unwrap_or_default()
    }

    fn begin(&mut self, ctx: Context<'a>, op: &Operation) {
        let checker = &mut *self.checker;
        let tag = op
            .operands
            .first()
            .and_then(|tag| tag.as_name().ok())
            .unwrap_or_default();
        let outer = self.marks.last().copied().unwrap_or_default();
        let mut mark = outer;
        let place = Place {
            page: self.page,
            object: None,
        };
        // Property lists are written in place or named in the resources.
        let named = match op.operands.get(1) {
            Some(Object::Name(name)) => ctx
                .resource(b"Properties", name)
                .and_then(|properties| properties.as_dict().ok()),
            _ => None,
        };
        let written = op
            .operands
            .get(1)
            .and_then(|properties| properties.as_dict().ok());
        let properties: Option<&Dictionary<'_>> = written.or(named);
        let mut own = false;
        if let Some(properties) = properties {
            if let Ok(mcid) = properties
                .get_deref(b"MCID", ctx.doc)
                .and_then(Object::as_i64)
                && let Some(element) = self.parents.and_then(|parents| {
                    let list = ctx.doc.dereference(parents).as_array().ok()?;
                    list.get(usize::try_from(mcid).ok()?)
                })
                && ctx.doc.dereference(element).as_dict().is_ok()
            {
                own = true;
                mark.tagged = true;
                if let Some(index) = element
                    .as_reference()
                    .ok()
                    .and_then(|id| checker.tree.position(id))
                {
                    let inherited = checker.inherited[index];
                    mark.language |= inherited.language;
                    mark.replaced |= inherited.replaced;
                }
                if let Some(form) = self.forms.last()
                    && let Some((form, _)) = self.usage.forms.get_mut(&form.dict)
                {
                    form.tagged = true;
                }
            }
            if let Ok(language) = properties.get_deref(b"Lang", ctx.doc) {
                mark.language = true;
                checker.check_language(language, place);
            }
            mark.replaced |= replaces(properties);
            if tag == b"Span" && !mark.language && !checker.has_catalog_language {
                for (key, rule) in [
                    (b"ActualText".as_slice(), Rule::SpanActualTextLanguage),
                    (b"Alt", Rule::SpanAltLanguage),
                    (b"E", Rule::SpanExpansionLanguage),
                ] {
                    if properties.has(key) {
                        checker.report.add(rule, place);
                    }
                }
            }
        }
        if tag == b"Artifact" {
            mark.artifact = true;
            if outer.tagged {
                checker.report.add(Rule::ArtifactInContent, place);
            }
        }
        if own && outer.artifact {
            checker.report.add(Rule::ContentInArtifact, place);
        }
        self.marks.push(mark);
    }

    /// Painted or shown content.
    fn content(&mut self) {
        let mark = self.mark();
        if self.whole && !mark.tagged && !mark.artifact {
            self.checker.report.add(Rule::ContentUntagged, self.place());
        }
    }

    fn select_font(&mut self, font: Option<&'a Object<'a>>, doc: &'a pdfc_core::Document<'a>) {
        self.text.font = font.and_then(|font| {
            let dict = doc.dereference(font).as_dict().ok()?;
            let key = std::ptr::from_ref(dict);
            if let Some(&index) = self.usage.font_ids.get(&key) {
                return Some(index);
            }
            if self.usage.fonts.len() == FONTS_MAX {
                self.checker
                    .report
                    .skip("more fonts than are checked", self.place());
                return None;
            }
            let index = self.usage.fonts.len();
            self.usage.fonts.push(FontUse {
                id: font.as_reference().ok(),
                dict,
                page: self.page,
                splitting: splitting(doc, dict),
                painted: Codes::default(),
                invisible: Codes::default(),
                unreplaced: Codes::default(),
            });
            self.usage.font_ids.insert(key, index);
            Some(index)
        });
    }

    fn show(&mut self, bytes: &[u8]) {
        let mark = self.mark();
        let Some(font) = self
            .text
            .font
            .and_then(|index| self.usage.fonts.get_mut(index))
        else {
            return;
        };
        let real = self.checker.is_ua2() && self.whole && !mark.artifact && !mark.replaced;
        let shown = if self.text.invisible {
            &mut font.invisible
        } else {
            &mut font.painted
        };
        match &font.splitting {
            Splitting::One => {
                for &byte in bytes {
                    shown.insert_short(u16::from(byte), false);
                    if real {
                        font.unreplaced.insert_short(u16::from(byte), false);
                    }
                }
            }
            Splitting::Two => {
                for &pair in bytes.as_chunks::<2>().0 {
                    let code = u16::from_be_bytes(pair);
                    shown.insert_short(code, true);
                    if real {
                        font.unreplaced.insert_short(code, true);
                    }
                }
            }
            Splitting::Mapped(map) => {
                let mut rest = bytes;
                while let Some(code) = map.next(rest) {
                    shown.others.insert(code);
                    if real {
                        font.unreplaced.others.insert(code);
                    }
                    rest = &rest[usize::from(code.0)..];
                }
            }
            Splitting::Unknown => {
                // The font itself is still in use.
                shown.others.insert((0, 0));
            }
        }
    }

    fn text_shown(&mut self, op: &Operation) {
        let mark = self.mark();
        self.content();
        if self.whole && !mark.language && !self.checker.has_catalog_language {
            self.checker.report.add(Rule::TextLanguage, self.place());
        }
        match op.operands.last() {
            Some(Object::Array(parts)) => {
                for part in parts {
                    if let Object::String(..) = part
                        && let Ok(bytes) = part.as_str()
                    {
                        self.show(bytes);
                    }
                }
            }
            Some(text) => {
                if let Ok(bytes) = text.as_str() {
                    self.show(bytes);
                }
            }
            None => {}
        }
    }

    fn operator(&mut self, ctx: Context<'a>, op: &Operation) -> pdfc_core::Result<()> {
        match op.operator.as_slice() {
            b"BMC" | b"BDC" => {
                if self.marks.len() == MARKS_OPEN_MAX {
                    return Err(pdfc_core::Error::Limit("open marked content"));
                }
                self.begin(ctx, op);
            }
            b"EMC" => {
                // A stray end must not close a section of an outer stream.
                if self.marks.len() > self.forms.last().map_or(0, |form| form.marks) {
                    self.marks.pop();
                }
            }
            b"Tj" | b"TJ" | b"'" | b"\"" => self.text_shown(op),
            b"Tf" => {
                let font = op
                    .operands
                    .first()
                    .and_then(|name| name.as_name().ok())
                    .and_then(|name| ctx.resource_entry(b"Font", name));
                self.select_font(font, ctx.doc);
            }
            b"Tr" => {
                self.text.invisible = op
                    .operands
                    .first()
                    .is_some_and(|mode| mode.as_i64().is_ok_and(|mode| mode == 3));
            }
            b"gs" => {
                let font = op
                    .operands
                    .first()
                    .and_then(|name| name.as_name().ok())
                    .and_then(|name| ctx.resource(b"ExtGState", name))
                    .and_then(|state| state.as_dict().ok()?.get_deref(b"Font", ctx.doc).ok())
                    .and_then(|font| font.as_array().ok()?.first());
                if font.is_some() {
                    self.select_font(font, ctx.doc);
                }
            }
            b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"sh" | b"BI" => {
                self.content();
            }
            _ => {}
        }
        Ok(())
    }

    fn event(&mut self, ctx: Context<'a>, event: Event<'a, '_>) -> pdfc_core::Result<()> {
        match event {
            Event::Save => self.saved.push(self.text),
            Event::Restore => self.text = self.saved.pop().unwrap_or_default(),
            Event::Begin(dict) => {
                let key = std::ptr::from_ref(dict);
                let place = self.place();
                let (form, _) = self
                    .usage
                    .forms
                    .entry(key)
                    .or_insert_with(|| (FormUse::default(), place));
                form.drawn = form.drawn.saturating_add(1);
                form.refers = dict.has(b"Ref");
                self.forms.push(OpenForm {
                    parents: self.parents,
                    marks: self.marks.len(),
                    dict: key,
                    text: self.text,
                });
                self.parents = self.checker.parents_of(dict, b"StructParents");
            }
            Event::End => {
                if let Some(form) = self.forms.pop() {
                    self.parents = form.parents;
                    self.marks.truncate(form.marks);
                    self.text = form.text;
                }
            }
            Event::Image(_) => self.content(),
            Event::Op(op) => self.operator(ctx, op)?,
        }
        Ok(())
    }
}

/// How the codes of a font are read from strings.
fn splitting(doc: &pdfc_core::Document<'_>, font: &Dictionary<'_>) -> Splitting {
    let composite = font
        .get_deref(b"Subtype", doc)
        .and_then(Object::as_name)
        .is_ok_and(|kind| kind == b"Type0");
    if !composite {
        return Splitting::One;
    }
    match font.get_deref(b"Encoding", doc) {
        Ok(Object::Name(name)) if matches!(name.as_slice(), b"Identity-H" | b"Identity-V") => {
            Splitting::Two
        }
        Ok(Object::Stream(stream)) => match CMap::read(stream) {
            Ok(map) if map.uses.is_none() => Splitting::Mapped(Box::new(map)),
            _ => Splitting::Unknown,
        },
        _ => Splitting::Unknown,
    }
}

impl<'a> Checker<'a> {
    fn parents_of(&self, dict: &'a Dictionary<'a>, key: &[u8]) -> Option<&'a Object<'a>> {
        let key = dict
            .get_deref(key, self.document)
            .and_then(Object::as_i64)
            .ok()?;
        self.parent_tree.get(key)
    }

    /// Walks every page and annotation appearance.
    pub(crate) fn check_content(&mut self, pages: &[ObjectId]) -> Usage<'a> {
        let mut usage = Usage {
            fonts: Vec::new(),
            font_ids: HashMap::new(),
            forms: HashMap::new(),
        };
        for (index, &id) in pages.iter().enumerate() {
            let number = Some(index as u32 + 1);
            let place = Place {
                page: number,
                object: Some(id),
            };
            let page = match Page::from_id(self.document, id) {
                Ok(page) => page,
                Err(error) => {
                    self.report
                        .skip(format!("a page that cannot be read ({error})"), place);
                    continue;
                }
            };
            let parents = self.parents_of(page.dict(), b"StructParents");
            let mut walk = Walk {
                checker: self,
                usage: &mut usage,
                page: number,
                parents,
                marks: Vec::new(),
                text: TextState::default(),
                saved: Vec::new(),
                forms: Vec::new(),
                whole: true,
            };
            let result = page.walk_with(
                &WalkBudget::default(),
                WalkOptions {
                    allow_optional_content: true,
                    ..WalkOptions::default()
                },
                &mut |_| Ok(true),
                &mut |ctx, event| walk.event(ctx, event),
            );
            if let Err(error) = result {
                self.report
                    .skip(format!("page content that cannot be read ({error})"), place);
            }
            self.walk_appearances(&page, number, &mut usage);
        }
        let mut forms: Vec<_> = usage.forms.values().collect();
        forms.sort_by_key(|(_, place)| place.page);
        for (form, place) in forms {
            if form.refers {
                self.report.add(Rule::ReferenceForm, *place);
            }
            if form.tagged && form.drawn > 1 {
                self.report.add(Rule::FormContentReused, *place);
            }
        }
        usage
    }

    /// Notes the fonts of the normal appearances of a page's annotations.
    /// Their content takes its place in the structure from the annotation.
    fn walk_appearances(&mut self, page: &Page<'a>, number: Option<u32>, usage: &mut Usage<'a>) {
        let document = self.document;
        let Ok(annotations) = page
            .dict()
            .get_deref(b"Annots", document)
            .and_then(Object::as_array)
        else {
            return;
        };
        let budget = WalkBudget::default();
        for annotation in annotations {
            let Ok(normal) = document
                .dereference(annotation)
                .as_dict()
                .and_then(|dict| dict.get_deref(b"AP", document)?.as_dict())
                .and_then(|states| states.get_deref(b"N", document))
            else {
                continue;
            };
            let streams: Vec<&'a Stream<'a>> = match normal {
                Object::Stream(stream) => vec![stream],
                Object::Dictionary(states) => states
                    .iter()
                    .filter_map(|(_, state)| document.dereference(state).as_stream().ok())
                    .collect(),
                _ => continue,
            };
            for stream in streams {
                let resources = stream
                    .dict
                    .get_deref(b"Resources", document)
                    .and_then(Object::as_dict)
                    .ok()
                    .or(page.resources());
                let mut walk = Walk {
                    checker: self,
                    usage,
                    page: number,
                    parents: None,
                    marks: Vec::new(),
                    text: TextState::default(),
                    saved: Vec::new(),
                    forms: Vec::new(),
                    whole: false,
                };
                let result = walk_stream(
                    Context::new(document, resources, Transform::IDENTITY),
                    stream,
                    0,
                    &budget,
                    WalkOptions {
                        allow_optional_content: true,
                        ..WalkOptions::default()
                    },
                    &mut |_| Ok(true),
                    &mut |ctx, event| walk.event(ctx, event),
                );
                if let Err(error) = result {
                    self.report.skip(
                        format!("an annotation appearance that cannot be read ({error})"),
                        Place {
                            page: number,
                            object: annotation.as_reference().ok(),
                        },
                    );
                }
            }
        }
    }
}
