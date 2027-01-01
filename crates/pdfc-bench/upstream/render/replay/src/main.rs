//! Replays every PDF in a directory through PDFium (C API, pinned build) and
//! pdfc-render, keeps the pages where both succeed and the pictures agree,
//! and times both sides interleaved.
//!
//! Usage: `pdfc-render-replay <dir> [--reps N] [--max-pages P] [--fonts DIR]`
//! (`PDFC_PDFIUM_LIB` names the PDFium library). `--fonts` holds
//! `LiberationSans-Regular.ttf`, `LiberationSerif-Regular.ttf` and
//! `LiberationMono-Regular.ttf`, used as fallbacks for unembedded fonts.
//!
//! Timing follows `benches/reading.rs`: documents and PDFium pages are loaded
//! before timing; one call renders every chosen page at 1 px per point
//! without annotations and returns RGBA pixels.
#![allow(clippy::print_stdout, clippy::expect_used, clippy::unwrap_used)]
use pdfc_core::Document;
use pdfc_render::{FallbackFonts, MissingFonts, RenderOptions};
use pdfium_render::prelude::*;
use std::hint::black_box;
use std::time::Instant;

/// Largest input file read.
const FILE_BYTES_MAX: u64 = 64 << 20;
/// Largest page rendered (pixels), to keep the replay bounded.
const PAGE_PIXELS_MAX: u64 = 4 << 20;
/// Mean absolute grey difference (0..255) allowed for a match.
const MEAN_DIFF_MAX: f64 = 3.0;
/// Share of pixels allowed to differ by more than [`FAR_DIFF`].
const FAR_SHARE_MAX: f64 = 0.01;
const FAR_DIFF: i32 = 64;

struct Args {
    dir: String,
    reps: usize,
    max_pages: usize,
    fonts: Option<String>,
}

fn args() -> Args {
    let mut it = std::env::args().skip(1);
    let mut a = Args {
        dir: String::new(),
        reps: 15,
        max_pages: 3,
        fonts: None,
    };
    while let Some(x) = it.next() {
        match x.as_str() {
            "--reps" => a.reps = it.next().unwrap().parse().unwrap(),
            "--max-pages" => a.max_pages = it.next().unwrap().parse().unwrap(),
            "--fonts" => a.fonts = it.next(),
            _ => a.dir = x,
        }
    }
    assert!(
        !a.dir.is_empty(),
        "usage: pdfc-render-replay <dir> [--reps N] [--max-pages P] [--fonts DIR]"
    );
    assert!((1..=1000).contains(&a.reps) && (1..=100).contains(&a.max_pages));
    a
}

/// Grey value of one RGBA pixel composited over white.
fn grey(p: &[u8]) -> i32 {
    let a = i32::from(p[3]);
    let over = |c: u8| i32::from(c) + (255 - a);
    (over(p[0]) * 299 + over(p[1]) * 587 + over(p[2]) * 114) / 1000
}

