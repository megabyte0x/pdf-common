//! Pages of one document drawn over or under those of another: what the
//! result looks like to a reader that takes the file at its word.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::{PageSpec, dict, flat_document, int_array, name};
use pdfc_core::{Dictionary, Document, Object, ObjectId, Stream};
use pdfc_ops::doc::{content_ids, open, save};
use pdfc_ops::overlay::{OverlayOptions, WhenShort, overlay_pages, overlay_pairs};
use pdfc_ops::pages::edit_bytes;
use pdfc_ops::stamp::{PageStamp, Placement, TextStamp, add_page_numbers, stamp_page, stamp_text};
use pdfc_ops::xobject::page_to_form;

fn document(content: &str) -> Document<'static> {
    flat_document("1.7", &[PageSpec::new(content, [0, 0, 200, 100], None)])
}

fn stamp_with(opacity: f64) -> PageStamp {
    PageStamp {
        placement: Placement {
            opacity,
            ..Placement::default()
        },
        ..PageStamp::default()
    }
}

/// The form drawn last on the first page.
fn drawn_form<'d>(document: &'d Document<'_>) -> &'d Dictionary<'d> {
    let page = document.get_dictionary(document.page_ids()[0]).unwrap();
    let resources = page.get_deref(b"Resources", document).unwrap();
    let forms = resources.as_dict().unwrap();
    let forms = forms.get_deref(b"XObject", document).unwrap();
    let (_, form) = forms.as_dict().unwrap().iter().last().unwrap();
    &document.dereference(form).as_stream().unwrap().dict
}

fn is_isolated_group(form: &Dictionary<'_>) -> bool {
    form.get(b"Group")
        .and_then(Object::as_dict)
        .is_ok_and(|group| {
            group.get(b"S").unwrap().as_name().unwrap() == b"Transparency"
                && matches!(group.get(b"I"), Ok(Object::Boolean(true)))
        })
}

#[test]
fn a_see_through_page_is_drawn_as_one_picture() {
    let source = document("0 0 50 50 re f 1 g 20 20 50 50 re f");
    for (opacity, group) in [(0.5, true), (0.0, true), (1.0, false)] {
        let mut target = document("q Q");
        stamp_page(&mut target, &source, 0, None, &stamp_with(opacity)).unwrap();
        let saved = save(&target);
        let target = open(&saved).unwrap();
        assert_eq!(is_isolated_group(drawn_form(&target)), group, "{opacity}");
    }
}

#[test]
fn a_page_group_stays_a_group_of_its_own() {
    let mut source = document("0 0 50 50 re f");
    let page = source.page_ids()[0];
    let space = source.add_object(name("DeviceCMYK"));
    let group = dict([
        ("S", name("Transparency")),
        ("CS", Object::Reference(space)),
        ("K", true.into()),
    ]);
    let group = source.add_object(group);
    source.get_dictionary_mut(page).unwrap().set("Group", group);
    let mut target = document("q Q");
    stamp_page(&mut target, &source, 0, None, &PageStamp::default()).unwrap();
    let form = drawn_form(&target);
    assert!(is_isolated_group(form));
    let group = form.get(b"Group").unwrap().as_dict().unwrap();
    assert!(matches!(group.get(b"K"), Ok(Object::Boolean(true))));
    let space = group.get_deref(b"CS", &target).unwrap();
    assert_eq!(space.as_name().unwrap(), b"DeviceCMYK");

    // A group that is something else is left out.
    let other = dict([("S", name("Other"))]);
    source.get_dictionary_mut(page).unwrap().set("Group", other);
    let mut target = document("q Q");
    stamp_page(&mut target, &source, 0, None, &PageStamp::default()).unwrap();
    assert!(!drawn_form(&target).has(b"Group"));
}

/// The page's streams put together with nothing between them, which is how
/// a careless reader sees them.
fn glued(document: &Document<'_>) -> Vec<u8> {
    let page = document.page_ids()[0];
    let streams = content_ids(document, page).into_iter().map(|id| {
        let stream = document.get_object(id).unwrap().as_stream().unwrap();
        stream.decoded_content().unwrap().into_data().unwrap()
    });
    streams.collect::<Vec<_>>().concat()
}

