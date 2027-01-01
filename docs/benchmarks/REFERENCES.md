# Benchmark references

Every speed comparison names one **target** reference, the library the 1.5× goal is measured against, and, where it differs, one **Rust context** row, shown for comparison but not counted toward the goal.

## How references are chosen

1. **Target:** the library most of the industry uses for the job. When that is a C or C++ library with a maintained Rust binding, the target is that library.
2. **Otherwise:** the most-adopted Rust crate for the job, by crates.io downloads and reverse dependencies.
3. **Rust context:** the most-adopted pure-Rust crate, when the target isn't one.
4. **No archived or deprecated libraries.** Replace a reference when its maintainers archive it or point users elsewhere.
5. **Latest stable release, pinned exactly.** Rust crates are pinned in `crates/pdfc-bench/Cargo.toml`, JavaScript packages in `crates/pdfc-bench/package.json`, Python packages in `crates/pdfc-bench/requirements.txt`. Homebrew tools and libraries are listed below with the version measured.

Versions below were checked on 2026-12-31 against crates.io, npm, PyPI and the projects' release pages. The check for open vulnerabilities in OSV.dev is from 2026-12-14.

## References by job

| Job | Bench | Target (1.5× goal) | Rust context | Replaces |
| --- | --- | --- | --- | --- |
| PDF load, merge, rotate, size analysis | `pdf` | qpdf 12.4.4 (C++ library) | lopdf 0.48.0 | lopdf as target |
| PDF editing: split, extract, delete, encrypt | `editing` | qpdf 12.4.4 | lopdf 0.48.0 | lopdf as target |
| PDF editing: n-up, stamp text | `editing` | pdf-lib 1.17.1 (JavaScript) | lopdf 0.48.0 | lopdf as target |
| Content walk and text extraction | `reading` | PDFium chromium/8244 (pdfium-binaries, via pdfium-render 0.9.8) | lopdf 0.48.0; PyMuPDF 2.3, pdf.js 6.5.438 | lopdf as target |
| Page rendering | `reading` | PDFium chromium/8244 in process; for the font pages, PDFium through pypdfium2 5.16.1 | lopdf 0.48.0 + tiny-skia 0.12.0; PyMuPDF 2.3, pdf.js 6.5.438 | lopdf + tiny-skia, and PyMuPDF, PDFium and pdf.js all as targets |
| PDF creation | `creation` | pdf-lib 1.17.1 | lopdf 0.48.0 | lopdf as target |
| PDF compression | `creation` | Ghostscript 10.08.1 | none | Ghostscript version refresh |
| Creating tagged PDF/UA files | `accessibility` | krilla 0.8.2 (Typst's PDF writer) | same; iText 9.8.2 (Java) | none |
| Merging and extracting tagged files | `accessibility` | PDFBox 3.0.8 (Java) | iText 9.8.2; qpdf 12.4.4 through pikepdf, which drops the tags | none |
| PDF/UA checks | `accessibility` | veraPDF 1.30.4 (Java) | pdfua 0.1.3 (Python, 12 rules) | none |
| Reading the structure tree | `accessibility` | PDFBox 3.0.8 | none | none |
| Office to PDF | `creation` | LibreOffice 26.8.3 | none | LibreOffice version refresh |
| PPTX writing | `pptx` | pptxgenjs 4.0.1 | none | pptxgenjs 3.12.0 |
| MD5, SHA-256, SHA-512, AES-256-CBC | `crypto` | OpenSSL 3.5.10 | md-5 0.11.0, sha2 0.11.3, aes 0.9.4 + cbc 0.2.1 | RustCrypto as target |
| zlib compress and decompress | `flate` | zlib 1.4 | flate2 1.2.0 (runs on zlib-rs here, because `zip` turns that on) | flate2 as target |
| CRC-32, Adler-32 | `flate` | zlib 1.4 | crc32fast 1.5.6, adler2 2.0.1 | crc32fast, adler2 as target |
| Text encodings | `encoding` | encoding_rs 0.8.44 (Firefox) | same | none |
| Font parsing and outlines | `font` | FreeType 2.15.0 | skrifa 0.50.0 | ttf-parser (maintenance mode) |
| Text shaping and layout | `font`, `engines` | HarfBuzz 15.2.0 | HarfRust 0.16.2 | rustybuzz (archived) |
| Font subsetting | `font` | HarfBuzz hb-subset 15.2.0 | subsetter 0.2.6 | subsetter as target |
| JPEG decode and encode | `jpeg`, `jpeg_decode` | libjpeg-turbo 3.2.2 | zune-jpeg 0.5.19 (decode), jpeg-encoder 0.7.1 (encode) | jpeg-decoder (maintenance mode) |
| PNG decode and encode | `png` | png 0.18.1 (Chromium's PNG decoder since M136) | same | none |
| WebP | `webp` | libwebp (webp 0.3.1) | image-webp 0.2.5 | none |
| JPEG 2000 | `engines` | hayro-jpeg2000 0.6.0, until OpenJPEG ships a fix (see below) | none | version refresh |
| CCITT fax | `engines` | fax 0.3.0 (used by `tiff` and `image`) | hayro-ccitt 0.6.0 | hayro-ccitt as target |
| JBIG2 | `engines` | hayro-jbig2 0.5.0 | none | version refresh |
| ICC and Lab color | `engines` | LittleCMS 2.20 | moxcms 0.9.3 | moxcms as target |
| 2D rasterization | `raster` | Skia (skia-safe 0.159.0) | tiny-skia 0.12.0 | tiny-skia as target |
| ZIP read and write | `zip` | zip 9.10.1 | same | version refresh |
| HTML sanitization | `sanitize` | ammonia 4.2.9 | same | none |
| HTTP serving | `http` | hyper 1.13.1 | same | tiny_http (unmaintained since 2024) |
| OCR | `ocr` | Tesseract 5.5.6 | none | version refresh |

## Known limits

- **Font-page rendering:** the in-process PDFium bench covers the grid page and text extraction. The Helvetica, Times-Roman and Courier pages are rendered by the Python and JavaScript helpers, so PDFium through pypdfium2 (its bundled build, 8216) is the target there.
- **JPEG 2000:** the industry library is OpenJPEG, but 2.5.4, the latest release, has an unfixed encoder bug (CVE-2026-107080, medium; fix in [PR #1674](https://github.com/uclouvain/openjpeg/pull/1674)). OpenJPEG becomes the target, with hayro-jpeg2000 as Rust context, once a release or a patched Homebrew build includes the fix.
  OpenJPEG 2.5.4 is still installed as a Homebrew dependency of Ghostscript and Tesseract. Those benches only decode our own fixtures with it, which never reaches the affected encoder code.
- **JBIG2:** the industry decoder is jbig2dec (C, used by MuPDF and Ghostscript), but its Rust bindings were last released in 2020. hayro-jbig2 is the most-adopted maintained option.
- **CCITT:** libtiff has no maintained Rust binding that exposes its fax decoder, so the target is `fax`, the CCITT decoder that the `tiff` and `image` crates use.
- **ZIP, HTML sanitization, HTTP, text encodings and PNG:** the most-adopted implementation is itself a Rust crate, so the target and the Rust context are the same.
- **Accessibility:** the Java and Python references time themselves inside a warm process, so their start-up isn't counted. iText is AGPL-3.0 and also lays the text out, so it is shown for comparison only. The versions were checked on 2026-12-29 and are pinned in `crates/pdfc-bench/helpers/accessibility/pom.xml` and `crates/pdfc-bench/requirements.txt`.
- **External processes:** Ghostscript, LibreOffice, Tesseract, pdf-lib and pptxgenjs run as separate processes. Their timings include process startup unless the harness times inside the process; each bench file says which.

## Faster or whole-program rivals

These aren't targets, because fewer programs use them, but a claim to be the fastest has to hold against them. They are raced outside `benches/`, in `crates/pdfc-bench/upstream/fast-rivals` and `crates/pdfc-bench/upstream/documents`, and the results are in [UPSTREAM.md](UPSTREAM.md).

| Job | Rival |
| --- | --- |
| zlib streams, checksums | libdeflate 1.27, zlib-ng 2.3.3 |
| UTF-8 and UTF-16 | simdutf 9.6.0 |
| Hashes, AES | OpenSSL 4.1.1 (3.5 stays the target while it is the long-term release), AWS-LC through aws-lc-rs 1.20.0 |
| WebP | libwebp 1.6.0 (the `webp` crate bundles 1.3.1) |
| JPEG 2000, JBIG2 | OpenJPEG 2.5.4, jbig2dec 0.20 |
| Drawing pages | hayro 0.10.0, PDFium chromium/8244, MuPDF 1.28.7 |
| Reading text | pdf_oxide 0.3.82, PDFium, MuPDF |
| Whole files as a program | darkline 1.10.2, pdfblood 0.7.1 |
