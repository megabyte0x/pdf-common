//! Collections, also called portfolios (ISO 32000-2 §12.3.5): a document
//! whose attachments are presented as a list of files, with columns,
//! a sort order and, since PDF 2.0, folders, colours and a split view.
//!
//! The files themselves are ordinary attachments ([`crate::attach`]). A
//! file sits in a folder when its attachment name starts with the
//! folder's number in angle brackets ([`folder_key`]).

use std::collections::HashSet;

use pdfc_core::{Dictionary, Document, Object, ObjectId};

use crate::doc::catalog_id;
use crate::error::{OpsError, OpsResult, invalid};
use crate::nametree::read_name_tree;
use crate::pdf20::require_pdf20;
use crate::text::{decode_text, text_object_for};

/// Most columns in a collection.
pub const COLLECTION_FIELDS_MAX: usize = 1_024;
/// Most folders in a collection.
pub const COLLECTION_FOLDERS_MAX: usize = 1 << 16;
/// Deepest folder nesting. The root folder is at depth 1.
pub const COLLECTION_FOLDER_DEPTH_MAX: usize = 64;

/// How a reader first shows the collection (`/View`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum View {
    /// A table with one row per file and the columns of the schema.
    #[default]
    Details,
    /// One tile per file.
    Tile,
    /// The list is hidden at first.
    Hidden,
    /// A custom navigator. Read only: [`write_collection`] refuses it.
    Custom,
}

/// What a column shows (`/Subtype` of a collection field).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum FieldKind {
    /// Text taken from each file's collection item.
    #[default]
    Text,
    /// A date taken from each file's collection item.
    Date,
    /// A number taken from each file's collection item.
    Number,
    /// The file name.
    FileName,
    /// The file's description.
    Description,
    /// The file's modification date.
    ModDate,
    /// The file's creation date.
    CreationDate,
    /// The file's size.
    Size,
    /// The file's compressed size (PDF 2.0).
    CompressedSize,
}

impl FieldKind {
    fn name(self) -> &'static str {
        match self {
            Self::Text => "S",
            Self::Date => "D",
            Self::Number => "N",
            Self::FileName => "F",
            Self::Description => "Desc",
            Self::ModDate => "ModDate",
            Self::CreationDate => "CreationDate",
            Self::Size => "Size",
            Self::CompressedSize => "CompressedSize",
        }
    }

    fn from_name(name: &[u8]) -> Option<Self> {
        Some(match name {
            b"S" => Self::Text,
            b"D" => Self::Date,
            b"N" => Self::Number,
            b"F" => Self::FileName,
            b"Desc" => Self::Description,
            b"ModDate" => Self::ModDate,
            b"CreationDate" => Self::CreationDate,
            b"Size" => Self::Size,
            b"CompressedSize" => Self::CompressedSize,
            _ => return None,
        })
    }
}

/// One column of the collection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    /// The key that collection items and the sort order use.
    pub key: String,
    /// What the column shows.
    pub kind: FieldKind,
    /// The column heading.
    pub label: String,
    /// The column's position relative to the others, if given. A column
    /// written without one gets its place in [`Collection::fields`].
    pub order: Option<i64>,
    /// Whether the column is shown at first.
    pub visible: bool,
    /// Whether a reader may let the user edit the value.
    pub editable: bool,
}

impl Field {
    /// A visible, read-only column.
    #[must_use]
    pub fn new(key: impl Into<String>, kind: FieldKind, label: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            kind,
            label: label.into(),
            order: None,
            visible: true,
            editable: false,
        }
    }
}

/// One key of the sort order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SortKey {
    /// The key of a column.
    pub key: String,
    /// Smallest first.
    pub ascending: bool,
}

/// Colours of the collection view, each RGB from 0 to 1 (PDF 2.0).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Colors {
    /// Background of the view.
    pub background: Option<[f64; 3]>,
    /// Background of a file's card.
    pub card_background: Option<[f64; 3]>,
    /// Border of a file's card.
    pub card_border: Option<[f64; 3]>,
    /// Main text.
    pub primary_text: Option<[f64; 3]>,
    /// Secondary text.
    pub secondary_text: Option<[f64; 3]>,
}

