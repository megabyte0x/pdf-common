//! What PDF 2.0 lets the tags of a document say (ISO 32000-2 §14.7 and
//! §14.8): namespaces, pronunciation, references between elements, new
//! attributes, and links that lead to an element and not to a page.
//!
//! [`list_elements`] reads the tags of any document, one entry an element.
//! The other functions change one thing in a tree that is there already;
//! `pdfc-build` and `pdfc-ua` make trees. What is new in PDF 2.0 is refused
//! in an older document: see [`crate::pdf20::upgrade`].
//!
//! ```
//! use pdfc_ops::elements::{Alphabet, Pronunciation, list_elements, set_pronunciation};
//!
//! # fn demo(document: &mut pdfc_core::Document<'_>) -> Result<(), pdfc_ops::OpsError> {
//! for element in list_elements(document)? {
//!     if element.kind == "Span" && element.pronunciation.is_none() {
//!         let said = Pronunciation {
//!             alphabet: Alphabet::Ipa,
//!             phonemes: "təˈmeɪtoʊ".into(),
//!         };
//!         set_pronunciation(document, element.id, Some(&said))?;
//!     }
//! }
//! # Ok(())
//! # }
//! ```

use std::collections::{HashMap, HashSet};

use pdfc_core::{Decoded, Dictionary, Document, Object, ObjectId, StringFormat};

use crate::attach::{AttachmentOptions, new_file_specification};
use crate::error::invalid;
use crate::merge::MergeError;
use crate::nametree::{build_name_tree, read_name_tree};
use crate::pdf20::require_pdf20;
use crate::structure::{Kid, classify_kid, is_tagged, kids_of, tree_root, walk_elements};
use crate::text::{decode_text, encode_text};
use crate::{OpsError, OpsResult};

/// Most entries read of one list: references, attributes, namespaces.
const LIST_MAX: usize = 1 << 16;

/// The alphabet that a pronunciation is written in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Alphabet {
    /// The International Phonetic Alphabet, the default.
    Ipa,
    /// X-SAMPA, the same sounds in ASCII.
    XSampa,
    /// Pinyin, for Chinese.
    Pinyin,
    /// Wade-Giles, for Chinese.
    WadeGiles,
    /// Any other, by the name the file gives.
    Other(String),
}

impl Alphabet {
    fn read(name: &[u8]) -> Self {
        match name {
            b"ipa" => Self::Ipa,
            b"x-sampa" => Self::XSampa,
            b"zh-Latn-pinyin" => Self::Pinyin,
            b"zh-Latn-wadegile" => Self::WadeGiles,
            other => Self::Other(String::from_utf8_lossy(other).into_owned()),
        }
    }

    fn name(&self) -> &str {
        match self {
            Self::Ipa => "ipa",
            Self::XSampa => "x-sampa",
            Self::Pinyin => "zh-Latn-pinyin",
            Self::WadeGiles => "zh-Latn-wadegile",
            Self::Other(name) => name,
        }
    }
}

/// How the text of an element is said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pronunciation {
    /// The alphabet of [`Pronunciation::phonemes`].
    pub alphabet: Alphabet,
    /// The sounds.
    pub phonemes: String,
}

/// A set of attributes that one program or standard owns.
#[derive(Clone, Debug, PartialEq)]
pub struct Attributes {
    /// The owner (`/O`): `Layout`, `List`, `Table`, `Artifact`, `NSO` for
    /// attributes of a namespace, and so on.
    pub owner: String,
    /// The namespace, when the owner is `NSO`.
    pub namespace: Option<String>,
    /// The class of the class map that they come from, when they are not
    /// the element's own.
    pub class: Option<String>,
    /// The attributes, without the entries above.
    pub values: Dictionary<'static>,
}

