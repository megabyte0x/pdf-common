//! Hostile, truncated and random inputs: model files and images must give
//! errors, never panics, and never allocate past the limits.
#![allow(missing_docs, clippy::expect_used, clippy::unwrap_used)]

mod common;

use common::{Rng, bar_glyph_model, bars_page, render_bar_page, synthetic_model};
use pdfc_ocr::{
    GrayImage, Lexicon, LexiconLimits, Limits, Model, ORIENTATION_SAMPLE_LINES_MAX, OcrError,
    Options, Orientation, OrientationOptions, Rotation, decode_image, recognize_with,
};

#[test]
fn every_truncation_of_a_model_fails_cleanly() {
    let bytes = synthetic_model(3);
    assert!(Model::from_bytes(&bytes).is_ok());
    // The version string comes last and its length is implied by the end
    // of the file, so cutting into it only shortens it.
    let version_start = bytes.len() - "synthetic".len();
    for len in 0..bytes.len() {
        let result = Model::from_bytes(&bytes[..len]);
        if len < version_start {
            assert!(result.is_err(), "prefix of {len} bytes");
        } else {
            assert_eq!(
                result.expect("whole network").version(),
                &"synthetic"[..len - version_start]
            );
        }
    }
}

#[test]
fn corrupted_models_never_panic() {
    let bytes = synthetic_model(5);
    let mut rng = Rng::new(11);
    for _ in 0..3000 {
        let mut damaged = bytes.clone();
        for _ in 0..=rng.below(4) {
            let at = rng.below(damaged.len() as u64) as usize;
            damaged[at] = rng.byte();
        }
        let _ = Model::from_bytes(&damaged);
    }
}

#[test]
fn random_bytes_are_not_a_model() {
    let mut rng = Rng::new(17);
    for len in [0usize, 1, 4, 12, 100, 1000, 10_000] {
        let data: Vec<u8> = (0..len).map(|_| rng.byte()).collect();
        assert!(Model::from_bytes(&data).is_err());
    }
}

#[test]
fn hostile_container_headers() {
    // Huge entry count, negative count, offsets past the end, offsets that
    // overlap or go backwards, and a big-endian count.
    let mut huge = i32::MAX.to_le_bytes().to_vec();
    huge.extend_from_slice(&[0; 64]);
    assert!(Model::from_bytes(&huge).is_err());
    assert!(Model::from_bytes(&(-5i32).to_le_bytes()).is_err());
    let big_endian = 24i32.to_be_bytes();
    assert!(Model::from_bytes(&big_endian).is_err());
    let mut past_end = 24i32.to_le_bytes().to_vec();
    for i in 0..24 {
        let offset: i64 = if i == 17 { 1 << 40 } else { -1 };
        past_end.extend_from_slice(&offset.to_le_bytes());
    }
    assert!(Model::from_bytes(&past_end).is_err());
    let mut backwards = 24i32.to_le_bytes().to_vec();
    for i in 0..24i64 {
        let offset: i64 = if i == 17 {
            300
        } else if i == 21 {
            250
        } else {
            -1
        };
        backwards.extend_from_slice(&offset.to_le_bytes());
    }
    backwards.resize(400, 0);
    assert!(Model::from_bytes(&backwards).is_err());
}

#[test]
fn a_model_without_an_lstm_is_reported_missing() {
    let mut bytes = 24i32.to_le_bytes().to_vec();
    for i in 0..24i64 {
        let offset: i64 = if i == 23 { 4 + 8 * 24 } else { -1 };
        bytes.extend_from_slice(&offset.to_le_bytes());
    }
    bytes.extend_from_slice(b"legacy only");
    assert!(matches!(
        Model::from_bytes(&bytes),
        Err(OcrError::MissingComponent(_))
    ));
}

fn pnm(magic: &str, width: u32, height: u32, maxval: Option<u32>, body: &[u8]) -> Vec<u8> {
    let mut out = format!("{magic}\n# comment\n{width} {height}\n").into_bytes();
    if let Some(m) = maxval {
        out.extend_from_slice(format!("{m}\n").as_bytes());
    }
    out.extend_from_slice(body);
    out
}