#[test]
fn a_page_that_ends_without_white_space_is_still_read_after_a_stamp() {
    let input = save(&document("/P BMC BT ET EMC"));
    let source = document("q Q");
    let numbered = edit_bytes(&input, |doc| add_page_numbers(doc, None, "{page}")).unwrap();
    let stamped = edit_bytes(&input, |doc| {
        stamp_page(doc, &source, 0, None, &PageStamp::default())
    })
    .unwrap();
    for bytes in [numbered, stamped] {
        let operations = pdfc_core::content::parse_content(&glued(&open(&bytes).unwrap())).unwrap();
        let count = |operator: &str| {
            let same = operations
                .iter()
                .filter(|op| op.operator == operator.as_bytes());
            same.count()
        };
        assert_eq!(count("EMC"), 1);
        assert_eq!((count("q"), count("Q")), (2, 2));
    }
}

fn add_stream(
    document: &mut Document<'_>,
    data: &[u8],
    entries: Dictionary<'static>,
) -> Object<'static> {
    Object::Reference(document.add_object(Stream::new(entries, data.to_vec())))
}

#[test]
fn a_page_in_parts_becomes_a_form_with_the_same_operators() {
    let mut pdf = document("");
    let flate = |data: &[u8]| pdfc_flate::zlib_compress(data, 6);
    // One filter in a list, parameters that change nothing, and a filter
    // other than Flate.
    let listed = dict([("Filter", Object::Array(vec![name("FlateDecode")]))]);
    let predicted = dict([
        ("Filter", name("FlateDecode")),
        ("DecodeParms", dict([("Predictor", 1.into())]).into()),
    ]);
    let hex = dict([("Filter", name("ASCIIHexDecode"))]);
    let parts = vec![
        add_stream(&mut pdf, &flate(b"q 1 0 0 1 5 5 cm"), listed),
        add_stream(&mut pdf, &flate(b"0 0 9 9 re"), predicted),
        add_stream(&mut pdf, b"66 20 51>", hex), // f Q
    ];
    let page = pdf.page_ids()[0];
    let dictionary = pdf.get_dictionary_mut(page).unwrap();
    dictionary.set("Contents", Object::Array(parts));
    let form = page_to_form(&mut pdf, page).unwrap();
    let form = pdf.get_object(form.id).unwrap().as_stream().unwrap();
    let content = form.decoded_content().unwrap().into_data().unwrap();
    assert_eq!(content, b"q 1 0 0 1 5 5 cm\n0 0 9 9 re\nf Q");
}

#[test]
fn a_part_kept_outside_the_file_is_refused() {
    let mut pdf = document("");
    let outside = dict([("F", Object::string_literal("a.bin"))]);
    let parts = vec![
        add_stream(&mut pdf, b"q", Dictionary::new()),
        add_stream(&mut pdf, b"Q", outside),
    ];
    let page = pdf.page_ids()[0];
    let dictionary = pdf.get_dictionary_mut(page).unwrap();
    dictionary.set("Contents", Object::Array(parts));
    assert!(page_to_form(&mut pdf, page).is_err());
}

/// A page that uses the layers named, and a list of layers in which only
/// the ones in `off` start hidden. The layer "unused" is on no page.
fn layered(names: &[&str], off: &[&str], base_off: bool) -> Document<'static> {
    let mut pdf = document("/L0 Do");
    let mut layers: Vec<(String, ObjectId)> = Vec::new();
    for layer in names.iter().chain(&["unused"]) {
        let group = dict([
            ("Type", name("OCG")),
            ("Name", Object::string_literal(*layer)),
        ]);
        layers.push(((*layer).to_string(), pdf.add_object(group)));
    }
    let used = layers[..names.len()].iter().enumerate();
    let used = used.map(|(index, (_, id))| (format!("L{index}"), Object::Reference(*id)));
    let properties = Dictionary::from_iter(used);
    let resources = dict([("Properties", properties.into())]);
    let page = pdf.page_ids()[0];
    pdf.get_dictionary_mut(page)
        .unwrap()
        .set("Resources", resources);
    let all: Vec<_> = layers
        .iter()
        .map(|(_, id)| Object::Reference(*id))
        .collect();
    let pick = |hidden: bool| -> Object<'static> {
        let chosen = layers
            .iter()
            .filter(|(layer, _)| off.contains(&layer.as_str()) == hidden);
        Object::Array(chosen.map(|(_, id)| Object::Reference(*id)).collect())
    };
    let mut nested = vec![Object::string_literal("Drawing")];
    nested.extend(all.iter().cloned());
    let rule = dict([
        ("Event", name("View")),
        ("Category", Object::Array(vec![name("View")])),
        ("OCGs", Object::Array(all.clone())),
    ]);
    let mut config = dict([
        ("Order", Object::Array(vec![Object::Array(nested)])),
        ("AS", Object::Array(vec![rule.into()])),
        ("Locked", pick(true)),
        ("RBGroups", Object::Array(vec![Object::Array(all.clone())])),
    ]);
    if base_off {
        config.set("BaseState", name("OFF"));
        config.set("ON", pick(false));
    } else {
        config.set("OFF", pick(true));
    }
    let entry = dict([("OCGs", Object::Array(all)), ("D", config.into())]);
    let entry = pdf.add_object(entry);
    let root = pdf.trailer.get(b"Root").unwrap().as_reference().unwrap();
    pdf.get_dictionary_mut(root)
        .unwrap()
        .set("OCProperties", entry);
    pdf
}

