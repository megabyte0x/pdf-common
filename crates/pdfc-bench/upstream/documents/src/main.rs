//! Whole-file jobs on real PDFs.
//!
//! As a command, to be timed beside other programs (`speed.py`):
//!   text FILE | render FILE OUTDIR SCALE all|N,N,.. | rotate FILE OUT |
//!   split FILE OUTDIR | merge OUT FILE.. | compress FILE OUT |
//!   encrypt FILE OUT USER OWNER
//! Exit codes: 0 done, 4 refused, 6 done but some pages failed.
//!
//! In process, engines by turns on the same bytes:
//!   draw LIST ROUNDS [OUTDIR]   pdfc-view, hayro and `PDFium`, by the rule of
//!                               hayro's own `render_bench`: open the file from
//!                               memory and draw its pages at one pixel per
//!                               point, no picture files written
//!   read LIST ROUNDS [OUTDIR]   pdfc-text and `PDFium`: open and return the
//!                               text of the pages
//! LIST holds `path<TAB>N,N,..` lines (pages from 1). Prints one line per
//! file and engine: engine, file, pages, best and median milliseconds, or the
//! error. With OUTDIR, what each engine gave is kept there for checking.
//! `PDFC_PDFIUM_LIB` names the `PDFium` library.
#![allow(clippy::print_stdout, clippy::expect_used, clippy::unwrap_used)]

use hayro::hayro_interpret::InterpreterSettings;
use hayro::vello_cpu::color::palette::css::WHITE;
use pdfc_core::Document;
use pdfc_ops::merge::{MergeOptions, merge_files, merge_pdfs};
use pdfc_ops::{rotate, subset};
use pdfc_text::{TextOptions, text_content};
use pdfium_render::prelude::*;
use std::hint::black_box;
use std::io::Write;
use std::process::exit;
use std::sync::Arc;
use std::time::Instant;

fn fail(what: &str, e: impl std::fmt::Display) -> ! {
    eprintln!("{what}: {e}");
    exit(4)
}

/// Opens a file for editing. One that is protected only against changes opens
/// with the empty password, as the other programs do by themselves.
fn open(bytes: &[u8]) -> Document<'_> {
    pdfc_ops::doc::open(bytes)
        .or_else(|e| pdfc_ops::doc::open_with_password(bytes, b"").map_err(|_| e))
        .unwrap_or_else(|e| fail("open", e))
}

fn numbers(list: &str, count: usize) -> Vec<usize> {
    if list == "all" {
        (1..=count).collect()
    } else {
        list.split(',').filter_map(|n| n.parse().ok()).collect()
    }
}

type Picture = (u32, u32, Vec<u8>);

fn ppm(path: &str, (w, h, rgb): &Picture) {
    let mut f = std::fs::File::create(path).expect("create");
    write!(f, "P6\n{w} {h}\n255\n").expect("write");
    f.write_all(rgb).expect("write");
}

fn draw_ours(data: &[u8], pages: &str, keep: bool) -> Result<Vec<Picture>, String> {
    let doc = Arc::new(pdfc_view::Document::open(data.to_vec()).map_err(|e| e.to_string())?);
    let options = pdfc_view::RenderOptions {
        threads: 1,
        scale: Some(1.0),
        ..pdfc_view::RenderOptions::default()
    };
    let mut bitmap = pdfc_view::Bitmap::default();
    let mut out = Vec::new();
    for n in numbers(pages, doc.page_count()) {
        let page = doc.page(n).map_err(|e| format!("page {n}: {e}"))?;
        let (w, h) = page.size();
        (bitmap.width, bitmap.height) = (w.round().max(1.0) as u32, h.round().max(1.0) as u32);
        doc.render_into(&page, &mut bitmap, &options)
            .map_err(|e| format!("page {n}: {e}"))?;
        black_box(&bitmap.rgb);
        if keep {
            out.push((bitmap.width, bitmap.height, bitmap.rgb.clone()));
        }
    }
    Ok(out)
}