/// How the window is split between the file list and the open file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum SplitDirection {
    /// Side by side.
    #[default]
    Horizontal,
    /// One above the other.
    Vertical,
    /// Not split: the list fills the window.
    None,
}

/// The split view of a collection (PDF 2.0).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Split {
    /// The direction of the split.
    pub direction: SplitDirection,
    /// Where the split bar starts, as a percentage (0 to 100) of the
    /// window, if given.
    pub position: Option<f64>,
}

/// A folder of the collection (PDF 2.0).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Folder {
    /// The folder's number, unique in the collection. Files in this
    /// folder have attachment names that start with `<id>`.
    pub id: u32,
    /// The folder's name. Sibling folders have different names.
    pub name: String,
    /// The folder's description, if any.
    pub description: Option<String>,
    /// Sub-folders.
    pub children: Vec<Folder>,
}

/// A collection.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Collection {
    /// How the collection is shown at first.
    pub view: View,
    /// The attachment name of the file to open at first, if any.
    pub initial_document: Option<String>,
    /// The columns. [`read_collection`] returns them sorted by
    /// [`Field::order`], then by key.
    pub fields: Vec<Field>,
    /// The sort order, most significant key first.
    pub sort: Vec<SortKey>,
    /// Colours (PDF 2.0).
    pub colors: Option<Colors>,
    /// Split view (PDF 2.0).
    pub split: Option<Split>,
    /// The root folder (PDF 2.0). Files whose attachment name has no
    /// folder prefix are in the root folder.
    pub folders: Option<Folder>,
}

/// The attachment name of the file `file_name` in the folder numbered
/// `folder`.
#[must_use]
pub fn folder_key(folder: u32, file_name: &str) -> String {
    format!("<{folder}>{file_name}")
}

/// Splits an attachment name into its folder number, if it has one, and
/// the file name.
#[must_use]
pub fn split_folder_key(name: &str) -> (Option<u32>, &str) {
    name.strip_prefix('<')
        .and_then(|rest| rest.split_once('>'))
        .and_then(|(id, file)| id.parse().ok().map(|id| (Some(id), file)))
        .unwrap_or((None, name))
}

fn collection_dictionary<'s, 'a>(document: &'s Document<'a>) -> Option<&'s Dictionary<'a>> {
    let catalog = document.catalog().ok()?;
    document
        .dereference(catalog.get(b"Collection").ok()?)
        .as_dict()
        .ok()
}

fn sub_dictionary<'s, 'a>(
    document: &'s Document<'a>,
    dict: &'s Dictionary<'a>,
    key: &[u8],
) -> Option<&'s Dictionary<'a>> {
    document.dereference(dict.get(key).ok()?).as_dict().ok()
}

fn text_of(document: &Document<'_>, dict: &Dictionary<'_>, key: &[u8]) -> Option<String> {
    dict.get(key)
        .map(|value| document.dereference(value))
        .and_then(Object::as_str)
        .ok()
        .map(decode_text)
}

fn color_of(document: &Document<'_>, dict: &Dictionary<'_>, key: &[u8]) -> Option<[f64; 3]> {
    let array = document.dereference(dict.get(key).ok()?).as_array().ok()?;
    let [r, g, b] = array.as_slice() else {
        return None;
    };
    Some([r.as_f64().ok()?, g.as_f64().ok()?, b.as_f64().ok()?])
}

