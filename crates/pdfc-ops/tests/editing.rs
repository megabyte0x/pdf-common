//! Page and document editing through saved bytes: every result is saved,
//! reloaded and checked.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::{flat_pdf, load, page_contents, rich_pdf};
use pdfc_core::{Document, EncryptionAlgorithm, EncryptionSettings, Permissions};
use pdfc_ops::attach::{
    AttachmentOptions, add_attachment, extract_attachment, list_attachments, remove_attachment,
};
use pdfc_ops::boxes::{PageBox, page_box, page_size, scale_to_fit};
use pdfc_ops::doc::{open, open_with_password, save};
use pdfc_ops::geom::{Rect, paper};
use pdfc_ops::impose::{NupOptions, booklet, n_up};
use pdfc_ops::inventory::{AnnotationFilter, list_fonts, remove_annotations};
use pdfc_ops::labels::{LabelStyle, PageLabelRange, page_labels, write_page_labels};
use pdfc_ops::metadata::{read_info, read_xmp, set_info, set_xmp, xmp_from_info};
use pdfc_ops::outline::{Bookmark, add_bookmark, read_bookmarks, write_bookmarks};
use pdfc_ops::pages::{
    delete_pages, duplicate_pages, edit_bytes, insert_blank_pages, page_count, reverse_pages,
    select_range,
};
use pdfc_ops::redact::{RedactOptions, redact_page};
use pdfc_ops::stamp::{Anchor, PageStamp, TextStamp, add_page_numbers, stamp_page, stamp_text};
use pdfc_ops::subset::{
    extract_range, split_by_bookmarks, split_by_ranges, split_every, split_single_pages,
};

fn texts(bytes: &[u8]) -> Vec<String> {
    page_contents(bytes)
}

fn page_tag(content: &str) -> usize {
    let start = content.find("page ").expect("page tag") + 5;
    content[start..].split(')').next().unwrap().parse().unwrap()
}

#[test]
fn select_reverse_delete_duplicate_blank() {
    let input = flat_pdf("t", "1.7", 6);
    let out = edit_bytes(&input, |doc| select_range(doc, "even,1")).unwrap();
    assert_eq!(
        texts(&out).iter().map(|t| page_tag(t)).collect::<Vec<_>>(),
        [2, 4, 6, 1]
    );
    let out = edit_bytes(&input, reverse_pages).unwrap();
    assert_eq!(page_tag(&texts(&out)[0]), 6);
    let out = edit_bytes(&input, |doc| delete_pages(doc, &[0, 2, 4])).unwrap();
    assert_eq!(
        texts(&out).iter().map(|t| page_tag(t)).collect::<Vec<_>>(),
        [2, 4, 6]
    );
    let out = edit_bytes(&input, |doc| duplicate_pages(doc, &[1], 2)).unwrap();
    assert_eq!(load(&out).page_ids().len(), 8);
    let out = edit_bytes(&input, |doc| {
        insert_blank_pages(doc, 3, 2, Some(Rect::from_size(0.0, 0.0, 100.0, 200.0)))
    })
    .unwrap();
    let doc = open(&out).unwrap();
    assert_eq!(page_count(&doc), 8);
    assert_eq!(page_size(&doc, 3).unwrap(), (100.0, 200.0));
    assert!(edit_bytes(&input, |doc| delete_pages(doc, &[0, 1, 2, 3, 4, 5])).is_err());
}

#[test]
fn inherited_attributes_survive_reordering() {
    let rich = rich_pdf("r", "1.7", false);
    let out = edit_bytes(&rich.bytes, reverse_pages).unwrap();
    let doc = open(&out).unwrap();
    assert_eq!(page_count(&doc), 3);
    // The rich fixture's pages inherit boxes and rotations from two levels.
    let sizes: Vec<_> = (0..3)
        .map(|i| page_box(&doc, i, PageBox::Media).unwrap())
        .collect();
    let original = open(&rich.bytes).unwrap();
    let expected: Vec<_> = (0..3)
        .rev()
        .map(|i| page_box(&original, i, PageBox::Media).unwrap())
        .collect();
    assert_eq!(sizes, expected);
}

