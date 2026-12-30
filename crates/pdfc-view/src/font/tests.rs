//! Tests on font dictionaries: codes, advances and outlines together.
#![allow(clippy::expect_used)]
use super::fixtures::{cff, document, font_dict, glyf_square, square, truetype, type1, words};
use super::*;

type Others<'a> = &'a [(u32, &'a str, Option<&'a [u8]>)];

fn load(font: &str, others: Others<'_>) -> Arc<Font> {
    allow_system_fonts(false);
    let doc = document(font, others);
    doc.fonts.get(&doc, &font_dict(&doc))
}
fn chars(font: &Font, text: &[u8]) -> Vec<Char> {
    let mut out = Vec::new();
    font.decode(text, &mut out);
    out
}
fn widths(font: &Font, text: &[u8]) -> Vec<f64> {
    chars(font, text)
        .iter()
        .map(|c| (c.width * 1e3).round())
        .collect()
}
/// The box of a character in thousandths, or zeros when it is blank.
fn bounds(font: &Font, text: &[u8]) -> [f64; 4] {
    let c = chars(font, text)[0];
    let path = font.outline(c.glyph);
    path.map_or([0.0; 4], |p| p.bounds().map(|v| (v * 1e3).round()))
}

#[test]
fn standard_fonts_need_nothing_else() {
    let font = load("/Type/Font/Subtype/Type1/BaseFont/Helvetica", &[]);
    assert_eq!(
        widths(&font, b"Ai \xb7\x80"),
        [667.0, 222.0, 278.0, 350.0, 556.0]
    );
    let [x0, y0, x1, y1] = bounds(&font, b"H");
    assert!(x0 > 50.0 && y0 == 0.0 && x1 < 700.0 && (650.0..750.0).contains(&y1));
    assert!(font.outline(32).is_none());
    let font = load(
        "/Subtype/Type1/BaseFont/Times-Roman/Encoding/WinAnsiEncoding",
        &[],
    );
    // The bundled font has 333 for this one; the standard font, 250.
    assert_eq!(widths(&font, b"A\xb7\x80"), [722.0, 250.0, 500.0]);
    let font = load(
        "/Subtype/Type1/BaseFont/Symbol/Encoding/WinAnsiEncoding",
        &[],
    );
    assert_eq!(widths(&font, b"a\xe5"), [631.0, 713.0]);
    let font = load("/Subtype/Type1/BaseFont/ZapfDingbats", &[]);
    assert_eq!(widths(&font, b"\x21l"), [974.0, 791.0]);
    assert_ne!(bounds(&font, b"l"), [0.0; 4]);
}

#[test]
fn substitutes_are_as_narrow_as_the_document_says() {
    let of = |w: &str| {
        let font = format!(
            "/Subtype/TrueType/BaseFont/Foo-Bold/FirstChar 72/Widths[{w}]/Encoding/WinAnsiEncoding"
        );
        bounds(&load(&font, &[]), b"H")
    };
    let (once, half) = (of("722"), of("361"));
    assert!((2.0 * half[2] - once[2]).abs() <= 2.0 && (half[3] - once[3]).abs() < 1.0);
    // Letters that are to be wider stand apart instead, as in other viewers.
    assert_eq!(of("1444"), once);
    // A width of zero, or none, leaves the glyph as it is.
    assert_eq!(of("0"), once);
}

#[test]
fn widths_start_at_the_first_code_and_may_be_missing() {
    let font = load(
        "/Subtype/Type1/BaseFont/Foo/FirstChar 66/LastChar 67/Widths[300 (no) 500]/FontDescriptor 6 0 R",
        &[(6, "/Type/FontDescriptor/MissingWidth 250/Flags 32", None)],
    );
    assert_eq!(widths(&font, b"ABCDE"), [250.0, 300.0, 0.0, 500.0, 250.0]);
    let font = load(
        "/Subtype/Type1/BaseFont/Foo/FirstChar -1/Widths[1 2 1e300 4]",
        &[],
    );
    assert_eq!(widths(&font, b"\x00\x01\x02\x03")[0], 2.0);
}