/// Reads the collection. A document that is not one yields `None`.
///
/// # Errors
/// [`OpsError::Limit`] above [`COLLECTION_FIELDS_MAX`] columns,
/// [`COLLECTION_FOLDERS_MAX`] folders or [`COLLECTION_FOLDER_DEPTH_MAX`]
/// levels; [`OpsError::Invalid`] when the folders loop back on themselves.
pub fn read_collection(document: &Document<'_>) -> OpsResult<Option<Collection>> {
    let Some(dict) = collection_dictionary(document) else {
        return Ok(None);
    };
    let view = match dict.get(b"View").and_then(Object::as_name) {
        Ok(b"T") => View::Tile,
        Ok(b"H") => View::Hidden,
        Ok(b"C") => View::Custom,
        _ => View::Details,
    };
    let mut fields = Vec::new();
    if let Some(schema) = sub_dictionary(document, dict, b"Schema") {
        if schema.len() > COLLECTION_FIELDS_MAX {
            return Err(OpsError::Limit("collection columns"));
        }
        for (key, value) in schema.iter() {
            let Ok(field) = document.dereference(value).as_dict() else {
                continue;
            };
            let Some(kind) = field
                .get(b"Subtype")
                .and_then(Object::as_name)
                .ok()
                .and_then(FieldKind::from_name)
            else {
                continue;
            };
            let flag = |key: &[u8], default: bool| {
                field.get(key).and_then(Object::as_bool).unwrap_or(default)
            };
            fields.push(Field {
                key: String::from_utf8_lossy(key).into_owned(),
                kind,
                label: text_of(document, field, b"N").unwrap_or_default(),
                order: field.get(b"O").and_then(Object::as_i64).ok(),
                visible: flag(b"V", true),
                editable: flag(b"E", false),
            });
        }
        fields.sort_by(|a, b| {
            (a.order.is_none(), a.order, &a.key).cmp(&(b.order.is_none(), b.order, &b.key))
        });
    }
    let colors = sub_dictionary(document, dict, b"Colors").map(|colors| Colors {
        background: color_of(document, colors, b"Background"),
        card_background: color_of(document, colors, b"CardBackground"),
        card_border: color_of(document, colors, b"CardBorder"),
        primary_text: color_of(document, colors, b"PrimaryText"),
        secondary_text: color_of(document, colors, b"SecondaryText"),
    });
    let split = sub_dictionary(document, dict, b"Split").map(|split| Split {
        direction: match split.get(b"Direction").and_then(Object::as_name) {
            Ok(b"V") => SplitDirection::Vertical,
            Ok(b"N") => SplitDirection::None,
            _ => SplitDirection::Horizontal,
        },
        position: split.get(b"Position").and_then(Object::as_f64).ok(),
    });
    let folders = match dict.get(b"Folders").and_then(Object::as_reference) {
        Ok(root) => {
            let mut seen = HashSet::new();
            Some(read_folder(document, root, &mut seen, 1)?)
        }
        Err(_) => None,
    };
    Ok(Some(Collection {
        view,
        initial_document: text_of(document, dict, b"D"),
        fields,
        sort: read_sort(document, dict),
        colors,
        split,
        folders,
    }))
}

fn read_sort(document: &Document<'_>, dict: &Dictionary<'_>) -> Vec<SortKey> {
    let Some(sort) = sub_dictionary(document, dict, b"Sort") else {
        return Vec::new();
    };
    let keys: Vec<&[u8]> = match sort.get(b"S").map(|value| document.dereference(value)) {
        Ok(Object::Name(name)) => vec![name.as_slice()],
        Ok(Object::Array(names)) => names.iter().filter_map(|n| n.as_name().ok()).collect(),
        _ => Vec::new(),
    };
    let directions: Vec<bool> = match sort.get(b"A").map(|value| document.dereference(value)) {
        Ok(Object::Boolean(ascending)) => vec![*ascending; keys.len()],
        Ok(Object::Array(flags)) => flags.iter().filter_map(|f| f.as_bool().ok()).collect(),
        _ => Vec::new(),
    };
    keys.into_iter()
        .take(COLLECTION_FIELDS_MAX)
        .enumerate()
        .map(|(index, key)| SortKey {
            key: String::from_utf8_lossy(key).into_owned(),
            ascending: directions.get(index).copied().unwrap_or(true),
        })
        .collect()
}

