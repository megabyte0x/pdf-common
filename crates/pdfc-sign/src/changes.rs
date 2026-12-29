//! What was changed in a file after it was signed.
//!
//! A signature covers one revision of a file. Anything saved after it is
//! outside the signature, and may be harmless (a second signature, a
//! timestamp, validation data) or may change what a reader sees. This
//! module compares the signed revision with the final file, object by
//! object, and names the widest kind of change it finds, in the terms of
//! the permissions of a certification signature (ISO 32000-2 §12.8.2.2).
//!
//! The comparison is conservative: a change that it cannot attribute to
//! one of the harmless kinds counts as [`LaterChanges::Other`]. Changes to
//! the tag tree that go with a new signature field are among them.

use std::collections::HashSet;

use pdfc_core::{Dictionary, Document, Object, ObjectId};

/// Most objects followed while attributing changes.
const WALK_MAX: usize = 1_000_000;

/// The widest kind of change made after a signature, from harmless to not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum LaterChanges {
    /// No object differs.
    None,
    /// Only what keeps signatures verifiable: the document security
    /// store, document timestamps, the extensions dictionary. Allowed
    /// after every signature.
    ValidationData,
    /// Also form fields filled in and further signatures (with their
    /// appearance), and the modification date. Allowed after a
    /// certification with permission 2 or 3.
    FormFillingAndSigning,
    /// Also annotations added, changed or removed. Allowed after a
    /// certification with permission 3.
    Annotations,
    /// Something else: page content, resources, pages, or a change this
    /// module cannot attribute. Never allowed after a certification.
    Other,
}

impl LaterChanges {
    /// Whether a certification signature with the given permission (1, 2
    /// or 3) allows changes of this kind.
    #[must_use]
    pub fn allowed_by(self, permission: u8) -> bool {
        match permission {
            1 => self <= Self::ValidationData,
            2 => self <= Self::FormFillingAndSigning,
            3 => self <= Self::Annotations,
            _ => false,
        }
    }
}

/// Compares `signed` (the revision a signature covers) with `current` (the
/// whole file) and names the widest kind of change.
#[must_use]
pub fn later_changes(signed: &Document<'_>, current: &Document<'_>) -> LaterChanges {
    let mut analysis = Analysis {
        signed,
        current,
        changed: HashSet::new(),
        explained: HashSet::new(),
        level: LaterChanges::None,
        steps: 0,
    };
    analysis.run()
}

struct Analysis<'d, 'a, 'b> {
    signed: &'d Document<'a>,
    current: &'d Document<'b>,
    /// Objects that are new or differ.
    changed: HashSet<ObjectId>,
    /// Changed objects attributed to a harmless kind.
    explained: HashSet<ObjectId>,
    level: LaterChanges,
    steps: usize,
}

/// Cross-reference streams and object streams are how a file is stored,
/// not what it says.
fn is_container(object: &Object<'_>) -> bool {
    object
        .as_stream()
        .is_ok_and(|stream| stream.dict.has_type(b"XRef") || stream.dict.has_type(b"ObjStm"))
}

/// Whether two objects say the same, compared without their lifetimes.
fn same(a: &Object<'_>, b: &Object<'_>) -> bool {
    match (a, b) {
        (Object::Null, Object::Null) => true,
        (Object::Boolean(a), Object::Boolean(b)) => a == b,
        (Object::Integer(a), Object::Integer(b)) => a == b,
        (Object::Real(a), Object::Real(b)) => a.to_bits() == b.to_bits(),
        (Object::String(a, _), Object::String(b, _)) | (Object::Name(a), Object::Name(b)) => a == b,
        (Object::Reference(a), Object::Reference(b)) => a == b,
        (Object::Array(a), Object::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
        }
        (Object::Dictionary(a), Object::Dictionary(b)) => same_dict(a, b, &[]),
        (Object::Stream(a), Object::Stream(b)) => {
            same_dict(&a.dict, &b.dict, &[]) && a.content == b.content
        }
        _ => false,
    }
}

/// Whether two dictionaries say the same, the keys in `except` aside.
fn same_dict(a: &Dictionary<'_>, b: &Dictionary<'_>, except: &[&[u8]]) -> bool {
    let relevant =
        |dict: &Dictionary<'_>| dict.iter().filter(|(key, _)| !except.contains(key)).count();
    relevant(a) == relevant(b)
        && a.iter()
            .filter(|(key, _)| !except.contains(key))
            .all(|(key, value)| b.get_optional(key).is_some_and(|other| same(value, other)))
}

/// The items of the array under `key`, resolved through one reference.
fn items<'d, 'x>(
    document: &'d Document<'x>,
    dict: &'d Dictionary<'x>,
    key: &[u8],
) -> Vec<&'d Object<'x>> {
    dict.get_optional(key)
        .map(|list| document.dereference(list))
        .and_then(|list| list.as_array().ok())
        .map(|list| list.iter().collect())
        .unwrap_or_default()
}