#[test]
fn new_pages_do_not_inherit_from_the_root() {
    let input = flat_pdf("i", "1.7", 2);
    let mut doc = open(&input).unwrap();
    let root = doc
        .catalog()
        .unwrap()
        .get(b"Pages")
        .unwrap()
        .as_reference()
        .unwrap();
    let root_dict = doc.get_dictionary_mut(root).unwrap();
    root_dict.set("Rotate", 90);
    root_dict.set("CropBox", Rect::from_size(0.0, 0.0, 50.0, 50.0).to_object());
    insert_blank_pages(
        &mut doc,
        1,
        1,
        Some(Rect::from_size(0.0, 0.0, 100.0, 200.0)),
    )
    .unwrap();
    let bytes = save(&doc);
    let doc = open(&bytes).unwrap();
    assert_eq!(page_count(&doc), 3);
    let blank = page_box(&doc, 1, PageBox::Crop).unwrap();
    assert_eq!(blank, Rect::from_size(0.0, 0.0, 100.0, 200.0));
    let rotations: Vec<i64> = doc
        .page_ids()
        .iter()
        .map(|&id| {
            let mut current = id;
            loop {
                let dict = doc.get_dictionary(current).unwrap();
                if let Ok(rotate) = dict.get(b"Rotate") {
                    break rotate.as_i64().unwrap();
                }
                match dict.get(b"Parent") {
                    Ok(parent) => current = parent.as_reference().unwrap(),
                    Err(_) => break 0,
                }
            }
        })
        .collect();
    assert_eq!(rotations, [90, 0, 90]);
    assert!((page_box(&doc, 0, PageBox::Crop).unwrap().width() - 50.0).abs() < 1e-9);
}

#[test]
fn splitting() {
    let input = flat_pdf("s", "1.7", 7);
    let singles = split_single_pages(&input).unwrap();
    assert_eq!(singles.len(), 7);
    assert_eq!(page_tag(&texts(&singles[6])[0]), 7);
    let chunks = split_every(&input, 3).unwrap();
    assert_eq!(
        chunks
            .iter()
            .map(|c| load(c).page_ids().len())
            .collect::<Vec<_>>(),
        [3, 3, 1]
    );
    let ranged = split_by_ranges(&input, &["1-2", "end"]).unwrap();
    assert_eq!(page_tag(&texts(&ranged[1])[0]), 7);
    let extracted = extract_range(&input, "2,2,5").unwrap();
    assert_eq!(
        texts(&extracted)
            .iter()
            .map(|t| page_tag(t))
            .collect::<Vec<_>>(),
        [2, 2, 5]
    );
    assert!(split_every(&input, 0).is_err());
}

#[test]
fn bookmarks_round_trip_and_drive_splits() {
    let input = flat_pdf("b", "1.7", 6);
    let mut doc = open(&input).unwrap();
    let mut chapter = Bookmark::new("Chapter 1", 0);
    chapter.children.push(Bookmark::new("Section 1.1", 1));
    write_bookmarks(&mut doc, &[chapter, Bookmark::new("Chapter 2", 3)]).unwrap();
    add_bookmark(&mut doc, &[], Bookmark::new("Ünïcode", 5)).unwrap();
    let bytes = save(&doc);
    let read = read_bookmarks(&open(&bytes).unwrap()).unwrap();
    assert_eq!(read.len(), 3);
    assert_eq!(read[0].children[0].title, "Section 1.1");
    assert_eq!(read[2].title, "Ünïcode");
    assert_eq!(read[1].page, Some(3));
    let parts = split_by_bookmarks(&bytes, 0).unwrap();
    let names: Vec<_> = parts.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["Chapter 1", "Chapter 2", "Ünïcode"]);
    let counts: Vec<_> = parts
        .iter()
        .map(|(_, b)| load(b).page_ids().len())
        .collect();
    assert_eq!(counts, [3, 2, 1]);
}

