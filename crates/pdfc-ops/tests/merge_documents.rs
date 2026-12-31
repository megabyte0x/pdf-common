//! Merging documents with document-level data: bookmarks, named
//! destinations, forms, name trees, layers, output intents, associated
//! files, base addresses, page labels, signatures and damaged inputs.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::needless_pass_by_value,
    missing_docs
)]

mod common;

use common::{PageSpec, Rng, dict, flat_document, load, mutate, name};
use pdfc_core::{Dictionary, Document, Object, ObjectId, Stream};
use pdfc_ops::doc::SignaturePolicy;
use pdfc_ops::merge::{
    MergeError, MergeNote, MergeNoteKind, MergeOptions, merge_fetched, merge_files, merge_pdfs,
    merge_pdfs_to, merge_pdfs_with,
};
use pdfc_ops::nametree::{lookup_name, read_name_tree};
use pdfc_ops::outline::read_bookmarks;

fn text(value: &str) -> Object<'static> {
    Object::string_literal(value)
}

fn array(items: impl IntoIterator<Item = Object<'static>>) -> Object<'static> {
    Object::Array(items.into_iter().collect())
}

/// A document under construction, with its pages and catalog at hand.
struct Draft {
    doc: Document<'static>,
    pages: Vec<ObjectId>,
    catalog: ObjectId,
}

fn draft(tag: &str, pages: usize) -> Draft {
    let specs: Vec<PageSpec> = (1..=pages)
        .map(|n| PageSpec::new(format!("{tag}{n}"), [0, 0, 200, 200], None))
        .collect();
    let doc = flat_document("1.7", &specs);
    let catalog = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
    Draft {
        pages: doc.page_ids(),
        doc,
        catalog,
    }
}

impl Draft {
    fn catalog(&mut self) -> &mut Dictionary<'static> {
        self.doc.get_dictionary_mut(self.catalog).unwrap()
    }

    fn add(&mut self, object: impl Into<Object<'static>>) -> ObjectId {
        self.doc.add_object(object)
    }

    fn page(&self, index: usize) -> Object<'static> {
        Object::Reference(self.pages[index])
    }

    /// An explicit destination for a page.
    fn fit(&self, index: usize) -> Object<'static> {
        array([self.page(index), name("Fit")])
    }

    /// Adds an annotation to a page and returns its id.
    fn annotate(&mut self, page: usize, annotation: Dictionary<'static>) -> ObjectId {
        let id = self.add(annotation);
        let page = self.doc.get_dictionary_mut(self.pages[page]).unwrap();
        match page.get_mut(b"Annots") {
            Ok(Object::Array(items)) => items.push(Object::Reference(id)),
            _ => page.set("Annots", array([Object::Reference(id)])),
        }
        id
    }

    /// Adds a link whose `/Dest` is `destination`.
    fn link(&mut self, page: usize, destination: Object<'static>) -> ObjectId {
        self.annotate(
            page,
            dict([
                ("Type", name("Annot")),
                ("Subtype", name("Link")),
                ("Dest", destination),
            ]),
        )
    }

    /// Sets the `/Names /Dests` tree to `entries` (name, page index).
    fn destinations(&mut self, entries: &[(&str, usize)]) {
        let pairs = entries
            .iter()
            .flat_map(|(key, page)| [text(key), self.fit(*page)]);
        let tree = dict([("Names", array(pairs.collect::<Vec<_>>()))]);
        let tree = self.add(tree);
        self.names().set("Dests", tree);
    }

    /// The `/Names` dictionary of the catalog, created on first use.
    fn names(&mut self) -> &mut Dictionary<'static> {
        if !self.catalog().has(b"Names") {
            self.catalog().set("Names", Dictionary::new());
        }
        self.catalog()
            .get_mut(b"Names")
            .unwrap()
            .as_dict_mut()
            .unwrap()
    }

    /// Adds bookmarks: each top-level item is `(title, destination, kids)`.
    fn bookmarks(&mut self, items: &[(&str, Object<'static>, &[&str])]) {
        let root = self.doc.new_object_id();
        let ids: Vec<ObjectId> = items.iter().map(|_| self.doc.new_object_id()).collect();
        let mut visible = 0;
        for (index, (title, destination, kids)) in items.iter().enumerate() {
            let mut item = dict([
                ("Title", text(title)),
                ("Parent", Object::Reference(root)),
                ("Dest", destination.clone()),
            ]);
            if index > 0 {
                item.set("Prev", ids[index - 1]);
            }
            if let Some(next) = ids.get(index + 1) {
                item.set("Next", *next);
            }
            let kid_ids: Vec<ObjectId> = kids.iter().map(|_| self.doc.new_object_id()).collect();
            for (position, kid) in kids.iter().enumerate() {
                let mut entry = dict([
                    ("Title", text(kid)),
                    ("Parent", Object::Reference(ids[index])),
                    ("Dest", destination.clone()),
                ]);
                if position > 0 {
                    entry.set("Prev", kid_ids[position - 1]);
                }
                if let Some(next) = kid_ids.get(position + 1) {
                    entry.set("Next", *next);
                }
                self.doc
                    .objects
                    .insert(kid_ids[position], Object::Dictionary(entry));
            }
            if let (Some(first), Some(last)) = (kid_ids.first(), kid_ids.last()) {
                item.set("First", *first);
                item.set("Last", *last);
                item.set("Count", kids.len() as i64);
            }
            visible += 1 + kids.len() as i64;
            self.doc
                .objects
                .insert(ids[index], Object::Dictionary(item));
        }
        let outline = dict([
            ("Type", name("Outlines")),
            ("First", Object::Reference(ids[0])),
            ("Last", Object::Reference(ids[ids.len() - 1])),
            ("Count", Object::Integer(visible)),
        ]);
        self.doc.objects.insert(root, Object::Dictionary(outline));
        self.catalog().set("Outlines", root);
    }

    /// Adds a text field that is its own widget on `page`, and lists it in
    /// the form (created on first use).
    fn field(&mut self, page: usize, title: &str, extra: Dictionary<'static>) -> ObjectId {
        let mut field = dict([
            ("Type", name("Annot")),
            ("Subtype", name("Widget")),
            ("FT", name("Tx")),
            ("T", text(title)),
        ]);
        for (key, value) in extra.iter() {
            field.set(key, value.clone());
        }
        let id = self.annotate(page, field);
        if !self.catalog().has(b"AcroForm") {
            let form = self.add(dict([("Fields", array([]))]));
            self.catalog().set("AcroForm", form);
        }
        let fields = self.form().get_mut(b"Fields").unwrap();
        fields.as_array_mut().unwrap().push(Object::Reference(id));
        id
    }

    fn form(&mut self) -> &mut Dictionary<'static> {
        let id = self
            .catalog()
            .get(b"AcroForm")
            .unwrap()
            .as_reference()
            .unwrap();
        self.doc.get_dictionary_mut(id).unwrap()
    }

    fn bytes(&self) -> Vec<u8> {
        self.doc.save()
    }
}

fn merge(inputs: &[&Draft]) -> Document<'static> {
    let bytes: Vec<Vec<u8>> = inputs.iter().map(|input| input.bytes()).collect();
    let bytes: Vec<&[u8]> = bytes.iter().map(Vec::as_slice).collect();
    load(&merge_pdfs(&bytes).unwrap())
}

fn notes(inputs: &[&Draft]) -> Vec<MergeNote> {
    let bytes: Vec<Vec<u8>> = inputs.iter().map(|input| input.bytes()).collect();
    let bytes: Vec<&[u8]> = bytes.iter().map(Vec::as_slice).collect();
    merge_pdfs_with(&bytes, &MergeOptions::default())
        .unwrap()
        .notes
}

fn catalog<'d>(document: &'d Document<'static>) -> &'d Dictionary<'static> {
    document.catalog().unwrap()
}

/// The entry of the catalog at `path`, following references.
fn entry<'d>(document: &'d Document<'static>, path: &[&str]) -> &'d Object<'static> {
    let mut value = &Object::Null;
    let mut dict = catalog(document);
    for (index, key) in path.iter().enumerate() {
        value = dict.get_deref(key.as_bytes(), document).unwrap();
        if index + 1 < path.len() {
            dict = value.as_dict().unwrap();
        }
    }
    value
}

