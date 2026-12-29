//! Tagged PDF: creating it, merging and splitting without losing the tags,
//! and checking it against PDF/UA.
//!
//! The references outside this process are optional. The Java ones (veraPDF,
//! `PDFBox`, iText) need `PDFC_BENCH_JAVA_LIBS`, the directory filled by
//! `helpers/accessibility/pom.xml`; the Python ones (pikepdf, pdfua) need the
//! packages of `requirements.txt`. Both are warm processes that time
//! themselves, so their start-up does not count.
#![allow(clippy::expect_used, clippy::print_stdout)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs, hint::black_box};

use pdfc_bench::harness::Harness;
use pdfc_bench::tagged::{element_count, font_bytes, krilla_report, pdfc_report};
use pdfc_build::UaPart;
use pdfc_core::Document;
use pdfc_ops::subset::split_single_pages;
use pdfc_ua::{Standard, StructureTree, check};

const HELPERS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/helpers/accessibility");

/// Runs a helper on `inputs`; returns its seconds per call and its result.
fn external(mut command: Command, inputs: &[&[u8]]) -> Option<(f64, Vec<u8>)> {
    let directory = env::temp_dir().join(format!("pdfc-accessibility-{}", std::process::id()));
    fs::create_dir_all(&directory).ok()?;
    let result = directory.join("out");
    for (index, input) in inputs.iter().enumerate() {
        let path = directory.join(format!("{index}.pdf"));
        fs::write(&path, input).ok()?;
        command.arg(path);
    }
    let output = command.output().ok()?;
    assert!(
        output.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    // iText prints its license terms first when it opens many files.
    let printed = String::from_utf8_lossy(&output.stdout);
    let seconds = printed.lines().last()?.trim().parse().ok()?;
    let bytes = fs::read(&result).ok()?;
    let _ = fs::remove_dir_all(&directory);
    Some((seconds, bytes))
}

fn output() -> PathBuf {
    env::temp_dir()
        .join(format!("pdfc-accessibility-{}", std::process::id()))
        .join("out")
}

fn java(mode: &str, quick: bool, inputs: &[&[u8]]) -> Option<(f64, Vec<u8>)> {
    let libraries = PathBuf::from(env::var_os("PDFC_BENCH_JAVA_LIBS")?);
    let mut command = Command::new("java");
    command
        .arg("-cp")
        .arg(libraries.join("*"))
        .arg(Path::new(HELPERS).join("Accessibility.java"))
        .arg(mode)
        .arg(output())
        .args(if quick { ["2", "5"] } else { ["8", "21"] });
    external(command, inputs)
}

fn python(mode: &str, quick: bool, inputs: &[&[u8]]) -> Option<(f64, Vec<u8>)> {
    let python = env::var_os("PDFC_PYTHON").unwrap_or_else(|| "python3".into());
    let known = Command::new(&python)
        .args(["-c", "import pdfua, pikepdf"])
        .output()
        .ok()?;
    if !known.status.success() {
        return None;
    }
    let mut command = Command::new(python);
    command
        .arg(Path::new(HELPERS).join("accessibility.py"))
        .arg(mode)
        .arg(output())
        .arg(if quick { "3" } else { "11" });
    external(command, inputs)
}

/// Structure elements of a document.
fn elements(pdf: &[u8]) -> usize {
    let document = Document::load(pdf).expect("load");
    StructureTree::read(&document).map_or(0, |tree| tree.elements().len())
}

/// The seconds of a reference whose result keeps `expected` elements.
fn kept(result: Option<(f64, Vec<u8>)>, expected: usize) -> Option<f64> {
    let (seconds, bytes) = result?;
    let found = elements(&bytes);
    // References may add or join grouping elements.
    assert!(
        found.abs_diff(expected) * 50 <= expected,
        "{found} elements instead of {expected}"
    );
    Some(seconds)
}

fn create(h: &mut Harness, font: &[u8]) {
    for pages in [1, 20, 200] {
        let expected = element_count(pages);
        let mut group = h.group(format!("ua-create/report-{pages}p"));
        let quick = group.is_quick();
        group
            .sample_size(20)
            .ours("pdfc-build", || {
                pdfc_report(black_box(font), pages, Some(UaPart::Ua1))
            })
            .reference("krilla", || krilla_report(black_box(font), pages))
            .context_external("itext", || {
                let pages = pages.to_string();
                kept(
                    java("create-itext", quick, &[font, pages.as_bytes()]),
                    expected,
                )
            })
            // What the tags cost: the same drawing without them.
            .context("pdfc-build-untagged", || {
                pdfc_report(black_box(font), pages, None)
            });
    }
}

/// The same report as PDF/UA-2, which is a PDF 2.0 file: namespaces,
/// structure destinations and XMP in place of the Info dictionary.
fn create_ua2(h: &mut Harness, font: &[u8]) {
    let pages = 20;
    let mut group = h.group(format!("ua2-create/report-{pages}p"));
    group
        .sample_size(20)
        .ours("pdfc-build", || {
            pdfc_report(black_box(font), pages, Some(UaPart::Ua2))
        })
        // No other writer in this bench creates PDF/UA-2, so the context is
        // krilla's PDF/UA-1 file with the same drawing and tags.
        .context("krilla-ua1", || krilla_report(black_box(font), pages));
}

fn merge(h: &mut Harness, report: &[u8], pages: usize) {
    for copies in [2, 20] {
        let inputs = vec![report; copies];
        // Every input keeps its tree; the top element is written once per
        // input or once for all.
        let expected = element_count(pages) * copies + usize::from(copies > 1);
        let ours = pdfc_ops::merge_pdfs(&inputs).expect("merge");
        assert_eq!(elements(&ours), expected);
        assert!(check(&Document::load(&ours).expect("load"), Standard::Ua1).passed());
        let mut group = h.group(format!("ua-merge/{copies}x{pages}p"));
        let quick = group.is_quick();
        group
            .sample_size(20)
            .ours("pdfc-ops", || {
                pdfc_ops::merge_pdfs(black_box(&inputs)).expect("merge")
            })
            .reference_external("pdfbox", || {
                kept(java("merge-pdfbox", quick, &inputs), expected)
            })
            .context_external("itext", || {
                kept(java("merge-itext", quick, &inputs), expected)
            })
            .context_external("qpdf-drops-tags", || {
                let (seconds, bytes) = python("merge", quick, &inputs)?;
                assert_eq!(elements(&bytes), 0, "qpdf keeps tags now");
                Some(seconds)
            });
    }
}

fn extract(h: &mut Harness, report: &[u8], pages: usize) {
    let half: Vec<u32> = (0..pages as u32 / 2).collect();
    let expected = element_count(pages / 2);
    let ours = pdfc_ops::extract_pages(report, &half).expect("extract");
    assert_eq!(elements(&ours), expected);
    let mut group = h.group(format!("ua-extract/{}-of-{pages}p", half.len()));
    let quick = group.is_quick();
    group
        .sample_size(20)
        .ours("pdfc-ops", || {
            pdfc_ops::extract_pages(black_box(report), &half).expect("extract")
        })
        .reference_external("pdfbox", || {
            kept(java("extract-pdfbox", quick, &[report]), expected)
        })
        .context_external("itext", || {
            kept(java("extract-itext", quick, &[report]), expected)
        });
}

/// One file per page.
fn split(h: &mut Harness, report: &[u8], pages: usize) {
    let expected = element_count(1);
    let parts = split_single_pages(report).expect("split");
    assert_eq!(parts.len(), pages);
    assert!(parts.iter().all(|part| elements(part) == expected));
    let mut group = h.group(format!("ua-split/{pages}p"));
    let quick = group.is_quick();
    group
        .sample_size(20)
        .ours("pdfc-ops", || {
            split_single_pages(black_box(report)).expect("split")
        })
        .reference_external("pdfbox", || {
            kept(java("split-pdfbox", quick, &[report]), expected)
        })
        .context_external("itext", || {
            kept(java("split-itext", quick, &[report]), expected)
        });
}

fn validate(h: &mut Harness, name: &str, pdf: &[u8], standard: Standard) {
    let passed = |pdf: &[u8]| check(&Document::load(pdf).expect("load"), standard).passed();
    assert!(passed(pdf));
    let mode = match standard {
        Standard::Ua1 => "check-ua1",
        Standard::Ua2 => "check-ua2",
    };
    let mut group = h.group(format!("{mode}/{name}"));
    let quick = group.is_quick();
    group
        .sample_size(20)
        .ours("pdfc-ua", || assert!(passed(black_box(pdf))))
        .reference_external("verapdf", || {
            let (seconds, verdict) = java(mode, quick, &[pdf])?;
            assert_eq!(String::from_utf8_lossy(&verdict), "pass");
            Some(seconds)
        });
    if standard == Standard::Ua1 {
        group.context_external("pdfua-12-rules", || Some(python("check", quick, &[pdf])?.0));
    }
}

fn read_tree(h: &mut Harness, report: &[u8], pages: usize) {
    let expected = element_count(pages);
    let mut group = h.group(format!("ua-read-tree/{pages}p"));
    let quick = group.is_quick();
    group
        .sample_size(20)
        .ours("pdfc-ua", || {
            assert_eq!(elements(black_box(report)), expected);
        })
        .reference_external("pdfbox", || {
            let (seconds, count) = java("walk-pdfbox", quick, &[report])?;
            assert_eq!(String::from_utf8_lossy(&count), expected.to_string());
            Some(seconds)
        });
}

fn main() {
    let Some(font) = font_bytes() else {
        println!("accessibility: skipped, DejaVu Sans is not installed");
        return;
    };
    let mut h = Harness::from_args();
    create(&mut h, &font);
    create_ua2(&mut h, &font);
    let report = pdfc_report(&font, 20, Some(UaPart::Ua1));
    let large = pdfc_report(&font, 200, Some(UaPart::Ua1));
    merge(&mut h, &report, 20);
    extract(&mut h, &large, 200);
    split(&mut h, &report, 20);
    split(&mut h, &large, 200);
    validate(&mut h, "report-20p", &report, Standard::Ua1);
    validate(&mut h, "report-200p", &large, Standard::Ua1);
    validate(
        &mut h,
        "krilla-20p",
        &krilla_report(&font, 20),
        Standard::Ua1,
    );
    let modern = pdfc_report(&font, 20, Some(UaPart::Ua2));
    validate(&mut h, "report-20p", &modern, Standard::Ua2);
    read_tree(&mut h, &large, 200);
    h.finish();
}
