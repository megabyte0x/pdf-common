//! The whole pipeline on a small synthetic model: loading, every page
//! segmentation mode and option, output consistency, and limits.
#![allow(missing_docs, clippy::expect_used, clippy::unwrap_used)]

mod common;

use common::{
    CHARSET, INPUT_HEIGHT, bar_glyph_model, bars_page, render_bar_page, synthetic_model,
    word_error_rate,
};
use pdfc_ocr::layout::PageSegMode;
use pdfc_ocr::preprocess::{self, Rotation};
use pdfc_ocr::{
    Binarization, Decoder, GrayImage, Lexicon, LexiconLimits, Limits, Model, OcrError, Options,
    Orientation, OrientationOptions, Page, Rect, recognize, recognize_with,
};

fn model() -> Model {
    Model::from_bytes(&synthetic_model(7)).expect("synthetic model loads")
}

fn check_page(page: &Page, width: u32, height: u32) {
    assert_eq!((page.width, page.height), (width, height));
    for block in &page.blocks {
        assert!(block.bbox.x1 <= width && block.bbox.y1 <= height);
        for line in &block.lines {
            for word in &line.words {
                assert_ne!(word.text, "");
                assert!(word.bbox.x0 <= word.bbox.x1 && word.bbox.x1 <= width);
                assert!(word.bbox.y0 <= word.bbox.y1 && word.bbox.y1 <= height);
                assert!((0.0..=100.0).contains(&word.confidence));
                for c in word.text.chars() {
                    assert!(
                        c == ' ' || CHARSET.contains(&c.to_string().as_str()),
                        "{c:?}"
                    );
                }
            }
        }
    }
    let hocr = page.to_hocr();
    assert!(hocr.contains("ocr_page") && hocr.ends_with("</html>\n"));
    let words = page.words().count();
    assert_eq!(hocr.matches("class='ocrx_word'").count(), words);
    let mean = page.mean_confidence();
    assert!(mean.is_finite() && (0.0..=100.0).contains(&mean));
}

#[test]
fn synthetic_model_metadata() {
    let m = model();
    assert_eq!(m.input_height(), INPUT_HEIGHT as usize);
    assert_eq!(m.output_classes(), CHARSET.len() + 1);
    assert_eq!(m.charset_len(), CHARSET.len());
    assert_eq!(m.version(), "synthetic");
    assert!(m.spec().starts_with("[1,8,0,1"));
}

#[test]
fn every_mode_and_option_runs() {
    let m = model();
    let (width, height) = (400, 160);
    let image = GrayImage::from_luma(
        width,
        height,
        bars_page(width, height, 20, 3),
        &Limits::default(),
    )
    .expect("image");
    let modes = [
        PageSegMode::Auto,
        PageSegMode::SingleBlock,
        PageSegMode::SingleLine,
    ];
    let binarizations = [
        Binarization::Otsu,
        Binarization::Sauvola {
            half_window: 15,
            k: 0.3,
        },
    ];
    for mode in modes {
        for binarization in binarizations {
            for decoder in [Decoder::Greedy, Decoder::Beam(4)] {
                for threads in [1, 3] {
                    let options = Options {
                        mode,
                        binarization,
                        decoder,
                        threads,
                        ..Options::default()
                    };
                    let page = recognize(&m, &image, &options).expect("recognize");
                    check_page(&page, width, height);
                    assert_ne!(page.blocks.len(), 0, "{mode:?} finds the bars");
                }
            }
        }
    }
}

#[test]
fn threads_do_not_change_the_result() {
    let m = model();
    let (width, height) = (500, 220);
    let image = GrayImage::from_luma(
        width,
        height,
        bars_page(width, height, 0, 9),
        &Limits::default(),
    )
    .expect("image");
    let one = recognize(&m, &image, &Options::default()).expect("one thread");
    let four = recognize(
        &m,
        &image,
        &Options {
            threads: 4,
            ..Options::default()
        },
    )
    .expect("four threads");
    assert_eq!(one, four);
}

#[test]
fn degenerate_images_give_empty_or_valid_pages() {
    let m = model();
    let limits = Limits::default();
    let cases: Vec<(u32, u32, Vec<u8>)> = vec![
        (1, 1, vec![0]),
        (1, 1, vec![255]),
        (64, 64, vec![255; 64 * 64]),
        (64, 64, vec![0; 64 * 64]),
        (300, 2, vec![0; 600]),
        (2, 300, vec![0; 600]),
        (
            97,
            41,
            (0..97 * 41).map(|i| ((i * 7919) % 256) as u8).collect(),
        ),
        (
            120,
            80,
            (0..120 * 80)
                .map(|i| if (i / 120 + i % 120) % 2 == 0 { 0 } else { 255 })
                .collect(),
        ),
    ];
    for (width, height, pixels) in cases {
        let image = GrayImage::from_luma(width, height, pixels, &limits).expect("image");
        for mode in [PageSegMode::Auto, PageSegMode::SingleLine] {
            let page = recognize(
                &m,
                &image,
                &Options {
                    mode,
                    ..Options::default()
                },
            )
            .expect("recognize");
            check_page(&page, width, height);
        }
    }
    let blank = GrayImage::filled(200, 100, 255, &limits).expect("blank");
    let page = recognize(&m, &blank, &Options::default()).expect("blank page");
    assert_eq!((page.blocks.len(), page.text().as_str()), (0, ""));
}

