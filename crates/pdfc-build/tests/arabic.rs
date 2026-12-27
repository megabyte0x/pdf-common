//! Logical PDF text order and right-anchored joining with synthetic outlines.
#![allow(clippy::unwrap_used)]
#[path = "../../pdfc-font/tests/common/mod.rs"]
mod common;

use common::{Glyph, W};
use pdfc_build::{Builder, TextLayout};
use pdfc_core::Document;
use pdfc_font::{Font as Face, Limits};
use pdfc_shape::{Direction, ParagraphOptions};
use pdfc_text::ExtractOptions;

const WORDS: [&str; 4] = ["ب", "ببب", "بتب", "باب"];

// One arab/default language system. Each SingleSubst shifts the nominal
// glyph ID into a separate block of four contextual glyphs.
fn substitutions() -> Vec<u8> {
    let mut w = W::default();
    w.u16(1).u16(0).u16(10).u16(34).u16(72);
    w.u16(1).bytes(b"arab").u16(8).u16(4).u16(0);
    w.u16(0).u16(0xffff).u16(3).u16(0).u16(1).u16(2);
    assert_eq!(w.len(), 34);
    w.u16(3)
        .bytes(b"fina")
        .u16(20)
        .bytes(b"init")
        .u16(26)
        .bytes(b"medi")
        .u16(32);
    for i in 0..3 {
        w.u16(0).u16(1).u16(i);
    }
    assert_eq!(w.len(), 72);
    w.u16(3).u16(8).u16(34).u16(60);
    for delta in [4, 8, 12] {
        w.u16(1).u16(0).u16(1).u16(8);
        w.u16(1).u16(6).u16(delta);
        w.u16(1).u16(4).u16(1).u16(2).u16(3).u16(4);
    }
    w.0
}

fn joining_font(gsub: Vec<u8>) -> Vec<u8> {
    let mut font = common::sample_truetype();
    font.common.extra = vec![(*b"GSUB", gsub)];
    font.common.cmap = vec![('ا', 1), ('ب', 2), ('ت', 3), ('د', 4)];
    font.common.advances = vec![500; 17];
    font.glyphs = vec![Glyph::Empty];
    for (left, right) in [(100, 400), (100, 500), (0, 400), (0, 500)] {
        for top in [700, 300, 500, 400] {
            font.glyphs.push(Glyph::Simple(vec![vec![
                (left, 0, true),
                (left, top, true),
                (right, top, true),
                (right, 0, true),
            ]]));
        }
    }
    font.build()
}

fn serialize(font: &[u8]) -> Vec<u8> {
    let mut builder = Builder::new();
    for word in WORDS {
        let page = builder.add_page(240., 100.).unwrap();
        builder
            .arabic_text(page, font, 100., [200., 10.], [0.; 3], word)
            .unwrap();
    }
    builder.save().unwrap()
}

#[test]
fn logical_order_and_connected_outlines() {
    let bytes = serialize(&joining_font(substitutions()));
    let doc = Document::load(&bytes).unwrap();
    for (page, word) in (1..).zip(WORDS) {
        assert_eq!(pdfc_text::extract_text(&doc, page).unwrap(), word);
        let glyphs = pdfc_text::extract_page(&doc, page).unwrap();
        assert_eq!(glyphs.len(), word.chars().count());
        for ((g, ch), x) in glyphs.iter().zip(word.chars()).zip([150., 100., 50.]) {
            assert_eq!(g.text, ch.to_string());
            assert!((g.matrix.e - x).abs() < 0.001);
            assert!((g.matrix.f - 10.).abs() < 0.001);
        }
        let image = pdfc_render::render_page(&doc, page, 1.).unwrap();
        for x in 45..205 {
            let filled = match word {
                "ب" => (160..190).contains(&x),
                "باب" => (60..90).contains(&x) || (110..190).contains(&x),
                _ => (60..190).contains(&x),
            };
            assert_eq!(
                image.pixel(x, 75),
                Some(if filled { [0, 0, 0, 255] } else { [255; 4] }),
                "{word} at {x}"
            );
        }
        assert_eq!(
            image.pixel(125, 50),
            Some(if page >= 3 { [0, 0, 0, 255] } else { [255; 4] })
        );
    }
}