/// Every layer the catalog lists, with whether it starts visible.
fn layer_states(pdf: &Document<'_>) -> Vec<(String, bool)> {
    let entry = pdf.catalog().unwrap().get_deref(b"OCProperties", pdf);
    let entry = entry.unwrap().as_dict().unwrap();
    let config = entry.get_deref(b"D", pdf).unwrap().as_dict().unwrap();
    let list = |dict: &Dictionary<'_>, key: &[u8]| -> Vec<ObjectId> {
        let items = dict.get_deref(key, pdf).and_then(Object::as_array);
        let items = items.map_or(&[][..], Vec::as_slice);
        items.iter().map(|id| id.as_reference().unwrap()).collect()
    };
    let base_off = config
        .get(b"BaseState")
        .and_then(Object::as_name)
        .is_ok_and(|state| state == b"OFF");
    let (on, off) = (list(config, b"ON"), list(config, b"OFF"));
    let groups = list(entry, b"OCGs").into_iter();
    let states = groups.map(|id| {
        let group = pdf.get_dictionary(id).unwrap();
        let title = group.get(b"Name").unwrap().as_str().unwrap();
        let visible = if base_off {
            on.contains(&id)
        } else {
            !off.contains(&id)
        };
        (String::from_utf8(title.to_vec()).unwrap(), visible)
    });
    states.collect()
}

fn states(expected: &[(&str, bool)]) -> Vec<(String, bool)> {
    let expected = expected.iter();
    expected.map(|&(layer, on)| (layer.into(), on)).collect()
}

#[test]
fn layers_of_a_stamp_start_as_they_do_in_their_own_document() {
    for base_off in [false, true] {
        let source = layered(&["ink", "draft"], &["draft"], base_off);
        // Into a document without layers.
        let mut target = document("q Q");
        stamp_page(&mut target, &source, 0, None, &PageStamp::default()).unwrap();
        let saved = save(&target);
        let target = open(&saved).unwrap();
        assert_eq!(
            layer_states(&target),
            states(&[("ink", true), ("draft", false)])
        );
        let entry = target.catalog().unwrap();
        let entry = entry.get_deref(b"OCProperties", &target).unwrap();
        let config = entry.as_dict().unwrap().get_deref(b"D", &target).unwrap();
        let config = config.as_dict().unwrap();
        let first = |key: &[u8]| config.get(key).unwrap().as_array().unwrap()[0].clone();
        // The label and the two layers that came along.
        assert_eq!(first(b"Order").as_array().unwrap().len(), 3);
        assert_eq!(first(b"RBGroups").as_array().unwrap().len(), 2);
        let rule = first(b"AS");
        let rule = rule.as_dict().unwrap().get(b"OCGs").unwrap();
        assert_eq!(rule.as_array().unwrap().len(), 2);
        assert_eq!(config.get(b"Locked").unwrap().as_array().unwrap().len(), 1);
        for target_off in [false, true] {
            // Next to the layers the document has.
            let mut target = layered(&["plan", "notes"], &["notes"], target_off);
            stamp_page(&mut target, &source, 0, None, &PageStamp::default()).unwrap();
            assert_eq!(
                layer_states(&target),
                states(&[
                    ("plan", true),
                    ("notes", false),
                    ("unused", true),
                    ("ink", true),
                    ("draft", false)
                ]),
                "{base_off} {target_off}"
            );
        }
    }
}

