//! File structure: header, cross-reference tables and streams, object
//! streams, hybrid files, incremental updates and recovery
//! (ISO 32000-1 §7.5).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::{Entry, PdfBuilder, XrefStreamOptions, minimal_pdf, object_stream};
use pdfc_core::{Document, Error, LoadOptions, Object, XrefEntry, XrefRecovery, XrefType};

/// Catalog 1, pages 2, page 3 written into `b`.
fn three_objects(b: &mut PdfBuilder) {
    b.object(1, 0, b"<</Type /Catalog /Pages 2 0 R>>");
    b.object(2, 0, b"<</Type /Pages /Kids [3 0 R] /Count 1>>");
    b.object(
        3,
        0,
        b"<</Type /Page /Parent 2 0 R /MediaBox [0 0 612 792]>>",
    );
}

fn assert_one_page(doc: &Document<'_>) {
    let pages = doc.get_pages();
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[&1], (3, 0));
}

// ----- header -----------------------------------------------------------------

#[test]
fn header_version_is_read() {
    let binding = minimal_pdf();
    let doc = Document::load(&binding).unwrap();
    assert_eq!(doc.version, "1.4");
    let mut b = PdfBuilder::new("2.0");
    three_objects(&mut b);
    let xref = b.xref_table("/Size 4 /Root 1 0 R");
    assert_eq!(Document::load(&b.finish(xref)).unwrap().version, "2.0");
}

#[test]
fn header_found_within_first_1024_bytes() {
    for prefix_len in [1, 17, 500, 1024] {
        let prefix = vec![b'x'; prefix_len];
        // Offsets in the table are absolute (they include the prefix).
        let mut b = PdfBuilder::with_prefix(&prefix, "1.6");
        three_objects(&mut b);
        let xref = b.xref_table("/Size 4 /Root 1 0 R");
        let doc_bytes = b.finish(xref);
        let doc = Document::load(&doc_bytes).unwrap();
        assert_eq!(doc.version, "1.6", "prefix {prefix_len}");
        assert_one_page(&doc);
        assert!(doc.xref_recovery.is_none(), "prefix {prefix_len}");
    }
}

#[test]
fn offsets_relative_to_the_header_are_accepted() {
    // Some producers count offsets from the `%PDF-` header rather than
    // from the start of the file (e.g. a MIME wrapper in front of it).
    let prefix = b"Content-Type: application/pdf\r\n\r\n";
    let mut inner = PdfBuilder::new("1.4");
    three_objects(&mut inner);
    let xref = inner.xref_table("/Size 4 /Root 1 0 R");
    let mut bytes = prefix.to_vec();
    bytes.extend(inner.finish(xref));
    let doc = Document::load(&bytes).unwrap();
    assert_one_page(&doc);
    assert!(doc.xref_recovery.is_none());
    assert_eq!(doc.xref_section_count, 1);
}

#[test]
fn header_beyond_1024_bytes_or_missing_is_rejected() {
    let mut b = PdfBuilder::with_prefix(&[b' '; 1025], "1.4");
    three_objects(&mut b);
    let xref = b.xref_table("/Size 4 /Root 1 0 R");
    assert!(matches!(
        Document::load(&b.finish(xref)),
        Err(Error::Header)
    ));
    for input in [&b""[..], b"%PDF", b"%PD-1.4\n", b"hello world"] {
        assert!(
            matches!(Document::load(input), Err(Error::Header)),
            "{input:?}"
        );
    }
}

#[test]
fn header_without_version_defaults() {
    let mut bytes = minimal_pdf();
    // "%PDF-1.4" -> "%PDF-x.4": no digits after the dash.
    bytes[5] = b'x';
    let doc = Document::load(&bytes).unwrap();
    assert_eq!(doc.version, "1.4");
    assert_one_page(&doc);
}

#[test]
fn junk_after_eof_is_ignored() {
    let mut bytes = minimal_pdf();
    bytes.extend_from_slice(b"\n\x00\x00 garbage that is not PDF \xFF\xFE");
    let doc = Document::load(&bytes).unwrap();
    assert!(doc.xref_recovery.is_none());
    assert_one_page(&doc);
}

// ----- classic tables -----------------------------------------------------------

#[test]
fn classic_table_with_free_entries_and_subsections() {
    let mut b = PdfBuilder::new("1.4");
    three_objects(&mut b);
    b.object(7, 2, b"(seven)");
    let o3 = b.offsets[&3].0;
    let entries = vec![
        (0, Entry::Free(5, 65535)),
        (1, Entry::InUse(b.offsets[&1].0, 0)),
        (2, Entry::InUse(b.offsets[&2].0, 0)),
        (3, Entry::InUse(o3, 0)),
        (5, Entry::Free(0, 1)),
        (6, Entry::Free(0, 65535)),
        (7, Entry::InUse(b.offsets[&7].0, 2)),
    ];
    let xref = b.xref_table_entries(&entries, "/Size 8 /Root 1 0 R /Info 7 2 R");
    let binding = b.finish(xref);
    let doc = Document::load(&binding).unwrap();
    assert_eq!(doc.reference_table.kind, XrefType::Table);
    assert_eq!(doc.reference_table.size, 8);
    assert_eq!(doc.reference_table.get(0), Some(&XrefEntry::UnusableFree));
    assert_eq!(doc.reference_table.get(5), Some(&XrefEntry::Free));
    assert_eq!(doc.reference_table.get(6), Some(&XrefEntry::UnusableFree));
    assert_eq!(
        doc.reference_table.get(3),
        Some(&XrefEntry::Normal {
            offset: o3 as u64,
            generation: 0
        })
    );
    assert!(!XrefEntry::Free.is_in_use());
    assert!(doc.reference_table.get(3).unwrap().is_in_use());
    assert_eq!(doc.get_object((7, 2)).unwrap().as_str().unwrap(), b"seven");
    assert_eq!(doc.max_id, 7);
    assert_eq!(doc.xref_section_count, 1);
    assert!(doc.xref_recovery.is_none());
    assert_eq!(
        doc.trailer.get(b"Info").unwrap().as_reference().unwrap(),
        (7, 2)
    );
    // Cross-reference bookkeeping keys never end up in the trailer.
    assert!(!doc.trailer.has(b"Prev"));
}

#[test]
fn xref_entries_with_unusual_white_space() {
    // Two-character end-of-line variants: " \n", " \r" and "\r\n".
    let mut b = PdfBuilder::new("1.4");
    three_objects(&mut b);
    let xref = b.len();
    let mut table = b"xref\n0 4\n0000000000 65535 f \n".to_vec();
    for (i, eol) in [(1, &b" \r"[..]), (2, b"\r\n"), (3, b" \n")] {
        table.extend_from_slice(format!("{:010} 00000 n", b.offsets[&i].0).as_bytes());
        table.extend_from_slice(eol);
    }
    table.extend_from_slice(b"trailer\n<</Size 4 /Root 1 0 R>>\n");
    b.raw(&table);
    let binding = b.finish(xref);
    let doc = Document::load(&binding).unwrap();
    assert!(doc.xref_recovery.is_none());
    assert_one_page(&doc);
}

