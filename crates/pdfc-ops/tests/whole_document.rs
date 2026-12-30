//! What a document says about itself as a whole, through merge, split and
//! page edits: information and metadata, viewer preferences, page mode and
//! layout, language, the open action, article threads and collections.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::needless_pass_by_value,
    missing_docs
)]

mod common;

use std::collections::BTreeMap;

use common::{PageSpec, Rng, dict, flat_document, int_array, load, mutate, name};
use pdfc_core::{Dictionary, Document, Object, ObjectId};
use pdfc_ops::attach::{AttachmentOptions, add_attachment, extract_attachment, list_attachments};
use pdfc_ops::collection::{
    Collection, Field, FieldKind, Folder, Item, ItemValue, SortKey, View, folder_key,
    read_collection, read_items, write_collection, write_items,
};
use pdfc_ops::doc::save;
use pdfc_ops::merge::{
    MergeNoteKind, MergeOptions, Merged, merge_fetched, merge_pdfs, merge_pdfs_with,
};
use pdfc_ops::metadata::{read_info, read_object_xmp, read_xmp, set_info, set_object_xmp, set_xmp};
use pdfc_ops::split::extract_pages;
use pdfc_ops::subset::PageSubsetter;
use pdfc_ops::viewer::{
    Direction, Duplex, PrintScaling, ViewerPreferences, read_viewer_preferences,
    write_viewer_preferences,
};
use pdfc_ops::xmp::read_properties;

type Edit = fn(&mut Document<'static>);

fn plain(version: &str, pages: usize) -> Document<'static> {
    let specs: Vec<PageSpec> = (1..=pages)
        .map(|n| PageSpec::new(format!("p{n}"), [0, 0, 200, 200], None))
        .collect();
    flat_document(version, &specs)
}

fn made(version: &str, pages: usize, edit: impl FnOnce(&mut Document<'static>)) -> Vec<u8> {
    let mut doc = plain(version, pages);
    edit(&mut doc);
    save(&doc)
}

fn catalog<'d>(doc: &'d mut Document<'static>) -> &'d mut Dictionary<'static> {
    let id = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
    doc.get_dictionary_mut(id).unwrap()
}

/// Merges `inputs`, and checks that a merge that reads them one at a time
/// gives the same.
fn merged_with_notes(inputs: &[&[u8]]) -> Merged {
    let options = MergeOptions::default();
    let result = merge_pdfs_with(inputs, &options).unwrap();
    let mut written = Vec::new();
    let fetch = |input: usize| Ok(inputs[input].to_vec());
    let notes = merge_fetched(inputs.len(), fetch, &options, &mut written).unwrap();
    assert_eq!(notes, result.notes);
    assert!(written == result.bytes);
    result
}

fn merged(inputs: &[&[u8]]) -> Document<'static> {
    load(&merged_with_notes(inputs).bytes)
}

/// The pages at `pages`, by each of the two page extractors.
fn extracts(bytes: &[u8], pages: &[usize]) -> [Document<'static>; 2] {
    let narrow: Vec<u32> = pages.iter().map(|&page| page as u32).collect();
    let subset = PageSubsetter::new(bytes).unwrap().extract(pages).unwrap();
    [load(&extract_pages(bytes, &narrow).unwrap()), load(&subset)]
}

fn info(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
    let entries = entries.iter();
    entries
        .map(|&(key, value)| (key.to_owned(), value.to_owned()))
        .collect()
}

fn packet(doc: &Document<'_>) -> String {
    read_xmp(doc)
        .map(|packet| String::from_utf8(packet).unwrap())
        .unwrap_or_default()
}

/// The names of the properties in the metadata packet.
fn properties(doc: &Document<'_>) -> Vec<String> {
    let found = read_properties(packet(doc).as_bytes()).unwrap();
    found
        .into_iter()
        .map(|p| format!("{}:{}={}", p.prefix, p.name, p.value))
        .collect()
}

const PACKET: &str = "<?xpacket begin=\"\u{FEFF}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>
<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><r:RDF xmlns:r=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">
<r:Description r:about=\"uuid:1\" xmlns:pdfaid=\"http://www.aiim.org/pdfa/ns/id/\" pdfaid:part='2'
  pdfaid:conformance=\"B\" xmlns:a=\"urn:example\" a:kept='yes &amp; no'/>
<r:Description r:about=\"uuid:1\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\"
  xmlns:mm=\"http://ns.adobe.com/xap/1.0/mm/\" xmlns:x4=\"http://ns.adobe.com/pdfx/1.3/\"
  xmlns:pdf=\"http://ns.adobe.com/pdf/1.3/\" xmlns:ua=\"http://www.aiim.org/pdfua/ns/id/\">
