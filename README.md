# pdf-common

From-scratch Rust implementations of the libraries a PDF toolchain depends on. Every library crate here is written from the public specifications with **no third-party dependencies**, so the whole stack is ours to audit, optimise and ship.

Each crate is a *candidate*: it is compared with a reference implementation (`crates/pdfc-bench`) and replaces it only once it matches its behaviour and is at least 50% faster.

## Install what you need

Every library is its own crate, so you can add just one, such as `cargo add pdfc-png`. To add several of the same kind, use `pdfc` and turn on a group. Nothing is on by default.

```sh
cargo add pdfc --features pdf,images
```

| Group | Crates | What it does |
| --- | --- | --- |
| `pdf` | `pdfc-core`, `pdfc-crypto`, `pdfc-ops` | Open, repair, decrypt, merge, split, edit and save PDFs |
| `read` | `pdfc-core`, `pdfc-content`, `pdfc-text`, `pdfc-render`, `pdfc-raster` | Extract text and outlines, and turn pages into images |
| `create` | `pdfc-build` | Build new PDFs with text, drawings, images and fonts, tagged for screen readers if you like |
| `accessibility` | `pdfc-core`, `pdfc-ua` | Read a PDF's tags, check it against PDF/UA, and tag a file that has none (new in 0.1.1) |
| `signatures` | `pdfc-core`, `pdfc-sign` | Verify the digital signatures and timestamps of a PDF, and sign through a signer of your own (new in 0.1.1) |
| `check` | `pdfc-core`, `pdfc-check` | Check a PDF against the object model of PDF 2.0: required keys, types, allowed values, versions (new in 0.1.1) |
| `compress` | `pdfc-compress` | Shrink PDFs and convert them to PDF/A |
| `images` | `pdfc-jpeg`, `pdfc-png`, `pdfc-webp`, `pdfc-jpx`, `pdfc-jbig2`, `pdfc-ccitt`, `pdfc-color` | JPEG, PNG, WebP, JPEG 2000, JBIG2 and fax images, and color profiles |
| `fonts` | `pdfc-font`, `pdfc-shape`, `pdfc-encoding` | Fonts, text shaping and character encodings |
| `ocr` | `pdfc-ocr` | Read printed text from images |
| `office` | `pdfc-office`, `pdfc-pptx` | Convert DOCX, XLSX and PPTX to PDF, and write PowerPoint files |
| `archives` | `pdfc-flate`, `pdfc-brotli`, `pdfc-zip` | DEFLATE, zlib, Brotli and ZIP |
| `brotli` | adds to `pdf` and `read` | PDF streams compressed with Brotli, an extension to PDF 2.0 |
| `web` | `pdfc-http`, `pdfc-sanitize` | Small HTTP server and HTML, SVG and MathML sanitizer |

A group also brings in the crates it's built on. For example, `read` needs the image and font crates to draw pages.

**From Python:** the [`pdfc` package](docs/PYTHON.md) merges, splits, encrypts, reads, draws, compresses and OCRs PDFs and converts Office files, in one wheel with nothing else to install. It is not on PyPI yet.

## Crates

