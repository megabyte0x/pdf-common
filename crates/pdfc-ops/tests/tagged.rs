//! Tags survive merging and page extraction, and stay consistent.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;

use pdfc_core::{Dictionary, Document, Object, ObjectId, Stream};
use pdfc_ops::merge::{MergeNote, MergeNoteKind, MergeOptions, merge_pdfs_with};
use pdfc_ops::nametree::{read_name_tree, read_number_tree};
use pdfc_ops::structure::{PDF2_NAMESPACE, STRUCTURE_DEPTH_MAX, accessibility_xmp};
use pdfc_ops::subset::{
    PageSubsetter, extract_range, split_by_bookmarks, split_by_ranges, split_every,
    split_single_pages,
};
use pdfc_ops::{MergeError, extract_pages, merge_pdfs};

fn name(text: &str) -> Object<'static> {
    Object::name(text)
}

fn array(items: impl IntoIterator<Item = Object<'static>>) -> Object<'static> {
    Object::Array(items.into_iter().collect())
}

/// What a test document varies.
#[derive(Clone)]
struct Spec {
    title: &'static str,
    pages: usize,
    language: Option<&'static str>,
    /// Role that the custom type `Fancy` maps to.
    fancy: &'static str,
    part: &'static str,
    pdf2: bool,
}

const PLAIN: Spec = Spec {
    title: "Plain",
    pages: 2,
    language: Some("en"),
    fancy: "P",
    part: "1",
    pdf2: false,
};

struct Maker {
    doc: Document<'static>,
    pages: Vec<ObjectId>,
    marks: Vec<Vec<Object<'static>>>,
    parents: Vec<(i64, Object<'static>)>,
}

impl Maker {
    fn element(&mut self, kind: &str, parent: ObjectId) -> ObjectId {
        self.doc.add_object(Dictionary::from_iter([
            ("Type", name("StructElem")),
            ("S", name(kind)),
            ("P", parent.into()),
        ]))
    }

    fn set(&mut self, id: ObjectId, key: &str, value: impl Into<Object<'static>>) {
        self.doc.get_dictionary_mut(id).unwrap().set(key, value);
    }

    fn kid(&mut self, id: ObjectId, value: impl Into<Object<'static>>) {
        let dict = self.doc.get_dictionary_mut(id).unwrap();
        if let Ok(kids) = dict.get_mut(b"K") {
            kids.as_array_mut().unwrap().push(value.into());
        } else {
            dict.set("K", array([value.into()]));
        }
    }

    /// An element with one marked-content sequence on `page`.
    fn leaf(&mut self, kind: &str, parent: ObjectId, page: usize) -> ObjectId {
        let id = self.element(kind, parent);
        self.kid(parent, id);
        let mcid = self.marks[page].len();
        self.set(id, "Pg", self.pages[page]);
        self.kid(id, mcid);
        self.marks[page].push(id.into());
        id
    }
}

/// A document whose every page has a heading, a custom paragraph with a
/// link to the page, and a table whose cell names its header by ID. An
/// empty cell and a paragraph running over the first two pages are included.
fn tagged(spec: &Spec) -> Document<'static> {
    let mut doc = Document::with_version(if spec.pdf2 { "2.0" } else { "1.7" });
    let tree = doc.new_object_id();
    let catalog = doc.new_object_id();
    let page_root = doc.new_object_id();
    let pages: Vec<ObjectId> = (0..spec.pages).map(|_| doc.new_object_id()).collect();
    let mut make = Maker {
        doc,
        marks: vec![Vec::new(); spec.pages],
        parents: Vec::new(),
        pages,
    };
    make.doc.objects.insert(
        tree,
        Dictionary::from_iter([("Type", name("StructTreeRoot"))]).into(),
    );
    let top = make.element("Document", tree);
    make.kid(tree, top);
    if spec.pdf2 {
        let namespace = make.doc.add_object(Dictionary::from_iter([
            ("Type", name("Namespace")),
            ("NS", Object::string_literal(PDF2_NAMESPACE)),
        ]));
        make.set(top, "NS", namespace);
        make.set(tree, "Namespaces", array([namespace.into()]));
    }
    let mut links = Vec::new();
    let mut ids = Vec::new();
    for page in 0..spec.pages {
        make.leaf("H1", top, page);
        let fancy = make.leaf("Fancy", top, page);
        make.set(fancy, "C", name("Boxed"));
        let link = make.element("Link", fancy);
        make.kid(fancy, link);
        let key = (spec.pages + page) as i64;
        let annotation = make.doc.add_object(Dictionary::from_iter([
            ("Type", name("Annot")),
            ("Subtype", name("Link")),
            ("Rect", array([0.into(), 0.into(), 9.into(), 9.into()])),
            ("Contents", Object::string_literal("Go")),
            ("StructParent", Object::Integer(key)),
            ("Dest", Object::string_literal(format!("page{page}"))),
        ]));
        make.kid(
            link,
            Dictionary::from_iter([
                ("Type", name("OBJR")),
                ("Obj", annotation.into()),
                ("Pg", make.pages[page].into()),
            ]),
        );
        make.parents.push((key, link.into()));
        links.push(annotation);
        let table = make.element("Table", top);
        make.kid(top, table);
        let row = make.element("TR", table);
        make.kid(table, row);
        let header = make.leaf("TH", row, page);
        make.set(header, "ID", Object::string_literal(format!("h{page}")));
        ids.push(Object::string_literal(format!("h{page}")));
        ids.push(header.into());
        let cell = make.leaf("TD", row, page);
        let headers = array([Object::string_literal(format!("h{page}"))]);
        make.set(
            cell,
            "A",
            Dictionary::from_iter([("O", name("Table")), ("Headers", headers)]),
        );
        let blank = make.element("TD", row);
        make.kid(row, blank);
    }
    let names = Dictionary::from_iter([("Names", Object::Array(ids))]);
    make.set(tree, "IDTree", names);
    if spec.pages > 1 {
        let long = make.leaf("P", top, 0);
        let mcid = make.marks[1].len();
        make.marks[1].push(long.into());
        let next = Dictionary::from_iter([
            ("Type", name("MCR")),
            ("Pg", make.pages[1].into()),
            ("MCID", mcid.into()),
        ]);
        make.kid(long, next);
    }
    finish(make, spec, [tree, catalog, page_root], &links)
}

fn finish(
    mut make: Maker,
    spec: &Spec,
    [tree, catalog, page_root]: [ObjectId; 3],
    links: &[ObjectId],
) -> Document<'static> {
    let mut destinations = Vec::new();
    for (page, &link) in links.iter().enumerate() {
        let count = make.marks[page].len();
        let mut content = String::new();
        for mcid in 0..count {
            let _ = writeln!(content, "/P <</MCID {mcid}>> BDC 0 0 1 1 re f EMC");
        }
        let content = make
            .doc
            .add_object(Stream::new(Dictionary::new(), content.into_bytes()));
        let id = make.pages[page];
        let marks = std::mem::take(&mut make.marks[page]);
        make.parents.push((page as i64, Object::Array(marks)));
        make.doc.objects.insert(
            id,
            Dictionary::from_iter([
                ("Type", name("Page")),
                ("Parent", page_root.into()),
                (
                    "MediaBox",
                    array([0.into(), 0.into(), 99.into(), 99.into()]),
                ),
                ("Contents", content.into()),
                ("StructParents", page.into()),
                ("Tabs", name("S")),
                ("Annots", array([link.into()])),
            ])
            .into(),
        );
        destinations.push(Object::string_literal(format!("page{page}")));
        destinations.push(array([id.into(), name("Fit")]));
    }
    let kids = make.pages.iter().copied().map(Object::from).collect();
    make.doc.objects.insert(
        page_root,
        Dictionary::from_iter([
            ("Type", name("Pages")),
            ("Kids", Object::Array(kids)),
            ("Count", spec.pages.into()),
        ])
        .into(),
    );
    make.parents.sort_by_key(|(key, _)| *key);
    let nums = make
        .parents
        .drain(..)
        .flat_map(|(k, v)| [k.into(), v])
        .collect();
    let parents = make
        .doc
        .add_object(Dictionary::from_iter([("Nums", Object::Array(nums))]));
    make.set(tree, "ParentTree", parents);
    make.set(
        tree,
        "RoleMap",
        Dictionary::from_iter([("Fancy", name(spec.fancy))]),
    );
    let class = Dictionary::from_iter([("O", name("Layout")), ("Owner", name(spec.title))]);
    make.set(tree, "ClassMap", Dictionary::from_iter([("Boxed", class)]));

    let outline = make.doc.new_object_id();
    let items: Vec<ObjectId> = (0..spec.pages).map(|_| make.doc.new_object_id()).collect();
    for (index, &id) in items.iter().enumerate() {
        let mut item = Dictionary::from_iter([
            (
                "Title",
                Object::string_literal(format!("{} {index}", spec.title)),
            ),
            ("Parent", outline.into()),
            ("Dest", array([make.pages[index].into(), name("Fit")])),
        ]);
        if index > 0 {
            item.set("Prev", items[index - 1]);
        }
        if let Some(&next) = items.get(index + 1) {
            item.set("Next", next);
        }
        make.doc.objects.insert(id, item.into());
    }
    make.doc.objects.insert(
        outline,
        Dictionary::from_iter([
            ("First", Object::from(items[0])),
            ("Last", items[items.len() - 1].into()),
            ("Count", items.len().into()),
        ])
        .into(),
    );
    let mut root = Dictionary::from_iter([
        ("Type", name("Catalog")),
        ("Pages", page_root.into()),
        ("StructTreeRoot", tree.into()),
        ("Outlines", outline.into()),
    ]);
    root.set("MarkInfo", Dictionary::from_iter([("Marked", true)]));
    root.set(
        "ViewerPreferences",
        Dictionary::from_iter([("DisplayDocTitle", true)]),
    );
    let names = Dictionary::from_iter([("Names", Object::Array(destinations))]);
    root.set("Names", Dictionary::from_iter([("Dests", names)]));
    if let Some(language) = spec.language {
        root.set("Lang", Object::string_literal(language));
    }
    let packet = accessibility_xmp(Some(spec.title), Some((spec.part, None)));
    let header = Dictionary::from_iter([("Type", name("Metadata")), ("Subtype", name("XML"))]);
    root.set("Metadata", make.doc.add_object(Stream::new(header, packet)));
    make.doc.objects.insert(catalog, root.into());
    make.doc.trailer.set("Root", catalog);
    make.doc
}