/// One structure element.
#[derive(Clone, Debug, PartialEq)]
pub struct Element {
    /// Its object.
    pub id: ObjectId,
    /// The element it is in; `None` at the top.
    pub parent: Option<ObjectId>,
    /// Its type as written (`/S`), before any role map.
    pub kind: String,
    /// The namespace of its type. `None` is the default, the types of PDF
    /// 1.7.
    pub namespace: Option<String>,
    /// Its identifier (`/ID`).
    pub identifier: Option<Vec<u8>>,
    /// Its language, when it has one of its own.
    pub language: Option<String>,
    /// How its text is said.
    pub pronunciation: Option<Pronunciation>,
    /// The elements it refers to (`/Ref`), such as its footnote.
    pub refers_to: Vec<ObjectId>,
    /// Its attributes: its own, then those of its classes.
    pub attributes: Vec<Attributes>,
}

/// Why a tag tree cannot be used, in this module's terms.
fn unusable(error: MergeError) -> OpsError {
    match error {
        MergeError::Unsupported(_) => OpsError::Unsupported(
            "a structure tree past the limits or with elements that are not indirect objects",
        ),
        MergeError::Invalid(message) => invalid(message),
    }
}

fn root_of<'s, 'a>(document: &'s Document<'a>) -> OpsResult<(ObjectId, &'s Dictionary<'a>)> {
    tree_root(document).map_err(unusable)
}

fn text_of(document: &Document<'_>, dict: &Dictionary<'_>, key: &[u8]) -> Option<String> {
    let value = dict.get_deref(key, document).ok()?.as_str().ok()?;
    Some(decode_text(value))
}

fn name_of(document: &Document<'_>, dict: &Dictionary<'_>, key: &[u8]) -> Option<String> {
    let value = dict.get_deref(key, document).ok()?.as_name().ok()?;
    Some(String::from_utf8_lossy(value).into_owned())
}

/// The name of the namespace that `dict` refers to under `/NS`.
fn namespace_of(document: &Document<'_>, dict: &Dictionary<'_>) -> Option<String> {
    let namespace = dict.get_deref(b"NS", document).ok()?.as_dict().ok()?;
    text_of(document, namespace, b"NS")
}

/// One value or the items of an array.
fn one_or_many<'s, 'a>(document: &'s Document<'a>, value: &'s Object<'a>) -> &'s [Object<'a>] {
    match document.dereference(value) {
        Object::Array(items) => &items[..items.len().min(LIST_MAX)],
        _ => std::slice::from_ref(value),
    }
}

/// The attribute sets in `value`. Revision numbers beside them, which PDF
/// 2.0 retired, are passed over.
fn read_attributes(
    document: &Document<'_>,
    value: &Object<'_>,
    class: Option<&str>,
    out: &mut Vec<Attributes>,
) {
    for item in one_or_many(document, value) {
        let dict = match document.dereference(item) {
            Object::Dictionary(dict) => dict,
            Object::Stream(stream) => &stream.dict,
            _ => continue,
        };
        let mut values = dict.clone().into_owned();
        values.remove(b"O");
        let namespace = namespace_of(document, dict);
        if namespace.is_some() {
            values.remove(b"NS");
        }
        out.push(Attributes {
            owner: name_of(document, dict, b"O").unwrap_or_default(),
            namespace,
            class: class.map(str::to_owned),
            values,
        });
    }
}

