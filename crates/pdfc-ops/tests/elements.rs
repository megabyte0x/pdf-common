//! Tags of PDF 2.0: namespaces, pronunciation, references, attributes and
//! links to elements.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fmt::Write;

use pdfc_core::{Dictionary, Document, Object, ObjectId, Stream};
use pdfc_ops::elements::{
    Alphabet, Attribute, Element, Namespace, Pronunciation, RoleTarget, TextPosition,
    action_element, add_namespace, add_pronunciation_lexicon, go_to_element_action,
    go_to_element_in_file_action, identify, list_elements, list_namespaces, pronunciation_lexicons,
    set_attribute, set_kind, set_pronunciation, set_references,
};
use pdfc_ops::{OpsError, extract_pages, merge_pdfs};

fn dict<const N: usize>(entries: [(&str, Object<'static>); N]) -> Dictionary<'static> {
    entries.into_iter().collect()
}

fn list<const N: usize>(items: [Object<'static>; N]) -> Object<'static> {
    Object::Array(items.into())
}

/// Two pages. On each: a paragraph, a list, a table with a header cell and
/// a note, each with one piece of content.
fn tagged() -> Document<'static> {
    let mut doc = Document::with_version("2.0");
    let [catalog, pages, tree, top] = std::array::from_fn(|_| doc.new_object_id());
    let mut kids = Vec::new();
    let mut nums = Vec::new();
    let mut page_ids = Vec::new();
    for number in 0..2i64 {
        let page = doc.new_object_id();
        let mut marks = Vec::new();
        let mut content = String::new();
        let mut add = |doc: &mut Document<'static>, path: &[&'static str]| {
            // One element inside another, the last with the content.
            let mut parent = top;
            for (depth, &kind) in path.iter().enumerate() {
                let mut element = dict([
                    ("Type", Object::name("StructElem")),
                    ("S", Object::name(kind)),
                    ("P", parent.into()),
                ]);
                let id = doc.new_object_id();
                if depth + 1 == path.len() {
                    element.set("Pg", page);
                    element.set("K", marks.len() as i64);
                    let mark = marks.len();
                    let _ = writeln!(content, "/{kind} <</MCID {mark}>> BDC 0 0 9 9 re f EMC");
                    marks.push(id.into());
                }
                doc.objects.insert(id, element.into());
                if depth == 0 {
                    kids.push(id.into());
                } else {
                    doc.get_dictionary_mut(parent).unwrap().set("K", id);
                }
                parent = id;
            }
        };
        add(&mut doc, &["P"]);
        add(&mut doc, &["L", "LI", "LBody"]);
        add(&mut doc, &["Table", "TR", "TH"]);
        add(&mut doc, &["Note"]);
        let content = Stream::new(Dictionary::new(), content.into_bytes());
        let content = doc.add_object(content);
        nums.extend([number.into(), Object::Array(marks)]);
        let entries = dict([
            ("Type", Object::name("Page")),
            ("Parent", pages.into()),
            ("MediaBox", list([0.into(), 0.into(), 99.into(), 99.into()])),
            ("Resources", Dictionary::new().into()),
            ("Contents", content.into()),
            ("StructParents", number.into()),
        ]);
        doc.objects.insert(page, entries.into());
        page_ids.push(page.into());
    }
    let parents = doc.add_object(dict([("Nums", Object::Array(nums))]));
    for (id, entries) in [
        (
            top,
            dict([
                ("Type", Object::name("StructElem")),
                ("S", Object::name("Document")),
                ("P", tree.into()),
                ("K", Object::Array(kids)),
            ]),
        ),
        (
            tree,
            dict([
                ("Type", Object::name("StructTreeRoot")),
                ("K", top.into()),
                ("ParentTree", parents.into()),
                ("ParentTreeNextKey", 2.into()),
            ]),
        ),
        (
            pages,
            dict([
                ("Type", Object::name("Pages")),
                ("Count", 2.into()),
                ("Kids", Object::Array(page_ids)),
            ]),
        ),
        (
            catalog,
            dict([
                ("Type", Object::name("Catalog")),
                ("Pages", pages.into()),
                ("StructTreeRoot", tree.into()),
                ("MarkInfo", dict([("Marked", true.into())]).into()),
            ]),
        ),
    ] {
        doc.objects.insert(id, entries.into());
    }
    doc.trailer.set("Root", catalog);
    doc
}

fn of_kind(elements: &[Element], kind: &str) -> Vec<ObjectId> {
    let of = elements.iter().filter(|element| element.kind == kind);
    of.map(|element| element.id).collect()
}

fn find(elements: &[Element], id: ObjectId) -> &Element {
    elements.iter().find(|element| element.id == id).unwrap()
}

/// What `pdfc-check` calls an error in the saved file.
fn errors(file: &[u8]) -> Vec<String> {
    let doc = Document::load(file).unwrap();
    pdfc_check::check(&doc, &pdfc_check::Options::default())
        .findings
        .iter()
        .filter(|finding| finding.kind.severity() == pdfc_check::Severity::Error)
        .map(ToString::to_string)
        .collect()
}

fn keep(name: &str, file: &[u8]) {
    if let Ok(folder) = std::env::var("PDFC_ELEMENTS_OUT") {
        std::fs::write(format!("{folder}/{name}"), file).unwrap();
    }
}

const RECIPES: &str = "https://example.com/recipes";
const LEXICON: &[u8] = b"<lexicon version=\"1.0\" alphabet=\"ipa\" xml:lang=\"en\"/>";

/// Everything that this module writes, in one document.
fn full() -> Document<'static> {
    let mut doc = tagged();
    let elements = list_elements(&doc).unwrap();
    let paragraphs = of_kind(&elements, "P");
    let notes = of_kind(&elements, "Note");
    let lists = of_kind(&elements, "L");
    let headers = of_kind(&elements, "TH");

    let said = Pronunciation {
        alphabet: Alphabet::Ipa,
        phonemes: "t\u{259}\u{2c8}me\u{26a}to\u{28a}".to_owned(),
    };
    set_pronunciation(&mut doc, paragraphs[0], Some(&said)).unwrap();
    let said = Pronunciation {
        alphabet: Alphabet::XSampa,
        phonemes: "t@\"meIt@U".to_owned(),
    };
    set_pronunciation(&mut doc, paragraphs[1], Some(&said)).unwrap();
    add_pronunciation_lexicon(&mut doc, "words.pls", LEXICON).unwrap();
    set_references(&mut doc, paragraphs[0], &[notes[0]]).unwrap();
    set_references(&mut doc, notes[0], &[paragraphs[0]]).unwrap();

    set_attribute(&mut doc, lists[0], &Attribute::ContinuedList(true)).unwrap();
    set_attribute(&mut doc, lists[1], &Attribute::ContinuedFrom(lists[0])).unwrap();
    set_attribute(&mut doc, headers[0], &Attribute::ShortHeader("Qty")).unwrap();
    let raised = Attribute::TextPosition(TextPosition::Superscript);
    set_attribute(&mut doc, notes[1], &raised).unwrap();
    let centred = Attribute::Of {
        owner: "Layout",
        key: "TextAlign",
        value: Object::name("Center"),
    };
    set_attribute(&mut doc, notes[1], &centred).unwrap();

    let space = Namespace {
        name: RECIPES.to_owned(),
        roles: vec![(
            "step".to_owned(),
            RoleTarget {
                kind: "P".to_owned(),
                namespace: None,
            },
        )],
        has_schema: false,
    };
    add_namespace(&mut doc, &space).unwrap();
    set_kind(&mut doc, paragraphs[1], "step", Some(RECIPES)).unwrap();
    let minutes = Attribute::InNamespace {
        namespace: RECIPES,
        key: "minutes",
        value: 20.into(),
    };
    set_attribute(&mut doc, paragraphs[1], &minutes).unwrap();
    doc
}

#[test]
fn what_is_written_reads_back() {
    let before = list_elements(&tagged()).unwrap();
    assert_eq!(before.len(), 17);
    assert_eq!(before[0].kind, "Document");
    assert_eq!(before[1].parent, Some(before[0].id));
    let paragraphs = of_kind(&before, "P");
    let (notes, lists) = (of_kind(&before, "Note"), of_kind(&before, "L"));
    let headers = of_kind(&before, "TH");

    let file = full().save_modern();
    keep("full.pdf", &file);
    assert_eq!(errors(&file), [""; 0]);
    let doc = Document::load(&file).unwrap();
    let after = list_elements(&doc).unwrap();
    assert_eq!(after.len(), before.len());

    let first = find(&after, paragraphs[0]);
    let said = first.pronunciation.clone().unwrap();
    assert_eq!(said.alphabet, Alphabet::Ipa);
    assert_eq!(said.phonemes, "t\u{259}\u{2c8}me\u{26a}to\u{28a}");
    assert_eq!(first.refers_to, [notes[0]]);
    assert_eq!(find(&after, notes[0]).refers_to, [paragraphs[0]]);
    assert_eq!(pronunciation_lexicons(&doc), [LEXICON]);

    let start = find(&after, lists[0]);
    let goes_on = &find(&after, lists[1]).attributes;
    assert_eq!((goes_on.len(), goes_on[0].owner.as_str()), (1, "List"));
    let from = goes_on[0].values.get(b"ContinuedFrom").unwrap();
    assert_eq!(from.as_str().ok(), start.identifier.as_deref());
    let short = &find(&after, headers[0]).attributes[0];
    assert_eq!(short.owner, "Table");
    assert_eq!(
        short.values.get(b"Short").unwrap().as_str().unwrap(),
        b"Qty"
    );
    let layout = &find(&after, notes[1]).attributes;
    assert_eq!(layout.len(), 1, "one set for each owner");
    let position = layout[0].values.get(b"TextPosition").unwrap();
    assert_eq!(position.as_name().unwrap(), b"Sup");
    assert!(layout[0].values.has(b"TextAlign"));

    let step = find(&after, paragraphs[1]);
    assert_eq!(
        (step.kind.as_str(), step.namespace.as_deref()),
        ("step", Some(RECIPES))
    );
    let own = &step.attributes[0];
    assert_eq!(
        (own.owner.as_str(), own.namespace.as_deref()),
        ("NSO", Some(RECIPES))
    );
    assert_eq!(own.values.get(b"minutes").unwrap(), &Object::Integer(20));
    let spaces = list_namespaces(&doc);
    assert_eq!(spaces.len(), 1);
    assert_eq!(spaces[0].roles[0].0, "step");
    assert_eq!(spaces[0].roles[0].1.kind, "P");
}

#[test]
fn merges_and_extracts_keep_it() {
    let file = full().save();
    let merged = merge_pdfs(&[&file, &file]).unwrap();
    keep("merged.pdf", &merged);
    assert_eq!(errors(&merged), [""; 0]);
    let doc = Document::load(&merged).unwrap();
    assert_eq!(pronunciation_lexicons(&doc), [LEXICON, LEXICON]);
    let elements = list_elements(&doc).unwrap();
    // Each list goes on from the one of its own input.
    let lists = of_kind(&elements, "L");
    assert_eq!(lists.len(), 4);
    let mut identifiers = Vec::new();
    for pair in lists.chunks(2) {
        let start = find(&elements, pair[0]).identifier.clone().unwrap();
        let goes_on = &find(&elements, pair[1]).attributes[0];
        let from = goes_on.values.get(b"ContinuedFrom").unwrap();
        assert_eq!(from.as_str().unwrap(), start);
        identifiers.push(start);
    }
    assert_ne!(identifiers[0], identifiers[1]);
    let spoken = elements
        .iter()
        .filter(|element| element.pronunciation.is_some());
    assert_eq!(spoken.count(), 4);
    let steps = elements
        .iter()
        .filter(|element| element.namespace.as_deref() == Some(RECIPES));
    assert_eq!(steps.count(), 2);
    for note in of_kind(&elements, "Note") {
        for other in &find(&elements, note).refers_to {
            assert_eq!(find(&elements, *other).refers_to, [note]);
        }
    }

    let second = extract_pages(&file, &[1]).unwrap();
    keep("second.pdf", &second);
    assert_eq!(errors(&second), [""; 0]);
    let doc = Document::load(&second).unwrap();
    assert_eq!(pronunciation_lexicons(&doc), [LEXICON]);
    let elements = list_elements(&doc).unwrap();
    assert_eq!(elements.len(), 9);
    let steps = elements
        .iter()
        .filter(|element| element.namespace.is_some());
    assert_eq!(steps.count(), 1);
    assert_eq!(list_namespaces(&doc).len(), 1);
}

/// The element that the link on each page leads to.
fn links(doc: &Document<'_>) -> Vec<Option<ObjectId>> {
    let pages = doc.page_ids().into_iter();
    pages
        .map(|page| {
            let page = doc.get_dictionary(page).unwrap();
            let link = page.get(b"Annots").unwrap().as_array().unwrap()[0].as_reference();
            let link = doc.get_dictionary(link.unwrap()).unwrap();
            let action = link.get_deref(b"A", doc).unwrap();
            action_element(doc, action.as_dict().unwrap())
        })
        .collect()
}

#[test]
fn links_lead_to_elements() {
    let mut doc = tagged();
    let elements = list_elements(&doc).unwrap();
    let tables = of_kind(&elements, "Table");
    let pages = doc.page_ids();
    // The table names no page; its cell does.
    let action = go_to_element_action(&doc, tables[1]).unwrap();
    assert_eq!(action_element(&doc, &action), Some(tables[1]));
    let page = action.get(b"D").unwrap().as_array().unwrap();
    assert_eq!(page[0], Object::Reference(pages[1]));

    let identifier = identify(&mut doc, tables[0]).unwrap();
    assert_eq!(identify(&mut doc, tables[0]).unwrap(), identifier);
    let away = go_to_element_in_file_action("other.pdf", &identifier, 0).unwrap();
    assert_eq!(action_element(&doc, &away), None);
    for (page, action) in [(0, action), (1, away)] {
        let link = doc.add_object(dict([
            ("Type", Object::name("Annot")),
            ("Subtype", Object::name("Link")),
            ("Rect", list([1.into(), 1.into(), 9.into(), 9.into()])),
            ("A", action.into()),
        ]));
        let page = doc.get_dictionary_mut(pages[page]).unwrap();
        page.set("Annots", list([link.into()]));
    }
    let file = doc.save();
    keep("links.pdf", &file);
    assert_eq!(errors(&file), [""; 0]);

    // A link to an element that a part does not have leads nowhere.
    let first = extract_pages(&file, &[0]).unwrap();
    let first = Document::load(&first).unwrap();
    assert_eq!(links(&first), [None]);
    let whole = merge_pdfs(&[&file, &file]).unwrap();
    assert_eq!(errors(&whole), [""; 0]);
    let whole = Document::load(&whole).unwrap();
    let elements = list_elements(&whole).unwrap();
    let tables = of_kind(&elements, "Table");
    assert_eq!(
        links(&whole),
        [Some(tables[1]), None, Some(tables[3]), None]
    );
}

#[test]
fn what_is_refused() {
    let mut doc = tagged();
    let elements = list_elements(&doc).unwrap();
    let (top, paragraph) = (elements[0].id, elements[1].id);
    let page = doc.page_ids()[0];
    let invalid = |result: Result<(), OpsError>| matches!(result, Err(OpsError::Invalid(_)));
    let silent = Pronunciation {
        alphabet: Alphabet::Pinyin,
        phonemes: String::new(),
    };
    assert!(invalid(set_pronunciation(&mut doc, top, Some(&silent))));
    assert!(invalid(set_pronunciation(&mut doc, page, None)));
    assert!(invalid(set_references(&mut doc, paragraph, &[page])));
    assert!(invalid(set_kind(
        &mut doc,
        paragraph,
        "step",
        Some(RECIPES)
    )));
    assert!(invalid(set_kind(&mut doc, paragraph, "", None)));
    let unknown = Attribute::InNamespace {
        namespace: RECIPES,
        key: "minutes",
        value: 1.into(),
    };
    assert!(invalid(set_attribute(&mut doc, paragraph, &unknown)));
    let elsewhere = Namespace {
        name: "https://example.com/a".to_owned(),
        roles: vec![(
            "x".to_owned(),
            RoleTarget {
                kind: "y".to_owned(),
                namespace: Some("https://example.com/b".to_owned()),
            },
        )],
        has_schema: false,
    };
    assert!(invalid(add_namespace(&mut doc, &elsewhere).map(drop)));
    assert!(invalid(go_to_element_action(&doc, page).map(drop)));
    assert_eq!(elements, list_elements(&doc).unwrap(), "nothing changed");

    // A document older than these features.
    doc.set_version("1.7").unwrap();
    let raised = Attribute::TextPosition(TextPosition::Subscript);
    for refused in [
        set_attribute(&mut doc, paragraph, &raised),
        set_references(&mut doc, paragraph, &[top]),
        add_pronunciation_lexicon(&mut doc, "words.pls", LEXICON),
        go_to_element_action(&doc, paragraph).map(drop),
    ] {
        assert!(
            matches!(refused, Err(OpsError::Unsupported(_))),
            "{refused:?}"
        );
    }
    // Attributes are older than that.
    let centred = Attribute::Of {
        owner: "Layout",
        key: "TextAlign",
        value: Object::name("Center"),
    };
    set_attribute(&mut doc, paragraph, &centred).unwrap();
    assert_eq!(list_elements(&Document::new()).unwrap(), []);
}

/// An attribute set that two elements share stays as it is for the one that
/// is not changed.
#[test]
fn shared_attributes_are_not_changed_for_others() {
    let mut doc = tagged();
    let elements = list_elements(&doc).unwrap();
    let paragraphs = of_kind(&elements, "P");
    let shared = doc.add_object(dict([
        ("O", Object::name("Layout")),
        ("TextAlign", Object::name("End")),
    ]));
    for &paragraph in &paragraphs {
        let element = doc.get_dictionary_mut(paragraph).unwrap();
        element.set("A", shared);
    }
    let raised = Attribute::TextPosition(TextPosition::Superscript);
    set_attribute(&mut doc, paragraphs[0], &raised).unwrap();
    let elements = list_elements(&doc).unwrap();
    let values = |at: usize| &find(&elements, paragraphs[at]).attributes[0].values;
    assert!(values(0).has(b"TextPosition") && values(0).has(b"TextAlign"));
    assert!(!values(1).has(b"TextPosition"));
}