// ----- cross-reference streams ----------------------------------------------------

fn xref_stream_pdf(options: XrefStreamOptions) -> Vec<u8> {
    let mut b = PdfBuilder::new("1.5");
    three_objects(&mut b);
    let entries = b.all_entries();
    let xref = b.xref_stream(4, &entries, "/Size 5 /Root 1 0 R", options);
    b.finish(xref)
}

#[test]
fn xref_stream_with_various_field_widths() {
    for widths in [[1, 4, 2], [1, 2, 1], [1, 3, 0], [1, 8, 2], [2, 4, 2]] {
        let bytes = xref_stream_pdf(XrefStreamOptions {
            widths,
            ..XrefStreamOptions::default()
        });
        let doc = Document::load(&bytes).unwrap();
        assert_eq!(doc.reference_table.kind, XrefType::Stream, "{widths:?}");
        assert_eq!(doc.reference_table.size, 5);
        assert!(doc.xref_recovery.is_none(), "{widths:?}");
        assert_one_page(&doc);
        // The trailer comes from the stream dictionary, minus the
        // cross-reference machinery.
        assert!(doc.trailer.has(b"Root"));
        for key in [&b"W"[..], b"Index", b"Filter", b"Length", b"Type"] {
            assert!(!doc.trailer.has(key), "{widths:?}: {key:?}");
        }
    }
}

#[test]
fn xref_stream_type_field_omitted_defaults_to_type_1() {
    // With /W [0 n m] every entry is type 1. Object 0 then also reads as
    // "in use at offset 0", which must not break loading.
    let mut b = PdfBuilder::new("1.5");
    three_objects(&mut b);
    let entries: Vec<(u32, Entry)> = b
        .offsets
        .iter()
        .map(|(&n, &(o, g))| (n, Entry::InUse(o, g)))
        .collect();
    let xref = b.xref_stream(
        4,
        &entries,
        "/Size 5 /Root 1 0 R",
        XrefStreamOptions {
            widths: [0, 4, 1],
            ..XrefStreamOptions::default()
        },
    );
    let binding = b.finish(xref);
    let doc = Document::load(&binding).unwrap();
    assert_one_page(&doc);
}

#[test]
fn xref_stream_index_with_several_ranges() {
    let mut b = PdfBuilder::new("1.5");
    b.object(1, 0, b"<</Type /Catalog /Pages 10 0 R>>");
    b.object(10, 0, b"<</Type /Pages /Kids [11 0 R 20 0 R] /Count 2>>");
    b.object(11, 0, b"<</Type /Page /Parent 10 0 R>>");
    b.object(20, 0, b"<</Type /Page /Parent 10 0 R>>");
    let entries = b.all_entries();
    let xref = b.xref_stream(
        21,
        &entries,
        "/Size 22 /Root 1 0 R",
        XrefStreamOptions::default(),
    );
    let bytes = b.finish(xref);
    assert!(
        String::from_utf8_lossy(&bytes).contains("/Index [0 2 10 2 20 2 ]"),
        "the fixture has three ranges"
    );
    let doc = Document::load(&bytes).unwrap();
    assert_eq!(doc.reference_table.len(), 6);
    assert_eq!(doc.page_ids(), vec![(11, 0), (20, 0)]);
    assert_eq!(doc.max_id, 21);
}

#[test]
fn xref_stream_without_index_covers_zero_to_size() {
    let bytes = xref_stream_pdf(XrefStreamOptions {
        index: false,
        ..XrefStreamOptions::default()
    });
    let doc = Document::load(&bytes).unwrap();
    assert_one_page(&doc);
    assert!(doc.xref_recovery.is_none());
}

#[test]
fn xref_stream_with_png_predictors() {
    // Predictors belong to /FlateDecode, so the rows are always compressed.
    for filter in 0..=4 {
        for widths in [[1, 4, 2], [1, 2, 1], [1, 3, 0]] {
            let bytes = xref_stream_pdf(XrefStreamOptions {
                widths,
                png_filter: Some(filter),
                ..XrefStreamOptions::default()
            });
            let doc = Document::load(&bytes).unwrap();
            assert!(doc.xref_recovery.is_none(), "filter {filter} {widths:?}");
            assert_one_page(&doc);
        }
    }
}

#[test]
fn xref_stream_with_bad_widths_falls_back_to_scanning() {
    for widths in ["[1 2]", "[1 9 1]", "[0 0 0]", "[-1 2 1]", "(x)"] {
        let mut b = PdfBuilder::new("1.5");
        three_objects(&mut b);
        let at = b.stream(
            4,
            &format!("/Type /XRef /Size 5 /Root 1 0 R /W {widths}"),
            &[0; 10],
        );
        let doc_bytes = b.finish(at);
        let doc = Document::load(&doc_bytes).unwrap();
        assert!(
            matches!(doc.xref_recovery, Some(XrefRecovery::Rebuilt { .. })),
            "{widths}"
        );
        assert_one_page(&doc);
    }
}

// ----- object streams --------------------------------------------------------------

fn object_stream_pdf(compress: bool) -> Vec<u8> {
    let mut b = PdfBuilder::new("1.5");
    let (data, first) = object_stream(&[
        (1, b"<</Type /Catalog /Pages 2 0 R>>"),
        (2, b"<</Type /Pages /Kids [3 0 R] /Count 1>>"),
        (3, b"<</Type /Page /Parent 2 0 R /Contents 6 0 R>>"),
        (4, b"(a string in an object stream)"),
    ]);
    let (data, filter) = if compress {
        (pdfc_flate::zlib_compress(&data, 6), " /Filter /FlateDecode")
    } else {
        (data, "")
    };
    b.stream(
        5,
        &format!("/Type /ObjStm /N 4 /First {first}{filter}"),
        &data,
    );
    b.stream(6, "", b"BT ET");
    let mut entries = vec![(0, Entry::Free(0, 65535))];
    for n in 1..=4 {
        entries.push((n, Entry::Compressed(5, n - 1)));
    }
    entries.push((5, Entry::InUse(b.offsets[&5].0, 0)));
    entries.push((6, Entry::InUse(b.offsets[&6].0, 0)));
    let xref = b.xref_stream(
        7,
        &entries,
        "/Size 8 /Root 1 0 R",
        XrefStreamOptions::default(),
    );
    b.finish(xref)
}

#[test]
fn objects_inside_object_streams() {
    for compress in [true, false] {
        let doc_bytes = object_stream_pdf(compress);
        let doc = Document::load(&doc_bytes).unwrap();
        assert_one_page(&doc);
        assert_eq!(
            doc.get_object((4, 0)).unwrap().as_str().unwrap(),
            b"a string in an object stream"
        );
        assert_eq!(
            doc.reference_table.get(4),
            Some(&XrefEntry::Compressed {
                container: 5,
                index: 3
            })
        );
        // The container itself is kept as an object.
        assert!(
            doc.get_object((5, 0))
                .unwrap()
                .as_stream()
                .unwrap()
                .dict
                .has_type(b"ObjStm")
        );
        assert!(doc.xref_recovery.is_none());
    }
}

