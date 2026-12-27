//! Writes the four inputs of the `pdf` benchmark's `load/*` rows to a
//! directory, for harnesses that run outside the bench (such as qpdf's own
//! process-level timing in `upstream/crypto-core/`):
//! `cargo run --release -p pdfc-bench --example pdf_fixtures -- <dir>`.
#![allow(missing_docs, clippy::print_stdout, clippy::expect_used)]

use pdfc_bench::{image_pdf, text_pdf};

fn main() {
    let dir = std::env::args().nth(1).expect("usage: pdf_fixtures <dir>");
    std::fs::create_dir_all(&dir).expect("create directory");
    // The same calls as `fixtures()` in benches/pdf.rs.
    let fixtures = [
        ("text-40p", text_pdf(40, false)),
        ("text-40p-objstm", text_pdf(40, true)),
        ("text-400p", text_pdf(400, false)),
        ("image-6MiB", image_pdf(1448, 1448)),
    ];
    for (name, bytes) in fixtures {
        let path = format!("{dir}/{name}.pdf");
        std::fs::write(&path, &bytes).expect("write fixture");
        println!("{path}: {} bytes", bytes.len());
    }
}
