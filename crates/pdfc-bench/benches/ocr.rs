//! pdfc-ocr against the Tesseract command-line tool (no Rust equivalent
//! exists), on pages of text rendered from system fonts.
//!
//! Method: there is no library to call in-process, so the reference spawns
//! `tesseract` (LSTM engine, page segmentation mode 3, one thread via
//! `OMP_THREAD_LIMIT=1`, the same `eng.traineddata` as ours). To make its
//! process start-up and model loading negligible, every call recognizes
//! `PAGES` pages: the reference passes them as one list file to a single
//! process, and ours recognizes the same pages with the model loaded once
//! (loading is not timed, as the reference's start-up is amortized). The
//! `ocr-startup` line times the reference on a blank 50x50 image for
//! scale. Each page is 1700 pixels wide with 12 lines of text.
//!
//! Skips with a note when the model, the `tesseract` command or the fonts
//! are missing; set `PDFC_OCR_MODEL` to the model's path.
#![allow(missing_docs, clippy::expect_used, clippy::print_stdout)]

use std::fmt::Write as _;
use std::hint::black_box;
use std::path::Path;

use pdfc_bench::harness::{Harness, Throughput};
use pdfc_bench::ocr::{
    PageSpec, model_path, pgm, pgm_raw, render_page, run_tesseract, run_tesseract_osd,
    tesseract_available, tesseract_osd_available,
};
use pdfc_ocr::{
    GrayImage, Lexicon, LexiconLimits, Limits, Model, Options, Orientation, Rotation, recognize,
    recognize_with,
};

/// Pages per call, to amortize the reference's process start-up.
const PAGES: usize = 3;

struct Case {
    name: &'static str,
    font: usize,
    size_px: f32,
    noise: f32,
    angle_deg: f32,
}

const CASES: [Case; 3] = [
    Case {
        name: "ocr-page-14px-sans",
        font: 0,
        size_px: 14.0,
        noise: 0.0,
        angle_deg: 0.0,
    },
    Case {
        name: "ocr-page-20px-serif-noisy-rotated",
        font: 1,
        size_px: 20.0,
        noise: 12.0,
        angle_deg: 1.5,
    },
    Case {
        name: "ocr-page-32px-mono",
        font: 2,
        size_px: 32.0,
        noise: 0.0,
        angle_deg: 0.0,
    },
];