fn two_members(header: &[u8], body: &[u8]) -> Vec<u8> {
    let mut b = PdfBuilder::new("1.5");
    three_objects(&mut b);
    b.stream(
        4,
        &format!("/Type /ObjStm /N 2 /First {}", header.len()),
        &[header, body].concat(),
    );
    let mut entries = b.all_entries();
    entries.extend([(5, Entry::Compressed(4, 0)), (6, Entry::Compressed(4, 1))]);
    let xref = b.xref_stream(
        7,
        &entries,
        "/Size 8 /Root 1 0 R",
        XrefStreamOptions::default(),
    );
    b.finish(xref)
}

#[test]
fn invalid_offsets_cannot_alias_a_literal() {
    let body = format!("({})", "x".repeat(65536));
    for header in [
        "5 0 6 0 ",
        "5 1 6 0 ",
        "5 0 6 65538 ",
        "5 0 6 18446744073709551615 ",
        "5 0 6 ",
    ] {
        let bytes = two_members(header.as_bytes(), body.as_bytes());
        let doc = Document::load(&bytes).unwrap();
        assert_one_page(&doc);
        assert!(!doc.objects.contains_key(&(5, 0)), "{header}");
        assert!(!doc.objects.contains_key(&(6, 0)), "{header}");
    }
}

#[test]
fn compressed_objects_end_at_the_next_offset() {
    let bytes = two_members(b"5 0 6 1 ", b"((inner))");
    let doc = Document::load(&bytes).unwrap();
    assert!(!doc.objects.contains_key(&(5, 0)));
    let bytes = two_members(b"5 0 6 1 ", b"((valid)");
    let doc = Document::load(&bytes).unwrap();
    assert_eq!(doc.get_object((6, 0)).unwrap().as_str().unwrap(), b"valid");
    let bytes = two_members(b"5 0 6 3 ", b"(a)(b)");
    let doc = Document::load(&bytes).unwrap();
    assert_eq!(doc.get_object((5, 0)).unwrap().as_str().unwrap(), b"a");
    assert_eq!(doc.get_object((6, 0)).unwrap().as_str().unwrap(), b"b");
}

#[test]
fn recovery_counts_compressed_objects_against_the_document_limit() {
    let mut b = PdfBuilder::new("1.5");
    three_objects(&mut b);
    b.stream(4, "/Type /ObjStm /N 2 /First 8", b"5 0 6 3 (a)(b)");
    let bytes = b.finish(0);
    let mut limits = LoadOptions {
        max_objects: 5,
        ..LoadOptions::default()
    };
    assert!(matches!(
        Document::load_with(&bytes, &limits),
        Err(Error::Limit(_))
    ));
    limits.max_objects = 6;
    let doc = Document::load_with(&bytes, &limits).unwrap();
    assert!(doc.xref_recovery.is_some());
    assert_eq!(doc.objects.len(), 6);
}