fn read_folder(
    document: &Document<'_>,
    id: ObjectId,
    seen: &mut HashSet<ObjectId>,
    depth: usize,
) -> OpsResult<Folder> {
    if depth > COLLECTION_FOLDER_DEPTH_MAX {
        return Err(OpsError::Limit("collection folder depth"));
    }
    if !seen.insert(id) {
        return Err(invalid("the collection's folders loop back on themselves"));
    }
    if seen.len() > COLLECTION_FOLDERS_MAX {
        return Err(OpsError::Limit("collection folders"));
    }
    let dict = document
        .get_dictionary(id)
        .map_err(|_| invalid("a collection folder is not a dictionary"))?;
    let mut children = Vec::new();
    let mut next = dict.get(b"Child").and_then(Object::as_reference).ok();
    while let Some(child) = next {
        children.push(read_folder(document, child, seen, depth + 1)?);
        next = document
            .get_dictionary(child)
            .ok()
            .and_then(|child| child.get(b"Next").and_then(Object::as_reference).ok());
    }
    Ok(Folder {
        id: dict
            .get(b"ID")
            .and_then(Object::as_i64)
            .ok()
            .and_then(|id| u32::try_from(id).ok())
            .unwrap_or(0),
        name: text_of(document, dict, b"Name").unwrap_or_default(),
        description: text_of(document, dict, b"Desc"),
        children,
    })
}

fn validate(collection: &Collection) -> OpsResult<()> {
    if collection.view == View::Custom {
        return Err(OpsError::Unsupported("writing a custom navigator view"));
    }
    if collection.fields.len() > COLLECTION_FIELDS_MAX {
        return Err(OpsError::Limit("collection columns"));
    }
    let mut keys = HashSet::new();
    for field in &collection.fields {
        if field.key.is_empty() || field.key == "Type" || !keys.insert(field.key.as_str()) {
            return Err(invalid("a column key is empty, reserved or used twice"));
        }
    }
    if let Some(sort) = collection
        .sort
        .iter()
        .find(|s| !keys.contains(s.key.as_str()))
    {
        return Err(invalid(format!(
            "the sort order names {:?}, which is not a column",
            sort.key
        )));
    }
    let in_unit = |value: f64| (0.0..=1.0).contains(&value);
    if let Some(colors) = &collection.colors {
        let all = [
            colors.background,
            colors.card_background,
            colors.card_border,
            colors.primary_text,
            colors.secondary_text,
        ];
        if all.iter().flatten().flatten().any(|&c| !in_unit(c)) {
            return Err(invalid("a colour component is outside 0 to 1"));
        }
    }
    if let Some(position) = collection.split.and_then(|split| split.position)
        && !(0.0..=100.0).contains(&position)
    {
        return Err(invalid("the split position is outside 0 to 100"));
    }
    if let Some(root) = &collection.folders {
        let mut ids = HashSet::new();
        let mut stack = vec![(root, 1_usize)];
        while let Some((folder, depth)) = stack.pop() {
            if depth > COLLECTION_FOLDER_DEPTH_MAX {
                return Err(OpsError::Limit("collection folder depth"));
            }
            if !ids.insert(folder.id) {
                return Err(invalid("two folders share a number"));
            }
            if ids.len() > COLLECTION_FOLDERS_MAX {
                return Err(OpsError::Limit("collection folders"));
            }
            if folder.name.is_empty() {
                return Err(invalid("a folder has no name"));
            }
            let mut names = HashSet::new();
            for child in &folder.children {
                if !names.insert(child.name.to_lowercase()) {
                    return Err(invalid("two folders in one folder share a name"));
                }
                stack.push((child, depth + 1));
            }
        }
    }
    Ok(())
}

fn color_array(color: [f64; 3]) -> Object<'static> {
    Object::Array(color.iter().map(|&c| Object::Real(c)).collect())
}