fn bytes(spec: &Spec) -> Vec<u8> {
    tagged(spec).save_modern()
}

/// Checks that content, parent tree, IDs, bookmarks and names agree, and
/// prints the tree: types after role mapping, page numbers and header links.
fn audit(document: &Document<'_>) -> String {
    let catalog = document.catalog().unwrap();
    let tree_id = catalog
        .get(b"StructTreeRoot")
        .unwrap()
        .as_reference()
        .unwrap();
    let tree = document.get_dictionary(tree_id).unwrap();
    let pages: HashMap<ObjectId, usize> = document
        .page_ids()
        .into_iter()
        .enumerate()
        .map(|(index, id)| (id, index))
        .collect();
    let parents: BTreeMap<i64, Object<'_>> =
        read_number_tree(document, tree.get(b"ParentTree").unwrap())
            .into_iter()
            .collect();
    assert!(parents.keys().all(|&key| {
        key < tree
            .get(b"ParentTreeNextKey")
            .map_or(i64::MAX, |o| o.as_i64().unwrap())
    }));
    let ids: HashMap<Vec<u8>, ObjectId> = tree
        .get(b"IDTree")
        .map(|root| {
            read_name_tree(document, root)
                .into_iter()
                .map(|(id, element)| (id, element.as_reference().unwrap()))
                .collect()
        })
        .unwrap_or_default();
    let audit = Audit {
        document,
        tree,
        pages,
        parents,
        ids,
    };
    let mut out = String::new();
    for kid in tree.get(b"K").unwrap().as_array().unwrap() {
        audit.element(kid.as_reference().unwrap(), tree_id, 0, &mut out);
    }
    out
}

