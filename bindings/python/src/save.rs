//! Writing a document so that every program opens it.

use std::collections::BTreeMap;

use pdfc_core::{Document, Object, ObjectId};
use pdfc_ops::doc as ops_doc;

use crate::failure::{Failure, Outcome};

/// `core` ready to be written: without objects that nothing refers to, and
/// with the others numbered from 1.
///
/// The numbers matter. A file can have few objects with very high numbers,
/// most of all when an edit left many behind, and qpdf takes an object
/// number above a third of the file's length in bytes for damage.
pub(crate) fn prepare(core: &Document<'static>) -> Document<'static> {
    let mut source = core.clone();
    ops_doc::remove_unused_objects(&mut source);
    let numbers: BTreeMap<ObjectId, ObjectId> = (1_u32..)
        .zip(source.objects.keys())
        .map(|(number, old)| (*old, (number, 0)))
        .collect();
    let mut target = Document::with_version(std::mem::take(&mut source.version));
    target.trailer = std::mem::take(&mut source.trailer);
    for (_, value) in target.trailer.iter_mut() {
        refer(value, &numbers);
    }
    for (old, mut object) in std::mem::take(&mut source.objects) {
        refer(&mut object, &numbers);
        target.objects.insert(numbers[&old], object);
    }
    target.max_id = target.objects.len() as u32;
    target
}

/// Points the references in `object` at the new numbers. One to an object
/// that isn't there means null, and says so afterwards.
fn refer(object: &mut Object<'_>, numbers: &BTreeMap<ObjectId, ObjectId>) {
    let mut pending = vec![object];
    // Every node is visited once.
    while let Some(node) = pending.pop() {
        match node {
            Object::Reference(id) => match numbers.get(id) {
                Some(new) => *id = *new,
                None => *node = Object::Null,
            },
            Object::Array(items) => pending.extend(items.iter_mut()),
            Object::Dictionary(dict) => pending.extend(dict.iter_mut().map(|(_, value)| value)),
            Object::Stream(stream) => {
                pending.extend(stream.dict.iter_mut().map(|(_, value)| value));
            }
            _ => {}
        }
    }
}

/// Every save rewrites the whole file, which breaks a signature.
pub(crate) fn refuse_signed(core: &Document<'_>) -> Outcome<()> {
    if ops_doc::is_signed(core) {
        return Err(Failure::signed());
    }
    Ok(())
}
