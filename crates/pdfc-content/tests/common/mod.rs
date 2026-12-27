//! Small deterministic fixtures with inherited media and resources.
use pdfc_core::{Dictionary, Document, Object, ObjectId, Stream};
pub(crate) fn array(values: &[i32]) -> Object<'static> {
    Object::Array(values.iter().copied().map(Object::from).collect())
}
pub(crate) fn fixture(program: &[u8]) -> (Document<'static>, ObjectId, ObjectId) {
    let mut doc = Document::with_version("1.7");
    let resources = doc.add_object(Dictionary::new());
    let stream = doc.add_object(Stream::new(Dictionary::new(), program.to_vec()));
    let parent = doc.new_object_id();
    let page = doc.add_object(Dictionary::from_iter([
        ("Type", Object::name("Page")),
        ("Parent", parent.into()),
        ("Contents", stream.into()),
    ]));
    doc.objects.insert(
        parent,
        Dictionary::from_iter([
            ("Type", Object::name("Pages")),
            ("Kids", Object::Array(vec![page.into()])),
            ("Count", 1.into()),
            ("MediaBox", array(&[0, 0, 100, 100])),
            ("Resources", resources.into()),
        ])
        .into(),
    );
    let catalog = doc.add_object(Dictionary::from_iter([
        ("Type", Object::name("Catalog")),
        ("Pages", parent.into()),
    ]));
    doc.trailer.set("Root", catalog);
    (doc, page, resources)
}
