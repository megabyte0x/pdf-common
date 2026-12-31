//! Document-level data carried through a merge: bookmarks, named
//! destinations, interactive forms, name trees (attachments, document
//! scripts and the rest of `/Names`), layers, output intents, associated
//! files, the base address of relative links, and page labels.
//!
//! `SourceLevel` reads these from the catalog of one input.
//! `LevelOutput` combines several of them into the catalog of the merged
//! document. Where two inputs use the same name for different things, the
//! later input's name is changed and every use of it in that input is
//! changed with it, so that nothing of one input starts pointing into
//! another:
//!
//! - named destinations, with the `/Dest` entries and `GoTo` actions that
//!   use them. The output has one store for them, the `/Names /Dests`
//!   tree: some viewers stop looking once they find a PDF 1.1 `/Dests`
//!   dictionary, so the entries of such dictionaries move into the tree
//!   and the name objects that select them become strings;
//! - top-level form field names (`/T`), with the actions and scripts that
//!   look fields up by name (see [`crate::field_scripts`]);
//! - form fonts in `/DR`, with the default appearance strings (`/DA`) that
//!   select them;
//! - keys of the other name trees.
//!
//! A destination name that an input uses but never defines stays
//! undefined: no other input may define it.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use pdfc_core::{Dictionary, Document, Object, ObjectId, StringFormat};

use crate::field_scripts::{FieldScripts, ScriptFacts};
use crate::merge::MergeNoteKind;
use crate::nametree::{read_name_tree, read_number_tree};
use crate::text::{decode_text, encode_text};

/// Most bookmarks counted in one merge input.
pub const MERGE_OUTLINE_ITEMS_MAX: usize = 1 << 18;
/// Most top-level form fields carried from one merge input.
pub const MERGE_FORM_FIELDS_MAX: usize = 1 << 18;
/// Most layers (optional content groups) carried from one merge input.
pub const MERGE_LAYERS_MAX: usize = 1 << 16;
/// Entries or kids stored in one node of a name tree that is written.
const NAME_TREE_NODE_ENTRIES: usize = 64;

/// Index of destinations named by strings (the `/Names /Dests` tree).
const TREE: usize = 0;
/// Index of destinations named by name objects (the `/Dests` dictionary).
const DICT: usize = 1;

/// Catalog entries that make an input take the document-level path.
const DOCUMENT_LEVEL_KEYS: [&[u8]; 14] = [
    b"Outlines",
    b"Names",
    b"Dests",
    b"AcroForm",
    b"OCProperties",
    b"OutputIntents",
    b"AF",
    b"URI",
    b"PageLabels",
    b"StructTreeRoot",
    b"OpenAction",
    b"AA",
    b"Threads",
    b"Collection",
];
/// What a document does when it opens, and at other events. A merge keeps
/// these of its first input.
const EVENT_KEYS: [&str; 2] = ["OpenAction", "AA"];

/// `true` when the catalog of `document` holds anything this module (or
/// the tag merger) carries.
pub(crate) fn has_document_level(document: &Document<'_>) -> bool {
    document.catalog().is_ok_and(|catalog| {
        DOCUMENT_LEVEL_KEYS.iter().any(|key| {
            catalog
                .get_optional(key)
                .is_some_and(|value| !value.is_null())
        })
    })
}

/// The base address of relative links that the catalog of `document`
/// declares.
pub(crate) fn base_of(document: &Document<'_>) -> Option<Vec<u8>> {
    document
        .catalog()
        .ok()?
        .get_deref(b"URI", document)
        .and_then(Object::as_dict)
        .and_then(|uri| uri.get_deref(b"Base", document)?.as_str())
        .ok()
        .filter(|base| !base.is_empty())
        .map(<[u8]>::to_vec)
}

pub(crate) type Entries<'a> = Vec<(Vec<u8>, Object<'a>)>;

/// Bookmarks of one input.
#[derive(Debug, Default)]
struct SourceOutline {
    /// The outline dictionary, when it is an indirect object.
    root: Option<ObjectId>,
    /// Top-level items in order.
    top: Vec<ObjectId>,
    /// Items shown when the document opens.
    visible: i64,
}

/// The interactive form of one input.
#[derive(Debug, Default)]
struct SourceForm<'a> {
    /// Top-level fields with their partial names.
    fields: Vec<(ObjectId, Option<Vec<u8>>)>,
    need_appearances: bool,
    calculation: Vec<Object<'a>>,
    /// `/DR` categories that are dictionaries, such as `/Font`.
    resources: Vec<(Vec<u8>, Entries<'a>)>,
    /// `/DR` entries that are not dictionaries, such as `/ProcSet`.
    other_resources: Entries<'a>,
    appearance: Option<Vec<u8>>,
    quadding: Option<i64>,
    xfa: bool,
}

/// The layers of one input.
#[derive(Debug, Default)]
pub(crate) struct SourceLayers<'a> {
    pub(crate) groups: Vec<Object<'a>>,
    pub(crate) order: Vec<Object<'a>>,
    pub(crate) off: Vec<Object<'a>>,
    pub(crate) usage: Vec<Object<'a>>,
    pub(crate) locked: Vec<Object<'a>>,
    pub(crate) radio: Vec<Object<'a>>,
    intents: Vec<Vec<u8>>,
    list_mode: Option<Object<'a>>,
    /// Alternate configurations, as dictionaries.
    configs: Vec<Object<'a>>,
}