#[test]
fn embedded_programs_are_told_by_their_data() {
    let (a, b) = (
        format!("{} endchar", square(50, 100, 200)),
        format!("{} endchar", square(0, 70, 90)),
    );
    let bare = cff(
        &[(".notdef", "endchar"), ("box", &a), ("dot", &b)],
        &[],
        None,
    );
    let (a, b) = (format!("0 500 hsbw {a}"), format!("0 500 hsbw {b}"));
    let old = type1(&[("box", &a), ("dot", &b)], &[], false, 4);
    let roman = (0..=255).map(|c| {
        if c == 65 {
            1
        } else if c == 66 {
            2
        } else {
            0
        }
    });
    let map = [words(&[0, 262, 0]), roman.collect()].concat();
    let new = truetype(
        &[
            glyf_square(0, 1, 1),
            glyf_square(50, 100, 200),
            glyf_square(0, 70, 90),
        ],
        &[(1, 0, map)],
        &[],
    );
    for program in [bare, old, new] {
        for key in ["FontFile", "FontFile2", "FontFile3"] {
            let descriptor = format!("/Flags 4/{key} 7 0 R");
            let others: Others<'_> = &[(6, &descriptor, None), (7, "", Some(&program))];
            let font = load(
                "/Subtype/Type1/BaseFont/X/FirstChar 65/Widths[500 500]/FontDescriptor 6 0 R",
                others,
            );
            assert_eq!(bounds(&font, b"A"), [50.0, 0.0, 150.0, 200.0]);
            assert_eq!(bounds(&font, b"B"), [0.0, 0.0, 70.0, 90.0]);
        }
    }
}

#[test]
fn differences_choose_glyphs_by_name() {
    let a = format!("{} endchar", square(50, 100, 200));
    let program = cff(&[(".notdef", "endchar"), ("box", &a)], &[], None);
    let others: Others<'_> = &[
        (6, "/Flags 4/FontFile3 7 0 R", None),
        (7, "/Subtype/Type1C", Some(&program)),
    ];
    let font = load(
        "/Subtype/Type1/FontDescriptor 6 0 R/Encoding<</Differences[9/box/none 300/box -5/box]>>",
        others,
    );
    assert_eq!(bounds(&font, b"\x09"), [50.0, 0.0, 150.0, 200.0]);
    assert_eq!(bounds(&font, b"\x0a"), [0.0; 4]);
    // The font's own encoding still counts for the other codes.
    assert_eq!(bounds(&font, b"A"), [50.0, 0.0, 150.0, 200.0]);
}

#[test]
fn symbolic_and_nonsymbolic_truetype_fonts_read_their_maps() {
    let glyphs = [
        glyf_square(0, 1, 1),
        glyf_square(0, 10, 10),
        glyf_square(0, 20, 20),
        glyf_square(0, 30, 30),
    ];
    let segment = |c: u16, g: u16| {
        words(&[
            4,
            32,
            0,
            4,
            0,
            0,
            0,
            c,
            0xffff,
            0,
            c,
            0xffff,
            g.wrapping_sub(c),
            1,
            0,
            0,
        ])
    };
    let mut post = words(&[2, 0]);
    post.resize(32, 0);
    post.extend(words(&[4, 0, 0, 0, 258]));
    post.extend(b"\x04star");
    let maps = [(3, 0, segment(0xf041, 1)), (3, 1, segment(0x20ac, 2))];
    let program = truetype(&glyphs, &maps, &[(b"post", post)]);
    let with = |flags: u32, encoding: &str| {
        let descriptor = format!("/Flags {flags}/FontFile2 7 0 R");
        load(
            &format!("/Subtype/TrueType/FontDescriptor 6 0 R {encoding}"),
            &[(6, &descriptor, None), (7, "", Some(&program))],
        )
    };
    assert_eq!(bounds(&with(4, ""), b"A")[2], 10.0);
    let font = with(
        32,
        "/Encoding<</BaseEncoding/WinAnsiEncoding/Differences[1/star/uni20AC/g3]>>",
    );
    assert_eq!(bounds(&font, b"\x80")[2], 20.0);
    assert_eq!(
        [b"\x01", b"\x02", b"\x03"].map(|t| bounds(&font, t)[2]),
        [30.0, 20.0, 30.0]
    );
    assert_eq!(bounds(&font, b"B")[2], 1.0);
}