/// A PNG with one IDAT, filter type 0 on every row.
fn png(width: u32, height: u32, color_type: u8, depth: u8, raw_rows: &[u8]) -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut crc = pdfc_flate::Crc32::new();
        crc.update(&kind);
        crc.update(data);
        out.extend_from_slice(&kind);
        out.extend_from_slice(data);
        out.extend_from_slice(&crc.finalize().to_be_bytes());
    }
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = width.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[depth, color_type, 0, 0, 0]);
    chunk(&mut out, *b"IHDR", &ihdr);
    chunk(&mut out, *b"IDAT", &pdfc_flate::zlib_compress(raw_rows, 6));
    chunk(&mut out, *b"IEND", &[]);
    out
}

#[test]
fn valid_small_images_decode() {
    let limits = Limits::default();
    let gray = decode_image(
        &pnm("P5", 3, 2, Some(255), &[0, 50, 100, 150, 200, 250]),
        &limits,
    )
    .expect("pgm");
    assert_eq!(gray.pixels(), &[0, 50, 100, 150, 200, 250]);
    let bitmap = decode_image(&pnm("P1", 3, 1, None, b"1 0 1"), &limits).expect("pbm");
    assert_eq!(bitmap.pixels(), &[0, 255, 0]);
    let rows = [0u8, 10, 20, 30, 0, 40, 50, 60];
    let image = decode_image(&png(3, 2, 0, 8, &rows), &limits).expect("png");
    assert_eq!(image.pixels(), &[10, 20, 30, 40, 50, 60]);
}

#[test]
fn hostile_image_headers_fail_cleanly() {
    let limits = Limits::default();
    let cases = [
        pnm("P5", 70_000, 70_000, Some(255), &[]),
        pnm("P5", 0, 5, Some(255), &[]),
        pnm("P5", 4, 4, Some(0), &[0; 16]),
        pnm("P5", 4, 4, Some(70_000), &[0; 16]),
        pnm("P5", 4, 4, Some(255), &[0; 3]),
        pnm("P6", 2, 2, Some(255), &[0; 5]),
        pnm("P2", 2, 2, Some(255), b"1 2 3"),
        pnm("P2", 2, 2, Some(255), b"1 2 3 999"),
        b"P5 99999999999999999999 1 255\n".to_vec(),
        png(60_000, 60_000, 0, 8, &[0; 10]),
        png(4, 4, 0, 8, &[0; 3]),
        png(4, 4, 7, 8, &[0; 20]),
        png(4, 4, 0, 3, &[0; 20]),
        png(0, 4, 0, 8, &[]),
        b"\x89PNG\r\n\x1a\n".to_vec(),
        Vec::new(),
        b"GIF89a".to_vec(),
    ];
    for (i, data) in cases.iter().enumerate() {
        assert!(decode_image(data, &limits).is_err(), "case {i}");
    }
    let small = Limits {
        image_pixels_max: 100,
        ..Limits::default()
    };
    let rows = vec![0u8; 21 * 20];
    assert!(matches!(
        decode_image(&png(20, 20, 0, 8, &rows), &small),
        Err(OcrError::LimitExceeded { .. })
    ));
}

#[test]
fn damaged_and_random_images_never_panic() {
    let limits = Limits::default();
    let mut rows = Vec::new();
    for y in 0..16u8 {
        rows.push(y % 5);
        rows.extend((0..48u8).map(|x| x.wrapping_mul(y)));
    }
    let samples = [
        png(16, 16, 2, 8, &rows),
        pnm("P5", 16, 16, Some(255), &[128; 256]),
        pnm("P6", 4, 4, Some(65535), &[7; 96]),
    ];
    let mut rng = Rng::new(23);
    for sample in &samples {
        for len in 0..sample.len() {
            let _ = decode_image(&sample[..len], &limits);
        }
        for _ in 0..1500 {
            let mut damaged = sample.clone();
            for _ in 0..=rng.below(3) {
                let at = rng.below(damaged.len() as u64) as usize;
                damaged[at] = rng.byte();
            }
            let _ = decode_image(&damaged, &limits);
        }
    }
    for len in [0usize, 8, 33, 500] {
        let data: Vec<u8> = (0..len).map(|_| rng.byte()).collect();
        let _ = decode_image(&data, &limits);
    }
}

