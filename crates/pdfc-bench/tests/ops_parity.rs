//! Parity of `pdfc-ops` with the lopdf-based size analysis, merge and
//! rotation in `pdfc_bench::baseline`.
//!
//! On every fixture both implementations must agree on success versus
//! failure and on the failure category ("unsupported" versus "invalid",
//! which the WASM ABI exposes as status 2 versus 1). Size analyses must be
//! identical; merged and rotated outputs are reloaded with lopdf and must
//! have the same page count and, per page, the same effective `/MediaBox`,
//! `/Rotate` and decoded content.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    missing_docs,
    clippy::too_many_lines
)]

use lopdf::{Dictionary, Document, Object, ObjectId, Stream, StringFormat, dictionary};
use md5::{Digest, Md5};
use pdfc_bench::{image_pdf, text_pdf};

// ----- outcome categories -------------------------------------------------------------

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Outcome {
    Ok,
    Unsupported,
    Invalid,
}

fn size_outcome_ours(result: &Result<pdfc_ops::SizeAnalysis, pdfc_ops::SizeError>) -> Outcome {
    match result {
        Ok(_) => Outcome::Ok,
        Err(pdfc_ops::SizeError::Unsupported(_)) => Outcome::Unsupported,
        Err(pdfc_ops::SizeError::Invalid(_)) => Outcome::Invalid,
    }
}

fn size_outcome_theirs(
    result: &Result<pdfc_bench::baseline::size::SizeAnalysis, lopdf::Error>,
) -> Outcome {
    match result {
        Ok(_) => Outcome::Ok,
        // The original's WASM wrapper maps exactly this variant to status 2.
        Err(lopdf::Error::Unimplemented(_)) => Outcome::Unsupported,
        Err(_) => Outcome::Invalid,
    }
}

fn merge_outcome_ours<T>(result: &Result<T, pdfc_ops::MergeError>) -> Outcome {
    match result {
        Ok(_) => Outcome::Ok,
        Err(pdfc_ops::MergeError::Unsupported(_)) => Outcome::Unsupported,
        Err(pdfc_ops::MergeError::Invalid(_)) => Outcome::Invalid,
    }
}

fn merge_outcome_theirs<T>(result: &Result<T, pdfc_bench::baseline::merge::MergeError>) -> Outcome {
    match result {
        Ok(_) => Outcome::Ok,
        Err(pdfc_bench::baseline::merge::MergeError::Unsupported(_)) => Outcome::Unsupported,
        Err(pdfc_bench::baseline::merge::MergeError::Invalid(_)) => Outcome::Invalid,
    }
}

fn rotate_outcome_ours<T>(result: &Result<T, pdfc_ops::RotateError>) -> Outcome {
    match result {
        Ok(_) => Outcome::Ok,
        Err(pdfc_ops::RotateError::Unsupported(_)) => Outcome::Unsupported,
        Err(pdfc_ops::RotateError::Invalid(_)) => Outcome::Invalid,
    }
}

fn rotate_outcome_theirs<T>(
    result: &Result<T, pdfc_bench::baseline::rotate::RotateError>,
) -> Outcome {
    match result {
        Ok(_) => Outcome::Ok,
        Err(pdfc_bench::baseline::rotate::RotateError::Unsupported(_)) => Outcome::Unsupported,
        Err(pdfc_bench::baseline::rotate::RotateError::Invalid(_)) => Outcome::Invalid,
    }
}

// ----- comparing outputs ------------------------------------------------------------------

/// Per page: effective `/MediaBox`, effective `/Rotate`, decoded content.
#[derive(Debug, PartialEq)]
struct PageSummary {
    media_box: Option<Vec<f64>>,
    rotate: i64,
    content: Vec<u8>,
}

fn effective<'a>(doc: &'a Document, page: ObjectId, key: &[u8]) -> Option<&'a Object> {
    let mut current = Some(page);
    for _ in 0..64 {
        let id = current?;
        let dict = doc.get_dictionary(id).ok()?;
        if let Ok(value) = dict.get(key) {
            let value = match value {
                Object::Reference(target) => doc.get_object(*target).ok()?,
                other => other,
            };
            if !matches!(value, Object::Null) {
                return Some(value);
            }
        }
        current = dict.get(b"Parent").and_then(Object::as_reference).ok();
    }
    None
}

fn number(object: &Object) -> f64 {
    match object {
        Object::Integer(value) => *value as f64,
        Object::Real(value) => *value,
        other => panic!("not a number: {other:?}"),
    }
}

fn summarize(bytes: &[u8]) -> Vec<PageSummary> {
    let doc = Document::load_mem(bytes).expect("output reloads in lopdf");
    doc.get_pages()
        .values()
        .map(|&page| PageSummary {
            media_box: effective(&doc, page, b"MediaBox")
                .and_then(|o| o.as_array().ok())
                .map(|items| items.iter().map(number).collect()),
            rotate: effective(&doc, page, b"Rotate")
                .and_then(|o| o.as_i64().ok())
                .unwrap_or(0),
            content: doc.get_page_content(page),
        })
        .collect()
}