/// The structure elements of a document, in reading order, each before the
/// ones in it. Empty for a document without tags.
///
/// # Errors
/// [`OpsError::Unsupported`] for a tree past the limits of
/// [`crate::structure`] or with elements that are not indirect objects.
pub fn list_elements(document: &Document<'_>) -> OpsResult<Vec<Element>> {
    if !is_tagged(document) {
        return Ok(Vec::new());
    }
    let (_, tree) = root_of(document)?;
    let (nodes, _) = walk_elements(document, tree, true, |_, _, _| {}).map_err(unusable)?;
    let classes = tree.get_deref(b"ClassMap", document);
    let classes = classes.and_then(Object::as_dict).ok();
    let mut elements = Vec::with_capacity(nodes.len());
    for node in &nodes {
        let Ok(dict) = document.get_dictionary(node.id) else {
            continue;
        };
        let mut attributes = Vec::new();
        if let Ok(value) = dict.get(b"A") {
            read_attributes(document, value, None, &mut attributes);
        }
        if let (Ok(value), Some(classes)) = (dict.get(b"C"), classes) {
            for class in one_or_many(document, value) {
                let Ok(name) = document.dereference(class).as_name() else {
                    continue;
                };
                if let Ok(value) = classes.get(name) {
                    let name = String::from_utf8_lossy(name);
                    read_attributes(document, value, Some(&name), &mut attributes);
                }
            }
        }
        let phonemes = text_of(document, dict, b"Phoneme");
        let alphabet = dict.get_deref(b"PhoneticAlphabet", document);
        let alphabet = alphabet.and_then(Object::as_name).map(Alphabet::read);
        let refers_to = dict.get(b"Ref").map(|value| {
            let items = one_or_many(document, value).iter();
            items.filter_map(|item| item.as_reference().ok()).collect()
        });
        let identifier = dict.get_deref(b"ID", document).and_then(Object::as_str);
        elements.push(Element {
            id: node.id,
            parent: node.parent.map(|parent| nodes[parent].id),
            kind: name_of(document, dict, b"S").unwrap_or_default(),
            namespace: namespace_of(document, dict),
            identifier: identifier.ok().map(<[u8]>::to_vec),
            language: text_of(document, dict, b"Lang"),
            pronunciation: phonemes.map(|phonemes| Pronunciation {
                alphabet: alphabet.unwrap_or(Alphabet::Ipa),
                phonemes,
            }),
            refers_to: refers_to.unwrap_or_default(),
            attributes,
        });
    }
    Ok(elements)
}

// ----- changing one element ---------------------------------------------------

/// The dictionary of a structure element.
fn element_mut<'d, 'a>(
    document: &'d mut Document<'a>,
    element: ObjectId,
) -> OpsResult<&'d mut Dictionary<'a>> {
    document
        .get_dictionary_mut(element)
        .ok()
        .filter(|dict| dict.has(b"S") && dict.has(b"P"))
        .ok_or_else(|| invalid("the object is not a structure element"))
}

/// Says how the text of `element` is pronounced, or with `None` no longer
/// does.
///
/// # Errors
/// [`OpsError::Invalid`] when the object is no structure element,
/// when there are no phonemes or no alphabet;
/// [`OpsError::Unsupported`] below PDF 2.0.
pub fn set_pronunciation(
    document: &mut Document<'_>,
    element: ObjectId,
    pronunciation: Option<&Pronunciation>,
) -> OpsResult<()> {
    require_pdf20(document)?;
    let dict = element_mut(document, element)?;
    let Some(pronunciation) = pronunciation else {
        dict.remove(b"Phoneme");
        dict.remove(b"PhoneticAlphabet");
        return Ok(());
    };
    if pronunciation.phonemes.is_empty() || pronunciation.alphabet.name().is_empty() {
        return Err(invalid("a pronunciation needs phonemes and an alphabet"));
    }
    let phonemes = encode_text(&pronunciation.phonemes);
    dict.set("Phoneme", Object::String(phonemes, StringFormat::Literal));
    let alphabet = pronunciation.alphabet.name().to_owned();
    dict.set("PhoneticAlphabet", Object::name(alphabet));
    Ok(())
}

/// Makes `element` refer to `others`, such as a mark in the text to its
/// footnote, in place of what it referred to. For a note the reference
/// goes both ways: call it for each of the two.
///
/// # Errors
/// [`OpsError::Invalid`] when one of the objects is no structure
/// element; [`OpsError::Unsupported`] below PDF 2.0.
pub fn set_references(
    document: &mut Document<'_>,
    element: ObjectId,
    others: &[ObjectId],
) -> OpsResult<()> {
    require_pdf20(document)?;
    for &other in others {
        element_mut(document, other)?;
    }
    let dict = element_mut(document, element)?;
    if others.is_empty() {
        dict.remove(b"Ref");
    } else {
        let items = others.iter().copied().map(Object::Reference);
        dict.set("Ref", Object::Array(items.collect()));
    }
    Ok(())
}