#[test]
fn failures_do_not_paint() {
    let mut builder = Builder::new();
    let page = builder.add_page(240., 100.).unwrap();
    let mut draw =
        |font: &[u8], word: &str| builder.arabic_text(page, font, 100., [200., 10.], [0.; 3], word);
    let font = joining_font(substitutions());
    for word in ["", "بA", "بَ", "لا", "ب ب", "ب\u{200d}ب"] {
        assert!(draw(&font, word).is_err());
    }
    let mut missing = substitutions();
    // Expose only fina and init in the default language system.
    missing[26..28].copy_from_slice(&2u16.to_be_bytes());
    assert!(draw(&joining_font(missing), "ببب").is_err());
    let mut broken = substitutions();
    broken.pop();
    assert!(draw(&joining_font(broken), "بتب").is_err());
    assert!(
        builder
            .arabic_text(page, &font, 100., [-999_910., 10.], [0.; 3], "بد")
            .is_err()
    );
    let bytes = builder.save().unwrap();
    let doc = Document::load(&bytes).unwrap();
    assert!(pdfc_text::extract_page(&doc, 1).unwrap().is_empty());
    let image = pdfc_render::render_page(&doc, 1, 1.).unwrap();
    assert!((0..240).all(|x| image.pixel(x, 75) == Some([255; 4])));
}

// HarfBuzz 15.2.0, hb-shape --script=arab --direction=rtl --utf8-clusters
// --no-glyph-names. Reverse the output tuples to match PDF content order.
fn check_word_metrics(data: &[u8], expected: [&[(u16, i32)]; 4]) {
    let face = Face::parse(data, Limits::default()).unwrap();
    let bytes = serialize(data);
    let doc = Document::load(&bytes).unwrap();
    for ((page, word), tuples) in (1..).zip(WORDS).zip(expected) {
        let run = pdfc_shape::shape_arabic(&face, word).unwrap();
        let glyphs = pdfc_text::extract_page(&doc, page).unwrap();
        assert_eq!(pdfc_text::extract_text(&doc, page).unwrap(), word);
        assert_eq!(glyphs.len(), tuples.len());
        assert_eq!(run.glyphs.len(), tuples.len());
        let mut pen = 0;
        for (index, ((g, pdf), &(id, advance))) in
            run.glyphs.iter().zip(glyphs).zip(tuples).enumerate()
        {
            pen -= advance;
            assert_eq!(
                (g.glyph.0, g.x_advance, g.x, g.y),
                (id, advance, i64::from(pen), 0)
            );
            assert_eq!(g.cluster, 2 * index..2 * index + 2);
            let x = 200. + 100. * f64::from(pen) / f64::from(face.units_per_em());
            assert!((f64::from(pdf.matrix.e) - x).abs() < 0.001);
        }
        let image = pdfc_render::render_page(&doc, page, 1.).unwrap();
        assert!((0..100).any(|y| (0..200).any(|x| image.pixel(x, y) == Some([0, 0, 0, 255]))));
    }
}

#[test]
fn synthetic_harfbuzz_metrics() {
    check_word_metrics(
        &joining_font(substitutions()),
        [
            &[(2, 500)],
            &[(10, 500), (14, 500), (6, 500)],
            &[(10, 500), (15, 500), (6, 500)],
            &[(10, 500), (5, 500), (2, 500)],
        ],
    );
}

// DejaVu Sans SHA-256 abdc775b21b1bc470d50c97e790d276f2054b7504e56e5bd3e64f48d68582322.
#[test]
#[ignore = "set PDFC_DEJAVU_SANS to the reference DejaVuSans.ttf"]
fn dejavu_harfbuzz_metrics() {
    let data = std::fs::read(std::env::var_os("PDFC_DEJAVU_SANS").unwrap()).unwrap();
    check_word_metrics(
        &data,
        [
            &[(1366, 1928)],
            &[(5259, 570), (5260, 618), (5258, 2011)],
            &[(5259, 570), (5266, 618), (5258, 2011)],
            &[(5259, 570), (5256, 624), (1366, 1928)],
        ],
    );
}

#[test]
fn repeated_words_share_one_page_font() {
    let font = joining_font(substitutions());
    let mut builder = Builder::new();
    for count in [32, 33, 64, 65] {
        let page = builder.add_page(600., 400.).unwrap();
        for i in 0..count {
            let right = [
                550. - 40. * f64::from(i % 10),
                350. - 40. * f64::from(i / 10),
            ];
            builder
                .arabic_text(page, &font, 20., right, [0.; 3], "ب")
                .unwrap();
        }
    }
    let bytes = builder.save().unwrap();
    let doc = Document::load(&bytes).unwrap();
    for id in doc.page_ids() {
        let resources = doc
            .get_dictionary(id)
            .unwrap()
            .get_deref(b"Resources", &doc)
            .unwrap()
            .as_dict()
            .unwrap();
        assert_eq!(
            resources
                .get_deref(b"Font", &doc)
                .unwrap()
                .as_dict()
                .unwrap()
                .len(),
            1
        );
    }
    for (page, count) in (1..).zip([32, 33, 64, 65]) {
        let text = pdfc_text::extract_text(&doc, page).unwrap();
        assert_eq!(text.matches('ب').count(), count);
        let image = pdfc_render::render_page(&doc, page, 1.).unwrap();
        assert_eq!(image.pixel(545, 47), Some([0, 0, 0, 255]));
    }
}