/// The 0-based page a destination name leads to in the merged document.
fn page_of_name(document: &Document<'static>, key: &str) -> Option<usize> {
    let tree = catalog(document)
        .get_deref(b"Names", document)
        .ok()?
        .as_dict()
        .ok()?;
    let value = lookup_name(document, tree.get(b"Dests").ok()?, key.as_bytes())?;
    let target = document.dereference(&value).as_array().ok()?[0]
        .as_reference()
        .ok()?;
    document.page_ids().iter().position(|page| *page == target)
}

/// The annotations of a page of the merged document.
fn annotations<'d>(document: &'d Document<'static>, page: usize) -> Vec<&'d Dictionary<'static>> {
    let page = document.get_dictionary(document.page_ids()[page]).unwrap();
    let items = page
        .get_deref(b"Annots", document)
        .unwrap()
        .as_array()
        .unwrap();
    items
        .iter()
        .map(|item| document.dereference(item).as_dict().unwrap())
        .collect()
}

fn string<'d>(dict: &'d Dictionary<'static>, key: &str) -> &'d str {
    std::str::from_utf8(dict.get(key.as_bytes()).unwrap().as_str().unwrap()).unwrap()
}

fn titles(document: &Document<'static>) -> Vec<(String, Option<usize>, Vec<String>)> {
    let kids = |item: &pdfc_ops::outline::Bookmark| {
        item.children.iter().map(|kid| kid.title.clone()).collect()
    };
    let items = read_bookmarks(document).unwrap();
    items
        .iter()
        .map(|item| (item.title.clone(), item.page, kids(item)))
        .collect()
}

#[test]
fn bookmarks_are_chained_in_input_order() {
    let mut first = draft("a", 2);
    let (start, end) = (first.fit(0), first.fit(1));
    first.bookmarks(&[("A start", start, &["A inside"]), ("A end", end, &[])]);
    let middle = draft("m", 3);
    let mut last = draft("b", 2);
    let end = last.fit(1);
    last.bookmarks(&[("B end", end, &[])]);
    let merged = merge(&[&first, &middle, &last]);
    assert_eq!(merged.page_ids().len(), 7);
    let inside = vec!["A inside".to_string()];
    assert_eq!(
        titles(&merged),
        [
            ("A start".to_string(), Some(0), inside),
            ("A end".to_string(), Some(1), vec![]),
            ("B end".to_string(), Some(6), vec![]),
        ]
    );
    let root = catalog(&merged)
        .get(b"Outlines")
        .unwrap()
        .as_reference()
        .unwrap();
    let outline = merged.get_dictionary(root).unwrap();
    assert_eq!(outline.get(b"Count").unwrap().as_i64().unwrap(), 4);
    // Every top-level item hangs off the new root, and the chain is closed
    // at both ends.
    let mut at = outline.get(b"First").unwrap().as_reference().unwrap();
    let mut previous = None;
    for _ in 0..3 {
        let item = merged.get_dictionary(at).unwrap();
        assert_eq!(item.get(b"Parent").unwrap().as_reference().unwrap(), root);
        assert_eq!(
            item.get(b"Prev")
                .ok()
                .map(|prev| prev.as_reference().unwrap()),
            previous
        );
        previous = Some(at);
        match item.get(b"Next") {
            Ok(next) => at = next.as_reference().unwrap(),
            Err(_) => assert_eq!(outline.get(b"Last").unwrap().as_reference().unwrap(), at),
        }
    }
    // A single input keeps its bookmarks too.
    assert_eq!(titles(&merge(&[&first])).len(), 2);
}

#[test]
fn broken_bookmark_chains_are_cut_not_refused() {
    let mut looped = draft("a", 1);
    let page = looped.fit(0);
    looped.bookmarks(&[("one", page.clone(), &[]), ("two", page, &[])]);
    let root = looped
        .catalog()
        .get(b"Outlines")
        .unwrap()
        .as_reference()
        .unwrap();
    let first = looped
        .doc
        .get_dictionary(root)
        .unwrap()
        .get(b"First")
        .unwrap()
        .clone();
    let last = looped
        .doc
        .get_dictionary(root)
        .unwrap()
        .get(b"Last")
        .unwrap()
        .as_reference()
        .unwrap();
    // The last item claims the first one as its successor.
    looped
        .doc
        .get_dictionary_mut(last)
        .unwrap()
        .set("Next", first);
    let merged = merge(&[&looped, &looped]);
    let read: Vec<String> = titles(&merged).into_iter().map(|item| item.0).collect();
    assert_eq!(read, ["one", "two", "one", "two"]);
    // An outline without items, or one that is no dictionary, is dropped.
    for value in [
        Object::Dictionary(dict([("Count", Object::Integer(0))])),
        Object::Integer(3),
    ] {
        let mut empty = draft("e", 1);
        empty.catalog().set("Outlines", value);
        assert!(!catalog(&merge(&[&empty])).has(b"Outlines"));
    }
}

#[test]
fn clashing_destination_names_are_renamed_with_their_uses() {
    let mut first = draft("a", 2);
    first.destinations(&[("intro", 1), ("only-a", 0)]);
    first.link(0, text("intro"));
    let mut second = draft("b", 3);
    second.destinations(&[("intro", 2), ("only-b", 0)]);
    second.link(0, text("intro"));
    let action = dict([("S", name("GoTo")), ("D", text("intro"))]);
    second.annotate(
        1,
        dict([
            ("Type", name("Annot")),
            ("Subtype", name("Link")),
            ("A", Object::Dictionary(action)),
        ]),
    );
    let intro = text("intro");
    second.bookmarks(&[("B intro", intro, &[])]);
    let merged = merge(&[&first, &second]);
    assert_eq!(page_of_name(&merged, "intro"), Some(1));
    assert_eq!(page_of_name(&merged, "only-a"), Some(0));
    assert_eq!(page_of_name(&merged, "intro-2"), Some(4));
    assert_eq!(page_of_name(&merged, "only-b"), Some(2));
    assert_eq!(string(annotations(&merged, 0)[0], "Dest"), "intro");
    assert_eq!(string(annotations(&merged, 2)[0], "Dest"), "intro-2");
    let action = annotations(&merged, 3)[0]
        .get(b"A")
        .unwrap()
        .as_dict()
        .unwrap();
    assert_eq!(string(action, "D"), "intro-2");
    assert_eq!(titles(&merged), [("B intro".to_string(), Some(4), vec![])]);
    // The same file twice: the second copy gets its own names.
    let twice = merge(&[&second, &second]);
    assert_eq!(page_of_name(&twice, "intro"), Some(2));
    assert_eq!(page_of_name(&twice, "intro-2"), Some(5));
    // A remote destination is another file's name and stays as it is.
    let mut remote = draft("r", 1);
    remote.destinations(&[("intro", 0)]);
    let action = dict([
        ("S", name("GoToR")),
        ("D", text("intro")),
        ("F", text("other.pdf")),
    ]);
    remote.annotate(
        0,
        dict([
            ("Type", name("Annot")),
            ("Subtype", name("Link")),
            ("A", Object::Dictionary(action)),
        ]),
    );
    let merged = merge(&[&first, &remote]);
    let action = annotations(&merged, 2)[0]
        .get(b"A")
        .unwrap()
        .as_dict()
        .unwrap();
    assert_eq!(string(action, "D"), "intro");
}