impl<'d, 'a, 'b> Analysis<'d, 'a, 'b> {
    fn raise(&mut self, level: LaterChanges) {
        self.level = self.level.max(level);
    }

    fn run(&mut self) -> LaterChanges {
        for (id, object) in &self.current.objects {
            if is_container(object) {
                continue;
            }
            if !self
                .signed
                .objects
                .get(id)
                .is_some_and(|before| same(before, object))
            {
                self.changed.insert(*id);
            }
        }
        // An object that the signed revision had and the file no longer
        // has was deleted: not a harmless kind of change.
        let deleted =
            self.signed.objects.iter().any(|(id, object)| {
                !is_container(object) && !self.current.objects.contains_key(id)
            });
        if deleted {
            return LaterChanges::Other;
        }
        if self.changed.is_empty() {
            return LaterChanges::None;
        }
        self.catalog();
        self.info();
        if self.changed.iter().any(|id| !self.explained.contains(id)) {
            self.raise(LaterChanges::Other);
        }
        self.level
    }

    fn before(&self, object: &'d Object<'a>) -> &'d Object<'a> {
        let signed: &'d Document<'a> = self.signed;
        signed.dereference(object)
    }

    fn after(&self, object: &'d Object<'b>) -> &'d Object<'b> {
        let current: &'d Document<'b> = self.current;
        current.dereference(object)
    }

    /// Marks a changed object as attributed, if it is one.
    fn explain(&mut self, object: &Object<'_>) {
        if let Object::Reference(id) = object
            && self.changed.contains(id)
        {
            self.explained.insert(*id);
        }
    }

    /// Attributes every changed object reachable from `root` in the
    /// current file, not following the keys in `stop` (the links that lead
    /// back into the document: a page, a parent).
    fn explain_reachable(&mut self, root: &'d Object<'b>, stop: &[&[u8]]) {
        let mut stack = vec![root];
        while let Some(object) = stack.pop() {
            self.steps += 1;
            if self.steps > WALK_MAX {
                self.raise(LaterChanges::Other);
                return;
            }
            let target = match object {
                Object::Reference(id) => {
                    // Objects the signed revision has unchanged are part
                    // of the document, not of the addition.
                    if !self.changed.contains(id) || !self.explained.insert(*id) {
                        continue;
                    }
                    self.after(object)
                }
                other => other,
            };
            match target {
                Object::Array(items) => stack.extend(items.iter()),
                Object::Dictionary(dict) => {
                    stack.extend(
                        dict.iter()
                            .filter(|(key, _)| !stop.contains(key))
                            .map(|(_, value)| value),
                    );
                }
                Object::Stream(stream) => {
                    stack.extend(
                        stream
                            .dict
                            .iter()
                            .filter(|(key, _)| !stop.contains(key))
                            .map(|(_, value)| value),
                    );
                }
                _ => {}
            }
        }
    }

    fn catalog(&mut self) {
        let (signed, current): (&'d Document<'a>, &'d Document<'b>) = (self.signed, self.current);
        let (Some(before_ref), Some(after_ref)) = (
            signed.trailer.get_optional(b"Root"),
            current.trailer.get_optional(b"Root"),
        ) else {
            self.raise(LaterChanges::Other);
            return;
        };
        if !same(before_ref, after_ref) {
            // A different catalog object altogether.
            self.raise(LaterChanges::Other);
            return;
        }
        let (Ok(before), Ok(after)) = (
            self.before(before_ref).as_dict(),
            self.after(after_ref).as_dict(),
        ) else {
            self.raise(LaterChanges::Other);
            return;
        };
        // The entries that signing, timestamping and validation data
        // touch. Anything else in the catalog must be as it was.
        let touched: [&[u8]; 6] = [
            b"DSS",
            b"Extensions",
            b"Version",
            b"AcroForm",
            b"Perms",
            b"Metadata",
        ];
        if !same_dict(before, after, &touched) {
            self.raise(LaterChanges::Other);
            return;
        }
        self.explain(after_ref);

        for key in [&b"DSS"[..], b"Extensions"] {
            let (was, is) = (before.get_optional(key), after.get_optional(key));
            let differs = match (was, is) {
                (Some(was), Some(is)) => !same(was, is) || self.is_changed(is),
                (None, None) => false,
                _ => true,
            };
            if differs {
                self.raise(LaterChanges::ValidationData);
            }
            if let Some(is) = is {
                self.explain_reachable(is, &[]);
            }
        }
        if let (was, Some(is)) = (
            before.get_optional(b"Version"),
            after.get_optional(b"Version"),
        ) && !was.is_some_and(|was| same(was, is))
        {
            self.raise(LaterChanges::ValidationData);
        }
        if let Some(is) = after.get_optional(b"Metadata") {
            let was = before.get_optional(b"Metadata");
            if !was.is_some_and(|was| same(was, is)) || self.is_changed(is) {
                // Signing programs update the modification date in XMP.
                self.raise(LaterChanges::FormFillingAndSigning);
                self.explain(is);
            }
        }
        if let Some(is) = after.get_optional(b"Perms") {
            let was = before.get_optional(b"Perms");
            if !was.is_some_and(|was| same(was, is)) || self.is_changed(is) {
                // The permissions dictionary points at a certification
                // signature, which the form analysis attributes.
                self.raise(LaterChanges::FormFillingAndSigning);
                self.explain(is);
            }
        }
        self.form(
            before.get_optional(b"AcroForm"),
            after.get_optional(b"AcroForm"),
        );
        self.pages();
    }