struct Audit<'d, 'a> {
    document: &'d Document<'a>,
    tree: &'d Dictionary<'a>,
    pages: HashMap<ObjectId, usize>,
    parents: BTreeMap<i64, Object<'a>>,
    ids: HashMap<Vec<u8>, ObjectId>,
}

impl Audit<'_, '_> {
    fn element(&self, id: ObjectId, parent: ObjectId, depth: usize, out: &mut String) {
        let dict = self.document.get_dictionary(id).unwrap();
        assert_eq!(dict.get(b"P").unwrap().as_reference().unwrap(), parent);
        let kind = dict.get(b"S").unwrap().as_name().unwrap();
        let _ = write!(
            out,
            "{}{}",
            " ".repeat(depth),
            String::from_utf8_lossy(kind)
        );
        if let Ok(roles) = self.tree.get(b"RoleMap").and_then(Object::as_dict)
            && let Ok(role) = roles.get(kind)
        {
            let _ = write!(out, ">{}", String::from_utf8_lossy(role.as_name().unwrap()));
        }
        if let Ok(class) = dict.get(b"C") {
            let classes = self.tree.get(b"ClassMap").unwrap().as_dict().unwrap();
            let value = classes.get(class.as_name().unwrap()).unwrap();
            let owner = value.as_dict().unwrap().get(b"Owner").unwrap();
            let _ = write!(
                out,
                " class {}",
                String::from_utf8_lossy(owner.as_name().unwrap())
            );
        }
        if let Ok(language) = dict.get(b"Lang") {
            let _ = write!(
                out,
                " lang {}",
                String::from_utf8_lossy(language.as_str().unwrap())
            );
        }
        if let Ok(own) = dict.get(b"ID") {
            assert_eq!(self.ids[own.as_str().unwrap()], id);
        }
        if let Ok(table) = dict.get(b"A") {
            let headers = table.as_dict().unwrap().get(b"Headers").unwrap();
            for header in headers.as_array().unwrap() {
                let target = self.ids[header.as_str().unwrap()];
                let sibling = self.document.get_dictionary(target).unwrap();
                assert_eq!(sibling.get(b"P").unwrap().as_reference().unwrap(), parent);
                out.push_str(" headed");
            }
        }
        out.push('\n');
        let page = dict.get(b"Pg").and_then(Object::as_reference).ok();
        let Ok(kids) = dict.get(b"K").and_then(Object::as_array) else {
            return;
        };
        for kid in kids {
            match kid {
                Object::Reference(child) => self.element(*child, id, depth + 1, out),
                Object::Integer(mcid) => self.content(page.unwrap(), *mcid, id, depth, out),
                Object::Dictionary(item) => {
                    let page = item.get(b"Pg").unwrap().as_reference().unwrap();
                    if let Ok(mcid) = item.get(b"MCID") {
                        self.content(page, mcid.as_i64().unwrap(), id, depth, out);
                    } else {
                        self.object(page, item, id, depth, out);
                    }
                }
                other => panic!("kid {other:?}"),
            }
        }
    }

    fn content(&self, page: ObjectId, mcid: i64, id: ObjectId, depth: usize, out: &mut String) {
        let key = self.document.get_dictionary(page).unwrap();
        let key = key.get(b"StructParents").unwrap().as_i64().unwrap();
        let owners = self
            .document
            .dereference(&self.parents[&key])
            .as_array()
            .unwrap();
        assert_eq!(owners[mcid as usize], Object::Reference(id));
        let _ = writeln!(out, "{}page {}", " ".repeat(depth + 1), self.pages[&page]);
    }