#[test]
fn object_stream_parse_budget_spans_containers() {
    let mut b = PdfBuilder::new("1.5");
    three_objects(&mut b);
    let mut entries = Vec::new();
    for container in [4, 5] {
        let number = container + 2;
        let (data, first) = object_stream(&[(number, b"[0 1 2 3 4 5 6 7 8 9]")]);
        b.stream(
            container,
            &format!("/Type /ObjStm /N 1 /First {first}"),
            &data,
        );
        entries.push((number, Entry::Compressed(container, 0)));
    }
    entries.extend(b.all_entries());
    let xref = b.xref_stream(
        8,
        &entries,
        "/Size 9 /Root 1 0 R",
        XrefStreamOptions::default(),
    );
    let bytes = b.finish(xref);
    let mut limits = LoadOptions {
        max_total_decode: 16 * size_of::<(Vec<u8>, Object<'_>)>(),
        ..LoadOptions::default()
    };
    assert!(matches!(
        Document::load_with(&bytes, &limits),
        Err(Error::Limit(_))
    ));
    limits.max_total_decode *= 2;
    let doc = Document::load_with(&bytes, &limits).unwrap();
    for id in [6, 7] {
        assert_eq!(
            doc.get_object((id, 0)).unwrap().as_array().unwrap().len(),
            10
        );
    }
}

#[test]
fn object_stream_entry_with_wrong_index_is_found_by_number() {
    let mut b = PdfBuilder::new("1.5");
    let (data, first) = object_stream(&[
        (1, b"<</Type /Catalog /Pages 2 0 R>>"),
        (2, b"<</Type /Pages /Kids [] /Count 0>>"),
    ]);
    b.stream(3, &format!("/Type /ObjStm /N 2 /First {first}"), &data);
    let entries = vec![
        (0, Entry::Free(0, 65535)),
        (1, Entry::Compressed(3, 1)),
        (2, Entry::Compressed(3, 9)),
        (3, Entry::InUse(b.offsets[&3].0, 0)),
    ];
    let xref = b.xref_stream(
        4,
        &entries,
        "/Size 5 /Root 1 0 R",
        XrefStreamOptions::default(),
    );
    let binding = b.finish(xref);
    let doc = Document::load(&binding).unwrap();
    assert!(doc.catalog().unwrap().has_type(b"Catalog"));
    assert!(doc.get_dictionary((2, 0)).unwrap().has_type(b"Pages"));
}

#[test]
fn damaged_object_stream_does_not_fail_the_load() {
    let mut b = PdfBuilder::new("1.5");
    b.object(1, 0, b"<</Type /Catalog /Pages 2 0 R>>");
    b.object(2, 0, b"<</Type /Pages /Kids [] /Count 0>>");
    // Corrupt Flate data, then a negative /First.
    b.stream(
        3,
        "/Type /ObjStm /N 1 /First 4 /Filter /FlateDecode",
        b"\x78\x9C\xFF\xFF\xFF",
    );
    b.stream(4, "/Type /ObjStm /N 1 /First -4", b"5 0 (x)");
    let mut entries = b.all_entries();
    entries.push((5, Entry::Compressed(3, 0)));
    entries.push((6, Entry::Compressed(4, 0)));
    entries.sort_by_key(|e| e.0);
    let xref = b.xref_stream(
        7,
        &entries,
        "/Size 8 /Root 1 0 R",
        XrefStreamOptions::default(),
    );
    let binding = b.finish(xref);
    let doc = Document::load(&binding).unwrap();
    assert!(doc.catalog().is_ok());
    assert!(!doc.objects.contains_key(&(5, 0)));
    assert!(!doc.objects.contains_key(&(6, 0)));
}

// ----- hybrid files ----------------------------------------------------------------

#[test]
fn hybrid_file_with_xrefstm() {
    // ISO 32000-1 §7.5.8.4: the table lists what old readers see; the
    // stream named by /XRefStm adds the objects held in object streams.
    let mut b = PdfBuilder::new("1.5");
    b.object(1, 0, b"<</Type /Catalog /Pages 2 0 R>>");
    b.object(2, 0, b"<</Type /Pages /Kids [3 0 R] /Count 1>>");
    let (data, first) = object_stream(&[
        (3, b"<</Type /Page /Parent 2 0 R>>"),
        (4, b"(hidden from old readers)"),
    ]);
    b.stream(5, &format!("/Type /ObjStm /N 2 /First {first}"), &data);
    let stream_entries = vec![(3, Entry::Compressed(5, 0)), (4, Entry::Compressed(5, 1))];
    let xref_stream_offset =
        b.xref_stream(6, &stream_entries, "/Size 7", XrefStreamOptions::default());
    let table = vec![
        (0, Entry::Free(3, 65535)),
        (1, Entry::InUse(b.offsets[&1].0, 0)),
        (2, Entry::InUse(b.offsets[&2].0, 0)),
        (3, Entry::Free(4, 0)),
        (4, Entry::Free(0, 0)),
        (5, Entry::InUse(b.offsets[&5].0, 0)),
    ];
    let xref = b.xref_table_entries(
        &table,
        &format!("/Size 7 /Root 1 0 R /XRefStm {xref_stream_offset}"),
    );
    let binding = b.finish(xref);
    let doc = Document::load(&binding).unwrap();
    assert_eq!(doc.reference_table.kind, XrefType::Table);
    // The /XRefStm stream belongs to the table's section.
    assert_eq!(doc.xref_section_count, 1);
    assert_one_page(&doc);
    assert_eq!(
        doc.get_object((4, 0)).unwrap().as_str().unwrap(),
        b"hidden from old readers"
    );
    assert!(doc.xref_recovery.is_none());
    assert!(!doc.trailer.has(b"XRefStm"));
}

// ----- incremental updates -------------------------------------------------------

fn incremental_pdf() -> Vec<u8> {
    let mut b = PdfBuilder::new("1.4");
    three_objects(&mut b);
    b.object(4, 0, b"<</Title (original)>>");
    b.object(5, 0, b"(to be deleted)");
    let first_xref = b.xref_table("/Size 6 /Root 1 0 R /Info 4 0 R");
    b.raw(format!("startxref\n{first_xref}\n%%EOF\n").as_bytes());
    // Update: replace 4, delete 5, add 6 and a second page.
    let o4 = b.object(4, 0, b"<</Title (updated)>>");
    let o6 = b.object(6, 0, b"<</Type /Page /Parent 2 0 R>>");
    let o2 = b.object(2, 0, b"<</Type /Pages /Kids [3 0 R 6 0 R] /Count 2>>");
    let entries = vec![
        (2, Entry::InUse(o2, 0)),
        (4, Entry::InUse(o4, 0)),
        (5, Entry::Free(0, 1)),
        (6, Entry::InUse(o6, 0)),
    ];
    let second = b.xref_table_entries(
        &entries,
        &format!("/Size 7 /Root 1 0 R /Info 4 0 R /Prev {first_xref}"),
    );
    b.finish(second)
}

#[test]
fn incremental_update_newest_definition_wins() {
    let binding = incremental_pdf();
    let doc = Document::load(&binding).unwrap();
    assert_eq!(doc.xref_section_count, 2);
    assert!(doc.xref_recovery.is_none());
    assert_eq!(
        doc.get_dictionary((4, 0))
            .unwrap()
            .get(b"Title")
            .unwrap()
            .as_str()
            .unwrap(),
        b"updated"
    );
    // The newer free entry hides the older object.
    assert!(!doc.objects.contains_key(&(5, 0)));
    assert_eq!(doc.reference_table.get(5), Some(&XrefEntry::Free));
    assert_eq!(doc.page_ids(), vec![(3, 0), (6, 0)]);
    assert_eq!(doc.reference_table.size, 7);
}

#[test]
fn incremental_update_mixing_table_and_stream_sections() {
    let mut b = PdfBuilder::new("1.5");
    three_objects(&mut b);
    b.object(4, 0, b"(old)");
    let first_xref = b.xref_table("/Size 5 /Root 1 0 R");
    b.raw(format!("startxref\n{first_xref}\n%%EOF\n").as_bytes());
    let o4 = b.object(4, 0, b"(new)");
    let second = b.xref_stream(
        5,
        &[(4, Entry::InUse(o4, 0))],
        &format!("/Size 6 /Root 1 0 R /Prev {first_xref}"),
        XrefStreamOptions::default(),
    );
    let binding = b.finish(second);
    let doc = Document::load(&binding).unwrap();
    assert_eq!(doc.xref_section_count, 2);
    assert_eq!(doc.reference_table.kind, XrefType::Stream);
    assert_eq!(doc.get_object((4, 0)).unwrap().as_str().unwrap(), b"new");
    assert_one_page(&doc);
}

// ----- recovery ---------------------------------------------------------------------

#[test]
fn broken_startxref_rebuilds_by_scanning() {
    let mut b = PdfBuilder::new("1.4");
    three_objects(&mut b);
    let xref = b.xref_table("/Size 4 /Root 1 0 R");
    let bytes = b.finish(xref + 3);
    let doc = Document::load(&bytes).unwrap();
    assert_eq!(
        doc.xref_recovery,
        Some(XrefRecovery::Rebuilt { objects_found: 3 })
    );
    assert_eq!(doc.xref_section_count, 0);
    assert_one_page(&doc);
    // The trailer was recovered from the `trailer` keyword.
    assert_eq!(
        doc.trailer.get(b"Root").unwrap().as_reference().unwrap(),
        (1, 0)
    );
}

#[test]
fn missing_startxref_or_eof_rebuilds() {
    let mut b = PdfBuilder::new("1.4");
    three_objects(&mut b);
    b.xref_table("/Size 4 /Root 1 0 R");
    // No startxref at all.
    let doc = Document::load(&b.out).unwrap();
    assert!(matches!(
        doc.xref_recovery,
        Some(XrefRecovery::Rebuilt { .. })
    ));
    assert_one_page(&doc);
    // startxref beyond the end of the file.
    let mut bytes = b.out.clone();
    bytes.extend_from_slice(b"startxref\n99999999\n%%EOF\n");
    let doc = Document::load(&bytes).unwrap();
    assert!(matches!(
        doc.xref_recovery,
        Some(XrefRecovery::Rebuilt { .. })
    ));
    // A file truncated right after the objects (no table, no trailer):
    // the catalog is found by its /Type.
    let cut = b.offsets[&3].0 + 70;
    let doc_bytes = &b.out[..cut];
    let doc = Document::load(doc_bytes).unwrap();
    assert!(matches!(
        doc.xref_recovery,
        Some(XrefRecovery::Rebuilt { .. })
    ));
    assert_eq!(
        doc.trailer.get(b"Root").unwrap().as_reference().unwrap(),
        (1, 0)
    );
    assert_one_page(&doc);
}

#[test]
fn nothing_to_recover_is_an_xref_error() {
    assert!(matches!(
        Document::load(b"%PDF-1.4\nnothing here\n%%EOF"),
        Err(Error::Xref(_))
    ));
}

#[test]
fn ordinary_objects_cannot_retain_overlapping_literal_payloads() {
    for (prefix, repair) in [(false, false), (true, false), (false, true)] {
        let mut b = PdfBuilder::new("1.7");
        three_objects(&mut b);
        let mut entries = b.all_entries();
        for number in 4..=35 {
            let offset = b.len();
            b.raw(format!("{number} 0 obj (").as_bytes());
            entries.push((number, Entry::InUse(if repair { 0 } else { offset }, 0)));
        }
        b.raw(&vec![b'x'; 65536]);
        b.raw(&[b')'; 32]);
        b.raw(b"\nendobj\n");
        let xref = b.xref_table_entries(&entries, "/Size 36 /Root 1 0 R");
        let mut bytes = Vec::new();
        if prefix {
            bytes.extend_from_slice(b"Content-Type: application/pdf\r\n\r\n");
        }
        bytes.extend(b.finish(xref));
        let doc = Document::load(&bytes).unwrap();
        assert_one_page(&doc);
        assert_eq!(
            doc.get_object((35, 0)).unwrap().as_str().unwrap().len(),
            65536
        );
        for number in 4..35 {
            assert!(
                !doc.objects.contains_key(&(number, 0)),
                "{number} prefix={prefix} repair={repair}"
            );
        }
    }
}

#[test]
fn shared_offsets_load_only_the_matching_header() {
    let mut b = PdfBuilder::new("1.7");
    three_objects(&mut b);
    let mut entries = b.all_entries();
    let start = b.object(67, 2, b"(one physical object)");
    for number in 4..=67 {
        entries.push((number, Entry::InUse(start, 2)));
    }
    let xref = b.xref_table_entries(&entries, "/Size 68 /Root 1 0 R");
    let bytes = b.finish(xref);
    let doc = Document::load(&bytes).unwrap();
    assert_eq!(doc.objects.len(), 4);
    assert_eq!(
        doc.get_object((67, 2)).unwrap().as_str().unwrap(),
        b"one physical object"
    );
}

#[test]
fn wrong_entry_offsets_are_repaired() {
    let mut b = PdfBuilder::new("1.4");
    three_objects(&mut b);
    let entries = vec![
        (0, Entry::Free(0, 65535)),
        (1, Entry::InUse(b.offsets[&1].0, 0)),
        (2, Entry::InUse(b.offsets[&2].0 + 5, 0)),
        (3, Entry::InUse(1, 0)),
    ];
    let xref = b.xref_table_entries(&entries, "/Size 4 /Root 1 0 R");
    let binding = b.finish(xref);
    let doc = Document::load(&binding).unwrap();
    assert_eq!(
        doc.xref_recovery,
        Some(XrefRecovery::RepairedEntries { repaired: 2 })
    );
    assert_eq!(doc.xref_section_count, 1);
    assert_one_page(&doc);
}

#[test]
fn rebuilding_prefers_the_last_definition() {
    // No usable table: two definitions of object 2 with different
    // generations, the later one must win.
    let mut b = PdfBuilder::new("1.4");
    b.object(1, 0, b"<</Type /Catalog /Pages 2 1 R>>");
    b.object(2, 0, b"<</Type /Pages /Kids [] /Count 0>>");
    b.object(2, 1, b"<</Type /Pages /Kids [3 0 R] /Count 1>>");
    b.object(3, 0, b"<</Type /Page /Parent 2 1 R>>");
    let doc = Document::load(&b.out).unwrap();
    assert!(!doc.objects.contains_key(&(2, 0)));
    assert_eq!(doc.page_ids(), vec![(3, 0)]);
}

#[test]
fn dangling_root_is_pointed_at_the_catalog() {
    let mut b = PdfBuilder::new("1.4");
    three_objects(&mut b);
    let xref = b.xref_table("/Size 4 /Root 9 0 R");
    let binding = b.finish(xref);
    let doc = Document::load(&binding).unwrap();
    assert_eq!(
        doc.trailer.get(b"Root").unwrap().as_reference().unwrap(),
        (1, 0)
    );
    // Repairing /Root alone does not count as cross-reference recovery.
    assert!(doc.xref_recovery.is_none());
    assert_one_page(&doc);
}

#[test]
fn document_without_catalog_still_loads() {
    let mut b = PdfBuilder::new("1.4");
    b.object(1, 0, b"(just a string)");
    let xref = b.xref_table("/Size 2");
    let binding = b.finish(xref);
    let doc = Document::load(&binding).unwrap();
    assert!(doc.catalog().is_err());
    assert!(doc.get_pages().is_empty());
}

// ----- /Length handling -----------------------------------------------------------

fn stream_pdf(dict: &str, length: &str, data: &[u8], extra: Option<&[u8]>) -> Document<'static> {
    let mut b = PdfBuilder::new("1.4");
    b.stream_with_length(1, dict, length, data);
    if let Some(body) = extra {
        b.object(2, 0, body);
    }
    b.object(3, 0, b"(after)");
    let xref = b.xref_table("/Size 4");
    Document::load(&b.finish(xref)).unwrap().into_owned()
}