fn bidi_font() -> Vec<u8> {
    let mut font = common::sample_truetype();
    font.common.extra = vec![(*b"GSUB", substitutions())];
    // Map Arabic letters (1..=4), joining forms (5..=16), then ASCII A, B, space, 1, 2, (, ), fatha.
    font.common.cmap = vec![
        ('ا', 1),
        ('ب', 2),
        ('ت', 3),
        ('د', 4),
        ('A', 17),
        ('B', 18),
        (' ', 19),
        ('1', 20),
        ('2', 21),
        ('(', 22),
        (')', 23),
        ('\u{064e}', 24),
    ];
    font.common.advances = vec![500; 25];
    font.common.advances[24] = 0; // fatha mark has zero advance
    font.glyphs = vec![Glyph::Empty];
    for (left, right) in [(100, 400), (100, 500), (0, 400), (0, 500)] {
        for top in [700, 300, 500, 400] {
            font.glyphs.push(Glyph::Simple(vec![vec![
                (left, 0, true),
                (left, top, true),
                (right, top, true),
                (right, 0, true),
            ]]));
        }
    }
    // Glyphs 17..=23 (ASCII + parens)
    for _ in 17..=23 {
        font.glyphs.push(Glyph::Simple(vec![vec![
            (50, 0, true),
            (50, 600, true),
            (450, 600, true),
            (450, 0, true),
        ]]));
    }
    // Glyph 24 (fatha mark above baseline: y in 750..850)
    font.glyphs.push(Glyph::Simple(vec![vec![
        (150, 750, true),
        (150, 850, true),
        (350, 850, true),
        (350, 750, true),
    ]]));
    font.build()
}

#[test]
fn draw_layout_bidi_arabic_marks_and_mirrored_parens() {
    let data = bidi_font();
    let face = Face::parse(&data, Limits::DEFAULT).unwrap();
    let opts = ExtractOptions { actual_text: true };

    let cases = [
        ("A ب12ب", Direction::Auto),
        ("AببB", Direction::Auto),
        ("ب(ب)", Direction::Rtl),
        ("(A) ب(ب)", Direction::Ltr),
        ("ب\u{064e}اب", Direction::Rtl),
    ];

    let mut builder = Builder::new();
    for (text, dir) in cases {
        let page = builder.add_page(400., 120.).unwrap();
        let runs = pdfc_shape::shape_bidi(&face, text, dir, &[]).unwrap();
        builder
            .draw_layout(
                page,
                &face,
                TextLayout::from_runs(text, &runs),
                [20., 20.],
                40.,
                [0.; 3],
            )
            .unwrap();
    }

    // Reuse check: draw two lines with mirrored parens on one page -> shares one font subset.
    let p_reuse = builder.add_page(400., 140.).unwrap();
    let r_ltr = pdfc_shape::shape_bidi(&face, "(A)", Direction::Ltr, &[]).unwrap();
    let r_rtl = pdfc_shape::shape_bidi(&face, "()", Direction::Rtl, &[]).unwrap();
    builder
        .draw_layout(
            p_reuse,
            &face,
            TextLayout::from_runs("(A)", &r_ltr),
            [20., 80.],
            24.,
            [0.; 3],
        )
        .unwrap();
    builder
        .draw_layout(
            p_reuse,
            &face,
            TextLayout::from_runs("()", &r_rtl),
            [20., 30.],
            24.,
            [0.; 3],
        )
        .unwrap();

    let bytes = builder.save().unwrap();
    let doc = Document::load(&bytes).unwrap();
    for (index, (expected, _)) in cases.iter().enumerate() {
        let page = (index + 1) as u32;
        assert_eq!(
            pdfc_text::extract_text_with(&doc, page, opts).unwrap(),
            *expected,
            "page {page}"
        );
        let img = pdfc_render::render_page(&doc, page, 1.).unwrap();
        assert!(
            (0..120).any(|y| (0..400).any(|x| img.pixel(x, y) == Some([0, 0, 0, 255]))),
            "page {page} had no ink"
        );
    }

    // Verify mirrored parens page reused a single font subset and recovered exact text.
    let res = doc
        .get_dictionary(doc.page_ids()[p_reuse])
        .unwrap()
        .get_deref(b"Resources", &doc)
        .unwrap()
        .as_dict()
        .unwrap();
    assert_eq!(
        res.get_deref(b"Font", &doc)
            .unwrap()
            .as_dict()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        pdfc_text::extract_text_with(&doc, (p_reuse + 1) as u32, opts).unwrap(),
        "(A)\n()"
    );
}