    /// The object of the signed revision with the number that `object`
    /// refers to.
    fn signed_twin(&self, object: &Object<'_>) -> Option<&'d Object<'a>> {
        let signed: &'d Document<'a> = self.signed;
        match object {
            Object::Reference(id) => signed.objects.get(id),
            _ => None,
        }
    }

    fn is_changed(&self, object: &Object<'_>) -> bool {
        matches!(object, Object::Reference(id) if self.changed.contains(id))
    }

    fn form(&mut self, before: Option<&'d Object<'a>>, after: Option<&'d Object<'b>>) {
        let Some(after_ref) = after else {
            if before.is_some() {
                self.raise(LaterChanges::Other);
            }
            return;
        };
        let Ok(after) = self.after(after_ref).as_dict() else {
            self.raise(LaterChanges::Other);
            return;
        };
        let before = match before.map(|form| self.before(form).as_dict()) {
            Some(Ok(form)) => Some(form),
            Some(Err(_)) => {
                self.raise(LaterChanges::Other);
                return;
            }
            None => None,
        };
        let empty = Dictionary::new();
        let before_or_empty = before.unwrap_or(&empty);
        // The first signature adds the form itself, with its signature
        // flags and default resources.
        let touched: [&[u8]; 4] = [b"Fields", b"SigFlags", b"DR", b"DA"];
        if !same_dict(before_or_empty, after, &touched) {
            self.raise(LaterChanges::Other);
            return;
        }
        self.explain(after_ref);
        for key in [&b"DR"[..], b"DA"] {
            if let Some(is) = after.get_optional(key) {
                let was = before.and_then(|before| before.get_optional(key));
                if !was.is_some_and(|was| same(was, is)) || self.is_changed(is) {
                    self.raise(LaterChanges::FormFillingAndSigning);
                    self.explain_reachable(is, &[]);
                }
            }
        }
        if let Some(fields) = after.get_optional(b"Fields") {
            self.explain(fields);
        }
        let before_fields = before
            .map(|before| items(self.signed, before, b"Fields"))
            .unwrap_or_default();
        let after_fields = items(self.current, after, b"Fields");
        // Fields may be added, not removed or reordered.
        if before_fields.len() > after_fields.len()
            || !before_fields
                .iter()
                .zip(&after_fields)
                .all(|(was, is)| same(was, is))
        {
            self.raise(LaterChanges::Other);
            return;
        }
        for (index, field) in after_fields.iter().enumerate() {
            self.field(field, index >= before_fields.len(), 0);
        }
    }

