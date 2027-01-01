//! Positioned text extraction, lossy decoding and reading order tests.
#![allow(clippy::unwrap_used)]
#[path = "../../pdfc-content/tests/common/mod.rs"]
mod common;

use common::{array, fixture};
use pdfc_core::{Dictionary, Document, Object, Stream};
use pdfc_ops::std14::StandardFont;
use pdfc_text::{
    ExtractOptions, ReadingOrder, TextOptions, TextReader, UNMAPPED_CODES_MAX, Unmapped,
    extract_text_with, text_content,
};

fn simple(program: &[u8]) -> Document<'static> {
    let (mut doc, _, res) = fixture(program);
    let encoding = Dictionary::from_iter([
        ("BaseEncoding", Object::name("WinAnsiEncoding")),
        (
            "Differences",
            Object::Array(vec![65.into(), Object::name("fi")]),
        ),
    ]);
    let font = Dictionary::from_iter([
        ("BaseFont", Object::name("Helvetica")),
        ("Subtype", Object::name("Type1")),
        ("Encoding", encoding.into()),
        ("Widths", array(&[500, 600])),
        ("FirstChar", 65.into()),
    ]);
    doc.get_dictionary_mut(res)
        .unwrap()
        .set("Font", Dictionary::from_iter([("F", Object::from(font))]));
    doc
}

fn std_fonts(program: &[u8]) -> Document<'static> {
    let (mut doc, _, res) = fixture(program);
    let f1 = Dictionary::from_iter([
        ("BaseFont", Object::name("Helvetica")),
        ("Subtype", Object::name("Type1")),
    ]);
    let f2 = Dictionary::from_iter([
        ("BaseFont", Object::name("Times-Roman")),
        ("Subtype", Object::name("Type1")),
    ]);
    doc.get_dictionary_mut(res).unwrap().set(
        "Font",
        Dictionary::from_iter([("F1", Object::from(f1)), ("F2", Object::from(f2))]),
    );
    doc
}