/// Malformed page trees on which the size analyzers' page counts differ,
/// because `pdfc-core` and lopdf interpret invalid trees differently:
/// * `cycle`: a `/Kids` entry pointing back at the root. `pdfc-core` visits
///   each node once (3 pages); lopdf counts repeated visits (13).
/// * `unexpected kid type`: a leaf typed `/Annot`. `pdfc-core` counts any
///   non-`/Pages` leaf as a page (3); lopdf skips it (2).
/// * `untyped intermediate node`: a `/Kids`-bearing node without `/Type`.
///   `pdfc-core` descends into it (3); lopdf counts it as one page (2).
///
/// Merge and rotate refuse all three in both implementations.
const KNOWN_PAGE_TREE_DIVERGENCES: [&str; 3] =
    ["cycle", "unexpected kid type", "untyped intermediate node"];

// ----- the three comparisons -----------------------------------------------------------------

fn check_size(label: &str, bytes: &[u8]) -> Outcome {
    let ours = pdfc_ops::analyze_pdf(bytes);
    let theirs = pdfc_bench::baseline::size::analyze_pdf(bytes);
    let outcome = size_outcome_ours(&ours);
    assert_eq!(
        outcome,
        size_outcome_theirs(&theirs),
        "size outcome: {label}"
    );
    if let (Ok(ours), Ok(theirs)) = (ours, theirs) {
        let theirs = pdfc_ops::SizeAnalysis {
            pages: theirs.pages,
            images: theirs.images,
            fonts: theirs.fonts,
            page_content: theirs.page_content,
            metadata: theirs.metadata,
            other_streams: theirs.other_streams,
        };
        if KNOWN_PAGE_TREE_DIVERGENCES.contains(&label) {
            // Same bytes overall; only the page set (and so which streams
            // count as page content) differs. See the constant's docs.
            let total = |a: &pdfc_ops::SizeAnalysis| {
                a.images + a.fonts + a.page_content + a.metadata + a.other_streams
            };
            assert_eq!(total(&ours), total(&theirs), "size total: {label}");
            assert_eq!(
                (ours.images, ours.fonts, ours.metadata),
                (theirs.images, theirs.fonts, theirs.metadata),
                "size: {label}"
            );
            assert_ne!(ours.pages, theirs.pages, "divergence gone? {label}");
        } else {
            assert_eq!(ours, theirs, "size analysis: {label}");
        }
    }
    outcome
}

fn check_merge(label: &str, inputs: &[&[u8]]) -> Outcome {
    let ours = pdfc_ops::merge_pdfs(inputs);
    let theirs = pdfc_bench::baseline::merge::merge_pdfs(inputs);
    let outcome = merge_outcome_ours(&ours);
    assert_eq!(
        outcome,
        merge_outcome_theirs(&theirs),
        "merge outcome: {label}"
    );
    if let (Ok(ours), Ok(theirs)) = (ours, theirs) {
        let (ours_doc, theirs_doc) = (
            Document::load_mem(&ours).unwrap(),
            Document::load_mem(&theirs).unwrap(),
        );
        assert_eq!(
            ours_doc.version, theirs_doc.version,
            "merge version: {label}"
        );
        assert_eq!(summarize(&ours), summarize(&theirs), "merge pages: {label}");
    }
    outcome
}

fn check_rotate(label: &str, bytes: &[u8], degrees: i32) -> Outcome {
    let ours = pdfc_ops::rotate_pdf_right_angle(bytes, degrees);
    let theirs = pdfc_bench::baseline::rotate::rotate_pdf_right_angle(bytes, degrees);
    let outcome = rotate_outcome_ours(&ours);
    assert_eq!(
        outcome,
        rotate_outcome_theirs(&theirs),
        "rotate outcome: {label} {degrees}"
    );
    if let (Ok(ours), Ok(theirs)) = (ours, theirs) {
        assert_eq!(
            summarize(&ours),
            summarize(&theirs),
            "rotate pages: {label} {degrees}"
        );
    }
    outcome
}

/// A deliberate divergence since merging carries document-level data and
/// takes damaged files: `pdfc-ops` merges inputs that the replaced
/// implementation refuses. Checks that the replaced implementation still
/// refuses them (alone and next to a companion), and returns our merge of
/// `bytes` alone.
fn merge_where_replaced_refuses(label: &str, bytes: &[u8]) -> Vec<u8> {
    let companion = text_pdf(2, false);
    let mut alone = Vec::new();
    for inputs in [
        vec![bytes],
        vec![bytes, &companion],
        vec![&companion, bytes, bytes],
    ] {
        assert!(
            pdfc_bench::baseline::merge::merge_pdfs(&inputs).is_err(),
            "replaced merge: {label}"
        );
        let merged = pdfc_ops::merge_pdfs(&inputs)
            .unwrap_or_else(|error| panic!("merge of {label}: {error}"));
        let pages =
            |input: &[u8]| pdfc_core::Document::load(input).map_or(0, |doc| doc.page_ids().len());
        let expected: usize = inputs.iter().map(|input| pages(input)).sum();
        assert_eq!(pages(&merged), expected, "merge pages: {label}");
        if inputs.len() == 1 {
            alone = merged;
        }
    }
    alone
}

