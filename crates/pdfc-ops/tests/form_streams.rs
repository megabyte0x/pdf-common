//! Form creation must reject incomplete content rather than publish a partial form.
#![allow(clippy::unwrap_used)]
#[allow(clippy::expect_used)]
mod common;

use pdfc_core::{Dictionary, Object, Stream};
use pdfc_ops::xobject::{page_to_form, page_to_form_bounded};

#[test]
fn bad_streams_and_invalid_entries_do_not_produce_partial_forms() {
    let mut pdf = common::flat_document("1.7", &[common::PageSpec::new("q", [0, 0, 10, 10], None)]);
    let page = pdf.page_ids()[0];
    let first = pdf
        .get_dictionary(page)
        .unwrap()
        .get(b"Contents")
        .unwrap()
        .clone();
    let mut dict = Dictionary::new();
    dict.set("Filter", Object::name("FlateDecode"));
    let damaged = pdf.add_object(Stream::new(dict, vec![0x78, 0x9c, 1]));
    let count = pdf.objects.len();
    for bad in [Object::Null, damaged.into(), Object::Integer(1)] {
        pdf.get_dictionary_mut(page)
            .unwrap()
            .set("Contents", Object::Array(vec![first.clone(), bad]));
        assert!(page_to_form(&mut pdf, page).is_err());
        assert_eq!(pdf.objects.len(), count);
    }
}

#[test]
fn repeated_streams_debit_both_encoded_and_decoded_sizes() {
    let mut pdf = common::flat_document(
        "1.7",
        &[common::PageSpec::new("q Q ", [0, 0, 10, 10], None)],
    );
    let page = pdf.page_ids()[0];
    let dict = pdf.get_dictionary_mut(page).unwrap();
    let first = dict.get(b"Contents").unwrap().clone();
    dict.set("Contents", Object::Array(vec![first; 2]));
    let mut short = 15;
    assert!(page_to_form_bounded(&mut pdf, page, &mut short).is_err());
    let mut exact = 16;
    page_to_form_bounded(&mut pdf, page, &mut exact).unwrap();
    assert_eq!(exact, 0);
}

#[test]
fn single_stream_retains_filter_and_parameters_without_joining() {
    let mut pdf =
        common::flat_document("1.7", &[common::PageSpec::new("71>", [0, 0, 10, 10], None)]);
    let page = pdf.page_ids()[0];
    let id = pdf
        .get_dictionary(page)
        .unwrap()
        .get(b"Contents")
        .unwrap()
        .as_reference()
        .unwrap();
    let stream = pdf.get_object_mut(id).unwrap().as_stream_mut().unwrap();
    stream.dict.set("Filter", Object::name("ASCIIHexDecode"));
    stream.dict.set("DecodeParms", Dictionary::new());
    let form = page_to_form(&mut pdf, page).unwrap();
    let stored = pdf.get_object(form.id).unwrap().as_stream().unwrap();
    assert_eq!(stored.content.as_ref(), b"71>");
    assert!(stored.dict.has(b"DecodeParms"));
    assert_eq!(
        stored.dict.get(b"Filter").unwrap().as_name().unwrap(),
        b"ASCIIHexDecode"
    );
    let mut budget = 4096;
    assert!(page_to_form_bounded(&mut pdf, page, &mut budget).is_err());
}