<dc:title><r:Alt><r:li xml:lang=\"x-default\">Packet title</r:li></r:Alt></dc:title>
<mm:DocumentID>uuid:2</mm:DocumentID><mm:History><r:Seq><r:li r:parseType='Resource'><mm:x>1</mm:x></r:li></r:Seq></mm:History>
<ua:part>1</ua:part><x4:GTS_PDFXVersion>PDF/X-4</x4:GTS_PDFXVersion><x4:Department>Sales</x4:Department>
<pdf:Trapped>True</pdf:Trapped>
</r:Description></r:RDF></x:xmpmeta>
                                                                      
                                                                      
<?xpacket end=\"w\"?>";

fn described(doc: &mut Document<'static>) {
    set_info(doc, "Title", Some("Report \u{2713}"));
    set_info(doc, "Author", Some("A"));
    set_info(doc, "Department", Some("Sales"));
    set_info(doc, "GTS_PDFXVersion", Some("PDF/X-4"));
    set_xmp(doc, PACKET.as_bytes()).unwrap();
}

#[test]
fn information_comes_from_the_first_input_with_a_title() {
    let cover = made("1.7", 1, |doc| {
        set_info(doc, "Producer", Some("Cover tool"));
    });
    // A byte order mark without text is no title.
    let silent = made("1.7", 1, |doc| {
        let blank = Object::string_literal(vec![0xFE, 0xFF]);
        let info = doc.add_object(dict([("Title", blank)]));
        doc.trailer.set("Info", info);
    });
    let report = made("1.7", 1, |doc| {
        set_info(doc, "Title", Some("Report"));
        set_info(doc, "CreationDate", Some("D:20260102030405Z"));
        set_info(doc, "Department", Some("Sales"));
    });
    let other = made("1.7", 1, |doc| {
        set_info(doc, "Title", Some("Other"));
        set_info(doc, "Author", Some("B"));
    });
    let report_info = info(&[
        ("CreationDate", "D:20260102030405Z"),
        ("Department", "Sales"),
        ("Title", "Report"),
    ]);
    let doc = merged(&[&cover, &silent, &report, &other]);
    assert_eq!(read_info(&doc), report_info);
    assert!(read_xmp(&doc).is_none());
    // Without any title: the first input that says something.
    let doc = merged(&[&silent, &cover, &silent]);
    assert_eq!(read_info(&doc), info(&[("Producer", "Cover tool")]));
    assert!(read_info(&merged(&[&silent, &silent])).is_empty());
    // A title in the metadata counts too.
    let modern = made("1.7", 1, |doc| set_xmp(doc, PACKET.as_bytes()).unwrap());
    let doc = merged(&[&cover, &modern, &other]);
    assert!(read_info(&doc).is_empty());
    assert!(packet(&doc).contains("Packet title"));
}

#[test]
fn metadata_keeps_everything_but_the_claims_of_its_file() {
    let bytes = made("1.7", 2, described);
    let kept = [
        "a:kept=yes & no",
        "dc:title=Packet title",
        "x4:Department=Sales",
    ];
    let merge = merged(&[&bytes, &bytes]);
    assert_eq!(properties(&merge), kept);
    let same = info(&[
        ("Author", "A"),
        ("Department", "Sales"),
        ("Title", "Report \u{2713}"),
    ]);
    assert_eq!(read_info(&merge), same);
    let text = packet(&merge);
    assert!(text.len() < PACKET.len() - 150, "the padding is gone");
    assert!(text.ends_with("<?xpacket end=\"w\"?>") && text.starts_with("<?xpacket begin"));
    // What a page of one document says stays true of its trapping.
    let mut one = kept.map(str::to_owned).to_vec();
    one.push("pdf:Trapped=True".to_owned());
    for part in extracts(&bytes, &[1]) {
        assert_eq!(properties(&part), one);
        assert_eq!(read_info(&part), same);
    }
    assert_eq!(properties(&merged(&[&bytes])), one);
}

#[test]
fn trapping_is_kept_for_one_input_only() {
    let bytes = made("1.7", 1, |doc| {
        set_info(doc, "Title", Some("T"));
        let id = doc.trailer.get(b"Info").unwrap().as_reference().unwrap();
        let info = doc.get_dictionary_mut(id).unwrap();
        info.set("Trapped", name("True"));
    });
    let trapped = |doc: &Document<'_>| {
        let info = doc.trailer.get_deref(b"Info", doc).unwrap();
        info.as_dict().unwrap().has(b"Trapped")
    };
    assert!(trapped(&merged(&[&bytes])));
    assert!(!trapped(&merged(&[&bytes, &bytes])));
}

#[test]
fn a_pdf_20_result_states_its_information_as_metadata() {
    let bytes = made("2.0", 2, |doc| {
        for (key, value) in [
            ("Title", "T"),
            ("Author", "A"),
            ("CreationDate", "D:20260102030405Z"),
            ("Odd", "kept"),
        ] {
            set_info(doc, key, Some(value));
        }
    });
    let old = made("1.4", 1, |_| ());
    let [a, b] = extracts(&bytes, &[0]);
    for doc in [merged(&[&old, &bytes]), a, b] {
        assert_eq!(doc.effective_version(), "2.0");
        let left = [("CreationDate", "D:20260102030405Z"), ("Odd", "kept")];
        assert_eq!(read_info(&doc), info(&left));
        let found = properties(&doc);
        for property in ["dc:title=T", "dc:creator=A"] {
            assert!(found.iter().any(|p| p == property), "{property}: {found:?}");
        }
    }
}