/// Runs the size and rotate comparisons on one input.
fn check_size_and_rotate(label: &str, bytes: &[u8]) -> [Outcome; 2] {
    let size = check_size(label, bytes);
    let mut rotate = Outcome::Ok;
    for degrees in [90, -90, 180, 270, 450, 0, 45] {
        let outcome = check_rotate(label, bytes, degrees);
        if degrees == 90 {
            rotate = outcome;
        }
    }
    [size, rotate]
}

/// Runs every comparison on one input and returns the size, single-input
/// merge and rotate outcomes.
fn check_all(label: &str, bytes: &[u8]) -> [Outcome; 3] {
    let companion = text_pdf(2, false);
    let size = check_size(label, bytes);
    let merge = check_merge(label, &[bytes]);
    check_merge(label, &[bytes, &companion]);
    check_merge(label, &[&companion, bytes, bytes]);
    let mut rotate = Outcome::Ok;
    for degrees in [90, -90, 180, 270, 450, 0, 45] {
        let outcome = check_rotate(label, bytes, degrees);
        if degrees == 90 {
            rotate = outcome;
        }
    }
    [size, merge, rotate]
}

// ----- lopdf-built fixtures --------------------------------------------------------------

fn int_array(values: &[i64]) -> Object {
    Object::Array(values.iter().map(|&v| Object::Integer(v)).collect())
}

/// A three-page document with inherited attributes on a nested page tree,
/// annotations (`/P`, `/Popup`, `/AP`, `/Dest`, `/GoTo`), a TrueType font
/// with `/FontFile2`, an image `XObject`, compressed and array contents,
/// and a catalog `/Metadata` stream.
fn rich_lopdf(version: &str) -> Document {
    let mut doc = Document::with_version(version);
    let root_pages = doc.new_object_id();
    let middle = doc.new_object_id();
    let pages = [
        doc.new_object_id(),
        doc.new_object_id(),
        doc.new_object_id(),
    ];

    let font_file = doc.add_object(Stream::new(
        dictionary! { "Length1" => 300 },
        vec![0x5A; 300],
    ));
    let descriptor = doc.add_object(dictionary! {
        "Type" => "FontDescriptor", "FontName" => "TestSans", "Flags" => 32,
        "FontFile2" => font_file,
    });
    let font = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "TrueType", "BaseFont" => "TestSans",
        "FontDescriptor" => descriptor,
    });
    let image = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image", "Width" => 3, "Height" => 3,
            "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8,
        },
        (0..27).collect(),
    ));
    let resources = doc.add_object(dictionary! {
        "Font" => dictionary! { "F1" => font },
        "XObject" => dictionary! { "Im0" => image },
    });

    let text = |n: usize| format!("BT /F1 12 Tf 72 700 Td (lopdf page {n}) Tj ET").into_bytes();
    let content1 = doc.add_object(Stream::new(dictionary! {}, text(1)));
    let mut compressed = Stream::new(dictionary! {}, text(2));
    compressed.compress().unwrap();
    let content2a = doc.add_object(compressed);
    let content2b = doc.add_object(Stream::new(dictionary! {}, b" q Q".to_vec()));
    let content3 = doc.add_object(Stream::new(dictionary! {}, text(3)));

    let appearance = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => int_array(&[0, 0, 9, 9]) },
        b"0 g 0 0 9 9 re f".to_vec(),
    ));
    let text_annot = doc.new_object_id();
    let popup = doc.add_object(dictionary! {
        "Type" => "Annot", "Subtype" => "Popup", "Rect" => int_array(&[0, 0, 50, 50]),
        "Parent" => text_annot, "P" => pages[0],
    });
    doc.objects.insert(
        text_annot,
        Object::Dictionary(dictionary! {
            "Type" => "Annot", "Subtype" => "Text", "Rect" => int_array(&[0, 0, 9, 9]),
            "Contents" => Object::string_literal("note"), "P" => pages[0], "Popup" => popup,
            "AP" => dictionary! { "N" => appearance },
        }),
    );
    let link = doc.add_object(dictionary! {
        "Type" => "Annot", "Subtype" => "Link", "Rect" => int_array(&[0, 0, 5, 5]),
        "P" => pages[0], "Dest" => vec![Object::Reference(pages[2]), "Fit".into()],
    });
    let goto = doc.add_object(dictionary! {
        "Type" => "Annot", "Subtype" => "Link", "Rect" => int_array(&[5, 0, 9, 5]),
        "A" => dictionary! { "S" => "GoTo", "D" => vec![Object::Reference(pages[1]), "Fit".into()] },
    });

    doc.objects.insert(
        pages[0],
        Object::Dictionary(dictionary! {
            "Type" => "Page", "Parent" => root_pages, "Contents" => content1,
            "Annots" => vec![link.into(), goto.into(), text_annot.into(), popup.into()],
        }),
    );
    doc.objects.insert(
        pages[1],
        Object::Dictionary(dictionary! {
            "Type" => "Page", "Parent" => middle,
            "Contents" => vec![content2a.into(), content2b.into()],
        }),
    );
    doc.objects.insert(
        pages[2],
        Object::Dictionary(dictionary! {
            "Type" => "Page", "Parent" => middle, "Contents" => content3,
            "MediaBox" => int_array(&[0, 0, 200, 200]), "Rotate" => -90,
            "Resources" => Object::Null,
        }),
    );
    doc.objects.insert(
        middle,
        Object::Dictionary(dictionary! {
            "Type" => "Pages", "Parent" => root_pages,
            "Kids" => vec![pages[1].into(), pages[2].into()], "Count" => 2,
            "MediaBox" => vec![0.into(), 0.into(), 300.5.into(), 400.into()], "Rotate" => 270,
        }),
    );
    doc.objects.insert(
        root_pages,
        Object::Dictionary(dictionary! {
            "Type" => "Pages", "Kids" => vec![pages[0].into(), middle.into()], "Count" => 3,
            "MediaBox" => int_array(&[0, 0, 612, 792]), "CropBox" => int_array(&[5, 5, 607, 787]),
            "Rotate" => 90, "Resources" => resources,
        }),
    );
    let metadata = doc.add_object(Stream::new(
        dictionary! { "Type" => "Metadata", "Subtype" => "XML" },
        b"<x:xmpmeta xmlns:x='adobe:ns:meta/'/>".to_vec(),
    ));
    let catalog = doc.add_object(dictionary! {
        "Type" => "Catalog", "Pages" => root_pages, "Metadata" => metadata,
    });
    doc.trailer.set("Root", catalog);
    doc
}