#[test]
fn destination_dictionaries_move_into_the_name_tree() {
    let mut old = draft("a", 2);
    let target = old.fit(1);
    let wrapped = Object::Dictionary(dict([("D", old.fit(0))]));
    old.catalog()
        .set("Dests", dict([("Chapter", target), ("Wrapped", wrapped)]));
    old.link(0, name("Chapter"));
    let action = dict([("S", name("GoTo")), ("D", name("Chapter"))]);
    old.annotate(
        0,
        dict([
            ("Type", name("Annot")),
            ("Subtype", name("Link")),
            ("A", Object::Dictionary(action)),
        ]),
    );
    // A destination name stored as an object of its own.
    let indirect = old.add(name("Chapter"));
    old.link(1, Object::Reference(indirect));
    let mut tree = draft("b", 1);
    tree.destinations(&[("Chapter", 0)]);
    tree.link(0, text("Chapter"));
    let merged = merge(&[&old, &tree]);
    // One store only: viewers that find a /Dests dictionary do not look in
    // the name tree.
    assert!(!catalog(&merged).has(b"Dests"));
    assert_eq!(page_of_name(&merged, "Chapter"), Some(1));
    assert_eq!(page_of_name(&merged, "Chapter-2"), Some(2));
    let links = annotations(&merged, 0);
    assert_eq!(string(links[0], "Dest"), "Chapter");
    assert_eq!(
        string(links[1].get(b"A").unwrap().as_dict().unwrap(), "D"),
        "Chapter"
    );
    let indirect = annotations(&merged, 1)[0]
        .get_deref(b"Dest", &merged)
        .unwrap();
    assert_eq!(indirect.as_str().unwrap(), b"Chapter");
    assert_eq!(string(annotations(&merged, 2)[0], "Dest"), "Chapter-2");
    let names = entry(&merged, &["Names", "Dests"]);
    assert_eq!(read_name_tree(&merged, names).len(), 3);
    // The other order renames the dictionary's name and its uses.
    let merged = merge(&[&tree, &old]);
    assert_eq!(page_of_name(&merged, "Chapter"), Some(0));
    assert_eq!(page_of_name(&merged, "Chapter-2"), Some(2));
    assert_eq!(string(annotations(&merged, 1)[0], "Dest"), "Chapter-2");
    let indirect = annotations(&merged, 2)[0]
        .get_deref(b"Dest", &merged)
        .unwrap();
    assert_eq!(indirect.as_str().unwrap(), b"Chapter-2");
}

#[test]
fn undefined_destination_names_stay_undefined() {
    // The first input links to a name it never defines; the second defines
    // that very name. The link must not start working.
    let mut dangling = draft("a", 1);
    dangling.link(0, text("ghost"));
    dangling.link(0, name("spirit"));
    let mut defining = draft("b", 1);
    defining.destinations(&[("ghost", 0), ("spirit", 0)]);
    defining.link(0, text("ghost"));
    let merged = merge(&[&dangling, &defining]);
    assert_eq!(string(annotations(&merged, 0)[0], "Dest"), "ghost");
    assert_eq!(page_of_name(&merged, "ghost"), None);
    assert_eq!(page_of_name(&merged, "spirit"), None);
    let own = string(annotations(&merged, 1)[0], "Dest");
    assert_eq!(page_of_name(&merged, own), Some(1));
    assert_ne!(own, "ghost");
    // The other order: the name is taken, so the dangling use moves away.
    let merged = merge(&[&defining, &dangling]);
    assert_eq!(page_of_name(&merged, "ghost"), Some(0));
    let moved = string(annotations(&merged, 1)[0], "Dest");
    assert_ne!(moved, "ghost");
    assert_eq!(page_of_name(&merged, moved), None);
    // Without any input that defines names, nothing is touched.
    let merged = merge(&[&dangling, &dangling]);
    assert_eq!(string(annotations(&merged, 1)[0], "Dest"), "ghost");
    assert_eq!(
        annotations(&merged, 1)[1]
            .get(b"Dest")
            .unwrap()
            .as_name()
            .unwrap(),
        b"spirit"
    );
}

fn font(document: &mut Draft, base: &str) -> Object<'static> {
    let font = dict([
        ("Type", name("Font")),
        ("Subtype", name("Type1")),
        ("BaseFont", name(base)),
    ]);
    Object::Reference(document.add(font))
}

#[test]
fn forms_are_combined_and_clashing_names_renamed() {
    let mut first = draft("a", 1);
    first.field(0, "name", dict([("V", text("Ada"))]));
    first.field(0, "only-a", Dictionary::new());
    let helvetica = font(&mut first, "Helvetica");
    first.form().set(
        "DR",
        dict([("Font", Object::Dictionary(dict([("Helv", helvetica)])))]),
    );
    first.form().set("DA", text("/Helv 10 Tf 0 g"));
    first.form().set("Q", Object::Integer(0));
    let mut second = draft("b", 2);
    second.field(1, "name", dict([("V", text("Grace"))]));
    second.field(
        1,
        "styled",
        dict([("DA", text("/Helv 8 Tf 1 g")), ("Q", Object::Integer(2))]),
    );
    let (times, courier) = (
        font(&mut second, "Times-Roman"),
        font(&mut second, "Courier"),
    );
    let fonts = dict([("Helv", times), ("Cour", courier)]);
    second
        .form()
        .set("DR", dict([("Font", Object::Dictionary(fonts))]));
    second.form().set("DA", text("/Helv 12 Tf 0 g"));
    second.form().set("Q", Object::Integer(1));
    second.form().set("NeedAppearances", true);
    second.form().set("XFA", text("<xdp/>"));
    let calculated = second.form().get(b"Fields").unwrap().as_array().unwrap()[0].clone();
    second.form().set("CO", array([calculated]));

    let merged = merge(&[&first, &second]);
    let fields = entry(&merged, &["AcroForm", "Fields"]).as_array().unwrap();
    let fields: Vec<&Dictionary<'_>> = fields
        .iter()
        .map(|field| merged.dereference(field).as_dict().unwrap())
        .collect();
    let field_names: Vec<&str> = fields.iter().map(|field| string(field, "T")).collect();
    assert_eq!(field_names, ["name", "only-a", "name-2", "styled"]);
    assert_eq!(string(fields[0], "V"), "Ada");
    assert_eq!(string(fields[2], "V"), "Grace");
    // The fields are the widgets on the pages.
    assert_eq!(string(annotations(&merged, 2)[0], "T"), "name-2");
    // The second input's Helv is another font: it gets a name of its own,
    // and the appearance strings that select it follow.
    let fonts = entry(&merged, &["AcroForm", "DR", "Font"])
        .as_dict()
        .unwrap();
    let base = |key: &str| {
        let font = fonts
            .get_deref(key.as_bytes(), &merged)
            .unwrap()
            .as_dict()
            .unwrap();
        String::from_utf8(font.get(b"BaseFont").unwrap().as_name().unwrap().to_vec()).unwrap()
    };
    assert_eq!(base("Helv"), "Helvetica");
    assert_eq!(base("Helv-2"), "Times-Roman");
    assert_eq!(base("Cour"), "Courier");
    assert_eq!(string(fields[3], "DA"), "/Helv-2 8 Tf 1 g");
    // Form-wide defaults stay those of the first input; the second input's
    // fields get theirs written on them where they set none.
    assert_eq!(
        entry(&merged, &["AcroForm", "DA"]).as_str().unwrap(),
        b"/Helv 10 Tf 0 g"
    );
    assert_eq!(entry(&merged, &["AcroForm", "Q"]).as_i64().unwrap(), 0);
    assert!(!fields[0].has(b"DA") && !fields[0].has(b"Q"));
    assert_eq!(string(fields[2], "DA"), "/Helv-2 12 Tf 0 g");
    assert_eq!(fields[2].get(b"Q").unwrap().as_i64().unwrap(), 1);
    assert_eq!(fields[3].get(b"Q").unwrap().as_i64().unwrap(), 2);
    assert!(
        entry(&merged, &["AcroForm", "NeedAppearances"])
            .as_bool()
            .unwrap()
    );
    let form = entry(&merged, &["AcroForm"]).as_dict().unwrap();
    assert!(!form.has(b"XFA") && !form.has(b"SigFlags"));
    let order = form.get(b"CO").unwrap().as_array().unwrap();
    assert_eq!(
        string(merged.dereference(&order[0]).as_dict().unwrap(), "T"),
        "name-2"
    );
    let found = notes(&[&first, &second]);
    let renamed = MergeNote {
        input: 1,
        kind: MergeNoteKind::FieldsRenamed(1),
    };
    let xfa = MergeNote {
        input: 1,
        kind: MergeNoteKind::XfaRemoved,
    };
    assert_eq!(found, [renamed, xfa]);
    // A form next to a plain document keeps everything as it is.
    let merged = merge(&[&draft("p", 1), &second]);
    let form = entry(&merged, &["AcroForm"]).as_dict().unwrap();
    assert_eq!(string(form, "DA"), "/Helv 12 Tf 0 g");
    assert_eq!(string(annotations(&merged, 2)[0], "T"), "name");
}

