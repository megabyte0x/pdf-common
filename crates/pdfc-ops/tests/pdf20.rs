//! PDF 2.0 as a target: the upgrade, developer extensions, text strings,
//! standard fonts, the version on every path, and the signed-file rule.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::{PageSpec, dict, flat_document, flat_pdf, name};
use pdfc_core::{Dictionary, Document, Object, ObjectId, Stream, StringFormat};
use pdfc_ops::doc::{self, SignaturePolicy};
use pdfc_ops::pdf20::{
    DeveloperExtension, EXTENSIONS_MAX, RetiredFeature, add_extension, read_extensions, upgrade,
};
use pdfc_ops::std14::StandardFont;
use pdfc_ops::{OpsError, metadata};

fn root(doc: &Document<'_>) -> ObjectId {
    doc.trailer.get(b"Root").unwrap().as_reference().unwrap()
}

fn two_pages(version: &str) -> Document<'static> {
    flat_document(
        version,
        &[
            PageSpec::new("a", [0, 0, 200, 200], None),
            PageSpec::new("b", [0, 0, 200, 200], None),
        ],
    )
}

fn reload(doc: &Document<'_>) -> Document<'static> {
    Document::load(&doc.save_modern()).unwrap().into_owned()
}

// ---- upgrade ---------------------------------------------------------

#[test]
fn upgrade_declares_20_and_moves_info_to_xmp() {
    let mut doc = two_pages("1.4");
    metadata::set_info(&mut doc, "Title", Some("Annual report é"));
    metadata::set_info(&mut doc, "Author", Some("Ada"));
    metadata::set_info(&mut doc, "Producer", Some("tool <1>"));
    metadata::set_info(&mut doc, "CreationDate", Some("D:20261229120000Z"));
    let report = upgrade(&mut doc).unwrap();
    assert_eq!(report.previous_version, "1.4");
    assert!(report.xmp_created);
    assert_eq!((report.info_keys_removed, report.info_keys_kept), (3, 0));

    let saved = reload(&doc);
    assert_eq!(saved.version, "2.0");
    assert!(
        saved.trailer.has(b"ID"),
        "PDF 2.0 requires a file identifier"
    );
    // Only the date is left in Info; the rest is XMP.
    let info = metadata::read_info(&saved);
    assert_eq!(info.keys().collect::<Vec<_>>(), ["CreationDate"]);
    let xmp = String::from_utf8(metadata::read_xmp(&saved).unwrap()).unwrap();
    for expected in [
        "Annual report é",
        "Ada",
        "tool &lt;1&gt;",
        "2026-12-29T12:00:00Z",
    ] {
        assert!(xmp.contains(expected), "{expected} in {xmp}");
    }
    // A second upgrade has nothing left to do.
    let mut again = saved;
    let report = upgrade(&mut again).unwrap();
    assert_eq!(report.previous_version, "2.0");
    assert!(!report.xmp_created);
    assert_eq!(report.info_keys_removed + report.retired_keys_removed, 0);
}

#[test]
fn upgrade_keeps_info_values_the_existing_xmp_lacks() {
    let mut doc = two_pages("1.7");
    metadata::set_info(&mut doc, "Title", Some("In both"));
    let packet = metadata::xmp_from_info(&doc);
    metadata::set_xmp(&mut doc, &packet).unwrap();
    metadata::set_info(&mut doc, "Author", Some("Only in Info"));
    let report = upgrade(&mut doc).unwrap();
    assert!(!report.xmp_created);
    assert_eq!((report.info_keys_removed, report.info_keys_kept), (1, 1));
    let info = metadata::read_info(&doc);
    assert_eq!(info.get("Author").map(String::as_str), Some("Only in Info"));
    assert!(!info.contains_key("Title"));
}

#[test]
fn upgrade_removes_an_emptied_info_dictionary() {
    let mut doc = two_pages("1.7");
    metadata::set_info(&mut doc, "Title", Some("T"));
    upgrade(&mut doc).unwrap();
    assert!(!doc.trailer.has(b"Info"));
    // A later version is not lowered, and a version in the catalog counts.
    let mut newer = two_pages("1.4");
    let catalog = root(&newer);
    newer
        .get_dictionary_mut(catalog)
        .unwrap()
        .set("Version", name("2.0"));
    let report = upgrade(&mut newer).unwrap();
    assert_eq!(report.previous_version, "2.0");
    assert_eq!(newer.effective_version(), "2.0");
}

#[test]
fn upgrade_removes_retired_keys_and_reports_what_stays() {
    let mut doc = two_pages("1.6");
    let font = doc.add_object(dict([
        ("Type", name("Font")),
        ("Subtype", name("Type1")),
        ("BaseFont", name("Helvetica")),
        ("Encoding", name("WinAnsiEncoding")),
        ("Name", name("F1")),
    ]));
    let type3 = doc.add_object(dict([
        ("Type", name("Font")),
        ("Subtype", name("Type3")),
        ("Name", name("T3")),
    ]));
    let descriptor = doc.add_object(dict([
        ("Type", name("FontDescriptor")),
        ("CharSet", Object::string_literal("/a/b")),
        ("CIDSet", Object::Null),
        ("FontName", name("X")),
    ]));
    let image = doc.add_object(Stream::new(
        dict([
            ("Type", name("XObject")),
            ("Subtype", name("Image")),
            ("Name", name("Im1")),
        ]),
        vec![0],
    ));
    let annotation = doc.add_object(dict([
        ("Type", name("Annot")),
        ("Subtype", name("Text")),
        ("Name", name("Comment")),
        ("Rect", common::int_array(&[0, 0, 1, 1])),
    ]));
    let movie = doc.add_object(dict([
        ("Type", name("Annot")),
        ("Subtype", name("Movie")),
        ("Rect", common::int_array(&[0, 0, 1, 1])),
    ]));
    let state = doc.add_object(dict([
        ("Type", name("ExtGState")),
        ("TR", name("Identity")),
        ("BM", Object::Array(vec![name("Multiply"), name("Normal")])),
    ]));
    let resources = doc.add_object(dict([
        ("ProcSet", Object::Array(vec![name("PDF"), name("Text")])),
        (
            "Font",
            Object::Dictionary(dict([("F1", Object::Reference(font))])),
        ),
    ]));
    let report = upgrade(&mut doc).unwrap();
    // ProcSet, the Type 1 font's Name, CharSet, CIDSet and the image's Name.
    assert_eq!(report.retired_keys_removed, 5);
    let has = |id: ObjectId, key: &[u8]| doc.get_dictionary(id).unwrap().has(key);
    assert!(!has(resources, b"ProcSet") && has(resources, b"Font"));
    assert!(!has(font, b"Name"));
    assert!(has(type3, b"Name"), "a Type 3 font's Name is not retired");
    assert!(!has(descriptor, b"CharSet") && !has(descriptor, b"CIDSet"));
    assert!(has(descriptor, b"FontName"));
    assert!(!has(image, b"Name"));
    assert!(has(annotation, b"Name"), "an annotation's icon name stays");
    assert!(has(movie, b"Subtype") && has(state, b"TR"));
    assert_eq!(
        report.retired_left,
        [
            (RetiredFeature::MovieOrSoundAnnotation, 1),
            (RetiredFeature::TransferFunction, 1),
            (RetiredFeature::BlendModeArray, 1),
        ]
    );
    // The standard font was completed.
    assert_eq!(
        (report.fonts_completed, report.fonts_left_incomplete),
        (1, 0)
    );
    assert!(has(font, b"Widths") && has(font, b"FontDescriptor"));
}

#[test]
fn upgrade_completes_only_fonts_whose_widths_it_knows() {
    let mut doc = two_pages("1.7");
    let mut add = |base: &str, encoding: Option<&str>, extra: Option<(&str, Object<'static>)>| {
        let mut font = dict([
            ("Type", name("Font")),
            ("Subtype", name("Type1")),
            ("BaseFont", name(base)),
        ]);
        if let Some(encoding) = encoding {
            font.set("Encoding", name(encoding));
        }
        if let Some((key, value)) = extra {
            font.set(key, value);
        }
        doc.add_object(font)
    };
    let win_ansi = add("Times-Roman", Some("WinAnsiEncoding"), None);
    let symbol = add("Symbol", None, None);
    let standard_encoding = add("Courier", None, None);
    let mac_roman = add("Helvetica", Some("MacRomanEncoding"), None);
    let alias = add("Arial", Some("WinAnsiEncoding"), None);
    let already = add(
        "Helvetica-Bold",
        Some("WinAnsiEncoding"),
        Some(("Widths", Object::Array(vec![]))),
    );
    let report = upgrade(&mut doc).unwrap();
    assert_eq!(
        (report.fonts_completed, report.fonts_left_incomplete),
        (2, 2)
    );
    let has = |id: ObjectId| doc.get_dictionary(id).unwrap().has(b"FontDescriptor");
    assert!(has(win_ansi) && has(symbol));
    assert!(!has(standard_encoding) && !has(mac_roman) && !has(alias) && !has(already));
    let font = doc.get_dictionary(win_ansi).unwrap();
    assert_eq!(font.get(b"FirstChar").unwrap().as_i64().unwrap(), 32);
    assert_eq!(font.get(b"LastChar").unwrap().as_i64().unwrap(), 255);
    let widths = font.get(b"Widths").unwrap().as_array().unwrap();
    assert_eq!(widths.len(), 224);
    // Times-Roman: space is 250, "A" (code 65) is 722.
    assert_eq!(widths[0].as_i64().unwrap(), 250);
    assert_eq!(widths[65 - 32].as_i64().unwrap(), 722);
    let symbol = doc.get_dictionary(symbol).unwrap();
    assert_eq!(symbol.get(b"FirstChar").unwrap().as_i64().unwrap(), 0);
    assert_eq!(
        symbol.get(b"Widths").unwrap().as_array().unwrap().len(),
        256
    );
}

#[test]
fn upgrade_refuses_what_it_cannot_judge() {
    let mut no_catalog = Document::with_version("1.7");
    assert!(matches!(
        upgrade(&mut no_catalog),
        Err(OpsError::Invalid(_))
    ));
    let mut locked = flat_document("1.7", &[PageSpec::new("x", [0, 0, 1, 1], None)]);
    common::encrypt_with_unknown_password(&mut locked);
    let bytes = locked.save();
    let mut locked = Document::load(&bytes).unwrap();
    assert!(matches!(
        upgrade(&mut locked),
        Err(OpsError::Unsupported(_))
    ));
}

// ---- standard fonts --------------------------------------------------

#[test]
fn standard_font_descriptors_hold_the_afm_values() {
    let times_italic = StandardFont::TimesItalic.font_descriptor();
    let ints = |key: &[u8]| common::as_ints(times_italic.get(key).unwrap());
    assert_eq!(ints(b"FontBBox"), [-169, -217, 1010, 883]);
    assert_eq!(
        times_italic.get(b"ItalicAngle").unwrap().as_f64().unwrap(),
        -15.5
    );
    let int = |dict: &Dictionary<'_>, key: &[u8]| dict.get(key).unwrap().as_i64().unwrap();
    assert_eq!(int(&times_italic, b"CapHeight"), 653);
    assert_eq!(int(&times_italic, b"Ascent"), 683);
    assert_eq!(int(&times_italic, b"Descent"), -217);
    assert_eq!(int(&times_italic, b"StemV"), 76);
    // Serif, nonsymbolic, italic.
    assert_eq!(int(&times_italic, b"Flags"), 2 + 32 + 64);
    let flags = |font: StandardFont| int(&font.font_descriptor(), b"Flags");
    assert_eq!(flags(StandardFont::Helvetica), 32);
    assert_eq!(flags(StandardFont::HelveticaBoldOblique), 32 + 64);
    assert_eq!(flags(StandardFont::Courier), 1 + 2 + 32);
    assert_eq!(flags(StandardFont::Symbol), 4);
    assert_eq!(flags(StandardFont::ZapfDingbats), 4);
    assert_eq!(
        int(&StandardFont::CourierBold.font_descriptor(), b"StemV"),
        106
    );
}

#[test]
fn standard_fonts_are_bare_below_20_and_complete_in_20() {
    let mut old = Document::with_version("1.7");
    let id = StandardFont::Helvetica.add_to(&mut old);
    assert_eq!(
        old.get_dictionary(id).unwrap(),
        &StandardFont::Helvetica.font_dictionary(),
        "below 2.0 the dictionary is what it always was"
    );
    assert_eq!(old.objects.len(), 1);

    let mut new = Document::with_version("2.0");
    let id = StandardFont::Helvetica.add_to(&mut new);
    let font = new.get_dictionary(id).unwrap();
    let descriptor = font.get(b"FontDescriptor").unwrap().as_reference().unwrap();
    assert!(
        new.get_dictionary(descriptor)
            .unwrap()
            .has_type(b"FontDescriptor")
    );
    let widths = font.get(b"Widths").unwrap().as_array().unwrap();
    let (first, last) = (
        font.get(b"FirstChar").unwrap().as_i64().unwrap(),
        font.get(b"LastChar").unwrap().as_i64().unwrap(),
    );
    assert_eq!(widths.len() as i64, last - first + 1);
    for (index, width) in widths.iter().enumerate() {
        let code = u8::try_from(first as usize + index).unwrap();
        assert_eq!(
            width.as_i64().unwrap(),
            i64::from(StandardFont::Helvetica.width(code))
        );
    }
}

// ---- text strings ----------------------------------------------------

#[test]
fn text_written_into_a_20_document_is_utf8() {
    for (version, utf8) in [("1.7", false), ("2.0", true)] {
        let mut doc = two_pages(version);
        metadata::set_info(&mut doc, "Title", Some("Grüße"));
        metadata::set_info(&mut doc, "Subject", Some("plain"));
        let info = doc.trailer.get(b"Info").unwrap().as_reference().unwrap();
        let info = doc.get_dictionary(info).unwrap();
        let title = info.get(b"Title").unwrap();
        if utf8 {
            assert!(matches!(title, Object::String(bytes, StringFormat::Literal)
                    if bytes.starts_with(&[0xEF, 0xBB, 0xBF])));
        } else {
            assert!(
                matches!(title, Object::String(bytes, StringFormat::Hexadecimal)
                    if bytes.starts_with(&[0xFE, 0xFF]))
            );
        }
        assert_eq!(info.get(b"Subject").unwrap().as_str().unwrap(), b"plain");
        assert_eq!(metadata::read_info(&doc)["Title"], "Grüße");

        let bookmarks = [pdfc_ops::outline::Bookmark::new("Übersicht", 0)];
        pdfc_ops::outline::write_bookmarks(&mut doc, &bookmarks).unwrap();
        let saved = reload(&doc);
        let read = pdfc_ops::outline::read_bookmarks(&saved).unwrap();
        assert_eq!(read[0].title, "Übersicht");
        let bom: &[u8] = if utf8 {
            &[0xEF, 0xBB, 0xBF]
        } else {
            &[0xFE, 0xFF]
        };
        let titles: Vec<_> = saved
            .objects
            .values()
            .filter_map(|o| o.as_dict().ok())
            .filter_map(|d| d.get(b"Title").ok()?.as_str().ok())
            .filter(|title| title.starts_with(bom))
            .collect();
        assert!(
            !titles.is_empty(),
            "{version}: a title with the expected mark"
        );
    }
}

// ---- developer extensions --------------------------------------------

#[test]
fn extensions_round_trip() {
    let mut doc = two_pages("2.0");
    assert_eq!(read_extensions(&doc), []);
    let gcm = DeveloperExtension {
        url: Some("https://www.iso.org/standard/45876.html".into()),
        ..DeveloperExtension::iso(32003, ":2023")
    };
    let mac = DeveloperExtension::iso(32004, ":2024");
    let adobe = DeveloperExtension::new("ADBE", "1.7", 3);
    for extension in [&gcm, &mac, &adobe, &gcm] {
        add_extension(&mut doc, extension).unwrap();
    }
    let saved = reload(&doc);
    let read = read_extensions(&saved);
    assert_eq!(read, [gcm.clone(), mac, adobe]);
    // Two ISO extensions share one prefix as an array, which 2.0 allows.
    let extensions = saved.catalog().unwrap().get(b"Extensions").unwrap();
    let iso = extensions.as_dict().unwrap().get(b"ISO_").unwrap();
    assert_eq!(iso.as_array().unwrap().len(), 2);
    let first = iso.as_array().unwrap()[0].as_dict().unwrap();
    assert!(first.has_type(b"DeveloperExtensions"));
    assert_eq!(
        first.get(b"BaseVersion").unwrap().as_name().unwrap(),
        b"2.0"
    );
}

#[test]
fn extensions_below_20_keep_one_level_per_prefix() {
    let mut doc = two_pages("1.7");
    add_extension(&mut doc, &DeveloperExtension::new("ADBE", "1.7", 3)).unwrap();
    add_extension(&mut doc, &DeveloperExtension::new("ADBE", "1.7", 8)).unwrap();
    add_extension(&mut doc, &DeveloperExtension::new("ADBE", "1.7", 5)).unwrap();
    assert_eq!(
        read_extensions(&doc),
        [DeveloperExtension::new("ADBE", "1.7", 8)]
    );
}

#[test]
fn extensions_are_read_tolerantly_and_bounded() {
    let mut doc = two_pages("2.0");
    let indirect = doc.add_object(dict([
        ("BaseVersion", name("1.7")),
        ("ExtensionLevel", Object::Integer(11)),
    ]));
    let good = || {
        Object::Dictionary(dict([
            ("BaseVersion", name("2.0")),
            ("ExtensionLevel", Object::Integer(1)),
        ]))
    };
    let many = Object::Array((0..EXTENSIONS_MAX + 20).map(|_| good()).collect());
    let extensions = dict([
        ("Type", name("Extensions")),
        ("GOOD", Object::Reference(indirect)),
        (
            "NOLEVEL",
            Object::Dictionary(dict([("BaseVersion", name("1.7"))])),
        ),
        ("WRONG", Object::Integer(3)),
        ("MANY", many),
    ]);
    let catalog = root(&doc);
    doc.get_dictionary_mut(catalog)
        .unwrap()
        .set("Extensions", Object::Dictionary(extensions));
    let read = read_extensions(&doc);
    assert_eq!(read.len(), EXTENSIONS_MAX);
    assert_eq!(read[0], DeveloperExtension::new("GOOD", "1.7", 11));
    assert!(read[1..].iter().all(|e| e.prefix == "MANY"));
    // A full dictionary refuses one more.
    assert_eq!(
        add_extension(&mut doc, &DeveloperExtension::new("NEW", "2.0", 9)),
        Err(OpsError::Limit("developer extensions"))
    );
    for bad in [
        DeveloperExtension::new("", "2.0", 1),
        DeveloperExtension::new("A B", "2.0", 1),
        DeveloperExtension::new("AB", "", 1),
    ] {
        assert!(matches!(
            add_extension(&mut two_pages("2.0"), &bad),
            Err(OpsError::Invalid(_))
        ));
    }
    let long = "x".repeat(pdfc_ops::pdf20::EXTENSION_TEXT_BYTES_MAX + 1);
    assert_eq!(
        add_extension(
            &mut two_pages("2.0"),
            &DeveloperExtension::new(&long, "2.0", 1)
        ),
        Err(OpsError::Limit("developer extension text"))
    );
}

// ---- the version on every path ---------------------------------------

#[test]
fn a_20_file_stays_20_through_every_operation() {
    // Declared in the header, and declared in the catalog of a 1.4 file.
    let header = flat_pdf("h", "2.0", 3);
    let mut by_catalog = two_pages("1.4");
    let catalog = root(&by_catalog);
    by_catalog
        .get_dictionary_mut(catalog)
        .unwrap()
        .set("Version", name("2.0"));
    let by_catalog = by_catalog.save();
    for (label, input) in [("header", &header), ("catalog", &by_catalog)] {
        let outputs: Vec<(&str, Vec<u8>)> = vec![
            ("merge", pdfc_ops::merge_pdfs(&[input, input]).unwrap()),
            ("extract", pdfc_ops::extract_pages(input, &[0]).unwrap()),
            (
                "rotate",
                pdfc_ops::rotate_pdf_right_angle(input, 90).unwrap(),
            ),
            (
                "subset",
                pdfc_ops::subset::PageSubsetter::new(input)
                    .unwrap()
                    .extract(&[1])
                    .unwrap(),
            ),
            (
                "split",
                pdfc_ops::subset::split_single_pages(input)
                    .unwrap()
                    .remove(0),
            ),
            (
                "edit",
                pdfc_ops::pages::edit_bytes(input, |doc| pdfc_ops::pages::delete_pages(doc, &[0]))
                    .unwrap(),
            ),
        ];
        for (operation, output) in outputs {
            let document = Document::load(&output).unwrap();
            assert_eq!(document.effective_version(), "2.0", "{label} {operation}");
            assert!(document.trailer.has(b"ID"), "{label} {operation}: /ID");
        }
    }
}

// ---- signed files ----------------------------------------------------

/// A two-page document with one signature field; `value` is its `/V`.
fn signed(value: bool, inherited_type: bool) -> Vec<u8> {
    let mut doc = two_pages("1.7");
    let signature = doc.add_object(dict([
        ("Type", name("Sig")),
        ("Filter", name("Adobe.PPKLite")),
        ("ByteRange", common::int_array(&[0, 10, 20, 10])),
        (
            "Contents",
            Object::String(vec![0; 8], StringFormat::Hexadecimal),
        ),
    ]));
    let mut field = dict([
        ("T", Object::string_literal("Signature1")),
        ("Subtype", name("Widget")),
        ("Rect", common::int_array(&[0, 0, 0, 0])),
    ]);
    if value {
        field.set("V", Object::Reference(signature));
    }
    let fields = if inherited_type {
        let kid = doc.add_object(field);
        let parent = doc.add_object(dict([
            ("FT", name("Sig")),
            ("Kids", Object::Array(vec![Object::Reference(kid)])),
        ]));
        vec![Object::Reference(parent)]
    } else {
        field.set("FT", name("Sig"));
        vec![Object::Reference(doc.add_object(field))]
    };
    let form = doc.add_object(dict([
        ("Fields", Object::Array(fields)),
        ("SigFlags", Object::Integer(3)),
    ]));
    let catalog = root(&doc);
    doc.get_dictionary_mut(catalog)
        .unwrap()
        .set("AcroForm", Object::Reference(form));
    doc.save()
}

#[test]
fn a_signature_is_found_through_the_form() {
    let load = |bytes: &[u8]| Document::load(bytes).unwrap().into_owned();
    assert!(doc::is_signed(&load(&signed(true, false))));
    assert!(doc::is_signed(&load(&signed(true, true))));
    // An empty signature field is not a signature.
    assert!(!doc::is_signed(&load(&signed(false, false))));
    assert!(!doc::is_signed(&two_pages("1.7")));
    // Signed permissions count without any field.
    let mut certified = two_pages("1.7");
    let catalog = root(&certified);
    certified
        .get_dictionary_mut(catalog)
        .unwrap()
        .set("Perms", Object::Dictionary(Dictionary::new()));
    assert!(doc::is_signed(&certified));
    // A field tree that loops ends.
    let mut looping = two_pages("1.7");
    let field = looping.new_object_id();
    looping.objects.insert(
        field,
        Object::Dictionary(dict([(
            "Kids",
            Object::Array(vec![Object::Reference(field)]),
        )])),
    );
    let form = looping.add_object(dict([(
        "Fields",
        Object::Array(vec![Object::Reference(field)]),
    )]));
    let catalog = root(&looping);
    looping
        .get_dictionary_mut(catalog)
        .unwrap()
        .set("AcroForm", Object::Reference(form));
    assert!(!doc::is_signed(&looping));
}

#[test]
fn every_rewriting_path_refuses_a_signed_file() {
    let bytes = signed(true, false);
    let refused = |result: Result<(), OpsError>, path: &str| {
        assert_eq!(result, Err(OpsError::Unsupported("signed PDF")), "{path}");
    };
    refused(doc::open(&bytes).map(|_| ()), "open");
    refused(
        doc::open_with_password(&bytes, b"").map(|_| ()),
        "open_with_password",
    );
    refused(doc::open_bounded(&bytes).map(|_| ()), "open_bounded");
    refused(
        pdfc_ops::pages::edit_bytes(&bytes, |_| Ok(())).map(|_| ()),
        "edit_bytes",
    );
    refused(
        pdfc_ops::subset::PageSubsetter::new(&bytes).map(|_| ()),
        "PageSubsetter::new",
    );
    refused(
        pdfc_ops::subset::PageSubsetter::from_document(Document::load(&bytes).unwrap()).map(|_| ()),
        "PageSubsetter::from_document",
    );
    refused(
        pdfc_ops::subset::split_single_pages(&bytes).map(|_| ()),
        "split_single_pages",
    );
    assert!(matches!(
        pdfc_ops::rotate_pdf_right_angle(&bytes, 90),
        Err(pdfc_ops::RotateError::Unsupported("signed PDF"))
    ));
    // The strict copier refuses every document with a form, signed or not.
    assert!(pdfc_ops::merge_pdfs(&[&bytes]).is_err());
    assert!(pdfc_ops::extract_pages(&bytes, &[0]).is_err());
    // An unsigned form field does not stop a rewrite.
    let unsigned = signed(false, false);
    assert!(doc::open(&unsigned).is_ok());
    assert!(pdfc_ops::rotate_pdf_right_angle(&unsigned, 90).is_ok());
}

#[test]
fn signatures_can_be_removed_on_purpose() {
    let bytes = signed(true, true);
    let rotated =
        pdfc_ops::rotate_pdf_right_angle_with(&bytes, 90, SignaturePolicy::Remove).unwrap();
    let document = Document::load(&rotated).unwrap();
    assert!(!doc::is_signed(&document));
    assert_eq!(document.page_ids().len(), 2);
    assert!(
        !document
            .objects
            .values()
            .any(|o| o.as_dict().is_ok_and(|d| d.has(b"ByteRange")))
    );
    let mut opened = doc::open_with_signatures(&bytes, SignaturePolicy::Remove).unwrap();
    assert!(!doc::is_signed(&opened));
    // Removing twice finds nothing more.
    assert_eq!(doc::remove_signatures(&mut opened).unwrap(), 0);
    let mut direct = Document::load(&bytes).unwrap();
    assert_eq!(doc::remove_signatures(&mut direct).unwrap(), 1);
}

// ---- unencrypted wrapper ---------------------------------------------

#[test]
fn wrapper_carries_an_encrypted_document() {
    use pdfc_ops::attach::{WrapperOptions, encrypted_payload, wrap_encrypted_payload};

    let secret = two_pages("2.0");
    let settings = pdfc_core::EncryptionSettings::aes256(b"open sesame", b"owner");
    let payload = doc::save_encrypted(&secret, &settings).unwrap();

    let mut cover = flat_document("1.7", &[PageSpec::new("notice", [0, 0, 200, 200], None)]);
    assert_eq!(encrypted_payload(&cover).unwrap(), None);
    let options = WrapperOptions {
        version: Some("6".to_owned()),
        ..WrapperOptions::default()
    };
    wrap_encrypted_payload(&mut cover, &payload, &options).unwrap();

    let wrapper = reload(&cover);
    assert!(!wrapper.is_encrypted());
    assert!(wrapper.is_pdf20());
    let catalog = wrapper.get_dictionary(root(&wrapper)).unwrap();
    let collection = wrapper
        .dereference(catalog.get(b"Collection").unwrap())
        .as_dict()
        .unwrap();
    assert_eq!(collection.get(b"View").unwrap().as_name().unwrap(), b"H");
    assert_eq!(
        collection.get(b"D").unwrap().as_str().unwrap(),
        b"encrypted.pdf"
    );

    let found = encrypted_payload(&wrapper).unwrap().unwrap();
    assert_eq!(found.file_name, "encrypted.pdf");
    assert_eq!(found.handler, "Standard");
    assert_eq!(found.version.as_deref(), Some("6"));
    assert_eq!(found.data, payload);
    let opened = doc::open_with_password(&found.data, b"open sesame").unwrap();
    assert_eq!(opened.page_ids().len(), 2);

    // Wrapping again replaces the payload.
    let mut again = wrapper;
    wrap_encrypted_payload(&mut again, b"%PDF-2.0 other", &WrapperOptions::default()).unwrap();
    let again = reload(&again);
    assert_eq!(pdfc_ops::attach::list_attachments(&again).len(), 1);
    assert_eq!(
        encrypted_payload(&again).unwrap().unwrap().data,
        b"%PDF-2.0 other"
    );
}

#[test]
fn wrapper_refuses_bad_requests() {
    use pdfc_ops::attach::{WRAPPER_NAME_BYTES_MAX, WrapperOptions, wrap_encrypted_payload};

    let mut cover = two_pages("1.7");
    assert!(matches!(
        wrap_encrypted_payload(&mut cover, b"", &WrapperOptions::default()),
        Err(OpsError::Invalid(_))
    ));
    for options in [
        WrapperOptions {
            handler: String::new(),
            ..WrapperOptions::default()
        },
        WrapperOptions {
            file_name: "x".repeat(WRAPPER_NAME_BYTES_MAX + 1),
            ..WrapperOptions::default()
        },
        WrapperOptions {
            version: Some(String::new()),
            ..WrapperOptions::default()
        },
    ] {
        assert!(matches!(
            wrap_encrypted_payload(&mut cover, b"payload", &options),
            Err(OpsError::Invalid(_))
        ));
    }
    // An ordinary attachment is not a payload.
    pdfc_ops::attach::add_attachment(
        &mut cover,
        "notes.txt",
        b"plain",
        &pdfc_ops::attach::AttachmentOptions::default(),
    )
    .unwrap();
    assert_eq!(pdfc_ops::attach::encrypted_payload(&cover).unwrap(), None);
}

// ---- AES-GCM (ISO/TS 32003) --------------------------------------------

#[test]
fn aes_gcm_files_are_pdf20_and_declare_the_extension() {
    use pdfc_core::{EncryptionAlgorithm, EncryptionSettings};
    use pdfc_ops::pdf20::{DeveloperExtension, read_extensions};

    let mut settings = EncryptionSettings::aes256("p\u{AD}ass".as_bytes(), b"owner");
    settings.algorithm = EncryptionAlgorithm::Aes256Gcm;
    settings.seed = Some(b"gcm test".to_vec());

    // The extension builds on PDF 2.0: an older document is refused, with
    // a reason that says what to do.
    let old = two_pages("1.7");
    let refused = doc::save_encrypted(&old, &settings).unwrap_err();
    assert!(refused.to_string().contains("PDF 2.0"), "{refused}");

    let secret = two_pages("2.0");
    assert_eq!(read_extensions(&secret).len(), 0);
    let bytes = doc::save_encrypted(&secret, &settings).unwrap();
    // The caller's document is not changed by the save.
    assert_eq!(read_extensions(&secret).len(), 0);

    // The password is prepared as for AES-256: the soft hyphen drops out.
    let opened = doc::open_with_password(&bytes, b"pass").unwrap();
    assert_eq!(opened.page_ids().len(), 2);
    assert!(opened.is_pdf20());
    assert_eq!(opened.decryption().unwrap().revision, 7);
    assert!(read_extensions(&opened).contains(&DeveloperExtension::aes_gcm()));
    assert!(doc::open_with_password(&bytes, b"other").is_err());

    // Saved again, the declaration is there once.
    let again = doc::save_encrypted(&opened, &settings).unwrap();
    let opened = doc::open_with_password(&again, b"owner").unwrap();
    assert_eq!(read_extensions(&opened).len(), 1);

    if let Ok(folder) = std::env::var("PDFC_GCM_OUT") {
        std::fs::write(std::path::Path::new(&folder).join("pdfc-gcm.pdf"), &bytes).unwrap();
    }
}

#[test]
fn integrity_code_is_declared_checked_and_enforced() {
    use pdfc_core::{EncryptionAlgorithm, EncryptionSettings, Integrity};
    use pdfc_ops::doc::{OpenOptions, open_bounded_with};
    use pdfc_ops::pdf20::{DeveloperExtension, read_extensions};

    let secret = two_pages("2.0");
    for algorithm in [EncryptionAlgorithm::Aes256, EncryptionAlgorithm::Aes256Gcm] {
        let mut settings = EncryptionSettings::aes256(b"user", b"owner");
        settings.algorithm = algorithm;
        settings.integrity_check = true;
        settings.seed = Some(b"integrity test".to_vec());
        assert!(doc::save_encrypted(&two_pages("1.7"), &settings).is_err());
        let bytes = doc::save_encrypted(&secret, &settings).unwrap();

        let mut loaded = Document::load(&bytes).unwrap();
        loaded.decrypt(b"user").unwrap();
        assert_eq!(
            doc::require_integrity(&loaded, &bytes).unwrap(),
            Integrity::Valid
        );
        let opened = doc::open_with_password(&bytes, b"user").unwrap();
        let declared = read_extensions(&opened);
        assert!(declared.contains(&DeveloperExtension::integrity_protection()));
        assert_eq!(
            declared.contains(&DeveloperExtension::aes_gcm()),
            algorithm == EncryptionAlgorithm::Aes256Gcm
        );
        let options = OpenOptions {
            password: Some(b"owner"),
            ..OpenOptions::default()
        };
        let report = open_bounded_with(&bytes, &options).unwrap().report;
        assert_eq!(report.integrity, Some(Integrity::Valid));

        // One changed byte in the last stream of the file: refused, by
        // both ways of opening, with a reason that says why.
        let at = bytes
            .windows(9)
            .rposition(|window| window == b"endstream")
            .unwrap()
            - 30;
        let mut changed = bytes.clone();
        changed[at] ^= 0x20;
        for result in [
            doc::open_with_password(&changed, b"user").map(|_| ()),
            open_bounded_with(&changed, &options).map(|_| ()),
        ] {
            match result {
                Err(OpsError::Unsupported(reason)) => {
                    assert!(reason.contains("integrity code") || reason.contains("wrong password"));
                }
                // AES-GCM notices the change itself, before the code is
                // looked at; a damaged cross-reference stream fails to load.
                Err(_) => {}
                Ok(()) => panic!("{algorithm:?}: a changed file opened"),
            }
        }

        if let Ok(folder) = std::env::var("PDFC_GCM_OUT") {
            let name = format!("pdfc-mac-{algorithm:?}.pdf");
            std::fs::write(std::path::Path::new(&folder).join(name), &bytes).unwrap();
        }
    }

    // Without the setting, a report says so and nothing is refused.
    let plain_settings = EncryptionSettings::aes256(b"user", b"owner");
    let bytes = doc::save_encrypted(&secret, &plain_settings).unwrap();
    let options = OpenOptions {
        password: Some(b"user"),
        ..OpenOptions::default()
    };
    let report = open_bounded_with(&bytes, &options).unwrap().report;
    assert_eq!(report.integrity, Some(Integrity::NotProtected));
}