/// The document-level data of one merge input.
#[derive(Debug, Default)]
pub(crate) struct SourceLevel<'a> {
    outline: Option<SourceOutline>,
    /// Named destinations: [`TREE`] entries, then [`DICT`] entries.
    destinations: [Entries<'a>; 2],
    /// The other name trees of `/Names`, by key.
    trees: Vec<(Vec<u8>, Entries<'a>)>,
    form: Option<SourceForm<'a>>,
    layers: Option<SourceLayers<'a>>,
    /// Output intents with their subtype.
    intents: Vec<(Option<Vec<u8>>, Object<'a>)>,
    associated: Vec<Object<'a>>,
    base: Option<Vec<u8>>,
    labels: Vec<(i64, Object<'a>)>,
    /// The values of [`EVENT_KEYS`].
    events: Vec<(&'static str, Object<'a>)>,
    /// Article threads.
    threads: Vec<Object<'a>>,
    /// The collection dictionary.
    pub(crate) collection: Option<Dictionary<'a>>,
}

/// Destination names that copied objects of one input use.
#[derive(Debug, Default)]
pub(crate) struct NamedUses {
    /// Ordered, so that the names given to them do not depend on the
    /// order of a hash set.
    names: [BTreeSet<Vec<u8>>; 2],
    /// Indirect objects that are a destination name by themselves.
    indirect: HashMap<ObjectId, usize>,
    fields: FieldUses,
}

/// Where the objects of one input use form fields by name.
#[derive(Debug, Default)]
struct FieldUses {
    /// What the scripts define and use.
    scripts: ScriptFacts,
    /// Indirect scripts.
    script_ids: HashSet<ObjectId>,
    /// Indirect names of fields, and arrays of them.
    name_ids: HashSet<ObjectId>,
    /// Some script or action may use a name.
    any: bool,
}

impl FieldUses {
    /// Notes a script, the value of `/JS`. `lasting` as for
    /// [`collect_named_uses`].
    fn note_script(&mut self, document: &Document<'_>, value: &Object<'_>, lasting: bool) {
        self.any = true;
        if let Object::Reference(id) = value
            && !self.script_ids.insert(*id)
        {
            return;
        }
        self.scripts.add(document.dereference(value), lasting);
    }

    /// Notes the names of fields that `value` holds: a string, or an array
    /// with strings and references.
    fn note_names(&mut self, document: &Document<'_>, value: &Object<'_>) {
        self.any = true;
        if let Object::Reference(id) = value {
            self.name_ids.insert(*id);
        }
        if let Object::Array(items) = document.dereference(value) {
            let indirect = items.iter().filter_map(|item| item.as_reference().ok());
            let is_name =
                |id: &ObjectId| matches!(document.objects.get(id), Some(Object::String(..)));
            self.name_ids.extend(indirect.filter(is_name));
        }
    }
}

/// The entry that names form fields in an action of type `action`. A lock
/// or a permission of a signature has `/Fields` too, beside an `/Action`
/// that says how to read them.
fn names_entry(action: &[u8]) -> Option<&'static str> {
    match action {
        b"SubmitForm" | b"ResetForm" => Some("Fields"),
        b"Hide" => Some("T"),
        _ => None,
    }
}

impl NamedUses {
    fn note(&mut self, document: &Document<'_>, destination: &Object<'_>) {
        let (value, id) = match destination {
            Object::Reference(id) => (document.dereference(destination), Some(*id)),
            other => (other, None),
        };
        let (kind, name) = match value {
            Object::String(name, _) => (TREE, name),
            Object::Name(name) => (DICT, name),
            _ => return,
        };
        if !self.names[kind].contains(name.as_slice()) {
            self.names[kind].insert(name.clone());
        }
        if let Some(id) = id {
            self.indirect.insert(id, kind);
        }
    }
}

#[allow(clippy::trivially_copy_pass_by_ref)] // The shape `Iterator::filter` calls.
fn is_container(value: &&Object<'_>) -> bool {
    matches!(
        value,
        Object::Array(_) | Object::Dictionary(_) | Object::Stream(_)
    )
}

fn is_goto(document: &Document<'_>, dict: &Dictionary<'_>) -> bool {
    dict.get_optional(b"S")
        .and_then(|kind| document.dereference(kind).as_name().ok())
        == Some(b"GoTo".as_slice())
}

/// Records the names used inside `object`: of destinations, in `/Dest`
/// entries and the `/D` of `GoTo` actions, and of form fields, in actions
/// and scripts. `lasting` says that the scripts are the document's own,
/// which run when it is opened. `pending` is scratch space for the walk and
/// is left empty.
pub(crate) fn collect_named_uses<'o, 'a: 'o>(
    document: &Document<'_>,
    object: &'o Object<'a>,
    uses: &mut NamedUses,
    lasting: bool,
    pending: &mut Vec<&'o Object<'a>>,
) {
    assert_eq!(pending.len(), 0);
    pending.push(object);
    // Every node is pushed at most once, so the loop runs at most once per
    // node of `object`.
    while let Some(node) = pending.pop() {
        let dict = match node {
            Object::Array(items) => {
                pending.extend(items.iter().filter(is_container));
                continue;
            }
            Object::Dictionary(dict) => dict,
            Object::Stream(stream) => &stream.dict,
            _ => continue,
        };
        let mut names = None;
        for (key, value) in dict.iter() {
            match key {
                b"Dest" => uses.note(document, value),
                b"D" if is_goto(document, dict) => uses.note(document, value),
                b"JS" => uses.fields.note_script(document, value, lasting),
                b"S" => names = names.or(names_entry(value.as_name().unwrap_or_default())),
                b"Action" => names = names.or(Some("Fields")),
                _ => {}
            }
            pending.extend(Some(value).filter(is_container));
        }
        if let Some(names) = names.and_then(|key| dict.get_optional(key.as_bytes())) {
            uses.fields.note_names(document, names);
        }
    }
}

/// The items of an array entry of `dict`, directly or through a reference.
fn array_of<'a>(document: &Document<'a>, dict: &Dictionary<'a>, key: &[u8]) -> Vec<Object<'a>> {
    dict.get_deref(key, document)
        .and_then(Object::as_array)
        .cloned()
        .unwrap_or_default()
}

impl<'a> SourceLevel<'a> {
    /// Reads the document-level data of `document`. Malformed parts are
    /// left out; nothing here fails.
    pub(crate) fn read(document: &Document<'a>) -> Self {
        let Ok(catalog) = document.catalog() else {
            return Self::default();
        };
        let mut level = Self {
            outline: read_outline(document, catalog),
            form: read_form(document, catalog),
            layers: read_layers(document, catalog),
            associated: array_of(document, catalog, b"AF"),
            threads: array_of(document, catalog, b"Threads"),
            collection: catalog
                .get_deref(b"Collection", document)
                .and_then(Object::as_dict)
                .ok()
                .cloned(),
            ..Self::default()
        };
        if let Ok(names) = catalog
            .get_deref(b"Names", document)
            .and_then(Object::as_dict)
        {
            for (key, tree) in names.iter() {
                let entries = read_name_tree(document, tree);
                if entries.is_empty() {
                    continue;
                }
                if key == b"Dests" {
                    level.destinations[TREE] = entries;
                } else {
                    level.trees.push((key.to_vec(), entries));
                }
            }
        }
        if let Ok(dests) = catalog
            .get_deref(b"Dests", document)
            .and_then(Object::as_dict)
        {
            let entries = dests
                .iter()
                .map(|(name, value)| (name.to_vec(), value.clone()));
            level.destinations[DICT] = entries.collect();
        }
        for intent in array_of(document, catalog, b"OutputIntents") {
            let subtype = document
                .dereference(&intent)
                .as_dict()
                .and_then(|dict| dict.get_deref(b"S", document)?.as_name())
                .ok()
                .map(<[u8]>::to_vec);
            level.intents.push((subtype, intent));
        }
        level.base = base_of(document);
        if let Some(labels) = catalog.get_optional(b"PageLabels") {
            level.labels = read_number_tree(document, labels);
        }
        level
    }

    /// Adds what the document does at its own events, which a merge keeps
    /// of its first input.
    pub(crate) fn read_events(&mut self, document: &Document<'a>) {
        let Ok(catalog) = document.catalog() else {
            return;
        };
        for key in EVENT_KEYS {
            if let Some(value) = catalog.get_optional(key.as_bytes())
                && !document.dereference(value).is_null()
            {
                self.events.push((key, value.clone()));
            }
        }
    }

    /// The document's own events, which may use named destinations.
    pub(crate) fn events(&self) -> impl Iterator<Item = &Object<'a>> {
        self.events.iter().map(|(_, value)| value)
    }

    /// The document's own scripts, which run when it is opened.
    pub(crate) fn scripts(&self) -> impl Iterator<Item = &Object<'a>> {
        let trees = self.trees.iter().filter(|(key, _)| key == b"JavaScript");
        trees
            .flat_map(|(_, entries)| entries)
            .map(|(_, value)| value)
    }

    /// The attachments: their names and file specifications.
    pub(crate) fn attachments_mut(&mut self) -> Option<&mut Entries<'a>> {
        let mut trees = self.trees.iter_mut();
        let found = trees.find(|(key, _)| key == b"EmbeddedFiles");
        found.map(|(_, entries)| entries)
    }

    /// Objects that copied objects may reference but that are replaced.
    pub(crate) fn excluded(&self) -> impl Iterator<Item = ObjectId> {
        self.outline.iter().filter_map(|outline| outline.root)
    }

    /// Objects reachable only from the catalog.
    pub(crate) fn roots(&self) -> impl Iterator<Item = ObjectId> {
        let bookmarks = self.outline.iter().flat_map(|outline| &outline.top);
        let fields = self.form.iter().flat_map(|form| &form.fields);
        bookmarks.copied().chain(fields.map(|(id, _)| *id))
    }

    /// Values kept by this module whose references must be copied.
    pub(crate) fn values(&self) -> impl Iterator<Item = &Object<'a>> {
        fn second<'s, 'a>(entry: &'s (Vec<u8>, Object<'a>)) -> &'s Object<'a> {
            &entry.1
        }
        let destinations = self.destinations.iter().flatten().map(second);
        let trees = self
            .trees
            .iter()
            .flat_map(|(_, entries)| entries)
            .map(second);
        let form = self.form.iter().flat_map(|form| {
            let resources = form.resources.iter().flat_map(|(_, entries)| entries);
            form.calculation
                .iter()
                .chain(resources.map(second))
                .chain(form.other_resources.iter().map(second))
        });
        let layers = self.layers.iter().flat_map(|layers| {
            [
                &layers.groups,
                &layers.order,
                &layers.off,
                &layers.usage,
                &layers.locked,
                &layers.radio,
                &layers.configs,
            ]
            .into_iter()
            .flatten()
        });
        destinations
            .chain(trees)
            .chain(form)
            .chain(layers)
            .chain(self.intents.iter().map(|(_, intent)| intent))
            .chain(&self.associated)
            .chain(self.labels.iter().map(|(_, label)| label))
            .chain(self.events())
            .chain(&self.threads)
            .chain(
                self.collection
                    .iter()
                    .flat_map(|dict| dict.iter().map(|(_, value)| value)),
            )
    }
}