#[test]
fn a_broken_program_is_replaced() {
    let others: Others<'_> = &[
        (6, "/Flags 32/FontFile2 7 0 R", None),
        (7, "", Some(b"\0\x01\0\0 nothing")),
    ];
    let font = load(
        "/Subtype/TrueType/BaseFont/Arial/FirstChar 65/Widths[667]/FontDescriptor 6 0 R/Encoding/WinAnsiEncoding",
        others,
    );
    assert_ne!(bounds(&font, b"A"), [0.0; 4]);
}

#[test]
fn composite_fonts_map_codes_to_cids_to_glyphs() {
    let program = truetype(
        &[
            glyf_square(0, 1, 1),
            glyf_square(0, 10, 10),
            glyf_square(0, 20, 20),
        ],
        &[],
        &[],
    );
    let child = "/Subtype/CIDFontType2/FontDescriptor 8 0 R/CIDToGIDMap 10 0 R/DW 700\
        /W[1[100 200] 4 6 400 -5 0 9 7 99999999999 5 3 [300]]/DW2[800 -900]/W2[2 2 -500 50 60 5[-1 2 3]]";
    let others: Others<'_> = &[
        (7, child, None),
        (8, "/Flags 4/FontFile2 9 0 R", None),
        (9, "", Some(&program)),
        (10, "", Some(b"\0\0\0\x02\0\x01")),
    ];
    let font = load(
        "/Subtype/Type0/Encoding/Identity-H/DescendantFonts[7 0 R]",
        others,
    );
    let text = b"\0\x00\0\x01\0\x02\0\x03\0\x05\0\x07\xff\xff";
    assert_eq!(
        widths(&font, text),
        [9.0, 100.0, 200.0, 300.0, 400.0, 5.0, 5.0]
    );
    assert_eq!(
        (bounds(&font, b"\0\x01")[2], bounds(&font, b"\0\x02")[2]),
        (20.0, 10.0)
    );
    // A CID beyond the map is glyph 0, and half a code is still a code.
    assert_eq!(bounds(&font, b"\0\x03")[2], 1.0);
    assert_eq!(chars(&font, b"\0\x01\0").len(), 2);

    let font = load(
        "/Subtype/Type0/Encoding/Identity-V/DescendantFonts 7 0 R",
        others,
    );
    assert!(font.vertical);
    let c = chars(&font, b"\0\x01\0\x02\0\x05");
    assert_eq!((c[0].vertical, c[0].origin), (-0.9, [0.05, 0.8]));
    assert_eq!((c[1].vertical, c[1].origin), (-0.5, [0.05, 0.06]));
    assert_eq!((c[2].vertical, c[2].origin), (-0.001, [0.002, 0.003]));
}

#[test]
fn cids_go_through_the_charset_of_a_cid_keyed_font() {
    let a = format!("{} endchar", square(0, 40, 50));
    let program = cff(&[("", "endchar"), ("", &a)], &[], Some(&[500]));
    let cmap =
        b"1 begincodespacerange <00> <ff> endcodespacerange 1 begincidchar <41> 500 endcidchar";
    let others: Others<'_> = &[
        (7, "/Subtype/CIDFontType0/FontDescriptor 8 0 R", None),
        (8, "/Flags 4/FontFile3 9 0 R", None),
        (9, "/Subtype/CIDFontType0C", Some(&program)),
        (10, "/Type/CMap", Some(cmap)),
    ];
    let font = load(
        "/Subtype/Type0/Encoding 10 0 R/DescendantFonts[7 0 R]",
        others,
    );
    assert_eq!(bounds(&font, b"A"), [0.0, 0.0, 40.0, 50.0]);
    assert_eq!(
        (chars(&font, b"AB")[1].len, bounds(&font, b"B")),
        (1, [0.0; 4])
    );
}

