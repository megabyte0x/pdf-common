//! Tesseract's recognition benchmark, replayed through pdfc-ocr.
//!
//! `pdfc-ocr-upstream-bench run <eng.traineddata> <pages.txt> <out-dir>`
//! reads every image listed in `pages.txt` (one path per line), decodes and
//! recognizes it on one thread with the model loaded once (as `tesseract
//! pages.txt out` does), writes `<out-dir>/<n>.txt` per page and prints the
//! wall time of the whole list (decode + recognition) and the model load
//! time.
//!
//! `pdfc-ocr-upstream-bench cer <output.txt> <truth.txt>` prints the
//! character error rate of a text against a ground truth, with whitespace
//! normalized as in `crates/pdfc-bench/src/ocr.rs`.
#![allow(clippy::print_stdout)]

use std::path::Path;
use std::time::Instant;

use pdfc_ocr::{Limits, Model, Options, decode_image, recognize};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("run") if args.len() == 5 => run(&args[2], &args[3], &args[4]),
        Some("cer") if args.len() == 4 => {
            let output = std::fs::read_to_string(&args[2])?;
            let truth = std::fs::read_to_string(&args[3])?;
            println!("{:.4}", character_error_rate(&output, &truth));
            Ok(())
        }
        _ => Err("usage: run <model> <pages.txt> <out-dir> | cer <output> <truth>".into()),
    }
}

fn run(model: &str, list: &str, out_dir: &str) -> Result<(), Box<dyn std::error::Error>> {
    let start = Instant::now();
    let model = Model::from_bytes(&std::fs::read(model)?)?;
    let load = start.elapsed();
    let pages: Vec<String> = std::fs::read_to_string(list)?
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect();
    std::fs::create_dir_all(out_dir)?;
    let options = Options::default();
    let start = Instant::now();
    let mut texts = Vec::with_capacity(pages.len());
    for path in &pages {
        let image = decode_image(&std::fs::read(path)?, &Limits::default())?;
        texts.push(recognize(&model, &image, &options)?.text());
    }
    let elapsed = start.elapsed();
    for (index, text) in texts.iter().enumerate() {
        std::fs::write(Path::new(out_dir).join(format!("{index}.txt")), text)?;
    }
    println!(
        "pages {} seconds {:.3} model-load {:.3}",
        pages.len(),
        elapsed.as_secs_f64(),
        load.as_secs_f64()
    );
    Ok(())
}

fn normalize(text: &str) -> Vec<char> {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .collect()
}

/// Edit distance between the normalized texts over the length of the
/// normalized truth.
fn character_error_rate(output: &str, truth: &str) -> f64 {
    let (out, truth) = (normalize(output), normalize(truth));
    let mut previous: Vec<usize> = (0..=truth.len()).collect();
    let mut current = vec![0; truth.len() + 1];
    for (i, &a) in out.iter().enumerate() {
        current[0] = i + 1;
        for (j, &b) in truth.iter().enumerate() {
            let substitution = previous[j] + usize::from(a != b);
            current[j + 1] = substitution.min(previous[j + 1] + 1).min(current[j] + 1);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[truth.len()] as f64 / truth.len().max(1) as f64
}
