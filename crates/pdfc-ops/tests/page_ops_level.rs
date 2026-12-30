//! What merging, splitting and reordering pages do with the things a
//! PDF 2.0 document declares about itself: its document parts, its
//! developer extensions and its requirements.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::{PageSpec, Rng, dict, flat_document, mutate, name};
use pdfc_core::{Dictionary, Document, Object, ObjectId};
use pdfc_ops::merge::{MergeNote, MergeNoteKind, MergeOptions, merge_pdfs, merge_pdfs_with};
use pdfc_ops::pages::{
    delete_pages, duplicate_pages, insert_blank_pages, reverse_pages, select_pages,
};
use pdfc_ops::parts::{
    DocumentPart, DocumentParts, go_to_part_action, part_action_target, read_document_parts,
    write_document_parts,
};
use pdfc_ops::pdf20::{DeveloperExtension, add_extension, read_extensions};
use pdfc_ops::requirements::{
    Requirement, RequirementHandler, RequirementKind, add_requirement, read_requirements,
};
use pdfc_ops::split::{PageExtractor, extract_pages, split_ranges};
use pdfc_ops::subset::PageSubsetter;

fn pages(version: &str, count: usize) -> Document<'static> {
    let specs: Vec<PageSpec> = (0..count)
        .map(|index| PageSpec::new(format!("p{index}"), [0, 0, 200, 200], None))
        .collect();
    flat_document(version, &specs)
}

fn labelled(label: &str) -> Dictionary<'static> {
    dict([("Name", Object::string_literal(label.as_bytes().to_vec()))])
}

fn leaf(first: usize, last: usize, label: &str) -> DocumentPart {
    DocumentPart {
        metadata: Some(labelled(label)),
        ..DocumentPart::leaf(first, last)
    }
}

/// Six pages in three records of two pages each, named a, b and c.
fn records(names: [&str; 2]) -> Document<'static> {
    let mut doc = pages("2.0", 6);
    let parts = DocumentParts {
        root: DocumentPart::node(vec![leaf(0, 1, "a"), leaf(2, 3, "b"), leaf(4, 5, "c")]),
        level_names: names.iter().map(|&name| name.to_owned()).collect(),
        record_level: Some(1),
    };
    write_document_parts(&mut doc, &parts).unwrap();
    doc
}

/// Four pages under two groups: x holds a (page 0) and b (page 1), y
/// holds c (pages 2 and 3).
fn grouped() -> Document<'static> {
    let mut doc = pages("2.0", 4);
    let mut x = DocumentPart::node(vec![leaf(0, 0, "a"), leaf(1, 1, "b")]);
    x.metadata = Some(labelled("x"));
    let mut y = DocumentPart::node(vec![leaf(2, 3, "c")]);
    y.metadata = Some(labelled("y"));
    let parts = DocumentParts {
        root: DocumentPart::node(vec![x, y]),
        level_names: vec!["Run".into(), "Group".into(), "Record".into()],
        record_level: Some(2),
    };
    write_document_parts(&mut doc, &parts).unwrap();
    doc
}

fn label_of(part: &DocumentPart) -> String {
    let Some(metadata) = &part.metadata else {
        return "-".to_owned();
    };
    let text = metadata.get(b"Name").unwrap().as_str().unwrap();
    String::from_utf8_lossy(text).into_owned()
}

/// The tree as text: `label(first-last)` for a leaf, `label[...]` for a
/// part with sub-parts.
fn shape(part: &DocumentPart) -> String {
    if let Some((first, last)) = part.pages {
        return format!("{}({first}-{last})", label_of(part));
    }
    let inner: Vec<String> = part.children.iter().map(shape).collect();
    format!("{}[{}]", label_of(part), inner.join(" "))
}

fn tree(doc: &Document<'_>) -> Option<String> {
    let parts = read_document_parts(doc).expect("a part tree that reads");
    parts.map(|parts| shape(&parts.root))
}

fn load(bytes: &[u8]) -> Document<'static> {
    Document::load(bytes).unwrap().into_owned()
}

fn tree_of(bytes: &[u8]) -> Option<String> {
    tree(&load(bytes))
}