fn save(doc: &mut Document, modern: bool) -> Vec<u8> {
    let mut out = Vec::new();
    if modern {
        doc.save_modern(&mut out).unwrap();
    } else {
        doc.save_to(&mut out).unwrap();
    }
    out
}

fn catalog_id(doc: &Document) -> ObjectId {
    doc.trailer.get(b"Root").unwrap().as_reference().unwrap()
}

fn root_pages_id(doc: &Document) -> ObjectId {
    doc.get_dictionary(catalog_id(doc))
        .unwrap()
        .get(b"Pages")
        .unwrap()
        .as_reference()
        .unwrap()
}

// ----- byte-level variants (same constructions as pdfc-ops' own tests) ----------------------

fn find_last(haystack: &[u8], needle: &[u8]) -> usize {
    haystack
        .windows(needle.len())
        .rposition(|w| w == needle)
        .unwrap()
}

fn read_int(bytes: &[u8], mut pos: usize) -> (u64, usize) {
    while bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    let start = pos;
    while bytes[pos].is_ascii_digit() {
        pos += 1;
    }
    (
        std::str::from_utf8(&bytes[start..pos])
            .unwrap()
            .parse()
            .unwrap(),
        pos,
    )
}

fn incremental_update(bytes: &[u8]) -> Vec<u8> {
    let prev = read_int(bytes, find_last(bytes, b"startxref") + 9).0;
    let (root, after) = read_int(bytes, find_last(bytes, b"/Root") + 5);
    let (generation, _) = read_int(bytes, after);
    let number = read_int(bytes, find_last(bytes, b"/Size") + 5).0;
    let mut out = bytes.to_vec();
    out.push(b'\n');
    let object = out.len();
    out.extend_from_slice(format!("{number} 0 obj\n<</Producer (update)>>\nendobj\n").as_bytes());
    let xref = out.len();
    out.extend_from_slice(
        format!(
            "xref\n0 1\n0000000000 65535 f \n{number} 1\n{object:010} 00000 n \ntrailer\n\
             <</Size {}/Root {root} {generation} R/Info {number} 0 R/Prev {prev}>>\nstartxref\n{xref}\n%%EOF\n",
            number + 1
        )
        .as_bytes(),
    );
    out
}

fn broken_startxref(bytes: &[u8]) -> Vec<u8> {
    let mut out = bytes[..find_last(bytes, b"startxref") + 9].to_vec();
    out.extend_from_slice(b"\n1\n%%EOF\n");
    out
}

fn dangling_entry(bytes: &[u8]) -> Vec<u8> {
    // lopdf writes cross-reference streams; re-save classically first.
    let bytes = &pdfc_core::Document::load(bytes).unwrap().save();
    let size = read_int(bytes, find_last(bytes, b"/Size") + 5).0;
    let at = find_last(bytes, b"trailer");
    let mut out = bytes[..at].to_vec();
    out.extend_from_slice(format!("{size} 1\n0000000009 00000 n \n").as_bytes());
    out.extend_from_slice(&bytes[at..]);
    out
}

