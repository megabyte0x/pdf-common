# Benchmarks, in plain words

pdf-common rebuilds the libraries that PDF software depends on, in Rust, with no outside code. This page explains how we check whether that was worth it: **is each crate faster than the library people already use for the same job?**

The goal for every crate is **1.5× faster** than that library, which means doing the same work in two-thirds of the time or less.

![Races won by at least 1.5x on Intel x86-64, in 0.1.0 and now](benchmarks/x86-overview.svg)

## Where things stand

| Machine | Code | Races at 1.5× or better | Details |
| --- | --- | --- | --- |
| Intel Xeon, 4 vCPUs, Linux (x86-64) | `main` `d0b475f` (0.2.0 plus three changes), 2027-01-01 | **145 of 193** | [RESULTS-x86.md](benchmarks/RESULTS-x86.md) |
| Apple M2 Pro, macOS (arm64) | older still, 2026-12-15 | 109 of 163 | [RESULTS.md](benchmarks/RESULTS.md) |

**What changed since the run of 2026-12-23** (118 of 149): 44 races were added, for work that is new since then or whose reference wasn't installed, and 29 of those reach 1.5×. Of the same 149 races, 116 reach it now. That run was on a different Xeon, and 0.1.0 was raced again on the new one: 116 of the 149 reach 1.5× now against 117 in 0.1.0, and eight rows that looked slower took the same time as in 0.1.0 when the two were run in turns. The references were updated to their newest versions.

Of the 193 races, 166 are faster than the reference and 27 are slower or level. Most of the slow ones are new: checking signatures, SHA-1 and SHA-3, short text strings and opening encrypted files.

**On real files:** `pdfc-view` and the other whole-file jobs are raced on 612 real PDFs in [UPSTREAM.md](benchmarks/UPSTREAM.md#whole-jobs-on-real-pdfs), which also says how many files each tool gets right.

The two machines run different processors and partly different references, so their numbers aren't directly comparable. Many of the speed-ups use Intel vector instructions, and the Apple code paths have changed since; those numbers need a fresh run on a Mac.

Every race that is still under 1.5× is listed in [RESULTS-x86.md](benchmarks/RESULTS-x86.md), with a note on why where we know.

## How to read a number

> **Speedup = the reference library's time ÷ pdf-common's time.**

- **2×** means pdf-common did the job in half the time.
- **1×** means a tie.
- **0.5×** means pdf-common took twice as long.

Each race is one job (for example "decode this 4 MB PNG") run by both libraries on the same input. The chart below shows every race that was under 1.5× in 0.1.0 or is now: the orange dot is 0.1.0, the blue dot is now, both on the same machine.

![Speedup per race in 0.1.0 and now](benchmarks/x86-rows.svg)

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

Our races are written by us, so we also ran the crates through **the reference libraries' own benchmarks**, on their own inputs. Most crates are still faster there, but often by less, and a few are slower (JPEG on tiny images, strict JBIG2, some path filling in Skia's tests). The same page compares with the fastest library for a job where that isn't the most used one: libdeflate, simdutf and OpenSSL 4.1 take away most of the lead. Full results, the list of slow spots and what not to claim: [UPSTREAM.md](benchmarks/UPSTREAM.md).

## What the speed is worth

Server cost, waiting time, battery and security, with sources: [WHY-PDF-COMMON.md](WHY-PDF-COMMON.md).

## Run it yourself

The pdf-common side needs nothing but Rust. The references are system libraries built at the pinned versions; point the build at them:

```sh
export PKG_CONFIG_PATH=/path/to/refs/lib/pkgconfig      # zlib 1.4, OpenSSL 3.5.10, FreeType 2.15.0,
export OPENSSL_DIR=/path/to/refs                         # HarfBuzz 15.2.0, LittleCMS 2.20,
export LD_LIBRARY_PATH=/path/to/refs/lib                 # libjpeg-turbo 3.2.2, qpdf 12.4.4
export PDFC_PDFIUM_LIB=$PWD/target/pdfium/lib/libpdfium.so   # from scripts/fetch-pdfium.sh
cargo bench --locked -p pdfc-bench --features industry-refs --bench png   # one group
```

Optional extras: `tesseract` on `PATH` and `PDFC_OCR_MODEL` for OCR; `PDFC_FONT_DIR` with Arial, Times New Roman and Courier New (or metric-compatible stand-ins) for the font pages; Python with pypdfium2 for the PDFium font-page reference; Node with pdf-lib and pptxgenjs, Ghostscript and LibreOffice for the creation and Office rows. Missing references are skipped and reported.

To rebuild the tables and charts from your own runs (add `--site` for the site's race data):

```sh
mkdir -p run1 && cargo bench ... --bench <group> > run1/<group>.log   # one log per group
python3 scripts/parse-bench-logs.py run1 [run2 run3] > docs/benchmarks/data/x86-after.json
python3 scripts/benchmark-report.py x86
```

**Tip:** use a separate `CARGO_TARGET_DIR` for each checkout you benchmark. Cargo can reuse a build from another checkout of the same workspace and silently time the wrong code.
