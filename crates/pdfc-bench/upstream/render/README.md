# Upstream benchmark for pdfc-render (PDFium chromium/8206)

PDFium's own performance check is `testing/tools/safetynet_measure.py`, which
times `pdfium_test` over PDF files from `testing/resources` (or any corpus).
Building `pdfium_test` needs PDFium's GN/Ninja build with `depot_tools`
(`gn` is not available on this machine), so it was not built.

The documented fallback is a replay: run PDFium's `testing/resources` PDFs
(PDFium source at `chromium/8206`, commit
`9469fd74d12d2ed03cbbf600962d95cb032bf7b9`) through the pinned 8206 library's
C API and through pdfc-render, on the files both render with matching
pictures. `replay/` is that harness.

## What the replay does

For every `*.pdf` in a directory (sorted by name):

1. Load the file with pdfc-core and with PDFium. Files either side cannot
   load are skipped and counted by reason.
2. Render pages 1..=P (default 3) with both at 1 pixel per point, without
   annotations or form fields, on white. Unembedded fonts use Liberation
   Sans/Serif/Mono as fallbacks on our side; PDFium uses its built-in fonts.
3. Keep the file only if every page renders on both sides and the pictures
   agree: mean absolute grey difference at most 3 (of 255) and at most 1% of
   pixels more than 64 grey levels apart. Otherwise skip it ("pictures
   differ") so that a faster wrong answer never counts.
4. Time both sides interleaved (ours, PDFium, ours, ...; default 15 rounds),
   rendering every kept page per round, documents and PDFium pages loaded
   before timing (the same split as `benches/reading.rs`).
5. Print one line per file (min and median microseconds, PDFium median over
   our median, worst picture difference) and a summary: files compared, files
   at 1.5x or better, geometric mean of PDFium/ours, skips by reason.

## Commands

```sh
# Corpus: PDFium's testing/resources at the pinned commit, in its own directory.
#   https://pdfium.googlesource.com/pdfium/+archive/9469fd74d12d2ed03cbbf600962d95cb032bf7b9/testing/resources.tar.gz
mkdir -p ~/dl/pdfium-8206-resources && cd ~/dl/pdfium-8206-resources
curl -L -o resources.tar.gz '<URL above>' && tar -xzf resources.tar.gz

cd crates/pdfc-bench/upstream/render/replay
CARGO_TARGET_DIR=/tmp/replay-target cargo build --release
export PDFC_PDFIUM_LIB=/opt/refs/pdfium/lib/libpdfium.so
# Optional: fix glibc's large-allocation behaviour so both sides allocate the
# same way (see docs/BENCHMARKS.md, "How a race is run").
export GLIBC_TUNABLES=glibc.malloc.mmap_threshold=268435456:glibc.malloc.trim_threshold=268435456
/tmp/replay-target/release/pdfc-render-replay ~/dl/pdfium-8206-resources \
  --reps 15 --max-pages 3 --fonts /usr/share/fonts/truetype/liberation
```

## Status on the x86 run (2026-12-23)

The corpus could not be fetched: this session's network policy refuses
`pdfium.googlesource.com` (HTTP 403 from the proxy), and no other official
host serves `testing/resources` at that commit. The harness was built and
checked on 60 local PDFs from qpdf 12.4.3's test suite (`--reps 5
--max-pages 2`, default allocator settings; a smoke test of the harness only, not PDFium's corpus; those files are mostly one line of text):
31 compared, 20 at 1.5x or better, geometric mean 1.50x, skips: 15 ours
render error, 8 pictures differ, 3 ours load, 2 PDFium load, 1 no pages.
These numbers are not a PDFium-corpus result. To produce one, allow the host
above (or provide the extracted `testing/resources` directory) and run the
commands.