fn content(doc: &Document<'_>) -> Vec<u8> {
    doc.get_object((1, 0))
        .unwrap()
        .as_stream()
        .unwrap()
        .content
        .to_vec()
}

#[test]
fn correct_direct_and_indirect_length() {
    let data = b"0123456789 endstream-like bytes";
    let doc = stream_pdf("", &format!("/Length {}", data.len()), data, None);
    assert_eq!(content(&doc), data);
    let length = data.len().to_string();
    let doc = stream_pdf("", "/Length 2 0 R", data, Some(length.as_bytes()));
    assert_eq!(content(&doc), data);
    assert!(doc.xref_recovery.is_none());
}

#[test]
fn ordinary_length_requires_one_integer_token() {
    for invalid in [
        "20junk",
        "20.0",
        "20 0 R",
        "20 1",
        "-20",
        "(20)",
        "[20]",
        "<< /N 20 >>",
    ] {
        let doc = stream_pdf(
            "",
            "/Length 2 0 R",
            b"BT (endstream) Tj ET",
            Some(invalid.as_bytes()),
        );
        assert_eq!(content(&doc), b"BT (", "{invalid}");
    }
}

#[test]
fn streams_share_a_length_past_long_padding_and_comments() {
    let mut b = PdfBuilder::new("1.5");
    let body = b"BT (endstream) Tj ET";
    for number in 1..=64 {
        b.stream_with_length(number, "", "/Length 65 0 R", body);
    }
    let length = format!(
        "{}%{}\n+020 % padded length",
        " ".repeat(65536),
        "x".repeat(65536)
    );
    b.object(65, 0, length.as_bytes());
    let xref = b.xref_table("/Size 66");
    let bytes = b.finish(xref);
    let doc = Document::load(&bytes).unwrap();
    for number in 1..=64 {
        let stream = doc.get_object((number, 0)).unwrap().as_stream().unwrap();
        assert_eq!(stream.content.as_ref(), body);
    }
}