/// What the file breaks in the object model of PDF.
fn model_errors(bytes: &[u8]) -> Vec<String> {
    let doc = load(bytes);
    pdfc_check::check(&doc, &pdfc_check::Options::default())
        .findings
        .iter()
        .filter(|finding| finding.kind.severity() == pdfc_check::Severity::Error)
        .map(ToString::to_string)
        .collect()
}

/// Every page's own mark agrees with the tree: the pages of a leaf name
/// that leaf, and no other page names a part.
fn marks_agree(doc: &Document<'_>) {
    let page_ids = doc.page_ids();
    let mut expected: Vec<Option<ObjectId>> = vec![None; page_ids.len()];
    let root = doc.catalog().unwrap().get_optional(b"DPartRoot");
    if let Some(root) = root {
        let root = doc.dereference(root).as_dict().unwrap();
        let mut stack = vec![root.get(b"DPartRootNode").unwrap().as_reference().unwrap()];
        while let Some(id) = stack.pop() {
            let part = doc.get_dictionary(id).unwrap();
            if let Ok(outer) = part.get(b"DParts").and_then(Object::as_array) {
                for inner in outer {
                    for child in inner.as_array().unwrap() {
                        let child = child.as_reference().unwrap();
                        let parent = doc.get_dictionary(child).unwrap().get(b"Parent").unwrap();
                        assert_eq!(parent.as_reference().unwrap(), id);
                        stack.push(child);
                    }
                }
                continue;
            }
            let position = |key: &[u8]| {
                let page = part.get(key).ok()?.as_reference().ok()?;
                page_ids.iter().position(|&id| id == page)
            };
            let first = position(b"Start").expect("a leaf starts at a page");
            let last = position(b"End").unwrap_or(first);
            for mark in &mut expected[first..=last] {
                assert!(mark.is_none(), "two parts share a page");
                *mark = Some(id);
            }
        }
    }
    for (&page, mark) in page_ids.iter().zip(expected) {
        let found = doc.get_dictionary(page).unwrap().get_optional(b"DPart");
        assert_eq!(found.map(|mark| mark.as_reference().unwrap()), mark);
    }
}

fn export(bytes: &[u8], file: &str) {
    if let Ok(dir) = std::env::var("PDFC_PAGEOPS_OUT") {
        std::fs::write(std::path::Path::new(&dir).join(file), bytes).unwrap();
    }
}

fn note(input: usize, kind: MergeNoteKind) -> MergeNote {
    MergeNote { input, kind }
}

// ---- merging ---------------------------------------------------------

#[test]
fn a_merge_keeps_parts_extensions_and_requirements() {
    let mut first = records(["Run", "Record"]);
    add_extension(&mut first, &DeveloperExtension::gltf()).unwrap();
    add_extension(&mut first, &DeveloperExtension::aes_gcm()).unwrap();
    add_requirement(&mut first, &Requirement::new(RequirementKind::Geospatial2D)).unwrap();
    let plain = pages("1.7", 2);
    let merged = merge_pdfs_with(
        &[&first.save_modern(), &plain.save_modern()],
        &MergeOptions::default(),
    )
    .unwrap();
    assert_eq!(merged.notes, []);
    export(&merged.bytes, "merged.pdf");
    let doc = load(&merged.bytes);
    assert_eq!(doc.page_ids().len(), 8);
    // The pages of the second input belong to no part.
    assert_eq!(tree(&doc).as_deref(), Some("-[a(0-1) b(2-3) c(4-5)]"));
    marks_agree(&doc);
    let parts = read_document_parts(&doc).unwrap().unwrap();
    assert_eq!(parts.level_names, ["Run", "Record"]);
    assert_eq!(parts.record_level, Some(1));
    // The extension about how the file is encrypted stays behind: the
    // result is not encrypted.
    assert_eq!(read_extensions(&doc), [DeveloperExtension::gltf()]);
    let requirements = read_requirements(&doc);
    assert_eq!(
        requirements,
        [Requirement::new(RequirementKind::Geospatial2D)]
    );
    assert_eq!(model_errors(&merged.bytes), Vec::<String>::new());
}

