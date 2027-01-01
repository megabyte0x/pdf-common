# Checked against the references' own benchmarks

Our benchmark rows were written by us, so they could favour our code. To check them, pdf-common is also run through **the reference libraries' own benchmarks**, on their own inputs, with the same timing method on both sides. Where a reference ships no benchmark, the closest thing it does ship was used, and that is said below. Two more checks were added in this round: the same jobs against **the fastest library we know of**, and **whole jobs on real PDFs** against programs that do the same.

All numbers come from a Linux cloud machine (Intel Xeon at 2.30 GHz, described in [RESULTS-x86.md](RESULTS-x86.md)), measured on 2026-12-31 and 2027-01-01 at `main` `d0b475f`, which is 0.2.0 plus three merged changes. Speedup is the other side's time divided by ours, so above 1× means pdf-common is faster. The Dec 23 column is the earlier run on a different Xeon, so small differences between the columns mean nothing. Harnesses and exact commands are in `crates/pdfc-bench/upstream/<group>/README.md`.

**The short version:**

- On the references' own inputs, most crates are still faster, but by less than on our own rows, and a few are slower.
- Against the fastest library for a job (libdeflate, simdutf, OpenSSL 4.1), most of the lead goes away.
- On 612 real PDFs, pdf-common is faster than darkline, hayro, PDFium and MuPDF at the jobs they share, and about level with pdfblood. It gets fewer files right than darkline and pdfblood, most of all when it reads text.

## After the speed work of January 1

The tables below are the run at `d0b475f`. The work that followed went into the jobs where a faster library held us under 1.5×. These rows were measured again on the same machine, at `6110ff6`:

| Job | Against | At `d0b475f` | At `6110ff6` (larger and smaller: our output beside theirs) |
| --- | --- | --- | --- |
| Decompress a content stream | libdeflate 1.27 | **0.70×** | **0.81×** |
| Decompress streams of real PDFs | libdeflate 1.27 | 0.62–0.63× | 0.85–0.90× |
| Compress, level 6, content stream | libdeflate 1.27 | **0.62×**, 2% larger | **0.85×**, 4% larger |
| Compress, level 6, text | libdeflate 1.27 | **0.50×**, 8% smaller | **0.77×**, 5% smaller |
| Compress, level 6, text | zlib-ng 2.3.3 | 1.83× | 2.77×, 4% larger |
| UTF-16 to UTF-8, mixed text | simdutf 9.6.0 | **0.56×** | 1.58× |
| UTF-16 to UTF-8, plain ASCII | simdutf 9.6.0 | 1.75× | 1.14–1.4×, it swings with the memory of the output |
| AES-256-CBC decrypt, 1 MB | OpenSSL 4.1.1 | 1.33× | 1.26–1.30×, near the limit of the processor's AES units |

Whole files against pdfblood 0.7.1, on 37 to 49 of the 200 Ubuntu files, best of 3, both on one core:

| Job | At `4967e9d`: total, typical | At `6110ff6`: total, typical |
| --- | --- | --- |
| Read the text | **0.71×**, **0.86×** | 1.74×, 1.60× |
| Merge two files | **0.97×**, 1.10× | 1.08×, 1.17× |
| Turn the pages | 1.03×, 1.06× | 1.13×, 1.10× |
| Split into pages | 1.10×, 1.30× | 1.24×, 1.38× |
| Compress | 1.11×, 1.32× | 1.43×, 1.53× |

Reading the text uses the new `TextReader`, which reads a font once for the whole file. What comes out is the same as before, so the shares of right pages below still hold. What holds the other jobs back is compressing the rewritten objects, which is now about as fast as libdeflate, and one allocation for every name, string and list of a file.

Splitting had a weak spot until the change after `840130d`: where all pages share one list of pictures, each page file got all of them. Now a page file keeps what its content names:

| Split into pages, 195 of the 200 Ubuntu files | At `840130d` | After | pdfblood 0.7.1 |
| --- | ---: | ---: | ---: |
| Size of all page files | 3,825 MB | 1,312 MB | 1,308 MB |
| A file of 14 MB with 153 pages (`massxpert2-doc`) | 2,060 MB, 667 ms | 24 MB, 45 ms | 24 MB, 56 ms |
| A file with 63 pages (`previsat`) | 452 MB | 9.8 MB | 10.5 MB |
| Time against pdfblood: total, typical | 1.17×, 1.29× | 1.29×, 1.23× | |