/// A page-content stream whose `/Length` is an integer stored in an
/// object stream, and whose data contains the `endstream` keyword.
fn compressed_length_pdf(data: &[u8], compress: bool) -> Vec<u8> {
    let mut b = PdfBuilder::new("1.5");
    let length = data.len().to_string();
    let (stream, first) = object_stream(&[
        (1, b"<</Type /Catalog /Pages 2 0 R>>"),
        (2, b"<</Type /Pages /Kids [3 0 R] /Count 1>>"),
        (3, b"<</Type /Page /Parent 2 0 R /Contents 4 0 R>>"),
        (5, length.as_bytes()),
    ]);
    let (stream, filter) = if compress {
        (
            pdfc_flate::zlib_compress(&stream, 6),
            " /Filter /FlateDecode",
        )
    } else {
        (stream, "")
    };
    b.stream_with_length(4, "", "/Length 5 0 R", data);
    b.stream(
        6,
        &format!("/Type /ObjStm /N 4 /First {first}{filter}"),
        &stream,
    );
    let entries = vec![
        (0, Entry::Free(0, 65535)),
        (1, Entry::Compressed(6, 0)),
        (2, Entry::Compressed(6, 1)),
        (3, Entry::Compressed(6, 2)),
        (4, Entry::InUse(b.offsets[&4].0, 0)),
        (5, Entry::Compressed(6, 3)),
        (6, Entry::InUse(b.offsets[&6].0, 0)),
    ];
    let xref = b.xref_stream(
        7,
        &entries,
        "/Size 8 /Root 1 0 R",
        XrefStreamOptions::default(),
    );
    b.finish(xref)
}

#[test]
fn length_stored_in_an_object_stream_is_honored() {
    let data = b"BT (endstream) Tj ET";
    for compress in [true, false] {
        let bytes = compressed_length_pdf(data, compress);
        let doc = Document::load(&bytes).unwrap();
        let stream = doc.get_object((4, 0)).unwrap().as_stream().unwrap();
        assert_eq!(&stream.content[..], data, "compress {compress}");
        assert!(doc.xref_recovery.is_none());
        assert_eq!(doc.get_object((5, 0)).unwrap().as_i64().unwrap(), 20);
        assert_one_page(&doc);
    }
}

fn length_from_two_members(members: &[u8]) -> Vec<u8> {
    let mut b = PdfBuilder::new("1.5");
    three_objects(&mut b);
    b.stream_with_length(4, "", "/Length 5 0 R", b"BT (endstream) Tj ET");
    b.stream(7, "/Type /ObjStm /N 2 /First 8", members);
    let mut entries = b.all_entries();
    entries.extend([(5, Entry::Compressed(7, 0)), (6, Entry::Compressed(7, 1))]);
    entries.sort_by_key(|entry| entry.0);
    let xref = b.xref_stream(
        8,
        &entries,
        "/Size 9 /Root 1 0 R",
        XrefStreamOptions::default(),
    );
    b.finish(xref)
}

#[test]
fn duplicate_member_numbers_invalidate_the_entire_container() {
    let bytes = two_members(b"5 0 5 3 ", b"(a)(b)");
    let doc = Document::load(&bytes).unwrap();
    assert!(!doc.objects.contains_key(&(5, 0)));

    // Both entries would supply a plausible length. Without a trustworthy
    // header the reader must instead scan for the first endstream.
    let bytes = length_from_two_members(b"5 0 5 3 20 20");
    let doc = Document::load(&bytes).unwrap();
    assert!(!doc.objects.contains_key(&(5, 0)));
    let stream = doc.get_object((4, 0)).unwrap().as_stream().unwrap();
    assert_eq!(stream.content.as_ref(), b"BT (");

    // Member numbers need not be ordered. Offsets determine the slices.
    let bytes = two_members(b"6 0 5 3 ", b"(a)(b)");
    let doc = Document::load(&bytes).unwrap();
    assert_eq!(doc.get_object((5, 0)).unwrap().as_str().unwrap(), b"b");
    assert_eq!(doc.get_object((6, 0)).unwrap().as_str().unwrap(), b"a");
}

#[test]
fn indirect_length_container_stops_at_the_next_ordinary_header() {
    let mut b = PdfBuilder::new("1.5");
    three_objects(&mut b);
    b.stream_with_length(4, "", "/Length 5 0 R", b"BT (endstream) Tj ET");
    b.stream(
        7,
        "/Type /ObjStm /N 2 /First 8",
        b"5 0 6 3 20 (8 0 obj (inside))",
    );
    let nested = b.out.windows(7).position(|w| w == b"8 0 obj").unwrap();
    let mut entries = b.all_entries();
    entries.extend([
        (5, Entry::Compressed(7, 0)),
        (6, Entry::Compressed(7, 1)),
        (8, Entry::InUse(nested, 0)),
    ]);
    entries.sort_by_key(|entry| entry.0);
    let xref = b.xref_stream(
        9,
        &entries,
        "/Size 10 /Root 1 0 R",
        XrefStreamOptions::default(),
    );
    let bytes = b.finish(xref);
    let doc = Document::load(&bytes).unwrap();
    // Container 7 would supply length 20 only by consuming object 8.
    assert!(!doc.objects.contains_key(&(7, 0)));
    assert_eq!(doc.get_object((8, 0)).unwrap().as_str().unwrap(), b"inside");
    assert_eq!(
        doc.get_object((4, 0))
            .unwrap()
            .as_stream()
            .unwrap()
            .content
            .as_ref(),
        b"BT ("
    );
}

#[test]
fn compressed_length_cannot_read_digits_from_the_next_member() {
    let content = b"BT (endstream) Tj ET";
    // The two members are 20 and 0. Reading 200 would force a scan that
    // stops at the embedded endstream keyword.
    let bytes = length_from_two_members(b"5 0 6 2 200");
    let doc = Document::load(&bytes).unwrap();
    assert_eq!(
        doc.get_object((4, 0))
            .unwrap()
            .as_stream()
            .unwrap()
            .content
            .as_ref(),
        content
    );
    assert_eq!(doc.get_object((5, 0)).unwrap().as_i64().unwrap(), 20);
    assert_eq!(doc.get_object((6, 0)).unwrap().as_i64().unwrap(), 0);
}

#[test]
fn compressed_length_counts_toward_the_decode_limit() {
    let bytes = compressed_length_pdf(b"BT (endstream) Tj ET", false);
    let options = LoadOptions {
        max_total_decode: 40,
        ..LoadOptions::default()
    };
    assert!(matches!(
        Document::load_with(&bytes, &options),
        Err(Error::Limit(_))
    ));
}