/// Makes the document a collection, replacing an earlier collection
/// dictionary. Attachments are left as they are.
///
/// # Errors
/// [`OpsError::Unsupported`] for [`View::Custom`], and when folders,
/// colours or a split view are given and the document is not PDF 2.0;
/// [`OpsError::Invalid`] for an empty or repeated column key, a sort key
/// that is not a column, a colour or split position out of range, an
/// initial document that is not an attachment, and folders that share a
/// number or, inside one folder, a name; [`OpsError::Limit`] above the
/// limits of this module.
pub fn write_collection(document: &mut Document<'_>, collection: &Collection) -> OpsResult<()> {
    if collection.folders.is_some() || collection.colors.is_some() || collection.split.is_some() {
        require_pdf20(document)?;
    }
    put_collection(document, collection)
}

/// As [`write_collection`], also for folders, colours and a split view in
/// an older document: files of version 1.7 have them as an extension.
pub(crate) fn put_collection(
    document: &mut Document<'_>,
    collection: &Collection,
) -> OpsResult<()> {
    validate(collection)?;
    let catalog = catalog_id(document)?;
    if let Some(initial) = &collection.initial_document {
        let known = attachment_names(document);
        if !known.iter().any(|name| name == initial) {
            return Err(invalid("the initial document is not an attachment"));
        }
    }
    let mut dict = Dictionary::with_capacity(8);
    dict.set("Type", Object::name("Collection"));
    dict.set(
        "View",
        Object::name(match collection.view {
            View::Details | View::Custom => "D",
            View::Tile => "T",
            View::Hidden => "H",
        }),
    );
    if let Some(initial) = &collection.initial_document {
        dict.set("D", text_object_for(document, initial));
    }
    if !collection.fields.is_empty() {
        let mut schema = Dictionary::with_capacity(collection.fields.len() + 1);
        schema.set("Type", Object::name("CollectionSchema"));
        for (index, field) in collection.fields.iter().enumerate() {
            let mut entry = Dictionary::with_capacity(6);
            entry.set("Type", Object::name("CollectionField"));
            entry.set("Subtype", Object::name(field.kind.name()));
            entry.set("N", text_object_for(document, &field.label));
            entry.set(
                "O",
                field
                    .order
                    .unwrap_or_else(|| i64::try_from(index).unwrap_or(i64::MAX)),
            );
            if !field.visible {
                entry.set("V", false);
            }
            if field.editable {
                entry.set("E", true);
            }
            schema.set(field.key.as_bytes(), entry);
        }
        dict.set("Schema", schema);
    }
    if !collection.sort.is_empty() {
        let mut sort = Dictionary::with_capacity(3);
        sort.set("Type", Object::name("CollectionSort"));
        let keys = collection
            .sort
            .iter()
            .map(|s| Object::name(s.key.as_bytes()))
            .collect::<Vec<_>>();
        let directions = collection
            .sort
            .iter()
            .map(|s| Object::Boolean(s.ascending))
            .collect::<Vec<_>>();
        sort.set("S", Object::Array(keys));
        sort.set("A", Object::Array(directions));
        dict.set("Sort", sort);
    }
    if let Some(colors) = &collection.colors {
        let mut entry = Dictionary::with_capacity(6);
        entry.set("Type", Object::name("CollectionColors"));
        for (key, color) in [
            ("Background", colors.background),
            ("CardBackground", colors.card_background),
            ("CardBorder", colors.card_border),
            ("PrimaryText", colors.primary_text),
            ("SecondaryText", colors.secondary_text),
        ] {
            if let Some(color) = color {
                entry.set(key, color_array(color));
            }
        }
        dict.set("Colors", entry);
    }
    if let Some(split) = &collection.split {
        let mut entry = Dictionary::with_capacity(3);
        entry.set("Type", Object::name("CollectionSplit"));
        entry.set(
            "Direction",
            Object::name(match split.direction {
                SplitDirection::Horizontal => "H",
                SplitDirection::Vertical => "V",
                SplitDirection::None => "N",
            }),
        );
        if let Some(position) = split.position {
            entry.set("Position", position);
        }
        dict.set("Split", entry);
    }
    if let Some(root) = &collection.folders {
        let root_id = write_folders(document, root);
        dict.set("Folders", Object::Reference(root_id));
    }
    document
        .get_dictionary_mut(catalog)
        .map_err(|_| invalid("the catalog is not a dictionary"))?
        .set("Collection", Object::Dictionary(dict));
    Ok(())
}