Times are of whole programs on one core, best of 3, on another day than the table above. Finding out what a page uses means unpacking its content, so an ordinary file splits more slowly than before: by 5% as a program, and by 10% (14% typically) inside one process. Pages with large drawings lose the most, such as 2 to 19 ms for 31 of them. What is left of the difference in size is mostly content that the source stores unpacked: pdfblood packs it, and we copy it as it is.

The 16,818 page files of the 605 test files that split, and 23,310 more parts (three pages each, and files with unused resources added), draw the same as before the change in MuPDF and PDFium, apart from rounding in MuPDF, and have the same text.

## The references' own benchmarks

| Crate | Reference's own benchmark | Dec 23 | Now |
| --- | --- | --- | --- |
| pdfc-jpeg | libjpeg-turbo 3.2.2 `tjbench` | Large images: encode 1.60–1.77×, progressive encode 2.34–2.42×, thumbnail decode 1.81×, decode on one core 0.81–1.11×. Small test images: encode 0.37–0.77×, decode 0.70–1.05×. | Large images: encode 1.52–1.62×, progressive encode 2.64–2.84×, thumbnail decode 1.79×, decode on one core 0.60–0.97×, on four cores 1.38–2.40×. **Small test images (about 120×96): encode 0.45–0.75×, so we are slower;** decode 0.80–1.22×. |
| pdfc-webp | libwebp `dwebp`/`cwebp` timing and its 131-file test corpus (`webp` crate, libwebp 1.3.1) | Corpus on one thread: 1.02× lossy, 1.00× lossless. With our second thread: 1.14× and 1.39×. `cwebp -q 75`: 1.83×. | All 131 files decode to exactly libwebp's pixels. Corpus on one thread: 1.01× lossy, 1.20× lossless. With our second thread: 1.32× and 1.31×. Against the 1.6.0 programs: `cwebp -q 75` 1.57–1.91×, lossless encode 1.04–1.92×, decode 0.81–1.34×. |
| pdfc-png | png 0.18.1 `benches/decoder.rs` and its corpus | 0.86–1.21× on most real files, store-only images about 0.5×. | **About level: 0.85–1.27× on most real files** (one 1.65×, one indexed file 0.71×), large store-only images 0.44–0.85×. Part of the gap is the API: pdfc-png makes a new output buffer for every call, png decodes into the caller's. |
| pdfc-encoding | encoding_rs's author's suite, `encoding_bench` (`b57962b`) | UTF-16 decode 2.3–7.6×, UTF-8 decode 1.13–2.21×, windows-1252 decode 1.44–1.67×, other single-byte decode 0.92–1.25×, encode 0.75–4.12×. | UTF-16 decode 2.2–6.4×, UTF-8 decode 1.10–2.22×, windows-1252 decode 1.47–3.15×, other single-byte decode 0.96–1.35×, Asian encodings 0.72–1.56× (Korean is the slow one), encode 0.80–4.42×. |
| pdfc-font | FreeType 2.15.0 `ftbench` | Character lookup 2.5–3.1× (DejaVu Sans), 11–13× (Inter). | Character lookup 3.2× and 13×; opening a font 8.8× and 7.3×. |
| pdfc-font, pdfc-shape | HarfBuzz 15.2.0 `perf/benchmark-shape` texts, line by line | Roboto English 0.70–0.78×, Source Serif 0.95×, Devanagari 1.23–1.49×, Amiri Arabic 1.21×, Inter 1.37–1.53×. | **Roboto English 0.67–0.77×**, Source Serif 0.95×, Devanagari 1.30×, Amiri Arabic 1.20×, DejaVu 1.24×, Inter 1.55×. Same glyphs on every Latin line, on 9,992 of 10,000 Hindi and 870 of 923 Persian lines. |
| pdfc-raster | Skia `nanobench` workloads, ported (Skia's own build wasn't available) | Blends 1.22–3.53×, small rectangles 1.64–2.24×, anti-aliased clips 0.31–0.76×, path fills 0.49–1.16×. | Blends 1.13–3.80×, small rectangles 1.49–2.12×, **anti-aliased clips 0.31–0.78×, path fills 0.50–1.06×** (one rectangle path 17×). |
| pdfc-crypto | `openssl speed -evp`, OpenSSL 3.5.10 | AES-256-CBC decrypt 1.9–2.8×. From 8 KiB: MD5 1.10–1.13×, SHA-256 0.99–1.05×, SHA-512 0.76–1.11×. 16-byte inputs 2–2.6×. | AES-256-CBC decrypt 1.26–2.05×. From 8 KiB: MD5 1.12–1.13×, SHA-256 0.99–1.01×, **SHA-512 0.82–0.83×**. 16-byte inputs 1.05–1.86×. |
| pdfc-ocr | Tesseract's documented 36-page timing (`benchmark/lstm/README.md`), 5.5.6 | 1.9–2.5× | 1.62×: 8.8 s against 14.2 s, with the same or a lower error rate. Uses AVX-512 VNNI on this chip. Both read the pages as PGM; the TIFF run wasn't possible because this Tesseract was built without TIFF. |
| pdfc-ccitt | fax's corpus benchmark (`bench/unified-corpus`, 42 real scans), ported to fax 0.3.0 | 1.58× in total, 5 of 42 under 1.5× | 1.56× in total, 6 of 42 under 1.5×, lowest 1.41×. Against hayro-ccitt 0.6.0: 1.45×. |
| pdfc-jpx | hayro's `jpx_decode_bench` rule on its 208 test streams | `decode`, the strict decoder: 23 streams decode, 2.21× | `decode`: the same 23, 1.87×. **`decode_image`, the lenient decoder that pdfc-view uses: all 208 decode** (hayro 206, OpenJPEG 184), 1.94× hayro and 1.72× OpenJPEG 2.5.4 in total. Slower on 13 tiny or many-tiled streams, lowest 0.25×. |
| pdfc-jbig2 | none: hayro removed its JBIG2 benchmark. Its 0.5.0 test streams are used. | `decode`: 61 streams decode in both, 0.67× | **`decode`: 0.65×, slower on every stream.** `decode_image`: 1.45× hayro in total over 172 streams, but slower on 55 of them; 2.47× jbig2dec 0.20 over 117 streams, slower on 4. |
| pdfc-content, pdfc-render | PDFium's `testing/resources`, replayed through both (PDFium's own `pdfium_test` needs its build tools) | not run, no corpus | Run for the first time, on the 256 files as of November 2025. **pdfc-render is slower: 0.71× as a typical file**, 63 of 167 compared files at 1.5× or better. It is 5–7× slower on short pages with built-in fonts, and can't draw 49 files. pdfc-view, which is meant for drawing real pages, is below. |
| pdfc-core | qpdf 12.4.4 `performance_check` | not used: whole-process times swing about 2× between runs | not run again, for the same reason |