#[test]
fn a_stamp_without_layers_adds_no_list_of_them() {
    let mut source = layered(&[], &[], false);
    let mut target = document("q Q");
    stamp_page(&mut target, &source, 0, None, &PageStamp::default()).unwrap();
    assert!(!target.catalog().unwrap().has(b"OCProperties"));
    // A list of layers that is no list.
    let root = source.trailer.get(b"Root").unwrap().as_reference().unwrap();
    let bad = dict([("OCGs", int_array(&[1, 2])), ("D", 3.into())]);
    let catalog = source.get_dictionary_mut(root).unwrap();
    catalog.set("OCProperties", bad);
    stamp_page(&mut target, &source, 0, None, &PageStamp::default()).unwrap();
    assert!(!target.catalog().unwrap().has(b"OCProperties"));
}

#[test]
fn a_list_of_layers_that_contains_itself_ends() {
    let mut source = layered(&["ink"], &[], false);
    let page = source.page_ids()[0];
    let resources = source.get_dictionary(page).unwrap().get(b"Resources");
    let layer = resources.unwrap().as_dict().unwrap().get(b"Properties");
    let layer = layer
        .unwrap()
        .as_dict()
        .unwrap()
        .get(b"L0")
        .unwrap()
        .clone();
    let knot = source.new_object_id();
    let items = vec![
        layer.into_owned(),
        Object::Reference(knot),
        Object::Reference(knot),
    ];
    source.objects.insert(knot, Object::Array(items));
    let root = source.trailer.get(b"Root").unwrap().as_reference().unwrap();
    let catalog = source.get_dictionary(root).unwrap();
    let entry = catalog
        .get(b"OCProperties")
        .unwrap()
        .as_reference()
        .unwrap();
    let entry = source.get_dictionary_mut(entry).unwrap();
    let Ok(Object::Dictionary(config)) = entry.get_mut(b"D") else {
        panic!("the configuration is direct")
    };
    config.set("Order", Object::Reference(knot));
    let mut target = document("q Q");
    stamp_page(&mut target, &source, 0, None, &PageStamp::default()).unwrap();
    assert_eq!(layer_states(&target), states(&[("ink", true)]));
}

/// `count` pages that say which they are: `(mark N) Tj`.
fn marked(mark: &str, count: usize) -> Document<'static> {
    let page = |index: usize| {
        let text = format!("BT ({mark} {index}) Tj ET");
        PageSpec::new(text, [0, 0, 200, 100], None)
    };
    flat_document("1.7", &(0..count).map(page).collect::<Vec<_>>())
}

/// The names of the forms a page draws, in order, and what each one says.
fn drawn_on(document: &Document<'_>, page: usize) -> Vec<String> {
    let page = document.page_ids()[page];
    let content = common::page_content(document, page);
    let operations = pdfc_core::content::parse_content(content.as_bytes()).unwrap();
    let forms = common::inherited(document, page, b"Resources").unwrap();
    let forms = forms.as_dict().unwrap().get_deref(b"XObject", document);
    let text = |bytes: &[u8]| {
        let text = String::from_utf8_lossy(bytes);
        let (_, rest) = text.split_once('(').unwrap();
        rest.split_once(')').unwrap().0.to_owned()
    };
    let mut out = Vec::new();
    for op in operations {
        match op.operator.as_slice() {
            b"Do" => {
                let name = op.operands[0].as_name().unwrap();
                let form = forms.as_ref().unwrap().as_dict().unwrap();
                let form = form.get_deref(name, document).unwrap();
                let form = form.as_stream().unwrap().decoded_content().unwrap();
                out.push(text(&form.into_data().unwrap()));
            }
            b"Tj" => {
                let said = op.operands[0].as_str().unwrap();
                out.push(String::from_utf8(said.to_vec()).unwrap());
            }
            _ => {}
        }
    }
    out
}

