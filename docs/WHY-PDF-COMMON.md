# What the speed is worth

This page turns benchmark ratios into things people pay for: waiting time, server bills, battery and risk. Every number is either measured in this repo (with the file it comes from) or quoted from a public source (linked). Where we haven't measured something, we say so instead of estimating.

All pdf-common measurements are from the Intel Xeon run on 2026-12-23 in [benchmarks/RESULTS-x86.md](benchmarks/RESULTS-x86.md), unless a line says otherwise. That is code from before 0.1.0.

## 1. Less waiting

A speedup of 2× means the same job finishes in half the time. Some examples from the measured rows:

| Job | pdf-common | Industry library | Source row |
| --- | ---: | ---: | --- |
| Read text from a scanned page (OCR) | 0.66 s | Tesseract 1.74 s | `ocr-page-14px-sans` |
| Encrypt a 400-page PDF with AES-256 | 3.0 ms | qpdf 26.2 ms | `encrypt-aes256/text-400p` |
| Merge two 400-page PDFs | 3.4 ms | qpdf 11.9 ms | `merge-2x/text-400p` |
| Decompress 4 MB of text | 2.7 ms | zlib 11.0 ms | `zlib-decompress/text-4MB` |
| Clean 1 MB of untrusted HTML | 11.4 ms | ammonia 27.3 ms | `sanitize-article-1m` |

Measured times are for one call on one machine. Your times will differ with the processor and the input, but the ratio is what carries over best.

## 2. Lower server bills, when the work is CPU-bound

Cloud compute is billed by time:

- AWS Lambda bills compute as memory × duration, at **$0.0000166667 per GB-second** for x86 in its first pricing tier, plus **$0.20 per million requests** ([AWS Lambda pricing](https://aws.amazon.com/lambda/pricing/)).
- Amazon EC2 bills Linux instances **per second, with a 60-second minimum** ([AWS announcement](https://aws.amazon.com/about-aws/whats-new/2017/10/announcing-amazon-ec2-per-second-billing)).

So for work that keeps a CPU busy, a call that takes half as long costs half as much compute. The per-request fee doesn't change.

**Worked example (OCR).** From the row above, one core reads one page in 0.66 s with pdf-common and 1.74 s with Tesseract. That is about **5,400 pages per core-hour against about 2,070**: the same pages need roughly 38% of the CPU time. The saving on a bill depends on how much of a request is OCR versus other work, which we haven't measured.

**Where the saving doesn't apply.** Some wins use more than one core at once: JPEG decoding and WebP decoding of large frames (see the notes in [RESULTS-x86.md](benchmarks/RESULTS-x86.md)). Those cut waiting time, but the total CPU time is about the same or higher, so they don't lower a bill that charges for CPU time. On one core, JPEG decoding of large images measured 0.81–1.11× against libjpeg-turbo ([UPSTREAM.md](benchmarks/UPSTREAM.md)).

## 3. Battery on phones and laptops

Apple's energy guide for iOS says: "CPU usage is expensive. As more CPU is used, more power draw occurs, more energy is used, and the device's battery drains faster." Its table puts a fully busy CPU at about **10× the power draw of idle**, and it recommends finishing work so the processor can return to idle sooner ([Apple Energy Efficiency Guide for iOS Apps](https://developer.apple.com/library/archive/documentation/Performance/Conceptual/EnergyGuide-iOS/FundamentalConcepts.html)).

That means less CPU time per job generally means less battery used. **We have not measured battery use**, and the Apple guide gives no per-app figure, so we don't put a percentage on it. Note also that these results are from an Intel chip; the Apple Silicon results ([RESULTS.md](benchmarks/RESULTS.md)) are from older code and still need a re-run.

## 4. Space

- **No C libraries to ship.** All 32 library crates depend only on each other and the Rust standard library (checked by `scripts/check-no-external-deps.py`). An app doesn't need to bundle zlib, libjpeg-turbo, libwebp, FreeType, HarfBuzz, OpenSSL or qpdf builds for each platform.
- **Runs in the browser.** The WebAssembly build of the PDF open/merge/rotate/analyse crates (`pdfc-wasm`, which includes `pdfc-core` and `pdfc-ops`) is about **1.26 MB**, or 380 KB compressed, in 0.2.0 (`--profile wasm`). It was 566 KB before 0.1.0, when it kept less of each file. Files processed this way never leave the user's device.
- **Memory.** Peak memory against the references was **not** measured in this round, so we make no claim against them. Against our own 0.1.1, `merge_files` merges 589 files (290 MB) with a peak of 72 MB instead of 1.2 GB. Our own peak heap per input size is charted in [benchmarks/README.md](benchmarks/README.md#memory).

## 5. Fewer ways to get hacked

Most serious security bugs in C and C++ code are memory-safety bugs:

- Microsoft: about **70%** of the vulnerabilities it fixes and assigns a CVE are memory-safety issues ([MSRC, July 2019](https://www.microsoft.com/en-us/msrc/blog/2019/07/we-need-a-safer-systems-programming-language)).
- Google: as Android moved new code to Rust, memory-safety bugs fell **below 20%** of its vulnerabilities in 2025, and it estimates about **0.2 per million lines** of Rust against about **1,000 per million lines** of its C and C++ ([Google, November 2025](https://blog.google/security/rust-in-android-move-fast-fix-things/)).

Two of the libraries pdf-common replaces had such bugs used in real attacks:

- **libwebp**, CVE-2023-4863: a heap buffer overflow, reported as actively exploited ([CSA Singapore](https://www.csa.gov.sg/alerts-and-advisories/alerts/al-2023-118/), [OSV](https://osv.dev/vulnerability/CVE-2023-4863)).
- **FreeType**, CVE-2025-27363: an out-of-bounds write when parsing font files, in FreeType 2.13.0 and earlier, which Meta said "may have been exploited in the wild" ([SecurityWeek](https://www.securityweek.com/freetype-zero-day-being-exploited-in-the-wild/), [Red Hat](https://access.redhat.com/security/cve/CVE-2025-27363)).

**What pdf-common does and doesn't promise.** 22 of the 32 library crates contain no `unsafe` code. Eight use it for processor-specific speed-ups, each with a written safety argument and a plain fallback that tests check gives identical output; `pdfc-wasm` and `pdfc-http` use it for their C interfaces. That is 201 `unsafe` blocks in total, counted in 0.2.0. Every crate caps memory, loop counts and nesting on untrusted input ([TIGERSTYLE.md](TIGERSTYLE.md)). That lowers the risk; it doesn't make bugs impossible, and pdf-common hasn't had an outside security audit.

## 6. Crate by crate

Speedups are from [RESULTS-x86.md](benchmarks/RESULTS-x86.md); "own benchmark" is the reference's own suite from [UPSTREAM.md](benchmarks/UPSTREAM.md). Read the last column before quoting a number.

| Crate | Replaces | Who it helps | Read before quoting |
| --- | --- | --- | --- |
| pdfc-ocr | Tesseract | Anyone OCR-ing scans on servers | Needs AVX-512 VNNI for the full gain; Apple Silicon still needs NEON work |
| pdfc-ops, pdfc-core | qpdf | Merge, split, rotate, encrypt on servers and in the browser | Opening a PDF is still slower than qpdf (qpdf parses lazily) |
| pdfc-flate | zlib | Everything that reads or writes PDF streams | |
| pdfc-jpeg | libjpeg-turbo | Image-heavy PDFs, thumbnails | On libjpeg-turbo's own tiny test images we're slower; decode wins use several cores |
| pdfc-webp | libwebp | Image import | Large-frame decode wins use two threads |
| pdfc-png | png | Image import | About level with png on png's own corpus |
| pdfc-encoding | encoding_rs | Text extraction and conversion | UTF-8 rows depend on AVX-512 and on buffer alignment |
| pdfc-raster | Skia | Page rendering | Glyph and clip fills are still slower |
| pdfc-render, pdfc-content | PDFium | Page rendering | Still slower on text-heavy pages |
| pdfc-font, pdfc-shape | FreeType, HarfBuzz | Text layout in generated PDFs | Latin shaping is about level with HarfBuzz |
| pdfc-crypto | OpenSSL | Encrypted PDFs | Large-file hashing is level with OpenSSL |