fn rc4(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut s: Vec<u8> = (0..=255).collect();
    let mut j = 0_u8;
    for i in 0..256 {
        j = j.wrapping_add(s[i]).wrapping_add(key[i % key.len()]);
        s.swap(i, usize::from(j));
    }
    let (mut i, mut j) = (0_u8, 0_u8);
    data.iter()
        .map(|&byte| {
            i = i.wrapping_add(1);
            j = j.wrapping_add(s[usize::from(i)]);
            s.swap(usize::from(i), usize::from(j));
            byte ^ s[usize::from(s[usize::from(i)].wrapping_add(s[usize::from(j)]))]
        })
        .collect()
}

/// Algorithm 2 padding string (ISO 32000-1 §7.6.3.3).
const PASSWORD_PAD: [u8; 32] = [
    0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56, 0xFF, 0xFA, 0x01, 0x08,
    0x2E, 0x2E, 0x00, 0xB6, 0xD0, 0x68, 0x3E, 0x80, 0x2F, 0x0C, 0xA9, 0xFE, 0x64, 0x53, 0x69, 0x7A,
];

fn encrypt_object(object: &mut Object, key: &[u8]) {
    match object {
        Object::String(bytes, _) => *bytes = rc4(key, bytes),
        Object::Array(items) => items.iter_mut().for_each(|item| encrypt_object(item, key)),
        Object::Dictionary(dict) => dict.iter_mut().for_each(|(_, v)| encrypt_object(v, key)),
        Object::Stream(stream) => {
            stream
                .dict
                .iter_mut()
                .for_each(|(_, v)| encrypt_object(v, key));
            stream.content = rc4(key, &stream.content);
        }
        _ => {}
    }
}

/// RC4-40 (revision 2) with an empty user password, so both loaders
/// decrypt on load.
fn encrypt_empty_password(doc: &mut Document) {
    let file_id = *b"parity-fixture!!";
    let owner = [0x42_u8; 32];
    let permissions: i32 = -44;
    let mut hasher = Md5::new();
    hasher.update(PASSWORD_PAD);
    hasher.update(owner);
    hasher.update(permissions.to_le_bytes());
    hasher.update(file_id);
    let key = hasher.finalize()[..5].to_vec();
    let user = rc4(&key, &PASSWORD_PAD);
    for (&(number, generation), object) in &mut doc.objects {
        let mut hasher = Md5::new();
        hasher.update(&key);
        hasher.update(&number.to_le_bytes()[..3]);
        hasher.update(generation.to_le_bytes());
        encrypt_object(object, &hasher.finalize()[..10]);
    }
    let hex = |bytes: &[u8]| Object::String(bytes.to_vec(), StringFormat::Hexadecimal);
    doc.trailer.set(
        "Encrypt",
        dictionary! {
            "Filter" => "Standard", "V" => 1, "R" => 2, "Length" => 40,
            "O" => hex(&owner), "U" => hex(&user), "P" => i64::from(permissions),
        },
    );
    doc.trailer.set("ID", vec![hex(&file_id), hex(&file_id)]);
}

/// A standard security handler whose password nobody supplies.
fn encrypt_unknown_password(doc: &mut Document) {
    let hex = |byte: u8| Object::String(vec![byte; 32], StringFormat::Hexadecimal);
    doc.trailer.set(
        "Encrypt",
        dictionary! {
            "Filter" => "Standard", "V" => 1, "R" => 2,
            "O" => hex(0x11), "U" => hex(0x22), "P" => -4,
        },
    );
    doc.trailer.set("ID", vec![hex(0x33)]);
}

// ----- tests ------------------------------------------------------------------------------

#[test]
fn bench_fixtures_agree() {
    for (label, bytes) in [
        ("text 1p", text_pdf(1, false)),
        ("text 7p", text_pdf(7, false)),
        ("text 7p objstm", text_pdf(7, true)),
        ("text 40p", text_pdf(40, false)),
        ("text 40p objstm", text_pdf(40, true)),
        ("image 64x48", image_pdf(64, 48)),
        ("image 300x200", image_pdf(300, 200)),
    ] {
        assert_eq!(check_all(label, &bytes), [Outcome::Ok; 3], "{label}");
    }
}

#[test]
fn rich_lopdf_documents_agree() {
    for version in ["1.3", "1.5", "1.7", "2.0"] {
        for modern in [false, true] {
            let label = format!("rich {version} modern={modern}");
            let bytes = save(&mut rich_lopdf(version), modern);
            assert_eq!(check_all(&label, &bytes), [Outcome::Ok; 3], "{label}");
        }
    }
}

#[test]
fn merges_of_mixed_inputs_agree() {
    let rich = save(&mut rich_lopdf("1.4"), false);
    let rich_modern = save(&mut rich_lopdf("1.6"), true);
    let text = text_pdf(3, true);
    let image = image_pdf(40, 30);
    assert_eq!(
        check_merge("three inputs", &[&rich, &text, &image]),
        Outcome::Ok
    );
    assert_eq!(
        check_merge("four inputs", &[&image, &rich_modern, &rich, &text]),
        Outcome::Ok
    );
    assert_eq!(check_merge("empty list", &[]), Outcome::Invalid);
}