/// Walks the bookmarks leniently: broken links end a chain, an item met
/// twice is skipped.
fn read_outline(document: &Document<'_>, catalog: &Dictionary<'_>) -> Option<SourceOutline> {
    let value = catalog.get_optional(b"Outlines")?;
    let root = document.dereference(value).as_dict().ok()?;
    let link =
        |dict: &Dictionary<'_>, key: &[u8]| dict.get(key).and_then(Object::as_reference).ok();
    let mut outline = SourceOutline {
        root: value.as_reference().ok(),
        ..SourceOutline::default()
    };
    let mut visited: HashSet<ObjectId> = HashSet::new();
    // Each entry: an item, whether it is shown, whether it is top-level.
    let mut stack = vec![(link(root, b"First")?, true, true)];
    // Every pass visits a new item or drops the entry, and each item adds
    // at most two entries.
    while let Some((id, shown, top)) = stack.pop() {
        if visited.len() >= MERGE_OUTLINE_ITEMS_MAX || !visited.insert(id) {
            continue;
        }
        let Ok(item) = document.get_dictionary(id) else {
            continue;
        };
        if top {
            outline.top.push(id);
        }
        outline.visible += i64::from(shown);
        stack.extend(link(item, b"Next").map(|next| (next, shown, top)));
        let open = item.get(b"Count").and_then(Object::as_i64).unwrap_or(0) > 0;
        stack.extend(link(item, b"First").map(|first| (first, shown && open, false)));
    }
    (!outline.top.is_empty()).then_some(outline)
}

fn read_form<'a>(document: &Document<'a>, catalog: &Dictionary<'a>) -> Option<SourceForm<'a>> {
    let dict = catalog
        .get_deref(b"AcroForm", document)
        .and_then(Object::as_dict)
        .ok()?;
    let mut form = SourceForm {
        need_appearances: dict
            .get_deref(b"NeedAppearances", document)
            .and_then(Object::as_bool)
            .unwrap_or(false),
        calculation: array_of(document, dict, b"CO"),
        appearance: dict
            .get_deref(b"DA", document)
            .and_then(Object::as_str)
            .ok()
            .map(<[u8]>::to_vec),
        quadding: dict.get_deref(b"Q", document).and_then(Object::as_i64).ok(),
        xfa: dict.get_optional(b"XFA").is_some_and(|xfa| !xfa.is_null()),
        ..SourceForm::default()
    };
    let mut seen = HashSet::new();
    for field in array_of(document, dict, b"Fields") {
        let Ok(id) = field.as_reference() else {
            continue;
        };
        let Ok(field) = document.get_dictionary(id) else {
            continue;
        };
        if form.fields.len() >= MERGE_FORM_FIELDS_MAX || !seen.insert(id) {
            continue;
        }
        let name = field.get_deref(b"T", document).and_then(Object::as_str);
        form.fields.push((id, name.ok().map(<[u8]>::to_vec)));
    }
    if let Ok(resources) = dict.get_deref(b"DR", document).and_then(Object::as_dict) {
        for (category, value) in resources.iter() {
            match document.dereference(value) {
                Object::Dictionary(entries) => {
                    let entries = entries
                        .iter()
                        .map(|(name, value)| (name.to_vec(), value.clone()));
                    form.resources.push((category.to_vec(), entries.collect()));
                }
                Object::Null => {}
                _ => form
                    .other_resources
                    .push((category.to_vec(), value.clone())),
            }
        }
    }
    Some(form)
}

pub(crate) fn read_layers<'a>(
    document: &Document<'a>,
    catalog: &Dictionary<'a>,
) -> Option<SourceLayers<'a>> {
    let properties = catalog
        .get_deref(b"OCProperties", document)
        .and_then(Object::as_dict)
        .ok()?;
    let mut groups = array_of(document, properties, b"OCGs");
    groups.retain(|group| matches!(group, Object::Reference(_)));
    groups.truncate(MERGE_LAYERS_MAX);
    let mut layers = SourceLayers {
        groups,
        ..SourceLayers::default()
    };
    for config in array_of(document, properties, b"Configs") {
        if let Object::Dictionary(config) = document.dereference(&config) {
            layers.configs.push(Object::Dictionary(config.clone()));
        }
    }
    let Ok(config) = properties
        .get_deref(b"D", document)
        .and_then(Object::as_dict)
    else {
        return Some(layers);
    };
    layers.order = array_of(document, config, b"Order");
    layers.usage = array_of(document, config, b"AS");
    layers.locked = array_of(document, config, b"Locked");
    layers.radio = array_of(document, config, b"RBGroups");
    layers.list_mode = config.get_optional(b"ListMode").cloned();
    layers.intents = match config.get_deref(b"Intent", document) {
        Ok(Object::Name(name)) => vec![name.clone()],
        Ok(Object::Array(names)) => {
            let names = names.iter().filter_map(|name| name.as_name().ok());
            names.map(<[u8]>::to_vec).collect()
        }
        _ => Vec::new(),
    };
    let base_off = config
        .get_deref(b"BaseState", document)
        .and_then(Object::as_name)
        .is_ok_and(|state| state == b"OFF");
    layers.off = if base_off {
        // Every layer is off unless listed in /ON: say so layer by layer,
        // because the merged document has one base state for all inputs.
        let on: HashSet<ObjectId> = array_of(document, config, b"ON")
            .iter()
            .filter_map(|group| group.as_reference().ok())
            .collect();
        let off = |group: &&Object<'a>| group.as_reference().is_ok_and(|id| !on.contains(&id));
        layers.groups.iter().filter(off).cloned().collect()
    } else {
        array_of(document, config, b"OFF")
    };
    Some(layers)
}

/// `true` for a text string in UTF-16BE (with its byte order mark).
fn is_wide(text: &[u8]) -> bool {
    text.starts_with(&[0xFE, 0xFF])
}

/// The part of a field name before its first period. Top-level fields should
/// have no periods in their names, but some files write full names there,
/// such as `quiz.1.a`, and viewers and scripts treat those as fields under
/// a field `quiz`.
fn top_name(name: &[u8]) -> &[u8] {
    let period = if is_wide(name) {
        let units = name.as_chunks::<2>().0;
        units
            .iter()
            .position(|unit| *unit == [0, b'.'])
            .map(|unit| unit * 2)
    } else {
        name.iter().position(|&byte| byte == b'.')
    };
    // A name that starts with a period is taken as a whole.
    let empty = if is_wide(name) { 2 } else { 0 };
    &name[..period.filter(|&end| end > empty).unwrap_or(name.len())]
}

/// A field name in the one form that [`encode_text`] gives it, because
/// files write the same name in different encodings.
fn one_spelling(name: &[u8]) -> Cow<'_, [u8]> {
    if name.iter().all(|byte| (b' '..=b'~').contains(byte)) {
        return name.into();
    }
    encode_text(&decode_text(name)).into()
}

/// `name` followed by `-N`, for the first `N` from `first` that `used`
/// does not know. The suffix is written in the encoding of a text string.
fn fresh_name(name: &[u8], first: usize, used: impl Fn(&[u8]) -> bool) -> Vec<u8> {
    let mut number = first as u64;
    // Each pass tries a new name, and only finitely many are in use.
    loop {
        let mut candidate = name.to_vec();
        for byte in format!("-{number}").bytes() {
            if is_wide(name) {
                candidate.push(0);
            }
            candidate.push(byte);
        }
        if !used(&candidate) {
            return candidate;
        }
        number += 1;
    }
}

/// What one object of an input gets besides its copy.
#[derive(Debug, Default)]
struct ObjectEdit {
    /// The new `/Parent` of a top-level bookmark.
    parent: Option<ObjectId>,
    /// The new partial name of a top-level field.
    title: Option<Vec<u8>>,
    /// Form defaults that the field inherited from its own form.
    appearance: Option<Vec<u8>>,
    quadding: Option<i64>,
}