#[test]
fn merged_part_trees_become_one() {
    let first = records(["Run", "Record"]).save_modern();
    let mut second = records(["Run", "Record"]);
    // A link on the first page of the second input leads to its part c.
    let action = go_to_part_action(&second, &[2]).unwrap();
    let link = second.add_object(dict([
        ("Type", name("Annot")),
        ("Subtype", name("Link")),
        ("Rect", common::int_array(&[10, 10, 50, 50])),
        ("A", Object::Dictionary(action)),
    ]));
    let page = second.page_ids()[0];
    let page = second.get_dictionary_mut(page).unwrap();
    page.set("Annots", Object::Array(vec![Object::Reference(link)]));
    let merged = merge_pdfs_with(&[&first, &second.save_modern()], &MergeOptions::default());
    let merged = merged.unwrap();
    assert_eq!(merged.notes, []);
    export(&merged.bytes, "merged-two-trees.pdf");
    let doc = load(&merged.bytes);
    assert_eq!(
        tree(&doc).as_deref(),
        Some("-[a(0-1) b(2-3) c(4-5) a(6-7) b(8-9) c(10-11)]")
    );
    marks_agree(&doc);
    // The link still leads to the same part, now the sixth of the tree.
    let page = doc.get_dictionary(doc.page_ids()[6]).unwrap();
    let annots = page.get(b"Annots").unwrap().as_array().unwrap();
    let link = doc.dereference(&annots[0]).as_dict().unwrap();
    let action = link.get(b"A").unwrap().as_dict().unwrap();
    assert_eq!(part_action_target(&doc, action), Some((vec![5], 10)));
    assert_eq!(model_errors(&merged.bytes), Vec::<String>::new());
    // Only one root dictionary and one root part are left in the file.
    let roots = doc.objects.values().filter(|object| {
        object
            .as_dict()
            .is_ok_and(|dict| dict.has(b"DPartRootNode"))
    });
    assert_eq!(roots.count(), 1);
    let parts = doc
        .objects
        .values()
        .filter(|object| object.as_dict().is_ok_and(|dict| dict.has_type(b"DPart")));
    assert_eq!(parts.count(), 7);
}

#[test]
fn the_root_keeps_metadata_only_when_all_inputs_agree() {
    let with_root = |label: &str| {
        let mut doc = pages("2.0", 2);
        let mut root = DocumentPart::node(vec![leaf(0, 1, "a")]);
        root.metadata = Some(labelled(label));
        let parts = DocumentParts {
            root,
            ..DocumentParts::default()
        };
        write_document_parts(&mut doc, &parts).unwrap();
        doc.save_modern()
    };
    let same = merge_pdfs(&[&with_root("job"), &with_root("job")]).unwrap();
    assert_eq!(tree_of(&same).as_deref(), Some("job[a(0-1) a(2-3)]"));
    let different = merge_pdfs(&[&with_root("job"), &with_root("other")]).unwrap();
    assert_eq!(tree_of(&different).as_deref(), Some("-[a(0-1) a(2-3)]"));
    // One input alone keeps what it has.
    let alone = merge_pdfs(&[&with_root("job"), &pages("2.0", 1).save_modern()]).unwrap();
    assert_eq!(tree_of(&alone).as_deref(), Some("job[a(0-1)]"));
}

#[test]
fn trees_that_do_not_fit_together_are_removed_and_reported() {
    let first = records(["Run", "Record"]).save_modern();
    let second = records(["Job", "Set"]).save_modern();
    let plain = pages("2.0", 1).save_modern();
    let merged = merge_pdfs_with(&[&first, &plain, &second], &MergeOptions::default()).unwrap();
    let removed = MergeNoteKind::DocumentPartsRemoved;
    assert_eq!(merged.notes, [note(0, removed), note(2, removed)]);
    let doc = load(&merged.bytes);
    assert_eq!(tree(&doc), None);
    marks_agree(&doc);
    assert_eq!(model_errors(&merged.bytes), Vec::<String>::new());

    // A tree that is a single leaf cannot take another tree beside it.
    let single = || {
        let mut doc = pages("2.0", 2);
        let parts = DocumentParts {
            root: leaf(0, 1, "all"),
            ..DocumentParts::default()
        };
        write_document_parts(&mut doc, &parts).unwrap();
        doc.save_modern()
    };
    assert_eq!(tree_of(&single()).as_deref(), Some("all(0-1)"));
    let merged = merge_pdfs_with(&[&single(), &single()], &MergeOptions::default()).unwrap();
    assert_eq!(merged.notes, [note(0, removed), note(1, removed)]);
    assert_eq!(tree_of(&merged.bytes), None);
    // Alone, it is kept as it is.
    let merged = merge_pdfs_with(&[&plain, &single()], &MergeOptions::default()).unwrap();
    assert_eq!(merged.notes, []);
    assert_eq!(tree_of(&merged.bytes).as_deref(), Some("all(1-2)"));
}