/// Two top-level fields of one input with the same name are one field with
/// two places on the page. They must stay one field.
#[test]
fn fields_sharing_a_name_within_an_input_stay_together() {
    let mut form = draft("a", 2);
    form.field(0, "total", Dictionary::new());
    form.field(1, "total", Dictionary::new());
    form.field(1, "other", Dictionary::new());
    let field_names = |merged: &Document<'static>| -> Vec<String> {
        let fields = entry(merged, &["AcroForm", "Fields"]).as_array().unwrap();
        let fields = fields.iter().map(|field| merged.dereference(field));
        fields
            .map(|field| string(field.as_dict().unwrap(), "T").to_string())
            .collect()
    };
    assert_eq!(field_names(&merge(&[&form])), ["total", "total", "other"]);
    assert_eq!(notes(&[&form]), []);
    let twice = merge(&[&form, &form]);
    assert_eq!(
        field_names(&twice),
        ["total", "total", "other", "total-2", "total-2", "other-2"]
    );
    let renamed = MergeNote {
        input: 1,
        kind: MergeNoteKind::FieldsRenamed(3),
    };
    assert_eq!(notes(&[&form, &form]), [renamed]);
}

#[test]
fn utf16_field_names_are_renamed_in_utf16() {
    let wide: Vec<u8> = [0xFE, 0xFF, 0x04, 0x16].to_vec();
    let mut form = draft("a", 1);
    let id = form.field(0, "x", Dictionary::new());
    form.doc
        .get_dictionary_mut(id)
        .unwrap()
        .set("T", Object::string_literal(wide.clone()));
    let merged = merge(&[&form, &form]);
    let second = annotations(&merged, 1)[0]
        .get(b"T")
        .unwrap()
        .as_str()
        .unwrap();
    assert_eq!(second, [&wide[..], &[0, b'-', 0, b'2']].concat());
}

/// The same name in another encoding is the same name.
#[test]
fn field_names_clash_in_every_encoding() {
    let form = |spelling: &[u8]| {
        let mut form = draft("a", 1);
        let id = form.field(0, "x", Dictionary::new());
        let field = form.doc.get_dictionary_mut(id).unwrap();
        field.set("T", Object::string_literal(spelling));
        form
    };
    let spellings: [&[u8]; 3] = [b"Na", b"\xFE\xFF\0N\0a", b"\xEF\xBB\xBFNa"];
    let forms = spellings.map(form);
    let merged = merge(&[&forms[0], &forms[1], &forms[2]]);
    let names = [0, 1, 2].map(|page| string(annotations(&merged, page)[0], "T"));
    assert_eq!(names, ["Na", "Na-2", "Na-3"]);
}

fn script(code: &str) -> Object<'static> {
    dict([("S", name("JavaScript")), ("JS", text(code))]).into()
}

/// The value of `key` in `dict`, through references.
fn at<'d>(
    document: &'d Document<'static>,
    dict: &'d Dictionary<'static>,
    key: &str,
) -> &'d Object<'static> {
    dict.get_deref(key.as_bytes(), document).unwrap()
}

/// The code of an action, whether `/JS` is a string or a stream.
fn code(document: &Document<'static>, action: &Object<'static>) -> String {
    let action = document.dereference(action).as_dict().unwrap();
    let bytes = match at(document, action, "JS") {
        Object::Stream(stream) => stream.decoded_content().unwrap().into_data().unwrap(),
        string => string.as_str().unwrap().to_vec(),
    };
    String::from_utf8(bytes).unwrap()
}

/// The document's own scripts, in the order they run.
fn document_scripts(document: &Document<'static>) -> Vec<(String, String)> {
    let tree = entry(document, &["Names", "JavaScript"]);
    let scripts = read_name_tree(document, tree).into_iter();
    scripts
        .map(|(key, value)| (String::from_utf8(key).unwrap(), code(document, &value)))
        .collect()
}