/// The identifier of `element`, which gets one when it has none.
///
/// # Errors
/// [`OpsError::Invalid`] when the object is no structure element.
pub fn identify(document: &mut Document<'_>, element: ObjectId) -> OpsResult<Vec<u8>> {
    element_mut(document, element)?;
    let dict = document.get_dictionary(element)?;
    if let Ok(identifier) = dict.get_deref(b"ID", document).and_then(Object::as_str) {
        return Ok(identifier.to_vec());
    }
    let (root, tree) = root_of(document)?;
    let mut entries: Vec<(Vec<u8>, Object<'static>)> = match tree.get(b"IDTree") {
        Ok(ids) => read_name_tree(document, ids)
            .into_iter()
            .filter_map(|(id, value)| Some((id, value.as_reference().ok()?.into())))
            .collect(),
        Err(_) => Vec::new(),
    };
    // The identifiers in use are those of the elements, listed or not.
    let used: HashSet<&[u8]> = document
        .objects
        .values()
        .filter_map(|object| {
            let dict = object.as_dict().ok().filter(|dict| dict.has(b"S"))?;
            dict.get_deref(b"ID", document).ok()?.as_str().ok()
        })
        .chain(entries.iter().map(|(id, _)| id.as_slice()))
        .collect();
    let mut number = element.0;
    let mut identifier = format!("element-{number}").into_bytes();
    while used.contains(identifier.as_slice()) {
        number = number.wrapping_add(1);
        identifier = format!("element-{number}").into_bytes();
    }
    entries.push((identifier.clone(), element.into()));
    let ids = document.add_object(build_name_tree(entries));
    document.get_dictionary_mut(root)?.set("IDTree", ids);
    let own = Object::String(identifier.clone(), StringFormat::Literal);
    element_mut(document, element)?.set("ID", own);
    Ok(identifier)
}

/// Where text stands against its line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextPosition {
    /// On the line.
    Normal,
    /// Raised.
    Superscript,
    /// Lowered.
    Subscript,
}

/// An attribute to give an element with [`set_attribute`].
#[derive(Clone, Debug, PartialEq)]
pub enum Attribute<'v> {
    /// The text is raised or lowered (`Layout`, `/TextPosition`).
    TextPosition(TextPosition),
    /// The list goes on after this one (`List`, `/ContinuedList`).
    ContinuedList(bool),
    /// The list goes on from the given one, which gets an identifier when
    /// it has none (`List`, `/ContinuedList` and `/ContinuedFrom`).
    ContinuedFrom(ObjectId),
    /// A short form of a header cell, to read out before each cell of its
    /// row or column (`Table`, `/Short`).
    ShortHeader(&'v str),
    /// What a piece of decoration that has a tag is (`Artifact`), such as
    /// `Pagination` and `PageNum`.
    Artifact {
        /// `Pagination`, `Layout`, `Page` or `Inline`.
        kind: &'v str,
        /// `Header`, `Footer`, `Watermark`, `PageNum`, `Bates`, `LineNum`
        /// or `Redaction`.
        subtype: Option<&'v str>,
    },
    /// Any attribute of a standard owner, such as `Layout` with
    /// `/TextAlign`.
    Of {
        /// The owner (`/O`).
        owner: &'v str,
        /// The attribute.
        key: &'v str,
        /// Its value.
        value: Object<'static>,
    },
    /// An attribute that a namespace defines (owner `NSO`). The namespace
    /// must be declared, see [`add_namespace`].
    InNamespace {
        /// The name of the namespace.
        namespace: &'v str,
        /// The attribute.
        key: &'v str,
        /// Its value.
        value: Object<'static>,
    },
}

