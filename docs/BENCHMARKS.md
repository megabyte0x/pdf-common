# Benchmarks, in plain words

pdf-common rebuilds the libraries that PDF software depends on, in Rust, with no outside code. This page explains how we check whether that was worth it: **is each crate faster than the library people already use for the same job?**

The goal for every crate is **1.5× faster** than that library, which means doing the same work in two-thirds of the time or less.

![Races won by at least 1.5x on an Apple M2 Pro, in December and in 0.2.1](benchmarks/mac-overview.svg)

![Races won by at least 1.5x on Intel x86-64, in 0.1.0 and now](benchmarks/x86-overview.svg)

## Where things stand

| Machine | Code | Races at 1.5× or better | Details |
| --- | --- | --- | --- |
| Intel Xeon, 4 vCPUs, Linux (x86-64) | `main` `6110ff6`, 2027-01-01 | **161 of 193** | [RESULTS-x86.md](benchmarks/RESULTS-x86.md) |
| Apple M2 Pro, macOS (arm64), on battery | 0.2.1, `cfe394c`, 2027-01-02 | **128 of 169** | [RESULTS-mac.md](benchmarks/RESULTS-mac.md) |

**On Intel:** of the 193 races, 179 are faster than the reference and 14 are slower or level.

**On Apple chips:** of the 169 races, 150 are faster than the reference and 19 are slower or level. Of the 147 races that also ran on this Mac on December 15, 117 reach 1.5× now (99 then). The slowest are SHA-1 hashes, reading scans and checking RSA signatures: pdf-common has fast code for Intel and AMD chips there, and none for Apple's yet. The Mac ran on battery, and a few libraries weren't installed, so the races against them are missing, slow ones included. [RESULTS-mac.md](benchmarks/RESULTS-mac.md) names them.

**0.2.1 against 0.2.0 on the same Mac:** over 234 jobs, 0.2.1 is 8% faster on average. Seven are 4 to 8% slower: five color conversions through Lab and table profiles (`lab/d50`, `icc-lut`, `icc-cmyk`), unpacking a text stream and decoding short UTF-8 strings.

**What changed on Intel on January 1:** the night before, 145 of the same 193 races reached 1.5×. A day of work went into the races that had fallen or started below the line since the run of 2026-12-23. 17 of those 21 reach it now: checking signatures, short text strings, ICC table profiles, a PNG screenshot, blending, a small tagged report and a page of ICC pictures. SHA-1, SHA-3 and files encrypted with AES-128 or RC4 got 1.7 to 4.5 times as fast and stay below. One PNG race at the line fell to 1.47×, with our own time unchanged or better. Of the 149 races of December, 121 reach 1.5× now (118 then, on another Xeon).

**On real files:** `pdfc-view` and the other whole-file jobs are raced on 612 real PDFs in [UPSTREAM.md](benchmarks/UPSTREAM.md#whole-jobs-on-real-pdfs), which also says how many files each tool gets right.

The two machines run different processors and partly different references, so their numbers aren't directly comparable. Many of the speed-ups use Intel vector instructions.

Every race that is still under 1.5× is listed in [RESULTS-x86.md](benchmarks/RESULTS-x86.md) and [RESULTS-mac.md](benchmarks/RESULTS-mac.md), with a note on why where we know.

## How to read a number

> **Speedup = the reference library's time ÷ pdf-common's time.**

- **2×** means pdf-common did the job in half the time.
- **1×** means a tie.
- **0.5×** means pdf-common took twice as long.

Each race is one job (for example "decode this 4 MB PNG") run by both libraries on the same input. The chart below shows every race on the Intel machine that was under 1.5× in 0.1.0 or is now: the orange dot is 0.1.0, the blue dot is now.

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

On a Mac with Apple silicon, one script does all of this with the libraries that Homebrew has installed, and compares with the release before:

```sh
python3 scripts/bench-mac.py --check   # what is there and what is missing
python3 scripts/bench-mac.py           # the whole run, about three hours
```

To rebuild the tables and charts from your own runs (the site's race data comes from `benchmark-report.py mac --site`):

```sh
mkdir -p run1 && cargo bench ... --bench <group> > run1/<group>.log   # one log per group
python3 scripts/parse-bench-logs.py run1 [run2 run3] > docs/benchmarks/data/x86-after.json
python3 scripts/benchmark-report.py x86
```

**Tip:** use a separate `CARGO_TARGET_DIR` for each checkout you benchmark. Cargo can reuse a build from another checkout of the same workspace and silently time the wrong code.