fn draw_hayro(data: &Arc<Vec<u8>>, pages: &str, keep: bool) -> Result<Vec<Picture>, String> {
    let interpreter = InterpreterSettings::default();
    let render = hayro::RenderSettings::default();
    let pixmap = hayro::PixmapSettings {
        bg_color: WHITE,
        ..Default::default()
    };
    let doc = hayro::hayro_syntax::Pdf::new(Arc::clone(data)).map_err(|e| format!("{e:?}"))?;
    let cache = hayro::RenderCache::new();
    let all = doc.pages();
    let mut out = Vec::new();
    for n in numbers(pages, all.len()) {
        let page = all.get(n - 1).ok_or("no such page")?;
        let map = black_box(hayro::render(page, &cache, &interpreter, &render, &pixmap));
        if keep {
            let (w, h) = (u32::from(map.width()), u32::from(map.height()));
            let rgb = map
                .data_as_u8_slice()
                .chunks_exact(4)
                .flat_map(|p| [p[0], p[1], p[2]])
                .collect();
            out.push((w, h, rgb));
        }
    }
    Ok(out)
}

fn draw_pdfium(
    pdfium: &Pdfium,
    data: &[u8],
    pages: &str,
    keep: bool,
) -> Result<Vec<Picture>, String> {
    let config = PdfRenderConfig::new().scale_page_by_factor(1.0);
    let doc = pdfium
        .load_pdf_from_byte_slice(data, None)
        .map_err(|e| format!("{e:?}"))?;
    let all = doc.pages();
    let mut out = Vec::new();
    for n in numbers(pages, all.len() as usize) {
        let page = all
            .get((n - 1) as _)
            .map_err(|e| format!("page {n}: {e:?}"))?;
        let map = black_box(
            page.render_with_config(&config)
                .map_err(|e| format!("page {n}: {e:?}"))?,
        );
        if keep {
            let rgb = map
                .as_rgba_bytes()
                .chunks_exact(4)
                .flat_map(|p| [p[0], p[1], p[2]])
                .collect();
            out.push((map.width() as u32, map.height() as u32, rgb));
        }
    }
    Ok(out)
}

fn read_ours(data: &[u8], pages: &str) -> Result<Vec<String>, String> {
    let doc = Document::load(data).map_err(|e| e.to_string())?;
    if doc.is_encrypted() {
        return Err("encrypted".into());
    }
    numbers(pages, doc.page_ids().len())
        .into_iter()
        .map(|n| {
            text_content(&doc, n as u32, &TextOptions::default())
                .map(|c| c.text())
                .map_err(|e| format!("page {n}: {e}"))
        })
        .collect()
}

fn read_pdfium(pdfium: &Pdfium, data: &[u8], pages: &str) -> Result<Vec<String>, String> {
    let doc = pdfium
        .load_pdf_from_byte_slice(data, None)
        .map_err(|e| format!("{e:?}"))?;
    let all = doc.pages();
    numbers(pages, all.len() as usize)
        .into_iter()
        .map(|n| {
            all.get((n - 1) as _)
                .and_then(|p| p.text().map(|t| t.all()))
                .map_err(|e| format!("page {n}: {e:?}"))
        })
        .collect()
}

/// Times `engines` by turns, `rounds` times each, after one untimed call.
fn race(
    name: &str,
    pages: usize,
    rounds: usize,
    engines: &mut [(&str, &mut dyn FnMut() -> Result<(), String>)],
) {
    let mut times = vec![Vec::with_capacity(rounds); engines.len()];
    let mut errors: Vec<Option<String>> = engines.iter_mut().map(|e| (e.1)().err()).collect();
    for _ in 0..rounds {
        for (i, engine) in engines.iter_mut().enumerate() {
            if errors[i].is_some() {
                continue;
            }
            let start = Instant::now();
            errors[i] = (engine.1)().err();
            times[i].push(start.elapsed().as_secs_f64() * 1e3);
        }
    }
    for (i, engine) in engines.iter().enumerate() {
        if let Some(e) = &errors[i] {
            println!(
                "{}\t{name}\t{pages}\tERROR\t{}",
                engine.0,
                e.replace(['\t', '\n'], " ")
            );
            continue;
        }
        times[i].sort_by(f64::total_cmp);
        println!(
            "{}\t{name}\t{pages}\t{:.4}\t{:.4}",
            engine.0,
            times[i][0],
            times[i][times[i].len() / 2]
        );
    }
}

