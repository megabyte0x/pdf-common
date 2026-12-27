//! Text decoding, placement, and navigation.
#![allow(clippy::unwrap_used)]
#[path = "../../pdfc-content/tests/common/mod.rs"]
mod common;
use common::{array, fixture};
use pdfc_core::{Dictionary, Document, Error, Object, Stream};
use pdfc_text::{
    ExtractOptions, destination, extract_page, extract_text, extract_text_with, outlines,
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
#[test]
fn spacing_quotes_and_differences() {
    let doc=simple(br#"2 0 0 2 4 6 cm BT /F 10 Tf 12 TL 50 Tz 2 Ts 1 Tc 10 30 Td [(A) -200 (B)] TJ (B) ' 3 4 (B) " ET"#);
    let g = extract_page(&doc, 1).unwrap();
    assert_eq!(g.len(), 4);
    assert_eq!(g[0].text, "ﬁ");
    for (glyph, (x, y, dx)) in g.iter().zip([
        (24., 70., 6.),
        (32., 70., 7.),
        (24., 46., 7.),
        (24., 22., 10.),
    ]) {
        assert!(
            (glyph.matrix.e - x).abs() < 0.001
                && (glyph.matrix.f - y).abs() < 0.001
                && (glyph.advance.x - dx).abs() < 0.001
        );
    }
    assert_eq!(
        extract_text(&simple(br"BT /F 10 Tf (\200) Tj ET"), 1).unwrap(),
        "€"
    );
}
fn composite(cmap: &[u8], program: &[u8]) -> Document<'static> {
    let (mut doc, _, res) = fixture(program);
    let map = doc.add_object(Stream::new(Dictionary::new(), cmap.to_vec()));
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
    let font = Dictionary::from_iter([
        ("Subtype", Object::name("Type0")),
        ("Encoding", Object::name("Identity-H")),
        ("DescendantFonts", Object::Array(vec![desc.into()])),
        ("ToUnicode", map.into()),
    ]);
    doc.get_dictionary_mut(res)
        .unwrap()
        .set("Font", Dictionary::from_iter([("F", Object::from(font))]));
    doc
}
#[test]
fn unicode_ranges_and_cid_widths() {
    let doc=composite(b"1 begincodespacerange <0000> <FFFF> endcodespacerange 2 beginbfrange <0001> <0002> <0041> <0003> <0004> [<00660069> <D83DDE00>] endbfrange 1 beginbfchar <0005> <03A9> endbfchar",b"BT /F 10 Tf <00010002000300040005> Tj ET");
    assert_eq!(extract_text(&doc, 1).unwrap(), "ABfi😀Ω");
    let g = extract_page(&doc, 1).unwrap();
    assert!((g[4].matrix.e - 25.).abs() < 0.001);
    assert!((g[4].advance.x - 7.5).abs() < 0.001);
}
#[test]
fn variable_code_spaces_and_cid_ranges() {
    let mut doc = composite(
        b"2 beginbfchar <41> <0041> <8001> <0042> endbfchar",
        b"BT /F 10 Tf <418001> Tj ET",
    );
    let enc=doc.add_object(Stream::new(Dictionary::new(),b"2 begincodespacerange <00> <7F> <8000> <80FF> endcodespacerange 1 begincidchar <41> 1 endcidchar 1 begincidrange <8000> <8002> 2 endcidrange".to_vec()));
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
    let g = extract_page(&doc, 1).unwrap();
    assert_eq!(g[1].text, "B");
    assert!((g[1].advance.x - 7.).abs() < 0.001);
}
#[test]
fn invalid_mappings_and_limits() {
    for cmap in [
        "1 beginbfrange <00000000> <FFFFFFFF> <0041> endbfrange",
        "1 beginbfchar <0001> <D800> endbfchar",
        "/Base usecmap",
        "1 beginbfrange <0001> <0002> [<0041>] endbfrange",
    ] {
        assert!(extract_text(&composite(cmap.as_bytes(), b"BT /F 10 Tf <0001> Tj ET"), 1).is_err());
    }
    let doc = simple(format!("BT /F 1 Tf ({}) Tj ET", "B".repeat(250_001)).as_bytes());
    assert!(matches!(extract_page(&doc, 1), Err(Error::Limit(_))));
}
#[test]
fn navigation_resolves_actions_names_and_cycles() {
    let (mut doc, page, _) = fixture(b"");
    let dest = Object::Array(vec![
        page.into(),
        Object::name("XYZ"),
        Object::Null,
        72.into(),
        Object::Null,
    ]);
    let name = Object::string_literal("spot");
    let names = Dictionary::from_iter([("Names", Object::Array(vec![name.clone(), dest.clone()]))]);
    let action = Dictionary::from_iter([("S", Object::name("GoTo")), ("D", name.clone())]);
    let child = doc.add_object(Dictionary::from_iter([
        ("Title", Object::string_literal([254, 255, 3, 169])),
        ("Dest", dest),
    ]));
    let first = doc.add_object(Dictionary::from_iter([
        ("Title", Object::string_literal("Root")),
        ("First", child.into()),
        ("A", action.into()),
    ]));
    let root = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
    let cat = doc.get_dictionary_mut(root).unwrap();
    cat.set(
        "Names",
        Dictionary::from_iter([("Dests", Object::from(names))]),
    );
    cat.set(
        "Outlines",
        Dictionary::from_iter([("First", Object::from(first))]),
    );
    assert_eq!(destination(&doc, &name).unwrap().page, 1);
    let tree = outlines(&doc).unwrap();
    assert_eq!(
        tree[0].target.as_ref().unwrap().parameters,
        [None, Some(72.), None]
    );
    assert_eq!((tree[1].depth, tree[1].title.as_str()), (1, "Ω"));
    doc.get_dictionary_mut(child).unwrap().set("Next", first);
    assert!(outlines(&doc).is_err());
}

#[test]
fn standard_font_runs_preserve_spacing_and_encoding() {
    let program = b"BT /F 10 Tf 4 70 Td (ABC) Tj [(D) -350 (EF)] TJ 0 -12 Td (G'H) Tj ET";
    let (mut doc, _, res) = fixture(program);
    let font = Dictionary::from_iter([
        ("BaseFont", Object::name("Helvetica")),
        ("Subtype", Object::name("Type1")),
    ]);
    doc.get_dictionary_mut(res)
        .unwrap()
        .set("Font", Dictionary::from_iter([("F", Object::from(font))]));
    let glyphs = extract_page(&doc, 1).unwrap();
    assert_eq!(glyphs.len(), 9);
    assert_eq!(glyphs[7].text, "’");
    assert_eq!(extract_text(&doc, 1).unwrap(), "ABCD EF\nG’H");
}

#[test]
fn actual_text_once_per_span_properties_and_opt_in() {
    // Glyph <0001> maps to "A", <0002> has no ToUnicode mapping (only valid inside ActualText),
    // <0003> maps to "B". Widths: 1 -> 500, 2 -> 0 (mark), 3 -> 600, DW -> 750.
    let cmap = b"1 begincodespacerange <0000> <FFFF> endcodespacerange 2 beginbfchar <0001> <0041> <0003> <0042> endbfchar";
    let program = concat!(
        "BT /F 10 Tf ",
        "1 0 0 1 10 50 Tm <0001> Tj ",
        // Multi-glyph span with unmapped mark raised above the baseline:
        "/Span << /ActualText <FEFF00650301> >> BDC ",
        "1 0 0 1 15 50 Tm <0001> Tj ",
        "1 0 0 1 16 58 Tm <0002> Tj ",
        "EMC ",
        // Next glyph immediately follows base (15 + 5 = 20): no spurious newline or space.
        "1 0 0 1 20 50 Tm <0003> Tj ",
        // Named /Properties span with surrogate pair (emoji) and nested ActualText (outer wins).
        "/Span /P0 BDC ",
        "/Span << /ActualText (ignored) >> BDC ",
        "1 0 0 1 26 50 Tm <0002> Tj ",
        "EMC ",
        "1 0 0 1 26 50 Tm <0001> Tj ",
        "EMC ",
        // Empty ActualText suppresses artifact glyph.
        "/Span << /ActualText () >> BDC 1 0 0 1 31 50 Tm <0002> Tj EMC ",
        // Zero-glyph ActualText span emits on EMC.
        "/Span << /ActualText (Z) >> BDC EMC ",
        // Marked content without ActualText is transparent.
        "/Artifact BMC 1 0 0 1 31 50 Tm <0003> Tj EMC ",
        "ET"
    );
    let mut doc = composite(cmap, program.as_bytes());
    // Set CID 2 width to 0 so it behaves as a non-spacing mark.
    let res = doc
        .objects
        .values_mut()
        .find_map(|o| o.as_dict_mut().ok().filter(|d| d.has(b"Font")))
        .unwrap();
    let desc = res
        .get_mut(b"Font")
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .get_mut(b"F")
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .get_mut(b"DescendantFonts")
        .unwrap()
        .as_array_mut()
        .unwrap()[0]
        .as_dict_mut()
        .unwrap();
    desc.set("W", Object::Array(vec![1.into(), array(&[500, 0, 600])]));
    let prop = Dictionary::from_iter([(
        "ActualText",
        Object::string_literal([0xFE, 0xFF, 0xD8, 0x3D, 0xDE, 0x00]),
    )]);
    res.set(
        "Properties",
        Dictionary::from_iter([("P0", Object::from(prop))]),
    );

    // Default extraction remains strict and rejects unmapped CID 2.
    assert!(extract_text(&doc, 1).is_err());
    assert!(extract_text_with(&doc, 1, ExtractOptions::default()).is_err());

    let extracted = extract_text_with(&doc, 1, ExtractOptions { actual_text: true }).unwrap();
    assert_eq!(extracted, "Ae\u{0301}B😀ZB");
}

#[test]
fn actual_text_pre_base_matra_and_form_scoping() {
    let cmap = b"1 begincodespacerange <0000> <FFFF> endcodespacerange 1 beginbfchar <0001> <0041> endbfchar";
    // Pre-base glyph (w=5 at x=10) + base glyph (w=6 at x=15) + raised mark (w=5 at x=16, y=58)
    // followed by 'A' at x=21 (15 + 6): no spurious space or newline.
    let program = concat!(
        "BT /F 10 Tf ",
        "/Span << /ActualText <FEFF0915093F> >> BDC ",
        "1 0 0 1 10 50 Tm <0001> Tj ",
        "1 0 0 1 15 50 Tm <0002> Tj ",
        "1 0 0 1 16 58 Tm <0001> Tj ",
        "EMC ",
        "1 0 0 1 21 50 Tm <0001> Tj ",
        "ET"
    );
    let mut doc = composite(cmap, program.as_bytes());
    let res = doc
        .objects
        .values_mut()
        .find_map(|o| o.as_dict_mut().ok().filter(|d| d.has(b"Font")))
        .unwrap();
    let desc = res
        .get_mut(b"Font")
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .get_mut(b"F")
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .get_mut(b"DescendantFonts")
        .unwrap()
        .as_array_mut()
        .unwrap()[0]
        .as_dict_mut()
        .unwrap();
    desc.set("W", Object::Array(vec![1.into(), array(&[500, 600])]));
    assert_eq!(
        extract_text_with(&doc, 1, ExtractOptions { actual_text: true }).unwrap(),
        "किA"
    );

    // Marked content inside a Form XObject must balance within the form.
    let form_unbalanced = Stream::new(
        Dictionary::from_iter([
            ("Type", Object::name("XObject")),
            ("Subtype", Object::name("Form")),
            ("BBox", array(&[0, 0, 100, 100])),
        ]),
        b"/Span << /ActualText (x) >> BDC".to_vec(),
    );
    let mut form_doc = simple(b"/Fm Do");
    let fid = form_doc.add_object(form_unbalanced);
    let fres = form_doc
        .objects
        .values_mut()
        .find_map(|o| o.as_dict_mut().ok().filter(|d| d.has(b"Font")))
        .unwrap();
    fres.set(
        "XObject",
        Dictionary::from_iter([("Fm", Object::from(fid))]),
    );
    assert!(extract_text_with(&form_doc, 1, ExtractOptions { actual_text: true }).is_err());

    // A form cannot close a parent marked-content sequence with EMC.
    let form_emc = Stream::new(
        Dictionary::from_iter([
            ("Type", Object::name("XObject")),
            ("Subtype", Object::name("Form")),
            ("BBox", array(&[0, 0, 100, 100])),
        ]),
        b"EMC".to_vec(),
    );
    let mut parent_doc = simple(b"/Span << /ActualText (x) >> BDC /Fm Do EMC");
    let fid2 = parent_doc.add_object(form_emc);
    let pres = parent_doc
        .objects
        .values_mut()
        .find_map(|o| o.as_dict_mut().ok().filter(|d| d.has(b"Font")))
        .unwrap();
    pres.set(
        "XObject",
        Dictionary::from_iter([("Fm", Object::from(fid2))]),
    );
    assert!(extract_text_with(&parent_doc, 1, ExtractOptions { actual_text: true }).is_err());
}

#[test]
fn actual_text_marked_content_bounds_and_errors() {
    let opts = ExtractOptions { actual_text: true };
    // Exact depth limit: 64 passes, 65 fails.
    for depth in [64usize, 65] {
        let mut prog = String::new();
        for _ in 0..depth {
            prog.push_str("/Span BMC ");
        }
        prog.push_str("BT /F 10 Tf (B) Tj ET ");
        for _ in 0..depth {
            prog.push_str("EMC ");
        }
        let res = extract_text_with(&simple(prog.as_bytes()), 1, opts);
        if depth == 64 {
            assert_eq!(res.unwrap(), "B");
        } else {
            assert!(matches!(res, Err(Error::Limit("marked content depth"))));
        }
    }

    // Exact ActualText raw byte limit: 128 KiB passes, 128 KiB + 1 fails.
    for len in [128 << 10, (128 << 10) + 1] {
        let mut prog = Vec::with_capacity(len + 64);
        prog.extend_from_slice(b"/Span << /ActualText (");
        prog.extend(std::iter::repeat_n(b'a', len));
        prog.extend_from_slice(b") >> BDC BT /F 10 Tf (B) Tj ET EMC");
        let res = extract_text_with(&simple(&prog), 1, opts);
        if len == 128 << 10 {
            assert_eq!(res.unwrap().len(), len);
        } else {
            assert!(matches!(res, Err(Error::Limit("ActualText"))));
        }
    }

    // Exact property dict entry limit: 64 passes, 65 fails.
    for count in [64usize, 65] {
        use std::fmt::Write as _;
        let mut prog = String::from("/Span << ");
        for i in 0..count {
            let _ = write!(prog, "/K{i} {i} ");
        }
        prog.push_str(">> BDC BT /F 10 Tf (B) Tj ET EMC");
        let res = extract_text_with(&simple(prog.as_bytes()), 1, opts);
        if count == 64 {
            assert_eq!(res.unwrap(), "B");
        } else {
            assert!(matches!(
                res,
                Err(Error::Limit("marked content properties"))
            ));
        }
    }

    // Malformed / unbalanced / unsupported cases.
    for bad in [
        b"EMC".as_slice(),
        b"/Span BMC BT /F 10 Tf (B) Tj ET",
        b"/Span << /ActualText <FEFFD800> >> BDC EMC",
        b"/Span << /ActualText 42 >> BDC EMC",
        b"/Span /MissingProp BDC EMC",
        b"/Span 123 BDC EMC",
        b"/OC << /ActualText (x) >> BDC EMC",
    ] {
        assert!(
            extract_text_with(&simple(bad), 1, opts).is_err(),
            "{}",
            String::from_utf8_lossy(bad)
        );
    }
    assert!(matches!(
        extract_text_with(&simple(b"/OC << >> BDC EMC"), 1, opts),
        Err(Error::Unsupported("optional content"))
    ));
}
