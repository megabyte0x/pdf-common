//! Integration tests for invisible OCR text layers and OCR page helpers.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use pdfc_build::{
    Builder, Error, Font, OCR_WORD_BYTES_MAX, OCR_WORDS_MAX, OcrLayerReport, StandardFont,
};
use pdfc_core::Document;
use pdfc_ocr::{Block, Line, Page, Rect, Word};

type LineSpec<'a> = (&'a [(&'a str, u32, u32)], u32, u32);

fn page(lines: &[LineSpec<'_>]) -> Page {
    let mut built_lines = Vec::with_capacity(lines.len());
    let mut block_box = Rect::default();
    for &(words, y0, y1) in lines {
        let mut built_words = Vec::with_capacity(words.len());
        let mut line_box = Rect::default();
        for &(text, x0, x1) in words {
            let bbox = Rect::new(x0, y0, x1, y1);
            line_box = line_box.union(&bbox);
            built_words.push(Word {
                text: text.to_string(),
                bbox,
                confidence: 95.0,
            });
        }
        if line_box.is_empty() && y1 > y0 {
            line_box = Rect::new(0, y0, 1, y1);
        }
        block_box = block_box.union(&line_box);
        built_lines.push(Line {
            bbox: line_box,
            words: built_words,
        });
    }
    Page {
        width: 600,
        height: 200,
        blocks: vec![Block {
            bbox: block_box,
            lines: built_lines,
        }],
        skew_degrees: 0.0,
    }
}

fn white_png(w: u32, h: u32) -> Vec<u8> {
    let rgba = vec![255u8; w as usize * h as usize * 4];
    pdfc_png::encode(
        &rgba,
        w,
        h,
        &pdfc_png::EncodeOptions::new(pdfc_png::ColorType::Rgba),
    )
    .unwrap()
}

fn white_jpeg(w: u32, h: u32) -> Vec<u8> {
    let rgb = vec![255u8; w as usize * h as usize * 3];
    pdfc_jpeg::encode(
        &rgb,
        w,
        h,
        pdfc_jpeg::PixelFormat::Rgb8,
        &pdfc_jpeg::EncodeOptions::default(),
    )
    .unwrap()
}

fn sample_ocr_page() -> Page {
    page(&[
        (&[("Hello", 20, 120), ("world", 140, 250)], 20, 60),
        (&[("Second", 20, 150), ("line", 170, 240)], 100, 140),
    ])
}

#[test]
fn png_and_jpeg_page_text_round_trip() {
    let ocr = sample_ocr_page();
    let font = Font::from(StandardFont::Helvetica);

    for img in [white_png(600, 200), white_jpeg(600, 200)] {
        let mut builder = Builder::new();
        let (idx, report) = builder.add_ocr_page(&img, &ocr, 300.0, &font).unwrap();
        assert_eq!(idx, 0);
        assert_eq!(
            report,
            OcrLayerReport {
                placed: 4,
                unencodable: 0,
                empty: 0,
            }
        );

        let pdf_bytes = builder.save().unwrap();
        let doc = Document::load(&pdf_bytes).unwrap();
        let text = pdfc_text::extract_text(&doc, 1).unwrap();
        assert_eq!(text.trim_end(), "Hello world\nSecond line");
    }
}

#[test]
fn glyphs_cover_boxes() {
    let img = white_png(600, 200);
    let ocr = sample_ocr_page();
    let font = Font::from(StandardFont::Helvetica);

    let mut builder = Builder::new();
    builder.add_ocr_page(&img, &ocr, 300.0, &font).unwrap();
    let pdf_bytes = builder.save().unwrap();
    let doc = Document::load(&pdf_bytes).unwrap();

    let glyphs = pdfc_text::extract_page(&doc, 1).unwrap();
    assert!(!glyphs.is_empty());
    assert!(glyphs.iter().all(|g| g.mode == 3));

    let expected_x0 = 20.0_f32 * 72.0 / 300.0;
    assert!(
        (glyphs[0].matrix.e - expected_x0).abs() < 0.01,
        "first glyph x = {}, expected {}",
        glyphs[0].matrix.e,
        expected_x0
    );

    let hello_space_advance: f32 = glyphs[..6].iter().map(|g| g.advance.x).sum();
    let expected_span = (140.0_f32 - 20.0) * 72.0 / 300.0;
    assert!(
        (hello_space_advance - expected_span).abs() < 0.05,
        "Hello+space advance = {hello_space_advance}, expected {expected_span}"
    );

    let page_dict = doc.get_dictionary(doc.page_ids()[0]).unwrap();
    let media_box = page_dict.get(b"MediaBox").unwrap().as_array().unwrap();
    let coords: Vec<f64> = media_box.iter().map(|o| o.as_f64().unwrap()).collect();
    assert_eq!(coords, vec![0.0, 0.0, 144.0, 48.0]);
}

#[test]
fn unencodable_words_are_reported() {
    let img = white_png(600, 200);
    let ocr = page(&[(
        &[("Hello", 20, 120), ("日本", 140, 240), ("world", 260, 380)],
        20,
        60,
    )]);
    let font = Font::from(StandardFont::Helvetica);

    let mut builder = Builder::new();
    let (_, report) = builder.add_ocr_page(&img, &ocr, 300.0, &font).unwrap();
    assert_eq!(
        report,
        OcrLayerReport {
            placed: 2,
            unencodable: 1,
            empty: 0,
        }
    );

    let pdf_bytes = builder.save().unwrap();
    let doc = Document::load(&pdf_bytes).unwrap();
    let text = pdfc_text::extract_text(&doc, 1).unwrap();
    assert_eq!(text.trim_end(), "Hello world");
}

#[test]
fn empty_words_and_boxes() {
    let img = white_png(600, 200);
    let ocr = page(&[(
        &[
            ("Hello", 20, 120),
            ("  ", 130, 160),
            ("zero", 170, 170),
            ("world", 190, 290),
        ],
        20,
        60,
    )]);
    let font = Font::from(StandardFont::Helvetica);

    let mut builder = Builder::new();
    let (_, report) = builder.add_ocr_page(&img, &ocr, 300.0, &font).unwrap();
    assert_eq!(
        report,
        OcrLayerReport {
            placed: 2,
            unencodable: 0,
            empty: 2,
        }
    );
}

#[test]
fn limits() {
    let font = Font::from(StandardFont::Helvetica);

    let make_grid = |extra_word: bool| -> Page {
        let mut lines = Vec::with_capacity(200);
        for row in 0..200u32 {
            let y0 = row * 20;
            let y1 = y0 + 16;
            let count = if extra_word && row == 199 { 201 } else { 200 };
            let mut words = Vec::with_capacity(count);
            for col in 0..count as u32 {
                let x0 = col * 190;
                let x1 = x0 + 100;
                words.push(Word {
                    text: "a".to_string(),
                    bbox: Rect::new(x0, y0, x1, y1),
                    confidence: 90.0,
                });
            }
            lines.push(Line {
                bbox: Rect::new(0, y0, 40_000, y1),
                words,
            });
        }
        Page {
            width: 40_000,
            height: 4_000,
            blocks: vec![Block {
                bbox: Rect::new(0, 0, 40_000, 4_000),
                lines,
            }],
            skew_degrees: 0.0,
        }
    };

    let exact = make_grid(false);
    let mut b_ok = Builder::new();
    let p_ok = b_ok.add_page(1000.0, 100.0).unwrap();
    let report = b_ok
        .ocr_text_layer(p_ok, &exact, [0.0, 0.0, 1000.0, 100.0], &font)
        .unwrap();
    assert_eq!(report.placed, OCR_WORDS_MAX);

    let over = make_grid(true);
    let mut b_over = Builder::new();
    let p_over = b_over.add_page(1000.0, 100.0).unwrap();
    let err = b_over.ocr_text_layer(p_over, &over, [0.0, 0.0, 1000.0, 100.0], &font);
    assert!(matches!(err, Err(Error::Limit("OCR words"))));

    let mut b_clean = Builder::new();
    let _ = b_clean.add_page(1000.0, 100.0).unwrap();
    assert_eq!(b_over.save().unwrap(), b_clean.save().unwrap());

    let ok_word = "x".repeat(OCR_WORD_BYTES_MAX);
    let p_word_ok = page(&[(&[(&ok_word, 10, 500)], 20, 60)]);
    let mut b_word_ok = Builder::new();
    let idx = b_word_ok.add_page(600.0, 200.0).unwrap();
    assert!(
        b_word_ok
            .ocr_text_layer(idx, &p_word_ok, [0.0, 0.0, 600.0, 200.0], &font)
            .is_ok()
    );

    let bad_word = "x".repeat(OCR_WORD_BYTES_MAX + 1);
    let p_word_bad = page(&[(&[(&bad_word, 10, 500)], 20, 60)]);
    let mut b_word_bad = Builder::new();
    let idx = b_word_bad.add_page(600.0, 200.0).unwrap();
    assert!(matches!(
        b_word_bad.ocr_text_layer(idx, &p_word_bad, [0.0, 0.0, 600.0, 200.0], &font),
        Err(Error::Limit("OCR word"))
    ));
}

#[test]
fn rejections() {
    let img = white_png(600, 200);
    let ocr = sample_ocr_page();
    let font = Font::from(StandardFont::Helvetica);

    for bad_dpi in [0.0, 2400.0001, f64::NAN] {
        let mut b = Builder::new();
        assert!(
            matches!(
                b.add_ocr_page(&img, &ocr, bad_dpi, &font),
                Err(Error::Invalid(_))
            ),
            "dpi {bad_dpi:?} should be rejected"
        );
    }

    let mut b_max = Builder::new();
    assert!(b_max.add_ocr_page(&img, &ocr, 2400.0, &font).is_ok());

    let mut wrong_size = sample_ocr_page();
    wrong_size.width = 601;
    let mut b_size = Builder::new();
    assert!(matches!(
        b_size.add_ocr_page(&img, &wrong_size, 300.0, &font),
        Err(Error::Invalid(_))
    ));
    assert!(matches!(b_size.save(), Err(Error::Invalid(msg)) if msg == "no pages"));

    let mut b_gif = Builder::new();
    assert!(matches!(
        b_gif.add_ocr_page(b"GIF89a", &ocr, 300.0, &font),
        Err(Error::Unsupported(_))
    ));

    let mut oob = sample_ocr_page();
    oob.blocks[0].lines[0].words[0].bbox.x1 = oob.width + 1;
    let mut b_oob = Builder::new();
    let idx = b_oob.add_page(144.0, 48.0).unwrap();
    assert!(matches!(
        b_oob.ocr_text_layer(idx, &oob, [0.0, 0.0, 144.0, 48.0], &font),
        Err(Error::Invalid(_))
    ));
}