/// Writes the folder tree and returns the root folder's object.
fn write_folders(document: &mut Document<'_>, root: &Folder) -> ObjectId {
    let root_id = document.new_object_id();
    // (folder, its object, its parent's object, the next sibling's object)
    let mut stack = vec![(root, root_id, None::<ObjectId>, None::<ObjectId>)];
    while let Some((folder, id, parent, next)) = stack.pop() {
        let mut dict = Dictionary::with_capacity(7);
        dict.set("Type", Object::name("Folder"));
        dict.set("ID", folder.id);
        dict.set("Name", text_object_for(document, &folder.name));
        if let Some(description) = &folder.description {
            dict.set("Desc", text_object_for(document, description));
        }
        if let Some(parent) = parent {
            dict.set("Parent", Object::Reference(parent));
        }
        if let Some(next) = next {
            dict.set("Next", Object::Reference(next));
        }
        let child_ids: Vec<ObjectId> = folder
            .children
            .iter()
            .map(|_| document.new_object_id())
            .collect();
        if let Some(&first) = child_ids.first() {
            dict.set("Child", Object::Reference(first));
        }
        for (index, child) in folder.children.iter().enumerate() {
            stack.push((
                child,
                child_ids[index],
                Some(id),
                child_ids.get(index + 1).copied(),
            ));
        }
        document.objects.insert(id, Object::Dictionary(dict));
    }
    root_id
}

pub(crate) fn attachment_names(document: &Document<'_>) -> Vec<String> {
    let tree = document
        .catalog()
        .ok()
        .and_then(|catalog| sub_dictionary(document, catalog, b"Names"))
        .and_then(|names| names.get(b"EmbeddedFiles").ok());
    tree.map(|tree| read_name_tree(document, tree))
        .unwrap_or_default()
        .into_iter()
        .map(|(key, _)| decode_text(&key))
        .collect()
}

/// Makes the document an ordinary one again: removes the collection
/// dictionary and keeps the attachments. Returns whether it was a
/// collection.
///
/// # Errors
/// [`OpsError::Invalid`] for a document without a catalog.
pub fn remove_collection(document: &mut Document<'_>) -> OpsResult<bool> {
    let catalog = catalog_id(document)?;
    Ok(document
        .get_dictionary_mut(catalog)
        .map_err(|_| invalid("the catalog is not a dictionary"))?
        .remove(b"Collection")
        .is_some())
}

/// A value a file shows in one column of the collection.
#[derive(Clone, Debug, PartialEq)]
pub enum ItemValue {
    /// Text.
    Text(String),
    /// A number.
    Number(f64),
    /// A date, as a PDF date string (`D:20270131120000Z`).
    Date(String),
}

/// One entry of a file's collection item: the value and an optional
/// prefix that is shown before it and ignored when sorting.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// The column's key.
    pub key: String,
    /// The value.
    pub value: ItemValue,
    /// Text shown before the value, if any.
    pub prefix: Option<String>,
}

fn specification_id(document: &Document<'_>, attachment: &str) -> OpsResult<ObjectId> {
    let tree = document
        .catalog()
        .ok()
        .and_then(|catalog| sub_dictionary(document, catalog, b"Names"))
        .and_then(|names| names.get(b"EmbeddedFiles").ok());
    tree.map(|tree| read_name_tree(document, tree))
        .unwrap_or_default()
        .into_iter()
        .find(|(key, _)| decode_text(key) == attachment)
        .and_then(|(_, spec)| spec.as_reference().ok())
        .ok_or_else(|| invalid("there is no such attachment"))
}

fn item_value(document: &Document<'_>, value: &Object<'_>) -> Option<ItemValue> {
    let value = document.dereference(value);
    match value {
        Object::Integer(_) | Object::Real(_) => value.as_f64().ok().map(ItemValue::Number),
        Object::String(bytes, _) => {
            let text = decode_text(bytes);
            Some(if text.starts_with("D:") {
                ItemValue::Date(text)
            } else {
                ItemValue::Text(text)
            })
        }
        _ => None,
    }
}

