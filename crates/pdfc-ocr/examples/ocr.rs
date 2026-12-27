//! Command-line recognition: `ocr <model.traineddata> <image.png|pgm>
//! [--psm 3|6|7] [--hocr] [--threads N] [--greedy]`.
#![allow(clippy::print_stdout, missing_docs)]

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        eprintln!(
            "usage: ocr <model.traineddata> <image> [--psm 3|6|7] [--hocr] [--threads N] [--greedy]"
        );
        return ExitCode::FAILURE;
    }
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let model = pdfc_ocr::Model::from_bytes(&std::fs::read(&args[0])?)?;
    let image = pdfc_ocr::decode_image(&std::fs::read(&args[1])?, &pdfc_ocr::Limits::default())?;
    let mut options = pdfc_ocr::Options::default();
    let mut hocr = false;
    let mut rest = args[2..].iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--hocr" => hocr = true,
            "--greedy" => options.decoder = pdfc_ocr::Decoder::Greedy,
            "--psm" => {
                options.mode = match rest.next().map(String::as_str) {
                    Some("6") => pdfc_ocr::layout::PageSegMode::SingleBlock,
                    Some("7") => pdfc_ocr::layout::PageSegMode::SingleLine,
                    _ => pdfc_ocr::layout::PageSegMode::Auto,
                };
            }
            "--threads" => options.threads = rest.next().and_then(|n| n.parse().ok()).unwrap_or(1),
            other => return Err(format!("unknown option {other}").into()),
        }
    }
    let start = std::time::Instant::now();
    let page = pdfc_ocr::recognize(&model, &image, &options)?;
    let elapsed = start.elapsed();
    if hocr {
        print!("{}", page.to_hocr());
    } else {
        print!("{}", page.text());
    }
    eprintln!(
        "recognized in {elapsed:?}, mean confidence {:.1}",
        page.mean_confidence()
    );
    Ok(())
}