| Crate | Reference or use | What it covers today |
| --- | --- | --- |
| `pdfc-flate` | flate2, miniz_oxide, zlib-rs, crc32fast, adler2 (Rust); pako (JS) | Raw DEFLATE and zlib compress/decompress (levels 0–9), CRC-32, Adler-32, output limits, tolerant mode for truncated PDF streams |
| `pdfc-brotli` | brotli, brotli-decompressor | Brotli compress and decompress (RFC 7932), the large window of RFC 9841, output limits; behind PDF's `BrotliDecode` filter and WOFF2 fonts |
| `pdfc-crypto` | md-5, sha2, aes, cbc, ecb (via lopdf); spark-md5 (JS) | MD5, SHA-1, SHA-256/384/512, SHA-3, HMAC, RC4, constant-time AES-128/192/256 with hardware acceleration and a bit-sliced fallback, CBC/ECB, GCM and key wrap, and signature verification (RSA, ECDSA, Ed25519, Ed448), for PDF security handlers, fingerprints and signatures |
| `pdfc-core` | lopdf 0.47, nom, weezl | PDF object model, hardened parser (xref tables and streams, object streams, incremental updates, xref recovery), filters (Flate + predictors, LZW, ASCIIHex, ASCII85, RunLength), Standard Security Handler decryption R2–R6, classic and compressed (object-stream) writer |
| `pdfc-ops` | lopdf, pdf-lib, coherentpdf, PyMuPDF | Size analysis, merge that keeps bookmarks, links, forms, attachments, layers and tags, splitting and page extraction that keep tags, turning all or chosen pages, page selection, crop and scale, imposition, stamps, laying one document over or under another page by page, redaction, bookmarks, labels, metadata and attachments, and the document-level objects of PDF 2.0: associated files, document parts, collections, requirements and viewer preferences, form filling that draws the fields, and 3D, rich media and map data as data. Encryption on save lives in `pdfc-core` |
| `pdfc-wasm` | wasm-bindgen | PDF jobs for browsers and Node.js over a small C ABI without wasm-bindgen glue. The [npm package](npm/README.md) `pdf-common` wraps it for JavaScript and TypeScript (not published yet) |
| `pdfc-zip` | jszip, `zip` | ZIP reader and writer, stored/deflate, ZIP64, zip-slip path checks, EPUB-safe `mimetype` layout |
| `pdfc-jpeg` | MozJPEG, jpeg-encoder, jpeg-decoder, zune-jpeg | Baseline and progressive encoding, sequential and progressive Huffman decoding, scaling, metadata and JFIF density patching |
| `pdfc-encoding` | encoding_rs | WHATWG codecs, streaming conversion, PDF encodings, glyph names and text strings |
| `pdfc-font` | fontkit, ttf-parser, rustybuzz, subsetter | OpenType, TrueType, collections and WOFF/WOFF2, outlines, layout with Arabic, Hebrew and selected Indic shaping, and TrueType/CFF/CFF2 subsetting |
| `pdfc-png` | png, upng | PNG read/write, APNG decoding with compositing and RGBA8 APNG encoding |
| `pdfc-webp` | libwebp, image-webp | Lossy and lossless still images and animations, streaming decoding |
| `pdfc-raster` | tiny-skia | Paths, strokes, clips, images, gradients, masks and PDF transparency groups |
| `pdfc-sanitize` | DOMPurify, ammonia | HTML, SVG and MathML parsing, filtering and serialisation |
| `pdfc-http` | FlyingFox, tiny_http | Embedded HTTP/1.1 server, routing, static files, WebSockets and a C ABI |
| `pdfc-pptx` | pptxgenjs | Write new presentations with text, shapes, images, tables and charts |
| `pdfc-ocr` | Tesseract | Printed text recognition using caller-supplied LSTM traineddata |
| `pdfc-content` | PDF content interpreter | Page traversal, graphics state, images and nested form events |
| `pdfc-text` | pdf.js, PyMuPDF | Text, glyph positions, outlines and destinations |
| `pdfc-render` | PDFium, pdf.js | Rasterize page content with embedded or caller-supplied fonts |
| `pdfc-view` | MuPDF, PDFium | Draw any page the way a viewer does: tolerant reading, all font and image kinds, blending, patterns and very heavy pages, on all cores (new in 0.1.1) |
| `pdfc-build` | pdf-lib, jsPDF, krilla | Drawing, fonts, images, embedded pages and basic HTML text, and [tagged PDF/UA documents](docs/ACCESSIBILITY.md) |
| `pdfc-ua` | veraPDF | Structure tree reader and [PDF/UA-1 and PDF/UA-2 checks](docs/ACCESSIBILITY.md) of what software can test, and [tags for files without them](docs/ACCESSIBILITY.md#tag-a-file-that-has-no-tags) |
| `pdfc-sign` | pyHanko, OpenSSL | [Verifies PDF signatures](docs/PDF20.md#verifying-signatures): certificates, CMS and CAdES containers, timestamps, revocation, and what each signature covers. [Signs](docs/PDF20.md#signing) through a signer you supply; holds no keys |
| `pdfc-check` | Arlington PDF Model checker, veraPDF | [Checks every object of a PDF against the object model of PDF 2.0](docs/PDF20.md#checking-a-file-against-the-model): required keys, types, allowed values, references, versions and deprecations (new in 0.1.1) |
| `pdfc-compress` | Ghostscript | Stream recompression, optional JPEG downsampling and font subsetting, and a [closed PDF/A subset](docs/MEG-117.md) |
| `pdfc-office` | LibreOffice | [DOCX, XLSX and PPTX conversion and limits](docs/MEG-117.md) |
| `pdfc-ccitt` | T.4 / T.6 | Group 3 and Group 4 monochrome fax decoding |
| `pdfc-jbig2` | T.88 | Embedded single-page JBIG2: a tolerant decoder for all region types and coders, and a strict one for generic and text regions |
| `pdfc-jpx` | JPEG 2000 Part 1 | Any JP2 or J2K image, lossless or lossy, at full or reduced size and on several threads |
| `pdfc-color` | PDF color spaces | Indexed RGB, CalGray, Lab, Separation, DeviceN and gray, RGB and CMYK ICC profiles |
| `pdfc-shape` | OpenType | Positioned Latin, Arabic, Hebrew and selected Indic runs, and mixed-direction lines |
| `pdfc-bench` | — | Head-to-heads against each replaced library on a std-only timing harness. The only crate allowed external dependencies (the compared libraries themselves); never shipped |

The full library map, with licences and what is still to be built, is in [docs/LIBRARY_MAP.md](docs/LIBRARY_MAP.md). The staged plan is in [docs/ROADMAP.md](docs/ROADMAP.md).

## Engineering standards

- **No external dependencies** in library crates. `scripts/check-no-external-deps.py` enforces it in CI.
- **`unsafe` is forbidden by default.** Local exceptions cover C interfaces in `pdfc-wasm` and `pdfc-http`, and CPU-specific acceleration in `pdfc-flate`, `pdfc-crypto`, `pdfc-encoding`, `pdfc-jpeg`, `pdfc-png`, `pdfc-webp`, `pdfc-raster` and `pdfc-ocr`.
- **Hostile input is the default.** Parsers never panic on malformed data, bound every allocation that input controls, and cap nesting, object counts, decompressed size and `/Prev` chains.
- **[TigerStyle](https://tigerstyle.dev).** See the [resource limits and review notes](docs/TIGERSTYLE.md). Functions assert their arguments, invariants and results, including what must not happen: `assert!` at API and block boundaries, `debug_assert!` inside per-byte and per-symbol loops so release speed is unchanged, `const` assertions between constants, and never an assertion on input, which still gets an error. Loops have evident bounds and input-driven sizes explicit limits, parsers avoid recursion (or keep a hard depth limit), allocations are sized up front and kept out of hot loops, and names are big-endian (`MATCH_LENGTH_MAX`, `WINDOW_SIZE_BYTES`).
- **Original code only.** Implementations follow RFC 1950/1951, FIPS 180-4/197, RFC 1321, ITU T.81, PKWARE APPNOTE and ISO 32000. No source code of the replaced libraries is copied. One ARM kernel in `pdfc-crypto` runs its SHA-256 rounds in the same instruction order as OpenSSL's, and its portable GCM multiplier uses BearSSL's method.
- Clippy pedantic, rustdoc on every public item, `rustfmt`, MSRV 1.88, Rust 2024 edition.

## Build and check

```sh
export RUSTFLAGS="-D warnings"
python3 scripts/check-no-external-deps.py
cargo fmt --all --check
cargo build --workspace --exclude pdfc-bench
cargo clippy --workspace --exclude pdfc-bench --all-targets -- -D clippy::undocumented_unsafe_blocks
cargo test --workspace --exclude pdfc-bench
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --exclude pdfc-bench --no-deps
cargo build -p pdfc-wasm --target wasm32-unknown-unknown --profile wasm
RUSTFLAGS="" cargo +1.88.0 check --workspace --exclude pdfc-bench
RUSTFLAGS="" cargo test -p pdfc-bench
RUSTFLAGS="" cargo bench -p pdfc-bench --no-run
```

The pages at [pdfc.megabyte.sh/docs](https://pdfc.megabyte.sh/docs/) are made from `docs/`. After changing a page there, run `python3 scripts/build-docs.py` and commit `site/docs/`.

Font parity depends on installed fonts. Optional presentation comparisons require LibreOffice or Node with pptxgenjs. OCR parity needs system fonts and `PDFC_OCR_MODEL` or an installed `eng.traineddata`. The Tesseract comparison also needs the `tesseract` executable. Missing fixtures can skip comparisons. Use `cargo test -p pdfc-bench --test ocr_parity -- --nocapture` to see what ran.

## Benchmarks

```sh
cargo bench -p pdfc-bench                 # everything
cargo bench -p pdfc-bench --bench engines # CCITT, JBIG2, JPEG 2000, ICC and shaping
cargo bench -p pdfc-bench --bench pdf     # PDF load, size analysis, merge, rotate
```

[Benchmarks in plain words](docs/BENCHMARKS.md) · [Intel x86-64 results](docs/benchmarks/RESULTS-x86.md) · [Apple M2 results](docs/benchmarks/RESULTS-mac.md) · [References' own benchmarks](docs/benchmarks/UPSTREAM.md) · [What the speed is worth](docs/WHY-PDF-COMMON.md) · [Showcase site](https://pdfc.megabyte.sh)

The other groups are `flate`, `crypto`, `zip`, `jpeg`, `jpeg_decode`, `png`, `webp`, `encoding`, `font`, `raster`, `sanitize`, `http`, `pptx`, `ocr`, `editing`, `creation`, `reading` and `accessibility`. Compiling a benchmark does not establish a speedup.

## Licence

[Apache-2.0](LICENSE). You can use pdf-common in open or closed products. If you distribute it, or something built from it, include a copy of the licence and the credit in [NOTICE](NOTICE), which names this repository.

Generated data tables in `pdfc-brotli`, `pdfc-encoding`, `pdfc-font`, `pdfc-ops`, `pdfc-sanitize` and `pdfc-text` come from Adobe, Unicode, WHATWG and IETF sources. Their notices are in those crates and keep their own terms.