/// The values the attachment `attachment` shows in the collection's
/// columns, sorted by key. A string that starts with `D:` is read as a
/// date.
///
/// # Errors
/// [`OpsError::Invalid`] when there is no such attachment.
pub fn read_items(document: &Document<'_>, attachment: &str) -> OpsResult<Vec<Item>> {
    let spec = specification_id(document, attachment)?;
    let Some(items) = document
        .get_dictionary(spec)
        .ok()
        .and_then(|spec| sub_dictionary(document, spec, b"CI"))
    else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for (key, value) in items.iter().take(COLLECTION_FIELDS_MAX) {
        if key == b"Type" {
            continue;
        }
        let key = String::from_utf8_lossy(key).into_owned();
        let value = document.dereference(value);
        if let Ok(sub) = value.as_dict() {
            if let Some(inner) = sub.get(b"D").ok().and_then(|d| item_value(document, d)) {
                out.push(Item {
                    key,
                    value: inner,
                    prefix: text_of(document, sub, b"P"),
                });
            }
        } else if let Some(value) = item_value(document, value) {
            out.push(Item {
                key,
                value,
                prefix: None,
            });
        }
    }
    out.sort_by(|a, b| a.key.cmp(&b.key));
    Ok(out)
}

/// Sets the values the attachment `attachment` shows in the collection's
/// columns, replacing earlier ones. An empty list removes them.
///
/// # Errors
/// [`OpsError::Invalid`] when there is no such attachment, a key is
/// empty or repeated, a number is not finite, or a date does not start
/// with `D:`; [`OpsError::Limit`] above [`COLLECTION_FIELDS_MAX`] values.
pub fn write_items(document: &mut Document<'_>, attachment: &str, items: &[Item]) -> OpsResult<()> {
    if items.len() > COLLECTION_FIELDS_MAX {
        return Err(OpsError::Limit("collection item values"));
    }
    let spec = specification_id(document, attachment)?;
    let mut dict = Dictionary::with_capacity(items.len() + 1);
    dict.set("Type", Object::name("CollectionItem"));
    for item in items {
        if item.key.is_empty() || item.key == "Type" || dict.has(item.key.as_bytes()) {
            return Err(invalid("an item key is empty, reserved or used twice"));
        }
        let value = match &item.value {
            ItemValue::Text(text) => text_object_for(document, text),
            ItemValue::Number(number) if number.is_finite() => Object::Real(*number),
            ItemValue::Number(_) => return Err(invalid("an item number is not finite")),
            ItemValue::Date(date) if date.starts_with("D:") && date.is_ascii() => {
                Object::string_literal(date.as_bytes())
            }
            ItemValue::Date(_) => return Err(invalid("an item date must start with D:")),
        };
        if let Some(prefix) = &item.prefix {
            let mut sub = Dictionary::with_capacity(3);
            sub.set("Type", Object::name("CollectionSubitem"));
            sub.set("D", value);
            sub.set("P", text_object_for(document, prefix));
            dict.set(item.key.as_bytes(), sub);
        } else {
            dict.set(item.key.as_bytes(), value);
        }
    }
    // The model of PDF asks for the item dictionary as an object of its
    // own; an earlier one is reused.
    let earlier = document
        .get_dictionary(spec)
        .ok()
        .and_then(|spec| spec.get(b"CI").and_then(Object::as_reference).ok());
    let item = if items.is_empty() {
        None
    } else if let Some(id) = earlier {
        document.objects.insert(id, Object::Dictionary(dict));
        Some(id)
    } else {
        Some(document.add_object(dict))
    };
    let spec = document
        .get_dictionary_mut(spec)
        .map_err(|_| invalid("bad file specification"))?;
    match item {
        Some(id) => spec.set("CI", Object::Reference(id)),
        None => {
            spec.remove(b"CI");
        }
    }
    Ok(())
}