#[test]
fn pages_are_paired_one_by_one() {
    let over = marked("over", 2);
    for (when_short, third, fourth) in [
        (WhenShort::Stop, None, None),
        (WhenShort::RepeatLast, Some("over 1"), Some("over 1")),
        (WhenShort::Cycle, Some("over 0"), Some("over 1")),
    ] {
        for underneath in [false, true] {
            let mut options = OverlayOptions::default();
            options.when_short = when_short;
            options.stamp.placement.underneath = underneath;
            let input = save(&marked("page", 4));
            let output = edit_bytes(&input, |doc| overlay_pages(doc, &over, &options)).unwrap();
            let document = open(&output).unwrap();
            let expected = [Some("over 0"), Some("over 1"), third, fourth];
            for (page, overlay) in expected.into_iter().enumerate() {
                let own = format!("page {page}");
                let mut all: Vec<String> = overlay.map(str::to_owned).into_iter().collect();
                all.insert(if underneath { all.len() } else { 0 }, own);
                assert_eq!(drawn_on(&document, page), all, "{when_short:?}");
            }
        }
    }
    // More pages than the document has.
    let mut document = marked("page", 1);
    overlay_pages(&mut document, &over, &OverlayOptions::default()).unwrap();
    assert_eq!(document.page_ids().len(), 1);
    assert_eq!(drawn_on(&document, 0), ["page 0", "over 0"]);
}

#[test]
fn pairs_go_where_they_say_and_stack() {
    let over = marked("over", 3);
    let pairs = [(2, 0), (0, 1), (0, 2), (0, 1)];
    let mut document = marked("page", 3);
    overlay_pairs(&mut document, &over, &pairs, &OverlayOptions::default()).unwrap();
    assert_eq!(
        drawn_on(&document, 0),
        ["page 0", "over 1", "over 2", "over 1"]
    );
    assert_eq!(drawn_on(&document, 1), ["page 1"]);
    assert_eq!(drawn_on(&document, 2), ["page 2", "over 0"]);
    let mut options = OverlayOptions::default();
    options.stamp.placement.underneath = true;
    let mut document = marked("page", 3);
    overlay_pairs(&mut document, &over, &pairs, &options).unwrap();
    assert_eq!(
        drawn_on(&document, 0),
        ["over 1", "over 2", "over 1", "page 0"]
    );
}

#[test]
fn what_cannot_be_overlaid_leaves_the_pages_alone() {
    let over = marked("over", 2);
    let mut bad_scale = OverlayOptions::default();
    bad_scale.stamp.scale = 0.0;
    let fine = OverlayOptions::default();
    let mut broken = marked("over", 2);
    let page = broken.page_ids()[1];
    let dictionary = broken.get_dictionary_mut(page).unwrap();
    dictionary.set("Contents", 3);
    let mut locked = marked("over", 2);
    locked.trailer.set("Encrypt", Dictionary::new());
    let input = save(&marked("page", 3));
    for (over, pairs, options) in [
        (&over, vec![(0, 0), (3, 0)], &fine),
        (&over, vec![(0, 0), (1, 2)], &fine),
        (&over, vec![(0, 0)], &bad_scale),
        (&broken, vec![(0, 0), (1, 1)], &fine),
        (&locked, vec![(0, 0)], &fine),
    ] {
        let mut document = open(&input).unwrap();
        assert!(overlay_pairs(&mut document, over, &pairs, options).is_err());
        for page in 0..3 {
            assert_eq!(drawn_on(&document, page), [format!("page {page}")]);
        }
        assert!(!document.catalog().unwrap().has(b"OCProperties"));
    }
    let mut document = open(&input).unwrap();
    assert!(stamp_page(&mut document, &locked, 0, None, &PageStamp::default()).is_err());
    overlay_pairs(&mut document, &over, &[], &fine).unwrap();
    assert_eq!(save(&document), save(&open(&input).unwrap()));
}

/// `count` pages whose resources and font are one object each.
fn sharing(mark: &str, count: usize) -> Document<'static> {
    let mut document = marked(mark, count);
    let font = dict([("Type", name("Font")), ("Subtype", name("Type1"))]);
    let font = document.add_object(font);
    let forms = document.add_object(Dictionary::new());
    let resources = document.add_object(dict([
        ("Font", dict([("F1", font.into())]).into()),
        ("XObject", forms.into()),
    ]));
    for page in document.page_ids() {
        let page = document.get_dictionary_mut(page).unwrap();
        page.set("Resources", resources);
    }
    document
}