/// Mean absolute grey difference and share of far-off pixels.
fn compare(ours: &[u8], theirs: &[u8]) -> (f64, f64) {
    let n = ours.len() / 4;
    let mut sum = 0i64;
    let mut far = 0usize;
    for (a, b) in ours.chunks_exact(4).zip(theirs.chunks_exact(4)) {
        let d = (grey(a) - grey(b)).abs();
        sum += i64::from(d);
        far += usize::from(d > FAR_DIFF);
    }
    (sum as f64 / n as f64, far as f64 / n as f64)
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

fn main() {
    let a = args();
    let pdfium = Pdfium::new(
        Pdfium::bind_to_library(std::env::var("PDFC_PDFIUM_LIB").expect("PDFC_PDFIUM_LIB"))
            .expect("PDFium library"),
    );
    let font = |name: &str| {
        a.fonts
            .as_ref()
            .and_then(|d| std::fs::read(format!("{d}/{name}")).ok())
    };
    let (sans, serif, mono) = (
        font("LiberationSans-Regular.ttf"),
        font("LiberationSerif-Regular.ttf"),
        font("LiberationMono-Regular.ttf"),
    );
    let fallback = FallbackFonts {
        sans: [sans.as_deref(), None, None, None],
        serif: [serif.as_deref(), None, None, None],
        mono: [mono.as_deref(), None, None, None],
        symbol: None,
    };
    let options = RenderOptions {
        fallback,
        missing_fonts: MissingFonts::Skip,
        ..RenderOptions::default()
    };
    let mut entries: Vec<_> = std::fs::read_dir(&a.dir)
        .expect("corpus directory")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("pdf")))
        .collect();
    entries.sort();
    println!(
        "file\tpages\tours_min_us\tours_med_us\tpdfium_min_us\tpdfium_med_us\tratio_med\tmean_diff\tfar_share"
    );
    let mut ratios = Vec::new();
    let mut skipped = std::collections::BTreeMap::<&str, usize>::new();
    for path in &entries {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let skip = |skipped: &mut std::collections::BTreeMap<&str, usize>, why: &'static str| {
            *skipped.entry(why).or_default() += 1;
            println!("# skip {name}: {why}");
        };
        if std::fs::metadata(path).map_or(true, |m| m.len() > FILE_BYTES_MAX) {
            skip(&mut skipped, "file size");
            continue;
        }
        let bytes = std::fs::read(path).unwrap();
        let Ok(doc) = Document::load(&bytes) else {
            skip(&mut skipped, "ours: load");
            continue;
        };
        let Ok(pdoc) = pdfium.load_pdf_from_byte_slice(&bytes, None) else {
            skip(&mut skipped, "pdfium: load");
            continue;
        };
        let count = (pdoc.pages().len() as usize)
            .min(doc.page_ids().len())
            .min(a.max_pages);
        if count == 0 {
            skip(&mut skipped, "no pages");
            continue;
        }
        // Render each page once on both sides and check the pictures agree.
        let mut pages = Vec::with_capacity(count);
        let mut worst = (0f64, 0f64);
        let mut failure = None;
        for i in 0..count {
            let number = i as u32 + 1;
            let ours = match pdfc_render::render_with_options(&doc, number, options) {
                Ok(p) => p,
                Err(_) => {
                    failure = Some("ours: render error");
                    break;
                }
            };
            let (w, h) = (ours.width(), ours.height());
            if u64::from(w) * u64::from(h) > PAGE_PIXELS_MAX {
                failure = Some("page size");
                break;
            }
            let Ok(page) = pdoc.pages().get(i as i32) else {
                failure = Some("pdfium: load page");
                break;
            };
            let config = PdfRenderConfig::new()
                .set_target_width(w as i32)
                .set_target_height(h as i32)
                .render_annotations(false)
                .render_form_data(false)
                .clear_before_rendering(true);
            let Ok(theirs) = page.render_with_config(&config).map(|b| b.as_rgba_bytes()) else {
                failure = Some("pdfium: render error");
                break;
            };
            if theirs.len() != ours.data().len() {
                failure = Some("size mismatch");
                break;
            }
            let (mean, far) = compare(&ours.to_rgba8(), &theirs);
            worst = (worst.0.max(mean), worst.1.max(far));
            if mean > MEAN_DIFF_MAX || far > FAR_SHARE_MAX {
                failure = Some("pictures differ");
                break;
            }
            pages.push((number, page, config));
        }
        if let Some(why) = failure {
            skip(&mut skipped, why);
            continue;
        }
        let run_ours = || {
            for &(number, _, _) in &pages {
                black_box(pdfc_render::render_with_options(&doc, number, options).unwrap());
            }
        };
        let run_pdfium = || {
            for (_, page, config) in &pages {
                black_box(page.render_with_config(config).unwrap().as_rgba_bytes());
            }
        };
        run_ours();
        run_pdfium();
        let (mut ot, mut pt) = (Vec::with_capacity(a.reps), Vec::with_capacity(a.reps));
        for _ in 0..a.reps {
            let t = Instant::now();
            run_ours();
            ot.push(t.elapsed().as_secs_f64() * 1e6);
            let t = Instant::now();
            run_pdfium();
            pt.push(t.elapsed().as_secs_f64() * 1e6);
        }
        let omin = ot.iter().copied().fold(f64::MAX, f64::min);
        let pmin = pt.iter().copied().fold(f64::MAX, f64::min);
        let (omed, pmed) = (median(ot), median(pt));
        ratios.push(pmed / omed);
        println!(
            "{name}\t{count}\t{omin:.1}\t{omed:.1}\t{pmin:.1}\t{pmed:.1}\t{:.3}\t{:.2}\t{:.4}",
            pmed / omed,
            worst.0,
            worst.1
        );
    }
    let geo = (ratios.iter().map(|r| r.ln()).sum::<f64>() / ratios.len().max(1) as f64).exp();
    let at_target = ratios.iter().filter(|&&r| r >= 1.5).count();
    println!(
        "# files {} compared {} at>=1.5x {} geomean(pdfium/ours) {:.3} skipped {:?}",
        entries.len(),
        ratios.len(),
        at_target,
        geo,
        skipped
    );
}
