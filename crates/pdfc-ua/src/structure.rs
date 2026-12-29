//! Rules on structure elements: types, nesting, alternatives, headings,
//! notes and lists.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use pdfc_core::{Object, ObjectId};
use pdfc_encoding::pdf::decode_text_string;

use crate::Checker;
use crate::kind::Kind;
use crate::report::Place;
use crate::rules::Rule;
use crate::tree::{Element, Kid};

/// Deepest nesting of `Div`, `Part` and `NonStruct` elements looked through
/// for content.
const GROUPING_DEPTH_MAX: usize = 64;

/// `true` for a text string without characters, with or without the mark of
/// its encoding.
pub(crate) fn is_empty_text(text: &[u8]) -> bool {
    matches!(text, b"" | b"\xFE\xFF" | b"\xFF\xFE" | b"\xEF\xBB\xBF")
}

/// Whether a text string uses Unicode private-use characters.
pub(crate) fn has_private_use(text: &[u8]) -> bool {
    decode_text_string(text)
        .text
        .chars()
        .any(|c| matches!(c, '\u{E000}'..='\u{F8FF}' | '\u{F0000}'..='\u{10FFFF}'))
}

/// What the kids of an element are, by standard type.
struct Kids {
    kinds: Vec<Kind>,
}

impl Kids {
    fn count(&self, kind: Kind) -> usize {
        self.kinds.iter().filter(|&&kid| kid == kind).count()
    }

    fn only(&self, allowed: &[Kind]) -> bool {
        self.kinds.iter().all(|kid| allowed.contains(kid))
    }

    /// A caption after the first kid.
    fn late_caption(&self) -> bool {
        self.kinds.iter().skip(1).any(|&kid| kid == Kind::Caption)
    }

    /// A caption that is neither first nor last.
    fn inner_caption(&self) -> bool {
        let inner = self.kinds.len().saturating_sub(2);
        self.kinds
            .iter()
            .skip(1)
            .take(inner)
            .any(|&kid| kid == Kind::Caption)
    }
}

/// What the walk over all elements collects.
#[derive(Default)]
struct Document {
    last_heading: u32,
    unnumbered: Vec<Place>,
    numbered: Vec<Place>,
    note_ids: HashSet<Vec<u8>>,
    /// For each element, the elements whose `/Ref` names it.
    referred_by: HashMap<ObjectId, Vec<ObjectId>>,
}

impl<'a> Checker<'a> {
    pub(crate) fn place_of(&self, element: &Element<'_>) -> Place {
        Place {
            page: element.page.and_then(|page| self.pages.get(&page)).copied(),
            object: element.id,
        }
    }