    fn object(
        &self,
        page: ObjectId,
        item: &Dictionary<'_>,
        id: ObjectId,
        depth: usize,
        out: &mut String,
    ) {
        let object = self
            .document
            .get_dictionary(item.get(b"Obj").unwrap().as_reference().unwrap());
        let object = object.unwrap();
        let key = object.get(b"StructParent").unwrap().as_i64().unwrap();
        assert_eq!(self.parents[&key], Object::Reference(id));
        let names = self.document.catalog().unwrap().get(b"Names").unwrap();
        let names = names.as_dict().unwrap().get(b"Dests").unwrap();
        let wanted = object.get(b"Dest").unwrap().as_str().unwrap();
        let (_, target) = read_name_tree(self.document, names)
            .into_iter()
            .find(|(name, _)| name == wanted)
            .unwrap();
        assert_eq!(target.as_array().unwrap()[0], Object::Reference(page));
        let _ = writeln!(
            out,
            "{}link on {}",
            " ".repeat(depth + 1),
            self.pages[&page]
        );
    }
}

/// `text` with page numbers moved by `pages` and lines indented by one.
fn shifted(text: &str, pages: usize) -> String {
    let mut out = String::new();
    for line in text.lines() {
        out.push(' ');
        match line.rsplit_once(' ') {
            Some((head, number)) if number.parse::<usize>().is_ok() => {
                let _ = writeln!(out, "{head} {}", number.parse::<usize>().unwrap() + pages);
            }
            _ => {
                let _ = writeln!(out, "{line}");
            }
        }
    }
    out
}

fn page_ids(document: &Document<'_>) -> Vec<ObjectId> {
    let root = document.catalog().unwrap().get_deref(b"Pages", document);
    let kids = root.unwrap().as_dict().unwrap().get(b"Kids").unwrap();
    let kids = kids.as_array().unwrap().iter();
    kids.map(|kid| kid.as_reference().unwrap()).collect()
}

fn titles(document: &Document<'_>) -> Vec<(String, Option<usize>)> {
    pdfc_ops::outline::read_bookmarks(document)
        .unwrap()
        .into_iter()
        .map(|item| (item.title, item.page))
        .collect()
}

fn xmp(document: &Document<'_>) -> String {
    pdfc_ops::metadata::read_xmp(document)
        .map(|packet| String::from_utf8(packet).unwrap())
        .unwrap_or_default()
}

#[test]
fn merged_tags_equal_the_tags_of_the_inputs() {
    let first = Spec {
        pages: 3,
        title: "First",
        ..PLAIN
    };
    let second = Spec {
        title: "Second",
        ..PLAIN
    };
    let inputs = [bytes(&first), bytes(&second), bytes(&first)];
    let slices: Vec<&[u8]> = inputs.iter().map(Vec::as_slice).collect();
    let merged = merge_pdfs(&slices).unwrap();
    let merged = Document::load(&merged).unwrap();
    let mut expected = "Document\n".to_string();
    for (input, pages) in inputs.iter().zip([0, 3, 5]) {
        expected.push_str(&shifted(&audit(&Document::load(input).unwrap()), pages));
    }
    // The second and third inputs map their own `Fancy` and `Boxed`; the
    // class of the second differs and is renamed, which `audit` resolves.
    assert_eq!(audit(&merged), expected);
    let catalog = merged.catalog().unwrap();
    assert_eq!(catalog.get(b"Lang").unwrap().as_str().unwrap(), b"en");
    for (holder, key) in [
        ("MarkInfo", "Marked"),
        ("ViewerPreferences", "DisplayDocTitle"),
    ] {
        let dict = catalog.get(holder.as_bytes()).unwrap().as_dict().unwrap();
        assert_eq!(dict.get(key.as_bytes()).unwrap(), &Object::Boolean(true));
    }
    let packet = xmp(&merged);
    assert!(packet.contains(">First<") && packet.contains("<pdfuaid:part>1<"));
    let marks = titles(&merged);
    assert_eq!(marks.len(), 8);
    assert_eq!(marks[3], ("Second 0".to_string(), Some(3)));
    assert_eq!(marks[7], ("First 2".to_string(), Some(7)));
}

#[test]
fn a_single_input_keeps_its_own_root() {
    let input = bytes(&PLAIN);
    let merged = merge_pdfs(&[&input]).unwrap();
    let merged = Document::load(&merged).unwrap();
    assert_eq!(audit(&merged), audit(&Document::load(&input).unwrap()));
}

#[test]
fn clashing_roles_and_standard_type_overrides_stay_apart() {
    let quote = Spec {
        fancy: "BlockQuote",
        ..PLAIN
    };
    let mut remapped = tagged(&PLAIN);
    let tree = remapped.catalog().unwrap().get(b"StructTreeRoot").unwrap();
    let tree = tree.as_reference().unwrap();
    let roles = Dictionary::from_iter([("Fancy", name("P")), ("P", name("H2"))]);
    remapped
        .get_dictionary_mut(tree)
        .unwrap()
        .set("RoleMap", roles);
    let inputs = [bytes(&PLAIN), bytes(&quote), remapped.save()];
    let slices: Vec<&[u8]> = inputs.iter().map(Vec::as_slice).collect();
    let merged = merge_pdfs(&slices).unwrap();
    let text = audit(&Document::load(&merged).unwrap());
    assert_eq!(text.matches("Fancy>P class").count(), 2, "{text}");
    assert_eq!(
        text.matches("Fancy-2>BlockQuote class").count(),
        2,
        "{text}"
    );
    // `P` of the third input means H2, but not for the other inputs.
    assert_eq!(text.matches("P-3>H2\n").count(), 1, "{text}");
    assert_eq!(text.matches("\n  P\n").count(), 2, "{text}");
    assert_eq!(text.matches("Fancy-3>P-3 class").count(), 2, "{text}");
}