#[test]
fn wrong_length_is_recovered() {
    let data = b"BT /F1 12 Tf (some content) Tj ET";
    for length in [
        "/Length 5",
        "/Length 100000",
        "/Length -3",
        "/Length (x)",
        "",
    ] {
        let doc = stream_pdf("", length, data, None);
        assert_eq!(content(&doc), data, "{length}");
        assert_eq!(doc.get_object((3, 0)).unwrap().as_str().unwrap(), b"after");
    }
    // An indirect length that is wrong or dangling.
    let doc = stream_pdf("", "/Length 2 0 R", data, Some(b"7"));
    assert_eq!(content(&doc), data);
    let doc = stream_pdf("", "/Length 9 0 R", data, None);
    assert_eq!(content(&doc), data);
}

#[test]
fn missing_endstream_keyword_uses_declared_length() {
    let mut b = PdfBuilder::new("1.4");
    b.object(1, 0, b"<</Length 5>>stream\nhelloendobj");
    b.object(2, 0, b"<</Length 3>>\nstream\nabc\nendstream");
    let xref = b.xref_table("/Size 3");
    let binding = b.finish(xref);
    let doc = Document::load(&binding).unwrap();
    assert_eq!(
        &*doc.get_object((1, 0)).unwrap().as_stream().unwrap().content,
        b"hello"
    );
    assert_eq!(
        &*doc.get_object((2, 0)).unwrap().as_stream().unwrap().content,
        b"abc"
    );
}

#[test]
fn stream_bodies_are_borrowed_from_the_input() {
    let data = b"BT /F1 12 Tf (borrowed, not copied) Tj ET";
    let mut b = PdfBuilder::new("1.4");
    b.stream_with_length(1, "", &format!("/Length {}", data.len()), data);
    b.object(3, 0, b"(after)");
    let xref = b.xref_table("/Size 4");
    let bytes = b.finish(xref);
    let doc = Document::load(&bytes).unwrap();
    let stream = doc.get_object((1, 0)).unwrap().as_stream().unwrap();
    assert!(stream.is_borrowed());
    assert_eq!(&*stream.content, data);
    // The body is a view of the input buffer, not a copy of it.
    assert!(bytes.as_ptr_range().contains(&stream.content.as_ptr()));

    // A detached document owns its bodies and outlives the input.
    let owned = doc.into_owned();
    drop(bytes);
    let stream = owned.get_object((1, 0)).unwrap().as_stream().unwrap();
    assert!(!stream.is_borrowed());
    assert_eq!(&*stream.content, data);
}

#[test]
fn trusted_length_accepts_any_whitespace_before_endstream() {
    let data = b"0123456789";
    for gap in ["\n", "\r\n", "\r", " ", "\n\n  \r\n", ""] {
        let mut body = format!("<</Length {}>>\nstream\n", data.len()).into_bytes();
        body.extend_from_slice(data);
        body.extend_from_slice(gap.as_bytes());
        body.extend_from_slice(b"endstream");
        let mut b = PdfBuilder::new("1.4");
        b.object(1, 0, &body);
        b.object(3, 0, b"(after)");
        let xref = b.xref_table("/Size 4");
        let bytes = b.finish(xref);
        let doc = Document::load(&bytes).unwrap();
        let stream = doc.get_object((1, 0)).unwrap().as_stream().unwrap();
        assert_eq!(&*stream.content, data, "gap {gap:?}");
        assert!(stream.is_borrowed());
        assert_eq!(doc.get_object((3, 0)).unwrap().as_str().unwrap(), b"after");
    }
}