#[test]
fn a_malformed_tree_is_removed_from_its_input_alone() {
    let sound = records(["Run", "Record"]).save_modern();
    let mut looped = records(["Run", "Record"]);
    // The second record becomes its own sub-part.
    let page = looped.page_ids()[2];
    let part = looped.get_dictionary(page).unwrap().get(b"DPart").unwrap();
    let part = part.as_reference().unwrap();
    let own = Object::Array(vec![Object::Array(vec![Object::Reference(part)])]);
    looped.get_dictionary_mut(part).unwrap().set("DParts", own);
    let merged = merge_pdfs_with(&[&looped.save_modern(), &sound], &MergeOptions::default());
    let merged = merged.unwrap();
    assert_eq!(merged.notes, [note(0, MergeNoteKind::DocumentPartsRemoved)]);
    let doc = load(&merged.bytes);
    assert_eq!(tree(&doc).as_deref(), Some("-[a(6-7) b(8-9) c(10-11)]"));
    marks_agree(&doc);
}

#[test]
fn extensions_and_requirements_of_all_inputs_are_declared_once() {
    let adobe = |level: i64| DeveloperExtension::new("ADBE", "1.7", level);
    let mut first = pages("1.7", 1);
    add_extension(&mut first, &adobe(3)).unwrap();
    let scripts = Requirement {
        handlers: vec![RequirementHandler::JavaScript {
            script: Some("check".into()),
        }],
        ..Requirement::new(RequirementKind::EnableJavaScripts)
    };
    add_requirement(&mut first, &scripts).unwrap();
    let mut second = pages("1.7", 1);
    add_extension(&mut second, &adobe(8)).unwrap();
    add_requirement(&mut second, &scripts).unwrap();
    let old = merge_pdfs(&[&first.save_modern(), &second.save_modern()]).unwrap();
    let doc = load(&old);
    // Below 2.0 a prefix holds one extension; the higher level stands.
    assert_eq!(read_extensions(&doc), [adobe(8)]);
    assert_eq!(read_requirements(&doc), std::slice::from_ref(&scripts));

    let mut third = pages("2.0", 1);
    add_extension(&mut third, &DeveloperExtension::step()).unwrap();
    add_extension(&mut third, &DeveloperExtension::integrity_protection()).unwrap();
    add_requirement(
        &mut third,
        &Requirement::new(RequirementKind::DPartInteract),
    )
    .unwrap();
    let new = merge_pdfs(&[&first.save_modern(), &third.save_modern()]).unwrap();
    let doc = load(&new);
    assert_eq!(doc.effective_version(), "2.0");
    assert_eq!(
        read_extensions(&doc),
        [adobe(3), DeveloperExtension::step()]
    );
    assert_eq!(
        read_requirements(&doc),
        [scripts, Requirement::new(RequirementKind::DPartInteract)]
    );
    // An extension declared for PDF 1.7 has no address, which PDF 2.0
    // asks for. It is declared as its input declared it, and no address
    // is made up for it.
    let errors = model_errors(&new);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(errors[0].contains("Extensions/ADBE/URL"), "{errors:#?}");
}

// ---- splitting and extracting ----------------------------------------