/// Gives `element` an attribute, in place of its own value of the same
/// attribute. Attributes that come from a class stay with the class.
///
/// # Errors
/// [`OpsError::Invalid`] when the object is no structure element,
/// for an empty name and for a namespace that is not declared;
/// [`OpsError::Unsupported`] below PDF 2.0, except for
/// [`Attribute::Of`].
pub fn set_attribute(
    document: &mut Document<'_>,
    element: ObjectId,
    attribute: &Attribute<'_>,
) -> OpsResult<()> {
    element_mut(document, element)?;
    if !matches!(attribute, Attribute::Of { .. }) {
        require_pdf20(document)?;
    }
    let mut namespace_id = None;
    let (owner, entries): (&str, Vec<(&str, Object<'static>)>) = match attribute {
        Attribute::TextPosition(position) => {
            let name = match position {
                TextPosition::Normal => "Normal",
                TextPosition::Superscript => "Sup",
                TextPosition::Subscript => "Sub",
            };
            ("Layout", vec![("TextPosition", Object::name(name))])
        }
        Attribute::ContinuedList(goes_on) => {
            ("List", vec![("ContinuedList", Object::Boolean(*goes_on))])
        }
        Attribute::ContinuedFrom(before) => {
            let before = identify(document, *before)?;
            let before = Object::String(before, StringFormat::Literal);
            (
                "List",
                vec![
                    ("ContinuedList", Object::Boolean(true)),
                    ("ContinuedFrom", before),
                ],
            )
        }
        Attribute::ShortHeader(short) => {
            let short = Object::String(encode_text(short), StringFormat::Literal);
            ("Table", vec![("Short", short)])
        }
        Attribute::Artifact { kind, subtype } => {
            let mut entries = vec![("Type", Object::name((*kind).to_owned()))];
            if let Some(subtype) = subtype {
                entries.push(("Subtype", Object::name((*subtype).to_owned())));
            }
            ("Artifact", entries)
        }
        Attribute::Of { owner, key, value } => (*owner, vec![(*key, value.clone())]),
        Attribute::InNamespace {
            namespace,
            key,
            value,
        } => {
            let known = declared(document, namespace)
                .ok_or_else(|| invalid("the namespace of the attribute is not declared"))?;
            namespace_id = Some(known);
            ("NSO", vec![(*key, value.clone())])
        }
    };
    if owner.is_empty() || entries.iter().any(|(key, _)| key.is_empty()) {
        return Err(invalid("an attribute needs an owner and a name"));
    }

    // The element's own sets become direct dictionaries, so that a set it
    // shares with other elements stays as it is for them.
    let dict = document.get_dictionary(element)?;
    let mut sets: Vec<Object<'_>> = match dict.get(b"A") {
        Ok(value) => one_or_many(document, value)
            .iter()
            .filter_map(|item| match document.dereference(item) {
                // A set with a stream keeps it.
                Object::Stream(_) => Some(item.clone()),
                own @ Object::Dictionary(_) => Some(own.clone()),
                _ => None,
            })
            .collect(),
        Err(_) => Vec::new(),
    };
    let same_owner = |set: &Object<'_>| {
        let Object::Dictionary(set) = set else {
            return false;
        };
        let namespace = set.get(b"NS").and_then(Object::as_reference).ok();
        set.get(b"O").and_then(Object::as_name).ok() == Some(owner.as_bytes())
            && (namespace_id.is_none() || namespace == namespace_id)
    };
    let at = sets.iter().position(same_owner).unwrap_or(sets.len());
    if at == sets.len() {
        let mut set = Dictionary::with_capacity(entries.len() + 2);
        set.set("O", Object::name(owner.to_owned()));
        if let Some(namespace) = namespace_id {
            set.set("NS", namespace);
        }
        sets.push(Object::Dictionary(set));
    }
    if let Object::Dictionary(set) = &mut sets[at] {
        for (key, value) in entries {
            set.set(key, value);
        }
    }
    let value = match <[Object<'_>; 1]>::try_from(sets) {
        Ok([only]) => only,
        Err(sets) => Object::Array(sets),
    };
    element_mut(document, element)?.set("A", value);
    Ok(())
}

// ----- namespaces -------------------------------------------------------------

/// What a type of a namespace stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleTarget {
    /// The other type.
    pub kind: String,
    /// Its namespace. `None` is the default, the types of PDF 1.7.
    pub namespace: Option<String>,
}