#[test]
fn page_level_rotation_quirks_agree() {
    let mut doc = rich_lopdf("1.7");
    let pages: Vec<ObjectId> = doc.get_pages().values().copied().collect();
    let indirect = doc.add_object(Object::Integer(180));
    doc.get_dictionary_mut(pages[0])
        .unwrap()
        .set("Rotate", Object::Reference(indirect));
    doc.get_dictionary_mut(pages[1])
        .unwrap()
        .set("Rotate", Object::Null);
    doc.get_dictionary_mut(pages[2]).unwrap().set("Rotate", 450);
    let bytes = save(&mut doc, false);
    assert_eq!(check_all("rotate quirks", &bytes), [Outcome::Ok; 3]);

    let mut doc = rich_lopdf("1.7");
    let pages: Vec<ObjectId> = doc.get_pages().values().copied().collect();
    doc.get_dictionary_mut(pages[0])
        .unwrap()
        .set("Rotate", 90.0);
    let bytes = save(&mut doc, false);
    check_all("real rotate", &bytes);
}

#[test]
fn structural_rejections_agree() {
    let classic = save(&mut rich_lopdf("1.7"), false);
    let mut locked = rich_lopdf("1.7");
    encrypt_unknown_password(&mut locked);
    let mut opened = rich_lopdf("1.7");
    encrypt_empty_password(&mut opened);
    let cases = [
        ("password encrypted", save(&mut locked, false)),
        ("empty-password encrypted", save(&mut opened, false)),
    ];
    for (label, bytes) in &cases {
        assert_eq!(
            check_all(label, bytes),
            [Outcome::Unsupported; 3],
            "{label}"
        );
    }
    // Damaged cross-reference data: size analysis and rotation refuse it
    // in both; merging takes the file as the loader repaired it, unless
    // the caller refuses recovered input.
    let strict = pdfc_ops::merge::MergeOptions {
        allow_recovered: false,
        ..Default::default()
    };
    for (label, bytes) in [
        ("rebuilt xref", broken_startxref(&classic)),
        ("dangling entry", dangling_entry(&classic)),
    ] {
        assert_eq!(
            check_size_and_rotate(label, &bytes),
            [Outcome::Unsupported; 2],
            "{label}"
        );
        let merged = merge_where_replaced_refuses(label, &bytes);
        assert_eq!(
            summarize(&merged),
            summarize(&pdfc_ops::merge_pdfs(&[&classic]).unwrap())
        );
        assert_eq!(
            merge_outcome_ours(&pdfc_ops::merge::merge_pdfs_with(&[&bytes], &strict)),
            Outcome::Unsupported,
            "{label}"
        );
    }
}

/// A deliberate divergence since the PDF 2.0 work: merge and rotate accept
/// a file that was saved more than once (an incremental update), which the
/// replaced implementation refuses. The update here only adds an object
/// that nothing refers to, so the result must have the pages that both
/// implementations produce for the file as it was before the update. Size
/// analysis still refuses such a file in both.
#[test]
fn incremental_updates_are_accepted_by_merge_and_rotate() {
    for modern in [false, true] {
        let plain = save(&mut rich_lopdf("1.7"), modern);
        let updated = incremental_update(&plain);
        assert_eq!(check_size("incremental", &updated), Outcome::Unsupported);

        assert!(pdfc_bench::baseline::merge::merge_pdfs(&[&updated]).is_err());
        let merged = pdfc_ops::merge_pdfs(&[&updated]).expect("merge accepts the update");
        let reference = pdfc_bench::baseline::merge::merge_pdfs(&[&plain]).unwrap();
        assert_eq!(
            summarize(&merged),
            summarize(&reference),
            "modern: {modern}"
        );

        assert!(pdfc_bench::baseline::rotate::rotate_pdf_right_angle(&updated, 90).is_err());
        let rotated =
            pdfc_ops::rotate_pdf_right_angle(&updated, 90).expect("rotate accepts the update");
        let reference = pdfc_bench::baseline::rotate::rotate_pdf_right_angle(&plain, 90).unwrap();
        assert_eq!(
            summarize(&rotated),
            summarize(&reference),
            "modern: {modern}"
        );
    }
}

/// Document-level data: the replaced implementation refuses to merge any
/// file whose catalog has one of these entries; `pdfc-ops` carries them.
/// The entries here are empty, so the pages must be those of the same
/// file without the entry.
#[test]
fn document_level_data_is_merged_where_the_replaced_implementation_refuses() {
    let reference = pdfc_ops::merge_pdfs(&[&save(&mut rich_lopdf("1.7"), false)]).unwrap();
    for key in [
        "OCProperties",
        "StructTreeRoot",
        "URI",
        "Outlines",
        "AcroForm",
        "Names",
        "Dests",
        "AF",
        "OutputIntents",
    ] {
        let mut doc = rich_lopdf("1.7");
        let catalog = catalog_id(&doc);
        doc.get_dictionary_mut(catalog)
            .unwrap()
            .set(key, dictionary! {});
        let bytes = save(&mut doc, false);
        assert_eq!(
            check_size_and_rotate(key, &bytes),
            [Outcome::Ok; 2],
            "{key}"
        );
        let merged = merge_where_replaced_refuses(key, &bytes);
        assert_eq!(summarize(&merged), summarize(&reference), "{key}");
    }
    // A file marked as tagged without a structure tree has no tags to
    // lose: it is merged as an untagged one.
    for marked in [true, false] {
        let mut doc = rich_lopdf("1.7");
        let catalog = catalog_id(&doc);
        doc.get_dictionary_mut(catalog)
            .unwrap()
            .set("MarkInfo", dictionary! { "Marked" => marked });
        let bytes = save(&mut doc, false);
        let label = format!("MarkInfo {marked}");
        if marked {
            check_size_and_rotate(&label, &bytes);
            let merged = merge_where_replaced_refuses(&label, &bytes);
            assert_eq!(summarize(&merged), summarize(&reference), "{label}");
        } else {
            check_all(&label, &bytes);
        }
    }
}

