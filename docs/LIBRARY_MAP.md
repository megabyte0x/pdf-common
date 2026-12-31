# Library map

The libraries pdf-common rebuilds, what each crate covers, and where each one stands. "Covers" lists the parts of each library a PDF toolchain typically calls; pdf-common rebuilds those parts, not each library's full surface.

## Rust libraries

| Library | Licence | Covers | pdf-common crate | Status |
| --- | --- | --- | --- | --- |
| lopdf 0.47 | MIT | Load, page tree, xref inspection, encryption detection, `save_modern` | `pdfc-core` | Done |
| flate2, miniz_oxide, zlib-rs, adler2, crc32fast | MIT/Apache-2.0, Zlib | FlateDecode streams, object-stream output | `pdfc-flate` | Done |
| brotli, brotli-decompressor | BSD-3-Clause/MIT | BrotliDecode streams (PDF 2.0 extension), WOFF2 | `pdfc-brotli` | Done; the encoder is near zlib level 6 in size, not near quality 11 |
| aes, cbc, ecb, md-5, sha2 (and RC4) | MIT/Apache-2.0 | Password encryption, AES-GCM, hashes, and checking RSA, ECDSA and EdDSA signatures | `pdfc-crypto` | Done |
| weezl | MIT/Apache-2.0 | LZWDecode | `pdfc-core` (filters) | Done |
| nom | MIT | Lexer/parser | `pdfc-core` (hand-written parser) | Done |
| encoding_rs, stringprep | MIT/Apache-2.0 | WHATWG codecs, PDF strings and glyph names | `pdfc-encoding`, `pdfc-core` | Streaming conversion, and SASLprep for AES-256 passwords. No fixed-buffer API |
| wasm-bindgen, js-sys | MIT/Apache-2.0 | WASM glue | `pdfc-wasm` (plain C ABI, no glue) | Done |
| zip | MIT | Archive read/write | `pdfc-zip` | Done |
| jpeg-encoder | MIT/Apache-2.0 | Baseline JPEG encoding | `pdfc-jpeg` | Done |
| lopdf-based size analysis, merge, rotation | — | Common PDF operations | `pdfc-ops`, `pdfc-wasm` | Done |
| tiny-skia | BSD-3-Clause | Paths, images, gradients, clipping, blend modes and transparency groups | `pdfc-raster` | Drawing only. Pages are drawn by `pdfc-render`, which uses it, and by `pdfc-view`, which has its own |

## PDF image filters and text layout

| Standard | Crate | PDF consumer |
| --- | --- | --- |
| ITU T.4 / T.6 | `pdfc-ccitt` | CCITTFaxDecode and raw MMR for JBIG2 |
| ITU T.88 | `pdfc-jbig2` | JBIG2Decode: all region types with MMR, arithmetic and Huffman coding for viewers, and a strict subset |
| ITU T.800 | `pdfc-jpx` | JPXDecode, all of Part 1 through `decode_image`; strict single-tile 8-bit grayscale and RGB subset through `decode` |
| PDF color spaces and ICC | `pdfc-color` | Images, strokes and fills in `pdfc-render` and `pdfc-view` |
| OpenType layout | `pdfc-shape` | Positioned runs for `pdfc-build` using `pdfc-font` |

## Embedded server

`pdfc-http` covers the local serving use case of FlyingFox, with `hyper` as its benchmark reference. It supports HTTP/1.1 routing, static files, byte ranges, WebSockets and a static-server C interface. TLS, HTTP/2, HTTP/3 and WebSocket extensions are outside its scope.

## JavaScript libraries