/// A namespace that a document declares: a set of element types and
/// attributes with a name of its own.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Namespace {
    /// Its name, usually a URI.
    pub name: String,
    /// What its types stand for in other namespaces, for a reader that
    /// does not know them.
    pub roles: Vec<(String, RoleTarget)>,
    /// Whether it carries a schema. It is kept, and not written here.
    pub has_schema: bool,
}

/// The namespaces with their objects.
fn namespace_objects(document: &Document<'_>) -> Vec<(ObjectId, String)> {
    let Ok((_, tree)) = tree_root(document) else {
        return Vec::new();
    };
    let items = tree.get(b"Namespaces");
    let items = items.map_or(&[][..], |items| one_or_many(document, items));
    items
        .iter()
        .filter_map(|item| {
            let id = item.as_reference().ok()?;
            let dict = document.get_dictionary(id).ok()?;
            Some((id, text_of(document, dict, b"NS")?))
        })
        .collect()
}

fn declared(document: &Document<'_>, name: &str) -> Option<ObjectId> {
    let known = namespace_objects(document);
    known.iter().find(|(_, own)| own == name).map(|(id, _)| *id)
}

/// The namespaces that a document declares.
#[must_use]
pub fn list_namespaces(document: &Document<'_>) -> Vec<Namespace> {
    let read = |(id, name): (ObjectId, String)| {
        let dict = document.get_dictionary(id).ok()?;
        let map = dict.get_deref(b"RoleMapNS", document);
        let map = map.and_then(Object::as_dict).ok();
        let roles = map.into_iter().flat_map(Dictionary::iter);
        let roles = roles.filter_map(|(kind, target)| {
            let kind = String::from_utf8_lossy(kind).into_owned();
            let named = |value: &Object<'_>| {
                let name = document.dereference(value).as_name().ok()?;
                Some(String::from_utf8_lossy(name).into_owned())
            };
            let target = match document.dereference(target) {
                Object::Array(items) => RoleTarget {
                    kind: named(items.first()?)?,
                    namespace: items
                        .get(1)
                        .and_then(|space| document.dereference(space).as_dict().ok())
                        .and_then(|space| text_of(document, space, b"NS")),
                },
                other => RoleTarget {
                    kind: named(other)?,
                    namespace: None,
                },
            };
            Some((kind, target))
        });
        Some(Namespace {
            name,
            roles: roles.collect(),
            has_schema: dict.has(b"Schema"),
        })
    };
    namespace_objects(document)
        .into_iter()
        .filter_map(read)
        .collect()
}

/// Declares a namespace. One of the same name that is there already keeps
/// its roles and gets the new ones.
///
/// # Errors
/// [`OpsError::Invalid`] for an empty name, for a role in a
/// namespace that is not declared and for a document without tags;
/// [`OpsError::Unsupported`] below PDF 2.0.
pub fn add_namespace(document: &mut Document<'_>, namespace: &Namespace) -> OpsResult<ObjectId> {
    require_pdf20(document)?;
    if namespace.name.is_empty() || namespace.roles.iter().any(|(kind, _)| kind.is_empty()) {
        return Err(invalid("a namespace and its types need names"));
    }
    if !is_tagged(document) {
        return Err(invalid("the document has no tags"));
    }
    let (root, tree) = root_of(document)?;
    let mut spaces: Vec<Object<'_>> = match tree.get(b"Namespaces") {
        Ok(items) => one_or_many(document, items).to_vec(),
        Err(_) => Vec::new(),
    };
    let known: HashMap<String, ObjectId> = namespace_objects(document)
        .into_iter()
        .map(|(id, name)| (name, id))
        .collect();
    let own = known.get(&namespace.name).copied();
    let id = own.unwrap_or_else(|| document.new_object_id());
    let mut roles = Vec::with_capacity(namespace.roles.len());
    for (kind, target) in &namespace.roles {
        let name = Object::name(target.kind.clone());
        let value = match &target.namespace {
            None => name,
            Some(space) => {
                let space = if *space == namespace.name {
                    id
                } else {
                    *known.get(space).ok_or_else(|| {
                        invalid("a role leads to a namespace that is not declared")
                    })?
                };
                Object::Array(vec![name, space.into()])
            }
        };
        roles.push((kind.clone(), value));
    }
    if own.is_none() {
        let mut dict = Dictionary::with_capacity(3);
        dict.set("Type", Object::name("Namespace"));
        let name = Object::String(encode_text(&namespace.name), StringFormat::Literal);
        dict.set("NS", name);
        document.objects.insert(id, Object::Dictionary(dict));
        spaces.push(id.into());
        let spaces = Object::Array(spaces);
        document.get_dictionary_mut(root)?.set("Namespaces", spaces);
    }
    if !roles.is_empty() {
        let dict = document.get_dictionary(id)?;
        let map = dict.get_deref(b"RoleMapNS", document);
        let mut map = map.and_then(Object::as_dict).cloned().unwrap_or_default();
        for (kind, value) in roles {
            map.set(kind, value);
        }
        document.get_dictionary_mut(id)?.set("RoleMapNS", map);
    }
    Ok(id)
}