/// Scripts of an input whose fields are renamed find its own fields,
/// wherever the scripts are.
#[test]
fn scripts_follow_renamed_fields() {
    let look = r#"this.getField("Name").value = "Name""#;
    let mut form = draft("a", 1);
    form.field(
        0,
        "Name",
        dict([("AA", dict([("K", script(look))]).into())]),
    );
    // A packed stream, and a string in an object of its own.
    let mut stream = Stream::new(
        Dictionary::new(),
        look.repeat(9).replace("this", ";this").into(),
    );
    stream.compress(6);
    assert!(stream.dict.has(b"Filter"));
    let stream = form.add(stream);
    let action = form.add(dict([
        ("S", name("JavaScript")),
        ("JS", Object::Reference(stream)),
    ]));
    form.annotate(
        0,
        dict([("Subtype", name("Link")), ("A", Object::Reference(action))]),
    );
    let string = form.add(text(look));
    let mut next = script(r#"app.alert("Name")"#);
    next.as_dict_mut().unwrap().set(
        "Next",
        dict([("S", name("JavaScript")), ("JS", Object::Reference(string))]),
    );
    form.annotate(0, dict([("Subtype", name("Link")), ("A", next)]));
    form.bookmarks(&[("Fill in", form.fit(0), &[])]);
    let page = form.pages[0];
    let page = form.doc.get_dictionary_mut(page).unwrap();
    page.set("AA", dict([("O", script(r#"getField("Na" + "me")"#))]));
    let rows = script(r#"function clear() { getField("Name").value = "" }"#);
    let tree = dict([("Names", array([text("rows"), rows]))]);
    let tree = form.add(tree);
    form.names().set("JavaScript", tree);

    let merged = merge(&[&form, &form, &form]);
    let own = |page: usize| -> Vec<String> {
        let annotations = annotations(&merged, page);
        let action = |index: usize| at(&merged, annotations[index], "A");
        let events = at(&merged, annotations[0], "AA").as_dict().unwrap();
        let chained = at(&merged, action(2).as_dict().unwrap(), "Next");
        [events.get(b"K").unwrap(), action(1), action(2), chained]
            .map(|action| code(&merged, action))
            .to_vec()
    };
    let expected = |name: &str| {
        let look = look.replacen("Name", name, 1);
        let many = look.repeat(9).replace("this", ";this");
        [look.clone(), many, r#"app.alert("Name")"#.to_string(), look]
    };
    assert_eq!(own(0), expected("Name"));
    assert_eq!(own(1), expected("Name-2"));
    assert_eq!(own(2), expected("Name-3"));
    let opened = |page: usize| {
        let page = merged.get_dictionary(merged.page_ids()[page]).unwrap();
        code(
            &merged,
            at(&merged, page, "AA")
                .as_dict()
                .unwrap()
                .get(b"O")
                .unwrap(),
        )
    };
    assert_eq!(opened(0), r#"getField("Na" + "me")"#);
    assert_eq!(opened(2), r#"getField(pdfcField_3("Na" + "me"))"#);
    // The functions that this calls are defined before all other scripts,
    // and each input has its own function `clear`.
    let scripts = document_scripts(&merged);
    let names: Vec<&str> = scripts.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        [
            " pdfc fields-2",
            " pdfc fields-3",
            "rows",
            "rows-2",
            "rows-3"
        ]
    );
    assert!(scripts[1].1.contains("function pdfcField_3(name, how)"));
    assert!(
        scripts[1]
            .1
            .contains(r#"pdfcField_3.forth = {"Name": "Name-3"};"#)
    );
    assert!(
        scripts[1]
            .1
            .contains(r#"pdfcField_3.back = {"Name-3": "Name"};"#)
    );
    assert_eq!(
        scripts[2].1,
        r#"function clear() { getField("Name").value = "" }"#
    );
    assert_eq!(
        scripts[4].1,
        r#"function clear_3() { getField("Name-3").value = "" }"#
    );
    let renamed = |input| MergeNote {
        input,
        kind: MergeNoteKind::FieldsRenamed(1),
    };
    assert_eq!(notes(&[&form, &form, &form]), [renamed(1), renamed(2)]);
}

/// Without a clash nothing in a script changes.
#[test]
fn scripts_of_fields_that_keep_their_names_stay() {
    let code = r#"var a = 1; this.getField("Na" + "me"); eval(b)"#;
    let form = |tag: &str, field: &str| {
        let mut form = draft(tag, 1);
        form.field(0, field, dict([("AA", dict([("K", script(code))]).into())]));
        form
    };
    let (first, second) = (form("a", "Name"), form("b", "Other"));
    let merged = merge(&[&first, &second]);
    let events = at(&merged, annotations(&merged, 1)[0], "AA")
        .as_dict()
        .unwrap();
    assert_eq!(
        string(events.get(b"K").unwrap().as_dict().unwrap(), "JS"),
        code
    );
    assert!(!catalog(&merged).has(b"Names"));
    assert_eq!(notes(&[&first, &second]), []);
    // With one, a script that cannot be followed is reported.
    let lost = MergeNote {
        input: 1,
        kind: MergeNoteKind::ScriptsNotFollowed(1),
    };
    assert_eq!(notes(&[&first, &first])[1], lost);
}

/// Actions that submit, reset or hide fields, and locks of signatures, name
/// fields too.
#[test]
fn actions_follow_renamed_fields() {
    let mut form = draft("a", 1);
    let lock = dict([
        ("Type", name("SigFieldLock")),
        ("Action", name("Include")),
        ("Fields", array([text("Name"), text("Other.Name")])),
    ]);
    form.field(0, "Name", dict([("Lock", lock.into())]));
    let shared = form.add(text("Name.first"));
    let fields = form.add(array([text("Name"), Object::Reference(shared)]));
    let hidden = form.add(text("Name"));
    let widget = form.pages[0];
    for (kind, key, fields) in [
        (
            "ResetForm",
            "Fields",
            array([text("Name"), Object::Reference(widget)]),
        ),
        ("SubmitForm", "Fields", Object::Reference(fields)),
        ("Hide", "T", text("Name")),
        ("Hide", "T", Object::Reference(hidden)),
        // Not an action that names fields.
        ("Named", "T", text("Name")),
    ] {
        let action = dict([("S", name(kind)), (key, fields)]);
        form.annotate(0, dict([("Subtype", name("Link")), ("A", action.into())]));
    }
    let merged = merge(&[&form, &form]);
    let found = |page: usize| -> Vec<Vec<String>> {
        let annotations = annotations(&merged, page);
        let entries = annotations.iter().map(|annotation| {
            let key = if annotation.has(b"Lock") { "Lock" } else { "A" };
            let dict = at(&merged, annotation, key).as_dict().unwrap();
            let key = if dict.has(b"T") { "T" } else { "Fields" };
            let value = at(&merged, dict, key);
            let names = value
                .as_array()
                .map_or(std::slice::from_ref(value), Vec::as_slice);
            let names = names
                .iter()
                .filter_map(|name| merged.dereference(name).as_str().ok());
            names
                .map(|name| String::from_utf8(name.to_vec()).unwrap())
                .collect()
        });
        entries.collect()
    };
    let expected = |name: &str| {
        let first = format!("{name}.first");
        let names: [&[&str]; 6] = [
            &[name, "Other.Name"],
            &[name],
            &[name, &first],
            &[name],
            &[name],
            &["Name"],
        ];
        names.map(|names| names.iter().map(ToString::to_string).collect::<Vec<_>>())
    };
    assert_eq!(found(0), expected("Name"));
    assert_eq!(found(1), expected("Name-2"));
}

/// Some files write full names on their top-level fields. Those that begin
/// alike are found by that beginning, and stay together.
#[test]
fn fields_with_full_names_are_renamed_at_the_beginning() {
    let form = |tag: &str, names: &[&str]| {
        let mut form = draft(tag, 1);
        for field in names {
            form.field(0, field, Dictionary::new());
        }
        form
    };
    let field_names = |inputs: &[&Draft]| -> Vec<String> {
        let merged = merge(inputs);
        let fields = entry(&merged, &["AcroForm", "Fields"]).as_array().unwrap();
        let fields = fields.iter().map(|field| merged.dereference(field));
        fields
            .map(|field| string(field.as_dict().unwrap(), "T").to_string())
            .collect()
    };
    let first = form("a", &["quiz.1.a", "quiz.1.b", "end"]);
    let second = form("b", &["quiz.1.a", "quiz.2", "quiz-2.x", ".quiz", "last"]);
    assert_eq!(
        field_names(&[&first, &second])[3..],
        ["quiz-3.1.a", "quiz-3.2", "quiz-2.x", ".quiz", "last"]
    );
    // Only a name that is taken is changed, and what it becomes is taken.
    let third = form("c", &["quiz.3", "quiz-3.2"]);
    assert_eq!(
        field_names(&[&first, &second, &third])[8..],
        ["quiz.3", "quiz-3-3.2"]
    );
}

fn file_spec(document: &mut Draft, content: &str) -> Object<'static> {
    let stream = Stream::new(
        dict([("Type", name("EmbeddedFile"))]),
        content.as_bytes().to_vec(),
    );
    let stream = document.add(stream);
    let files = dict([("F", Object::Reference(stream))]);
    let spec = dict([
        ("Type", name("Filespec")),
        ("F", text("note.txt")),
        ("EF", Object::Dictionary(files)),
    ]);
    Object::Reference(document.add(spec))
}

#[test]
fn other_name_trees_are_combined_with_clashing_keys_renamed() {
    let mut first = draft("a", 1);
    let spec = file_spec(&mut first, "first");
    let files = first.add(dict([("Names", array([text("note.txt"), spec.clone()]))]));
    first.names().set("EmbeddedFiles", files);
    first.catalog().set("AF", array([spec]));
    let script = dict([("S", name("JavaScript")), ("JS", text("app.alert(1)"))]);
    let scripts = first.add(dict([(
        "Names",
        array([text("init"), Object::Dictionary(script)]),
    )]));
    first.names().set("JavaScript", scripts);
    let mut second = draft("b", 1);
    let spec = file_spec(&mut second, "second");
    // A tree with a kid, as larger files have.
    let leaf = second.add(dict([
        ("Names", array([text("note.txt"), spec.clone()])),
        ("Limits", array([text("note.txt"), text("note.txt")])),
    ]));
    let files = second.add(dict([("Kids", array([Object::Reference(leaf)]))]));
    second.names().set("EmbeddedFiles", files);
    second.catalog().set("AF", array([spec]));
    // A stray entry that is no tree at all.
    second.names().set("Type", name("Names"));

    let merged = merge(&[&first, &second]);
    let listed: Vec<String> = pdfc_ops::attach::list_attachments(&merged)
        .into_iter()
        .map(|file| file.name)
        .collect();
    assert_eq!(listed, ["note.txt", "note.txt-2"]);
    assert_eq!(
        pdfc_ops::attach::extract_attachment(&merged, "note.txt").unwrap(),
        b"first"
    );
    assert_eq!(
        pdfc_ops::attach::extract_attachment(&merged, "note.txt-2").unwrap(),
        b"second"
    );
    let scripts = read_name_tree(&merged, entry(&merged, &["Names", "JavaScript"]));
    assert_eq!(scripts.len(), 1);
    assert!(!entry(&merged, &["Names"]).as_dict().unwrap().has(b"Type"));
    let associated = entry(&merged, &["AF"]).as_array().unwrap();
    assert_eq!(associated.len(), 2);
    assert!(
        associated
            .iter()
            .all(|file| merged.dereference(file).as_dict().is_ok())
    );
}

/// Adds a layer and uses it on the first page. Returns the group.
fn layer(document: &mut Draft, title: &str) -> Object<'static> {
    let group = document.add(dict([("Type", name("OCG")), ("Name", text(title))]));
    let page = document.doc.get_dictionary_mut(document.pages[0]).unwrap();
    let resources = page.get_mut(b"Resources").unwrap().as_dict_mut().unwrap();
    if !resources.has(b"Properties") {
        resources.set("Properties", Dictionary::new());
    }
    let properties = resources
        .get_mut(b"Properties")
        .unwrap()
        .as_dict_mut()
        .unwrap();
    properties.set(title, group);
    Object::Reference(group)
}

fn layer_names(document: &Document<'static>, groups: &Object<'static>) -> Vec<String> {
    let groups = groups.as_array().unwrap().iter();
    groups
        .map(|group| string(document.dereference(group).as_dict().unwrap(), "Name").to_string())
        .collect()
}

#[test]
fn layers_keep_their_states() {
    let mut first = draft("a", 1);
    let (shown, hidden) = (layer(&mut first, "a-shown"), layer(&mut first, "a-hidden"));
    let config = dict([
        ("Order", array([shown.clone(), hidden.clone()])),
        ("OFF", array([hidden.clone()])),
        ("Locked", array([shown.clone()])),
    ]);
    let properties = dict([
        ("OCGs", array([shown, hidden])),
        ("D", Object::Dictionary(config)),
    ]);
    first.catalog().set("OCProperties", properties);
    // The second input turns everything off except what it lists.
    let mut second = draft("b", 1);
    let (shown, hidden) = (
        layer(&mut second, "b-shown"),
        layer(&mut second, "b-hidden"),
    );
    let config = dict([
        ("BaseState", name("OFF")),
        ("ON", array([shown.clone()])),
        ("Order", array([shown.clone()])),
        ("Intent", name("Design")),
    ]);
    let alternate = dict([
        ("Name", text("print")),
        ("BaseState", name("OFF")),
        ("ON", array([hidden.clone()])),
    ]);
    let properties = dict([
        ("OCGs", array([shown, hidden])),
        ("D", Object::Dictionary(config)),
        ("Configs", array([Object::Dictionary(alternate)])),
    ]);
    let properties = second.add(properties);
    second.catalog().set("OCProperties", properties);

    let merged = merge(&[&first, &second, &draft("p", 1)]);
    let names = |path: &[&str]| layer_names(&merged, entry(&merged, path));
    assert_eq!(
        names(&["OCProperties", "OCGs"]),
        ["a-shown", "a-hidden", "b-shown", "b-hidden"]
    );
    assert_eq!(
        names(&["OCProperties", "D", "OFF"]),
        ["a-hidden", "b-hidden"]
    );
    assert_eq!(
        names(&["OCProperties", "D", "Order"]),
        ["a-shown", "a-hidden", "b-shown"]
    );
    assert_eq!(names(&["OCProperties", "D", "Locked"]), ["a-shown"]);
    let config = entry(&merged, &["OCProperties", "D"]).as_dict().unwrap();
    assert!(!config.has(b"BaseState") && !config.has(b"ON"));
    assert_eq!(
        config.get(b"Intent").unwrap().as_array().unwrap(),
        &[name("Design")]
    );
    // Under the second input's alternate configuration, the layers of the
    // first input stay on.
    let alternate = entry(&merged, &["OCProperties", "Configs"])
        .as_array()
        .unwrap()[0]
        .as_dict()
        .unwrap();
    assert_eq!(
        layer_names(&merged, alternate.get(b"ON").unwrap()),
        ["b-hidden", "a-shown", "a-hidden"]
    );
    // The groups the pages use are the listed ones.
    let groups = entry(&merged, &["OCProperties", "OCGs"])
        .as_array()
        .unwrap();
    let page = merged.get_dictionary(merged.page_ids()[1]).unwrap();
    let used = page
        .get(b"Resources")
        .unwrap()
        .as_dict()
        .unwrap()
        .get(b"Properties")
        .unwrap();
    assert_eq!(
        used.as_dict().unwrap().get(b"b-hidden").unwrap(),
        &groups[3]
    );
}

#[test]
fn intents_labels_and_base_addresses() {
    let intent = |condition: &str| {
        Object::Dictionary(dict([
            ("Type", name("OutputIntent")),
            ("S", name("GTS_PDFA1")),
            ("OutputConditionIdentifier", text(condition)),
        ]))
    };
    let link = |document: &mut Draft, address: &str| {
        let action = dict([("S", name("URI")), ("URI", text(address))]);
        document.annotate(
            0,
            dict([
                ("Type", name("Annot")),
                ("Subtype", name("Link")),
                ("A", Object::Dictionary(action)),
            ]),
        );
    };
    let base = |address: &str| dict([("Base", text(address))]);
    let mut first = draft("a", 3);
    first
        .catalog()
        .set("OutputIntents", array([intent("first")]));
    let roman = Object::Dictionary(dict([("S", name("r"))]));
    let decimal = Object::Dictionary(dict([("S", name("D")), ("St", Object::Integer(1))]));
    let labels = dict([(
        "Nums",
        array([Object::Integer(0), roman, Object::Integer(2), decimal]),
    )]);
    first.catalog().set("PageLabels", labels);
    first.catalog().set("URI", base("https://example.org/a/"));
    link(&mut first, "page.html");
    link(&mut first, "https://elsewhere.example/");
    let mut second = draft("b", 2);
    second
        .catalog()
        .set("OutputIntents", array([intent("second")]));
    link(&mut second, "page.html");
    let mut third = draft("c", 2);
    let prefixed = Object::Dictionary(dict([("P", text("C-")), ("S", name("D"))]));
    third.catalog().set(
        "PageLabels",
        dict([("Nums", array([Object::Integer(1), prefixed]))]),
    );

    let merged = merge(&[&first, &second, &third]);
    let intents = entry(&merged, &["OutputIntents"]).as_array().unwrap();
    assert_eq!(intents.len(), 1);
    assert_eq!(
        string(intents[0].as_dict().unwrap(), "OutputConditionIdentifier"),
        "first"
    );
    assert_eq!(
        pdfc_ops::labels::page_labels(&merged),
        ["i", "ii", "1", "1", "2", "1", "C-1"]
    );
    // The inputs disagree on a base address, so the relative link of the
    // input that had one is resolved and no base is declared.
    assert!(!catalog(&merged).has(b"URI"));
    let address = |page: usize, index: usize| {
        let action = annotations(&merged, page)[index]
            .get(b"A")
            .unwrap()
            .as_dict()
            .unwrap();
        string(action, "URI").to_string()
    };
    assert_eq!(address(0, 0), "https://example.org/a/page.html");
    assert_eq!(address(0, 1), "https://elsewhere.example/");
    assert_eq!(address(3, 0), "page.html");
    // Inputs that agree keep the base and their links.
    let merged = merge(&[&first, &first]);
    assert_eq!(
        entry(&merged, &["URI", "Base"]).as_str().unwrap(),
        b"https://example.org/a/"
    );
    let action = annotations(&merged, 3)[0]
        .get(b"A")
        .unwrap()
        .as_dict()
        .unwrap();
    assert_eq!(string(action, "URI"), "page.html");
    // No input with labels: none are invented.
    assert!(!catalog(&merge(&[&second, &second])).has(b"PageLabels"));
}

/// A document with one signed signature field.
fn signed() -> Draft {
    let mut document = draft("s", 1);
    let signature = dict([
        ("Type", name("Sig")),
        ("ByteRange", array([Object::Integer(0)])),
        ("Contents", text("00")),
    ]);
    let signature = document.add(signature);
    let field = document.field(0, "approval", dict([("V", Object::Reference(signature))]));
    document
        .doc
        .get_dictionary_mut(field)
        .unwrap()
        .set("FT", name("Sig"));
    document.form().set("SigFlags", Object::Integer(3));
    document
}

#[test]
fn signatures_are_removed_or_refused() {
    let document = signed();
    let bytes = document.bytes();
    let remove = MergeOptions {
        signatures: SignaturePolicy::Remove,
        ..MergeOptions::default()
    };
    let merged = merge_pdfs_with(&[&bytes], &remove).unwrap();
    assert_eq!(
        merged.notes,
        [MergeNote {
            input: 0,
            kind: MergeNoteKind::SignaturesRemoved(1)
        }]
    );
    let merged = load(&merged.bytes);
    let field = annotations(&merged, 0)[0];
    assert_eq!(string(field, "T"), "approval");
    assert!(!field.has(b"V"));
    assert!(
        !entry(&merged, &["AcroForm"])
            .as_dict()
            .unwrap()
            .has(b"SigFlags")
    );
    assert!(merged.objects.values().all(|object| {
        object
            .as_dict()
            .map_or(true, |dict| !dict.has(b"ByteRange"))
    }));
    // Refusing is the default, as on every path that rewrites a file.
    let strict = MergeOptions::default();
    assert_eq!(strict.signatures, SignaturePolicy::Reject);
    let plain = draft("p", 1).bytes();
    for inputs in [vec![&bytes[..]], vec![&plain[..], &bytes[..]]] {
        assert!(matches!(
            merge_pdfs_with(&inputs, &strict),
            Err(MergeError::Unsupported(_))
        ));
        assert!(matches!(
            merge_pdfs(&inputs),
            Err(MergeError::Unsupported(_))
        ));
    }
    assert_eq!(merge_pdfs_with(&[&plain], &remove).unwrap().notes, []);
}

#[test]
fn a_page_listed_twice_is_merged_twice() {
    let mut document = draft("a", 2);
    let page = document.page(0);
    let pages = document
        .catalog()
        .get(b"Pages")
        .unwrap()
        .as_reference()
        .unwrap();
    let kids = document
        .doc
        .get_dictionary_mut(pages)
        .unwrap()
        .get_mut(b"Kids")
        .unwrap();
    kids.as_array_mut().unwrap().push(page);
    let end = document.fit(1);
    document.bookmarks(&[("end", end, &[])]);
    let bytes = document.bytes();
    let merged = merge_pdfs_with(&[&bytes, &bytes], &MergeOptions::default()).unwrap();
    let repaired = |input| MergeNote {
        input,
        kind: MergeNoteKind::PageTreeRepaired,
    };
    assert_eq!(merged.notes, [repaired(0), repaired(1)]);
    let merged = load(&merged.bytes);
    let pages = merged.page_ids();
    assert_eq!(pages.len(), 6);
    let texts = common::page_contents(&merged.save());
    assert_eq!(texts, ["a1", "a2", "a1", "a1", "a2", "a1"]);
    assert_eq!(
        pages.iter().collect::<std::collections::HashSet<_>>().len(),
        6
    );
    assert_eq!(
        titles(&merged)
            .iter()
            .map(|item| item.1)
            .collect::<Vec<_>>(),
        [Some(1), Some(4)]
    );
}

/// At most `MERGE_LAYERS_MAX` layers and `MERGE_FORM_FIELDS_MAX` top-level
/// fields are carried from one input. An input with one more of each
/// keeps exactly the limit: the last one within it passes, the first one
/// beyond it is left out.
#[test]
fn layers_and_fields_are_carried_up_to_their_limits() {
    use pdfc_ops::merge::{MERGE_FORM_FIELDS_MAX, MERGE_LAYERS_MAX};
    let mut document = draft("l", 1);
    let group = dict([("Type", name("OCG"))]);
    let groups: Vec<Object<'static>> = (0..=MERGE_LAYERS_MAX)
        .map(|_| Object::Reference(document.add(group.clone())))
        .collect();
    let (first, last) = (groups[0].clone(), groups[MERGE_LAYERS_MAX - 1].clone());
    let properties = dict([("OCGs", array(groups))]);
    document.catalog().set("OCProperties", properties);
    let fields: Vec<Object<'static>> = (0..=MERGE_FORM_FIELDS_MAX)
        .map(|index| {
            let field = dict([("FT", name("Tx")), ("MaxLen", Object::from(index))]);
            Object::Reference(document.add(field))
        })
        .collect();
    let form = dict([("Fields", array(fields))]);
    document.catalog().set("AcroForm", form);
    let merged = merge(&[&document]);
    let groups = entry(&merged, &["OCProperties", "OCGs"])
        .as_array()
        .unwrap();
    assert_eq!(groups.len(), MERGE_LAYERS_MAX);
    assert!(first != last && merged.dereference(&groups[0]).as_dict().is_ok());
    let fields = entry(&merged, &["AcroForm", "Fields"]).as_array().unwrap();
    assert_eq!(fields.len(), MERGE_FORM_FIELDS_MAX);
    let position = |field: &Object<'static>| {
        let field = merged.dereference(field).as_dict().unwrap();
        field.get(b"MaxLen").unwrap().as_i64().unwrap() as usize
    };
    assert_eq!(position(&fields[0]), 0);
    assert_eq!(
        position(&fields[MERGE_FORM_FIELDS_MAX - 1]),
        MERGE_FORM_FIELDS_MAX - 1
    );
}

/// A document with every kind of document-level data this merger carries.
fn everything() -> Draft {
    let mut document = draft("e", 2);
    let (start, end) = (document.fit(0), text("end"));
    document.bookmarks(&[("start", start, &["inside"]), ("end", end, &[])]);
    document.destinations(&[("end", 1)]);
    let target = document.fit(0);
    document.catalog().set("Dests", dict([("Old", target)]));
    document.link(0, text("end"));
    document.link(1, name("Old"));
    let calculate = dict([("C", script(r#"sum("name"); getField("na" + "me")"#))]);
    document.field(
        0,
        "name",
        dict([("DA", text("/Helv 9 Tf")), ("AA", calculate.into())]),
    );
    let sum = script(r#"function sum(n) { return getField(n).value + getField("name").value }"#);
    let scripts = document.add(dict([("Names", array([text("sum"), sum]))]));
    document.names().set("JavaScript", scripts);
    let helvetica = font(&mut document, "Helvetica");
    document.form().set(
        "DR",
        dict([("Font", Object::Dictionary(dict([("Helv", helvetica)])))]),
    );
    document.form().set("DA", text("/Helv 10 Tf 0 g"));
    let spec = file_spec(&mut document, "attached");
    let files = document.add(dict([("Names", array([text("note.txt"), spec.clone()]))]));
    document.names().set("EmbeddedFiles", files);
    document.catalog().set("AF", array([spec]));
    let group = layer(&mut document, "layer");
    let config = dict([
        ("Order", array([group.clone()])),
        ("OFF", array([group.clone()])),
    ]);
    document.catalog().set(
        "OCProperties",
        dict([("OCGs", array([group])), ("D", Object::Dictionary(config))]),
    );
    let intent = dict([("Type", name("OutputIntent")), ("S", name("GTS_PDFA1"))]);
    document
        .catalog()
        .set("OutputIntents", array([Object::Dictionary(intent)]));
    document
        .catalog()
        .set("URI", dict([("Base", text("https://example.org/"))]));
    let roman = Object::Dictionary(dict([("S", name("r"))]));
    document.catalog().set(
        "PageLabels",
        dict([("Nums", array([Object::Integer(0), roman]))]),
    );
    document
}

#[test]
fn merging_documents_is_deterministic_and_repeatable() {
    let (full, plain) = (everything().bytes(), draft("p", 1).bytes());
    let inputs = [&full[..], &plain[..], &full[..]];
    let once = merge_pdfs(&inputs).unwrap();
    for _ in 0..8 {
        assert_eq!(merge_pdfs(&inputs).unwrap(), once);
    }
    let merged = load(&once);
    assert_eq!(merged.page_ids().len(), 5);
    assert_eq!(titles(&merged).len(), 4);
    assert_eq!(page_of_name(&merged, "end"), Some(1));
    assert_eq!(page_of_name(&merged, "end-3"), Some(4));
    assert_eq!(page_of_name(&merged, "Old"), Some(0));
    assert_eq!(page_of_name(&merged, "Old-3"), Some(3));
    // The result is an ordinary input for the next merge, and merging a
    // single file changes nothing that is carried.
    let again = load(&merge_pdfs(&[&once, &once]).unwrap());
    assert_eq!(again.page_ids().len(), 10);
    assert_eq!(titles(&again).len(), 8);
    assert_eq!(
        entry(&again, &["AcroForm", "Fields"])
            .as_array()
            .unwrap()
            .len(),
        4
    );
    let single = load(&merge_pdfs(&[&full]).unwrap());
    assert_eq!(titles(&single), titles(&load(&full)));
    assert_eq!(pdfc_ops::labels::page_labels(&single), ["i", "ii"]);
    assert_eq!(
        entry(&single, &["URI", "Base"]).as_str().unwrap(),
        b"https://example.org/"
    );
}

#[test]
fn malformed_document_level_entries_are_left_out() {
    let empty = || Object::Dictionary(dict([("Count", Object::Integer(0))]));
    let cases: Vec<(&str, Object<'static>)> = vec![
        ("OCProperties", empty()),
        ("OCProperties", Object::Integer(1)),
        ("URI", empty()),
        ("URI", text("https://example.org/")),
        ("Outlines", empty()),
        ("AcroForm", empty()),
        (
            "AcroForm",
            Object::Dictionary(dict([(
                "Fields",
                array([Object::Integer(1), Object::Reference((99, 0))]),
            )])),
        ),
        ("Names", empty()),
        ("Names", array([])),
        ("Dests", empty()),
        ("Dests", Object::Null),
        ("AF", array([])),
        ("AF", Object::Reference((99, 0))),
        ("OutputIntents", array([Object::Integer(4)])),
        ("PageLabels", empty()),
        (
            "PageLabels",
            Object::Dictionary(dict([("Nums", array([text("x"), Object::Integer(1)]))])),
        ),
        ("StructTreeRoot", Object::Integer(7)),
        ("StructTreeRoot", Object::Reference((99, 0))),
        (
            "MarkInfo",
            Object::Dictionary(dict([("Marked", Object::Boolean(true))])),
        ),
    ];
    let good = draft("ok", 1).bytes();
    for (key, value) in cases {
        let bad = common::pdf_with_catalog_entry(key, value);
        for inputs in [
            vec![&bad[..]],
            vec![&good[..], &bad[..]],
            vec![&bad[..], &bad[..]],
        ] {
            let merged = load(&merge_pdfs(&inputs).unwrap());
            assert_eq!(merged.page_ids().len(), inputs.len(), "{key}");
        }
    }
}

#[test]
fn mutated_documents_never_panic() {
    let full = everything().bytes();
    let plain = draft("p", 1).bytes();
    let mut rng = Rng::new(0x6D65_7267_6564);
    let mut merged = 0;
    for _ in 0..600 {
        let mutated = mutate(&full, &mut rng);
        match merge_pdfs(&[&plain, &mutated, &full]) {
            Ok(_) => merged += 1,
            // The look at the catalog and the full load must agree on
            // damaged files too.
            Err(error) => assert!(!error.to_string().contains("changed"), "{error}"),
        }
    }
    // Most mutations leave a readable document behind.
    assert!(merged > 100, "{merged}");
}

// ---- one input at a time ---------------------------------------------

/// A document with one tagged paragraph.
fn tagged() -> Draft {
    let mut document = draft("t", 1);
    let page = document.pages[0];
    let root = document.add(dict([("Type", name("StructTreeRoot"))]));
    let element = document.add(dict([
        ("Type", name("StructElem")),
        ("S", name("P")),
        ("P", Object::Reference(root)),
        ("Pg", Object::Reference(page)),
        ("K", Object::Integer(0)),
    ]));
    let marked = array([Object::Reference(element)]);
    let parents = dict([("Nums", array([Object::Integer(0), marked]))]);
    let tree = document.doc.get_dictionary_mut(root).unwrap();
    tree.set("K", array([Object::Reference(element)]));
    tree.set("ParentTree", parents);
    let page = document.doc.get_dictionary_mut(page).unwrap();
    page.set("StructParents", Object::Integer(0));
    let language = document.add(text("en-GB"));
    let catalog = document.catalog();
    catalog.set("StructTreeRoot", root);
    catalog.set("Lang", language);
    catalog.set("MarkInfo", dict([("Marked", Object::Boolean(true))]));
    document
}

/// A document of one page with `size` bytes of page contents.
fn with_noise(size: usize) -> Vec<u8> {
    let mut document = draft("large", 1);
    let noise = Stream::new(Dictionary::new(), vec![b'x'; size]);
    let noise = document.add(noise);
    let page = document.pages[0];
    let page = document.doc.get_dictionary_mut(page).unwrap();
    page.set("Contents", noise);
    document.bytes()
}

/// Input sets that take every path of the merge.
fn input_sets() -> Vec<Vec<Vec<u8>>> {
    let (full, tags) = (everything().bytes(), tagged().bytes());
    let plain = draft("p", 3).bytes();
    let classic = common::flat_pdf("c", "1.4", 2);
    let damaged = common::break_startxref(&plain);
    vec![
        vec![plain.clone()],
        vec![plain.clone(), classic.clone(), plain.clone()],
        vec![damaged.clone(), plain.clone(), damaged.clone()],
        vec![full.clone(), plain.clone(), full.clone()],
        vec![tags.clone(), tags.clone()],
        // Too large to stay parsed from the look at it to its copy.
        vec![plain, with_noise(17 << 20), full.clone()],
        vec![tags, damaged, full, classic],
    ]
}

#[test]
fn every_way_of_merging_gives_the_same_file() {
    let options = MergeOptions::default();
    let dir = std::env::temp_dir().join(format!("pdfc-merge-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (set, inputs) in input_sets().into_iter().enumerate() {
        let slices: Vec<&[u8]> = inputs.iter().map(Vec::as_slice).collect();
        let whole = merge_pdfs_with(&slices, &options).unwrap();
        assert!(load(&whole.bytes).page_ids().len() >= inputs.len());

        let mut written = Vec::new();
        let notes = merge_pdfs_to(&slices, &options, &mut written).unwrap();
        assert!(written == whole.bytes, "set {set}: written differs");
        assert_eq!(notes, whole.notes);

        let mut written = Vec::new();
        let fetch = |input: usize| Ok(inputs[input].clone());
        let notes = merge_fetched(inputs.len(), fetch, &options, &mut written).unwrap();
        assert!(written == whole.bytes, "set {set}: fetched differs");
        assert_eq!(notes, whole.notes);

        let paths: Vec<_> = (0..inputs.len())
            .map(|input| dir.join(format!("{set}-{input}.pdf")))
            .collect();
        for (path, bytes) in paths.iter().zip(&inputs) {
            std::fs::write(path, bytes).unwrap();
        }
        let mut written = Vec::new();
        let notes = merge_files(&paths, &options, &mut written).unwrap();
        assert!(written == whole.bytes, "set {set}: files differ");
        assert_eq!(notes, whole.notes);
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn inputs_are_fetched_in_order_and_at_most_twice() {
    // Beyond what is kept between the two passes.
    let large = with_noise(3 << 20);
    let mut asked = Vec::new();
    let fetch = |input: usize| {
        asked.push(input);
        Ok(large.clone())
    };
    merge_fetched(3, fetch, &MergeOptions::default(), Vec::new()).unwrap();
    assert_eq!(asked, [0, 1, 2, 1, 2]);
}

#[test]
fn an_input_that_changes_between_the_passes_is_refused() {
    let (plain, full) = (draft("p", 1).bytes(), everything().bytes());
    // Too long to be kept, so that it is fetched again.
    let long = |bytes: &[u8]| [bytes, &vec![b'\n'; 5 << 20]].concat();
    let mut calls = 0;
    let fetch = |_: usize| {
        calls += 1;
        Ok(long(if calls == 1 { &plain } else { &full }))
    };
    let error = merge_fetched(1, fetch, &MergeOptions::default(), Vec::new()).unwrap_err();
    assert!(error.to_string().contains("changed"), "{error}");
}

/// A target that takes `left` bytes and then fails.
struct Full {
    left: usize,
}

impl std::io::Write for Full {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.left == 0 {
            return Err(std::io::Error::other("disk full"));
        }
        let taken = bytes.len().min(self.left);
        self.left -= taken;
        Ok(taken)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn failures_to_read_and_write_are_reported() {
    let options = MergeOptions::default();
    let fetch = |_: usize| Err(std::io::Error::other("gone"));
    let error = merge_fetched(2, fetch, &options, Vec::new()).unwrap_err();
    assert!(error.to_string().contains("input 0"), "{error}");
    assert!(error.to_string().contains("gone"), "{error}");

    let input = everything().bytes();
    let length = merge_pdfs(&[&input, &input]).unwrap().len();
    // Failing at the start, inside an object, and at the last byte.
    for left in [0, 10, length / 2, length - 1] {
        let target = Full { left };
        let error = merge_pdfs_to(&[&input, &input], &options, target).unwrap_err();
        assert!(error.to_string().contains("disk full"), "{left}: {error}");
    }
    let target = Full { left: length };
    assert!(merge_pdfs_to(&[&input, &input], &options, target).is_ok());
}

#[test]
fn refusals_are_the_same_in_every_way_of_merging() {
    let options = MergeOptions::default();
    let good = draft("g", 1).bytes();
    for bad in [signed().bytes(), b"not a PDF".to_vec(), Vec::new()] {
        let inputs = [&good[..], &bad[..]];
        let expected = merge_pdfs_with(&inputs, &options).unwrap_err().to_string();
        let error = merge_pdfs_to(&inputs, &options, Vec::new()).unwrap_err();
        assert_eq!(error.to_string(), expected);
        let fetch = |input: usize| Ok(inputs[input].to_vec());
        let error = merge_fetched(2, fetch, &options, Vec::new()).unwrap_err();
        assert_eq!(error.to_string(), expected);
    }
}