#[test]
fn composite_fonts_that_are_not_embedded_use_unicode() {
    let child = "/Subtype/CIDFontType2/BaseFont/ArialMT/CIDSystemInfo<</Registry(Adobe)/Ordering(Identity)>>/DW 667";
    let map = b"1 beginbfchar <0007> <0041> endbfchar";
    let mapped = load(
        "/Subtype/Type0/BaseFont/ArialMT/Encoding/Identity-H/DescendantFonts[7 0 R]/ToUnicode 8 0 R",
        &[(7, child, None), (8, "", Some(map))],
    );
    // Without a map: glyph 36 of Arial is its A.
    let plain = load(
        "/Subtype/Type0/BaseFont/ArialMT/Encoding/Identity-H/DescendantFonts[7 0 R]",
        &[(7, child, None)],
    );
    let simple = load(
        "/Subtype/TrueType/BaseFont/ArialMT/Encoding/WinAnsiEncoding",
        &[],
    );
    assert_eq!(bounds(&mapped, b"\0\x07"), bounds(&simple, b"A"));
    assert_eq!(bounds(&plain, b"\0\x24"), bounds(&simple, b"A"));
    // CID 34 of the Japanese collection is A as well.
    let child = "/Subtype/CIDFontType0/BaseFont/Nobody/CIDSystemInfo<</Ordering(Japan1)>>/DW 667/FontDescriptor<</Flags 4>>";
    let cjk = load(
        "/Subtype/Type0/Encoding/90ms-RKSJ-H/DescendantFonts[7 0 R]",
        &[(7, child, None)],
    );
    let a = bounds(&cjk, b"A");
    assert!(a[3] > 600.0 && a[2] <= 667.0, "{a:?}");
}

#[test]
fn type_3_fonts_have_procedures() {
    let font = load(
        "/Subtype/Type3/FontMatrix[0.01 0 0 0.01 0 0]/FontBBox[0 0 10 10]/FirstChar 97/Widths[50]\
         /CharProcs<</sq 6 0 R>>/Encoding<</Differences[97/sq/lost]>>",
        &[(6, "", Some(b"50 0 d0 0 0 10 10 re f"))],
    );
    let t = font.type3.as_ref().expect("type 3");
    assert_eq!(t.procs.iter().filter(|p| p.is_some()).count(), 1);
    assert!(t.procs[97].is_some());
    assert_eq!(widths(&font, b"ab"), [500.0, 0.0]);
    assert!(font.outline(97).is_none());
}

#[test]
fn a_dictionary_is_loaded_once() {
    let doc = document("/Subtype/Type1/BaseFont/Helvetica", &[]);
    let dict = font_dict(&doc);
    let fonts: Vec<Arc<Font>> = std::thread::scope(|s| {
        let load = || doc.fonts.get(&doc, &dict);
        let threads: Vec<_> = (0..8).map(|_| s.spawn(load)).collect();
        threads
            .into_iter()
            .map(|t| t.join().expect("thread"))
            .collect()
    });
    assert!(fonts.iter().all(|f| Arc::ptr_eq(f, &fonts[0])));
    let (a, b) = (fonts[0].outline(65), fonts[1].outline(65));
    assert!(Arc::ptr_eq(&a.expect("glyph"), &b.expect("glyph")));
    // Another dictionary with the same words is another font.
    let other = Arc::new(Dict::new(dict.entries().to_vec()));
    assert!(!Arc::ptr_eq(&doc.fonts.get(&doc, &other), &fonts[0]));
}

#[test]
fn nonsense_still_gives_a_font() {
    for font in [
        "",
        "/Subtype/Type0",
        "/Subtype/Type0/DescendantFonts[5 0 R]",
        "/Subtype/Type0/DescendantFonts[7 0 R]/Encoding 5 0 R",
        "/Subtype/Type3",
        "/Subtype/Type3/CharProcs 3/Encoding/Nothing/FontMatrix[0 0 0 0 0 0]/Widths[1]",
        "/Subtype/CIDFontType2/W[1 2]/BaseFont/Arial",
        "/Subtype/Type1/Widths 5 0 R/Encoding<</Differences 7>>/FontDescriptor 5 0 R",
    ] {
        let font = load(
            font,
            &[(7, "/Subtype/CIDFontType2/W[[1] 1 1 1 [2]]/W2 3", None)],
        );
        for c in chars(&font, b"Ab\0\xff\x80") {
            font.outline(c.glyph);
            assert!(c.width.is_finite());
        }
        font.outline(u32::MAX);
    }
}