#[test]
fn languages_are_never_invented() {
    let german = Spec {
        language: Some("de"),
        ..PLAIN
    };
    let unknown = Spec {
        language: None,
        ..PLAIN
    };
    let merge = |specs: &[&Spec]| {
        let inputs: Vec<Vec<u8>> = specs.iter().map(|spec| bytes(spec)).collect();
        let slices: Vec<&[u8]> = inputs.iter().map(Vec::as_slice).collect();
        let merged = Document::load(&merge_pdfs(&slices).unwrap())
            .unwrap()
            .into_owned();
        let language = merged
            .catalog()
            .unwrap()
            .get(b"Lang")
            .ok()
            .map(|o| o.as_str().unwrap().to_vec());
        (language, audit(&merged))
    };
    let (language, text) = merge(&[&PLAIN, &german]);
    assert_eq!(language.as_deref(), Some(b"en".as_slice()));
    assert_eq!(text.matches("Document lang de").count(), 1);
    assert!(!text.contains("lang en"));
    let (language, text) = merge(&[&german, &unknown]);
    assert_eq!(language, None);
    assert_eq!(text.matches("Document lang de").count(), 1);
}

#[test]
fn identifiers_and_versions_follow_the_inputs() {
    let modern = Spec {
        pdf2: true,
        part: "2",
        ..PLAIN
    };
    let both = merge_pdfs(&[&bytes(&modern), &bytes(&modern)]).unwrap();
    let both = Document::load(&both).unwrap();
    assert_eq!(both.version, "2.0");
    assert!(xmp(&both).contains("<pdfuaid:part>2<"));
    let catalog = both.catalog().unwrap();
    let tree = catalog
        .get_deref(b"StructTreeRoot", &both)
        .unwrap()
        .as_dict()
        .unwrap();
    let namespaces = tree.get(b"Namespaces").unwrap().as_array().unwrap();
    assert_eq!(namespaces.len(), 1);
    let top = tree.get(b"K").unwrap().as_array().unwrap()[0]
        .as_reference()
        .unwrap();
    assert_eq!(
        both.get_dictionary(top).unwrap().get(b"NS").unwrap(),
        &namespaces[0]
    );
    let mixed = merge_pdfs(&[&bytes(&PLAIN), &bytes(&modern)]).unwrap();
    assert!(!xmp(&Document::load(&mixed).unwrap()).contains("<pdfuaid:part>"));

    let mut upgraded = tagged(&PLAIN);
    let root = upgraded
        .trailer
        .get(b"Root")
        .unwrap()
        .as_reference()
        .unwrap();
    upgraded
        .get_dictionary_mut(root)
        .unwrap()
        .set("Version", name("2.0"));
    let merged = merge_pdfs(&[&upgraded.save()]).unwrap();
    assert!(merged.starts_with(b"%PDF-2.0"));
}

/// Tagged and untagged inputs together keep the tags, but the result makes
/// no claim for the whole document.
#[test]
fn tagged_and_untagged_inputs_keep_the_tags_without_the_claim() {
    let mut plain = tagged(&PLAIN);
    let root = plain.trailer.get(b"Root").unwrap().as_reference().unwrap();
    let catalog = plain.get_dictionary_mut(root).unwrap();
    for key in [
        "StructTreeRoot",
        "MarkInfo",
        "Outlines",
        "Names",
        "Metadata",
    ] {
        catalog.remove(key.as_bytes());
    }
    pdfc_ops::doc::remove_unused_objects(&mut plain);
    let mut unlinked = plain.clone();
    for id in unlinked.page_ids() {
        unlinked.get_dictionary_mut(id).unwrap().remove(b"Annots");
    }
    pdfc_ops::doc::remove_unused_objects(&mut unlinked);
    let untagged = unlinked.save();
    assert!(merge_pdfs(&[&untagged]).is_ok());
    let good = bytes(&PLAIN);
    let alone = audit(&Document::load(&merge_pdfs(&[&good]).unwrap()).unwrap());
    let pages = PLAIN.pages;
    for (order, inputs) in [[&good, &untagged], [&untagged, &good]]
        .into_iter()
        .enumerate()
    {
        let inputs = inputs.map(Vec::as_slice);
        let merged = merge_pdfs_with(&inputs, &MergeOptions::default()).unwrap();
        let note = MergeNote {
            input: 1 - order,
            kind: MergeNoteKind::Untagged,
        };
        assert_eq!(merged.notes, [note]);
        let document = Document::load(&merged.bytes).unwrap();
        assert_eq!(document.page_ids().len(), pages * 2);
        let catalog = document.catalog().unwrap();
        let marked = catalog.get(b"MarkInfo").unwrap().as_dict().unwrap();
        assert_eq!(marked.get(b"Marked").unwrap(), &Object::Boolean(false));
        assert!(!catalog.has(b"Lang"));
        assert!(!xmp(&document).contains("<pdfuaid:part>"));
        // The tags of the tagged input are all there, on its own pages, and
        // its language moved from the catalog to its top element.
        let moved = |line: &str| match line.rsplit_once(' ') {
            Some((head, number)) if order == 1 && number.parse::<usize>().is_ok() => {
                format!("{head} {}", number.parse::<usize>().unwrap() + pages)
            }
            _ => line.to_string(),
        };
        let expected: Vec<String> = alone.lines().map(moved).collect();
        let expected = expected.join("\n");
        let expected = expected.trim().replacen("Document", "Document lang en", 1);
        assert_eq!(audit(&document).trim(), expected);
    }
}