#[test]
fn metadata_that_cannot_be_read_is_left_out() {
    for bad in [
        &b"<x:xmpmeta"[..],
        b"no markup",
        b"<a xmlns='urn:x'/>",
        &[0xFF; 40],
        b"<r:RDF xmlns:r='http://www.w3.org/1999/02/22-rdf-syntax-ns#'/>",
        b"",
    ] {
        let bytes = made("1.7", 1, |doc| {
            set_xmp(doc, bad).unwrap();
            set_info(doc, "Title", Some("T"));
        });
        let [a, b] = extracts(&bytes, &[0]);
        for doc in [merged(&[&bytes, &bytes]), a, b] {
            assert!(read_xmp(&doc).is_none(), "{bad:?}");
            assert_eq!(read_info(&doc), info(&[("Title", "T")]));
        }
    }
}

fn preferences(edit: impl FnOnce(&mut ViewerPreferences)) -> ViewerPreferences {
    let mut preferences = ViewerPreferences::default();
    edit(&mut preferences);
    preferences
}

fn with_preferences(version: &str, pages: usize, value: ViewerPreferences) -> Vec<u8> {
    made(version, pages, |doc| {
        write_viewer_preferences(doc, &value).unwrap();
    })
}

#[test]
fn viewer_preferences_are_kept_where_all_inputs_agree() {
    let first = preferences(|p| {
        p.direction = Some(Direction::RightToLeft);
        p.duplex = Some(Duplex::FlipLongEdge);
        p.hide_toolbar = Some(true);
    });
    let second = preferences(|p| {
        p.direction = Some(Direction::RightToLeft);
        p.duplex = Some(Duplex::Simplex);
        p.fit_window = Some(true);
    });
    let a = with_preferences("1.7", 1, first.clone());
    let b = with_preferences("1.7", 1, second);
    let doc = merged(&[&a, &b]);
    let common = preferences(|p| p.direction = Some(Direction::RightToLeft));
    assert_eq!(read_viewer_preferences(&doc), common);
    assert_eq!(read_viewer_preferences(&merged(&[&a, &a])), first);
    let none = made("1.7", 1, |_| ());
    for inputs in [[&a, &none], [&none, &a]] {
        let mut doc = merged(&inputs.map(Vec::as_slice));
        assert!(!catalog(&mut doc).has(b"ViewerPreferences"));
    }
    for part in extracts(&a, &[0]) {
        assert_eq!(read_viewer_preferences(&part), first);
    }
}

#[test]
fn a_print_range_follows_its_pages() {
    let ranged = |ranges: &[(usize, usize)]| {
        with_preferences(
            "1.7",
            6,
            preferences(|p| p.print_page_range = ranges.to_vec()),
        )
    };
    let some = ranged(&[(0, 1), (4, 5)]);
    let none = made("1.7", 2, |_| ());
    let range = |doc: &Document<'_>| read_viewer_preferences(doc).print_page_range;
    // Pages 5 and 6 of the first input run on into the second input.
    assert_eq!(range(&merged(&[&some, &none])), [(0, 1), (4, 7)]);
    assert_eq!(range(&merged(&[&none, &some])), [(0, 3), (6, 7)]);
    assert_eq!(range(&merged(&[&some, &some])), [(0, 1), (4, 7), (10, 11)]);
    assert_eq!(range(&merged(&[&none, &none])), []);
    for (pages, expected) in [
        (&[0, 2, 4][..], vec![(0, 0), (2, 2)]),
        (&[5, 4, 3, 1], vec![(0, 1), (3, 3)]),
        (&[2, 3], vec![]),
    ] {
        for part in extracts(&some, pages) {
            assert_eq!(range(&part), expected, "{pages:?}");
        }
        let mut edited = load(&some);
        pdfc_ops::pages::select_pages(&mut edited, pages).unwrap();
        assert_eq!(range(&edited), expected, "{pages:?} in place");
    }
}

#[test]
fn an_enforced_preference_needs_its_preference() {
    let enforced = preferences(|p| {
        p.print_scaling = Some(PrintScaling::None);
        p.enforce_print_scaling = true;
    });
    let a = with_preferences("2.0", 1, enforced.clone());
    let b = with_preferences(
        "2.0",
        1,
        preferences(|p| p.print_scaling = Some(PrintScaling::AppDefault)),
    );
    assert_eq!(read_viewer_preferences(&merged(&[&a, &a])), enforced);
    let mut doc = merged(&[&a, &b]);
    assert!(!catalog(&mut doc).has(b"ViewerPreferences"));
}

