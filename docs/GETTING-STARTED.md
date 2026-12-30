# Get started

pdf-common is a set of Rust libraries for opening, reading, building and shrinking PDFs. They use no outside code, and you install only the parts you need. You need Rust 1.88 or later.

## Install

Pick one or more groups. Nothing is on by default.

```sh
cargo add pdfc --features pdf,read
```

| Group | What it does | Crates |
| --- | --- | --- |
| `pdf` | Open, repair, decrypt, merge, split, edit and save PDFs | `pdfc-core`, `pdfc-crypto`, `pdfc-ops` |
| `read` | Extract text and outlines, and turn pages into images | `pdfc-core`, `pdfc-content`, `pdfc-text`, `pdfc-render`, `pdfc-raster` |
| `create` | Build new PDFs with text, drawings, images and fonts, tagged for screen readers if you like | `pdfc-build` |
| `accessibility` | Read a PDF's tags, check it against PDF/UA, and tag a file that has none (not in 0.1.0 yet) | `pdfc-core`, `pdfc-ua` |
| `signatures` | Verify the digital signatures and timestamps of a PDF, and sign through a signer of your own (not in 0.1.0 yet) | `pdfc-core`, `pdfc-sign` |
| `check` | Check a PDF against the object model of PDF 2.0 (not in 0.1.0 yet) | `pdfc-core`, `pdfc-check` |
| `compress` | Shrink PDFs and convert them to PDF/A | `pdfc-compress` |
| `images` | JPEG, PNG, WebP, JPEG 2000, JBIG2 and fax images, and color profiles | `pdfc-jpeg`, `pdfc-png`, `pdfc-webp`, `pdfc-jpx`, `pdfc-jbig2`, `pdfc-ccitt`, `pdfc-color` |
| `fonts` | Fonts, text shaping and character encodings | `pdfc-font`, `pdfc-shape`, `pdfc-encoding` |
| `ocr` | Read printed text from images | `pdfc-ocr` |
| `office` | Convert DOCX, XLSX and PPTX to PDF, and write PowerPoint files | `pdfc-office`, `pdfc-pptx` |
| `archives` | DEFLATE, zlib, Brotli and ZIP | `pdfc-flate`, `pdfc-brotli`, `pdfc-zip` |
| `brotli` | PDF streams compressed with Brotli, an extension to PDF 2.0 (adds to `pdf` and `read`) | `pdfc-brotli` |
| `web` | Small HTTP server and HTML, SVG and MathML sanitizer | `pdfc-http`, `pdfc-sanitize` |

Each crate also installs by itself. If you only need PNG images, for example:

```sh
cargo add pdfc-png
```

## Your first program

This merges two files, saves the result and prints the text on its first page. It uses the `pdf` and `read` groups.

```rust
use pdfc::{core::Document, ops, text};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Merge two files.
    let (a, b) = (std::fs::read("a.pdf")?, std::fs::read("b.pdf")?);
    let merged = ops::merge_pdfs(&[&a, &b])?;
    std::fs::write("merged.pdf", &merged)?;

    // Read the text on the first page.
    let doc = Document::load(&merged)?;
    println!("{}", text::extract_text(&doc, 1)?);
    Ok(())
}
```

Inside `pdfc`, each module is one crate without its `pdfc-` prefix: `pdfc::text` is `pdfc-text`.

`merge_pdfs` works in memory. To merge many or large files, read them one at a time and write the result as it is made:

```rust
use pdfc::ops::merge::{MergeOptions, merge_files};
use std::{fs::File, io::{BufWriter, Write}};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut out = BufWriter::new(File::create("merged.pdf")?);
    merge_files(&["a.pdf", "b.pdf", "c.pdf"], &MergeOptions::default(), &mut out)?;
    out.flush()?;
    Ok(())
}
```

If the merge fails, delete the file it was writing: it isn't a complete PDF.

## Where to go next

- [Read PDF pages](READING.md): text, bookmarks and page images, and what isn't supported yet.
- [Create, compress and convert](MEG-117.md): new PDFs, smaller PDFs, PDF/A, and Office files to PDF.
- [Accessible PDF](ACCESSIBILITY.md): tagged files, PDF/UA checks and what PDF 2.0 support covers.
- [Library map](LIBRARY_MAP.md): which library each crate stands in for, and how far it goes.
- [Benchmarks, in plain words](BENCHMARKS.md): how the speed claims are measured.

Every function is described on docs.rs, one site per crate. Start with [pdfc-core](https://docs.rs/pdfc-core), [pdfc-ops](https://docs.rs/pdfc-ops) or [pdfc-text](https://docs.rs/pdfc-text).