fn composite(cmap: Option<&[u8]>, encoding: Object<'static>, program: &[u8]) -> Document<'static> {
    let (mut doc, _, res) = fixture(program);
    let desc = Dictionary::from_iter([
        ("DW", Object::from(750)),
        (
            "W",
            Object::Array(vec![
                1.into(),
                array(&[500, 600]),
                3.into(),
                4.into(),
                700.into(),
            ]),
        ),
    ]);
    let mut font = Dictionary::from_iter([
        ("Subtype", Object::name("Type0")),
        ("Encoding", encoding),
        ("DescendantFonts", Object::Array(vec![desc.into()])),
    ]);
    if let Some(cmap) = cmap {
        let map = doc.add_object(Stream::new(Dictionary::new(), cmap.to_vec()));
        font.set("ToUnicode", map);
    }
    doc.get_dictionary_mut(res)
        .unwrap()
        .set("Font", Dictionary::from_iter([("F", Object::from(font))]));
    doc
}

#[test]
fn parity_with_extract_text_with() {
    let simple_cases: &[(&[u8], bool)] = &[
        (
            br#"2 0 0 2 4 6 cm BT /F 10 Tf 12 TL 50 Tz 2 Ts 1 Tc 10 30 Td [(A) -200 (B)] TJ (B) ' 3 4 (B) " ET"#,
            false,
        ),
        (
            br#"2 0 0 2 4 6 cm BT /F 10 Tf 12 TL 50 Tz 2 Ts 1 Tc 10 30 Td [(A) -200 (B)] TJ (B) ' 3 4 (B) " ET"#,
            true,
        ),
        (br"BT /F 10 Tf (\200) Tj ET", false),
        (br"BT /F 10 Tf (\200) Tj ET", true),
        (
            b"BT /F 10 Tf /Span << /ActualText (fi) >> BDC (A) Tj (B) Tj EMC ET",
            true,
        ),
        (
            b"BT /F 10 Tf /Span << /ActualText (fi) >> BDC (A) Tj (B) Tj EMC ET",
            false,
        ),
    ];
    for &(program, actual_text) in simple_cases {
        let doc = simple(program);
        let expected = extract_text_with(&doc, 1, ExtractOptions { actual_text }).unwrap();
        let got = text_content(
            &doc,
            1,
            &TextOptions::new()
                .unmapped(Unmapped::Error)
                .actual_text(actual_text),
        )
        .unwrap();
        assert_eq!(got.text(), expected);
    }

    let std_program = b"BT /F1 10 Tf 4 70 Td (ABC) Tj [(D) -350 (EF)] TJ 0 -12 Td (G'H) Tj ET";
    for actual_text in [false, true] {
        let doc = std_fonts(std_program);
        let expected = extract_text_with(&doc, 1, ExtractOptions { actual_text }).unwrap();
        let got = text_content(
            &doc,
            1,
            &TextOptions::new()
                .unmapped(Unmapped::Error)
                .actual_text(actual_text),
        )
        .unwrap();
        assert_eq!(got.text(), expected);
    }

    let cmap = b"1 begincodespacerange <0000> <FFFF> endcodespacerange 2 beginbfrange <0001> <0002> <0041> <0003> <0004> [<00660069> <D83DDE00>] endbfrange 1 beginbfchar <0005> <03A9> endbfchar";
    for actual_text in [false, true] {
        let doc = composite(
            Some(cmap),
            Object::name("Identity-H"),
            b"BT /F 10 Tf <00010002000300040005> Tj ET",
        );
        let expected = extract_text_with(&doc, 1, ExtractOptions { actual_text }).unwrap();
        let got = text_content(
            &doc,
            1,
            &TextOptions::new()
                .unmapped(Unmapped::Error)
                .actual_text(actual_text),
        )
        .unwrap();
        assert_eq!(got.text(), expected);
    }

    // Variable code spaces and CID ranges.
    let mut var_doc = composite(
        Some(b"2 beginbfchar <41> <0041> <8001> <0042> endbfchar"),
        Object::name("Identity-H"),
        b"BT /F 10 Tf <418001> Tj ET",
    );
    let enc = var_doc.add_object(Stream::new(
        Dictionary::new(),
        b"2 begincodespacerange <00> <7F> <8000> <80FF> endcodespacerange 1 begincidchar <41> 1 endcidchar 1 begincidrange <8000> <8002> 2 endcidrange".to_vec(),
    ));
    let res = var_doc
        .objects
        .values_mut()
        .find_map(|o| o.as_dict_mut().ok().filter(|d| d.has(b"Font")))
        .unwrap();
    res.get_mut(b"Font")
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .get_mut(b"F")
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("Encoding", enc);
    for actual_text in [false, true] {
        let expected = extract_text_with(&var_doc, 1, ExtractOptions { actual_text }).unwrap();
        let got = text_content(
            &var_doc,
            1,
            &TextOptions::new()
                .unmapped(Unmapped::Error)
                .actual_text(actual_text),
        )
        .unwrap();
        assert_eq!(got.text(), expected);
    }

    // ActualText with unmapped mark inside span and zero-glyph span.
    let at_cmap = b"1 begincodespacerange <0000> <FFFF> endcodespacerange 2 beginbfchar <0001> <0041> <0003> <0042> endbfchar";
    let at_prog = concat!(
        "BT /F 10 Tf ",
        "1 0 0 1 10 50 Tm <0001> Tj ",
        "/Span << /ActualText <FEFF00650301> >> BDC ",
        "1 0 0 1 15 50 Tm <0001> Tj ",
        "1 0 0 1 16 58 Tm <0002> Tj ",
        "EMC ",
        "1 0 0 1 20 50 Tm <0003> Tj ",
        "/Span << /ActualText (Z) >> BDC EMC ",
        "1 0 0 1 26 50 Tm <0003> Tj ",
        "ET"
    );
    let at_doc = composite(
        Some(at_cmap),
        Object::name("Identity-H"),
        at_prog.as_bytes(),
    );
    let expected = extract_text_with(&at_doc, 1, ExtractOptions { actual_text: true }).unwrap();
    let got = text_content(
        &at_doc,
        1,
        &TextOptions::new()
            .unmapped(Unmapped::Error)
            .actual_text(true),
    )
    .unwrap();
    assert_eq!(got.text(), expected);
}

#[test]
fn eol_transform_height_and_width() {
    let doc = std_fonts(b"BT /F1 12 Tf 72 720 Td (Hello) Tj 0 -14 Td (World) Tj ET");
    let content = text_content(&doc, 1, &TextOptions::new()).unwrap();
    assert_eq!(content.items.len(), 2);
    assert_eq!(content.items[0].text, "Hello");
    assert_eq!(content.items[1].text, "World");
    assert!(content.items[0].has_eol);
    assert!(!content.items[1].has_eol);
    assert!((content.items[0].transform.e - 72.).abs() < 0.001);
    assert!((content.items[0].transform.f - 720.).abs() < 0.001);
    assert!((content.items[0].height - 12.).abs() < 0.001);
    assert_eq!(content.items[0].font, "Helvetica");
    let expected_width = StandardFont::Helvetica.text_width(b"Hello", 12.) as f32;
    assert!((content.items[0].width - expected_width).abs() < 0.01);
    assert_eq!(content.text(), "Hello\nWorld");
}

#[test]
fn gap_and_font_change() {
    let doc_gap = std_fonts(b"BT /F1 12 Tf (A) Tj 30 0 Td (B) Tj ET");
    let content_gap = text_content(&doc_gap, 1, &TextOptions::new()).unwrap();
    assert_eq!(content_gap.items.len(), 1);
    assert_eq!(content_gap.items[0].text, "A B");
    assert!(!content_gap.items[0].has_eol);

    let doc_font = std_fonts(b"BT /F1 12 Tf (A) Tj /F2 12 Tf (B) Tj ET");
    let content_font = text_content(&doc_font, 1, &TextOptions::new()).unwrap();
    assert_eq!(content_font.items.len(), 2);
    assert_eq!(content_font.items[0].text, "A");
    assert_eq!(content_font.items[1].text, "B");
    assert!(!content_font.items[0].has_eol);
    assert!(!content_font.items[1].has_eol);
    assert_eq!(content_font.items[0].font, "Helvetica");
    assert_eq!(content_font.items[1].font, "Times-Roman");
    assert_eq!(content_font.text(), "AB");
}

#[test]
fn lossy_simple_font_unmapped_glyph() {
    let (mut doc, _, res) = fixture(b"BT /F 12 Tf (AB) Tj ET");
    let encoding = Dictionary::from_iter([
        ("BaseEncoding", Object::name("WinAnsiEncoding")),
        (
            "Differences",
            Object::Array(vec![65.into(), Object::name("g123")]),
        ),
    ]);
    let font = Dictionary::from_iter([
        ("BaseFont", Object::name("Helvetica")),
        ("Subtype", Object::name("Type1")),
        ("Encoding", encoding.into()),
        ("Widths", array(&[500, 600])),
        ("FirstChar", 65.into()),
    ]);
    doc.get_dictionary_mut(res)
        .unwrap()
        .set("Font", Dictionary::from_iter([("F", Object::from(font))]));

    let lossy = text_content(&doc, 1, &TextOptions::new()).unwrap();
    assert_eq!(lossy.text(), "\u{FFFD}B");
    assert_eq!(lossy.report.unmapped_glyphs, 1);
    assert_eq!(lossy.report.invalid_codes, 0);
    assert_eq!(lossy.report.unmapped_codes, vec![65]);

    let strict = text_content(&doc, 1, &TextOptions::new().unmapped(Unmapped::Error));
    let err = strict.unwrap_err();
    assert!(
        err.to_string().contains("unmapped Unicode"),
        "unexpected error: {err}"
    );
}

#[test]
fn lossy_composite_font_invalid_and_short_codes() {
    let mut doc = composite(
        Some(b"1 beginbfchar <0001> <0078> endbfchar"),
        Object::name("Identity-H"),
        b"BT /F 10 Tf <0001 0020 01> Tj ET",
    );
    let enc = doc.add_object(Stream::new(
        Dictionary::new(),
        b"1 begincodespacerange <0000> <00FF> endcodespacerange 1 begincidrange <0000> <000F> 0 endcidrange".to_vec(),
    ));
    let res = doc
        .objects
        .values_mut()
        .find_map(|o| o.as_dict_mut().ok().filter(|d| d.has(b"Font")))
        .unwrap();
    res.get_mut(b"Font")
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .get_mut(b"F")
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("Encoding", enc);

    let out = text_content(&doc, 1, &TextOptions::new()).unwrap();
    assert_eq!(out.text(), "x\u{FFFD}\u{FFFD}");
    assert_eq!(out.report.invalid_codes, 2);
    assert_eq!(out.report.unmapped_glyphs, 2);
}

#[test]
fn unknown_composite_encoding() {
    let doc = composite(None, Object::name("Foo-H"), b"BT /F 10 Tf <00010002> Tj ET");
    let lossy = text_content(&doc, 1, &TextOptions::new()).unwrap();
    assert_eq!(lossy.text(), "\u{FFFD}\u{FFFD}");
    assert_eq!(lossy.report.unmapped_glyphs, 2);
    assert_eq!(lossy.report.unmapped_codes, vec![1, 2]);

    assert!(text_content(&doc, 1, &TextOptions::new().unmapped(Unmapped::Error)).is_err());
}

#[test]
fn unmapped_code_cap() {
    for count in [64u16, 65u16] {
        use std::fmt::Write as _;
        let mut hex = String::from("BT /F 10 Tf <");
        for code in 1..=count {
            let _ = write!(hex, "{code:04X}");
        }
        hex.push_str("> Tj ET");
        let doc = composite(None, Object::name("Identity-H"), hex.as_bytes());
        let out = text_content(&doc, 1, &TextOptions::new()).unwrap();
        assert_eq!(out.report.unmapped_glyphs, u32::from(count));
        assert_eq!(out.report.unmapped_codes.len(), UNMAPPED_CODES_MAX);
        assert_eq!(
            out.report.unmapped_codes,
            (1..=UNMAPPED_CODES_MAX as u32).collect::<Vec<_>>()
        );
    }
}

#[test]
fn actual_text_span_count() {
    let doc = std_fonts(b"BT /F1 12 Tf /Span << /ActualText (fi) >> BDC (f) Tj (i) Tj EMC ET");
    let on = text_content(&doc, 1, &TextOptions::new().actual_text(true)).unwrap();
    assert_eq!(on.text(), "fi");
    assert_eq!(on.report.actual_text_spans, 1);

    let off = text_content(&doc, 1, &TextOptions::new().actual_text(false)).unwrap();
    assert_eq!(off.text(), "fi");
    assert_eq!(off.report.actual_text_spans, 0);
}

#[test]
fn top_down_reorders_lines_and_items() {
    // Second drawn before First vertically.
    let doc = std_fonts(b"BT /F1 12 Tf 72 700 Td (Second) Tj 0 20 Td (First) Tj ET");
    let content_order = text_content(&doc, 1, &TextOptions::new()).unwrap();
    assert_eq!(content_order.text(), "Second\nFirst");
    assert!(!content_order.report.reordered);

    let top_down = text_content(&doc, 1, &TextOptions::new().order(ReadingOrder::TopDown)).unwrap();
    assert_eq!(top_down.text(), "First\nSecond");
    assert!(top_down.report.reordered);

    // Two items on one baseline drawn right then left.
    let doc_rl = std_fonts(b"BT /F1 12 Tf 200 720 Td (world) Tj -128 0 Td (Hello) Tj ET");
    let reordered =
        text_content(&doc_rl, 1, &TextOptions::new().order(ReadingOrder::TopDown)).unwrap();
    assert_eq!(reordered.text(), "Hello world");
    assert!(reordered.report.reordered);
}

#[test]
fn top_down_baseline_tolerance_and_rotation() {
    // 720 and 724 at 12 pt are within 0.5 em (6 pt) -> one line.
    let same_line = std_fonts(b"BT /F1 12 Tf 72 720 Td (A) Tj 30 4 Td (B) Tj ET");
    let one = text_content(
        &same_line,
        1,
        &TextOptions::new().order(ReadingOrder::TopDown),
    )
    .unwrap();
    assert_eq!(one.text(), "A B");
    assert!(one.report.reordered);

    // 720 and 727 at 12 pt differ by 7 pt > 6 pt -> two lines (727 above 720).
    let two_lines = std_fonts(b"BT /F1 12 Tf 72 720 Td (A) Tj 30 7 Td (B) Tj ET");
    let two = text_content(
        &two_lines,
        1,
        &TextOptions::new().order(ReadingOrder::TopDown),
    )
    .unwrap();
    assert_eq!(two.text(), "B\nA");
    assert!(two.report.reordered);

    // Rotated Tm keeps content order and sets reordered = false.
    let rotated =
        std_fonts(b"BT /F1 12 Tf 1 0 0 1 72 700 Tm (Second) Tj 0 1 -1 0 300 300 Tm (First) Tj ET");
    let rot_td = text_content(
        &rotated,
        1,
        &TextOptions::new().order(ReadingOrder::TopDown),
    )
    .unwrap();
    let rot_co = text_content(&rotated, 1, &TextOptions::new()).unwrap();
    assert!(!rot_td.report.reordered);
    assert_eq!(rot_td.text(), rot_co.text());
}

/// Three pages: two share a font, one has none of its own.
fn three_pages() -> Document<'static> {
    let mut doc = simple(b"BT /F 12 Tf 10 20 Td (AB) Tj ET");
    let first = doc.page_ids()[0];
    let content = doc.add_object(Stream::new(
        Dictionary::new(),
        b"BT /F 9 Tf 1 2 Td (BA~) Tj ET".to_vec(),
    ));
    let mut second = doc.get_dictionary(first).unwrap().clone();
    second.set("Contents", Object::Reference(content));
    let mut third = second.clone();
    third.set("Resources", Dictionary::new());
    let parent = second.get(b"Parent").unwrap().as_reference().unwrap();
    let kids = [first, doc.add_object(second), doc.add_object(third)];
    let node = doc.get_dictionary_mut(parent).unwrap();
    node.set("Kids", Object::Array(kids.map(Object::Reference).to_vec()));
    node.set("Count", 3);
    doc
}