## Against the fastest library for the job

The targets above are the libraries most software uses. For a few jobs a faster one exists, so this compares with that one too. The harness is `crates/pdfc-bench/upstream/fast-rivals/`.

| Job | Against | Speedup |
| --- | --- | --- |
| Decompress | libdeflate 1.27 | **0.70×** on a PDF content stream, 1.05× on text, 1.66× on random data |
| Decompress | zlib-ng 2.3.3 | 1.39×, 1.60×, 1.76× |
| Compress, level 6 | libdeflate 1.27 | **0.62×** on a content stream, **0.50×** on text. Its output is 2% smaller on the first and 8% larger on the second. |
| Compress, level 6 | zlib-ng 2.3.3 | 0.98× on a content stream, 1.83× on text |
| Compress, level 9 | libdeflate, zlib-ng | 1.23–1.35×, 1.68–3.02× |
| CRC-32, Adler-32 | libdeflate 1.27 | 1.09×, **0.63×** |
| UTF-8 check | simdutf 9.6.0 | 0.95× on plain ASCII, 1.39× on mixed text |
| UTF-16 to UTF-8 | simdutf 9.6.0 | 1.75× on plain ASCII, **0.56×** on mixed text |
| AES-256-CBC decrypt | OpenSSL 4.1.1 | 1.33× for 1 MB in process. By `openssl speed`: 1.26–1.53× up to 256 bytes, **0.85–1.09×** from 1 KiB up. OpenSSL 4 decrypts about twice as fast as 3.5 here. |
| MD5, SHA-256, SHA-512 | OpenSSL 4.1.1 | 1.08×, 1.01×, 0.86× |
| SHA-256, SHA-512, AES-256-CBC decrypt | AWS-LC (aws-lc-rs 1.20.0) | 1.01×, 0.93×, 2.39× |
| WebP decode | libwebp 1.6.0 | 1.15–1.32× lossy, 1.23–1.67× lossless |
| WebP encode | libwebp 1.6.0 | 1.61–2.00× lossy, 1.02–2.07× lossless |