    /// Attributes the changes of one field (and its kids): a new signature
    /// field, or a value filled into a field that existed.
    fn field(&mut self, field: &'d Object<'b>, is_new: bool, depth: usize) {
        self.steps += 1;
        if depth > 64 || self.steps > WALK_MAX {
            self.raise(LaterChanges::Other);
            return;
        }
        let Ok(after) = self.after(field).as_dict() else {
            self.raise(LaterChanges::Other);
            return;
        };
        // The links back into the document are not part of the field.
        let stop: [&[u8]; 3] = [b"P", b"Parent", b"Kids"];
        if is_new {
            let kind = after
                .get_optional(b"FT")
                .map(|kind| self.after(kind))
                .and_then(|kind| kind.as_name().ok());
            if kind != Some(b"Sig") {
                // A new field that is not a signature changes the form.
                self.raise(LaterChanges::Other);
                return;
            }
            let value = after
                .get_optional(b"V")
                .map(|value| self.after(value))
                .and_then(|value| value.as_dict().ok());
            let is_timestamp = value.is_some_and(|value| {
                value.has_type(b"DocTimeStamp")
                    || value
                        .get_optional(b"SubFilter")
                        .and_then(|name| name.as_name().ok())
                        .is_some_and(|name| name == b"ETSI.RFC3161")
            });
            self.raise(if is_timestamp {
                LaterChanges::ValidationData
            } else {
                LaterChanges::FormFillingAndSigning
            });
            self.explain_reachable(field, &stop);
        } else if self.is_changed(field) {
            let before = self
                .signed_twin(field)
                .and_then(|before| before.as_dict().ok());
            // Filling in: the value, its appearance and the date change.
            let touched: [&[u8]; 5] = [b"V", b"AP", b"AS", b"M", b"Kids"];
            if !before.is_some_and(|before| same_dict(before, after, &touched)) {
                self.raise(LaterChanges::Other);
                return;
            }
            self.raise(LaterChanges::FormFillingAndSigning);
            self.explain(field);
            for key in [&b"V"[..], b"AP"] {
                if let Some(value) = after.get_optional(key) {
                    self.explain_reachable(value, &stop);
                }
            }
        }
        if let Some(kids) = after
            .get_optional(b"Kids")
            .map(|kids| self.after(kids))
            .and_then(|kids| kids.as_array().ok())
        {
            let before_kids: Vec<&Object<'a>> = self
                .signed_twin(field)
                .and_then(|before| before.as_dict().ok())
                .map(|before| items(self.signed, before, b"Kids"))
                .unwrap_or_default();
            for kid in kids {
                let existed = before_kids.iter().any(|was| same(was, kid));
                self.field(kid, is_new || !existed, depth + 1);
            }
        }
    }

    /// Attributes changes to pages: only their annotation lists may
    /// differ.
    fn pages(&mut self) {
        let (signed, current): (&'d Document<'a>, &'d Document<'b>) = (self.signed, self.current);
        for page in current.page_ids() {
            let list_changed = current
                .get_dictionary(page)
                .ok()
                .and_then(|dict| dict.get_optional(b"Annots"))
                .is_some_and(|annots| self.is_changed(annots));
            if !self.changed.contains(&page) && !list_changed {
                continue;
            }
            let (Ok(after), Ok(before)) =
                (current.get_dictionary(page), signed.get_dictionary(page))
            else {
                // A page that the signed revision did not have.
                self.raise(LaterChanges::Other);
                continue;
            };
            if !same_dict(before, after, &[b"Annots"]) {
                self.raise(LaterChanges::Other);
                continue;
            }
            self.explained.insert(page);
            if let Some(annots) = after.get_optional(b"Annots") {
                self.explain(annots);
            }
            let (before_annots, after_annots) = (
                items(signed, before, b"Annots"),
                items(current, after, b"Annots"),
            );
            if before_annots
                .iter()
                .any(|was| !after_annots.iter().any(|is| same(was, is)))
            {
                // An annotation was taken off the page.
                self.raise(LaterChanges::Annotations);
            }
            for annotation in after_annots {
                let existed = before_annots.iter().any(|was| same(was, annotation));
                if existed && !self.is_changed(annotation) {
                    continue;
                }
                let is_widget = current
                    .dereference(annotation)
                    .as_dict()
                    .ok()
                    .and_then(|dict| dict.get_optional(b"Subtype"))
                    .and_then(|subtype| subtype.as_name().ok())
                    .is_some_and(|subtype| subtype == b"Widget");
                let attributed =
                    matches!(annotation, Object::Reference(id) if self.explained.contains(id));
                if is_widget && attributed {
                    // The widget of a field that the form analysis
                    // attributed already.
                    continue;
                }
                if is_widget {
                    // A widget that belongs to no attributed field.
                    self.raise(LaterChanges::Other);
                    continue;
                }
                self.raise(LaterChanges::Annotations);
                self.explain_reachable(annotation, &[b"P", b"Parent"]);
            }
        }
    }

    /// The information dictionary: the modification date changes with
    /// every save.
    fn info(&mut self) {
        let (signed, current): (&'d Document<'a>, &'d Document<'b>) = (self.signed, self.current);
        let (Some(after_ref), before_ref) = (
            current.trailer.get_optional(b"Info"),
            signed.trailer.get_optional(b"Info"),
        ) else {
            return;
        };
        if !self.is_changed(after_ref) && before_ref.is_some_and(|before| same(before, after_ref)) {
            return;
        }
        let (Ok(after), before) = (
            self.after(after_ref).as_dict(),
            before_ref.and_then(|before| self.before(before).as_dict().ok()),
        ) else {
            self.raise(LaterChanges::Other);
            return;
        };
        let empty = Dictionary::new();
        if same_dict(before.unwrap_or(&empty), after, &[b"ModDate", b"Producer"]) {
            self.raise(LaterChanges::FormFillingAndSigning);
            self.explain(after_ref);
        } else {
            self.raise(LaterChanges::Other);
        }
    }
}
