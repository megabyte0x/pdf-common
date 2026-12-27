//! Parity of `pdfc-ops` page editing with the lopdf-based versions in
//! `pdfc_bench::baseline::editing`.
//!
//! Split, extract and delete outputs are reloaded with lopdf and must have
//! the same pages, in the same order, with the same effective `/MediaBox`,
//! decoded content and fonts, every reference resolving. Encrypted output
//! must open in lopdf (and in `qpdf`, when installed) with the user and the
//! owner password and report the permissions that were set. Stamped and
//! imposed outputs must parse, keep every original page's content and, for
//! imposition, place the same pages on the same sheets.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    missing_docs,
    clippy::too_many_lines
)]

use std::process::Command;

use lopdf::content::Content;
use lopdf::{Document, LoadOptions, Object, ObjectId};
use pdfc_bench::baseline::editing as theirs;
use pdfc_bench::text_pdf;
use pdfc_core::{EncryptionAlgorithm, EncryptionSettings, Permissions};
use pdfc_ops::impose::{NupOptions, n_up};
use pdfc_ops::pages::{delete_pages, edit_bytes};
use pdfc_ops::stamp::{Anchor, TextStamp, stamp_text};
use pdfc_ops::subset::{PageSubsetter, split_single_pages};

const PAGES: usize = 12;

// ----- reading outputs with lopdf -------------------------------------------------------

#[derive(Debug, PartialEq)]
struct PageSummary {
    media_box: Vec<f64>,
    content: Vec<u8>,
    fonts: Vec<Vec<u8>>,
}

fn inherited(doc: &Document, page: ObjectId, key: &[u8]) -> Option<Object> {
    let mut current = page;
    for _ in 0..64 {
        let dict = doc.get_dictionary(current).ok()?;
        if let Ok(value) = dict.get(key) {
            return Some(value.clone());
        }
        current = dict.get(b"Parent").and_then(Object::as_reference).ok()?;
    }
    None
}

fn numbers(doc: &Document, object: &Object) -> Vec<f64> {
    let object = match object {
        Object::Reference(id) => doc.get_object(*id).unwrap(),
        other => other,
    };
    object
        .as_array()
        .unwrap()
        .iter()
        .map(|n| f64::from(n.as_float().unwrap()))
        .collect()
}

fn summarize_doc(doc: &Document) -> Vec<PageSummary> {
    doc.get_pages()
        .into_values()
        .map(|page| {
            let media_box = numbers(doc, &inherited(doc, page, b"MediaBox").unwrap());
            let mut fonts: Vec<Vec<u8>> = doc
                .get_page_fonts(page)
                .unwrap()
                .values()
                .map(|font| font.get(b"BaseFont").unwrap().as_name().unwrap().to_vec())
                .collect();
            fonts.sort();
            PageSummary {
                media_box,
                content: doc.get_page_content(page),
                fonts,
            }
        })
        .collect()
}

fn summarize(bytes: &[u8]) -> Vec<PageSummary> {
    let doc = Document::load_mem(bytes).unwrap();
    assert_references_resolve(&doc);
    summarize_doc(&doc)
}

/// Every reference in the document points at an object it holds.
fn assert_references_resolve(doc: &Document) {
    let mut pending: Vec<&Object> = doc.objects.values().collect();
    pending.extend(doc.trailer.iter().map(|(_, v)| v));
    while let Some(node) = pending.pop() {
        match node {
            Object::Reference(id) => assert!(doc.objects.contains_key(id), "dangling {id:?}"),
            Object::Array(items) => pending.extend(items),
            Object::Dictionary(dict) => pending.extend(dict.iter().map(|(_, v)| v)),
            Object::Stream(stream) => pending.extend(stream.dict.iter().map(|(_, v)| v)),
            _ => {}
        }
    }
}

/// Objects other than cross-reference and object streams.
fn object_count(bytes: &[u8]) -> usize {
    let doc = Document::load_mem(bytes).unwrap();
    doc.objects
        .values()
        .filter(|object| {
            !matches!(object, Object::Stream(s)
                if s.dict.has_type(b"XRef") || s.dict.has_type(b"ObjStm"))
        })
        .count()
}