## Whole jobs on real PDFs

612 real PDFs (16,821 pages) from Ubuntu packages and the test files of eleven PDF tools. Judges are MuPDF, Poppler and qpdf, and the rule for "right" is in `crates/pdfc-bench/upstream/documents/coverage.py`. Our side is a small command, `pdfc-docs`, that calls pdfc-text, pdfc-view, pdfc-ops and pdfc-compress.

### How many come out right

| Job | pdf-common | darkline 1.10.2 | pdfblood 0.7.1 | hayro 0.10 | PDFium 8244 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Pages of text (of 16,339) | **92.0%** | 98.5% | 97.9% | – | – |
| Drawn pages (of 1,756) | 97.2% | 98.1% | – | 91.6% | 88.3% |
| Merged pairs (of 592) | 569 | 556 | 583 | – | – |
| Turned files (of 612) | 599 | 606 | 609 | – | – |
| Split files (of 612) | 594 | 608 | 608 | – | – |
| Compressed files (of 612) | **564** | 605 | 604 | – | – |
| Encrypted files (of 612) | 601 | 606 | 604 | – | – |

- **Text:** 1,299 pages are wrong or missing. 806 of them (45 files) are pages where pdfc-text stops at a Type 3 font, common in LaTeX files, 186 (5 files) where it can't read a UTF-16 character map, and 20 (9 files) where it meets optional content (layers).
- **Merging:** 18 pairs are refused: 16 because a file is signed, which is on purpose, and 2 because a file has no pages. 5 merged files have a page that draws differently.
- **Compression:** 25 files are refused because they are encrypted or were repaired on opening, 14 because something in them is damaged or missing, 7 because they are signed. On the 562 files all three got right, 275.9 MB became 242.5 MB with ours, 224.1 MB with darkline and 208.2 MB with pdfblood.

### How fast, as programs

Each file is one run of each program, best of 3, only on files that all of them got right. "Typical" is the geometric mean over files.

| Job | Files | Against darkline: total, typical | Against pdfblood: total, typical | Peak memory, typical: ours, darkline, pdfblood |
| --- | ---: | --- | --- | --- |
| Read the text | 448 | 1.20×, 2.24× | **0.82×**, 0.99× | 5.6, 21.1, 7.7 MB |
| Draw up to 6 pages | 566 | 2.18×, 1.97× | – | 13.1, 30.5 MB |
| Merge two files | 541 | 1.87×, 2.39× | 1.05×, 1.14× | 7.5, 23.0, 9.0 MB |
| Split into pages | 588 | 3.72×, 2.86× | 1.03×, 1.21× | 6.2, 22.2, 7.6 MB |
| Turn the pages | 593 | 2.20×, 2.86× | 1.20×, 1.17× | 5.6, 22.0, 7.3 MB |
| Compress | 558 | 2.14×, 2.80× | 1.54×, 1.65× | 6.6, 24.6, 13.0 MB |
| Encrypt with AES-256 | 592 | 3.30×, 3.93× | 26.6×, 29.6× | 5.9, 20.8, 8.1 MB |

Compression isn't a fair race: ours is faster and saves less. pdfblood's encryption takes about 130 ms even on a small file, and we didn't look into why, so don't quote that ratio.

### How fast, as libraries

In one process, without start-up, by the rule of hayro's own `render_bench` (pages at 72 dpi, drawn, not saved).

| Job | Against | Files, pages | Total | Typical | Ours faster on |
| --- | --- | ---: | ---: | ---: | ---: |
| Draw (pdfc-view) | hayro 0.10.0 | 476, 1,315 | 1.89× | 1.12× | 313 of 476 |
| Draw (pdfc-view) | PDFium 8244 | 476, 1,315 | 1.87× | 1.32× | 374 of 476 |
| Draw (pdfc-view) | MuPDF 1.28.7 | 476, 1,315 | 2.57× | 1.74× | 435 of 476 |
| Read the text (pdfc-text) | PDFium 8244 | 522, 10,665 | 1.26× | 2.30× | 483 of 522 |
| Read the text (pdfc-text) | MuPDF 1.28.7 | 522, 10,665 | 1.66× | 5.16× | 503 of 522 |
| Read the text (pdfc-text) | pdf_oxide 0.3.82 | 522, 10,665 | 5.16× | 5.43× | 515 of 522 |