#[test]
fn mode_layout_and_language_are_kept_where_all_inputs_agree() {
    let make = |mode: &str, layout: &str, language: &str| {
        made("1.7", 2, |doc| {
            let root = catalog(doc);
            root.set("PageMode", name(mode));
            root.set("PageLayout", name(layout));
            root.set("Lang", Object::string_literal(language));
        })
    };
    let entry = |doc: &mut Document<'static>, key: &str| {
        let value = catalog(doc).get(key.as_bytes()).ok()?;
        let text = value.as_name().or_else(|_| value.as_str()).ok()?;
        Some(String::from_utf8(text.to_vec()).unwrap())
    };
    let keys = ["PageMode", "PageLayout", "Lang"];
    let all = |mut doc: Document<'static>| keys.map(|key| entry(&mut doc, key));
    let some = |text: &str| Some(text.to_owned());
    let a = make("FullScreen", "TwoColumnRight", "de");
    let b = make("FullScreen", "SinglePage", "de");
    let full = [some("FullScreen"), some("TwoColumnRight"), some("de")];
    assert_eq!(all(merged(&[&a, &a])), full);
    assert_eq!(
        all(merged(&[&a, &b])),
        [some("FullScreen"), None, some("de")]
    );
    for part in extracts(&a, &[1]) {
        assert_eq!(all(part), full);
    }
    // No panel is opened that has nothing to show.
    for mode in ["UseOutlines", "UseAttachments", "UseOC"] {
        let c = make(mode, "OneColumn", "");
        let expected = [None, some("OneColumn"), None];
        assert_eq!(all(merged(&[&c, &c])), expected, "{mode}");
        for part in extracts(&c, &[1]) {
            assert_eq!(all(part), expected, "{mode}");
        }
    }
}

fn page(doc: &Document<'_>, index: usize) -> ObjectId {
    doc.page_ids()[index]
}

fn opens_at(doc: &Document<'_>) -> Option<(usize, Vec<Object<'static>>)> {
    let action = doc.catalog().unwrap().get_deref(b"OpenAction", doc).ok()?;
    let destination = match action {
        Object::Dictionary(action) => action.get_deref(b"D", doc).unwrap(),
        other => other,
    };
    let items = destination.as_array().unwrap();
    let target = items[0].as_reference().unwrap();
    let index = doc.page_ids().iter().position(|&id| id == target).unwrap();
    let rest = items[1..].iter().map(|item| match item {
        Object::Name(name) => Object::Name(name.clone()),
        Object::Integer(number) => Object::Integer(*number),
        other => panic!("{other:?}"),
    });
    Some((index, rest.collect()))
}

#[test]
fn the_open_action_of_the_first_input_is_kept() {
    let opening = |index: usize, wrapped: bool| {
        made("1.7", 3, move |doc| {
            let target = Object::Reference(page(doc, index));
            let destination = Object::Array(vec![target, name("FitH"), Object::Integer(9)]);
            let action = if wrapped {
                let action = dict([("S", name("GoTo")), ("D", destination)]);
                Object::Reference(doc.add_object(action))
            } else {
                destination
            };
            catalog(doc).set("OpenAction", action);
        })
    };
    let view = vec![name("FitH"), Object::Integer(9)];
    let none = made("1.7", 1, |_| ());
    for wrapped in [false, true] {
        let (one, two) = (opening(1, wrapped), opening(2, wrapped));
        assert_eq!(opens_at(&merged(&[&one, &two])), Some((1, view.clone())));
        assert_eq!(opens_at(&merged(&[&none, &two])), None);
        for part in extracts(&two, &[2, 0]) {
            assert_eq!(opens_at(&part), Some((0, view.clone())));
        }
        for part in extracts(&two, &[0, 1]) {
            assert_eq!(opens_at(&part), None);
        }
    }
}

/// The destination is an object of its own, which is written out long
/// before the catalog.
#[test]
fn an_open_destination_without_its_page_is_left_out() {
    let opening = |target: fn(&mut Document<'static>) -> Object<'static>| {
        made("1.7", 2, move |doc| {
            let target = target(doc);
            let destination = Object::Array(vec![target, name("Fit")]);
            let destination = doc.add_object(destination);
            catalog(doc).set("OpenAction", destination);
        })
    };
    let kept = opening(|doc| Object::Reference(page(doc, 1)));
    let lost = opening(|_| Object::Reference((9000, 0)));
    let view = vec![name("Fit")];
    assert_eq!(opens_at(&merged(&[&kept, &lost])), Some((1, view)));
    let doc = merged(&[&lost, &kept]);
    assert!(!doc.catalog().unwrap().has(b"OpenAction"));
}

#[test]
fn scripts_run_for_the_first_input_and_not_for_parts() {
    let scripted: Edit = |doc| {
        let script = dict([
            ("S", name("JavaScript")),
            ("JS", Object::string_literal("1")),
        ]);
        let script = doc.add_object(script);
        catalog(doc).set("OpenAction", script);
        let events = dict([("WS", Object::Reference(script))]);
        catalog(doc).set("AA", events);
    };
    let bytes = made("1.7", 2, scripted);
    let none = made("1.7", 1, |_| ());
    let has = |mut doc: Document<'static>| {
        let root = catalog(&mut doc);
        [root.has(b"OpenAction"), root.has(b"AA")]
    };
    assert_eq!(has(merged(&[&bytes, &none])), [true, true]);
    assert_eq!(has(merged(&[&none, &bytes])), [false, false]);
    for part in extracts(&bytes, &[0]) {
        assert_eq!(has(part), [false, false]);
    }
}