#[test]
fn rotated_and_inverted_pages_run() {
    let m = model();
    let (width, height) = (400, 200);
    let mut pixels = bars_page(width, height, 5, 4);
    let image =
        GrayImage::from_luma(width, height, pixels.clone(), &Limits::default()).expect("image");
    let rotated = preprocess::rotate(&image, 3.0, 235);
    let page = recognize(&m, &rotated, &Options::default()).expect("rotated");
    check_page(&page, rotated.width(), rotated.height());
    for p in &mut pixels {
        *p = 255 - *p;
    }
    let inverted = GrayImage::from_luma(width, height, pixels, &Limits::default()).expect("image");
    let page = recognize(&m, &inverted, &Options::default()).expect("inverted");
    check_page(&page, width, height);
    assert_ne!(page.blocks.len(), 0);
}

#[test]
fn limits_are_enforced() {
    let bytes = synthetic_model(1);
    let tight = Limits {
        model_bytes_max: 100,
        ..Limits::default()
    };
    assert!(matches!(
        Model::from_bytes_with(&bytes, &tight),
        Err(OcrError::LimitExceeded { .. })
    ));
    let shallow = Limits {
        network_depth_max: 1,
        ..Limits::default()
    };
    assert!(matches!(
        Model::from_bytes_with(&bytes, &shallow),
        Err(OcrError::LimitExceeded { .. })
    ));
    let few_weights = Limits {
        weights_max: 10,
        ..Limits::default()
    };
    assert!(matches!(
        Model::from_bytes_with(&bytes, &few_weights),
        Err(OcrError::LimitExceeded { .. })
    ));
    let small_charset = Limits {
        unicharset_size_max: 2,
        ..Limits::default()
    };
    assert!(Model::from_bytes_with(&bytes, &small_charset).is_err());

    let m = model();
    let image_limits = Limits {
        image_pixels_max: 1000,
        ..Limits::default()
    };
    assert!(GrayImage::from_luma(100, 100, vec![0; 10_000], &image_limits).is_err());
    let image =
        GrayImage::from_luma(100, 100, vec![255; 10_000], &Limits::default()).expect("image");
    let options = Options {
        limits: image_limits,
        ..Options::default()
    };
    assert!(matches!(
        recognize(&m, &image, &options),
        Err(OcrError::LimitExceeded { .. })
    ));
    let (width, height) = (400, 300);
    let page = GrayImage::from_luma(
        width,
        height,
        bars_page(width, height, 0, 2),
        &Limits::default(),
    )
    .expect("page");
    let few_lines = Options {
        limits: Limits {
            lines_max: 2,
            ..Limits::default()
        },
        ..Options::default()
    };
    assert!(matches!(
        recognize(&m, &page, &few_lines),
        Err(OcrError::LimitExceeded { .. })
    ));
}

fn bar_model() -> Model {
    Model::from_bytes(&bar_glyph_model()).expect("bar glyph model loads")
}

/// Maps an upright ground-truth box into the coordinates of an image rotated
/// by `applied_to_input` (i.e. `rot.inverse()` when `rot` corrects it).
fn rotate_rect_forward(r: Rect, width: u32, height: u32, rot: Rotation) -> Rect {
    match rot {
        Rotation::None => r,
        Rotation::Cw90 => Rect::new(height - r.y1, r.x0, height - r.y0, r.x1),
        Rotation::Cw180 => Rect::new(width - r.x1, height - r.y1, width - r.x0, height - r.y0),
        Rotation::Cw270 => Rect::new(r.y0, width - r.x1, r.y1, width - r.x0),
    }
}