#[test]
fn extraction_keeps_the_tags_of_the_chosen_pages() {
    let spec = Spec { pages: 4, ..PLAIN };
    let input = bytes(&spec);
    let part = extract_pages(&input, &[2, 0]).unwrap();
    let part = Document::load(&part).unwrap();
    let text = audit(&part);
    // Elements keep their reading order; page 0 is now second.
    let page = |label: &str, number: usize| {
        format!(
            " H1\n  page {number}\n Fancy>P class {label}\n  page {number}\n  Link\n   link on {number}\n \
             Table\n  TR\n   TH\n    page {number}\n   TD headed\n    page {number}\n   TD\n"
        )
    };
    let expected = format!(
        "Document\n{}{} P\n  page 1\n",
        page("Plain", 1),
        page("Plain", 0)
    );
    assert_eq!(text, expected);
    assert_eq!(
        titles(&part),
        [
            ("Plain 0".to_string(), Some(1)),
            ("Plain 2".to_string(), Some(0))
        ]
    );
    let packet = xmp(&part);
    assert!(packet.contains(">Plain<") && !packet.contains("<pdfuaid:part>"));
    let source = Document::load(&input).unwrap().objects.len();
    assert!(
        part.objects.len() < source,
        "left-behind pages are not copied"
    );
}

type Parts = Vec<Vec<u8>>;

#[test]
fn every_split_keeps_the_same_tags() {
    for pdf2 in [false, true] {
        let spec = Spec {
            pages: 5,
            pdf2,
            ..PLAIN
        };
        let input = bytes(&spec);
        let by_bookmarks = split_by_bookmarks(&input, 0).unwrap();
        let by_bookmarks = by_bookmarks.into_iter().map(|(_, part)| part).collect();
        let whole: Vec<u32> = (0..5).collect();

        let cases: Vec<(Parts, Vec<Vec<u32>>)> = vec![
            (
                split_single_pages(&input).unwrap(),
                whole.iter().map(|&page| vec![page]).collect(),
            ),
            (by_bookmarks, whole.iter().map(|&page| vec![page]).collect()),
            (
                split_every(&input, 2).unwrap(),
                vec![vec![0, 1], vec![2, 3], vec![4]],
            ),
            (
                split_by_ranges(&input, &["2-3", "5,1", "1-end"]).unwrap(),
                vec![vec![1, 2], vec![4, 0], whole.clone()],
            ),
            (
                vec![extract_range(&input, "4,2").unwrap()],
                vec![vec![3, 1]],
            ),
        ];
        for (parts, pages) in cases {
            assert_eq!(parts.len(), pages.len());
            for (part, pages) in parts.iter().zip(&pages) {
                let part = Document::load(part).unwrap();
                let same = extract_pages(&input, pages).unwrap();
                let same = Document::load(&same).unwrap();
                assert_eq!(audit(&part), audit(&same), "{pages:?}");
                let expected: BTreeMap<String, Option<usize>> = pages
                    .iter()
                    .enumerate()
                    .map(|(place, page)| (format!("Plain {page}"), Some(place)))
                    .collect();
                assert_eq!(
                    titles(&part).into_iter().collect::<BTreeMap<_, _>>(),
                    expected
                );
                let catalog = part.catalog().unwrap();
                assert_eq!(catalog.get(b"Lang").unwrap().as_str().unwrap(), b"en");
                let packet = xmp(&part);
                assert!(packet.contains(">Plain<") && !packet.contains("<pdfuaid:part>"));
            }
        }
    }
}

#[test]
fn a_part_holds_no_more_for_a_longer_document() {
    let count = |pages: usize| {
        let input = bytes(&Spec { pages, ..PLAIN });
        let part = &split_single_pages(&input).unwrap()[3];
        Document::load(part).unwrap().objects.len()
    };
    assert_eq!(count(5), count(40));
}

#[test]
fn a_repeated_page_is_copied_without_tags() {
    let input = bytes(&PLAIN);
    for part in [
        extract_pages(&input, &[1, 1]).unwrap(),
        extract_range(&input, "2,2").unwrap(),
    ] {
        let part = Document::load(&part).unwrap();
        let pages = page_ids(&part);
        assert_eq!(pages.len(), 2);
        let has = |page: usize, key: &[u8]| part.get_dictionary(pages[page]).unwrap().has(key);
        assert!(has(0, b"StructParents") && has(0, b"Annots"));
        assert!(!has(1, b"StructParents") && !has(1, b"Annots"));
        let catalog = part.catalog().unwrap();
        let marks = catalog.get(b"MarkInfo").unwrap().as_dict().unwrap();
        assert!(!marks.get(b"Marked").unwrap().as_bool().unwrap());
        assert!(audit(&part).starts_with("Document lang en\n H1\n  page 0\n"));
    }
}