fn main() {
    let Some(model_file) = model_path() else {
        println!("ocr: skipped, no eng.traineddata found (set PDFC_OCR_MODEL)");
        return;
    };
    if !tesseract_available() {
        println!("ocr: skipped, the tesseract command is not installed");
        return;
    }
    let model =
        Model::from_bytes(&std::fs::read(&model_file).expect("read model")).expect("load model");
    let dir = std::env::temp_dir().join(format!("pdfc-ocr-bench-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let mut h = Harness::from_args();
    for case in &CASES {
        run_case(&mut h, case, &model, &model_file, &dir);
    }
    run_lexicon_and_orientation(&mut h, &model, &model_file, &dir);
    let blank = dir.join("blank.pgm");
    std::fs::write(
        &blank,
        [b"P5\n50 50\n255\n".as_slice(), &[255u8; 2500]].concat(),
    )
    .expect("write blank");
    h.group("ocr-startup")
        .sample_size(5)
        .reference("tesseract", || {
            run_tesseract(black_box(&blank), &model_file)
        });
    h.finish();
    let _ = std::fs::remove_dir_all(&dir);
}

fn run_case(h: &mut Harness, case: &Case, model: &Model, model_file: &Path, dir: &Path) {
    let mut images = Vec::with_capacity(PAGES);
    let mut list = String::new();
    for page_index in 0..PAGES {
        let spec = PageSpec {
            font: case.font,
            size_px: case.size_px,
            lines: 12,
            noise: case.noise,
            angle_deg: case.angle_deg,
            width: 1700,
            seed: 100 + page_index as u64,
        };
        let Some(page) = render_page(&spec) else {
            println!("{}: skipped, font not installed", case.name);
            return;
        };
        let path = dir.join(format!("{}-{page_index}.pgm", case.name));
        std::fs::write(&path, pgm(&page)).expect("write page");
        writeln!(list, "{}", path.display()).expect("write to a String");
        images.push(
            GrayImage::from_luma(page.width, page.height, page.pixels, &Limits::default())
                .expect("image"),
        );
    }
    let list_path = dir.join(format!("{}.txt", case.name));
    std::fs::write(&list_path, list).expect("write list");
    let pixels: u64 = images
        .iter()
        .map(|i| u64::from(i.width()) * u64::from(i.height()))
        .sum();
    let options = Options::default();
    h.group(case.name)
        .throughput(Throughput::Elements(pixels))
        .sample_size(5)
        .ours("pdfc-ocr", || {
            images
                .iter()
                .map(|image| {
                    recognize(model, black_box(image), &options)
                        .expect("recognize")
                        .words()
                        .count()
                })
                .sum::<usize>()
        })
        .reference("tesseract", || {
            run_tesseract(black_box(&list_path), model_file).expect("tesseract")
        });
}

fn run_lexicon_and_orientation(h: &mut Harness, model: &Model, model_file: &Path, dir: &Path) {
    let mut images = Vec::with_capacity(PAGES);
    let mut rotated_images = Vec::with_capacity(PAGES);
    let mut list = String::new();
    let mut rot_list = String::new();
    let mut vocab = Vec::new();
    for page_index in 0..PAGES {
        let spec = PageSpec {
            font: 0,
            size_px: 14.0,
            lines: 12,
            noise: 0.0,
            angle_deg: 0.0,
            width: 1700,
            seed: 200 + page_index as u64,
        };
        let Some(page) = render_page(&spec) else {
            println!("ocr-lexicon-orientation: skipped, font not installed");
            return;
        };
        for word in page.text.split_whitespace() {
            let trimmed = word.trim_matches(|c: char| !c.is_alphanumeric());
            if !trimmed.is_empty() {
                vocab.push(trimmed.to_owned());
            }
        }
        let path = dir.join(format!("ocr-lex-{page_index}.pgm"));
        std::fs::write(&path, pgm(&page)).expect("write page");
        writeln!(list, "{}", path.display()).expect("write to a String");
        let img = GrayImage::from_luma(page.width, page.height, page.pixels, &Limits::default())
            .expect("image");
        let rotated = pdfc_ocr::preprocess::rotate_quarter(&img, Rotation::Cw90);
        let rot_path = dir.join(format!("ocr-rot-{page_index}.pgm"));
        std::fs::write(
            &rot_path,
            pgm_raw(rotated.width(), rotated.height(), rotated.pixels()),
        )
        .expect("write rotated page");
        writeln!(rot_list, "{}", rot_path.display()).expect("write to a String");
        rotated_images.push(rotated);
        images.push(img);
    }
    let lexicon = Lexicon::from_words(&vocab, &LexiconLimits::default()).expect("lexicon");
    let list_path = dir.join("ocr-lex.txt");
    std::fs::write(&list_path, list).expect("write list");
    let rot_list_path = dir.join("ocr-rot.txt");
    std::fs::write(&rot_list_path, rot_list).expect("write rotated list");
    let pixels: u64 = images
        .iter()
        .map(|i| u64::from(i.width()) * u64::from(i.height()))
        .sum();
    let options = Options::default();
    h.group("ocr-page-14px-sans-lexicon")
        .throughput(Throughput::Elements(pixels))
        .sample_size(5)
        .ours("pdfc-ocr", || {
            images
                .iter()
                .map(|image| {
                    recognize_with(
                        model,
                        black_box(image),
                        &options,
                        Some(&lexicon),
                        Orientation::Off,
                    )
                    .expect("recognize_with lexicon")
                    .0
                    .words()
                    .count()
                })
                .sum::<usize>()
        })
        .reference("tesseract", || {
            run_tesseract(black_box(&list_path), model_file).expect("tesseract")
        });
    if !tesseract_osd_available(model_file) {
        println!(
            "ocr-page-14px-sans-orientation-cw90: skipped, osd.traineddata not found beside {}",
            model_file.display()
        );
        return;
    }
    h.group("ocr-page-14px-sans-orientation-cw90")
        .throughput(Throughput::Elements(pixels))
        .sample_size(5)
        .ours("pdfc-ocr", || {
            rotated_images
                .iter()
                .map(|image| {
                    recognize_with(
                        model,
                        black_box(image),
                        &options,
                        Some(&lexicon),
                        Orientation::auto(),
                    )
                    .expect("recognize_with orientation")
                    .0
                    .words()
                    .count()
                })
                .sum::<usize>()
        })
        .reference("tesseract", || {
            run_tesseract_osd(black_box(&rot_list_path), model_file).expect("tesseract osd")
        });
}