#[test]
fn a_named_open_destination_survives_a_merge() {
    let bytes = made("1.7", 2, |doc| {
        let target = Object::Array(vec![Object::Reference(page(doc, 1)), name("Fit")]);
        catalog(doc).set("Dests", dict([("start", target)]));
        let action = dict([("S", name("GoTo")), ("D", name("start"))]);
        catalog(doc).set("OpenAction", action);
    });
    let doc = merged(&[&bytes, &bytes]);
    let root = doc.catalog().unwrap();
    let action = root.get_deref(b"OpenAction", &doc).unwrap();
    // The names of the output are in its name tree, which strings select.
    let target = action.as_dict().unwrap().get(b"D").unwrap();
    assert_eq!(target.as_str().unwrap(), b"start");
    let names = root.get(b"Names").unwrap().as_dict().unwrap();
    let tree = names.get(b"Dests").unwrap();
    let found = pdfc_ops::nametree::lookup_name(&doc, tree, b"start").unwrap();
    let found = doc.dereference(&found).as_array().unwrap()[0].clone();
    assert_eq!(found.as_reference().unwrap(), page(&doc, 1));
}

#[test]
fn article_threads_follow_one_another() {
    let bytes = made("1.7", 2, |doc| {
        let (first, second) = (page(doc, 0), page(doc, 1));
        let thread = doc.add_object(Dictionary::new());
        let beads = [first, second].map(|page| {
            doc.add_object(dict([
                ("P", Object::Reference(page)),
                ("T", Object::Reference(thread)),
                ("R", int_array(&[0, 0, 9, 9])),
            ]))
        });
        for (bead, other, page) in [(0, 1, first), (1, 0, second)] {
            let other = Object::Reference(beads[other]);
            let dict = doc.get_dictionary_mut(beads[bead]).unwrap();
            dict.set("N", other.clone());
            dict.set("V", other);
            let page = doc.get_dictionary_mut(page).unwrap();
            page.set("B", Object::Array(vec![Object::Reference(beads[bead])]));
        }
        let about = dict([("Title", Object::string_literal("Story"))]);
        let dict = doc.get_dictionary_mut(thread).unwrap();
        dict.set("F", beads[0]);
        dict.set("I", about);
        let threads = doc.add_object(Object::Array(vec![Object::Reference(thread)]));
        catalog(doc).set("Threads", threads);
    });
    let doc = merged(&[&bytes, &bytes]);
    let threads = doc.catalog().unwrap().get(b"Threads").unwrap();
    assert!(
        threads.as_reference().is_ok(),
        "the model asks for an object"
    );
    let threads = doc.dereference(threads).as_array().unwrap();
    let pages = threads.iter().map(|thread| {
        let thread = doc.dereference(thread).as_dict().unwrap();
        let bead = thread.get_deref(b"F", &doc).unwrap().as_dict().unwrap();
        bead.get(b"P").unwrap().as_reference().unwrap()
    });
    assert_eq!(pages.collect::<Vec<_>>(), [page(&doc, 0), page(&doc, 2)]);
}

/// A portfolio with the files `names`, each holding its name and showing
/// `value` in the column `Client`.
fn portfolio(version: &str, collection: Collection, names: &[&str], value: ItemValue) -> Vec<u8> {
    made(version, 1, move |doc| {
        for name in names {
            let options = AttachmentOptions::default();
            add_attachment(doc, name, name.as_bytes(), &options).unwrap();
            let item = Item {
                key: "Client".to_owned(),
                value: value.clone(),
                prefix: None,
            };
            write_items(doc, name, &[item]).unwrap();
        }
        write_collection(doc, &collection).unwrap();
    })
}

fn named_files(doc: &Document<'_>) -> Vec<(String, String)> {
    let files = list_attachments(doc).into_iter().map(|file| {
        let held = extract_attachment(doc, &file.name).unwrap();
        (file.name, String::from_utf8(held).unwrap())
    });
    files.collect()
}

fn client(kind: FieldKind, label: &str) -> Field {
    Field {
        order: Some(0),
        ..Field::new("Client", kind, label)
    }
}