#[test]
fn labels_attachments_metadata() {
    let input = flat_pdf("m", "1.7", 5);
    let mut doc = open(&input).unwrap();
    let mut roman = PageLabelRange::decimal(0);
    roman.style = LabelStyle::RomanLower;
    let mut body = PageLabelRange::decimal(2);
    body.prefix = "A-".into();
    write_page_labels(&mut doc, &[roman, body]).unwrap();
    add_attachment(
        &mut doc,
        "notes.txt",
        b"hello attachment",
        &AttachmentOptions::default(),
    )
    .unwrap();
    add_attachment(
        &mut doc,
        "data.bin",
        &[7; 5000],
        &AttachmentOptions {
            mime_type: Some("application/octet-stream".into()),
            description: None,
        },
    )
    .unwrap();
    set_info(&mut doc, "Title", Some("Résumé"));
    set_info(&mut doc, "Author", Some("A & B"));
    let xmp = xmp_from_info(&doc);
    set_xmp(&mut doc, &xmp).unwrap();
    let bytes = save(&doc);

    let mut doc = open(&bytes).unwrap();
    assert_eq!(page_labels(&doc), ["i", "ii", "A-1", "A-2", "A-3"]);
    let names: Vec<_> = list_attachments(&doc).into_iter().map(|a| a.name).collect();
    assert_eq!(names, ["data.bin", "notes.txt"]);
    assert_eq!(extract_attachment(&doc, "data.bin").unwrap(), vec![7; 5000]);
    assert!(remove_attachment(&mut doc, "notes.txt").unwrap());
    assert!(!remove_attachment(&mut doc, "notes.txt").unwrap());
    assert_eq!(read_info(&doc)["Title"], "Résumé");
    let xmp = String::from_utf8(read_xmp(&doc).unwrap()).unwrap();
    assert!(xmp.contains("A &amp; B"), "{xmp}");
    assert_eq!(list_attachments(&open(&save(&doc)).unwrap()).len(), 1);
}

#[test]
fn protected_input_requires_explicit_open_for_editing() {
    let input = flat_pdf("protected", "1.7", 2);
    let mut settings = EncryptionSettings::aes256(b"", b"owner");
    settings.permissions = Permissions::NONE;
    let bytes = open(&input).unwrap().save_encrypted(&settings).unwrap();
    let opened = Document::load(&bytes).unwrap();
    assert!(opened.was_encrypted() && !opened.is_encrypted());

    assert!(matches!(
        edit_bytes(&bytes, |_| Ok(())),
        Err(pdfc_ops::OpsError::Unsupported(_))
    ));
    assert!(matches!(
        split_single_pages(&bytes),
        Err(pdfc_ops::OpsError::Unsupported(_))
    ));

    let explicit = open_with_password(&bytes, b"owner").unwrap();
    let subset = pdfc_ops::subset::PageSubsetter::from_document(explicit).unwrap();
    assert_eq!(subset.page_count(), 2);
}

#[test]
fn encryption_through_ops() {
    let input = flat_pdf("e", "1.7", 2);
    let doc = open(&input).unwrap();
    for algorithm in [
        EncryptionAlgorithm::Rc4_40,
        EncryptionAlgorithm::Rc4_128,
        EncryptionAlgorithm::Aes128,
        EncryptionAlgorithm::Aes256,
    ] {
        let settings = EncryptionSettings {
            algorithm,
            user_password: b"user".to_vec(),
            owner_password: b"owner".to_vec(),
            permissions: Permissions {
                copy: false,
                ..Permissions::ALL
            },
            encrypt_metadata: true,
            seed: None,
            integrity_check: false,
        };
        let bytes = doc.save_encrypted(&settings).unwrap();
        assert!(open(&bytes).is_err(), "{algorithm:?}");
        assert!(open_with_password(&bytes, b"nope").is_err());
        for password in [b"user".as_slice(), b"owner"] {
            let opened = open_with_password(&bytes, password).unwrap();
            assert_eq!(texts(&save(&opened)), texts(&input), "{algorithm:?}");
        }
    }
}