/// A table with one row per entry of `rows`, each a list of cells: the
/// page of the cell's content, or `None` for a blank one.
fn table(rows: &[&[Option<usize>]]) -> Vec<u8> {
    let mut doc = tagged(&PLAIN);
    let tree = doc.catalog().unwrap().get(b"StructTreeRoot").unwrap();
    let tree = tree.as_reference().unwrap();
    let pages = page_ids(&doc);
    let element = |kind: &str, parent: ObjectId| {
        Dictionary::from_iter([("S", name(kind)), ("P", parent.into())])
    };
    let table = doc.new_object_id();
    let mut kids = Vec::new();
    for cells in rows {
        let row = doc.new_object_id();
        let mut own = Vec::new();
        for cell in *cells {
            let mut dict = element("TD", row);
            if let Some(page) = cell {
                dict.set("Pg", pages[*page]);
                dict.set("K", 0);
            }
            own.push(doc.add_object(dict).into());
        }
        let mut dict = element("TR", table);
        if !own.is_empty() {
            dict.set("K", array(own));
        }
        doc.objects.insert(row, dict.into());
        kids.push(row.into());
    }
    let mut dict = element("Table", tree);
    dict.set("K", array(kids));
    doc.objects.insert(table, dict.into());
    doc.get_dictionary_mut(tree).unwrap().set("K", table);
    doc.save()
}

/// Cells per row of the table that is the only top element.
fn cells(part: &[u8]) -> Vec<usize> {
    let document = Document::load(part).unwrap();
    let kids = |id: ObjectId| -> Vec<ObjectId> {
        let dict = document.get_dictionary(id).unwrap();
        let Ok(kids) = dict.get(b"K").and_then(Object::as_array) else {
            return Vec::new();
        };
        kids.iter()
            .filter_map(|kid| kid.as_reference().ok())
            .collect()
    };
    let tree = document.catalog().unwrap().get(b"StructTreeRoot").unwrap();
    let top = kids(tree.as_reference().unwrap());
    let rows = top.first().map(|&table| kids(table)).unwrap_or_default();
    rows.into_iter().map(|row| kids(row).len()).collect()
}

#[test]
fn blank_cells_stay_with_their_neighbours() {
    let one = Some(0);
    let two = Some(1);
    let input = table(&[
        &[None, None],
        &[None, one, None],
        &[None],
        &[],
        &[one, None, two, None, None],
        &[None, None, two],
        &[None, None],
    ]);
    let parts = split_single_pages(&input).unwrap();
    assert_eq!(cells(&parts[0]), [2, 3, 1, 0, 2]);
    assert_eq!(cells(&parts[1]), [3, 3, 2]);
    // A tree without any content belongs to no page: only its top stays.
    let empty = split_single_pages(&table(&[&[None]])).unwrap();
    assert_eq!(cells(&empty[0]), []);
    assert_eq!(audit(&Document::load(&empty[0]).unwrap()), "Table\n");
}

#[test]
fn the_title_can_come_from_the_info_dictionary() {
    let mut doc = tagged(&PLAIN);
    let root = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
    doc.get_dictionary_mut(root).unwrap().remove(b"Metadata");
    pdfc_ops::metadata::set_info(&mut doc, "Title", Some("From Info"));
    let part = extract_pages(&doc.save(), &[1]).unwrap();
    assert!(xmp(&Document::load(&part).unwrap()).contains(">From Info<"));
}

#[test]
fn bookmarks_follow_named_destinations() {
    let mut doc = tagged(&Spec { pages: 3, ..PLAIN });
    let catalog = doc.catalog().unwrap().clone();
    let outline = catalog.get(b"Outlines").unwrap().as_reference().unwrap();
    let first = doc.get_dictionary(outline).unwrap().get(b"First").unwrap();
    let first = first.as_reference().unwrap();
    let next = |doc: &Document<'_>, id: ObjectId| {
        let next = doc.get_dictionary(id).unwrap().get(b"Next").unwrap();
        next.as_reference().unwrap()
    };
    let second = next(&doc, first);
    let third = next(&doc, second);
    // The second is a string, the third a name listed in the catalog. The
    // third also goes below the second.
    let item = doc.get_dictionary_mut(second).unwrap();
    item.set("Dest", Object::string_literal("page1"));
    item.remove(b"Next");
    item.set("First", third);
    item.set("Last", third);
    item.set("Count", 1);
    let action = Dictionary::from_iter([("S", name("GoTo")), ("D", name("Old"))]);
    let item = doc.get_dictionary_mut(third).unwrap();
    item.remove(b"Dest");
    item.remove(b"Prev");
    item.set("Parent", second);
    item.set("A", action);
    let page = page_ids(&doc)[2];
    let old = Dictionary::from_iter([("Old", array([page.into(), name("Fit")]))]);
    let root = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
    doc.get_dictionary_mut(root).unwrap().set("Dests", old);
    let split = split_single_pages(&doc.save()).unwrap();
    let parts: Vec<Document<'_>> = split
        .iter()
        .map(|part| Document::load(part).unwrap())
        .collect();
    assert_eq!(titles(&parts[1]), [("Plain 1".to_string(), Some(0))]);
    // The parent of a bookmark that stays is kept, but leads nowhere.
    let bookmarks = pdfc_ops::outline::read_bookmarks(&parts[2]).unwrap();
    assert_eq!(bookmarks.len(), 1);
    assert_eq!(
        (&bookmarks[0].title[..], bookmarks[0].page),
        ("Plain 1", None)
    );
    assert_eq!(bookmarks[0].children.len(), 1);
    assert_eq!(bookmarks[0].children[0].title, "Plain 2");
    let has_old = |part: &Document<'_>| part.catalog().unwrap().has(b"Dests");
    assert!(has_old(&parts[2]) && !has_old(&parts[1]));
    // A chain that comes back to a known bookmark is cut there.
    doc.get_dictionary_mut(second).unwrap().set("Next", first);
    let split = split_single_pages(&doc.save()).unwrap();
    let looped = Document::load(&split[0]).unwrap();
    assert_eq!(titles(&looped), [("Plain 0".to_string(), Some(0))]);
}

