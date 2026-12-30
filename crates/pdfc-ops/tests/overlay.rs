//! Pages of one document drawn over or under those of another: what the
//! result looks like to a reader that takes the file at its word.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::{PageSpec, dict, flat_document, int_array, name};
use pdfc_core::{Dictionary, Document, Object, ObjectId, Stream};
use pdfc_ops::doc::{content_ids, open, save};
use pdfc_ops::pages::edit_bytes;
use pdfc_ops::stamp::{PageStamp, Placement, add_page_numbers, stamp_page};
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