/// How the objects of one input are changed while they are copied.
#[derive(Debug, Default)]
pub(crate) struct LevelEdits {
    /// New destination names by old name, for [`TREE`] and [`DICT`].
    renames: [HashMap<Vec<u8>, Vec<u8>>; 2],
    /// Whether the input selects destinations by name objects, which
    /// become strings.
    convert: bool,
    indirect: HashMap<ObjectId, usize>,
    objects: HashMap<ObjectId, ObjectEdit>,
    /// New form font names by old name.
    fonts: HashMap<Vec<u8>, Vec<u8>>,
    /// The address that relative links of this input are resolved against.
    base: Option<Vec<u8>>,
    /// The new names of form fields, when scripts or actions use them.
    scripts: Option<FieldScripts>,
    /// Indirect scripts, and indirect names of fields.
    script_ids: HashSet<ObjectId>,
    name_ids: HashSet<ObjectId>,
    /// Whether any edit needs a walk through every copied object.
    walk: bool,
}

impl LevelEdits {
    /// Applies the edits to the copy of source object `old_id`, whose
    /// references are already remapped.
    pub(crate) fn apply(&self, old_id: ObjectId, copy: &mut Object<'_>) {
        if let Some(edit) = self.objects.get(&old_id)
            && let Object::Dictionary(dict) = copy
        {
            if let Some(parent) = edit.parent {
                dict.set("Parent", parent);
            }
            if let Some(title) = &edit.title {
                dict.set("T", Object::String(title.clone(), StringFormat::Literal));
            }
            if let Some(appearance) = &edit.appearance
                && !dict.has(b"DA")
            {
                dict.set("DA", Object::string_literal(appearance.clone()));
            }
            if let Some(quadding) = edit.quadding
                && !dict.has(b"Q")
            {
                dict.set("Q", quadding);
            }
        }
        if let Some(&kind) = self.indirect.get(&old_id) {
            self.rename(kind, copy);
        }
        if let Some(scripts) = &self.scripts {
            if self.script_ids.contains(&old_id) {
                scripts.rewrite(copy);
            }
            if self.name_ids.contains(&old_id) {
                scripts.rename_fields(copy);
            }
        }
        self.rewrite(copy);
    }

    /// Renames a destination of `kind`; one selected by a name object
    /// becomes a string, because the output keeps all of them in the tree.
    fn rename(&self, kind: usize, value: &mut Object<'_>) {
        match value {
            Object::String(name, _) if kind == TREE => {
                if let Some(fresh) = self.renames[TREE].get(name.as_slice()) {
                    name.clone_from(fresh);
                }
            }
            Object::Name(name) if kind == DICT => {
                let renamed = self.renames[DICT].get(name.as_slice()).cloned();
                let name = renamed.unwrap_or_else(|| std::mem::take(name));
                *value = Object::String(name, StringFormat::Literal);
            }
            _ => {}
        }
    }

    fn rename_destination(&self, value: &mut Object<'_>) {
        match value {
            Object::String(..) => self.rename(TREE, value),
            Object::Name(_) => self.rename(DICT, value),
            _ => {}
        }
    }

    /// Renames destinations, form fields and form fonts where they are
    /// used, and makes relative links absolute, anywhere inside `object`.
    pub(crate) fn rewrite(&self, object: &mut Object<'_>) {
        if !self.walk {
            return;
        }
        let renames = self.convert || self.renames.iter().any(|names| !names.is_empty());
        let mut pending = vec![object];
        // Every node is pushed once.
        while let Some(node) = pending.pop() {
            let dict = match node {
                Object::Array(items) => {
                    pending.extend(items.iter_mut());
                    continue;
                }
                Object::Dictionary(dict) => dict,
                Object::Stream(stream) => &mut stream.dict,
                _ => continue,
            };
            let action = match dict.get_optional(b"S") {
                Some(Object::Name(name)) => name.as_slice(),
                _ => b"",
            };
            let (goto, link) = (action == b"GoTo", action == b"URI");
            if let Some(scripts) = &self.scripts {
                let lock = dict.has(b"Action").then_some("Fields");
                let names = names_entry(action).or(lock);
                if let Some(names) = names.and_then(|key| dict.get_mut(key.as_bytes()).ok()) {
                    scripts.rename_fields(names);
                }
                if let Ok(script @ Object::String(..)) = dict.get_mut(b"JS") {
                    scripts.rewrite(script);
                }
            }
            if renames {
                if let Ok(destination) = dict.get_mut(b"Dest") {
                    self.rename_destination(destination);
                }
                if goto && let Ok(destination) = dict.get_mut(b"D") {
                    self.rename_destination(destination);
                }
            }
            if !self.fonts.is_empty()
                && let Ok(Object::String(appearance, _)) = dict.get_mut(b"DA")
                && let Some(renamed) = rename_fonts(appearance, &self.fonts)
            {
                *appearance = renamed;
            }
            if link
                && let Some(base) = &self.base
                && let Ok(Object::String(address, _)) = dict.get_mut(b"URI")
                && let Some(absolute) = absolute_address(base, address)
            {
                *address = absolute;
            }
            pending.extend(dict.iter_mut().map(|(_, value)| value));
        }
    }
}

/// `true` for a byte that ends a name in a content stream.
const fn ends_name(byte: u8) -> bool {
    matches!(
        byte,
        0 | b'\t'
            | b'\n'
            | 0x0C
            | b'\r'
            | b' '
            | b'('
            | b')'
            | b'<'
            | b'>'
            | b'['
            | b']'
            | b'{'
            | b'}'
            | b'/'
            | b'%'
    )
}

/// The default appearance string with its font names replaced, or `None`
/// when it uses none of `fonts`.
fn rename_fonts(appearance: &[u8], fonts: &HashMap<Vec<u8>, Vec<u8>>) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(appearance.len() + 8);
    let mut changed = false;
    let mut at = 0;
    // Every pass consumes at least one byte.
    while at < appearance.len() {
        let byte = appearance[at];
        if byte == b'(' {
            // A string operand: copied as it is, to its closing bracket.
            let mut depth = 0_usize;
            let start = at;
            while at < appearance.len() {
                match appearance[at] {
                    b'\\' => at += 1,
                    b'(' => depth += 1,
                    b')' => depth -= 1,
                    _ => {}
                }
                at += 1;
                if depth == 0 {
                    break;
                }
            }
            let end = at.min(appearance.len());
            out.extend_from_slice(&appearance[start..end]);
            continue;
        }
        if byte != b'/' {
            out.push(byte);
            at += 1;
            continue;
        }
        let start = at + 1;
        let length = appearance[start..].iter().position(|&b| ends_name(b));
        let end = length.map_or(appearance.len(), |length| start + length);
        let name = decode_name(&appearance[start..end]);
        out.push(b'/');
        if let Some(fresh) = fonts.get(&name) {
            encode_name(fresh, &mut out);
            changed = true;
        } else {
            out.extend_from_slice(&appearance[start..end]);
        }
        at = end;
    }
    changed.then_some(out)
}

/// Undoes the `#xx` escapes of a name as written in a content stream.
fn decode_name(raw: &[u8]) -> Vec<u8> {
    let hex = |byte: u8| (byte as char).to_digit(16).map(|digit| digit as u8);
    let mut name = Vec::with_capacity(raw.len());
    let mut at = 0;
    while at < raw.len() {
        if raw[at] == b'#'
            && let (Some(&high), Some(&low)) = (raw.get(at + 1), raw.get(at + 2))
            && let (Some(high), Some(low)) = (hex(high), hex(low))
        {
            name.push(high << 4 | low);
            at += 3;
        } else {
            name.push(raw[at]);
            at += 1;
        }
    }
    name
}

/// Writes a name the way a content stream spells it.
fn encode_name(name: &[u8], out: &mut Vec<u8>) {
    for &byte in name {
        if ends_name(byte) || byte == b'#' || !(0x21..=0x7E).contains(&byte) {
            out.extend_from_slice(format!("#{byte:02X}").as_bytes());
        } else {
            out.push(byte);
        }
    }
}

