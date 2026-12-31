# Benchmarks, in plain words

pdf-common rebuilds the libraries that PDF software depends on, in Rust, with no outside code. This page explains how we check whether that was worth it: **is each crate faster than the library people already use for the same job?**

The goal for every crate is **1.5× faster** than that library, which means doing the same work in two-thirds of the time or less.

![On Intel x86-64, 91 of 122 races now reach 1.5x, up from 55](benchmarks/x86-overview.svg)

## Where things stand

| Machine | Code | Races at 1.5× or better | Details |
| --- | --- | --- | --- |
| Intel Xeon, 4 vCPUs, Linux (x86-64) | before 0.1.0, 2026-12-23 | **118 of 149** | [RESULTS-x86.md](benchmarks/RESULTS-x86.md) |
| Apple M2 Pro, macOS (arm64) | older still, 2026-12-15 | 109 of 163 | [RESULTS.md](benchmarks/RESULTS.md) |

**0.2.0 has not been raced against the other libraries yet.** It was checked against 0.1.1, with our own code on both sides: no benchmark here does more than 1.2% extra work, and drawing the pages of 613 real files takes 7.4 s instead of 17.8 s (`pdfc-view`, one core, Linux). `pdfc-view` is not among the races.

The two machines run different processors and partly different references, so their numbers aren't directly comparable. Most of this round's speed-ups use Intel vector instructions; the Apple numbers need a fresh run on a Mac before they show this work.

Every race that is still under 1.5× is listed with the measured reason in [RESULTS-x86.md](benchmarks/RESULTS-x86.md) and on the [showcase site](../site/index.html).

## How to read a number

> **Speedup = the reference library's time ÷ pdf-common's time.**

- **2×** means pdf-common did the job in half the time.
- **1×** means a tie.
- **0.5×** means pdf-common took twice as long.

Each race is one job (for example "decode this 4 MB PNG") run by both libraries on the same input. The chart below shows every race that was under 1.5× before this round or still is: the orange dot is before, the blue dot is now.

![Speedup per race before and after this round of work](benchmarks/x86-rows.svg)

## What we race against

For each job we pick the library most of the industry uses, at an exact pinned version: zlib, OpenSSL, qpdf, PDFium, Skia, FreeType, HarfBuzz, libjpeg-turbo, libwebp, Tesseract, LittleCMS and others. The full list, and why each one was chosen, is in [REFERENCES.md](benchmarks/REFERENCES.md).

## How a race is run

1. **Same answer first.** Before timing, both libraries process the same input and the outputs are compared (parity tests in `crates/pdfc-bench/tests`, and checks inside the benches).
2. **Warm up, then time.** Each side runs for one second to warm up, then 30 timed batches over about four seconds. We report the **median** time per call.
3. **Same process.** Both sides run in the same program, one after the other, except where a reference only exists as a separate tool (marked † in the tables). Those times include the tool's start-up.
4. **Close calls are run again.** Races near 1.5× are run three times and the middle result is used (the **Runs** column).
5. **Pinned versions are checked.** At start-up the benches confirm that each C library's version matches REFERENCES.md.

On the Linux machine, glibc's memory allocator was set to a fixed large-allocation threshold for both sides (`GLIBC_TUNABLES=glibc.malloc.mmap_threshold=268435456:glibc.malloc.trim_threshold=268435456`). Without it, PDFium's time in the same process changed by about 1.6× depending on what our code had allocated before it.

## Checked against the references' own benchmarks

Our races are written by us, so we also ran each reworked crate through **the reference library's own benchmark**, on its own inputs. Most crates are still faster there, but often by less, and a few are slower (JPEG on tiny images, PNG on png's own corpus, JBIG2). Full results and what not to claim: [UPSTREAM.md](benchmarks/UPSTREAM.md).

## What the speed is worth

Server cost, waiting time, battery and security, with sources: [WHY-PDF-COMMON.md](WHY-PDF-COMMON.md).

## Run it yourself

The pdf-common side needs nothing but Rust. The references are system libraries built at the pinned versions; point the build at them:

```sh
export PKG_CONFIG_PATH=/path/to/refs/lib/pkgconfig      # zlib 1.4, OpenSSL 3.5.10, FreeType 2.15.0,
export OPENSSL_DIR=/path/to/refs                         # HarfBuzz 15.2.0, LittleCMS 2.20,
export LD_LIBRARY_PATH=/path/to/refs/lib                 # libjpeg-turbo 3.2.1, qpdf 12.4.3
export PDFC_PDFIUM_LIB=$PWD/target/pdfium/lib/libpdfium.so   # from scripts/fetch-pdfium.sh
cargo bench --locked -p pdfc-bench --features industry-refs --bench png   # one group
```

Optional extras: `tesseract` on `PATH` and `PDFC_OCR_MODEL` for OCR; `PDFC_FONT_DIR` with Arial, Times New Roman and Courier New (or metric-compatible stand-ins) for the font pages; Python with pypdfium2 for the PDFium font-page reference; Node with pdf-lib and pptxgenjs, Ghostscript and LibreOffice for the creation and Office rows. Missing references are skipped and reported.

To rebuild the tables, charts and site from your own runs:

```sh
mkdir -p run1 && cargo bench ... --bench <group> > run1/<group>.log   # one log per group
python3 scripts/parse-bench-logs.py run1 [run2 run3] > docs/benchmarks/data/x86-after.json
python3 scripts/benchmark-report.py x86
```

**Tip:** use a separate `CARGO_TARGET_DIR` for each checkout you benchmark. Cargo can reuse a build from another checkout of the same workspace and silently time the wrong code.