#[test]
fn a_single_portfolio_is_kept_as_it_is() {
    let collection = Collection {
        view: View::Tile,
        initial_document: Some("a.txt".to_owned()),
        fields: vec![client(FieldKind::Text, "Client")],
        ..Collection::default()
    };
    let text = ItemValue::Text("X".to_owned());
    let files = portfolio("1.7", collection.clone(), &["a.txt", "b.txt"], text.clone());
    let plain_file = made("1.7", 2, |doc| {
        add_attachment(doc, "a.txt", b"other", &AttachmentOptions::default()).unwrap();
    });
    let doc = merged(&[&files, &plain_file]);
    assert_eq!(read_collection(&doc).unwrap(), Some(collection.clone()));
    // Behind another document the pages are shown first, and the file that
    // opens first is found under its new name.
    let doc = merged(&[&plain_file, &files]);
    let expected = Collection {
        view: View::Hidden,
        initial_document: Some("a.txt-2".to_owned()),
        ..collection
    };
    assert_eq!(read_collection(&doc).unwrap(), Some(expected));
    let held = named_files(&doc);
    assert!(held.contains(&("a.txt-2".to_owned(), "a.txt".to_owned())));
    assert_eq!(read_items(&doc, "a.txt-2").unwrap()[0].value, text);
}

fn folder(id: u32, name: &str, children: Vec<Folder>) -> Folder {
    Folder {
        id,
        name: name.to_owned(),
        description: None,
        children,
    }
}

#[test]
fn several_portfolios_become_one() {
    let first = Collection {
        initial_document: Some("one.txt".to_owned()),
        fields: vec![client(FieldKind::Text, "Client")],
        sort: vec![SortKey {
            key: "Client".to_owned(),
            ascending: true,
        }],
        folders: Some(folder(0, "Root", vec![folder(1, "Bills", vec![])])),
        ..Collection::default()
    };
    let second = Collection {
        initial_document: Some("two.txt".to_owned()),
        fields: vec![client(FieldKind::Number, "Client number")],
        folders: Some(folder(
            4,
            "Base",
            vec![folder(1, "bills", vec![folder(2, "Paid", vec![])])],
        )),
        ..Collection::default()
    };
    let key = |id: u32, name: &str| folder_key(id, name);
    let a_names = ["one.txt".to_owned(), key(1, "x.txt")];
    let b_names = [
        "two.txt".to_owned(),
        key(1, "x.txt"),
        key(2, "y.txt"),
        key(4, "z.txt"),
    ];
    let a = portfolio(
        "2.0",
        first,
        &a_names.each_ref().map(String::as_str),
        ItemValue::Text("X".to_owned()),
    );
    let b = portfolio(
        "2.0",
        second,
        &b_names.each_ref().map(String::as_str),
        ItemValue::Number(7.0),
    );
    let result = merged_with_notes(&[&a, &b]);
    assert_eq!(result.notes, []);
    let doc = load(&result.bytes);
    let collection = read_collection(&doc).unwrap().unwrap();
    assert_eq!(collection.view, View::Details);
    assert_eq!(collection.initial_document.as_deref(), Some("one.txt"));
    let fields: Vec<_> = collection
        .fields
        .iter()
        .map(|field| (field.key.as_str(), field.kind, field.order))
        .collect();
    assert_eq!(
        fields,
        [
            ("Client", FieldKind::Text, Some(0)),
            ("Client-2", FieldKind::Number, Some(1)),
        ]
    );
    let folders = folder(
        0,
        "Root",
        vec![
            folder(1, "Bills", vec![]),
            folder(3, "bills (2)", vec![folder(4, "Paid", vec![])]),
        ],
    );
    assert_eq!(collection.folders, Some(folders));
    let mut held = named_files(&doc);
    held.sort();
    let mut expected = vec![
        ("one.txt".to_owned(), "one.txt".to_owned()),
        (key(1, "x.txt"), key(1, "x.txt")),
        ("two.txt".to_owned(), "two.txt".to_owned()),
        (key(3, "x.txt"), key(1, "x.txt")),
        (key(4, "y.txt"), key(2, "y.txt")),
        (key(0, "z.txt"), key(4, "z.txt")),
    ];
    expected.sort();
    assert_eq!(held, expected);
    let item = &read_items(&doc, &key(4, "y.txt")).unwrap()[0];
    assert_eq!(
        (item.key.as_str(), &item.value),
        ("Client-2", &ItemValue::Number(7.0))
    );
    assert_eq!(read_items(&doc, "one.txt").unwrap()[0].key, "Client");
    // The same portfolio twice has its columns once.
    let twice = read_collection(&merged(&[&a, &a])).unwrap().unwrap();
    assert_eq!(twice.fields.len(), 1);
}