/// Changes the type of `element`: `kind` in `namespace`, or in the default
/// namespace with `None`.
///
/// # Errors
/// [`OpsError::Invalid`] when the object is no structure element,
/// for an empty type and for a namespace that is not declared;
/// [`OpsError::Unsupported`] for a namespace below PDF 2.0.
pub fn set_kind(
    document: &mut Document<'_>,
    element: ObjectId,
    kind: &str,
    namespace: Option<&str>,
) -> OpsResult<()> {
    if kind.is_empty() {
        return Err(invalid("a structure element needs a type"));
    }
    let namespace = match namespace {
        Some(name) => {
            require_pdf20(document)?;
            let known = declared(document, name);
            Some(known.ok_or_else(|| invalid("the namespace of the type is not declared"))?)
        }
        None => None,
    };
    let dict = element_mut(document, element)?;
    dict.set("S", Object::name(kind.to_owned()));
    match namespace {
        Some(namespace) => dict.set("NS", namespace),
        None => {
            dict.remove(b"NS");
        }
    }
    Ok(())
}

// ----- pronunciation lexicons -------------------------------------------------

/// The pronunciation lexicons of a document: files in the Pronunciation
/// Lexicon Specification of the W3C, in the order a reader asks them.
#[must_use]
pub fn pronunciation_lexicons(document: &Document<'_>) -> Vec<Vec<u8>> {
    let Ok((_, tree)) = tree_root(document) else {
        return Vec::new();
    };
    let items = tree.get(b"PronunciationLexicon");
    let items = items.map_or(&[][..], |items| one_or_many(document, items));
    items
        .iter()
        .filter_map(|item| {
            let spec = document.dereference(item).as_dict().ok()?;
            let files = spec.get_deref(b"EF", document).ok()?.as_dict().ok()?;
            let file = files.get_deref(b"UF", document);
            let file = file.or_else(|_| files.get_deref(b"F", document)).ok()?;
            match file.as_stream().ok()?.decoded_content().ok()? {
                Decoded::Data(data) => Some(data),
                Decoded::Image { .. } => None,
            }
        })
        .collect()
}

/// Adds a pronunciation lexicon (`lexicon`, an XML file in the W3C's
/// format, whose contents are not checked) after those that are there.
///
/// # Errors
/// [`OpsError::Invalid`] for an empty name and a document without
/// tags; [`OpsError::Unsupported`] below PDF 2.0.
pub fn add_pronunciation_lexicon(
    document: &mut Document<'_>,
    name: &str,
    lexicon: &[u8],
) -> OpsResult<()> {
    require_pdf20(document)?;
    if !is_tagged(document) {
        return Err(invalid("the document has no tags"));
    }
    let options = AttachmentOptions {
        mime_type: Some("application/pls+xml".to_owned()),
        ..AttachmentOptions::default()
    };
    let spec = new_file_specification(document, name, lexicon, &options)?;
    let (root, tree) = root_of(document)?;
    let mut items: Vec<Object<'_>> = match tree.get(b"PronunciationLexicon") {
        Ok(items) => one_or_many(document, items).to_vec(),
        Err(_) => Vec::new(),
    };
    items.push(spec.into());
    let tree = document.get_dictionary_mut(root)?;
    tree.set("PronunciationLexicon", Object::Array(items));
    Ok(())
}