#[test]
fn an_extract_keeps_the_parts_of_its_pages() {
    let mut source = records(["Run", "Record"]);
    add_extension(&mut source, &DeveloperExtension::gltf()).unwrap();
    add_requirement(
        &mut source,
        &Requirement::new(RequirementKind::Geospatial2D),
    )
    .unwrap();
    let bytes = source.save_modern();
    let extractor = PageExtractor::new(&bytes).unwrap();

    let one = extractor.extract(&[2, 3]).unwrap();
    export(&one, "extract-one-part.pdf");
    let doc = load(&one);
    assert_eq!(tree(&doc).as_deref(), Some("-[b(0-1)]"));
    marks_agree(&doc);
    assert_eq!(read_extensions(&doc), [DeveloperExtension::gltf()]);
    assert_eq!(read_requirements(&doc).len(), 1);
    assert_eq!(model_errors(&one), Vec::<String>::new());
    // The parts of the other pages are not in the file.
    let parts = doc
        .objects
        .values()
        .filter(|object| object.as_dict().is_ok_and(|dict| dict.has_type(b"DPart")));
    assert_eq!(parts.count(), 2);

    // Parts cut short, in a new order, and a page taken twice in a row.
    assert_eq!(
        tree_of(&extractor.extract(&[1, 2]).unwrap()).as_deref(),
        Some("-[a(0-0) b(1-1)]")
    );
    assert_eq!(
        tree_of(&extractor.extract(&[4, 5, 0]).unwrap()).as_deref(),
        Some("-[c(0-1) a(2-2)]")
    );
    let twice = extractor.extract(&[0, 0, 1]).unwrap();
    assert_eq!(tree_of(&twice).as_deref(), Some("-[a(0-2)]"));
    marks_agree(&load(&twice));
    // A part whose pages no longer stand together cannot be kept.
    let apart = extractor.extract(&[0, 4, 1]).unwrap();
    let doc = load(&apart);
    assert_eq!(tree(&doc), None);
    marks_agree(&doc);
    assert_eq!(model_errors(&apart), Vec::<String>::new());
    // The source is not changed by any of this.
    assert_eq!(
        tree_of(&extractor.extract(&[0, 1, 2, 3, 4, 5]).unwrap()).as_deref(),
        Some("-[a(0-1) b(2-3) c(4-5)]")
    );

    let halves = split_ranges(&bytes, &[0..3, 3..6]).unwrap();
    assert_eq!(tree_of(&halves[0]).as_deref(), Some("-[a(0-1) b(2-2)]"));
    assert_eq!(tree_of(&halves[1]).as_deref(), Some("-[b(0-0) c(1-2)]"));
}

#[test]
fn an_extract_prunes_a_deeper_tree() {
    let bytes = grouped().save_modern();
    assert_eq!(
        tree_of(&bytes).as_deref(),
        Some("-[x[a(0-0) b(1-1)] y[c(2-3)]]")
    );
    let middle = extract_pages(&bytes, &[1, 2]).unwrap();
    assert_eq!(tree_of(&middle).as_deref(), Some("-[x[b(0-0)] y[c(1-1)]]"));
    marks_agree(&load(&middle));
    assert_eq!(model_errors(&middle), Vec::<String>::new());
    let last = extract_pages(&bytes, &[3]).unwrap();
    assert_eq!(tree_of(&last).as_deref(), Some("-[y[c(0-0)]]"));
    let parts = read_document_parts(&load(&last)).unwrap().unwrap();
    assert_eq!(parts.level_names, ["Run", "Group", "Record"]);
    assert_eq!(parts.record_level, Some(2));
    // Groups in a new order are fine; a group met twice is not a tree.
    let swapped = extract_pages(&bytes, &[2, 3, 0, 1]).unwrap();
    assert_eq!(
        tree_of(&swapped).as_deref(),
        Some("-[y[c(0-1)] x[a(2-2) b(3-3)]]")
    );
    let torn = extract_pages(&bytes, &[0, 2, 1]).unwrap();
    assert_eq!(tree_of(&torn), None);
}