#[test]
fn reader_gives_what_the_single_page_functions_give() {
    let doc = three_pages();
    let mut reader = TextReader::new(&doc);
    assert_eq!(reader.page_count(), 3);
    let replace = TextOptions::new();
    let strict = TextOptions::new().unmapped(Unmapped::Error);
    // Twice, so that the second round meets fonts already read, and with
    // both policies, since a font is read by policy.
    for page in [1, 2, 3, 0, 4, u32::MAX, 1, 2, 3] {
        for options in [&replace, &strict] {
            let one = text_content(&doc, page, options);
            let many = reader.text_content(page, options);
            assert_eq!(format!("{one:?}"), format!("{many:?}"), "page {page}");
        }
        let one = pdfc_text::extract_text(&doc, page);
        let many = reader.extract_text(page);
        assert_eq!(format!("{one:?}"), format!("{many:?}"), "page {page}");
    }
    let text = reader.text_content(2, &replace).unwrap().text();
    assert!(text.starts_with("B\u{FB01}"), "{text:?}");
    assert!(reader.text_content(3, &replace).is_err());
}

/// A composite font whose map names `count` codes, as `/F0`, `/F1` and so on.
fn mapped_fonts(counts: &[u32], program: &[u8]) -> Document<'static> {
    let (mut doc, _, res) = fixture(program);
    let mut fonts = Dictionary::new();
    for (index, count) in counts.iter().enumerate() {
        let map = format!(
            "1 begincodespacerange <0000> <ffff> endcodespacerange \
             1 beginbfrange <0000> <{:04x}> <0041> endbfrange",
            count - 1
        );
        let map = doc.add_object(Stream::new(Dictionary::new(), map.into_bytes()));
        let descendant = Dictionary::from_iter([("DW", Object::from(500))]);
        let font = Dictionary::from_iter([
            ("Subtype", Object::name("Type0")),
            ("Encoding", Object::name("Identity-H")),
            (
                "DescendantFonts",
                Object::Array(vec![Object::from(descendant)]),
            ),
            ("ToUnicode", Object::Reference(map)),
        ]);
        fonts.set(format!("F{index}"), font);
    }
    doc.get_dictionary_mut(res).unwrap().set("Font", fonts);
    doc
}

#[test]
fn reader_keeps_the_limits_of_one_page() {
    // Two fonts fit the page's limit and the third passes it by one entry.
    let program = b"BT /F0 9 Tf <0000> Tj /F1 9 Tf <0001> Tj /F2 9 Tf <0002> Tj ET";
    let counts = [50_000, 50_000, 31_072];
    let doc = mapped_fonts(&counts, program);
    let mut reader = TextReader::new(&doc);
    for _ in 0..2 {
        let text = reader.extract_text(1).unwrap();
        assert_eq!(text, pdfc_text::extract_text(&doc, 1).unwrap());
    }
    let doc = mapped_fonts(&[50_000, 50_000, 31_073], program);
    let mut reader = TextReader::new(&doc);
    let expected = pdfc_text::extract_text(&doc, 1).unwrap_err().to_string();
    assert!(expected.contains("font entries"), "{expected}");
    for _ in 0..3 {
        assert_eq!(reader.extract_text(1).unwrap_err().to_string(), expected);
    }
}