// ----- destinations -----------------------------------------------------------

/// The page that shows the start of `element`.
fn page_of(document: &Document<'_>, element: ObjectId) -> Option<ObjectId> {
    let mut pending = vec![(element, None)];
    let mut seen = HashSet::new();
    while let Some((element, page)) = pending.pop() {
        if !seen.insert(element) {
            continue;
        }
        let dict = document.get_dictionary(element).ok()?;
        let page = dict.get(b"Pg").and_then(Object::as_reference).ok().or(page);
        // The kids go on the stack from the back, up to the first content.
        let mut below = Vec::new();
        for kid in kids_of(document, dict) {
            match classify_kid(document, kid, page).ok()? {
                Kid::Element(kid) => below.push((kid, page)),
                Kid::Content(page) if below.is_empty() && page.is_some() => return page,
                Kid::Content(_) | Kid::Nothing => {}
            }
        }
        pending.extend(below.into_iter().rev());
    }
    None
}

/// An action that takes the reader to `element` (a structure destination,
/// `/SD`). Readers that do not know these go to the page that shows it.
/// Use the result as the `/A` of a link or bookmark.
///
/// # Errors
/// [`OpsError::Invalid`] when the object is no structure element or
/// nothing in it is on a page; [`OpsError::Unsupported`] below PDF
/// 2.0.
pub fn go_to_element_action(
    document: &Document<'_>,
    element: ObjectId,
) -> OpsResult<Dictionary<'static>> {
    require_pdf20(document)?;
    let is_element = document
        .get_dictionary(element)
        .is_ok_and(|dict| dict.has(b"S") && dict.has(b"P"));
    if !is_element {
        return Err(invalid("the object is not a structure element"));
    }
    let page = page_of(document, element)
        .ok_or_else(|| invalid("nothing of the structure element is on a page"))?;
    let fit = |target: ObjectId| Object::Array(vec![target.into(), Object::name("Fit")]);
    let mut action = Dictionary::with_capacity(4);
    action.set("Type", Object::name("Action"));
    action.set("S", Object::name("GoTo"));
    action.set("D", fit(page));
    action.set("SD", fit(element));
    Ok(action)
}

/// An action that opens the PDF `file` at the element with `identifier`
/// (see [`identify`]). Readers that do not know such destinations open it
/// at `page`, counted from 0.
///
/// # Errors
/// [`OpsError::Invalid`] for an empty name or identifier.
pub fn go_to_element_in_file_action(
    file: &str,
    identifier: &[u8],
    page: u32,
) -> OpsResult<Dictionary<'static>> {
    if file.is_empty() || identifier.is_empty() {
        return Err(invalid(
            "a link to another file needs its name and an identifier",
        ));
    }
    let name = || Object::String(encode_text(file), StringFormat::Literal);
    let mut spec = Dictionary::with_capacity(3);
    spec.set("Type", Object::name("Filespec"));
    spec.set("F", name());
    spec.set("UF", name());
    let fit = |target: Object<'static>| Object::Array(vec![target, Object::name("Fit")]);
    let mut action = Dictionary::with_capacity(5);
    action.set("Type", Object::name("Action"));
    action.set("S", Object::name("GoToR"));
    action.set("F", spec);
    action.set("D", fit(Object::Integer(page.into())));
    let identifier = Object::String(identifier.to_vec(), StringFormat::Literal);
    action.set("SD", fit(identifier));
    Ok(action)
}

/// The element that a `GoTo` action or a destination dictionary leads to,
/// when it names one.
#[must_use]
pub fn action_element(document: &Document<'_>, action: &Dictionary<'_>) -> Option<ObjectId> {
    let destination = action.get_deref(b"SD", document).ok()?.as_array().ok()?;
    destination.first()?.as_reference().ok()
}