| Library | Licence | Covers | pdf-common crate | Status |
| --- | --- | --- | --- | --- |
| pdf-lib | MIT | Create/load docs, copyPages, embedJpg/Png/Font, drawText/Line/Rectangle/Image, embedPage, setRotation, save | `pdfc-ops` (copy/split), `pdfc-build` | [Creation and drawing subset](MEG-117.md) |
| @pdf-lib/fontkit | MIT | SFNT, collections, WOFF/WOFF2, outlines, layout and subsets | `pdfc-font` | TrueType, CFF and CFF2 subsets. Complex shaping covers Arabic, Hebrew and selected Indic scripts. No vertical layout |
| @pdf-lib/upng | MIT | PNG read/write, APNG frames | `pdfc-png` | APNG encoding is RGBA8 only. No gamma or colour management |
| jszip | MIT or GPL-3.0 | Archives of split PDFs, EPUB, PPTX | `pdfc-zip` | Done |
| MozJPEG (@jsquash/jpeg) | IJG/BSD, Apache-2.0 | Baseline and progressive encode, sequential and progressive decode | `pdfc-jpeg` | No arithmetic coding, 12-bit encoding or CMYK encoding |
| libwebp (@jsquash/webp) | BSD-3-Clause, Apache-2.0 | VP8 and VP8L read/write, animated encode and decode | `pdfc-webp` | Lossy sides up to 16,383 pixels, lossless up to 16,384. No metadata writing, or cropping and scaling during decode |
| spark-md5 | WTFPL | File fingerprints | `pdfc-crypto` | Done |
| pako | MIT, Zlib | DEFLATE in JS | `pdfc-flate` | Done |
| DOMPurify | MPL-2.0 or Apache-2.0 | HTML, SVG and MathML sanitisation | `pdfc-sanitize` | String output. No hooks or live DOM output |
| jspdf + html2canvas | MIT | HTML→PDF | `pdfc-build` | Basic HTML text layout only, no CSS or canvas |
| pptxgenjs | MIT | Generate presentations, including tables and charts | `pdfc-pptx` | Write only. No animations, media playback or automatic PDF conversion |
| transformers.js + Whisper | Apache-2.0 / MIT | Speech recognition | — | Outside this library's scope |

## Larger engines

| Engine | Licence | Covers | pdf-common crate | Status |
| --- | --- | --- | --- | --- |
| pdf.js | Apache-2.0 | Rendering pages, text extraction, outlines | `pdfc-view`, `pdfc-content`, `pdfc-text`, `pdfc-render` | [Reading candidates and gaps](READING.md) |
| PDFium | BSD-3-Clause | Viewing and editing | `pdfc-view`, `pdfc-render` | `pdfc-view` draws pages. Page editing and form filling are in `pdfc-ops`. There is no editor to click in |
| coherentpdf | AGPL-3.0-or-later | Page editing, splitting, merging, turning, imposition, stamps and overlays | `pdfc-ops` | Also supports bookmarks, labels, attachments and metadata. Encryption on save with `pdfc_ops::doc::save_encrypted` |
| PyMuPDF | AGPL-3.0-only | Page boxes, redaction, image and font inventory | `pdfc-ops` | Redaction covers vector paths and shadings visually without removing them. Text extraction is in `pdfc-text`, without vertical text. Pages become images with `pdfc-view` or `pdfc-render`. PDFs are not converted to other document formats |
| Ghostscript | AGPL-3.0-only | Compression, PDF/A, rasterising | `pdfc-compress` | Stream recompression, JPEG downsampling, font subsetting and a [closed PDF/A subset](MEG-117.md). Rasterising is in `pdfc-view` and `pdfc-render` |
| veraPDF | GPL-3.0 or MPL-2.0 | PDF/UA-1 and PDF/UA-2 validation | `pdfc-ua` | [Covered rules and gaps](ACCESSIBILITY.md). No PDF/A profiles. `pdfc_ua::tagging` adds tags, but nothing else is repaired |
| Arlington PDF Model checker | Apache-2.0 | Checking the objects of a file against the model of PDF | `pdfc-check` | [What is checked and what is not](PDF20.md#checking-a-file-against-the-model). The model's data is carried; its checker is not used. Rules the model states with functions this crate does not implement are counted, not judged |
| pyHanko, OpenSSL | MIT, Apache-2.0 | Verifying and making signatures | `pdfc-sign` | [Verifies signatures and timestamps, and signs, visibly or not](PDF20.md#verifying-signatures). The key stays with the caller |
| PDFBox, iText | Apache-2.0, AGPL-3.0 | Merging and splitting tagged files | `pdfc-ops` | Tags, bookmarks and named destinations are kept. `merge_files` holds one input in memory at a time |
| krilla | MIT or Apache-2.0 | Creating tagged PDF/UA files | `pdfc-build` | [Tags for text, lists, tables, links, notes, figures, form fields and annotations](ACCESSIBILITY.md) |
| Tesseract | Apache-2.0 | Printed text recognition with fast and best LSTM models | `pdfc-ocr` | Requires external traineddata. Word lists are supplied by the caller, not read from traineddata. No legacy engine or script detection |
| LibreOffice | MPL-2.0 | Office formats→PDF | `pdfc-office` | [DOCX, XLSX and PPTX subset](MEG-117.md) |