#[test]
fn portfolios_that_cannot_be_joined_keep_their_files() {
    let make = |tag: &str| {
        let text = ItemValue::Text(tag.to_owned());
        portfolio("1.7", Collection::default(), &[tag], text)
    };
    let (a, b) = (make("a"), make("b"));
    let mut broken = load(&b);
    // A folder that is its own child.
    let id = broken.add_object(Dictionary::new());
    let looped = dict([
        ("ID", Object::Integer(0)),
        ("Name", Object::string_literal("L")),
        ("Child", Object::Reference(id)),
    ]);
    broken.objects.insert(id, looped.into());
    let root = catalog(&mut broken);
    let files = dict([("Folders", Object::Reference(id))]);
    root.set("Collection", files);
    let broken = save(&broken);
    let result = merged_with_notes(&[&a, &broken]);
    let kinds: Vec<_> = result.notes.iter().map(|n| (n.input, n.kind)).collect();
    let removed = MergeNoteKind::CollectionRemoved;
    assert_eq!(kinds, [(0, removed), (1, removed)]);
    let doc = load(&result.bytes);
    assert_eq!(read_collection(&doc).unwrap(), None);
    assert_eq!(named_files(&doc).len(), 2);
}

#[test]
fn a_tagged_merge_keeps_its_claim_and_its_metadata() {
    // Two inputs that claim PDF/UA; only the second has a title, and only
    // in its information dictionary.
    let make = |title: Option<&str>| {
        made("1.7", 1, move |doc| {
            let root = doc.add_object(dict([("Type", name("StructTreeRoot"))]));
            catalog(doc).set("StructTreeRoot", root);
            catalog(doc).set("MarkInfo", dict([("Marked", Object::Boolean(true))]));
            let packet = PACKET
                .replace("<dc:title><r:Alt><r:li xml:lang=\"x-default\">Packet title</r:li></r:Alt></dc:title>", "");
            set_xmp(doc, packet.as_bytes()).unwrap();
            set_info(doc, "Title", title);
        })
    };
    let (a, b) = (make(None), make(Some("Late <title>")));
    let doc = merged(&[&a, &b]);
    let mut found = properties(&doc);
    found.sort();
    assert_eq!(
        found,
        [
            "a:kept=yes & no",
            "dc:title=Late <title>",
            "pdfuaid:part=1",
            "x4:Department=Sales",
        ]
    );
    // Both descriptions speak of the same subject.
    assert_eq!(packet(&doc).matches("about=\"uuid:1\"").count(), 3);
    for part in extracts(&b, &[0]) {
        let found = properties(&part);
        assert!(found.contains(&"dc:title=Late <title>".to_owned()));
        assert!(!found.iter().any(|p| p.contains("part=")), "{found:?}");
    }
}

#[test]
fn metadata_of_single_objects_stays_with_them() {
    let bytes = made("2.0", 2, |doc| {
        let page = page(doc, 1);
        set_object_xmp(doc, page, Some(PACKET.as_bytes())).unwrap();
    });
    let held = |doc: &Document<'_>, index: usize| read_object_xmp(doc, page(doc, index));
    let same = Some(PACKET.as_bytes().to_vec());
    let merge = merged(&[&bytes, &bytes]);
    assert_eq!(
        [0, 1, 2, 3].map(|n| held(&merge, n) == same),
        [false, true, false, true]
    );
    for part in extracts(&bytes, &[1]) {
        assert_eq!(held(&part, 0), same);
    }
    let mut doc = load(&bytes);
    let page = page(&doc, 1);
    set_object_xmp(&mut doc, page, None).unwrap();
    assert_eq!(held(&doc, 1), None);
    // Metadata has none of its own, and neither has a number.
    let number = doc.add_object(Object::Integer(1));
    set_xmp(&mut doc, b"x").unwrap();
    let packet = catalog(&mut doc).get(b"Metadata").unwrap();
    for id in [number, packet.as_reference().unwrap(), (9_999, 0)] {
        assert!(set_object_xmp(&mut doc, id, Some(b"x")).is_err());
    }
}

#[test]
fn damaged_inputs_do_not_panic() {
    let collection = || Collection {
        fields: vec![client(FieldKind::Text, "Client")],
        folders: Some(folder(0, "Root", vec![folder(1, "F", vec![])])),
        ..Collection::default()
    };
    let text = ItemValue::Text("X".to_owned());
    let mut doc = load(&portfolio("2.0", collection(), &["a", "<1>b"], text));
    described(&mut doc);
    let range = preferences(|p| p.print_page_range = vec![(0, 0)]);
    write_viewer_preferences(&mut doc, &range).unwrap();
    let target = Object::Array(vec![Object::Reference(page(&doc, 0)), name("Fit")]);
    catalog(&mut doc).set("OpenAction", target);
    let source = save(&doc);
    let open = doc.save();
    let mut rng = Rng::new(0x5EED_AB0F);
    let mut kept = 0;
    for round in 0..600 {
        let damaged = mutate([&source, &open][round % 2], &mut rng);
        for inputs in [[damaged.as_slice(), &source], [&source, &damaged]] {
            if let Ok(bytes) = merge_pdfs(&inputs) {
                let doc = load(&bytes);
                kept += usize::from(read_collection(&doc).is_ok_and(|c| c.is_some()));
            }
        }
        let _ = extract_pages(&damaged, &[0]);
        if let Ok(subsetter) = PageSubsetter::new(&damaged) {
            let _ = subsetter.extract(&[0]);
        }
    }
    assert!(kept > 100, "only {kept} merges kept a collection");
}