Drawing is timed on files that ours, hayro and PDFium all draw right. Reading is timed on the 522 of 610 files where pdfc-text reads every page. On those files 92.7% of our pages have the same words as MuPDF's, against 96.7% for PDFium and 94.5% for pdf_oxide.

### pdfblood's own benchmark

Its `benchmark/run.py`, 10 runs, on 12 of its 17 files. The other 5 come from arxiv.org, which this machine couldn't reach.

| Job | Files ours can do | Against pdfblood 0.7.1 | Against qpdf 12.4.4 or pdftotext 24.02 |
| --- | ---: | ---: | ---: |
| Text | 10 of 12 | **0.89×** | 2.41× |
| Split | 10 of 12 | **0.89×** | 1.47× |
| Turn | 11 of 12 | 1.09× | 2.72× |
| Merge all 12 | refused, one file is signed | – | – |

## Where we are slower or wrong

Most useful to fix first, in our view. Rows named like `this` are in [RESULTS-x86.md](RESULTS-x86.md).

1. **Reading text.** 92.0% of pages come out right, against 98.5% for darkline. Type 3 fonts alone are 806 of the 1,299 missing pages, and UTF-16 character maps another 186.
2. **Compressing.** Ours saves 12% on average where pdfblood saves 25% and darkline 19%, and it refuses 48 of 612 files.
3. **Decompressing and compressing streams.** libdeflate is up to 1.2× as fast to decompress and 1.2–1.3× as fast to compress at level 6. Nearly every PDF job includes this work.
4. **Opening long or encrypted files.** qpdf opens a 400-page file 1.5× as fast, and one encrypted with RC4 1.1× as fast (`load/`, `load-encrypted/`), because it reads objects only when they're needed.
5. **pdfc-render.** PDFium draws pages of text 3× as fast (`render/Helvetica` and the two like it). pdfc-view doesn't have this problem on real files.
6. **Hashes.** SHA-256 and MD5 are level with OpenSSL, and SHA-512 takes 1.2× as long.
7. **JBIG2.** The strict `decode` takes 1.5× as long as hayro. `decode_image` is slower on small halftone and Huffman-coded images.
8. **Drawing shapes.** Nested anti-aliased clips take 3× as long as in Skia and big circles 2×.
9. **Tiny JPEGs.** Encoding images of about 120×96 takes up to 2× as long as in libjpeg-turbo.
10. **Shaping Latin text.** HarfBuzz is up to 1.5× as fast with Roboto.

Smaller faults seen on the real files: pdfc-view draws 4 pages wrong where both judges agree, all in two of PyMuPDF's test files; 6 split files have a wrong page; 5 merged files do; and qpdf reports errors in 5 turned, 4 compressed and 6 encrypted files of ours, against none to one of darkline's.

## What couldn't be run

- **Skia's nanobench and PDFium's `pdfium_test`** need their own build systems. Their workloads and files were replayed instead.
- **5 of pdfblood's 17 files** are on arxiv.org, which this machine can't reach.
- **LibreOffice** is 24.2.7 from Ubuntu, not the 26.8.3 that REFERENCES.md names.
- **Four Indic shaping rows** need macOS fonts.
- **Apple Silicon:** everything here is Linux on an Intel chip with AVX-512. On a Mac other code paths run (NEON), so these numbers say nothing about it.

## What this means for public claims

- Say which inputs a number comes from. "1.5× faster than libjpeg-turbo at encoding large photos" is supported; "faster than libjpeg-turbo" on its own is not.
- Say when a result uses more than one core (JPEG decode, WebP decode of large frames) and the reference uses one.
- "Draws real pages faster than PDFium, MuPDF and hayro" is supported for pdfc-view on these files and this machine. It is not true of pdfc-render.
- Don't claim to be faster than every zlib, AES or hash library: libdeflate, simdutf and OpenSSL 4.1 are level or faster on several rows.
- Don't publish a JBIG2 or a general PNG speed claim yet, or a text-reading claim without the share of pages it gets right.
