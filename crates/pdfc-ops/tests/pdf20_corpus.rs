//! Runs every PDF found in the PDF 2.0 corpus folder through open, save,
//! merge, extract and rotate. The corpus is not part of this repository:
//! `scripts/fetch-pdf20-corpus.sh` downloads it into `target/pdf20-corpus`
//! (or set `PDFC_PDF20_CORPUS`). Without the folder the test passes empty.
//!
//! What must hold for every file: no panic, and every output that an
//! operation returns loads again with the same number of pages. An
//! operation may refuse a file with an error.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use std::fs;
use std::path::{Path, PathBuf};

use pdfc_core::Document;

/// Files larger than this are skipped, so that a stray download cannot make
/// the test run long.
const MAX_FILE_BYTES: u64 = 32 << 20;
/// Directory levels walked below the corpus root.
const MAX_WALK_DEPTH: usize = 8;

fn corpus_root() -> PathBuf {
    std::env::var_os("PDFC_PDF20_CORPUS").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/pdf20-corpus"),
        PathBuf::from,
    )
}

fn pdf_files(directory: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if depth < MAX_WALK_DEPTH {
                pdf_files(&path, depth + 1, out);
            }
        } else if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
            && entry.metadata().is_ok_and(|m| m.len() <= MAX_FILE_BYTES)
        {
            out.push(path);
        }
    }
}

fn pages_of(bytes: &[u8]) -> usize {
    Document::load(bytes)
        .expect("output loads")
        .page_ids()
        .len()
}

#[test]
fn pdf20_corpus() {
    let mut files = Vec::new();
    pdf_files(&corpus_root(), 0, &mut files);
    files.sort();
    let mut opened = 0_usize;
    for path in &files {
        let bytes = fs::read(path).expect("read corpus file");
        let Ok(document) = Document::load(&bytes) else {
            continue;
        };
        opened += 1;
        let pages = document.page_ids().len();
        let name = path.display();
        if !document.is_encrypted() {
            assert_eq!(pages_of(&document.save()), pages, "{name}: save");
            assert_eq!(
                pages_of(&document.save_modern()),
                pages,
                "{name}: save_modern"
            );
        }
        if let Ok(merged) = pdfc_ops::merge::merge_pdfs(&[&bytes, &bytes]) {
            assert_eq!(pages_of(&merged), pages * 2, "{name}: merge");
        }
        if let Ok(rotated) = pdfc_ops::rotate::rotate_pdf_right_angle(&bytes, 90) {
            assert_eq!(pages_of(&rotated), pages, "{name}: rotate");
        }
        if pages > 0 {
            if let Ok(first) = pdfc_ops::split::extract_pages(&bytes, &[0]) {
                assert_eq!(pages_of(&first), 1, "{name}: extract");
            }
            if let Ok(first) =
                pdfc_ops::subset::PageSubsetter::new(&bytes).and_then(|s| s.extract(&[0]))
            {
                assert_eq!(pages_of(&first), 1, "{name}: subset");
            }
        }
    }
    // Every file of the corpus is a PDF; an empty folder opens none.
    assert!(opened > 0 || files.is_empty(), "no corpus file opened");
}