#[test]
fn lexicon_limits_and_hostile_inputs_fail_without_partial_state() {
    // Exact word limit passes; one beyond fails with LimitExceeded.
    let word_cap = LexiconLimits {
        words_max: 3,
        nodes_max: 64,
        word_chars_max: 16,
    };
    let mut builder = Lexicon::builder(word_cap);
    for w in ["one", "one", "two", "three"] {
        builder.insert(w).expect("within cap");
    }
    let nodes_before = builder.node_count();
    assert!(matches!(
        builder.insert("four"),
        Err(OcrError::LimitExceeded {
            what: "lexicon word count",
            value: 4,
            limit: 3
        })
    ));
    assert_eq!(builder.word_count(), 3);
    assert_eq!(builder.node_count(), nodes_before);
    let lex = builder.build().expect("builder still consistent");
    assert_eq!(lex.word_count(), 3);
    assert!(!lex.contains("four"));

    // Exact node cap passes; one beyond fails and leaves zero orphan nodes.
    // Root(1) + "ab"(2) = 3 nodes exact.
    let node_cap = LexiconLimits {
        words_max: 10,
        nodes_max: 3,
        word_chars_max: 16,
    };
    let mut nb = Lexicon::builder(node_cap);
    nb.insert("ab").expect("exact node cap");
    assert_eq!(nb.node_count(), 3);
    assert!(matches!(
        nb.insert("ac"),
        Err(OcrError::LimitExceeded {
            what: "lexicon trie nodes",
            value: 4,
            limit: 3
        })
    ));
    assert_eq!(nb.node_count(), 3);
    // Prefix "a" requires 0 new nodes, so it still fits after the failed insert!
    nb.insert("a").expect("existing prefix node fits");
    assert_eq!(nb.word_count(), 2);

    // Zero node cap rejects even building an empty lexicon.
    let zero_nodes = LexiconLimits {
        nodes_max: 0,
        ..LexiconLimits::default()
    };
    assert!(matches!(
        Lexicon::from_words::<[&str; 0], &str>([], &zero_nodes),
        Err(OcrError::LimitExceeded {
            what: "lexicon trie nodes",
            ..
        })
    ));

    // Unicode lowercase expansion ('İ' -> 2 scalar values) is bounded by word_chars_max.
    let char_cap = LexiconLimits {
        words_max: 10,
        nodes_max: 64,
        word_chars_max: 1,
    };
    assert!(matches!(
        Lexicon::from_words(["\u{0130}"], &char_cap),
        Err(OcrError::LimitExceeded {
            what: "lexicon word length",
            value: 2,
            limit: 1
        })
    ));

    // Malformed words and invalid bonus weights return Invalid.
    let default_limits = LexiconLimits::default();
    for bad in ["", " ", "a b", "a\tb", "a\nb"] {
        assert!(
            matches!(
                Lexicon::from_words([bad], &default_limits),
                Err(OcrError::Invalid(_))
            ),
            "bad word {bad:?}"
        );
    }
    for (wb, pb) in [
        (f32::NAN, 0.0),
        (f32::INFINITY, 0.0),
        (-1.0, 0.0),
        (25.0, 0.0),
        (1.0, -0.1),
        (1.0, 1.5),
    ] {
        assert!(matches!(
            Lexicon::builder(default_limits)
                .word_bonus(wb)
                .prefix_bonus(pb)
                .build(),
            Err(OcrError::Invalid(_))
        ));
    }
}