#[test]
fn imposition_and_scaling() {
    let input = flat_pdf("n", "1.7", 9);
    let out = edit_bytes(&input, |doc| n_up(doc, &NupOptions::per_sheet(4))).unwrap();
    let doc = open(&out).unwrap();
    assert_eq!(page_count(&doc), 3);
    assert_eq!(page_size(&doc, 0).unwrap(), (612.0, 792.0));
    let out = edit_bytes(&input, |doc| n_up(doc, &NupOptions::per_sheet(9))).unwrap();
    assert_eq!(load(&out).page_ids().len(), 1);
    let out = edit_bytes(&input, |doc| booklet(doc, Some(paper::A4))).unwrap();
    let doc = open(&out).unwrap();
    assert_eq!(page_count(&doc), 6);
    let out = edit_bytes(&input, |doc| {
        scale_to_fit(doc, None, paper::A4.0, paper::A4.1)
    })
    .unwrap();
    let doc = open(&out).unwrap();
    assert_eq!(page_size(&doc, 8).unwrap(), paper::A4);
    assert_eq!(page_tag(&texts(&out)[8]), 9);
}

#[test]
fn stamps_parse_and_render_text() {
    let input = flat_pdf("p", "1.7", 3);
    let out = edit_bytes(&input, |doc| {
        add_page_numbers(doc, None, "{page} of {total}")?;
        let mut stamp = TextStamp::new("CONFIDENTIAL\nline two");
        stamp.placement.anchor = Anchor::Diagonal;
        stamp.placement.opacity = 0.3;
        stamp.size_pt = 48.0;
        stamp.color_rgb = [1.0, 0.0, 0.0];
        stamp_text(doc, Some(&[0, 2]), &stamp)
    })
    .unwrap();
    let doc = load(&out);
    let contents = texts(&out);
    assert!(contents[1].contains("<32206F662033>"), "{}", contents[1]); // "2 of 3"
    assert!(contents[2].contains("/GSs1 gs"));
    assert!(!contents[1].contains("/GSs1 gs"));
    for content in &contents {
        pdfc_core::content::parse_content(content.as_bytes()).unwrap();
        assert_eq!(
            content.matches("q\n").count() + content.matches("q ").count(),
            content.matches("Q\n").count() + content.matches("Q ").count()
        );
    }
    let fonts = list_fonts(&doc);
    assert!(fonts.iter().any(|f| f.base_font == "Helvetica"));

    let watermark = flat_pdf("w", "1.7", 1);
    let source = Document::load(&watermark).unwrap();
    let out = edit_bytes(&input, |doc| {
        stamp_page(
            doc,
            &source,
            0,
            None,
            &PageStamp {
                fit: true,
                ..PageStamp::default()
            },
        )
    })
    .unwrap();
    assert!(texts(&out)[0].contains("Do Q"));
}

#[test]
fn redaction_removes_text_from_saved_output() {
    let input = flat_pdf("secret", "1.7", 2);
    // Text "secret page 1" at (72, 700) in an unnamed font: half-em
    // fallback widths, so the whole run spans 72..150 at 12 pt.
    let out = edit_bytes(&input, |doc| {
        let report = redact_page(
            doc,
            0,
            &[Rect::new(60.0, 690.0, 400.0, 715.0)],
            &RedactOptions::default(),
        )?;
        assert_eq!(report.glyphs_removed, 13);
        Ok(())
    })
    .unwrap();
    let contents = texts(&out);
    assert!(!contents[0].contains("secret"));
    assert!(contents[1].contains("secret page 2"));
    let mut doc = open(&out).unwrap();
    assert_eq!(
        remove_annotations(&mut doc, &AnnotationFilter::default()),
        0
    );
}