#[test]
#[ignore = "requires /tmp/pdfc-ref-codecs/bin/python, DejaVuSans and Kohinoor fonts"]
fn draw_layout_real_fonts_and_pymupdf() {
    let dejavu_path = std::env::var("PDFC_DEJAVU_SANS")
        .unwrap_or_else(|_| "/tmp/pfast/fonts/truetype/dejavu/DejaVuSans.ttf".into());
    let dejavu_bytes = std::fs::read(&dejavu_path).unwrap();
    let dejavu = Face::parse(&dejavu_bytes, Limits::DEFAULT).unwrap();

    let devanagari_bytes = std::fs::read("/System/Library/Fonts/Kohinoor.ttc").unwrap();
    let devanagari = Face::parse(&devanagari_bytes, Limits::DEFAULT).unwrap();

    let bangla_bytes = std::fs::read("/System/Library/Fonts/KohinoorBangla.ttc").unwrap();
    let bangla = Face::parse(&bangla_bytes, Limits::DEFAULT).unwrap();

    let cases: [(&Face<'_>, &str, Direction); 6] = [
        (&dejavu, "سَلَام ب\u{651}\u{650}ي پچژ", Direction::Rtl),
        (&dejavu, "A אב12גד", Direction::Auto),
        (&dejavu, "AאבB", Direction::Auto),
        (&dejavu, "x\u{301}\u{323} fi", Direction::Ltr),
        (&devanagari, "कि क्षि र्क क्र क्ति", Direction::Ltr),
        (&bangla, "কি কে ক্ষি কো কৌ র্ক", Direction::Ltr),
    ];

    let mut builder = Builder::new();
    for (face, text, dir) in cases {
        let page = builder.add_page(400., 120.).unwrap();
        let para = pdfc_shape::shape_paragraph(
            face,
            text,
            ParagraphOptions {
                direction: dir,
                features: &[],
            },
        )
        .unwrap();
        builder
            .draw_layout(
                page,
                face,
                TextLayout::from_layout(text, &para, 36.),
                [20., 40.],
                24.,
                [0.; 3],
            )
            .unwrap();
    }

    let bytes = builder.save().unwrap();
    let doc = Document::load(&bytes).unwrap();
    let opts = ExtractOptions { actual_text: true };
    for (index, (_, expected, _)) in cases.iter().enumerate() {
        let page = (index + 1) as u32;
        assert_eq!(
            pdfc_text::extract_text_with(&doc, page, opts).unwrap(),
            *expected,
            "pdfc-text page {page}"
        );
        let img = pdfc_render::render_page(&doc, page, 1.).unwrap();
        assert!(
            (0..120).any(|y| (0..400).any(|x| img.pixel(x, y) == Some([0, 0, 0, 255]))),
            "pdfc-render page {page} blank"
        );
    }

    // Independent verification via PyMuPDF: render every page and check text extraction.
    let pdf_path = std::env::temp_dir().join("pdfc-typeint-pymupdf-check.pdf");
    std::fs::write(&pdf_path, &bytes).unwrap();
    let script = r#"
import sys, fitz
doc = fitz.open(sys.argv[1])
assert len(doc) == 6, f"expected 6 pages, got {len(doc)}"
for i, page in enumerate(doc):
    pix = page.get_pixmap()
    ink = sum(1 for j in range(0, len(pix.samples), 3) if pix.samples[j:j+3] != b'\xff\xff\xff')
    assert ink > 20, f"page {i+1} rendered too few ink pixels: {ink}"
    print(f"PAGE {i+1}: ink={ink} text={page.get_text().strip()!r}")
"#;
    let out = std::process::Command::new("/tmp/pdfc-ref-codecs/bin/python")
        .args(["-c", script, pdf_path.to_str().unwrap()])
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&pdf_path);
    assert!(
        out.status.success(),
        "PyMuPDF failed: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    // Check exact text in PyMuPDF output across Arabic, Hebrew/bidi, Latin marks, Devanagari, Bengali.
    assert!(stdout.contains("سَلَام"), "{stdout}");
    assert!(stdout.contains("x\u{301}\u{323} fi"), "{stdout}");
    assert!(stdout.contains("कि क्षि र्क क्र क्ति"), "{stdout}");
    assert!(stdout.contains("কি কে ক্ষি কো কৌ র্ক"), "{stdout}");
}
