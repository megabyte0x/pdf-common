//! Tests with a real `eng.traineddata` (`tessdata_fast`). They skip, with a
//! note, when no model is installed: set `PDFC_OCR_MODEL` to its path.
//! Recognition accuracy on rendered text is measured by the parity test in
//! `pdfc-bench`, which may read system fonts.
#![allow(missing_docs, clippy::expect_used, clippy::print_stderr)]

mod common;

use common::{Rng, bars_page, real_model_path, word_error_rate};
use pdfc_ocr::preprocess::{self, Rotation};
use pdfc_ocr::{
    GrayImage, Lexicon, LexiconLimits, Limits, Model, Options, Orientation, recognize_with,
};

fn load() -> Option<(Vec<u8>, Model)> {
    let Some(path) = real_model_path() else {
        eprintln!("skipped: no eng.traineddata found (set PDFC_OCR_MODEL)");
        return None;
    };
    let bytes = std::fs::read(path).expect("read model");
    let model = Model::from_bytes(&bytes).expect("model loads");
    Some((bytes, model))
}

#[test]
fn fast_english_model_shape() {
    let Some((_, model)) = load() else { return };
    assert_eq!(model.input_height(), 36);
    assert!(model.charset_len() > 90);
    assert!(model.output_classes() > 90);
    assert!(model.spec().starts_with("[1,36,0,1"));
}

#[test]
fn damaged_real_model_never_panics() {
    let Some((bytes, _)) = load() else { return };
    let mut rng = Rng::new(31);
    for _ in 0..40 {
        let len = rng.below(bytes.len() as u64) as usize;
        let _ = Model::from_bytes(&bytes[..len]);
        let mut damaged = bytes.clone();
        for _ in 0..8 {
            let at = rng.below(damaged.len() as u64) as usize;
            damaged[at] = rng.byte();
        }
        let _ = Model::from_bytes(&damaged);
    }
}

#[test]
fn real_model_blank_orientation_lexicon_and_determinism() {
    let Some((_, model)) = load() else { return };
    let limits = Limits::default();
    let lexicon = Lexicon::from_words(
        [
            "the", "quick", "brown", "fox", "jumps", "over", "lazy", "dog", "hello", "world",
            "document", "page", "report",
        ],
        &LexiconLimits::default(),
    )
    .expect("english lexicon");

    // Blank page abstains to Rotation::None with empty text.
    let blank = GrayImage::filled(640, 480, 250, &limits).expect("blank");
    let (page, rot) = recognize_with(
        &model,
        &blank,
        &Options::default(),
        Some(&lexicon),
        Orientation::auto(),
    )
    .expect("blank page");
    assert_eq!(rot, Rotation::None);
    assert_eq!(page.text(), "");

    // Thread determinism and in-bounds boxes across quarter turns on a synthetic page.
    let (width, height) = (500, 180);
    let bars =
        GrayImage::from_luma(width, height, bars_page(width, height, 8, 5), &limits).expect("bars");
    let rotated = preprocess::rotate_quarter(&bars, Rotation::Cw90);
    let one = recognize_with(
        &model,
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
        &model,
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
    assert_eq!(
        (one.0.width, one.0.height),
        (rotated.width(), rotated.height())
    );
    for word in one.0.words() {
        assert!(word.bbox.x0 <= word.bbox.x1 && word.bbox.x1 <= rotated.width());
        assert!(word.bbox.y0 <= word.bbox.y1 && word.bbox.y1 <= rotated.height());
    }
}

/// Optional real-font end-to-end test: when `PDFC_OCR_MODEL` is set and a
/// PNG rendered from `PDFC_OCR_REAL_PAGE` (or system Python+Pillow) is
/// available, verifies all four rotations, box coordinates, proper-name
/// preservation, and WER with and without the lexicon.
#[test]
fn real_model_rotations_names_and_wer() {
    let Some((_, model)) = load() else { return };
    let limits = Limits::default();
    let reference = "The quick brown fox\nKovacs reads every report";
    let Some(upright) = render_english_fixture(reference, &limits) else {
        eprintln!(
            "skipped: no Pillow/font renderer available for real_model_rotations_names_and_wer"
        );
        return;
    };
    let lexicon = Lexicon::from_words(
        ["the", "quick", "brown", "fox", "reads", "every", "report"],
        &LexiconLimits::default(),
    )
    .expect("lexicon");

    let (plain_page, _) = recognize_with(
        &model,
        &upright,
        &Options::default(),
        None,
        Orientation::Off,
    )
    .expect("plain");
    let (lex_page, _) = recognize_with(
        &model,
        &upright,
        &Options::default(),
        Some(&lexicon),
        Orientation::Off,
    )
    .expect("lexicon");
    let wer_plain = word_error_rate(reference, &plain_page.text());
    let wer_lex = word_error_rate(reference, &lex_page.text());
    assert!(
        wer_lex <= wer_plain + 1e-9,
        "lexicon WER ({wer_lex}) worsened over baseline ({wer_plain}): plain={:?} lex={:?}",
        plain_page.text(),
        lex_page.text()
    );
    assert!(
        lex_page.text().contains("Kovacs"),
        "unknown proper name lost: {:?}",
        lex_page.text()
    );

    for expected_fix in Rotation::ALL {
        let input = preprocess::rotate_quarter(&upright, expected_fix.inverse());
        let (page, detected) = recognize_with(
            &model,
            &input,
            &Options::default(),
            Some(&lexicon),
            Orientation::auto(),
        )
        .expect("rotated real page");
        assert_eq!(
            detected, expected_fix,
            "real model rotation {expected_fix:?}"
        );
        assert_eq!((page.width, page.height), (input.width(), input.height()));
        for word in page.words() {
            assert!(word.bbox.x0 < word.bbox.x1 && word.bbox.x1 <= input.width());
            assert!(word.bbox.y0 < word.bbox.y1 && word.bbox.y1 <= input.height());
        }
    }
}

/// Renders `text` to a grayscale image using a local Pillow installation if
/// present; returns `None` if unavailable.
fn render_english_fixture(text: &str, limits: &Limits) -> Option<GrayImage> {
    let python = if std::path::Path::new("/tmp/pdfc-ref-codecs/bin/python").is_file() {
        "/tmp/pdfc-ref-codecs/bin/python"
    } else {
        "python3"
    };
    let script = r"
import io, sys
from PIL import Image, ImageDraw, ImageFont
text = sys.argv[1]
font = None
for path in [
    '/tmp/pfast/fonts/truetype/dejavu/DejaVuSans.ttf',
    '/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf',
    '/System/Library/Fonts/Supplemental/Arial.ttf',
    '/System/Library/Fonts/Helvetica.ttc',
]:
    try:
        font = ImageFont.truetype(path, 36)
        break
    except OSError:
        pass
if font is None:
    sys.exit(2)
img = Image.new('L', (720, 220), 255)
draw = ImageDraw.Draw(img)
y = 40
for line in text.splitlines():
    draw.text((40, y), line, fill=0, font=font)
    y += 72
buf = io.BytesIO()
img.save(buf, format='PNG')
sys.stdout.buffer.write(buf.getvalue())
";
    let output = std::process::Command::new(python)
        .args(["-c", script, text])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    pdfc_ocr::decode_image(&output.stdout, limits).ok()
}