// ---- real files -------------------------------------------------------

/// Run with `PDFC_ABOUT_CORPUS` set to a folder of PDF files: what every
/// file says about itself is still there after a merge with itself and in
/// an extract of its first page. With `PDFC_ABOUT_EXPORT` the results are
/// written to that folder, for checks with other tools.
#[test]
fn real_files_keep_what_they_say_about_themselves() {
    let Ok(folder) = std::env::var("PDFC_ABOUT_CORPUS") else {
        return;
    };
    let export = std::env::var("PDFC_ABOUT_EXPORT").ok();
    let options = MergeOptions {
        signatures: pdfc_ops::doc::SignaturePolicy::Remove,
        ..MergeOptions::default()
    };
    let claims = |namespace: &str, name: &str| {
        let part = ["/pdfa/ns/id", "/pdfua/ns/id", "/pdfe/ns/id", "/pdfx/ns/id"]
            .iter()
            .any(|claim| namespace.contains(claim));
        part || namespace.contains("/pdfvt/ns/id")
            || namespace.contains("/declarations/")
            || namespace.ends_with("/xap/1.0/mm/")
            || name.starts_with("GTS_PDF")
            || (namespace.ends_with("/pdf/1.3/") && name == "Trapped")
    };
    let stated = |doc: &Document<'_>| {
        let found = read_xmp(doc).and_then(|packet| read_properties(&packet).ok());
        let mut found = found.unwrap_or_default();
        found.retain(|p| !claims(&p.namespace, &p.name));
        found
    };
    let mut paths: Vec<_> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    paths.sort();
    let mut counts = [0_usize; 6];
    let mut wrong: Vec<String> = Vec::new();
    for path in paths {
        let bytes = std::fs::read(&path).unwrap();
        let Ok(mut source) = Document::load(&bytes).map(Document::into_owned) else {
            continue;
        };
        if source.is_encrypted() {
            continue;
        }
        let locked = source.trailer.remove(b"Encrypt").is_some() || source.was_encrypted();
        let bytes = if locked { source.save() } else { bytes };
        let source = load(&bytes);
        let mut entries = read_info(&source);
        entries.retain(|key, value| !value.trim().is_empty() && !key.starts_with("GTS_PDF"));
        entries.remove("Trapped");
        let packet = stated(&source);
        counts[0] += usize::from(!entries.is_empty());
        counts[1] += usize::from(!packet.is_empty());
        let viewer = read_viewer_preferences(&source);
        counts[2] += usize::from(viewer != ViewerPreferences::default());
        let merge = merge_pdfs_with(&[&bytes, &bytes], &options).ok();
        let extract = PageSubsetter::new(&bytes)
            .and_then(|s| s.extract(&[0]))
            .ok();
        for (slot, kind, output) in [
            (3, "merge", merge.map(|merged| merged.bytes)),
            (4, "extract", extract),
        ] {
            let Some(output) = output else { continue };
            counts[slot] += 1;
            let doc = load(&output);
            if doc.effective_version() < "2.0" {
                let mut found = read_info(&doc);
                found.remove("Trapped");
                if found != entries {
                    wrong.push(format!("{kind} of {path:?}: {found:?} for {entries:?}"));
                }
            }
            let kept = stated(&doc);
            if packet.is_empty() {
                counts[5] += usize::from(!kept.is_empty());
            } else {
                let mut expected = packet.clone();
                if kept.len() > expected.len() {
                    // A tagged document gets its title as metadata too.
                    expected.push(kept.last().unwrap().clone());
                    assert_eq!(kept.last().unwrap().name, "title", "{path:?}");
                }
                if kept != expected {
                    wrong.push(format!(
                        "{kind} of {path:?}: {} properties for {}",
                        kept.len(),
                        expected.len()
                    ));
                }
            }
            let mut after = read_viewer_preferences(&doc);
            after.print_page_range.clone_from(&viewer.print_page_range);
            if after != viewer {
                wrong.push(format!("{kind} of {path:?}: {after:?} for {viewer:?}"));
            }
            if let Some(export) = &export {
                let stem = path.file_stem().unwrap().to_string_lossy();
                let target = format!("{export}/{stem}-{kind}.pdf");
                std::fs::write(target, &output).unwrap();
            }
        }
    }
    let [info, metadata, viewer, merged, extracted, made] = counts;
    eprintln!(
        "files with information {info}, metadata {metadata}, viewer preferences {viewer}; \
         merged {merged}, extracted {extracted}; metadata made from information {made}"
    );
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
