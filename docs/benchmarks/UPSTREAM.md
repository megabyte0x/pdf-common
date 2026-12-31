# Checked against the references' own benchmarks

Our benchmark rows were written by us, so they could favour our code. To check them, each crate we worked on in December 2026 was also run through **the reference library's own benchmark**, on the reference's own inputs, with the same timing method on both sides. Where the reference ships no benchmark, the closest thing it does ship was used, and that is said below.

All numbers here come from the Intel Xeon machine described in [RESULTS-x86.md](RESULTS-x86.md), measured on 2026-12-23. Speedup is the reference's time divided by ours, so above 1× means pdf-common is faster. The harnesses and exact commands are in `crates/pdfc-bench/upstream/<group>/README.md`.

**The short version:** on the references' own inputs, most crates are still faster, but often by less than on our own rows, and a few are slower. Those are listed plainly so that published claims stay honest.

| Crate | Reference's own benchmark | What we found |
| --- | --- | --- |
| pdfc-jpeg | libjpeg-turbo `tjbench` 3.2.1 | Large images: baseline encode 1.60–1.77×, progressive encode 2.34–2.42×, thumbnail decode 1.81×. **libjpeg-turbo's own small test images (about 120×96): we are slower, 0.37–0.77× to encode and 0.70–1.05× to decode.** Decoding large images on one core is 0.81–1.11×; the decode wins come from using several cores. |
| pdfc-webp | libwebp 1.3.1 `dwebp`/`cwebp` timing and its 131-file test corpus | All 131 corpus files decode to exactly libwebp's pixels. Corpus totals on one thread each: about level (1.02× lossy, 1.00× lossless); with our automatic second thread, 1.14× and 1.39×. `cwebp -q 75` encode: 1.83×. |
| pdfc-png | png 0.18.1 `benches/decoder.rs` and its corpus | **About level overall: 0.86–1.21× on most real files, store-only images about 0.5×.** The 1.5× results come from our own synthetic rows. Part of the gap is the API: pdfc-png makes a new output buffer for every call, png decodes into the caller's. |
| pdfc-encoding | encoding_rs's author's suite, `encoding_bench` (commit `b57962b`) | UTF-16 decode 2.3–7.6× on every page; UTF-8 decode 1.13–2.21×; windows-1252 decode 1.44–1.67×; other single-byte decode 0.92–1.25×; encode 0.75–4.12×. |
| pdfc-font | FreeType 2.15.0 `ftbench` | Character lookup 2.5–3.1× (DejaVu Sans) and 11–13× (Inter). Opening a font is also faster on both. |
| pdfc-font, pdfc-shape | HarfBuzz 15.2.0 `perf/benchmark-shape` texts, replayed line by line | Roboto English 0.70–0.78×, Source Serif 0.95×, Noto Sans Devanagari 1.23–1.49×, Amiri Arabic 1.21×, Inter 1.37–1.53×. Nastaliq, Gulzar and Duployan aren't supported well enough to time. |
| pdfc-raster | Skia `nanobench` workloads, ported (Skia's own build system wasn't available) | Blend rectangles and sprites 1.22–3.53×; small rectangles 1.64–2.24×; anti-aliased clips 0.31–0.76×; path fills 0.49–1.16× (unchanged in this round). |
| pdfc-crypto | `openssl speed -evp` | AES-256-CBC decrypt 1.9–2.8× from 64 B to 4 MiB. Hashes at 8 KiB and up: MD5 1.10–1.13×, SHA-256 0.99–1.05×, SHA-512 0.76–1.11×; on 16-byte inputs 2–2.6×. |
| pdfc-core | qpdf 12.4.3 `performance_check` script, on our four load fixtures | Whole-process times are dominated by start-up and swing about 2× between runs, so they aren't used as a claim. qpdf's default corpus isn't one of the repo's named fixtures and wasn't downloaded. |
| pdfc-ocr | Tesseract 5.5.5's documented 36-page recognition timing (`benchmark/lstm/README.md`) | 1.9–2.5× faster, with the same error rate on the pages that have ground truth. Depends on AVX-512 VNNI on this chip. |
| pdfc-ccitt | fax's corpus benchmark (its `bench/unified-corpus` branch, 42 real scans), ported to fax 0.3.0 | 1.58× in total; 5 of the 42 scans are under 1.5×, all tiny or nearly blank pages. |
| pdfc-jpx | hayro's `jpx_decode_bench` rule on its 208 conformance streams | We decode 23 of them (the rest use features that `decode`, the strict decoder, refuses; `decode_image`, added in 0.1.1, was not timed). On those 23: 2.21× in total, 1 stream under 1.5×. |
| pdfc-jbig2 | none: hayro removed its JBIG2 benchmark before 0.5.0 | On the 192 test streams that ship with hayro-jbig2, 61 decode in both decoders and **we are slower on 60 of them (0.67× in total).** This is the strict decoder; `decode_image`, added in 0.1.1, was not timed. No general JBIG2 speed claim should be made. |
| pdfc-content, pdfc-render | PDFium `safetynet` / `pdfium_test` | Not run: it needs PDFium's build tools (gn, depot_tools) and its test corpus host refused the download. The replay harness is written and waiting for the corpus. |

## What this means for public claims

- Say which inputs a number comes from. "1.6× faster than libjpeg-turbo on large photos" is supported; "faster than libjpeg-turbo" on its own is not.
- Say when a result uses more than one core (JPEG decode, WebP decode of large frames) and the reference uses one.
- Don't publish a JBIG2 or a general PNG speed claim yet.