    fn references(&self, element: &Element<'a>) -> impl Iterator<Item = ObjectId> + use<'a> {
        element
            .dict
            .get_deref(b"Ref", self.document)
            .and_then(Object::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter_map(|target| target.as_reference().ok())
    }

    pub(crate) fn check_structure(&mut self) {
        let tree = Rc::clone(&self.tree);
        let mut state = Document::default();
        if self.is_ua2() {
            for element in tree.elements() {
                if let Some(id) = element.id {
                    for target in self.references(element) {
                        state.referred_by.entry(target).or_default().push(id);
                    }
                }
            }
            if tree.root().is_some() {
                self.check_top();
            }
        }
        for (index, element) in tree.elements().iter().enumerate() {
            self.check_element(index, element, &mut state);
        }
        if !state.unnumbered.is_empty() && !state.numbered.is_empty() {
            for place in state.unnumbered {
                self.report.add(Rule::HeadingMixed, place);
            }
            for place in state.numbered {
                self.report.add(Rule::HeadingMixedNumbered, place);
            }
        }
    }

    /// PDF/UA-2 wants one Document element at the top.
    fn check_top(&mut self) {
        let tree = Rc::clone(&self.tree);
        let mut top = tree.elements_of(tree.top());
        let first = top.next();
        if first.is_some_and(|element| element.kind() == Some(Kind::Document))
            && top.next().is_none()
        {
            if first.is_some_and(|element| !element.role.pdf_2) {
                self.report.add(Rule::DocumentNamespace, Place::default());
            }
        } else {
            self.report.add(Rule::DocumentElement, Place::default());
            let documents = tree
                .elements_of(tree.top())
                .filter(|element| element.kind() == Some(Kind::Document))
                .count();
            if documents > 1 {
                self.report.add(Rule::Containment, Place::default());
            }
        }
    }

    fn check_element(&mut self, index: usize, element: &Element<'a>, state: &mut Document) {
        let place = self.place_of(element);
        let dict = element.dict;
        if !dict.has(b"P") {
            self.report.add(Rule::ElementParent, place);
        }
        let role = element.role;
        if role.circular {
            self.report.add(Rule::TypeCircular, place);
        } else if role.kind.is_none() {
            self.report.add(Rule::TypeUnmapped, place);
        }
        if role.remapped && !self.is_ua2() {
            self.report.add(Rule::TypeRemapped, place);
        }
        if role.mapped_away {
            self.report.add(Rule::TypeMappedAway, place);
        }
        if role.same_namespace {
            self.report.add(Rule::TypeSameNamespace, place);
        }
        if let Ok(language) = dict.get_deref(b"Lang", self.document) {
            self.check_language(language, place);
        }
        if !self.has_catalog_language && !self.inherited[index].language {
            for (key, rule) in [
                (b"Alt".as_slice(), Rule::AltLanguage),
                (b"ActualText", Rule::ActualTextLanguage),
                (b"E", Rule::ExpansionLanguage),
            ] {
                if dict.has(key) {
                    self.report.add(rule, place);
                }
            }
        }
        if self.is_ua2() {
            for (key, rule) in [
                (b"Alt".as_slice(), Rule::AltPrivateUse),
                (b"ActualText", Rule::ActualTextPrivateUse),
            ] {
                if dict
                    .get_deref(key, self.document)
                    .and_then(Object::as_str)
                    .is_ok_and(has_private_use)
                {
                    self.report.add(rule, place);
                }
            }
        }
        let parent = self.outer_kind(element);
        let kids = Kids {
            kinds: self
                .significant_kids(element)
                .iter()
                .filter_map(|kid| kid.kind())
                .collect(),
        };
        if kids.count(Kind::H) > 1 {
            self.report.add(Rule::HeadingSiblings, place);
        }
        if self.is_ua2() {
            self.check_containment(element, parent, &kids, place);
        }
        if let Some(kind) = element.kind() {
            self.check_nesting(kind, parent, &kids, place);
            self.check_type(kind, element, parent, &kids, place, state);
        }
    }

    /// The type of the closest ancestor that is more than a grouping.
    fn outer_kind(&self, element: &Element<'_>) -> Option<Kind> {
        let mut parent = self.tree.parent(element);
        while let Some(outer) = parent {
            match outer.kind() {
                Some(kind) if kind.is_transparent() => parent = self.tree.parent(outer),
                kind => return kind,
            }
        }
        None
    }

    /// The containment table of ISO/TS 32005.
    fn check_containment(
        &mut self,
        element: &Element<'a>,
        parent: Option<Kind>,
        kids: &Kids,
        place: Place,
    ) {
        if kids.inner_caption() {
            self.report.add(Rule::CaptionPosition, place);
        }
        let Some(kind) = element.kind() else {
            return;
        };
        let misplaced = match parent {
            Some(parent) => !parent.may_hold(kind),
            None => element.parent.is_none() && kind != Kind::Document,
        };
        if misplaced {
            self.report.add(Rule::Containment, place);
        }
        if !kind.may_hold_content() && self.holds_content(element) {
            self.report.add(Rule::Containment, place);
        }
        if kind.may_group() {
            let groups =
                !kids.kinds.iter().any(|kid| kid.is_inline()) && !self.holds_text(element, 0);
            for &kid in &kids.kinds {
                if !groups && !kind.may_hold_as_text(kid) {
                    self.report.add(Rule::Containment, place);
                }
            }
            if groups && kids.count(Kind::Caption) > 1 {
                self.report.add(Rule::Containment, place);
            }
        }
        for once in [Kind::Caption, Kind::H, Kind::Sect, Kind::THead, Kind::TFoot] {
            if kind.holds_one(once) && kids.count(once) > 1 {
                self.report.add(Rule::Containment, place);
            }
        }
    }

    /// Whether page content or an object is a kid of the element or of a
    /// grouping without meaning in it.
    fn holds_text(&self, element: &Element<'_>, depth: usize) -> bool {
        self.holds_content(element)
            || depth < GROUPING_DEPTH_MAX
                && self
                    .tree
                    .elements_of(self.tree.kids(element))
                    .filter(|kid| kid.kind().is_some_and(Kind::is_transparent))
                    .any(|kid| self.holds_text(kid, depth + 1))
    }

    /// Whether page content is a kid of the element or of groupings without
    /// a meaning of their own in it.
    fn holds_plain_content(&self, element: &Element<'_>) -> bool {
        let mut pending = vec![element];
        // Every element of the tree has one parent and comes up once.
        while let Some(next) = pending.pop() {
            if self.holds_content(next) {
                return true;
            }
            let kids = self.tree.elements_of(self.tree.kids(next));
            pending.extend(kids.filter(|kid| kid.kind().is_some_and(Kind::is_transparent)));
        }
        false
    }

    fn holds_content(&self, element: &Element<'_>) -> bool {
        self.tree
            .kids(element)
            .iter()
            .any(|kid| !matches!(kid, Kid::Element(_)))
    }

    /// The rules of PDF/UA-1 on lists, tables and tables of contents.
    fn check_nesting(&mut self, kind: Kind, parent: Option<Kind>, kids: &Kids, place: Place) {
        use Kind as K;
        let mut add = |broken: bool, rule: Rule| {
            if broken {
                self.report.add(rule, place);
            }
        };
        let under = |allowed: &[Kind]| parent.is_some_and(|parent| allowed.contains(&parent));
        match kind {
            K::L => {
                add(!kids.only(&[K::L, K::LI, K::Caption]), Rule::ListKids);
                add(kids.late_caption(), Rule::ListCaption);
            }
            K::LI => {
                add(!under(&[K::L]), Rule::ListItemParent);
                add(!kids.only(&[K::Lbl, K::LBody]), Rule::ListItemKids);
            }
            K::LBody => add(!under(&[K::LI]), Rule::ListBodyParent),
            K::TOC => {
                add(
                    !kids.only(&[K::TOC, K::TOCI, K::Caption]),
                    Rule::ContentsKids,
                );
                add(kids.late_caption(), Rule::ContentsCaption);
            }
            K::TOCI => add(!under(&[K::TOC]), Rule::ContentsParent),
            K::Table => {
                add(
                    !kids.only(&[K::TR, K::THead, K::TBody, K::TFoot, K::Caption]),
                    Rule::TableKids,
                );
                add(kids.count(K::Caption) > 1, Rule::TableCaptions);
                add(kids.inner_caption(), Rule::TableCaptionPosition);
                add(kids.count(K::THead) > 1, Rule::TableHeads);
                add(kids.count(K::TFoot) > 1, Rule::TableFeet);
                let no_body = kids.count(K::TBody) == 0;
                add(
                    kids.count(K::TFoot) > 0 && no_body,
                    Rule::TableFootWithoutBody,
                );
                add(
                    kids.count(K::THead) > 0 && no_body,
                    Rule::TableHeadWithoutBody,
                );
            }
            K::TR => {
                add(
                    !under(&[K::Table, K::THead, K::TBody, K::TFoot]),
                    Rule::RowParent,
                );
                add(!kids.only(&[K::TH, K::TD]), Rule::RowKids);
            }
            K::THead => {
                add(!under(&[K::Table]), Rule::HeadParent);
                add(!kids.only(&[K::TR]), Rule::HeadKids);
            }
            K::TBody => {
                add(!under(&[K::Table]), Rule::BodyParent);
                add(!kids.only(&[K::TR]), Rule::BodyKids);
            }
            K::TFoot => {
                add(!under(&[K::Table]), Rule::FootParent);
                add(!kids.only(&[K::TR]), Rule::FootKids);
            }
            K::TH => add(!under(&[K::TR]), Rule::HeaderCellParent),
            K::TD => add(!under(&[K::TR]), Rule::DataCellParent),
            _ => {}
        }
    }

    fn has_text(&self, element: &Element<'_>, key: &[u8]) -> bool {
        element
            .dict
            .get_deref(key, self.document)
            .and_then(Object::as_str)
            .is_ok_and(|text| !is_empty_text(text))
    }

    /// Rules on single types.
    fn check_type(
        &mut self,
        kind: Kind,
        element: &Element<'a>,
        parent: Option<Kind>,
        kids: &Kids,
        place: Place,
        state: &mut Document,
    ) {
        let described = || {
            element.dict.has(b"ActualText")
                || if self.is_ua2() {
                    element.dict.has(b"Alt")
                } else {
                    self.has_text(element, b"Alt")
                }
        };
        match kind {
            Kind::Figure => {
                if !described() {
                    self.report.add(Rule::FigureAlt, place);
                }
            }
            Kind::Formula => {
                if !described() {
                    self.report.add(Rule::FormulaAlt, place);
                }
            }
            Kind::Math => {
                if !matches!(parent, Some(Kind::Formula | Kind::Math)) {
                    self.report.add(Rule::MathParent, place);
                }
            }
            Kind::H => {
                state.unnumbered.push(place);
                self.report.add(Rule::HeadingUnnumbered, place);
            }
            Kind::Heading => {
                let level = element.role.level;
                if level > state.last_heading + 1 {
                    self.report.add(Rule::HeadingSkipped, place);
                }
                state.last_heading = level;
                state.numbered.push(place);
            }
            Kind::Note => {
                self.report.add(Rule::NoteType, place);
                match element
                    .dict
                    .get_deref(b"ID", self.document)
                    .and_then(Object::as_str)
                {
                    Ok(id) if !id.is_empty() => {
                        if !state.note_ids.insert(id.to_vec()) {
                            self.report.add(Rule::NoteIdRepeated, place);
                        }
                    }
                    _ => self.report.add(Rule::NoteId, place),
                }
            }
            Kind::FENote => self.check_footnote(element, place, state),
            Kind::TOCI => {
                let refers = |element: &Element<'_>| element.dict.has(b"Ref");
                let mut stack: Vec<&Element<'_>> = vec![element];
                let mut found = false;
                while let Some(next) = stack.pop() {
                    if refers(next) {
                        found = true;
                        break;
                    }
                    stack.extend(
                        self.tree
                            .elements_of(self.tree.kids(next))
                            .filter(|kid| kid.kind() != Some(Kind::TOC)),
                    );
                }
                if !found {
                    self.report.add(Rule::ContentsItemReference, place);
                }
            }
            Kind::L => {
                let labels = self
                    .tree
                    .elements_of(self.tree.kids(element))
                    .filter(|item| item.kind() == Some(Kind::LI))
                    .any(|item| {
                        self.tree
                            .elements_of(self.tree.kids(item))
                            .any(|kid| kid.kind() == Some(Kind::Lbl))
                    });
                let numbered = self
                    .tree
                    .attribute(element, b"List", b"ListNumbering")
                    .and_then(|value| value.as_name().ok())
                    .is_some_and(|value| value != b"None");
                if labels && !numbered {
                    self.report.add(Rule::ListNumbering, place);
                }
            }
            Kind::LI => {
                if self.holds_plain_content(element) {
                    self.report.add(Rule::ListItemContent, place);
                }
            }
            Kind::Ruby => {
                let parts = kids.kinds.as_slice();
                if parts != [Kind::RB, Kind::RT]
                    && parts != [Kind::RB, Kind::RP, Kind::RT, Kind::RP]
                {
                    self.report.add(Rule::RubyParts, place);
                }
            }
            Kind::Warichu => {
                if kids.kinds != [Kind::WP, Kind::WT, Kind::WP] {
                    self.report.add(Rule::WarichuParts, place);
                }
            }
            Kind::Form => self.check_form_element(element, place),
            Kind::Table => self.check_table(element),
            _ => {}
        }
    }

    fn check_footnote(&mut self, element: &Element<'a>, place: Place, state: &Document) {
        let answers: HashSet<ObjectId> = self.references(element).collect();
        let asks: HashSet<ObjectId> = element
            .id
            .and_then(|id| state.referred_by.get(&id))
            .map(|ids| ids.iter().copied().collect())
            .unwrap_or_default();
        if asks.difference(&answers).next().is_some() {
            self.report.add(Rule::NoteReferenceUnanswered, place);
        }
        if answers.difference(&asks).next().is_some() {
            self.report.add(Rule::NoteReferenceMissing, place);
        }
        let kind = self
            .tree
            .attribute(element, b"FENote", b"NoteType")
            .and_then(|value| value.as_name().ok());
        if kind.is_some_and(|kind| !matches!(kind, b"Footnote" | b"Endnote" | b"None")) {
            self.report.add(Rule::NoteTypeAttribute, place);
        }
    }

    fn check_form_element(&mut self, element: &Element<'a>, place: Place) {
        let kids = self.tree.kids(element);
        let widgets = kids
            .iter()
            .filter(|kid| {
                matches!(kid, Kid::Object { object, .. }
                if self.document.get_dictionary(*object).is_ok_and(|dict| {
                    dict.get_deref(b"Subtype", self.document)
                        .and_then(Object::as_name)
                        .is_ok_and(|kind| kind == b"Widget")
                }))
            })
            .count();
        let alone = widgets == 1 && kids.len() == 1;
        let has_role = self
            .tree
            .attribute(element, b"PrintField", b"Role")
            .is_some();
        if !alone && !has_role {
            self.report.add(Rule::FormElementKids, place);
        }
        if widgets > 1 {
            self.report.add(Rule::FormElementWidgets, place);
        }
    }
}
