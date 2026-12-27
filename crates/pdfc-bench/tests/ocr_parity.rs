//! Recognition accuracy of pdfc-ocr against the ground truth and against
//! the Tesseract command-line tool on the same pages: three system fonts at
//! 14, 20 and 32 pixels, each clean and with noise plus a 1.5 degree
//! rotation. Prints the character error rate (CER) of both engines per
//! page and in total.
//!
//! Requires the model (`PDFC_OCR_MODEL` or an installed `eng.traineddata`)
//! and the fonts; skips with a note when they are missing. The comparison
//! with Tesseract is skipped when its command is not installed.
//!
//! Unoptimized builds (plain `cargo test`) run a small subset, two short
//! pages per size; `cargo test --release -p pdfc-bench --test ocr_parity --
//! --nocapture` runs and prints the full set.
#![allow(
    missing_docs,
    clippy::expect_used,
    clippy::print_stdout,
    clippy::print_stderr
)]

use std::fmt::Write as _;

use pdfc_bench::ocr::{
    FONTS, PageSpec, character_error_rate, model_path, pgm, render_page, run_tesseract,
    tesseract_available,
};
use pdfc_ocr::{GrayImage, Limits, Model, Options, recognize};

/// Largest CER accepted on any single page.
const PAGE_CER_MAX: f64 = 0.03;
/// Largest CER accepted over all pages.
const TOTAL_CER_MAX: f64 = 0.01;
/// How much worse than Tesseract our total CER may be.
const TOTAL_CER_MARGIN: f64 = 0.005;

#[test]
fn character_error_rate_matches_or_beats_the_reference() {
    let Some(model_file) = model_path() else {
        eprintln!("skipped: no eng.traineddata found (set PDFC_OCR_MODEL)");
        return;
    };
    let model =
        Model::from_bytes(&std::fs::read(&model_file).expect("read model")).expect("load model");
    let with_reference = tesseract_available();
    if !with_reference {
        eprintln!("note: tesseract not installed; checking against the ground truth only");
    }
    let dir = std::env::temp_dir().join(format!("pdfc-ocr-parity-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let (mut ours_errors, mut reference_errors, mut chars) = (0.0, 0.0, 0.0);
    let full = !cfg!(debug_assertions);
    let (fonts, lines, width) = if full {
        (FONTS.len(), 5, 1500)
    } else {
        (1, 2, 900)
    };
    let mut seed = 1;
    for size_px in [14.0, 20.0, 32.0] {
        for (font, (font_name, _)) in FONTS.iter().enumerate().take(fonts) {
            for (noise, angle_deg) in [(0.0, 0.0), (12.0, 1.5)] {
                seed += 1;
                let spec = PageSpec {
                    font,
                    size_px,
                    lines,
                    noise,
                    angle_deg,
                    width,
                    seed,
                };
                let Some(page) = render_page(&spec) else {
                    eprintln!("skipped {font_name}: font not installed");
                    continue;
                };
                let image = GrayImage::from_luma(
                    page.width,
                    page.height,
                    page.pixels.clone(),
                    &Limits::default(),
                )
                .expect("image");
                let ours = recognize(&model, &image, &Options::default())
                    .expect("recognize")
                    .text();
                let ours_cer = character_error_rate(&ours, &page.text);
                let length = page
                    .text
                    .split_whitespace()
                    .map(|w| w.chars().count() + 1)
                    .sum::<usize>() as f64;
                let mut line = format!(
                    "{size_px:>4} px {font_name:<5} noise {noise:>4} rotation {angle_deg:>3}: ours CER {ours_cer:.4}"
                );
                if with_reference {
                    let path = dir.join(format!("page-{seed}.pgm"));
                    std::fs::write(&path, pgm(&page)).expect("write page");
                    let reference = run_tesseract(&path, &model_file).expect("tesseract runs");
                    let reference_cer = character_error_rate(&reference, &page.text);
                    reference_errors += reference_cer * length;
                    write!(line, "  tesseract CER {reference_cer:.4}").expect("write to a String");
                }
                println!("{line}");
                assert!(
                    ours_cer <= PAGE_CER_MAX,
                    "{line}\nours: {ours}\ntruth: {}",
                    page.text
                );
                ours_errors += ours_cer * length;
                chars += length;
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    if chars == 0.0 {
        return;
    }
    let ours_total = ours_errors / chars;
    println!("total: ours CER {ours_total:.4}");
    assert!(ours_total <= TOTAL_CER_MAX);
    if with_reference {
        let reference_total = reference_errors / chars;
        println!("total: tesseract CER {reference_total:.4}");
        assert!(ours_total <= reference_total + TOTAL_CER_MARGIN);
    }
}