#[test]
fn orientation_caps_and_hostile_images_never_panic() {
    let model = Model::from_bytes(&bar_glyph_model()).expect("bar model");
    let limits = Limits::default();
    let (w, h, px, _) = render_bar_page(&["can band"]);
    let img = GrayImage::from_luma(w, h, px, &limits).expect("image");

    // Exact sample_lines_max passes; one beyond fails with LimitExceeded.
    let at_cap = Orientation::Auto(OrientationOptions {
        sample_lines_max: ORIENTATION_SAMPLE_LINES_MAX,
        ..OrientationOptions::default()
    });
    assert!(recognize_with(&model, &img, &Options::default(), None, at_cap).is_ok());
    let over_cap = Orientation::Auto(OrientationOptions {
        sample_lines_max: ORIENTATION_SAMPLE_LINES_MAX + 1,
        ..OrientationOptions::default()
    });
    assert!(matches!(
        recognize_with(&model, &img, &Options::default(), None, over_cap),
        Err(OcrError::LimitExceeded { .. })
    ));

    // Invalid OrientationOptions fail with Invalid.
    for bad in [
        OrientationOptions {
            sample_lines_max: 0,
            ..OrientationOptions::default()
        },
        OrientationOptions {
            sample_pixels_max: 0,
            ..OrientationOptions::default()
        },
        OrientationOptions {
            tie_margin: f32::NAN,
            ..OrientationOptions::default()
        },
        OrientationOptions {
            tie_margin: -0.1,
            ..OrientationOptions::default()
        },
        OrientationOptions {
            tie_margin: 1.1,
            ..OrientationOptions::default()
        },
    ] {
        assert!(matches!(
            recognize_with(
                &model,
                &img,
                &Options::default(),
                None,
                Orientation::Auto(bad)
            ),
            Err(OcrError::Invalid(_))
        ));
    }

    // Tiny sample_pixels_max caps sampling cleanly and abstains instead of overflowing.
    let (_, rot) = recognize_with(
        &model,
        &img,
        &Options::default(),
        None,
        Orientation::Auto(OrientationOptions {
            sample_pixels_max: 1,
            ..OrientationOptions::default()
        }),
    )
    .expect("tiny pixel cap abstains");
    assert_eq!(rot, Rotation::None);

    // Hostile speckled grid (isolated 1-px dots, not 8-connected) enforces
    // components_max before speck removal during orientation detection.
    let specks = GrayImage::from_luma(
        80,
        80,
        (0..80 * 80)
            .map(|i| {
                if (i / 80) % 3 == 0 && (i % 80) % 3 == 0 {
                    0
                } else {
                    255
                }
            })
            .collect(),
        &limits,
    )
    .expect("specks");
    let tight_cc = Options {
        limits: Limits {
            components_max: 10,
            ..limits
        },
        ..Options::default()
    };
    assert!(matches!(
        recognize_with(&model, &specks, &tight_cc, None, Orientation::auto()),
        Err(OcrError::LimitExceeded { .. })
    ));

    // Tight lines_max is enforced during orientation detection.
    let bars = GrayImage::from_luma(400, 300, bars_page(400, 300, 0, 2), &limits).expect("bars");
    let tight_lines = Options {
        limits: Limits {
            lines_max: 2,
            ..limits
        },
        ..Options::default()
    };
    assert!(matches!(
        recognize_with(&model, &bars, &tight_lines, None, Orientation::auto()),
        Err(OcrError::LimitExceeded { .. })
    ));

    // Degenerate shapes with lexicon + auto orientation never panic.
    let lex = Lexicon::from_words(["can", "band"], &LexiconLimits::default()).expect("lexicon");
    for (dw, dh, dpx) in [
        (1u32, 1u32, vec![0u8]),
        (1, 1, vec![255]),
        (200, 2, vec![0; 400]),
        (2, 200, vec![255; 400]),
    ] {
        let degen = GrayImage::from_luma(dw, dh, dpx, &limits).expect("degen");
        let (page, _) = recognize_with(
            &model,
            &degen,
            &Options::default(),
            Some(&lex),
            Orientation::auto(),
        )
        .expect("degenerate runs");
        assert_eq!((page.width, page.height), (dw, dh));
    }
}
