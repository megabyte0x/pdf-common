# PDF engine benchmarks

These are a record of 2026-12-15. For the current code, see [RESULTS-mac.md](RESULTS-mac.md) and [RESULTS-x86.md](RESULTS-x86.md).

Apple M2 Pro, macOS arm64, Rust 1.100.1, branch `bench/references` at `27111d0` with `--features industry-refs`. Times are medians from a full run, with 30 batches after a one-second warm-up; results near 1.5× were run two or three times (see [RESULTS.md](RESULTS.md#method)). Speedup is the target reference's time divided by pdf-common's time. The targets are `fax` (CCITT), `hayro-jbig2` (JBIG2), `hayro-jpeg2000` (JPEG 2000, until OpenJPEG ships a fix), LittleCMS (ICC and Lab) and HarfBuzz (shaping); see [REFERENCES.md](REFERENCES.md).

![14 of 27 PDF engine comparisons meet 1.5×](engines.svg)

## At least 1.5×


| Group | pdf-common | Reference | pdf-common µs | Reference µs | Runs | Speedup |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| engines | `ccitt/g3-2701x210/pdfc-ccitt` | `ccitt/g3-2701x210/fax` | 8.3069 | 14.261 | 2 | 1.717× |
| engines | `icc-cmyk/lut16/pdfc-color` | `icc-cmyk/lut16/lcms2` | 20.101 | 107.36 | 1 | 5.341× |
| engines | `icc-cmyk/lut8/pdfc-color` | `icc-cmyk/lut8/lcms2` | 20.053 | 104.39 | 1 | 5.206× |
| engines | `icc-cmyk/mab/pdfc-color` | `icc-cmyk/mab/lcms2` | 16.255 | 106.52 | 1 | 6.553× |
| engines | `icc-lut/rgb-lut16/pdfc-color` | `icc-lut/rgb-lut16/lcms2` | 19.48 | 65.041 | 1 | 3.339× |
| engines | `icc-lut/rgb-mab/pdfc-color` | `icc-lut/rgb-mab/lcms2` | 19.452 | 62.747 | 1 | 3.226× |
| engines | `icc-rgb/v2/pdfc-color` | `icc-rgb/v2/lcms2` | 15.555 | 28.341 | 1 | 1.822× |
| engines | `icc-rgb/v4/pdfc-color` | `icc-rgb/v4/lcms2` | 8.2975 | 26.234 | 1 | 3.162× |
| engines | `jbig2/mmr-overlap/pdfc-jbig2` | `jbig2/mmr-overlap/hayro-jbig2` | 31.223 | 360.84 | 1 | 11.56× |
| engines | `jbig2/mmr-single/pdfc-jbig2` | `jbig2/mmr-single/hayro-jbig2` | 10.652 | 77.759 | 1 | 7.3× |
| engines | `jpx/j2k-119x101/pdfc-jpx` | `jpx/j2k-119x101/hayro-jpeg2000` | 780.59 | 1484.2 | 1 | 1.901× |
| engines | `jpx/jp2-64x64/pdfc-jpx` | `jpx/jp2-64x64/hayro-jpeg2000` | 222.85 | 373.97 | 1 | 1.678× |
| engines | `jpx/rgb-53-128x128/pdfc-jpx` | `jpx/rgb-53-128x128/hayro-jpeg2000` | 3186 | 9261.3 | 1 | 2.907× |
| engines | `lab/d50/pdfc-color` | `lab/d50/lcms2` | 9.2954 | 55.153 | 1 | 5.933× |

## Below 1.5×


| Group | pdf-common | Reference | pdf-common µs | Reference µs | Runs | Speedup |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| engines | `ccitt/g4-2701x210/pdfc-ccitt` | `ccitt/g4-2701x210/fax` | 5.787 | 8.6071 | 3 | 1.487× |
| engines | `jbig2/arith-generic/pdfc-jbig2` | `jbig2/arith-generic/hayro-jbig2` | 758.77 | 151.09 | 1 | 0.1991× |
| engines | `jbig2/symbol-text/pdfc-jbig2` | `jbig2/symbol-text/hayro-jbig2` | 145.29 | 56.265 | 1 | 0.3873× |
| engines | `jpx/rgb-97-128x128/pdfc-jpx` | `jpx/rgb-97-128x128/hayro-jpeg2000` | 3057.9 | 4126 | 3 | 1.349× |
| engines | `shape/arabic/pdfc-shape` | `shape/arabic/harfbuzz` | 1.4026 | 0.55628 | 1 | 0.3966× |
| engines | `shape/bengali/pdfc-shape` | `shape/bengali/harfbuzz` | 6.5785 | 7.0676 | 1 | 1.074× |
| engines | `shape/bidi/pdfc-shape` | `shape/bidi/harfbuzz` | 3.0074 | 1.7198 | 1 | 0.5719× |
| engines | `shape/devanagari/pdfc-shape` | `shape/devanagari/harfbuzz` | 6.2268 | 6.047 | 1 | 0.9711× |
| engines | `shape/gujarati/pdfc-shape` | `shape/gujarati/harfbuzz` | 2.6284 | 2.5512 | 1 | 0.9706× |
| engines | `shape/gurmukhi/pdfc-shape` | `shape/gurmukhi/harfbuzz` | 1.1585 | 0.8473 | 1 | 0.7314× |
| engines | `shape/latin/pdfc-shape` | `shape/latin/harfbuzz` | 2.127 | 1.1901 | 1 | 0.5595× |
| engines | `shape/marks-arabic/pdfc-shape` | `shape/marks-arabic/harfbuzz` | 3.5359 | 2.9896 | 1 | 0.8455× |
| engines | `shape/marks-latin/pdfc-shape` | `shape/marks-latin/harfbuzz` | 2.4704 | 2.0175 | 1 | 0.8167× |

## Rust context

Not counted toward the target.

| Group | pdf-common | Reference | pdf-common µs | Reference µs | Runs | Speedup |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| engines | `ccitt/g3-2701x210/pdfc-ccitt` | `ccitt/g3-2701x210/hayro-ccitt` | 8.3069 | 8.2832 | 2 | 0.9971× |
| engines | `ccitt/g4-2701x210/pdfc-ccitt` | `ccitt/g4-2701x210/hayro-ccitt` | 5.787 | 5.1662 | 3 | 0.8927× |
| engines | `icc-cmyk/lut16/pdfc-color` | `icc-cmyk/lut16/moxcms` | 20.101 | 15.346 | 1 | 0.7634× |
| engines | `icc-cmyk/lut8/pdfc-color` | `icc-cmyk/lut8/moxcms` | 20.053 | 15.401 | 1 | 0.768× |
| engines | `icc-cmyk/mab/pdfc-color` | `icc-cmyk/mab/moxcms` | 16.255 | 15.302 | 1 | 0.9414× |
| engines | `icc-lut/rgb-lut16/pdfc-color` | `icc-lut/rgb-lut16/moxcms` | 19.48 | 12.029 | 1 | 0.6175× |
| engines | `icc-lut/rgb-mab/pdfc-color` | `icc-lut/rgb-mab/moxcms` | 19.452 | 12.052 | 1 | 0.6196× |
| engines | `icc-rgb/v2/pdfc-color` | `icc-rgb/v2/moxcms` | 15.555 | 5.4485 | 1 | 0.3503× |
| engines | `icc-rgb/v4/pdfc-color` | `icc-rgb/v4/moxcms` | 8.2975 | 8.3828 | 1 | 1.01× |
| engines | `lab/d50/pdfc-color` | `lab/d50/moxcms` | 9.2954 | 12.699 | 1 | 1.366× |
| engines | `shape/arabic/pdfc-shape` | `shape/arabic/harfrust` | 1.4026 | 3.5493 | 1 | 2.531× |
| engines | `shape/bengali/pdfc-shape` | `shape/bengali/harfrust` | 6.5785 | 8.3109 | 1 | 1.263× |
| engines | `shape/bidi/pdfc-shape` | `shape/bidi/harfrust` | 3.0074 | 8.1566 | 1 | 2.712× |
| engines | `shape/devanagari/pdfc-shape` | `shape/devanagari/harfrust` | 6.2268 | 7.8243 | 1 | 1.257× |
| engines | `shape/gujarati/pdfc-shape` | `shape/gujarati/harfrust` | 2.6284 | 5.4943 | 1 | 2.09× |
| engines | `shape/gurmukhi/pdfc-shape` | `shape/gurmukhi/harfrust` | 1.1585 | 2.0541 | 1 | 1.773× |
| engines | `shape/latin/pdfc-shape` | `shape/latin/harfrust` | 2.127 | 2.2929 | 1 | 1.078× |
| engines | `shape/marks-arabic/pdfc-shape` | `shape/marks-arabic/harfrust` | 3.5359 | 5.1381 | 1 | 1.453× |
| engines | `shape/marks-latin/pdfc-shape` | `shape/marks-latin/harfrust` | 2.4704 | 3.334 | 1 | 1.35× |

## Workloads

- CCITT compares packed pixels with `fax` 0.3.0 (the decoder the `tiff` and `image` crates use; `hayro-ccitt` 0.6.0 is context) and JBIG2 with `hayro-jbig2` 0.5.0. The JBIG2 MMR pages contain one Group 4 region or three overlapping regions. The new JBIG2 arithmetic workloads decode a 256×128 template-0 arithmetic generic region (`jbig2/arith-generic`) and a 256×256 page with a 16-symbol local arithmetic dictionary and 320 text instances (`jbig2/symbol-text`). CCITT uncompressed mode and damaged-row recovery (`decode_with_recovery`) are skipped because `fax` has no equivalent decoder.
- JPEG 2000 lossless fixtures (`jp2-64x64`, 1 resolution; `j2k-119x101`, 2 resolutions; `rgb-53-128x128`, reversible 5/3 RCT, 5 resolutions, 32×32 codeblocks) check exact pixel equality for both `pdfc-jpx` and `hayro-jpeg2000` 0.6.0 against the source pixels. Irreversible `rgb-97-128x128` (9/7 ICT, 5 resolutions, 32×32 codeblocks, OpenJPEG 2.5.3) checks both decoders against the source pixels (mean absolute error ≤ 2.0 levels) and against each other within 4 levels per channel (`pdfc-jpx` uses `f64` IDWT; `hayro-jpeg2000` uses `f32`/SIMD IDWT).
- ICC and Lab convert 4,919 RGB/Lab pixels or 4,096 CMYK pixels (8⁴ grid) to sRGB with prebuilt transforms. The target is LittleCMS 2.20 (through the `lcms2` crate) and `moxcms` 0.9.3 is context. All three convert the whole buffer: `pdfc-color` through its safe-Rust `convert_u8` batch kernels, LittleCMS with its default optimized transforms, and `moxcms` with NEON SIMD and pre-baked 33³/17⁴ 8-bit LUTs. `pdfc-color` evaluates the Lab cube, matrix and output encoding per pixel instead of interpolating final 8-bit values. Both `lab/d50` implementations now convert 8-bit Lab input inside the timed loop. Timings exclude cache setup during warm-up. Maximum allowed difference is 2 levels for matrix/TRC profiles and 16 levels for LUT/Lab profiles (`pdfc-color` matches LittleCMS 2.17 within 1 level).
- Shaping uses preloaded DejaVu Sans for `shape/latin`, `shape/arabic`, `shape/marks-latin`, `shape/marks-arabic`, and `shape/bidi` (where `pdfc-shape` segments and shapes the mixed Hebrew/Latin/digit paragraph while HarfBuzz 15.2.0, the target, and HarfRust 0.16.2, the context row, shape the pre-segmented visual runs, since neither has a bidi algorithm), and macOS system fonts (`Kohinoor.ttc`, `KohinoorBangla.ttc`, `KohinoorGujarati.ttc`, `Gurmukhi Sangam MN.ttc`) for the four Indic scripts. Checks cover glyph IDs, byte clusters, offsets, positions, and advances.

## Reproduce

Install the system C/C++ reference libraries (exact versions in `docs/benchmarks/REFERENCES.md`):

```sh
brew install openssl@3 zlib freetype harfbuzz jpeg-turbo little-cms2 qpdf ghostscript tesseract pkgconf
export PKG_CONFIG_PATH="$(brew --prefix zlib)/lib/pkgconfig:$(brew --prefix openssl@3)/lib/pkgconfig:${PKG_CONFIG_PATH:-}"
export OPENSSL_DIR="$(brew --prefix openssl@3)"
```

Set `PDFC_BENCH_FONT_DIR` to the directory containing `truetype/dejavu/DejaVuSans.ttf`. Without it, the harness checks `/usr/share/fonts` and skips DejaVu shaping rows if the font is absent; Indic rows are skipped when the macOS system fonts are absent.

```sh
cargo test --locked -p pdfc-bench --features industry-refs --test engine_parity
cargo bench --locked -p pdfc-bench --features industry-refs --bench engines
```

DejaVu Sans SHA-256 was `abdc775b21b1bc470d50c97e790d276f2054b7504e56e5bd3e64f48d68582322`.