#[test]
fn lexicon_disambiguates_ambiguous_logits_retains_names_and_lowers_wer() {
    let m = bar_model();
    // Uppercase A/C/B are rendered with ambiguous mid-gray bits that tip raw
    // logits toward d/k/n; "kaba" and "dank" are crisp out-of-vocabulary names.
    let (width, height, pixels, _) = render_bar_page(&["cAn kaba bAnd", "dank Can naB"]);
    let image = GrayImage::from_luma(width, height, pixels, &Limits::default()).expect("image");
    let reference = "can kaba band\ndank can nab\n";

    let options = Options {
        deskew: false,
        ..Options::default()
    };
    let (plain_page, plain_rot) =
        recognize_with(&m, &image, &options, None, Orientation::Off).expect("plain recognize");
    assert_eq!(plain_rot, Rotation::None);
    let plain_text = plain_page.text();
    let wer_without = word_error_rate(reference, &plain_text);
    // Without the lexicon, the four ambiguous words are misread while the two
    // clear unknown names still decode accurately.
    assert!(
        wer_without >= 0.5,
        "expected ambiguous words to fail without lexicon, got {plain_text:?} (WER {wer_without})"
    );
    assert!(plain_text.contains("kaba"), "got {plain_text:?}");
    assert!(plain_text.contains("dank"), "got {plain_text:?}");

    let lexicon = Lexicon::from_words(
        ["can", "band", "nab", "cab", "bad", "cad"],
        &LexiconLimits::default(),
    )
    .expect("lexicon");
    let (lex_page, lex_rot) =
        recognize_with(&m, &image, &options, Some(&lexicon), Orientation::Off)
            .expect("lexicon recognize");
    assert_eq!(lex_rot, Rotation::None);
    let lex_text = lex_page.text();
    let wer_with = word_error_rate(reference, &lex_text);
    assert_eq!(lex_text, reference);
    assert!(
        wer_with < wer_without,
        "expected lexicon WER ({wer_with}) < baseline WER ({wer_without})"
    );
    // Out-of-vocabulary proper names must be retained verbatim.
    assert!(lex_text.contains("kaba"));
    assert!(lex_text.contains("dank"));
}

#[test]
fn orientation_detects_each_quarter_turn_and_maps_boxes_back() {
    let m = bar_model();
    let (width, height, pixels, expected_words) = render_bar_page(&["can band", "kaba nab"]);
    let upright = GrayImage::from_luma(width, height, pixels, &Limits::default()).expect("image");
    let lexicon =
        Lexicon::from_words(["can", "band", "nab"], &LexiconLimits::default()).expect("lexicon");
    let options = Options {
        deskew: false,
        ..Options::default()
    };

    for expected_fix in Rotation::ALL {
        // Rotate the upright page by expected_fix.inverse() so applying
        // expected_fix brings it upright again.
        let input = preprocess::rotate_quarter(&upright, expected_fix.inverse());
        let (page, detected) =
            recognize_with(&m, &input, &options, Some(&lexicon), Orientation::auto())
                .expect("recognize rotated");
        assert_eq!(detected, expected_fix, "failed to detect {expected_fix:?}");
        assert_eq!((page.width, page.height), (input.width(), input.height()));
        assert_eq!(page.text(), "can band\nkaba nab\n");

        let words: Vec<_> = page.words().collect();
        assert_eq!(words.len(), expected_words.len());
        for (word, (expected_text, raw_box)) in words.iter().zip(&expected_words) {
            assert_eq!(word.text, *expected_text);
            let upright_rect = Rect::new(raw_box[0], raw_box[1], raw_box[2], raw_box[3]);
            let expected_in_input =
                rotate_rect_forward(upright_rect, width, height, expected_fix.inverse());
            assert!(
                word.bbox.x0.abs_diff(expected_in_input.x0) <= 1
                    && word.bbox.y0.abs_diff(expected_in_input.y0) <= 1
                    && word.bbox.x1.abs_diff(expected_in_input.x1) <= 1
                    && word.bbox.y1.abs_diff(expected_in_input.y1) <= 1,
                "{expected_fix:?} word {expected_text}: got {:?}, expected {:?}",
                word.bbox,
                expected_in_input
            );
        }
    }
}

