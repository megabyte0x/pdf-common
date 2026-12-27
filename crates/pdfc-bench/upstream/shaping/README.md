# Upstream benchmarks for the shaping engine

The repo's own benches (`benches/font.rs`, `benches/engines/shape.rs`) compare
pdfc-font with HarfBuzz and FreeType on our inputs. This folder checks the
result against the reference projects' **own** benchmarks:

| Our row | Upstream benchmark |
| --- | --- |
| `font-layout/*` | HarfBuzz 15.2.0 `perf/benchmark-shape` (`BM_Shape`) |
| `font-parse-cmap/*` | FreeType 2.15.0 `ftbench -p -b eg` ("get glyph indices", "open a new face") |

Two steps: run the upstream program itself, then run `pdfc-upstream-shaping`,
which feeds the same fonts and texts through pdfc-font the same way.

The harness is its own Cargo workspace (it links HarfBuzz's C library, which
the main workspace's libraries must not do). Nothing here is built by
`cargo build` at the repo root.

## Requirements

- Pinned reference builds in `/opt/refs` (HarfBuzz 15.2.0, FreeType 2.15.0).
- HarfBuzz 15.2.0 source tree, for `perf/benchmark-shape.cc`, its fonts and
  texts. Below it is `$HB` (here `/home/claude/refs-src/harfbuzz/harfbuzz-15.2.0`).
- google-benchmark and glib headers (Ubuntu `libbenchmark-dev`, `libglib2.0-dev`).
- freetype-demos 2.15.0 source, for `ftbench`:
  `https://downloads.sourceforge.net/project/freetype/freetype-demos/2.15.0/ft2demos-2.15.0.tar.xz`,
  SHA-256 `9b77c9ccf3965d2c5e65383c7c7fdb411d6239c402426f32f7411fade396c268`.
  Unpack it into its own empty folder; below it is `$FT2DEMOS`.

## 1. Build the upstream programs

```sh
export PKG_CONFIG_PATH=/opt/refs/lib/pkgconfig LD_LIBRARY_PATH=/opt/refs/lib

# HarfBuzz perf/benchmark-shape (run from the HarfBuzz tree: paths are relative)
cd "$HB"
g++ -O2 -std=c++17 -I"$HB/build" -I"$HB/src" -I/opt/refs/include/harfbuzz \
  $(pkg-config --cflags glib-2.0) perf/benchmark-shape.cc -o /tmp/benchmark-shape \
  -L/opt/refs/lib -Wl,-rpath,/opt/refs/lib -lharfbuzz -lharfbuzz-subset \
  -lbenchmark -lpthread $(pkg-config --libs glib-2.0)

# FreeType ftbench
gcc -O2 -I/opt/refs/include/freetype2 -I"$FT2DEMOS/src" "$FT2DEMOS/src/ftbench.c" \
  -o /tmp/ftbench -L/opt/refs/lib -Wl,-rpath,/opt/refs/lib -lfreetype -lm
```

The apt build of google-benchmark prints "Library was built as DEBUG". That
flag is about the benchmark library, not HarfBuzz; HarfBuzz is the
`/opt/refs` release build.

## 2. Build the replay harness

```sh
cd crates/pdfc-bench/upstream/shaping
CARGO_TARGET_DIR=/tmp/upstream-shaping cargo build --release --locked
B=/tmp/upstream-shaping/release/pdfc-upstream-shaping
```

`HARFBUZZ_LIB_DIR` (default `/opt/refs/lib`) chooses which `libharfbuzz` is
linked.

## 3. Run

HarfBuzz, its own numbers (OT shaper rows that pdfc-font can shape):

```sh
cd "$HB"
/tmp/benchmark-shape --benchmark_filter='(Roboto|SourceSerif|Devanagari|Amiri).*/ot$'
```

The same lines through pdfc-font, with HarfBuzz called through its C API in the
same process (rounds alternate between the two, `ROUNDS`, default 20):

```sh
ROUNDS=20 $B shape \
  "$HB/perf/fonts/Roboto-Regular.ttf" "$HB/perf/texts/en-thelittleprince.txt" \
  "$HB/perf/fonts/Roboto-Regular.ttf" "$HB/perf/texts/en-words.txt" \
  "$HB/test/subset/data/fonts/SourceSerifVariable-Roman.ttf" "$HB/perf/texts/react-dom.txt" \
  "$HB/test/subset/data/fonts/NotoSansDevanagari-Regular.ttf" "$HB/perf/texts/hi-words.txt" \
  "$HB/perf/fonts/Amiri-Regular.ttf" "$HB/perf/texts/fa-thelittleprince.txt" \
  /usr/share/fonts/truetype/dejavu/DejaVuSans.ttf "$HB/perf/texts/en-thelittleprince.txt" \
  /usr/share/fonts/opentype/inter/Inter-Regular.otf "$HB/perf/texts/en-thelittleprince.txt"
```

Each output line gives the number of text lines, how many of them produce
exactly the same glyphs, clusters, advances and offsets as HarfBuzz, and the
min and median time of one pass over the whole file for both. If pdfc-font
fails on any line (for example a work limit), the row says so and is not timed.

FreeType, its own numbers, then pdfc-font doing the same work
(`SECONDS_PER_TEST`, default 2):

```sh
/tmp/ftbench -p -b eg -t 2 /usr/share/fonts/truetype/dejavu/DejaVuSans.ttf
/tmp/ftbench -p -b eg -t 2 /usr/share/fonts/opentype/inter/Inter-Regular.otf
SECONDS_PER_TEST=2 $B ftbench \
  /usr/share/fonts/truetype/dejavu/DejaVuSans.ttf \
  /usr/share/fonts/opentype/inter/Inter-Regular.otf
```

`-p` preloads the file, `-b e` is "get glyph indices" (every character the
cmap maps), `-b g` is "open a new face". The harness does the same: it looks
up every mapped character in code order, and parses the in-memory file.

Run both programs back to back on a quiet machine; numbers from different
load levels are not comparable. `docs/benchmarks/UPSTREAM.md` has the results
and the conditions they were taken under.