#[test]
fn the_page_subsetter_keeps_them_too() {
    let mut source = grouped();
    add_extension(&mut source, &DeveloperExtension::step()).unwrap();
    add_requirement(
        &mut source,
        &Requirement::new(RequirementKind::DPartInteract),
    )
    .unwrap();
    let bytes = source.save_modern();
    let subsetter = PageSubsetter::new(&bytes).unwrap();
    let part = subsetter.extract(&[1, 2]).unwrap();
    export(&part, "subset.pdf");
    let doc = load(&part);
    assert_eq!(tree(&doc).as_deref(), Some("-[x[b(0-0)] y[c(1-1)]]"));
    marks_agree(&doc);
    assert_eq!(read_extensions(&doc), [DeveloperExtension::step()]);
    assert_eq!(
        read_requirements(&doc),
        [Requirement::new(RequirementKind::DPartInteract)]
    );
    assert_eq!(model_errors(&part), Vec::<String>::new());
    let parts = doc
        .objects
        .values()
        .filter(|object| object.as_dict().is_ok_and(|dict| dict.has_type(b"DPart")));
    assert_eq!(parts.count(), 5);
    let torn = subsetter.extract(&[0, 2, 1]).unwrap();
    assert_eq!(tree_of(&torn), None);
    marks_agree(&load(&torn));
}

#[test]
fn pages_are_marked_from_the_tree_not_from_what_they_say() {
    let mut source = records(["Run", "Record"]);
    let page_ids = source.page_ids();
    // Page 2 names no part, and page 5 names the wrong one.
    let wrong = source.get_dictionary(page_ids[0]).unwrap();
    let wrong = wrong.get(b"DPart").unwrap().clone();
    source
        .get_dictionary_mut(page_ids[2])
        .unwrap()
        .remove(b"DPart");
    source
        .get_dictionary_mut(page_ids[5])
        .unwrap()
        .set("DPart", wrong);
    let bytes = source.save_modern();
    let part = extract_pages(&bytes, &[2, 3, 4, 5]).unwrap();
    let doc = load(&part);
    assert_eq!(tree(&doc).as_deref(), Some("-[b(0-1) c(2-3)]"));
    marks_agree(&doc);
}

// ---- reordering in place ---------------------------------------------

#[test]
fn page_edits_in_place_keep_the_parts_right() {
    let source = records(["Run", "Record"]);
    let check = |doc: &Document<'static>, expected: Option<&str>| {
        assert_eq!(tree(doc).as_deref(), expected);
        marks_agree(doc);
        let bytes = doc.save_modern();
        assert_eq!(tree_of(&bytes).as_deref(), expected);
        assert_eq!(model_errors(&bytes), Vec::<String>::new());
    };

    let mut selected = source.clone();
    select_pages(&mut selected, &[0, 1, 4]).unwrap();
    check(&selected, Some("-[a(0-1) c(2-2)]"));

    let mut reversed = source.clone();
    reverse_pages(&mut reversed).unwrap();
    check(&reversed, Some("-[c(0-1) b(2-3) a(4-5)]"));

    let mut deleted = source.clone();
    delete_pages(&mut deleted, &[2, 3]).unwrap();
    check(&deleted, Some("-[a(0-1) c(2-3)]"));

    // Copies stand right after their page, inside its part.
    let mut doubled = source.clone();
    duplicate_pages(&mut doubled, &[3], 2).unwrap();
    check(&doubled, Some("-[a(0-1) b(2-5) c(6-7)]"));

    // A blank page inside a part joins it; one between parts joins none.
    let mut inside = source.clone();
    insert_blank_pages(&mut inside, 1, 1, None).unwrap();
    check(&inside, Some("-[a(0-2) b(3-4) c(5-6)]"));
    let mut between = source.clone();
    insert_blank_pages(&mut between, 2, 2, None).unwrap();
    check(&between, Some("-[a(0-1) b(4-5) c(6-7)]"));

    // A page moved away from its part takes the tree apart.
    let mut torn = source.clone();
    select_pages(&mut torn, &[0, 2, 1, 3, 4, 5]).unwrap();
    check(&torn, None);
    assert!(!torn.catalog().unwrap().has(b"DPartRoot"));

    // With every page of the tree gone, the tree goes.
    let mut rest = pages("2.0", 4);
    let parts = DocumentParts {
        root: DocumentPart::node(vec![leaf(0, 1, "a")]),
        ..DocumentParts::default()
    };
    write_document_parts(&mut rest, &parts).unwrap();
    delete_pages(&mut rest, &[0, 1]).unwrap();
    check(&rest, None);
    assert!(!rest.catalog().unwrap().has(b"DPartRoot"));
}