/// `address` resolved against `base`, or `None` when it is absolute
/// already. Dot segments are left as they are.
fn absolute_address(base: &[u8], address: &[u8]) -> Option<Vec<u8>> {
    let scheme_end = |text: &[u8]| {
        let end = text.iter().position(|&byte| byte == b':')?;
        let valid = end > 0
            && text[0].is_ascii_alphabetic()
            && text[..end]
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric() || b"+-.".contains(byte));
        valid.then_some(end)
    };
    if scheme_end(address).is_some() {
        return None;
    }
    // Where the path of the base starts: after `scheme://authority`.
    let path_start = scheme_end(base).map_or(0, |end| {
        let rest = &base[end + 1..];
        if rest.starts_with(b"//") {
            let authority = rest[2..].iter().position(|&byte| byte == b'/');
            authority.map_or(base.len(), |length| end + 3 + length)
        } else {
            end + 1
        }
    });
    let mut out = if address.starts_with(b"//") {
        let end = scheme_end(base).map_or(0, |end| end + 1);
        base[..end].to_vec()
    } else if address.starts_with(b"/") {
        base[..path_start].to_vec()
    } else if address.is_empty() || address.starts_with(b"#") || address.starts_with(b"?") {
        base.to_vec()
    } else {
        let folder = base[path_start..].iter().rposition(|&byte| byte == b'/');
        if let Some(slash) = folder {
            base[..=path_start + slash].to_vec()
        } else {
            let mut out = base.to_vec();
            out.push(b'/');
            out
        }
    };
    out.extend_from_slice(address);
    Some(out)
}

/// The combined form of the output document.
#[derive(Debug, Default)]
struct FormOutput<'a> {
    fields: Vec<ObjectId>,
    names: HashSet<Vec<u8>>,
    /// What [`top_name`] gives for those of `names` where it is another.
    top_names: HashSet<Vec<u8>>,
    need_appearances: bool,
    calculation: Vec<Object<'a>>,
    resources: BTreeMap<Vec<u8>, BTreeMap<Vec<u8>, Object<'a>>>,
    other_resources: BTreeMap<Vec<u8>, Object<'a>>,
    appearance: Option<Vec<u8>>,
    quadding: Option<i64>,
}

/// The combined layers of the output document.
#[derive(Debug, Default)]
struct LayersOutput<'a> {
    groups: Vec<Object<'a>>,
    order: Vec<Object<'a>>,
    off: Vec<Object<'a>>,
    usage: Vec<Object<'a>>,
    locked: Vec<Object<'a>>,
    radio: Vec<Object<'a>>,
    intents: BTreeSet<Vec<u8>>,
    list_mode: Option<Object<'a>>,
    /// Alternate configurations with the number of groups before and
    /// after those of their own input.
    configs: Vec<(usize, usize, Dictionary<'a>)>,
}

