# Skia nanobench replay for pdfc-raster

Skia's own benchmark tool is `nanobench` (`bench/` in the Skia tree). It needs
Skia's full GN/Ninja build, which this machine does not have (`gn` is not
installed, and installing build tools is outside what this work may do). PR #35
tried linking the unmodified nanobench sources against the `libskia.a` that
skia-safe ships; it linked with 42 stubbed GPU symbols but stopped at start-up.

So this harness **replays nanobench's workloads** instead. Each workload is a
line-by-line port of one nanobench bench's `onDraw` (and setup), including
Skia's `SkRandom` sequences, on nanobench's default 640 × 480 RGBA8888
premultiplied canvas. Skia (skia-safe 0.159.0 = Skia m159, the same build
the repository's `raster` bench uses) draws exactly what nanobench draws;
pdfc-raster draws the same shapes, colours and coordinates. Timing follows
nanobench's CPU method: clear the canvas to white (untimed), then time `loops`
iterations, `loops` tuned so a sample takes at least 2 ms; ours and Skia
alternate sample by sample.

Sources used (Skia branch `chrome/m159`, fetched from the google/skia GitHub
mirror and read, not compiled):

| File | SHA-256 |
| --- | --- |
| `bench/BlendmodeBench.cpp` | `e7bff5cd0d8faee012a315bcc211552811a345b1a0534bd0f3c35690154e0132` |
| `bench/RectBench.cpp` | `3c14efff705ddf3341f63224fa3d7657260f9e37b1c2abf7d453c38735ab2905` |
| `bench/AAClipBench.cpp` | `9ef72631ab414c28c4d5fd45ea77a2cc804f8174d88b0b6c6c58e4204477fd4c` |
| `bench/PathBench.cpp` | `7be79de21e185b595f218fc3903ca91291aa07e8121b242ba552608cb48238df` |
| `resources/images/color_wheel.png` (input of `blendmicro_sprite_*`) | `34e950720e40bce7229946d503a92f227cdc172997b2d9e9b6c5fb4019cf2ead` |

| nanobench bench | Port | Closest `raster` bench row |
| --- | --- | --- |
| `blendmicro_rect_<mode>` | `XfermodeBench(mode, kRect)`: non-AA 50–100 px rects, random colour, 1000 draws per rect | blend rows (solid colour) |
| `blendmicro_sprite_<mode>` | `XfermodeBench(mode, kSprite)`: the 128 × 128 colour wheel drawn 10× per loop | `blend-<mode>-2000` |
| `rects_1_aa`, `rects_3_aa` | `RectBench(shift, 0, true)`: 300 AA rects at 1/3-pixel offsets | `many-small-rects` |
| `aaclip_path_AA`, `nested_aaclip_AA` | `AAClipBench(true, true)`, `NestedAAClipBench(true)`: rounded-rect AA clips | `clip-then-fill` |
| `path_fill_<small/big>_<shape>` | `PathBench` subclasses, fill, AA | `fill-glyphs-*` |

Differences that remain: pdfc-raster has no conic segments, so its ovals,
circles and rounded rectangles are cubic approximations of Skia's conics
(`path_fill_*_oval`, `*_circle`, the two clip benches). Modes are the five
blend modes the `raster` bench measures.

## Commands

```sh
# Skia's resource image, checked against the SHA-256 above, in a new folder:
mkdir -p /tmp/skia-res/resources/images && cd /tmp/skia-res
curl -sSfo resources/images/color_wheel.png \
  https://raw.githubusercontent.com/google/skia/chrome/m159/resources/images/color_wheel.png
sha256sum resources/images/color_wheel.png

# Build (outside the workspace; needs skia-safe's prebuilt Skia download):
cd <repo>/crates/pdfc-bench/upstream/raster
CARGO_BUILD_JOBS=2 cargo build --release

# Run: [samples] [name filter] [--resources DIR]
./target/release/pdfc-raster-nanobench 20 "" --resources /tmp/skia-res/resources
```

The output is a Markdown table (min and median µs per loop for each side, and
Skia ÷ ours). Results and the machine they were taken on are in
`docs/benchmarks/UPSTREAM.md`.