#[test]
fn orientation_and_deskew_invert_both_transforms_for_boxes() {
    let m = bar_model();
    let (width, height, pixels, expected_words) =
        render_bar_page(&["can band nab", "kaba can band"]);
    let upright = GrayImage::from_luma(width, height, pixels, &Limits::default()).expect("image");
    // Apply a 3° skew, then rotate 90° CCW so Cw90 brings it upright before deskewing.
    let skewed = preprocess::rotate(&upright, -3.0, 235);
    let input = preprocess::rotate_quarter(&skewed, Rotation::Cw270);
    let lexicon =
        Lexicon::from_words(["can", "band", "nab"], &LexiconLimits::default()).expect("lexicon");
    let options = Options {
        deskew: true,
        ..Options::default()
    };
    let (page, detected) =
        recognize_with(&m, &input, &options, Some(&lexicon), Orientation::auto())
            .expect("recognize skewed+rotated");
    assert_eq!(detected, Rotation::Cw90);
    assert!(
        page.skew_degrees.abs() >= 1.5,
        "expected deskew after quarter-turn, got {}°",
        page.skew_degrees
    );
    assert_eq!((page.width, page.height), (input.width(), input.height()));
    assert_eq!(page.words().count(), expected_words.len());
    // Every mapped word box must lie inside input bounds and cover actual dark
    // ink pixels in the skewed+rotated input image.
    for word in page.words() {
        assert!(word.bbox.x0 < word.bbox.x1 && word.bbox.x1 <= input.width());
        assert!(word.bbox.y0 < word.bbox.y1 && word.bbox.y1 <= input.height());
        let mut ink_pixels = 0u32;
        for y in word.bbox.y0..word.bbox.y1 {
            for x in word.bbox.x0..word.bbox.x1 {
                if input.get(x, y) < 128 {
                    ink_pixels += 1;
                }
            }
        }
        assert!(
            ink_pixels > 20,
            "word {:?} box {:?} missed ink in input image ({ink_pixels} dark px)",
            word.text,
            word.bbox
        );
    }
}

#[test]
fn orientation_abstains_on_blank_and_symmetric_pages() {
    let m = bar_model();
    let limits = Limits::default();
    let lexicon = Lexicon::from_words(["can"], &LexiconLimits::default()).expect("lexicon");

    // Blank light and dark pages abstain immediately.
    for fill in [255u8, 0u8] {
        let blank = GrayImage::filled(200, 120, fill, &limits).expect("blank");
        let (page, rot) = recognize_with(
            &m,
            &blank,
            &Options::default(),
            Some(&lexicon),
            Orientation::auto(),
        )
        .expect("blank page");
        assert_eq!(rot, Rotation::None);
        assert_eq!(page.text(), "");
        assert_eq!(page.blocks, [] as [pdfc_ocr::Block; 0]);
    }

    // A 180°-symmetric image produces identical scores at 0° and 180° (and
    // identical scores at 90° and 270°), so automatic detection must abstain.
    let (w, h) = (180u32, 180u32);
    let mut sym = vec![235u8; (w * h) as usize];
    for row in [50u32, 110] {
        for col in [40u32, 70, 100, 130] {
            for dy in 0..20 {
                for dx in 0..10 {
                    sym[((row + dy) * w + col + dx) as usize] = 25;
                }
            }
        }
    }
    let symmetric = GrayImage::from_luma(w, h, sym, &limits).expect("symmetric");
    assert_eq!(
        preprocess::rotate_quarter(&symmetric, Rotation::Cw180),
        symmetric
    );
    let (_, rot) = recognize_with(
        &model(),
        &symmetric,
        &Options {
            deskew: false,
            ..Options::default()
        },
        None,
        Orientation::auto(),
    )
    .expect("symmetric page");
    assert_eq!(rot, Rotation::None);

    // A tie_margin of 1.0 forces abstention even on an unmistakably rotated page.
    let (rw, rh, rpx, _) = render_bar_page(&["can band"]);
    let rotated = preprocess::rotate_quarter(
        &GrayImage::from_luma(rw, rh, rpx, &limits).expect("upright"),
        Rotation::Cw90,
    );
    let (_, abstained) = recognize_with(
        &m,
        &rotated,
        &Options {
            deskew: false,
            ..Options::default()
        },
        Some(&lexicon),
        Orientation::Auto(OrientationOptions {
            tie_margin: 1.0,
            ..OrientationOptions::default()
        }),
    )
    .expect("abstain");
    assert_eq!(abstained, Rotation::None);
}

#[test]
fn recognize_with_is_deterministic_across_threads() {
    let m = bar_model();
    let (width, height, pixels, _) = render_bar_page(&[
        "cAn kaba bAnd",
        "dank CAn nAB",
        "band can nab",
        "kaba dank can",
    ]);
    let upright = GrayImage::from_luma(width, height, pixels, &Limits::default()).expect("image");
    let rotated = preprocess::rotate_quarter(&upright, Rotation::Cw90);
    let lexicon =
        Lexicon::from_words(["can", "band", "nab"], &LexiconLimits::default()).expect("lexicon");

    let one = recognize_with(
        &m,
        &rotated,
        &Options {
            threads: 1,
            ..Options::default()
        },
        Some(&lexicon),
        Orientation::auto(),
    )
    .expect("single thread");
    let four = recognize_with(
        &m,
        &rotated,
        &Options {
            threads: 4,
            ..Options::default()
        },
        Some(&lexicon),
        Orientation::auto(),
    )
    .expect("four threads");
    assert_eq!(one, four);
    assert_eq!(one.1, Rotation::Cw270);
}