#[test]
fn wrong_length_falls_back_to_scanning_and_still_borrows() {
    // A large binary body (so that a wrong /Length lands inside the data)
    // with no `endstream` look-alike in it.
    let data: Vec<u8> = (0..64 * 1024_u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
        .map(|b| if b == b'e' { b'f' } else { b })
        .collect();
    for length in [
        "/Length 1000".to_string(),
        format!("/Length {}", data.len() - 1),
        format!("/Length {}", data.len() + 2),
        format!("/Length {}", data.len() * 4),
        "/Length 0".to_string(),
    ] {
        let mut b = PdfBuilder::new("1.4");
        b.stream_with_length(1, "", &length, &data);
        b.object(3, 0, b"(after)");
        let xref = b.xref_table("/Size 4");
        let bytes = b.finish(xref);
        let doc = Document::load(&bytes).unwrap();
        let stream = doc.get_object((1, 0)).unwrap().as_stream().unwrap();
        assert_eq!(stream.content.len(), data.len(), "{length}");
        assert!(*stream.content == *data, "{length}");
        assert!(stream.is_borrowed());
        assert_eq!(doc.get_object((3, 0)).unwrap().as_str().unwrap(), b"after");
        assert!(doc.xref_recovery.is_none());
    }
}

// ----- limits -----------------------------------------------------------------------

#[test]
fn prev_loop_is_detected() {
    let mut b = PdfBuilder::new("1.4");
    three_objects(&mut b);
    let at = b.len();
    // The section's /Prev points at itself.
    b.xref_table(&format!("/Size 4 /Root 1 0 R /Prev {at}"));
    let bytes = b.finish(at);
    let doc = Document::load(&bytes).unwrap();
    assert!(matches!(
        doc.xref_recovery,
        Some(XrefRecovery::Rebuilt { .. })
    ));
    assert_one_page(&doc);
}

#[test]
fn two_section_prev_cycle_is_detected() {
    let mut b = PdfBuilder::new("1.4");
    three_objects(&mut b);
    // A fixed-width placeholder keeps offsets stable while patching.
    let placeholder = format!("/Prev {:010}", 0);
    let first = b.xref_table(&format!("/Size 4 /Root 1 0 R {placeholder}"));
    let second = b.xref_table(&format!("/Size 4 /Root 1 0 R /Prev {first:010}"));
    let mut bytes = b.finish(second);
    let at = bytes
        .windows(placeholder.len())
        .position(|w| w == placeholder.as_bytes())
        .unwrap();
    let replacement = format!("/Prev {second:010}");
    bytes[at..at + replacement.len()].copy_from_slice(replacement.as_bytes());
    let doc = Document::load(&bytes).unwrap();
    assert!(matches!(
        doc.xref_recovery,
        Some(XrefRecovery::Rebuilt { .. })
    ));
    assert_one_page(&doc);
}

#[test]
fn max_xref_sections_limit() {
    let bytes = incremental_pdf();
    let one = LoadOptions {
        max_xref_sections: 1,
        ..LoadOptions::default()
    };
    // A chain longer than the limit is refused; the limit is not bypassed
    // by rebuilding the file by scanning.
    assert!(matches!(
        Document::load_with(&bytes, &one),
        Err(Error::Limit(_))
    ));
    let none = LoadOptions {
        max_xref_sections: 0,
        ..LoadOptions::default()
    };
    assert!(matches!(
        Document::load_with(&bytes, &none),
        Err(Error::Limit(_))
    ));
    let two = LoadOptions {
        max_xref_sections: 2,
        ..LoadOptions::default()
    };
    assert_eq!(
        Document::load_with(&bytes, &two)
            .unwrap()
            .xref_section_count,
        2
    );
}

#[test]
fn max_objects_limit_bounds_the_result() {
    let mut b = PdfBuilder::new("1.4");
    for n in 1..=50 {
        b.object(n, 0, format!("({n})").as_bytes());
    }
    let xref = b.xref_table("/Size 51");
    let bytes = b.finish(xref);
    assert_eq!(Document::load(&bytes).unwrap().objects.len(), 50);
    let options = LoadOptions {
        max_objects: 10,
        ..LoadOptions::default()
    };
    // Too many entries is an error, not a silently truncated document.
    assert!(matches!(
        Document::load_with(&bytes, &options),
        Err(Error::Limit(_))
    ));
    let two = LoadOptions {
        max_objects: 1,
        ..LoadOptions::default()
    };
    let mut b = PdfBuilder::new("1.4");
    b.object(1, 0, b"(one)");
    b.object(2, 0, b"(two)");
    let xref = b.xref_table("/Size 3");
    assert!(matches!(
        Document::load_with(&b.finish(xref), &two),
        Err(Error::Limit(_))
    ));
}

#[test]
fn max_objects_limit_applies_when_rebuilding() {
    let mut b = PdfBuilder::new("1.4");
    for n in 1..=50 {
        b.object(n, 0, format!("({n})").as_bytes());
    }
    // No cross-reference data at all: the file is rebuilt by scanning.
    let bytes = b.finish(0);
    let doc = Document::load(&bytes).unwrap();
    assert!(matches!(
        doc.xref_recovery,
        Some(XrefRecovery::Rebuilt { .. })
    ));
    assert_eq!(doc.objects.len(), 50);
    let options = LoadOptions {
        max_objects: 10,
        ..LoadOptions::default()
    };
    assert!(matches!(
        Document::load_with(&bytes, &options),
        Err(Error::Limit(_))
    ));
}

#[test]
fn huge_xref_subsection_count_is_rejected_quickly() {
    let mut b = PdfBuilder::new("1.4");
    three_objects(&mut b);
    let xref = b.len();
    b.raw(b"xref\n0 4000000000\n0000000000 65535 f \ntrailer\n<</Size 4 /Root 1 0 R>>\n");
    let binding = b.finish(xref);
    let doc = Document::load(&binding).unwrap();
    assert!(matches!(
        doc.xref_recovery,
        Some(XrefRecovery::Rebuilt { .. })
    ));
    assert_one_page(&doc);
}

#[test]
fn max_stream_decode_limit_on_object_streams() {
    let bytes = object_stream_pdf(true);
    let options = LoadOptions {
        max_stream_decode: 16,
        ..LoadOptions::default()
    };
    assert!(matches!(
        Document::load_with(&bytes, &options),
        Err(Error::Limit(_))
    ));
}

#[test]
fn max_total_decode_limit() {
    let bytes = object_stream_pdf(false);
    let options = LoadOptions {
        max_total_decode: 40,
        ..LoadOptions::default()
    };
    assert!(matches!(
        Document::load_with(&bytes, &options),
        Err(Error::Limit(_))
    ));
    // Comfortably above the total: fine.
    let options = LoadOptions {
        max_total_decode: 100_000,
        ..LoadOptions::default()
    };
    assert!(Document::load_with(&bytes, &options).is_ok());
}

#[test]
fn object_stream_with_absurd_count_is_ignored() {
    let mut b = PdfBuilder::new("1.5");
    b.object(1, 0, b"<</Type /Catalog /Pages 2 0 R>>");
    b.object(2, 0, b"<</Type /Pages /Kids [] /Count 0>>");
    b.stream(3, "/Type /ObjStm /N 999999999 /First 4", b"4 0 (x)");
    let mut entries = b.all_entries();
    entries.push((4, Entry::Compressed(3, 0)));
    let xref = b.xref_stream(
        5,
        &entries,
        "/Size 6 /Root 1 0 R",
        XrefStreamOptions::default(),
    );
    let binding = b.finish(xref);
    let doc = Document::load(&binding).unwrap();
    assert!(!doc.objects.contains_key(&(4, 0)));
    assert!(doc.catalog().is_ok());
}

#[test]
fn objects_map_and_ids() {
    let binding = minimal_pdf();
    let mut doc = Document::load(&binding).unwrap();
    assert_eq!(doc.max_id, 3);
    assert_eq!(doc.new_object_id(), (4, 0));
    let id = doc.add_object(Object::Integer(5));
    assert_eq!(id, (5, 0));
    assert!(matches!(
        doc.get_object((99, 0)),
        Err(Error::ObjectNotFound((99, 0)))
    ));
    *doc.get_object_mut(id).unwrap() = Object::Integer(6);
    assert_eq!(doc.get_object(id).unwrap(), &Object::Integer(6));
    doc.get_dictionary_mut((3, 0))
        .unwrap()
        .set("Rotate", Object::Integer(90));
    assert_eq!(
        doc.get_dictionary((3, 0)).unwrap().get(b"Rotate").unwrap(),
        &Object::Integer(90)
    );
    assert!(doc.get_dictionary(id).is_err());
    let reference = Object::Reference((2, 0));
    assert!(doc.dereference(&reference).as_dict().is_ok());
    let dangling = Object::Reference((77, 0));
    assert_eq!(doc.dereference(&dangling), &dangling);
    let page = doc.get_dictionary((3, 0)).unwrap();
    assert!(page.get_deref(b"Parent", &doc).unwrap().as_dict().is_ok());
}

#[test]
fn uncompressed_xref_stream() {
    let bytes = xref_stream_pdf(XrefStreamOptions {
        compress: false,
        ..XrefStreamOptions::default()
    });
    let doc = Document::load(&bytes).unwrap();
    assert!(doc.xref_recovery.is_none());
    assert_eq!(doc.reference_table.kind, XrefType::Stream);
    assert_one_page(&doc);
}

/// Some writers leave a stale object between the end of a member and the
/// start of the next one. Readers take the object that starts at the
/// offset and ignore the rest of the gap.
#[test]
fn bytes_after_a_compressed_object_are_ignored() {
    let bytes = two_members(b"5 0 6 9 ", b"(a) (old)(b)");
    let doc = Document::load(&bytes).unwrap();
    assert_eq!(doc.get_object((5, 0)).unwrap().as_str().unwrap(), b"a");
    assert_eq!(doc.get_object((6, 0)).unwrap().as_str().unwrap(), b"b");
    assert!(doc.xref_recovery.is_none());
    let bytes = two_members(b"5 0 6 14 ", b"<</K 1>>\n<</S>(b) trailing");
    let doc = Document::load(&bytes).unwrap();
    let first = doc.get_object((5, 0)).unwrap().as_dict().unwrap();
    assert_eq!(first.get(b"K").unwrap().as_i64().unwrap(), 1);
    assert_eq!(doc.get_object((6, 0)).unwrap().as_str().unwrap(), b"b");
    // A member that does not start with an object is still left out.
    let bytes = two_members(b"5 0 6 4 ", b">> x(b)");
    let doc = Document::load(&bytes).unwrap();
    assert!(!doc.objects.contains_key(&(5, 0)));
    assert_eq!(doc.get_object((6, 0)).unwrap().as_str().unwrap(), b"b");
}