#[test]
fn a_document_without_parts_is_left_as_it_was() {
    let plain = pages("1.7", 3).save_modern();
    let merged = merge_pdfs(&[&plain, &plain]).unwrap();
    let doc = load(&merged);
    let catalog = doc.catalog().unwrap();
    for key in [&b"DPartRoot"[..], b"Extensions", b"Requirements"] {
        assert!(!catalog.has(key));
    }
    let part = extract_pages(&plain, &[1]).unwrap();
    let catalog_keys = load(&part).catalog().unwrap().iter().count();
    assert_eq!(catalog_keys, 2);
}

// ---- real files -------------------------------------------------------

/// Run with `PDFC_PAGEOPS_CORPUS` set to a folder of PDF files: every
/// file that merges or splits keeps the extensions it declares. Signed
/// files are merged with their signatures removed; encrypted files are
/// decrypted first when they open without a password.
#[test]
fn real_files_keep_what_they_declare() {
    let Ok(folder) = std::env::var("PDFC_PAGEOPS_CORPUS") else {
        return;
    };
    let unsigned = MergeOptions {
        signatures: pdfc_ops::doc::SignaturePolicy::Remove,
        ..MergeOptions::default()
    };
    let (mut declaring, mut merged, mut extracted) = (0, 0, 0);
    let mut paths: Vec<_> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    paths.sort();
    for path in paths {
        let bytes = std::fs::read(&path).unwrap();
        let Ok(source) = Document::load(&bytes) else {
            continue;
        };
        let declared = read_extensions(&source);
        if declared.is_empty() || source.is_encrypted() {
            continue;
        }
        declaring += 1;
        // An opened encrypted file is written out again without its lock.
        let bytes = if source.trailer.has(b"Encrypt") || source.was_encrypted() {
            let mut open = source.into_owned();
            open.trailer.remove(b"Encrypt");
            let plain = Document::load(&open.save()).map(Document::into_owned);
            let Ok(plain) = plain else { continue };
            plain.save()
        } else {
            bytes
        };
        match merge_pdfs_with(&[&bytes, &bytes], &unsigned) {
            Ok(output) => {
                assert_eq!(read_extensions(&load(&output.bytes)), declared, "{path:?}");
                merged += 1;
            }
            Err(error) => eprintln!("{path:?}: not merged: {error}"),
        }
        match PageSubsetter::new(&bytes).and_then(|subsetter| subsetter.extract(&[0])) {
            Ok(output) => {
                assert_eq!(read_extensions(&load(&output)), declared, "{path:?}");
                extracted += 1;
            }
            Err(error) => eprintln!("{path:?}: not extracted: {error}"),
        }
    }
    eprintln!("{declaring} files declare extensions; {merged} merged, {extracted} extracted");
}

// ---- damage ----------------------------------------------------------

#[test]
fn damaged_files_never_panic() {
    let sources = [records(["Run", "Record"]).save(), grouped().save()];
    let plain = pages("1.7", 2).save_modern();
    let mut rng = Rng::new(0x0D0C_5EED);
    let mut read = 0;
    for round in 0..600 {
        let damaged = mutate(&sources[round % 2], &mut rng);
        if let Ok(merged) = merge_pdfs_with(&[&damaged, &plain], &MergeOptions::default()) {
            let doc = load(&merged.bytes);
            if read_document_parts(&doc).is_ok_and(|parts| parts.is_some()) {
                marks_agree(&doc);
                read += 1;
            }
        }
        let _ = extract_pages(&damaged, &[1, 2]);
        if let Ok(subsetter) = PageSubsetter::new(&damaged) {
            let _ = subsetter.extract(&[0]);
        }
        if let Ok(mut doc) = Document::load(&damaged) {
            let _ = reverse_pages(&mut doc);
        }
    }
    assert!(read > 50, "only {read} damaged files kept their parts");
}