fn listed(path: &str) -> Vec<(String, String, String)> {
    std::fs::read_to_string(path)
        .expect("list")
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(p, n)| {
            let name = p.rsplit('/').next().unwrap_or(p).to_owned();
            (p.to_owned(), n.to_owned(), name)
        })
        .collect()
}

fn pdfium() -> Pdfium {
    let path = std::env::var("PDFC_PDFIUM_LIB").expect("PDFC_PDFIUM_LIB");
    Pdfium::new(Pdfium::bind_to_library(path).expect("PDFium library"))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let read = |p: &String| std::fs::read(p).unwrap_or_else(|e| fail(p, e));
    let write = |p: &str, b: &[u8]| std::fs::write(p, b).unwrap_or_else(|e| fail(p, e));
    match args.first().map(String::as_str) {
        Some("draw") => {
            let pdfium = pdfium();
            let rounds = args[2].parse().unwrap();
            for (path, pages, name) in listed(&args[1]) {
                let data = Arc::new(read(&path));
                if let Some(dir) = args.get(3) {
                    for (engine, result) in [
                        ("pdfc-view", draw_ours(&data, &pages, true)),
                        ("hayro", draw_hayro(&data, &pages, true)),
                        ("pdfium", draw_pdfium(&pdfium, &data, &pages, true)),
                    ] {
                        let pictures = result.unwrap_or_default();
                        for (n, picture) in pages.split(',').zip(&pictures) {
                            ppm(&format!("{dir}/{name}.{n}.{engine}.ppm"), picture);
                        }
                    }
                }
                if rounds == 0 {
                    continue;
                }
                race(
                    &name,
                    pages.split(',').count(),
                    rounds,
                    &mut [
                        ("pdfc-view", &mut || {
                            draw_ours(&data, &pages, false).map(drop)
                        }),
                        ("hayro", &mut || draw_hayro(&data, &pages, false).map(drop)),
                        ("pdfium", &mut || {
                            draw_pdfium(&pdfium, &data, &pages, false).map(drop)
                        }),
                    ],
                );
            }
        }
        Some("read") => {
            let pdfium = pdfium();
            let rounds = args[2].parse().unwrap();
            for (path, pages, name) in listed(&args[1]) {
                let data = read(&path);
                if let Some(dir) = args.get(3) {
                    for (engine, result) in [
                        ("pdfc-text", read_ours(&data, &pages)),
                        ("pdfium", read_pdfium(&pdfium, &data, &pages)),
                    ] {
                        if let Ok(text) = result {
                            write(
                                &format!("{dir}/{name}.{engine}.txt"),
                                text.join("\x0c").as_bytes(),
                            );
                        }
                    }
                }
                if rounds == 0 {
                    continue;
                }
                race(
                    &name,
                    pages.split(',').count(),
                    rounds,
                    &mut [
                        ("pdfc-text", &mut || {
                            read_ours(&data, &pages).map(|t| drop(black_box(t)))
                        }),
                        ("pdfium", &mut || {
                            read_pdfium(&pdfium, &data, &pages).map(|t| drop(black_box(t)))
                        }),
                    ],
                );
            }
        }
        Some("text") => {
            let bytes = read(&args[1]);
            let doc = Document::load(&bytes).unwrap_or_else(|e| fail("open", e));
            if doc.is_encrypted() {
                fail("open", "encrypted");
            }
            let (mut out, mut bad) = (String::new(), false);
            let mut reader = pdfc_text::TextReader::new(&doc);
            for page in 1..=reader.page_count() {
                match reader.text_content(page, &TextOptions::default()) {
                    Ok(content) => out.push_str(&content.text()),
                    Err(e) => {
                        bad = true;
                        eprintln!("page {page}: {e}");
                    }
                }
                out.push('\x0c');
            }
            std::io::stdout().write_all(out.as_bytes()).ok();
            if bad {
                exit(6);
            }
        }
        Some("render") => {
            let doc = pdfc_view::Document::open_file(&args[1]).unwrap_or_else(|e| fail("open", e));
            let doc = Arc::new(doc);
            let scale: f64 = args[3].parse().unwrap();
            let options = pdfc_view::RenderOptions {
                threads: args.get(5).map_or(0, |t| t.parse().unwrap()),
                scale: Some(scale),
                ..pdfc_view::RenderOptions::default()
            };
            let bad = std::sync::atomic::AtomicBool::new(false);
            let pages = numbers(&args[4], doc.page_count());
            doc.render_pages(&pages, scale, &options, |n, image| match image {
                Ok(i) => ppm(
                    &format!("{}/p{n:05}.ppm", args[2]),
                    &(i.width, i.height, i.rgb.clone()),
                ),
                Err(e) => {
                    bad.store(true, std::sync::atomic::Ordering::Relaxed);
                    eprintln!("page {n}: {e}");
                }
            });
            if bad.into_inner() {
                exit(6);
            }
        }
        Some("rotate") => {
            let bytes = read(&args[1]);
            let mut doc = open(&bytes);
            rotate::rotate_pages(&mut doc, None, rotate::Turn::By(90))
                .unwrap_or_else(|e| fail("rotate", e));
            write(&args[2], &pdfc_ops::doc::save(&doc));
        }
        Some("split") => {
            let bytes = read(&args[1]);
            let parts = subset::PageSubsetter::from_document(open(&bytes))
                .unwrap_or_else(|e| fail("split", e));
            for i in 0..parts.page_count() {
                let part = parts.extract(&[i]).unwrap_or_else(|e| fail("split", e));
                write(&format!("{}/p{:05}.pdf", args[2], i + 1), &part);
            }
        }
        Some("merge") => {
            let files: Vec<Vec<u8>> = args[2..].iter().map(read).collect();
            let refs: Vec<&[u8]> = files.iter().map(Vec::as_slice).collect();
            write(
                &args[1],
                &merge_pdfs(&refs).unwrap_or_else(|e| fail("merge", e)),
            );
        }
        Some("merge-files") => {
            let out = std::io::BufWriter::new(std::fs::File::create(&args[1]).unwrap());
            merge_files(&args[2..], &MergeOptions::default(), out)
                .unwrap_or_else(|e| fail("merge", e));
        }
        Some("compress") => write(
            &args[2],
            &pdfc_compress::compress(&read(&args[1]), pdfc_compress::Policy::Lossless)
                .unwrap_or_else(|e| fail("compress", e)),
        ),
        Some("encrypt") => {
            let bytes = read(&args[1]);
            let doc = open(&bytes);
            let settings = pdfc_core::EncryptionSettings {
                algorithm: pdfc_core::EncryptionAlgorithm::Aes256,
                user_password: args[3].clone().into_bytes(),
                owner_password: args[4].clone().into_bytes(),
                permissions: pdfc_core::Permissions::ALL,
                encrypt_metadata: true,
                integrity_check: false,
                seed: None,
            };
            write(
                &args[2],
                &pdfc_ops::doc::save_encrypted(&doc, &settings)
                    .unwrap_or_else(|e| fail("encrypt", e)),
            );
        }
        _ => fail("usage", "see the top of main.rs"),
    }
}