fn inputs() -> [(&'static str, Vec<u8>); 2] {
    [
        ("classic", text_pdf(PAGES, false)),
        ("modern", text_pdf(PAGES, true)),
    ]
}

// ----- split, extract, delete -----------------------------------------------------------

#[test]
fn split_extract_and_delete_match_lopdf() {
    for (label, input) in inputs() {
        let original = summarize(&input);

        let ours = split_single_pages(&input).unwrap();
        let reference = theirs::split_single_pages(&input).unwrap();
        assert_eq!(ours.len(), reference.len(), "{label}: split count");
        for (index, (a, b)) in ours.iter().zip(&reference).enumerate() {
            let summary = summarize(a);
            assert_eq!(summary, summarize(b), "{label}: split page {index}");
            assert_eq!(
                summary,
                original[index..=index],
                "{label}: split page {index}"
            );
            assert_eq!(object_count(a), object_count(b), "{label}: split {index}");
        }

        let chosen: Vec<usize> = (0..PAGES).step_by(4).collect();
        let numbers: Vec<u32> = chosen.iter().map(|&i| i as u32 + 1).collect();
        let ours = PageSubsetter::new(&input)
            .unwrap()
            .extract(&chosen)
            .unwrap();
        let reference = theirs::extract_pages(&input, &numbers).unwrap();
        assert_eq!(summarize(&ours), summarize(&reference), "{label}: extract");
        assert_eq!(summarize(&ours).len(), chosen.len());
        assert_eq!(object_count(&ours), object_count(&reference), "{label}");

        let doomed: Vec<usize> = (1..PAGES).step_by(2).collect();
        let numbers: Vec<u32> = doomed.iter().map(|&i| i as u32 + 1).collect();
        let ours = edit_bytes(&input, |doc| delete_pages(doc, &doomed)).unwrap();
        let reference = theirs::delete_pages(&input, &numbers).unwrap();
        let summary = summarize(&ours);
        assert_eq!(summary, summarize(&reference), "{label}: delete");
        let kept: Vec<&PageSummary> = original.iter().step_by(2).collect();
        assert_eq!(summary.iter().collect::<Vec<_>>(), kept, "{label}: delete");
        assert_eq!(object_count(&ours), object_count(&reference), "{label}");
    }
}

// ----- encryption -----------------------------------------------------------------------

fn load_with(bytes: &[u8], password: &str) -> lopdf::Result<Document> {
    Document::load_mem_with_options(bytes, LoadOptions::with_password(password))
}

/// `/P` of the `/Encrypt` dictionary as written (it is never encrypted).
fn permission_bits(bytes: &[u8]) -> i64 {
    let doc = pdfc_core::Document::load(bytes).unwrap();
    let id = doc.trailer.get(b"Encrypt").unwrap().as_reference().unwrap();
    doc.get_dictionary(id)
        .unwrap()
        .get(b"P")
        .unwrap()
        .as_i64()
        .unwrap()
}

fn qpdf(args: &[&str], file: &std::path::Path) -> Option<(bool, String)> {
    let output = Command::new("qpdf").args(args).arg(file).output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned()
        + &String::from_utf8_lossy(&output.stderr);
    Some((output.status.success(), text))
}

#[test]
fn encrypted_output_opens_in_lopdf_and_qpdf() {
    let input = text_pdf(PAGES, false);
    let original = summarize(&input);
    let permissions = Permissions {
        copy: false,
        modify: false,
        ..Permissions::ALL
    };
    let algorithms = [
        EncryptionAlgorithm::Rc4_40,
        EncryptionAlgorithm::Rc4_128,
        EncryptionAlgorithm::Aes128,
        EncryptionAlgorithm::Aes256,
    ];
    let directory =
        std::env::temp_dir().join(format!("pdfc-editing-parity-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    for algorithm in algorithms {
        let settings = EncryptionSettings {
            algorithm,
            permissions,
            ..EncryptionSettings::aes256(b"user", b"owner")
        };
        let bytes = pdfc_ops::doc::open(&input)
            .unwrap()
            .save_encrypted(&settings)
            .unwrap();
        for password in ["user", "owner"] {
            let doc = load_with(&bytes, password).unwrap();
            assert_eq!(summarize_doc(&doc), original, "{algorithm:?} {password}");
        }
        assert!(
            load_with(&bytes, "wrong").is_err()
                || load_with(&bytes, "wrong").unwrap().is_encrypted(),
            "{algorithm:?}: a wrong password must not decrypt"
        );
        let p = permission_bits(&bytes);
        assert_eq!(p & (1 << 2), 1 << 2, "{algorithm:?}: print allowed");
        assert_eq!(p & (1 << 3), 0, "{algorithm:?}: modify denied");
        assert_eq!(p & (1 << 4), 0, "{algorithm:?}: copy denied");

        let file = directory.join(format!("{algorithm:?}.pdf"));
        std::fs::write(&file, &bytes).unwrap();
        let Some((ok, text)) = qpdf(&["--check", "--password=user"], &file) else {
            continue; // qpdf is not installed
        };
        assert!(ok, "{algorithm:?}: qpdf --check failed:\n{text}");
        let (ok, text) = qpdf(&["--show-encryption", "--password=owner"], &file).unwrap();
        assert!(ok, "{text}");
        assert!(
            text.contains("extract for any purpose: not allowed"),
            "{text}"
        );
        assert!(text.contains("print high resolution: allowed"), "{text}");
        let (ok, _) = qpdf(&["--check", "--password=wrong"], &file).unwrap();
        assert!(!ok, "{algorithm:?}: qpdf accepted a wrong password");
    }

    // lopdf's AES-256 output opens with our reader, and both carry the
    // same permission bits.
    let reference = theirs::encrypt_aes256(&input, "user", "owner", &[7; 32]).unwrap();
    let doc = pdfc_ops::doc::open_with_password(&reference, b"owner").unwrap();
    assert_eq!(doc.page_ids().len(), PAGES);
    let ours = pdfc_ops::doc::open(&input)
        .unwrap()
        .save_encrypted(&EncryptionSettings {
            permissions: Permissions {
                copy: false,
                ..Permissions::ALL
            },
            ..EncryptionSettings::aes256(b"user", b"owner")
        })
        .unwrap();
    assert_eq!(permission_bits(&ours), permission_bits(&reference));
    std::fs::remove_dir_all(&directory).ok();
}

// ----- stamps ---------------------------------------------------------------------------

#[test]
fn stamped_output_parses_and_keeps_pages() {
    let input = text_pdf(PAGES, true);
    let original = summarize(&input);
    let mut stamp = TextStamp::new("CONFIDENTIAL");
    stamp.size_pt = 24.0;
    stamp.placement.anchor = Anchor::BottomLeft;
    stamp.placement.offset_pt = (72.0, 72.0);
    let ours = edit_bytes(&input, |doc| stamp_text(doc, None, &stamp)).unwrap();
    let reference = theirs::stamp_text(&input, "CONFIDENTIAL", 72.0, 72.0).unwrap();

    for (label, bytes) in [("ours", &ours), ("lopdf", &reference)] {
        let doc = Document::load_mem(bytes).unwrap();
        assert_references_resolve(&doc);
        assert!(pdfc_core::Document::load(bytes).is_ok(), "{label}");
        let summary = summarize_doc(&doc);
        assert_eq!(summary.len(), original.len(), "{label}");
        for (page, (stamped, before)) in summary.iter().zip(&original).enumerate() {
            assert_eq!(stamped.media_box, before.media_box, "{label} page {page}");
            assert!(
                contains(&stamped.content, &before.content),
                "{label} page {page}: original content lost"
            );
            assert!(stamped.fonts.contains(&b"Helvetica".to_vec()), "{label}");
            Content::decode(&stamped.content).unwrap();
        }
        let text = doc.extract_text(&[1, PAGES as u32]).unwrap();
        assert_eq!(text.matches("CONFIDENTIAL").count(), 2, "{label}: {text}");
    }
}

fn trim_newline(bytes: &[u8]) -> &[u8] {
    bytes.strip_suffix(b"\n").unwrap_or(bytes)
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    needle.is_empty() || haystack.windows(needle.len()).any(|w| w == needle)
}

// ----- n-up -----------------------------------------------------------------------------

/// For each sheet, the decoded content of each form it draws, in order.
fn sheets(bytes: &[u8]) -> Vec<Vec<Vec<u8>>> {
    let doc = Document::load_mem(bytes).unwrap();
    assert_references_resolve(&doc);
    doc.get_pages()
        .into_values()
        .map(|sheet| {
            let content = Content::decode(&doc.get_page_content(sheet)).unwrap();
            let (resources, _) = doc.get_page_resources(sheet).unwrap();
            let resources = resources.cloned().unwrap_or_else(|| {
                let id = inherited(&doc, sheet, b"Resources")
                    .unwrap()
                    .as_reference()
                    .unwrap();
                doc.get_dictionary(id).unwrap().clone()
            });
            let xobjects = match resources.get(b"XObject").unwrap() {
                Object::Reference(id) => doc.get_dictionary(*id).unwrap().clone(),
                Object::Dictionary(dict) => dict.clone(),
                _ => panic!("bad /XObject"),
            };
            content
                .operations
                .iter()
                .filter(|op| op.operator == "Do")
                .map(|op| {
                    let name = op.operands[0].as_name().unwrap();
                    let id = xobjects.get(name).unwrap().as_reference().unwrap();
                    let form = doc.get_object(id).unwrap().as_stream().unwrap();
                    assert_eq!(
                        form.dict.get(b"Subtype").unwrap().as_name().unwrap(),
                        b"Form"
                    );
                    form.decompressed_content()
                        .unwrap_or_else(|_| form.content.clone())
                })
                .collect()
        })
        .collect()
}

#[test]
fn four_up_places_the_same_pages_as_lopdf() {
    for (label, input) in inputs() {
        let original = summarize(&input);
        let ours = edit_bytes(&input, |doc| n_up(doc, &NupOptions::per_sheet(4))).unwrap();
        let reference = theirs::n_up_4(&input).unwrap();
        let ours = sheets(&ours);
        assert_eq!(ours, sheets(&reference), "{label}");
        assert_eq!(ours.len(), PAGES.div_ceil(4), "{label}");
        for (index, form) in ours.iter().flatten().enumerate() {
            // lopdf ends each page's content with a newline of its own.
            let page = &original[index].content;
            assert!(
                trim_newline(form) == trim_newline(page),
                "{label}: page {index} differs on its sheet"
            );
        }
    }
}

#[cfg(feature = "industry-refs")]
#[test]
fn split_extract_delete_and_encrypt_match_qpdf() {
    use pdfc_bench::qpdf_ref;
    for (label, input) in inputs() {
        // Split
        let ours_split = split_single_pages(&input).unwrap();
        let qpdf_split = qpdf_ref::split_single_pages(&input).unwrap();
        assert_eq!(
            ours_split.len(),
            qpdf_split.len(),
            "{label}: qpdf split len"
        );
        for (i, (a, b)) in ours_split.iter().zip(&qpdf_split).enumerate() {
            assert_eq!(summarize(a), summarize(b), "{label}: qpdf split page {i}");
        }

        // Extract
        let chosen: Vec<usize> = (0..PAGES).step_by(4).collect();
        let ours_ext = PageSubsetter::new(&input)
            .unwrap()
            .extract(&chosen)
            .unwrap();
        let qpdf_ext = qpdf_ref::extract_pages(&input, &chosen).unwrap();
        assert_eq!(
            summarize(&ours_ext),
            summarize(&qpdf_ext),
            "{label}: qpdf extract"
        );

        // Delete
        let to_del: Vec<usize> = (1..PAGES).step_by(2).collect();
        let ours_del = edit_bytes(&input, |doc| delete_pages(doc, &to_del)).unwrap();
        let qpdf_del = qpdf_ref::delete_pages(&input, &to_del).unwrap();
        assert_eq!(
            summarize(&ours_del),
            summarize(&qpdf_del),
            "{label}: qpdf delete"
        );

        // Encrypt AES-256: both outputs decrypt with qpdf and match page counts.
        let settings = EncryptionSettings {
            permissions: Permissions {
                copy: false,
                ..Permissions::ALL
            },
            ..EncryptionSettings::aes256(b"user", b"owner")
        };
        let ours_enc = pdfc_ops::doc::open(&input)
            .unwrap()
            .save_encrypted(&settings)
            .unwrap();
        let qpdf_enc = qpdf_ref::encrypt_aes256(&input, "user", "owner").unwrap();
        let ours_opened = qpdf::QPdf::read_from_memory_encrypted(&ours_enc, "user").unwrap();
        let qpdf_opened = qpdf::QPdf::read_from_memory_encrypted(&qpdf_enc, "user").unwrap();
        assert!(ours_opened.is_encrypted(), "{label}: ours encrypted");
        assert!(qpdf_opened.is_encrypted(), "{label}: qpdf encrypted");
        assert_eq!(
            ours_opened.get_num_pages().unwrap(),
            qpdf_opened.get_num_pages().unwrap(),
            "{label}: encrypted page count"
        );
    }
}
