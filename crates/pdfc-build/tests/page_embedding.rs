//! Page geometry and exact form bytes after saving and reloading.
#![allow(clippy::unwrap_used)]

use pdfc_build::Builder;
use pdfc_core::{Dictionary, Document, Object, Stream};
use pdfc_ops::{doc, geom::Rect};

fn source(rotate: Option<i64>, crop: Option<Rect>) -> Document<'static> {
    let mut pdf = Document::new();
    let root = pdf.new_object_id();
    let page = pdf.add_object(Dictionary::from_iter([
        ("Type", Object::name("Page")),
        ("Parent", root.into()),
    ]));
    let media = pdf.add_object(Rect::new(10., 20., 310., 520.).to_object());
    let mut tree = Dictionary::from_iter([
        ("Type", Object::name("Pages")),
        ("Count", 1.into()),
        ("Kids", Object::Array(vec![page.into()])),
        ("MediaBox", media.into()),
        ("Resources", Dictionary::new().into()),
    ]);
    if let Some(degrees) = rotate {
        tree.set("Rotate", pdf.add_object(Object::Integer(degrees)));
    }
    if let Some(rect) = crop {
        tree.set("CropBox", pdf.add_object(rect.to_object()));
    }
    pdf.objects.insert(root, tree.into());
    let catalog = pdf.add_object(Dictionary::from_iter([
        ("Type", Object::name("Catalog")),
        ("Pages", root.into()),
    ]));
    pdf.trailer.set("Root", catalog);
    pdf
}

#[test]
fn new_and_copied_pages_do_not_take_destination_defaults() {
    let destination = source(Some(180), Some(Rect::new(40., 50., 80., 100.)));
    let mut builder = Builder::load(&destination.save()).unwrap();
    builder.add_page(72., 144.).unwrap();
    builder.copy_page(&source(None, None).save(), 0).unwrap();
    let crop = Rect::new(15., 25., 200., 250.);
    let mut inherited = source(Some(90), Some(crop));
    let page = inherited.page_ids()[0];
    let dict = inherited.get_dictionary_mut(page).unwrap();
    dict.set("Rotate", Object::Null);
    dict.set("CropBox", Object::Null);
    builder.copy_page(&inherited.save(), 0).unwrap();
    let bytes = builder.save().unwrap();
    let pdf = doc::open_bounded(&bytes).unwrap();
    let ids = pdf.page_ids();
    assert_eq!(ids.len(), 4);
    let media = Rect::new(10., 20., 310., 520.);
    let blank = Rect::new(0., 0., 72., 144.);
    for (id, angle, bounds, visible) in [
        (ids[1], 0, blank, blank),
        (ids[2], 0, media, media),
        (ids[3], 90, media, crop),
    ] {
        let page = pdf.get_dictionary(id).unwrap();
        assert_eq!(
            page.get_deref(b"Rotate", &pdf).unwrap().as_i64().unwrap(),
            angle
        );
        assert_eq!(
            Rect::from_object(&pdf, page.get(b"MediaBox").unwrap()),
            Some(bounds)
        );
        assert_eq!(
            Rect::from_object(&pdf, page.get(b"CropBox").unwrap()),
            Some(visible)
        );
    }
    let root = pdf
        .catalog()
        .unwrap()
        .get_deref(b"Pages", &pdf)
        .unwrap()
        .as_dict()
        .unwrap();
    assert_eq!(
        root.get_deref(b"Rotate", &pdf).unwrap().as_i64().unwrap(),
        180
    );
}

#[test]
fn form_keeps_operator_string_and_inline_image_bytes_across_streams() {
    let parts: &[&[u8]] = &[
        b"q 1 0 0 1 0 0 c",
        b"m BT (hello",
        b" world) Tj ET BI /W 3 /H 1 /BPC 8 /CS /G ID \x00",
        b"\xff\x80 EI Q",
    ];
    let mut pdf = source(None, None);
    let mut ids = Vec::new();
    for (index, &part) in parts.iter().enumerate() {
        let mut dict = Dictionary::new();
        let bytes = if index % 2 == 0 {
            dict.set("Filter", Object::name("FlateDecode"));
            pdfc_flate::zlib_compress(part, 6)
        } else {
            part.to_vec()
        };
        ids.push(Object::Reference(pdf.add_object(Stream::new(dict, bytes))));
    }
    let contents = pdf.add_object(Object::Array(ids));
    let page = pdf.page_ids()[0];
    pdf.get_dictionary_mut(page)
        .unwrap()
        .set("Contents", contents);
    let mut builder = Builder::new();
    let target = builder.add_page(300., 500.).unwrap();
    let graphic = builder.embed_page(&pdf.save(), 0).unwrap();
    builder
        .graphic(target, &graphic, [0., 0., 300., 500.])
        .unwrap();
    let bytes = builder.save().unwrap();
    let output = doc::open_bounded(&bytes).unwrap();
    let form = output
        .objects
        .values()
        .filter_map(|o| o.as_stream().ok())
        .find(|s| {
            s.dict
                .get(b"Subtype")
                .and_then(Object::as_name)
                .is_ok_and(|name| name == b"Form")
        })
        .unwrap();
    assert_eq!(doc::decode_strict(form, 4096).unwrap(), parts.concat());
}

#[test]
fn capture_and_embedding_reject_bad_crops_before_import() {
    for inherited in [false, true] {
        for bad in [
            Object::name("invalid"),
            Object::Array(vec![0.into(), 0.into(), 100.into(), Object::Null]),
            Object::Array(vec![0.into(); 3]),
            Object::Reference((999, 0)),
            Rect::new(20., 30., 20., 80.).to_object(),
            Rect::new(310., 25., 400., 50.).to_object(),
            Rect::new(500., 600., 700., 800.).to_object(),
        ] {
            let mut pdf = source(None, Some(Rect::new(20., 30., 40., 50.)));
            let page = pdf.page_ids()[0];
            let owner = if inherited {
                pdf.get_dictionary(page)
                    .unwrap()
                    .get(b"Parent")
                    .unwrap()
                    .as_reference()
                    .unwrap()
            } else {
                page
            };
            pdf.get_dictionary_mut(owner).unwrap().set("CropBox", bad);
            let count = pdf.objects.len();
            assert!(pdfc_ops::xobject::page_to_form(&mut pdf, page).is_err());
            assert_eq!(pdf.objects.len(), count);
            assert!(Builder::new().embed_page(&pdf.save(), 0).is_err());
        }
    }
}

#[test]
fn capture_clips_inherited_crop_and_honors_local_override() {
    let mut pdf = source(None, Some(Rect::new(-50., 30., 150., 550.)));
    let page = pdf.page_ids()[0];
    for (value, expected) in [
        (Object::Null, Rect::new(10., 30., 150., 520.)),
        (
            Rect::new(20., 40., 100., 200.).to_object(),
            Rect::new(20., 40., 100., 200.),
        ),
    ] {
        pdf.get_dictionary_mut(page).unwrap().set("CropBox", value);
        let form = pdfc_ops::xobject::page_to_form(&mut pdf, page).unwrap();
        let stream = pdf.get_object(form.id).unwrap().as_stream().unwrap();
        assert_eq!(
            Rect::from_object(&pdf, stream.dict.get(b"BBox").unwrap()),
            Some(expected)
        );
        Builder::new().embed_page(&pdf.save(), 0).unwrap();
    }
}
