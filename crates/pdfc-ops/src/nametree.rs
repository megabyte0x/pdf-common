//! Name trees and number trees (ISO 32000-2 §7.9.6, §7.9.7): reading
//! with cycle and depth limits, and writing as one flat node.

use std::collections::HashSet;

use pdfc_core::{Dictionary, Document, Object, ObjectId};

/// Maximum depth of a name or number tree that is read.
pub const MAX_TREE_DEPTH: usize = 64;
/// Maximum number of entries read from one tree.
pub const MAX_TREE_ENTRIES: usize = 1 << 20;

/// Reads every `(key, value)` pair of a name tree (`/Names` arrays).
/// Values are returned as stored (references are not followed).
#[must_use]
pub fn read_name_tree<'a>(
    document: &Document<'a>,
    root: &Object<'a>,
) -> Vec<(Vec<u8>, Object<'a>)> {
    let mut out = Vec::new();
    walk(document, root, b"Names", &mut |key, value| {
        if let Ok(key) = key.as_str() {
            out.push((key.to_vec(), value.clone()));
        }
    });
    out
}

/// Reads every `(key, value)` pair of a number tree (`/Nums` arrays).
#[must_use]
pub fn read_number_tree<'a>(document: &Document<'a>, root: &Object<'a>) -> Vec<(i64, Object<'a>)> {
    let mut out = Vec::new();
    walk(document, root, b"Nums", &mut |key, value| {
        if let Ok(key) = document.dereference(key).as_i64() {
            out.push((key, value.clone()));
        }
    });
    out.sort_by_key(|(key, _)| *key);
    out
}

/// Visits leaf pairs depth first; `kind` is `Names` or `Nums`.
fn walk<'a>(
    document: &Document<'a>,
    root: &Object<'a>,
    kind: &[u8],
    visit: &mut dyn FnMut(&Object<'a>, &Object<'a>),
) {
    let mut visited: HashSet<ObjectId> = HashSet::new();
    let mut stack: Vec<(&Object<'a>, usize)> = vec![(root, 0)];
    let mut entries = 0_usize;
    // Each referenced node is expanded once; direct nodes are bounded by
    // the depth limit times the size of their parents.
    while let Some((node, depth)) = stack.pop() {
        if depth > MAX_TREE_DEPTH || entries >= MAX_TREE_ENTRIES {
            continue;
        }
        if let Object::Reference(id) = node
            && !visited.insert(*id)
        {
            continue;
        }
        let Ok(dict) = document.dereference(node).as_dict() else {
            continue;
        };
        if let Ok(pairs) = dict
            .get(kind)
            .map(|o| document.dereference(o))
            .and_then(Object::as_array)
        {
            for [key, value] in pairs.as_chunks::<2>().0 {
                if entries >= MAX_TREE_ENTRIES {
                    break;
                }
                visit(key, value);
                entries += 1;
            }
        }
        if let Ok(kids) = dict
            .get(b"Kids")
            .map(|o| document.dereference(o))
            .and_then(Object::as_array)
        {
            stack.extend(kids.iter().rev().map(|kid| (kid, depth + 1)));
        }
    }
}

/// Looks up `key` in a name tree.
#[must_use]
pub fn lookup_name<'a>(
    document: &Document<'a>,
    root: &Object<'a>,
    key: &[u8],
) -> Option<Object<'a>> {
    read_name_tree(document, root)
        .into_iter()
        .find(|(k, _)| k == key)
        .map(|(_, value)| value)
}

/// A flat name-tree root holding `entries`, sorted by key as required.
#[must_use]
pub fn build_name_tree(mut entries: Vec<(Vec<u8>, Object<'static>)>) -> Dictionary<'static> {
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries.dedup_by(|a, b| a.0 == b.0);
    let mut names = Vec::with_capacity(entries.len() * 2);
    for (key, value) in entries {
        names.push(Object::String(key, pdfc_core::StringFormat::Literal));
        names.push(value);
    }
    let mut dict = Dictionary::with_capacity(1);
    dict.set("Names", Object::Array(names));
    dict
}

/// A flat number-tree root holding `entries`, sorted by key.
#[must_use]
pub fn build_number_tree(mut entries: Vec<(i64, Object<'static>)>) -> Dictionary<'static> {
    entries.sort_by_key(|(key, _)| *key);
    entries.dedup_by_key(|(key, _)| *key);
    let mut nums = Vec::with_capacity(entries.len() * 2);
    for (key, value) in entries {
        nums.push(Object::Integer(key));
        nums.push(value);
    }
    let mut dict = Dictionary::with_capacity(1);
    dict.set("Nums", Object::Array(nums));
    dict
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn nested_trees_and_cycles() {
        let mut doc = Document::with_version("1.7");
        let leaf = doc.add_object(Dictionary::from_iter([(
            "Names",
            Object::Array(vec![Object::string_literal("b"), Object::Integer(2)]),
        )]));
        let root_id = doc.new_object_id();
        doc.objects.insert(
            root_id,
            Object::Dictionary(Dictionary::from_iter([(
                "Kids",
                Object::Array(vec![
                    Object::Reference(leaf),
                    Object::Reference(root_id),
                    Object::Dictionary(Dictionary::from_iter([(
                        "Names",
                        Object::Array(vec![Object::string_literal("a"), Object::Integer(1)]),
                    )])),
                ]),
            )])),
        );
        let root = Object::Reference(root_id);
        let entries = read_name_tree(&doc, &root);
        assert_eq!(entries.len(), 2);
        assert_eq!(lookup_name(&doc, &root, b"a"), Some(Object::Integer(1)));
        let built = build_name_tree(vec![
            (b"z".to_vec(), Object::Null),
            (b"a".to_vec(), Object::Integer(1)),
        ]);
        let names = built.get(b"Names").unwrap().as_array().unwrap();
        assert_eq!(names[0].as_str().unwrap(), b"a");
        let nums = build_number_tree(vec![(5, Object::Null), (0, Object::Null)]);
        let tree = Object::Dictionary(nums);
        assert_eq!(read_number_tree(&doc, &tree)[0].0, 0);
    }
}
