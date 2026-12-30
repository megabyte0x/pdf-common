//! Making one collection (a portfolio) of the collections of several
//! merge inputs. A collection that is the only one of a merge is copied
//! as it is ([`crate::level`]).
//!
//! The first collection gives the view, the colours, the sort order and
//! the file that opens first. The columns of the others are added to its
//! columns: one with the same key, kind and heading is the same column,
//! and any other with a key in use gets a new key, together with the
//! values of its files. Their folders go beside the folders of the first
//! collection, with new numbers.

use std::collections::{HashMap, HashSet};

use pdfc_core::Document;

use crate::collection::{
    COLLECTION_FIELDS_MAX, COLLECTION_FOLDERS_MAX, Collection, Field, Folder, View,
    attachment_names, folder_key, put_collection, read_collection, read_items, split_folder_key,
    write_items,
};
use crate::level::SourceLevel;
use crate::text::{decode_text, encode_text};

/// How the folder numbers of one input change.
#[derive(Clone, Copy, Debug)]
struct Moved {
    input: usize,
    /// The number of its root folder and that of the output.
    root: Option<(u32, u32)>,
    /// Added to every other number.
    offset: u32,
}

/// The collections of all inputs in one.
#[derive(Debug)]
pub(crate) struct Portfolio {
    /// `None` when the collections cannot be made into one.
    collection: Option<Collection>,
    /// The inputs that are collections.
    inputs: Vec<usize>,
    moved: Vec<Moved>,
}

impl Portfolio {
    /// Combines the collections of `documents`, when at least two of them
    /// are collections, and gives the files of the later ones their new
    /// column keys.
    pub(crate) fn combine(documents: &mut [Document<'_>]) -> Option<Self> {
        let is_collection = |document: &Document<'_>| {
            document
                .catalog()
                .and_then(|catalog| catalog.get_deref(b"Collection", document)?.as_dict())
                .is_ok()
        };
        let inputs: Vec<usize> = documents
            .iter()
            .enumerate()
            .filter(|(_, document)| is_collection(document))
            .map(|(input, _)| input)
            .collect();
        if inputs.len() < 2 {
            return None;
        }
        let mut portfolio = Self {
            collection: None,
            inputs,
            moved: Vec::new(),
        };
        portfolio.collection = portfolio.join(documents);
        if portfolio.collection.is_none() {
            // Files keep the folder numbers in their names.
            portfolio.moved.clear();
        }
        Some(portfolio)
    }