#[test]
fn shared_things_are_copied_once_and_pages_keep_to_themselves() {
    // More pages than one dictionary may hold entries.
    const PAGES: usize = 4100;
    let over = sharing("over", PAGES);
    let mut document = sharing("page", PAGES);
    let before = document.objects.len();
    overlay_pages(&mut document, &over, &OverlayOptions::default()).unwrap();
    // A form for each page, one stream that draws it under the same name
    // everywhere and one before it, and the overlay's font, resources and
    // list of forms. No copies of page content are left behind.
    assert_eq!(document.objects.len(), before + PAGES + 2 + 3);
    let resources = document
        .get_dictionary(document.page_ids()[PAGES - 1])
        .unwrap()
        .get(b"Resources")
        .unwrap()
        .as_dict()
        .unwrap();
    let forms = resources.get(b"XObject").unwrap().as_dict().unwrap();
    assert_eq!(forms.len(), 1);
    assert!(resources.has(b"Font"));
    let last = drawn_on(&document, PAGES - 1);
    assert_eq!(
        last,
        [format!("page {}", PAGES - 1), format!("over {}", PAGES - 1)]
    );
}

#[test]
fn content_that_is_used_twice_stays() {
    // The page's content is also a form that the page draws.
    let mut over = marked("over", 1);
    let page = over.page_ids()[0];
    let content = content_ids(&over, page)[0];
    let forms = dict([("Self", Object::Reference(content))]);
    let resources = dict([("XObject", forms.into())]);
    over.get_dictionary_mut(page)
        .unwrap()
        .set("Resources", resources);
    let mut document = marked("page", 1);
    overlay_pages(&mut document, &over, &OverlayOptions::default()).unwrap();
    let form = drawn_form(&document).get(b"Resources").unwrap();
    let form = form.as_dict().unwrap().get(b"XObject").unwrap();
    let form = form.as_dict().unwrap().get(b"Self").unwrap();
    assert!(document.dereference(form).as_stream().is_ok());
}

#[test]
fn links_and_fields_of_the_overlay_stay_behind() {
    let mut over = marked("over", 1);
    let page = over.page_ids()[0];
    let link = over.add_object(dict([
        ("Type", name("Annot")),
        ("Subtype", name("Link")),
        ("Rect", int_array(&[0, 0, 9, 9])),
    ]));
    let dictionary = over.get_dictionary_mut(page).unwrap();
    dictionary.set("Annots", vec![Object::from(link)]);
    let mut document = marked("page", 1);
    let before = document.objects.len();
    overlay_pages(&mut document, &over, &OverlayOptions::default()).unwrap();
    // The form, and the two streams around the page's content.
    assert_eq!(document.objects.len(), before + 3);
    let page = document.page_ids()[0];
    assert!(!document.get_dictionary(page).unwrap().has(b"Annots"));
}

#[test]
fn layers_of_overlaid_pages_are_listed_once() {
    let source = layered(&["ink", "draft"], &["draft"], false);
    let mut document = marked("page", 3);
    let mut options = OverlayOptions::default();
    options.when_short = WhenShort::RepeatLast;
    overlay_pages(&mut document, &source, &options).unwrap();
    assert_eq!(
        layer_states(&document),
        states(&[("ink", true), ("draft", false)])
    );
}

#[test]
fn stamps_in_a_tagged_document_are_artifacts() {
    let source = document("q Q");
    for tagged in [false, true] {
        for underneath in [false, true] {
            let mut target = document("/P BMC EMC");
            if tagged {
                let tree = target.add_object(dict([("Type", name("StructTreeRoot"))]));
                let root = target.trailer.get(b"Root").unwrap();
                let root = root.as_reference().unwrap();
                let catalog = target.get_dictionary_mut(root).unwrap();
                catalog.set("StructTreeRoot", tree);
            }
            let mut options = PageStamp::default();
            options.placement.underneath = underneath;
            let mut text = TextStamp::new("DRAFT");
            text.placement.underneath = underneath;
            stamp_page(&mut target, &source, 0, None, &options).unwrap();
            stamp_text(&mut target, None, &text).unwrap();
            // The marked-content sequences and what is inside each.
            let mut open_marks: Vec<Vec<u8>> = Vec::new();
            let mut drawn = Vec::new();
            for op in pdfc_core::content::parse_content(&glued(&target)).unwrap() {
                match op.operator.as_slice() {
                    b"BMC" => open_marks.push(op.operands[0].as_name().unwrap().to_vec()),
                    b"EMC" => assert!(open_marks.pop().is_some()),
                    b"Do" | b"Tj" => drawn.push(open_marks.clone()),
                    _ => {}
                }
            }
            assert_eq!(open_marks.len(), 0);
            let marks = if tagged {
                vec![b"Artifact".to_vec()]
            } else {
                vec![]
            };
            assert_eq!(drawn, vec![marks; 2], "{tagged} {underneath}");
        }
    }
}