#[test]
fn damaged_trees_are_repaired_or_left_out() {
    let mut doc = tagged(&PLAIN);
    let tree = doc.catalog().unwrap().get(b"StructTreeRoot").unwrap();
    let tree = tree.as_reference().unwrap();
    let top = doc.get_dictionary(tree).unwrap().get(b"K").unwrap();
    let top = top.as_array().unwrap()[0].as_reference().unwrap();
    let kids = doc.get_dictionary_mut(top).unwrap().get_mut(b"K").unwrap();
    kids.as_array_mut().unwrap().push(top.into());
    // This one names a page as its parent.
    let mut wrong = doc.clone();
    let first = wrong.get_dictionary(top).unwrap().get(b"K").unwrap();
    let first = first.as_array().unwrap()[0].as_reference().unwrap();
    let page = page_ids(&wrong)[0];
    wrong.get_dictionary_mut(first).unwrap().set("P", page);
    let looped = wrong.save();
    for (number, part) in split_single_pages(&looped).unwrap().iter().enumerate() {
        let part = Document::load(part).unwrap();
        let same = extract_pages(&bytes(&PLAIN), &[number as u32]).unwrap();
        assert_eq!(audit(&part), audit(&Document::load(&same).unwrap()));
    }
    // An element written in place is refused by one and ignored by the other.
    let kids = doc.get_dictionary_mut(top).unwrap().get_mut(b"K").unwrap();
    let kids = kids.as_array_mut().unwrap();
    kids.pop();
    kids.push(Dictionary::from_iter([("S", name("P"))]).into());
    let direct = doc.save();
    assert!(matches!(
        extract_pages(&direct, &[0]),
        Err(MergeError::Unsupported(_))
    ));
    for part in split_single_pages(&direct).unwrap() {
        let part = Document::load(&part).unwrap();
        assert!(!part.catalog().unwrap().has(b"StructTreeRoot"));
    }
}

fn chain(depth: usize) -> Vec<u8> {
    let mut doc = tagged(&Spec { pages: 1, ..PLAIN });
    let tree = doc
        .catalog()
        .unwrap()
        .get(b"StructTreeRoot")
        .unwrap()
        .as_reference()
        .unwrap();
    let mut parent = tree;
    let ids: Vec<ObjectId> = (0..depth).map(|_| doc.new_object_id()).collect();
    for (index, &id) in ids.iter().enumerate() {
        let mut element = Dictionary::from_iter([("S", name("Div")), ("P", parent.into())]);
        if let Some(&next) = ids.get(index + 1) {
            element.set("K", next);
        }
        doc.objects.insert(id, element.into());
        parent = id;
    }
    doc.get_dictionary_mut(tree)
        .unwrap()
        .set("K", array([ids[0].into()]));
    doc.save()
}

#[test]
fn depth_is_limited_and_cycles_fail() {
    assert!(merge_pdfs(&[&chain(STRUCTURE_DEPTH_MAX)]).is_ok());
    assert!(matches!(
        merge_pdfs(&[&chain(STRUCTURE_DEPTH_MAX + 1)]),
        Err(MergeError::Unsupported(_))
    ));
    let mut doc = tagged(&PLAIN);
    let tree = doc
        .catalog()
        .unwrap()
        .get(b"StructTreeRoot")
        .unwrap()
        .as_reference()
        .unwrap();
    let top = doc
        .get_dictionary(tree)
        .unwrap()
        .get(b"K")
        .unwrap()
        .as_array()
        .unwrap()[0]
        .clone();
    let id = top.as_reference().unwrap();
    let kids = doc.get_dictionary_mut(id).unwrap().get_mut(b"K").unwrap();
    kids.as_array_mut().unwrap().push(top);
    assert!(matches!(
        merge_pdfs(&[&doc.save()]),
        Err(MergeError::Invalid(_))
    ));
}

#[test]
fn damaged_tag_objects_never_panic() {
    let doc = tagged(&PLAIN);
    let good = bytes(&PLAIN);
    let ids: Vec<ObjectId> = doc.objects.keys().copied().collect();
    let junk = [
        Object::Null,
        Object::Integer(-1),
        array([]),
        Dictionary::new().into(),
        name("X"),
        Object::Reference(ids[0]),
    ];
    for &id in &ids {
        let Ok(dict) = doc.get_dictionary(id) else {
            continue;
        };
        let keys: Vec<Vec<u8>> = dict.iter().map(|(key, _)| key.to_vec()).collect();
        for key in keys {
            for value in &junk {
                let mut damaged = doc.clone();
                let dict = damaged.get_dictionary_mut(id).unwrap();
                dict.set(key.clone(), value.clone());
                let damaged = damaged.save();
                for result in [
                    merge_pdfs(&[&damaged, &good]),
                    extract_pages(&damaged, &[1]),
                    extract_pages(&damaged, &[0, 1, 0]),
                ]
                .into_iter()
                .flatten()
                {
                    assert!(Document::load(&result).is_ok());
                }
                if PageSubsetter::new(&damaged).is_ok() {
                    for part in split_single_pages(&damaged).unwrap() {
                        assert!(Document::load(&part).is_ok());
                    }
                }
            }
        }
    }
}