    fn join(&mut self, documents: &mut [Document<'_>]) -> Option<Collection> {
        let mut joined: Option<Collection> = None;
        for &input in &self.inputs {
            let document = &mut documents[input];
            let mut next = read_collection(document).ok()??;
            if next.view == View::Custom {
                next.view = View::Details;
            }
            let Some(output) = &mut joined else {
                if input > 0 {
                    // The merged document opens as its first input did,
                    // with its pages and not with a list of files.
                    next.view = View::Hidden;
                }
                joined = Some(next);
                continue;
            };
            let renamed = join_fields(&mut output.fields, next.fields)?;
            rename_items(document, &renamed);
            self.moved
                .push(join_folders(&mut output.folders, next.folders, input)?);
        }
        joined
    }

    /// Gives the files of the inputs their new folder numbers, and takes
    /// the collections out of `levels`, which are not copied one by one.
    pub(crate) fn move_files(&self, levels: &mut [SourceLevel<'_>]) {
        for &input in &self.inputs {
            levels[input].collection = None;
        }
        for moved in &self.moved {
            let Some(files) = levels[moved.input].attachments_mut() else {
                continue;
            };
            for (name, _) in files {
                let decoded = decode_text(name);
                let (Some(folder), file) = split_folder_key(&decoded) else {
                    continue;
                };
                let folder = match moved.root {
                    Some((from, to)) if from == folder => Some(to),
                    _ => folder.checked_add(moved.offset),
                };
                if let Some(folder) = folder {
                    *name = encode_text(&folder_key(folder, file));
                }
            }
        }
    }

    /// The input whose collection names the file to open first, and that
    /// file's name there.
    pub(crate) fn initial(&self) -> Option<(usize, String)> {
        let name = self.collection.as_ref()?.initial_document.clone()?;
        Some((*self.inputs.first()?, name))
    }

    /// Writes the collection into the merged `document`. `initial` is the
    /// name the first file to open has there. Returns the inputs whose
    /// collections are lost.
    pub(crate) fn write(self, document: &mut Document<'_>, initial: Option<&[u8]>) -> Vec<usize> {
        let Some(mut collection) = self.collection else {
            return self.inputs;
        };
        let known = attachment_names(document);
        collection.initial_document = initial.map(decode_text).filter(|name| known.contains(name));
        match put_collection(document, &collection) {
            Ok(()) => Vec::new(),
            Err(_) => self.inputs,
        }
    }
}

/// Adds `added` to `fields` and returns the keys that changed, or `None`
/// above the limit of columns.
fn join_fields(fields: &mut Vec<Field>, added: Vec<Field>) -> Option<HashMap<String, String>> {
    let mut renamed = HashMap::new();
    let own: HashSet<String> = added.iter().map(|field| field.key.clone()).collect();
    let mut known: HashSet<String> = fields.iter().map(|field| field.key.clone()).collect();
    // After the columns that are there.
    let last = fields.iter().filter_map(|field| field.order).max();
    for mut field in added {
        let same = fields.iter().any(|other| {
            other.key == field.key && other.kind == field.kind && other.label == field.label
        });
        if same {
            continue;
        }
        if fields.len() >= COLLECTION_FIELDS_MAX {
            return None;
        }
        if known.contains(&field.key) {
            // One more key than are in use, so that one of them is free.
            let fresh = (2..=known.len() + own.len() + 2)
                .map(|number| format!("{}-{number}", field.key))
                .find(|key| !known.contains(key) && !own.contains(key))?;
            renamed.insert(field.key, fresh.clone());
            field.key = fresh;
        }
        field.order = field
            .order
            .map(|order| last.map_or(order, |last| last.saturating_add(order).saturating_add(1)));
        known.insert(field.key.clone());
        fields.push(field);
    }
    Some(renamed)
}

/// Gives the values of every file in `document` the new keys.
fn rename_items(document: &mut Document<'_>, renamed: &HashMap<String, String>) {
    if renamed.is_empty() {
        return;
    }
    let mut seen = HashSet::new();
    for name in attachment_names(document) {
        if !seen.insert(name.clone()) {
            continue;
        }
        let Ok(mut items) = read_items(document, &name) else {
            continue;
        };
        let mut changed = false;
        for item in &mut items {
            if let Some(fresh) = renamed.get(&item.key) {
                item.key.clone_from(fresh);
                changed = true;
            }
        }
        if changed {
            // Fails only for values that a reader could not show either.
            let _ = write_items(document, &name, &items);
        }
    }
}

/// Puts the folders of `added` beside those of `folders`.
fn join_folders(
    folders: &mut Option<Folder>,
    added: Option<Folder>,
    input: usize,
) -> Option<Moved> {
    let mut moved = Moved {
        input,
        root: None,
        offset: 0,
    };
    let Some(mut added) = added else {
        return Some(moved);
    };
    let Some(root) = folders else {
        // Files of the inputs before stand in the root folder.
        *folders = Some(added);
        return Some(moved);
    };
    let (count, highest) = measure(root);
    let (more, _) = measure(&added);
    if count + more > COLLECTION_FOLDERS_MAX {
        return None;
    }
    moved.offset = highest.checked_add(1)?;
    moved.root = Some((added.id, root.id));
    let mut names: HashSet<String> = root
        .children
        .iter()
        .map(|child| child.name.to_lowercase())
        .collect();
    let mut stack: Vec<&mut Folder> = added.children.iter_mut().collect();
    // Every folder is pushed once.
    while let Some(folder) = stack.pop() {
        folder.id = folder.id.checked_add(moved.offset)?;
        stack.extend(folder.children.iter_mut());
    }
    for mut child in added.children {
        if !names.insert(child.name.to_lowercase()) {
            let fresh = (2..=names.len() + 2)
                .map(|number| format!("{} ({number})", child.name))
                .find(|name| !names.contains(&name.to_lowercase()))?;
            names.insert(fresh.to_lowercase());
            child.name = fresh;
        }
        root.children.push(child);
    }
    Some(moved)
}

/// The number of folders in `root`, itself included, and the highest
/// folder number.
fn measure(root: &Folder) -> (usize, u32) {
    let (mut count, mut highest) = (0, 0);
    let mut stack = vec![root];
    // Every folder is pushed once; reading limits their number.
    while let Some(folder) = stack.pop() {
        count += 1;
        highest = highest.max(folder.id);
        stack.extend(&folder.children);
    }
    (count, highest)
}