/// Named destinations: refused by the replaced implementation, copied by
/// `pdfc-ops` (and renamed where two inputs define the same name).
#[test]
fn named_destinations_are_merged_where_the_replaced_implementation_refuses() {
    let destinations: [(&str, Object); 2] = [
        ("name", Object::Name(b"Chapter".to_vec())),
        ("string", Object::string_literal("Chapter")),
    ];
    for (label, dest) in destinations {
        let mut doc = rich_lopdf("1.7");
        let first = doc.get_pages()[&1];
        let link = doc
            .get_dictionary(first)
            .unwrap()
            .get(b"Annots")
            .unwrap()
            .as_array()
            .unwrap()[0]
            .as_reference()
            .unwrap();
        doc.get_dictionary_mut(link)
            .unwrap()
            .set("Dest", dest.clone());
        let bytes = save(&mut doc, false);
        merge_where_replaced_refuses(label, &bytes);

        let mut doc = rich_lopdf("1.7");
        let goto = doc
            .get_dictionary(first)
            .unwrap()
            .get(b"Annots")
            .unwrap()
            .as_array()
            .unwrap()[1]
            .as_reference()
            .unwrap();
        doc.get_dictionary_mut(goto)
            .unwrap()
            .set("A", dictionary! { "S" => "GoTo", "D" => dest });
        let bytes = save(&mut doc, false);
        merge_where_replaced_refuses(label, &bytes);
    }
}

type Edit = fn(&mut Document);

/// Malformed page trees: both refuse to rotate them. The replaced
/// implementation refuses to merge them too; `pdfc-ops` walks them the way
/// viewers do and merges the pages it finds.
#[test]
fn malformed_page_trees_agree_on_rotation_and_merge_leniently() {
    let edits: [(&str, Edit); 8] = [
        ("count too high", |doc| {
            let root = root_pages_id(doc);
            doc.get_dictionary_mut(root).unwrap().set("Count", 4);
        }),
        ("count zero", |doc| {
            let root = root_pages_id(doc);
            doc.get_dictionary_mut(root).unwrap().set("Count", 0);
        }),
        ("count missing", |doc| {
            let root = root_pages_id(doc);
            doc.get_dictionary_mut(root).unwrap().remove(b"Count");
        }),
        ("kid not a reference", |doc| {
            let root = root_pages_id(doc);
            let kids = doc
                .get_dictionary_mut(root)
                .unwrap()
                .get_mut(b"Kids")
                .unwrap();
            kids.as_array_mut()
                .unwrap()
                .push(Object::Dictionary(dictionary! { "Type" => "Page" }));
        }),
        ("cycle", |doc| {
            let root = root_pages_id(doc);
            let kids = doc
                .get_dictionary_mut(root)
                .unwrap()
                .get_mut(b"Kids")
                .unwrap();
            kids.as_array_mut().unwrap().push(Object::Reference(root));
        }),
        ("untyped kid", |doc| {
            let first = doc.get_pages()[&1];
            doc.get_dictionary_mut(first).unwrap().remove(b"Type");
        }),
        ("untyped intermediate node", |doc| {
            let root = root_pages_id(doc);
            let middle = doc
                .get_dictionary(root)
                .unwrap()
                .get(b"Kids")
                .unwrap()
                .as_array()
                .unwrap()[1]
                .as_reference()
                .unwrap();
            doc.get_dictionary_mut(middle).unwrap().remove(b"Type");
        }),
        ("unexpected kid type", |doc| {
            let first = doc.get_pages()[&1];
            doc.get_dictionary_mut(first).unwrap().set("Type", "Annot");
        }),
    ];
    for (label, edit) in edits {
        let mut doc = rich_lopdf("1.7");
        edit(&mut doc);
        let bytes = save(&mut doc, false);
        let [_, rotate] = check_size_and_rotate(label, &bytes);
        assert_ne!(rotate, Outcome::Ok, "{label}");
        merge_where_replaced_refuses(label, &bytes);
    }
}

#[test]
fn invalid_bytes_agree() {
    for (label, bytes) in [
        ("empty", Vec::new()),
        ("garbage", b"this is not a PDF at all".to_vec()),
        ("header only", b"%PDF-1.7\n".to_vec()),
    ] {
        assert_eq!(check_all(label, &bytes), [Outcome::Invalid; 3], "{label}");
    }
}