/// The combined document-level data of the output document.
#[derive(Debug)]
pub(crate) struct LevelOutput<'a> {
    outline: ObjectId,
    /// First and last top-level bookmark of each input, as output ids.
    chains: Vec<(ObjectId, ObjectId)>,
    visible: i64,
    /// The named destinations. There can be tens of thousands, and they
    /// wait until all inputs are merged, so each is held in PDF syntax: a
    /// fraction of the size of an [`Object`] with its array.
    destinations: BTreeMap<Box<[u8]>, Box<[u8]>>,
    /// Names that some input uses without defining them.
    reserved: HashSet<Vec<u8>>,
    trees: BTreeMap<Vec<u8>, BTreeMap<Vec<u8>, Object<'a>>>,
    form: Option<FormOutput<'a>>,
    layers: Option<LayersOutput<'a>>,
    intents: Vec<(Option<Vec<u8>>, Object<'a>)>,
    associated: Vec<Object<'a>>,
    /// The base address when every input declares the same one.
    common_base: Option<Vec<u8>>,
    labels: Vec<(i64, Object<'a>)>,
    labelled: bool,
    events: Vec<(&'static str, Object<'a>)>,
    threads: Vec<Object<'a>>,
    /// Functions and variables that the scripts of the inputs share.
    script_names: HashSet<String>,
    /// The collection of the only input that is one, and that input.
    collection: Option<(usize, Dictionary<'a>)>,
    /// The attachment to open first: its input and its name there, then
    /// in the output.
    pub(crate) initial: Option<(usize, Vec<u8>)>,
    pages: i64,
    sources: usize,
    notes: Vec<(usize, MergeNoteKind)>,
}

impl<'a> LevelOutput<'a> {
    /// Starts the document-level data of a merge. `outline` is a fresh
    /// object id; `common_base` is the base address shared by all inputs.
    pub(crate) fn new(outline: ObjectId, common_base: Option<Vec<u8>>) -> Self {
        Self {
            outline,
            chains: Vec::new(),
            visible: 0,
            destinations: BTreeMap::new(),
            reserved: HashSet::new(),
            trees: BTreeMap::new(),
            form: None,
            layers: None,
            intents: Vec::new(),
            associated: Vec::new(),
            common_base,
            labels: Vec::new(),
            labelled: false,
            events: Vec::new(),
            threads: Vec::new(),
            script_names: HashSet::new(),
            collection: None,
            initial: None,
            pages: 0,
            sources: 0,
            notes: Vec::new(),
        }
    }

    /// Decides the names of one input and returns the edits its objects
    /// need. `new_id` gives the output id of a copied source object.
    pub(crate) fn begin_source(
        &mut self,
        source: &SourceLevel<'_>,
        uses: NamedUses,
        new_id: impl Fn(ObjectId) -> Option<ObjectId>,
    ) -> LevelEdits {
        // Names of the second input end in 2, and so on, which keeps the
        // search short when many inputs share a template.
        let position = self.sources + 1;
        let mut edits = LevelEdits {
            indirect: uses.indirect,
            ..LevelEdits::default()
        };
        self.rename_destinations(source, &uses.names, &mut edits);
        if let Some(outline) = &source.outline {
            for &item in &outline.top {
                edits.objects.entry(item).or_default().parent = Some(self.outline);
            }
            let ends = (outline.top.first(), outline.top.last());
            if let (Some(&first), Some(&last)) = ends
                && let (Some(first), Some(last)) = (new_id(first), new_id(last))
            {
                self.chains.push((first, last));
                self.visible += outline.visible;
            }
        }
        if let Some(form) = &source.form {
            self.begin_form(form, position, &new_id, &mut edits);
        }
        if uses.fields.any {
            let fields = source.form.iter().flat_map(|form| &form.fields);
            let renamed = fields.filter_map(|(id, name)| {
                let new = edits.objects.get(id)?.title.as_ref()?;
                let old = decode_text(top_name(name.as_ref()?));
                Some((old, decode_text(top_name(new))))
            });
            let scripts = &uses.fields.scripts;
            edits.scripts = scripts.rename(renamed.collect(), &mut self.script_names, position);
            edits.script_ids = uses.fields.script_ids;
            edits.name_ids = uses.fields.name_ids;
        }
        if self.common_base.is_none() {
            edits.base.clone_from(&source.base);
        }
        edits.convert = !uses.names[DICT].is_empty();
        edits.walk = edits.convert
            || edits.renames.iter().any(|names| !names.is_empty())
            || !edits.fonts.is_empty()
            || edits.scripts.is_some()
            || edits.base.is_some();
        edits
    }

    /// Renames the destinations of `source` that would land on, or be
    /// reached from, another input. Both kinds of name share the one
    /// name tree of the output.
    fn rename_destinations(
        &mut self,
        source: &SourceLevel<'_>,
        uses: &[BTreeSet<Vec<u8>>; 2],
        edits: &mut LevelEdits,
    ) {
        let position = self.sources + 1;
        let names = |kind: usize| source.destinations[kind].iter().map(|(name, _)| &name[..]);
        let own: [HashSet<&[u8]>; 2] = [names(TREE).collect(), names(DICT).collect()];
        let mut taken: HashSet<Vec<u8>> = HashSet::new();
        let mut dangling = Vec::new();
        let (defined, reserved) = (&self.destinations, &self.reserved);
        let fresh = |name: &[u8], taken: &HashSet<Vec<u8>>| {
            fresh_name(name, position, |candidate| {
                defined.contains_key(candidate)
                    || reserved.contains(candidate)
                    || own.iter().any(|own| own.contains(candidate))
                    || uses.iter().any(|uses| uses.contains(candidate))
                    || taken.contains(candidate)
            })
        };
        for kind in [TREE, DICT] {
            let other = &own[1 - kind];
            // In the order of the input, so that the result does not depend
            // on the order of a hash set.
            for name in names(kind) {
                if edits.renames[kind].contains_key(name) {
                    continue;
                }
                // A name defined in both stores of one input keeps its
                // place for the tree.
                let twice = kind == DICT && other.contains(name);
                if twice || defined.contains_key(name) || reserved.contains(name) {
                    let renamed = fresh(name, &taken);
                    taken.insert(renamed.clone());
                    edits.renames[kind].insert(name.to_vec(), renamed);
                }
            }
            // A name this input uses but does not define must stay undefined.
            let undefined = |name: &&Vec<u8>| !own[kind].contains(name.as_slice());
            for name in uses[kind].iter().filter(undefined) {
                if defined.contains_key(name.as_slice()) || other.contains(name.as_slice()) {
                    let renamed = fresh(name, &taken);
                    taken.insert(renamed.clone());
                    edits.renames[kind].insert(name.clone(), renamed.clone());
                    dangling.push(renamed);
                } else {
                    dangling.push(name.clone());
                }
            }
        }
        self.reserved.extend(dangling);
    }

    fn begin_form(
        &mut self,
        form: &SourceForm<'_>,
        position: usize,
        new_id: &impl Fn(ObjectId) -> Option<ObjectId>,
        edits: &mut LevelEdits,
    ) {
        let first = self.form.is_none();
        let output = self.form.get_or_insert_default();
        let known = output.resources.get(b"Font".as_slice());
        for (category, entries) in &form.resources {
            if category != b"Font" {
                continue;
            }
            let own: HashSet<&[u8]> = entries.iter().map(|(name, _)| name.as_slice()).collect();
            for (name, _) in entries {
                if known.is_some_and(|known| known.contains_key(name)) {
                    let renamed = fresh_name(name, position, |candidate| {
                        known.is_some_and(|known| known.contains_key(candidate))
                            || own.contains(candidate)
                            || edits.fonts.values().any(|taken| taken == candidate)
                    });
                    edits.fonts.insert(name.clone(), renamed);
                }
            }
        }
        // Form defaults are inherited by fields that set none. A later
        // input keeps its own defaults by getting them on its fields.
        let appearance = form.appearance.as_ref().map(|appearance| {
            rename_fonts(appearance, &edits.fonts).unwrap_or_else(|| appearance.clone())
        });
        let mut inherit = (None, None);
        if first {
            output.appearance = appearance;
            output.quadding = form.quadding;
        } else {
            if appearance.is_some() && appearance != output.appearance {
                inherit.0 = appearance;
            }
            if form.quadding.is_some() && form.quadding != output.quadding {
                inherit.1 = form.quadding;
            }
        }
        let names: Vec<Option<Cow<'_, [u8]>>> = form
            .fields
            .iter()
            .map(|(_, name)| name.as_deref().map(one_spelling))
            .collect();
        let own: HashSet<&[u8]> = names.iter().flatten().map(|name| &name[..]).collect();
        // Fields of one input that share a name are one field and stay one:
        // they get the same new name, and only names of earlier inputs
        // count as taken. The same goes for fields such as `quiz.1` and
        // `quiz.2`, whose names begin alike.
        let top_names: HashSet<&[u8]> = own.iter().map(|name| top_name(name)).collect();
        let mut fresh: BTreeMap<&[u8], Vec<u8>> = BTreeMap::new();
        for name in names.iter().flatten() {
            if output.names.contains(&name[..]) && !fresh.contains_key(top_name(name)) {
                let renamed = fresh_name(top_name(name), position, |candidate| {
                    output.names.contains(candidate)
                        || output.top_names.contains(candidate)
                        || top_names.contains(candidate)
                });
                output.top_names.insert(renamed.clone());
                fresh.insert(top_name(name), renamed);
            }
        }
        let mut renamed = 0_usize;
        for ((id, _), name) in form.fields.iter().zip(&names) {
            let edit = edits.objects.entry(*id).or_default();
            edit.appearance.clone_from(&inherit.0);
            edit.quadding = inherit.1;
            if let Some(name) = name
                && let Some(fresh) = fresh.get(top_name(name))
            {
                let rest = &name[top_name(name).len()..];
                let title = [fresh, rest].concat();
                output.names.insert(title.clone());
                edit.title = Some(title);
                renamed += 1;
            }
            output.fields.extend(new_id(*id));
        }
        output.names.extend(own.iter().map(|name| name.to_vec()));
        let shorter = own.iter().filter(|name| top_name(name).len() < name.len());
        output
            .top_names
            .extend(shorter.map(|name| top_name(name).to_vec()));
        output.need_appearances |= form.need_appearances;
        let input = self.sources;
        if renamed > 0 {
            self.notes
                .push((input, MergeNoteKind::FieldsRenamed(renamed)));
        }
        if form.xfa {
            self.notes.push((input, MergeNoteKind::XfaRemoved));
        }
    }

    /// Adds the data of an input once its objects are copied. `pages` is
    /// its page count; `remap` rewrites references to output ids.
    pub(crate) fn finish_source(
        &mut self,
        source: SourceLevel<'_>,
        edits: &LevelEdits,
        pages: usize,
        remap: impl Fn(&mut Object<'_>),
    ) {
        // The value outlives the file it comes from.
        let carry = |value: Object<'_>| -> Object<'a> {
            let mut value = value.into_owned();
            remap(&mut value);
            edits.rewrite(&mut value);
            value
        };
        let position = self.sources + 1;
        let [tree, dict] = source.destinations;
        for (kind, entries) in [(TREE, tree), (DICT, dict)] {
            for (name, value) in entries {
                let name = edits.renames[kind].get(&name).cloned().unwrap_or(name);
                self.destinations
                    .entry(name.into())
                    .or_insert_with(|| carry(value).to_bytes().into());
            }
        }
        let mut collection = source.collection;
        if let Some(dict) = &collection
            && let Ok(Object::String(initial, _)) = dict.get(b"D")
        {
            self.initial = Some((self.sources, initial.clone()));
        }
        for (key, entries) in source.trees {
            let files = key == b"EmbeddedFiles";
            let own: HashSet<Vec<u8>> = entries.iter().map(|(name, _)| name.clone()).collect();
            let output = self.trees.entry(key).or_default();
            let before: HashSet<Vec<u8>> = output.keys().cloned().collect();
            for (name, value) in entries {
                let name = if before.contains(&name) {
                    let fresh = fresh_name(&name, position, |candidate| {
                        output.contains_key(candidate) || own.contains(candidate)
                    });
                    if files
                        && let Some((input, initial)) = &mut self.initial
                        && *input == self.sources
                        && decode_text(initial) == decode_text(&name)
                    {
                        initial.clone_from(&fresh);
                    }
                    fresh
                } else {
                    name
                };
                output.entry(name).or_insert_with(|| carry(value));
            }
        }
        if let Some(scripts) = &edits.scripts {
            self.finish_scripts(scripts, position);
        }
        if let (Some(form), Some(output)) = (source.form, self.form.as_mut()) {
            let references = form.calculation.into_iter().map(carry);
            output
                .calculation
                .extend(references.filter(|field| !field.is_null()));
            for (category, entries) in form.resources {
                let fonts = category == b"Font";
                let output = output.resources.entry(category).or_default();
                for (name, value) in entries {
                    let renamed = fonts.then(|| edits.fonts.get(&name).cloned()).flatten();
                    output
                        .entry(renamed.unwrap_or(name))
                        .or_insert_with(|| carry(value));
                }
            }
            for (name, value) in form.other_resources {
                output
                    .other_resources
                    .entry(name)
                    .or_insert_with(|| carry(value));
            }
        }
        if let Some(layers) = source.layers {
            self.finish_layers(layers, carry);
        }
        for (subtype, intent) in source.intents {
            if !self.intents.iter().any(|(known, _)| *known == subtype) {
                self.intents.push((subtype, carry(intent)));
            }
        }
        if let Some(dict) = &mut collection {
            if let Some((_, initial)) = &self.initial {
                dict.set("D", Object::string_literal(initial.clone()));
            }
            let dict = dict.iter().map(|(key, value)| (key, carry(value.clone())));
            self.collection = Some((self.sources, dict.collect()));
        }
        let events = source.events.into_iter();
        self.events
            .extend(events.map(|(key, value)| (key, carry(value))));
        let threads = source.threads.into_iter().map(carry);
        self.threads
            .extend(threads.filter(|thread| !thread.is_null()));
        let associated = source.associated.into_iter().map(carry);
        self.associated
            .extend(associated.filter(|file| !file.is_null()));
        let pages = pages as i64;
        let numbered = |start: i64| {
            let style = Dictionary::from_iter([("S", Object::name("D"))]);
            (start, Object::Dictionary(style))
        };
        self.labelled |= !source.labels.is_empty();
        if source.labels.first().is_none_or(|(first, _)| *first > 0) {
            // Without this, the labels of the input before would run on.
            self.labels.push(numbered(self.pages));
        }
        for (page, label) in source.labels {
            if (0..pages).contains(&page) {
                self.labels.push((self.pages + page, carry(label)));
            }
        }
        self.pages += pages;
        self.sources += 1;
    }

    /// Adds what the changed scripts of an input need, once all of them
    /// are changed.
    fn finish_scripts(&mut self, scripts: &FieldScripts, position: usize) {
        if let Some(helper) = scripts.helper() {
            let output = self.trees.entry(b"JavaScript".to_vec()).or_default();
            // The scripts of a document run in the order of their names,
            // and this one has to come before those that call it.
            let name = fresh_name(b" pdfc fields", position, |name| output.contains_key(name));
            output.insert(name, Object::Dictionary(helper));
        }
        if scripts.lost() > 0 {
            let note = MergeNoteKind::ScriptsNotFollowed(scripts.lost());
            self.notes.push((self.sources, note));
        }
    }

    fn finish_layers(
        &mut self,
        layers: SourceLayers<'_>,
        carry: impl Fn(Object<'_>) -> Object<'a>,
    ) {
        let output = self.layers.get_or_insert_default();
        let list = |items: Vec<Object<'_>>| {
            let items = items.into_iter().map(&carry);
            items.filter(|item| !item.is_null()).collect::<Vec<_>>()
        };
        let before = output.groups.len();
        output.groups.extend(list(layers.groups));
        let after = output.groups.len();
        output.order.extend(list(layers.order));
        output.off.extend(list(layers.off));
        output.usage.extend(list(layers.usage));
        output.locked.extend(list(layers.locked));
        output.radio.extend(list(layers.radio));
        output.intents.extend(layers.intents);
        if output.list_mode.is_none() {
            output.list_mode = layers.list_mode.map(Object::into_owned);
        }
        for config in layers.configs {
            if let Object::Dictionary(config) = carry(config) {
                output.configs.push((before, after, config));
            }
        }
    }

    /// The objects that hold the document's own events. Whether they lead
    /// anywhere is looked up by [`LevelOutput::write`], so they must still
    /// be in the output document then.
    pub(crate) fn event_ids(&self) -> impl Iterator<Item = ObjectId> {
        let events = self.events.iter();
        events.filter_map(|(_, value)| value.as_reference().ok())
    }

    /// Writes everything into `document` and its entries into `catalog`,
    /// and returns the notes gathered on the way, by input.
    pub(crate) fn write(
        mut self,
        document: &mut Document<'a>,
        catalog: &mut Dictionary<'a>,
    ) -> Vec<(usize, MergeNoteKind)> {
        self.write_outline(document, catalog);
        let destinations = std::mem::take(&mut self.destinations);
        let mut names = Dictionary::new();
        if !destinations.is_empty() {
            // What `to_bytes` wrote always reads back.
            let entries = destinations.into_iter().map(|(name, value)| {
                let value = Object::parse(&value).unwrap_or(Object::Null);
                (name.into_vec(), value)
            });
            names.set("Dests", write_name_tree(document, entries));
        }
        for (key, entries) in std::mem::take(&mut self.trees) {
            names.set(key, write_name_tree(document, entries.into_iter()));
        }
        if !names.is_empty() {
            catalog.set("Names", names);
        }
        if let Some(form) = self.form.take() {
            write_form(form, document, catalog);
        }
        if let Some(layers) = self.layers.take() {
            write_layers(layers, document, catalog);
        }
        if !self.intents.is_empty() {
            let intents = std::mem::take(&mut self.intents);
            let intents = intents.into_iter().map(|(_, intent)| intent).collect();
            catalog.set("OutputIntents", Object::Array(intents));
        }
        if !self.associated.is_empty() {
            catalog.set("AF", Object::Array(std::mem::take(&mut self.associated)));
        }
        if let Some(base) = self.common_base.take() {
            let base = Dictionary::from_iter([("Base", Object::string_literal(base))]);
            catalog.set("URI", base);
        }
        if self.labelled {
            let mut nums = Vec::with_capacity(self.labels.len() * 2);
            for (page, label) in std::mem::take(&mut self.labels) {
                nums.push(Object::Integer(page));
                nums.push(label);
            }
            let labels = Dictionary::from_iter([("Nums", Object::Array(nums))]);
            catalog.set("PageLabels", labels);
        }
        for (key, value) in std::mem::take(&mut self.events) {
            let lost = |items: &Vec<Object<'_>>| items.first().is_none_or(Object::is_null);
            // A destination whose page is not there opens nothing.
            if !value.is_null() && !document.dereference(&value).as_array().is_ok_and(lost) {
                catalog.set(key, value);
            }
        }
        if !self.threads.is_empty() {
            let threads = Object::Array(std::mem::take(&mut self.threads));
            catalog.set("Threads", document.add_object(threads));
        }
        if let Some((input, mut collection)) = self.collection.take() {
            if input > 0 {
                // The merged document opens as its first input did, with
                // its pages and not with a list of files.
                collection.set("View", Object::name("H"));
            }
            catalog.set("Collection", collection);
        }
        self.notes
    }

    /// The first and last bookmark of the input added last, if it has any
    /// (else of an earlier one). They are chained by
    /// [`LevelOutput::write`], so they must still be in the output
    /// document then.
    pub(crate) fn last_chain_ends(&self) -> impl Iterator<Item = ObjectId> {
        let last = self.chains.last();
        last.into_iter().flat_map(|&(first, last)| [first, last])
    }

    fn write_outline(&self, document: &mut Document<'a>, catalog: &mut Dictionary<'a>) {
        let (Some(&(first, _)), Some(&(_, last))) = (self.chains.first(), self.chains.last())
        else {
            return;
        };
        if let Ok(item) = document.get_dictionary_mut(first) {
            item.remove(b"Prev");
        }
        if let Ok(item) = document.get_dictionary_mut(last) {
            item.remove(b"Next");
        }
        for pair in self.chains.windows(2) {
            let ((_, before), (after, _)) = (pair[0], pair[1]);
            if let Ok(item) = document.get_dictionary_mut(before) {
                item.set("Next", after);
            }
            if let Ok(item) = document.get_dictionary_mut(after) {
                item.set("Prev", before);
            }
        }
        let outline = Dictionary::from_iter([
            ("Type", Object::name("Outlines")),
            ("First", Object::Reference(first)),
            ("Last", Object::Reference(last)),
            ("Count", Object::Integer(self.visible)),
        ]);
        document
            .objects
            .insert(self.outline, Object::Dictionary(outline));
        catalog.set("Outlines", self.outline);
    }
}

fn write_form<'a>(form: FormOutput<'a>, document: &mut Document<'a>, catalog: &mut Dictionary<'a>) {
    let mut dict = Dictionary::with_capacity(6);
    let fields = form.fields.into_iter().map(Object::Reference).collect();
    dict.set("Fields", Object::Array(fields));
    if form.need_appearances {
        dict.set("NeedAppearances", true);
    }
    if !form.calculation.is_empty() {
        dict.set("CO", Object::Array(form.calculation));
    }
    let mut resources = Dictionary::from_iter(form.other_resources);
    for (category, entries) in form.resources {
        resources.set(category, Dictionary::from_iter(entries));
    }
    if !resources.is_empty() {
        dict.set("DR", resources);
    }
    if let Some(appearance) = form.appearance {
        dict.set("DA", Object::string_literal(appearance));
    }
    if let Some(quadding) = form.quadding {
        dict.set("Q", quadding);
    }
    catalog.set("AcroForm", document.add_object(dict));
}

fn write_layers<'a>(
    layers: LayersOutput<'a>,
    document: &mut Document<'a>,
    catalog: &mut Dictionary<'a>,
) {
    let mut config = Dictionary::with_capacity(6);
    let lists = [
        ("Order", layers.order),
        ("OFF", layers.off),
        ("AS", layers.usage),
        ("Locked", layers.locked),
        ("RBGroups", layers.radio),
    ];
    for (key, items) in lists {
        if !items.is_empty() {
            config.set(key, Object::Array(items));
        }
    }
    if layers.intents.iter().any(|intent| intent != b"View") {
        let intents = layers.intents.into_iter().map(Object::Name).collect();
        config.set("Intent", Object::Array(intents));
    }
    if let Some(list_mode) = layers.list_mode {
        config.set("ListMode", list_mode);
    }
    let mut configs = Vec::with_capacity(layers.configs.len());
    for (before, after, mut alternate) in layers.configs {
        let off = matches!(alternate.get(b"BaseState"), Ok(Object::Name(state)) if state == b"OFF");
        if off {
            // The layers of the other inputs know nothing of this
            // configuration: they stay on under it.
            let mut on = match alternate.remove(b"ON") {
                Some(Object::Array(on)) => on,
                _ => Vec::new(),
            };
            on.extend_from_slice(&layers.groups[..before]);
            on.extend_from_slice(&layers.groups[after..]);
            alternate.set("ON", Object::Array(on));
        }
        configs.push(Object::Dictionary(alternate));
    }
    let mut properties = Dictionary::with_capacity(3);
    properties.set("OCGs", Object::Array(layers.groups));
    properties.set("D", config);
    if !configs.is_empty() {
        properties.set("Configs", Object::Array(configs));
    }
    catalog.set("OCProperties", document.add_object(properties));
}

/// Adds a name tree holding `entries` and returns its root. Long trees
/// are split into nodes of [`NAME_TREE_NODE_ENTRIES`].
fn write_name_tree<'a>(
    document: &mut Document<'a>,
    entries: impl ExactSizeIterator<Item = (Vec<u8>, Object<'a>)>,
) -> ObjectId {
    let text = |name: &[u8]| Object::String(name.to_vec(), StringFormat::Literal);
    let limits = |first: &[u8], last: &[u8]| Object::Array(vec![text(first), text(last)]);
    if entries.len() <= NAME_TREE_NODE_ENTRIES {
        let names = entries.flat_map(|(name, value)| [text(&name), value]);
        let root = Dictionary::from_iter([("Names", Object::Array(names.collect()))]);
        return document.add_object(root);
    }
    // Leaves first, then levels of intermediate nodes up to the root.
    let mut level: Vec<(Vec<u8>, Vec<u8>, ObjectId)> = Vec::new();
    let mut entries = entries.peekable();
    // Every pass takes at least one entry.
    while let Some((first, _)) = entries.peek() {
        let (first, mut last) = (first.clone(), first.clone());
        let mut names = Vec::with_capacity(NAME_TREE_NODE_ENTRIES * 2);
        for (name, value) in entries.by_ref().take(NAME_TREE_NODE_ENTRIES) {
            names.push(text(&name));
            names.push(value);
            last = name;
        }
        let leaf = Dictionary::from_iter([
            ("Names", Object::Array(names)),
            ("Limits", limits(&first, &last)),
        ]);
        level.push((first, last, document.add_object(leaf)));
    }
    // Every pass shrinks the level by the node size, which is above one.
    while level.len() > NAME_TREE_NODE_ENTRIES {
        let mut parents = Vec::with_capacity(level.len() / NAME_TREE_NODE_ENTRIES + 1);
        for nodes in level.chunks(NAME_TREE_NODE_ENTRIES) {
            let kids = nodes
                .iter()
                .map(|(_, _, id)| Object::Reference(*id))
                .collect();
            let (first, last) = (&nodes[0].0, &nodes[nodes.len() - 1].1);
            let node = Dictionary::from_iter([
                ("Kids", Object::Array(kids)),
                ("Limits", limits(first, last)),
            ]);
            parents.push((first.clone(), last.clone(), document.add_object(node)));
        }
        level = parents;
    }
    let kids = level
        .iter()
        .map(|(_, _, id)| Object::Reference(*id))
        .collect();
    document.add_object(Dictionary::from_iter([("Kids", Object::Array(kids))]))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn fresh_names_keep_the_encoding_of_the_name() {
        assert_eq!(fresh_name(b"a", 2, |name| name == b"a-2"), b"a-3");
        let wide = [0xFE, 0xFF, 0, b'a'];
        assert_eq!(
            fresh_name(&wide, 2, |_| false),
            [0xFE, 0xFF, 0, b'a', 0, b'-', 0, b'2']
        );
    }

    #[test]
    fn font_names_are_renamed_only_as_names() {
        let fonts = HashMap::from([(b"Helv".to_vec(), b"Helv-2".to_vec())]);
        let renamed = rename_fonts(b"0 g /Helv 12 Tf (/Helv \\) /Helv) Tj", &fonts).unwrap();
        assert_eq!(renamed, b"0 g /Helv-2 12 Tf (/Helv \\) /Helv) Tj");
        assert_eq!(rename_fonts(b"/Helvetica 9 Tf", &fonts), None);
        assert_eq!(
            rename_fonts(b"/He#6Cv 9 Tf", &fonts).unwrap(),
            b"/Helv-2 9 Tf"
        );
        let spaced = HashMap::from([(b"A B".to_vec(), b"A B-2".to_vec())]);
        assert_eq!(
            rename_fonts(b"/A#20B 9 Tf", &spaced).unwrap(),
            b"/A#20B-2 9 Tf"
        );
        assert_eq!(rename_fonts(b"(unclosed /Helv", &fonts), None);
        assert_eq!(rename_fonts(b"/Helv", &fonts).unwrap(), b"/Helv-2");
    }

    #[test]
    fn relative_addresses_are_resolved_against_the_base() {
        let base = b"https://example.org/docs/guide.html";
        let resolve = |address: &[u8]| absolute_address(base, address);
        assert_eq!(resolve(b"mailto:a@example.org"), None);
        assert_eq!(resolve(b"https://other.example/"), None);
        assert_eq!(
            resolve(b"page.html").unwrap(),
            b"https://example.org/docs/page.html"
        );
        assert_eq!(
            resolve(b"/top.html").unwrap(),
            b"https://example.org/top.html"
        );
        assert_eq!(
            resolve(b"#part").unwrap(),
            b"https://example.org/docs/guide.html#part"
        );
        assert_eq!(
            resolve(b"//cdn.example/x").unwrap(),
            b"https://cdn.example/x"
        );
        let bare = absolute_address(b"https://example.org", b"a.html").unwrap();
        assert_eq!(bare, b"https://example.org/a.html");
        assert_eq!(absolute_address(b"folder/", b"a b").unwrap(), b"folder/a b");
    }

    #[test]
    fn long_name_trees_are_split_into_sorted_nodes() {
        let mut document = Document::with_version("1.7");
        let count = NAME_TREE_NODE_ENTRIES * NAME_TREE_NODE_ENTRIES + 1;
        let entries: BTreeMap<Vec<u8>, Object<'_>> = (0..count)
            .map(|index| {
                (
                    format!("{index:06}").into_bytes(),
                    Object::Integer(index as i64),
                )
            })
            .collect();
        let root = write_name_tree(&mut document, entries.into_iter());
        let dict = document.get_dictionary(root).unwrap();
        assert!(!dict.has(b"Limits") && !dict.has(b"Names"));
        assert_eq!(dict.get(b"Kids").unwrap().as_array().unwrap().len(), 2);
        let read = read_name_tree(&document, &Object::Reference(root));
        assert_eq!(read.len(), count);
        assert!(read.is_sorted_by(|a, b| a.0 < b.0));
        let small = write_name_tree(
            &mut document,
            BTreeMap::from([(b"a".to_vec(), Object::Null)]).into_iter(),
        );
        assert!(document.get_dictionary(small).unwrap().has(b"Names"));
    }
}