/// Known divergence: a file cut in half has no cross-reference data left.
/// `pdfc-core` rebuilds it by scanning, so size analysis and rotation in
/// `pdfc-ops` refuse it as "repaired cross-reference data" (status 2),
/// while lopdf cannot load it at all (status 1). Merging accepts repaired
/// files, but finds no catalog in what is left and calls the file invalid,
/// as lopdf does. All fail, and a caller falls back on either status.
#[test]
fn truncated_files_fail_in_both_with_different_categories() {
    let classic = save(&mut rich_lopdf("1.7"), false);
    for cut in [2, 3, 4] {
        let bytes = &classic[..classic.len() * (cut - 1) / cut];
        assert!(
            pdfc_core::Document::load(bytes)
                .unwrap()
                .xref_recovery
                .is_some()
        );
        assert!(Document::load_mem(bytes).is_err());
        assert_eq!(
            size_outcome_ours(&pdfc_ops::analyze_pdf(bytes)),
            Outcome::Unsupported
        );
        assert_eq!(
            size_outcome_theirs(&pdfc_bench::baseline::size::analyze_pdf(bytes)),
            Outcome::Invalid
        );
        // Merging takes recovered files, but the cut removed the catalog.
        assert_eq!(
            merge_outcome_ours(&pdfc_ops::merge_pdfs(&[bytes])),
            Outcome::Invalid
        );
        assert_eq!(
            merge_outcome_theirs(&pdfc_bench::baseline::merge::merge_pdfs(&[bytes])),
            Outcome::Invalid
        );
        assert_eq!(
            rotate_outcome_ours(&pdfc_ops::rotate_pdf_right_angle(bytes, 90)),
            Outcome::Unsupported
        );
        assert_eq!(
            rotate_outcome_theirs(&pdfc_bench::baseline::rotate::rotate_pdf_right_angle(
                bytes, 90
            )),
            Outcome::Invalid
        );
    }
}

#[test]
fn a_missing_catalog_agrees() {
    let mut doc = Document::with_version("1.7");
    doc.add_object(Stream::new(dictionary! {}, vec![1; 9]));
    doc.add_object(Dictionary::new());
    let bytes = save(&mut doc, false);
    check_all("no catalog", &bytes);
}

#[cfg(feature = "industry-refs")]
#[test]
fn load_merge_rotate_and_size_match_qpdf() {
    use pdfc_bench::{image_pdf, qpdf_ref, text_pdf};
    for (name, pdf) in [
        ("text-10p", text_pdf(10, false)),
        ("text-10p-objstm", text_pdf(10, true)),
        ("image-64x64", image_pdf(64, 64)),
    ] {
        let ours_doc = pdfc_core::Document::load(&pdf).unwrap();
        let qpdf_doc = qpdf_ref::load(&pdf).unwrap();
        assert_eq!(
            ours_doc.page_ids().len(),
            qpdf_doc.get_num_pages().unwrap() as usize,
            "{name}: qpdf load page count"
        );

        let ours_size = pdfc_ops::analyze_pdf(&pdf).unwrap();
        let qpdf_size = qpdf_ref::analyze_size(&pdf).unwrap();
        assert_eq!(
            ours_size.images, qpdf_size.image_bytes,
            "{name}: qpdf size image bytes"
        );

        let inputs = [pdf.as_slice(), pdf.as_slice()];
        let ours_merged = pdfc_ops::merge_pdfs(&inputs).unwrap();
        let qpdf_merged = qpdf_ref::merge_pdfs(&inputs).unwrap();
        assert_eq!(
            pdfc_core::Document::load(&ours_merged)
                .unwrap()
                .page_ids()
                .len(),
            pdfc_core::Document::load(&qpdf_merged)
                .unwrap()
                .page_ids()
                .len(),
            "{name}: qpdf merge page count"
        );

        let ours_rot = pdfc_ops::rotate_pdf_right_angle(&pdf, 90).unwrap();
        let qpdf_rot = qpdf_ref::rotate_pdf(&pdf, 90).unwrap();
        let ours_rot_doc = Document::load_mem(&ours_rot).unwrap();
        let qpdf_rot_doc = Document::load_mem(&qpdf_rot).unwrap();
        assert_eq!(
            ours_rot_doc.get_pages().len(),
            qpdf_rot_doc.get_pages().len(),
            "{name}: qpdf rotate page count"
        );
        for (&pno, &oid) in &ours_rot_doc.get_pages() {
            let a_rot = ours_rot_doc
                .get_dictionary(oid)
                .unwrap()
                .get(b"Rotate")
                .and_then(Object::as_i64)
                .unwrap_or(0);
            let qid = qpdf_rot_doc.get_pages()[&pno];
            let b_rot = qpdf_rot_doc
                .get_dictionary(qid)
                .unwrap()
                .get(b"Rotate")
                .and_then(Object::as_i64)
                .unwrap_or(0);
            assert_eq!(a_rot, b_rot, "{name}: page {pno} rotate");
        }
    }
}
