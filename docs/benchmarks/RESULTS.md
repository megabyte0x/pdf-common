# Apple M2 Pro results (before the December 23 round)

These are from 2026-12-15, before the x86 speed-up round. For the current code on Intel x86-64, see [RESULTS-x86.md](RESULTS-x86.md); the Apple numbers need a new run on a Mac to include that work.

Apple M2 Pro, macOS 27.2.1 arm64, Rust 1.100.1, `main` at `8e442f6` (`png`, `encoding`, and `http` refreshed after PRs #27, #28, and #29; all other groups from `27111d0`), built with `--features industry-refs`. Measured on 2026-12-15.

Every comparison is against the reference that [REFERENCES.md](REFERENCES.md) names for the job: the library most of the industry uses for it, on its latest release. **109 of 163 target comparisons reach 1.5×** and 54 fall short. The previous Rust references stay as 107 context rows; they are listed separately and don't count toward the target.

![109 of 163 target comparisons meet 1.5×](overview.svg)

## Method

- Speedup is the reference's median time divided by pdf-common's median time for the same work. Above 1× means pdf-common is faster. Classification uses unrounded times.
- The harness warms up for one second and then takes 30 batches over about four seconds per implementation. Times are medians in microseconds per call.
- Groups with results near 1.5× were measured again on a quiet machine, and the table shows that re-run (**Runs** = 2). Where the full run and the re-run disagreed about 1.5×, a third run decided it and the table shows the median of the three (**Runs** = 3).
- **†** marks a reference timed in a separate process: Ghostscript, LibreOffice, Tesseract, pdf-lib, pptxgenjs, pdf.js, PyMuPDF and PDFium through Python. Ghostscript and LibreOffice times include process start-up and file I/O, so their large ratios mostly measure start-up. pdf-lib, pptxgenjs, pdf.js and the Python engines time themselves inside their process. Tesseract recognizes many pages per process so start-up is amortized.
- Each pair is checked for equal output before it is timed, by the parity tests in `crates/pdfc-bench/tests` and by assertions in the benches.
- At start-up the benches check that each C library's runtime version matches REFERENCES.md.

## Not measured in this run

- `ocr-page-20px-serif-noisy-rotated` and `ocr-page-32px-mono` need Liberation Serif and Liberation Mono, which this Mac doesn't have. On ARM64 Linux in Stage 2 they measured 1.88× and 2.12× against Tesseract.
- JPEG 2000 against OpenJPEG waits for a fix to CVE-2026-107080; see REFERENCES.md.

## Below 1.5×

Target comparisons where pdf-common is less than 1.5× faster than the reference.

| Group | pdf-common | Reference | pdf-common µs | Reference µs | Runs | Speedup |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| crypto | `aes256-cbc-decrypt-1MB/pdfc-crypto` | `aes256-cbc-decrypt-1MB/openssl` | 101.04 | 150.41 | 3 | 1.489× |
| crypto | `hash-4MB/md5/pdfc-crypto` | `hash-4MB/md5/openssl` | 6212.1 | 5771.1 | 1 | 0.929× |
| crypto | `hash-4MB/sha256/pdfc-crypto` | `hash-4MB/sha256/openssl` | 1813.7 | 1627.7 | 1 | 0.8974× |
| crypto | `hash-4MB/sha512/pdfc-crypto` | `hash-4MB/sha512/openssl` | 2756.7 | 2779.7 | 1 | 1.008× |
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
| font | `font-layout/cff-inter/pdfc-font` | `font-layout/cff-inter/harfbuzz` | 21673 | 21111 | 1 | 0.9741× |
| font | `font-layout/truetype-dejavu/pdfc-font` | `font-layout/truetype-dejavu/harfbuzz` | 4979.7 | 5188.2 | 1 | 1.042× |
| font | `font-parse-cmap/cff-inter/pdfc-font` | `font-parse-cmap/cff-inter/freetype` | 1175.3 | 1478.1 | 2 | 1.258× |
| font | `font-parse-cmap/truetype-dejavu/pdfc-font` | `font-parse-cmap/truetype-dejavu/freetype` | 954.17 | 963.99 | 1 | 1.01× |
| jpeg | `jpeg-encode-letter-200dpi/pdfc-jpeg/65` | `jpeg-encode-letter-200dpi/libjpeg-turbo/65` | 14250 | 19435 | 2 | 1.364× |
| jpeg | `jpeg-encode-progressive-letter-200dpi/pdfc-jpeg/65` | `jpeg-encode-progressive-letter-200dpi/libjpeg-turbo/65` | 59213 | 33352 | 1 | 0.5633× |
| jpeg | `jpeg-encode-progressive-letter-200dpi/pdfc-jpeg/85` | `jpeg-encode-progressive-letter-200dpi/libjpeg-turbo/85` | 69857 | 45373 | 1 | 0.6495× |
| jpeg_decode | `jpeg-decode-gray/pdfc-jpeg` | `jpeg-decode-gray/libjpeg-turbo` | 6806.1 | 9931.7 | 3 | 1.459× |
| jpeg_decode | `jpeg-decode-progressive-420/pdfc-jpeg` | `jpeg-decode-progressive-420/libjpeg-turbo` | 14741 | 19910 | 2 | 1.351× |
| jpeg_decode | `jpeg-decode-thumbnail-1-8/pdfc-jpeg` | `jpeg-decode-thumbnail-1-8/libjpeg-turbo` | 7531.6 | 8424 | 2 | 1.118× |
| ocr | `ocr-page-14px-sans-lexicon/pdfc-ocr` | `ocr-page-14px-sans-lexicon/tesseract` | 3.0142e+06 | 1.4707e+06 | 1 | 0.4879× |
| ocr | `ocr-page-14px-sans-orientation-cw90/pdfc-ocr` | `ocr-page-14px-sans-orientation-cw90/tesseract` | 6.4318e+06 | 1.8969e+06 | 1 | 0.2949× |
| ocr | `ocr-page-14px-sans/pdfc-ocr` | `ocr-page-14px-sans/tesseract` | 2.9978e+06 | 1.4617e+06 | 1 | 0.4876× |
| pdf | `load/text-400p/pdfc-core` | `load/text-400p/qpdf` | 323.68 | 144.32 | 1 | 0.4459× |
| pdf | `load/text-40p/pdfc-core` | `load/text-40p/qpdf` | 26.453 | 19.048 | 1 | 0.7201× |
| raster | `blend-luminosity-2000/pdfc-raster` | `blend-luminosity-2000/skia` | 14394 | 14500 | 1 | 1.007× |
| raster | `blend-multiply-2000/pdfc-raster` | `blend-multiply-2000/skia` | 5649.4 | 2715.8 | 1 | 0.4807× |
| raster | `blend-normal-2000/pdfc-raster` | `blend-normal-2000/skia` | 9546.5 | 1408.4 | 1 | 0.1475× |
| raster | `blend-overlay-2000/pdfc-raster` | `blend-overlay-2000/skia` | 6627.9 | 3845.6 | 1 | 0.5802× |
| raster | `blend-softlight-2000/pdfc-raster` | `blend-softlight-2000/skia` | 16088 | 13926 | 1 | 0.8656× |
| raster | `clip-then-fill/pdfc-raster` | `clip-then-fill/skia` | 2353.2 | 1373 | 1 | 0.5835× |
| raster | `fill-glyphs-evenodd/pdfc-raster` | `fill-glyphs-evenodd/skia` | 8359.8 | 6545.9 | 1 | 0.783× |
| raster | `fill-glyphs-nonzero/pdfc-raster` | `fill-glyphs-nonzero/skia` | 18170 | 5765.8 | 1 | 0.3173× |
| raster | `image-rotated-bilinear-1000/pdfc-raster` | `image-rotated-bilinear-1000/skia` | 3501.6 | 2746.9 | 1 | 0.7845× |
| raster | `many-small-rects/pdfc-raster` | `many-small-rects/skia` | 2211.8 | 2048.3 | 1 | 0.9261× |
| reading | `render/Courier/PDFium/pdfc-render` | `render/Courier/PDFium/PDFium` † | 2935.8 | 829.16 | 1 | 0.2824× |
| reading | `render/Helvetica/PDFium/pdfc-render` | `render/Helvetica/PDFium/PDFium` † | 2215.4 | 907.52 | 1 | 0.4096× |
| reading | `render/Times-Roman/PDFium/pdfc-render` | `render/Times-Roman/PDFium/PDFium` † | 3045.3 | 846.97 | 1 | 0.2781× |
| reading | `render/grid-900/pdfc-render` | `render/grid-900/pdfium` | 417.4 | 229.67 | 1 | 0.5502× |
| reading | `walk/grid-900/pdfc-content` | `walk/grid-900/pdfium` | 159.57 | 86.95 | 1 | 0.5449× |
| webp | `webp-anim-stream-decode-lossless/8x512/pdfc-webp` | `webp-anim-stream-decode-lossless/8x512/webp` | 31610 | 39036 | 2 | 1.235× |
| webp | `webp-anim-stream-decode-lossy/8x512/pdfc-webp` | `webp-anim-stream-decode-lossy/8x512/webp` | 18952 | 12598 | 1 | 0.6647× |
| webp | `webp-decode-lossless/photo/pdfc-webp` | `webp-decode-lossless/photo/webp` | 33585 | 42049 | 1 | 1.252× |
| webp | `webp-decode-lossless/screen/pdfc-webp` | `webp-decode-lossless/screen/webp` | 23431 | 16327 | 1 | 0.6968× |
| webp | `webp-decode-lossy/photo/pdfc-webp` | `webp-decode-lossy/photo/webp` | 19032 | 8446.5 | 1 | 0.4438× |
| webp | `webp-decode-lossy/screen/pdfc-webp` | `webp-decode-lossy/screen/webp` | 43263 | 33645 | 1 | 0.7777× |
| webp | `webp-encode-lossy-q75/screen/pdfc-webp` | `webp-encode-lossy-q75/screen/webp` | 83113 | 117700 | 3 | 1.416× |

## At least 1.5×

Target comparisons that meet the goal.

| Group | pdf-common | Reference | pdf-common µs | Reference µs | Runs | Speedup |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| creation | `build/text-20p/pdfc-build` | `build/text-20p/pdf-lib` † | 345.94 | 15790 | 1 | 45.64× |
| creation | `compress/at-dpi/pdfc-compress` | `compress/at-dpi/gs` † | 3442.2 | 48928 | 1 | 14.21× |
| creation | `compress/downsample/pdfc-compress` | `compress/downsample/gs` † | 4168.5 | 175620 | 1 | 42.13× |
| creation | `compress/lossless/pdfc-compress` | `compress/lossless/lopdf` | 32938 | 62775 | 1 | 1.906× |
| creation | `office/docx/pdfc-office` | `office/docx/LibreOffice` † | 34.632 | 1.4402e+06 | 1 | 41590× |
| creation | `office/pptx/pdfc-office` | `office/pptx/LibreOffice` † | 5057.2 | 1.0628e+06 | 1 | 210.2× |
| creation | `office/xlsx/pdfc-office` | `office/xlsx/LibreOffice` † | 82.594 | 650810 | 1 | 7880× |
| editing | `delete-every-other/text-400p/pdfc-ops` | `delete-every-other/text-400p/qpdf` | 725.12 | 2225.1 | 1 | 3.069× |
| editing | `encrypt-aes256/text-400p/pdfc-ops` | `encrypt-aes256/text-400p/qpdf` | 1529.2 | 16384 | 1 | 10.71× |
| editing | `extract-100/text-400p/pdfc-ops` | `extract-100/text-400p/qpdf` | 626.04 | 2003.2 | 1 | 3.2× |
| editing | `n-up-4/text-400p/pdfc-ops` | `n-up-4/text-400p/pdf-lib` † | 1410.8 | 115510 | 1 | 81.88× |
| editing | `split-singles/text-400p/pdfc-ops` | `split-singles/text-400p/qpdf` | 5096.4 | 7737.1 | 2 | 1.518× |
| editing | `stamp-text/text-400p/pdfc-ops` | `stamp-text/text-400p/pdf-lib` † | 1181.1 | 153280 | 1 | 129.8× |
| encoding | `gbk-decode/chinese/pdfc-encoding` | `gbk-decode/chinese/encoding_rs` | 713.32 | 1260.5 | 1 | 1.767× |
| encoding | `shift_jis-decode/japanese/pdfc-encoding` | `shift_jis-decode/japanese/encoding_rs` | 725.33 | 3442.8 | 1 | 4.747× |
| encoding | `utf16be-decode/ascii/pdfc-encoding` | `utf16be-decode/ascii/encoding_rs` | 92.978 | 526.64 | 1 | 5.664× |
| encoding | `utf16be-decode/mixed/pdfc-encoding` | `utf16be-decode/mixed/encoding_rs` | 153.66 | 501.47 | 1 | 3.264× |
| encoding | `utf8-decode/ascii/pdfc-encoding` | `utf8-decode/ascii/encoding_rs` | 4.186 | 11.699 | 1 | 2.795× |
| encoding | `utf8-decode/mixed-malformed/pdfc-encoding` | `utf8-decode/mixed-malformed/encoding_rs` | 452.12 | 1150 | 1 | 2.544× |
| encoding | `utf8-decode/mixed/pdfc-encoding` | `utf8-decode/mixed/encoding_rs` | 21.604 | 88.702 | 1 | 4.106× |
| encoding | `utf8-validate/ascii/pdfc-encoding` | `utf8-validate/ascii/encoding_rs` | 4.145 | 11.461 | 1 | 2.765× |
| encoding | `utf8-validate/mixed/pdfc-encoding` | `utf8-validate/mixed/encoding_rs` | 22.851 | 88.78 | 1 | 3.885× |
| encoding | `windows-1252-decode/latin/pdfc-encoding` | `windows-1252-decode/latin/encoding_rs` | 288.23 | 886.29 | 1 | 3.075× |
| encoding | `windows-1252-encode/latin/pdfc-encoding` | `windows-1252-encode/latin/encoding_rs` | 461.29 | 903.68 | 1 | 1.959× |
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
| flate | `adler32/4MB/pdfc-flate` | `adler32/4MB/zlib` | 80.786 | 1364 | 2 | 16.88× |
| flate | `crc32/4MB/pdfc-flate` | `crc32/4MB/zlib` | 53.891 | 170.07 | 2 | 3.156× |
| flate | `zlib-compress/content-stream-2MB/pdfc-flate/1` | `zlib-compress/content-stream-2MB/zlib/1` | 1790.1 | 6682.8 | 3 | 3.733× |
| flate | `zlib-compress/content-stream-2MB/pdfc-flate/6` | `zlib-compress/content-stream-2MB/zlib/6` | 12862 | 19956 | 3 | 1.552× |
| flate | `zlib-compress/content-stream-2MB/pdfc-flate/9` | `zlib-compress/content-stream-2MB/zlib/9` | 21652 | 82586 | 3 | 3.814× |
| flate | `zlib-compress/random-4MB/pdfc-flate/1` | `zlib-compress/random-4MB/zlib/1` | 4147.4 | 67324 | 2 | 16.23× |
| flate | `zlib-compress/random-4MB/pdfc-flate/6` | `zlib-compress/random-4MB/zlib/6` | 4644.6 | 70399 | 2 | 15.16× |
| flate | `zlib-compress/random-4MB/pdfc-flate/9` | `zlib-compress/random-4MB/zlib/9` | 4754.6 | 72717 | 2 | 15.29× |
| flate | `zlib-compress/text-4MB/pdfc-flate/1` | `zlib-compress/text-4MB/zlib/1` | 6653 | 23528 | 2 | 3.536× |
| flate | `zlib-compress/text-4MB/pdfc-flate/6` | `zlib-compress/text-4MB/zlib/6` | 59322 | 134290 | 2 | 2.264× |
| flate | `zlib-compress/text-4MB/pdfc-flate/9` | `zlib-compress/text-4MB/zlib/9` | 120560 | 282020 | 2 | 2.339× |
| flate | `zlib-decompress/content-stream-2MB/pdfc-flate` | `zlib-decompress/content-stream-2MB/zlib` | 650.86 | 2294 | 1 | 3.525× |
| flate | `zlib-decompress/random-4MB/pdfc-flate` | `zlib-decompress/random-4MB/zlib` | 200.39 | 1436.2 | 1 | 7.167× |
| flate | `zlib-decompress/text-4MB/pdfc-flate` | `zlib-decompress/text-4MB/zlib` | 1730.1 | 6686.4 | 1 | 3.865× |
| font | `font-outlines/cff-inter/pdfc-font` | `font-outlines/cff-inter/freetype` | 678.52 | 3705.9 | 1 | 5.462× |
| font | `font-outlines/truetype-dejavu/pdfc-font` | `font-outlines/truetype-dejavu/freetype` | 1300.4 | 2615.4 | 1 | 2.011× |
| font | `font-subset/cff-inter/pdfc-font` | `font-subset/cff-inter/hb-subset` | 111.03 | 1264.3 | 1 | 11.39× |
| font | `font-subset/truetype-dejavu/pdfc-font` | `font-subset/truetype-dejavu/hb-subset` | 27.736 | 426.65 | 1 | 15.38× |
| http | `http-concurrent/pdfc-http/64-connections` | `http-concurrent/hyper/64-connections` | 3117 | 5303 | 2 | 1.701× |
| http | `http-keepalive/pdfc-http/small-response` | `http-keepalive/hyper/small-response` | 26.1 | 51.48 | 2 | 1.972× |
| http | `http-parse/pdfc-http/browser-get-13-headers` | `http-parse/hyper/browser-get-13-headers` | 0.2713 | 0.8017 | 2 | 2.955× |
| http | `http-static/pdfc-http/1mb-file` | `http-static/hyper/1mb-file` | 164 | 255.4 | 2 | 1.557× |
| jpeg | `jpeg-encode-letter-200dpi/pdfc-jpeg/85` | `jpeg-encode-letter-200dpi/libjpeg-turbo/85` | 17043 | 26276 | 2 | 1.542× |
| jpeg | `jpeg-encode-letter-200dpi/pdfc-jpeg/97` | `jpeg-encode-letter-200dpi/libjpeg-turbo/97` | 33954 | 63090 | 2 | 1.858× |
| jpeg_decode | `jpeg-decode-baseline-420/pdfc-jpeg` | `jpeg-decode-baseline-420/libjpeg-turbo` | 9061.2 | 15136 | 2 | 1.67× |
| jpeg_decode | `jpeg-decode-baseline-444/pdfc-jpeg` | `jpeg-decode-baseline-444/libjpeg-turbo` | 12430 | 19722 | 2 | 1.587× |
| jpeg_decode | `jpeg-decode-cmyk/pdfc-jpeg` | `jpeg-decode-cmyk/libjpeg-turbo` | 17783 | 28840 | 2 | 1.622× |
| jpeg_decode | `jpeg-decode-restart-420/pdfc-jpeg` | `jpeg-decode-restart-420/libjpeg-turbo` | 9242.4 | 15386 | 2 | 1.665× |
| pdf | `load/image-6MiB/pdfc-core` | `load/image-6MiB/qpdf` | 3.3229 | 113.7 | 1 | 34.22× |
| pdf | `load/text-40p-objstm/pdfc-core` | `load/text-40p-objstm/qpdf` | 33.318 | 66.047 | 1 | 1.982× |
| pdf | `merge-2x/image-6MiB/pdfc-ops` | `merge-2x/image-6MiB/qpdf` | 231.69 | 328890 | 1 | 1420× |
| pdf | `merge-2x/text-400p/pdfc-ops` | `merge-2x/text-400p/qpdf` | 2352.7 | 6494 | 1 | 2.76× |
| pdf | `merge-2x/text-40p-objstm/pdfc-ops` | `merge-2x/text-40p-objstm/qpdf` | 214.22 | 597.05 | 1 | 2.787× |
| pdf | `merge-2x/text-40p/pdfc-ops` | `merge-2x/text-40p/qpdf` | 198.74 | 617.3 | 1 | 3.106× |
| pdf | `rotate-90/image-6MiB/pdfc-ops` | `rotate-90/image-6MiB/qpdf` | 119.49 | 162510 | 1 | 1360× |
| pdf | `rotate-90/text-400p/pdfc-ops` | `rotate-90/text-400p/qpdf` | 712.52 | 2376.4 | 1 | 3.335× |
| pdf | `rotate-90/text-40p-objstm/pdfc-ops` | `rotate-90/text-40p-objstm/qpdf` | 73.073 | 273.35 | 1 | 3.741× |
| pdf | `rotate-90/text-40p/pdfc-ops` | `rotate-90/text-40p/qpdf` | 64.574 | 236.63 | 1 | 3.664× |
| pdf | `size-analysis/image-6MiB/pdfc-ops` | `size-analysis/image-6MiB/qpdf` | 3.5377 | 122.56 | 1 | 34.64× |
| pdf | `size-analysis/text-400p/pdfc-ops` | `size-analysis/text-400p/qpdf` | 383 | 1990.5 | 1 | 5.197× |
| pdf | `size-analysis/text-40p-objstm/pdfc-ops` | `size-analysis/text-40p-objstm/qpdf` | 37.107 | 184.95 | 1 | 4.984× |
| pdf | `size-analysis/text-40p/pdfc-ops` | `size-analysis/text-40p/qpdf` | 30.023 | 197.38 | 1 | 6.574× |
| png | `apng-encode/rgba8-8x512/default/pdfc-png` | `apng-encode/rgba8-8x512/default/png` | 10550 | 117730 | 1 | 11.16× |
| png | `apng-encode/rgba8-8x512/fast/pdfc-png` | `apng-encode/rgba8-8x512/fast/png` | 6410 | 12310 | 1 | 1.92× |
| png | `png-decode/gray16-photo/pdfc-png` | `png-decode/gray16-photo/png` | 11330 | 22170 | 1 | 1.957× |
| png | `png-decode/palette8-screenshot/pdfc-png` | `png-decode/palette8-screenshot/png` | 1820 | 4160 | 1 | 2.286× |
| png | `png-decode/rgb8-photo-interlaced/pdfc-png` | `png-decode/rgb8-photo-interlaced/png` | 17750 | 39810 | 1 | 2.243× |
| png | `png-decode/rgb8-photo/pdfc-png` | `png-decode/rgb8-photo/png` | 16210 | 26950 | 1 | 1.663× |
| png | `png-decode/rgb8-screenshot/pdfc-png` | `png-decode/rgb8-screenshot/png` | 2020 | 3810 | 1 | 1.886× |
| png | `png-decode/rgba8-photo/pdfc-png` | `png-decode/rgba8-photo/png` | 20310 | 37990 | 1 | 1.871× |
| png | `png-decode/rgba8-screenshot/pdfc-png` | `png-decode/rgba8-screenshot/png` | 2370 | 4750 | 1 | 2.004× |
| png | `png-encode/rgb8-photo/default/pdfc-png` | `png-encode/rgb8-photo/default/png` | 14730 | 178890 | 1 | 12.14× |
| png | `png-encode/rgb8-photo/fast/pdfc-png` | `png-encode/rgb8-photo/fast/png` | 9160 | 22360 | 1 | 2.441× |
| png | `png-encode/rgb8-screenshot/default/pdfc-png` | `png-encode/rgb8-screenshot/default/png` | 23070 | 41590 | 1 | 1.803× |
| png | `png-encode/rgb8-screenshot/fast/pdfc-png` | `png-encode/rgb8-screenshot/fast/png` | 5510 | 10700 | 1 | 1.942× |
| pptx | `pptx-media/pdfc-pptx` | `pptx-media/pptxgenjs` † | 1091.2 | 276280 | 1 | 253.2× |
| pptx | `pptx-table/pdfc-pptx` | `pptx-table/pptxgenjs` † | 10666 | 361280 | 1 | 33.87× |
| pptx | `pptx-text/pdfc-pptx` | `pptx-text/pptxgenjs` † | 2590.8 | 41318 | 1 | 15.95× |
| raster | `linear-gradient-1000/pdfc-raster` | `linear-gradient-1000/skia` | 1260.1 | 2900 | 1 | 2.301× |
| raster | `stroke-round-dashed/pdfc-raster` | `stroke-round-dashed/skia` | 167.55 | 2178.6 | 1 | 13× |
| reading | `extract/45-lines/pdfc-text` | `extract/45-lines/pdfium` | 14.793 | 477.01 | 1 | 32.25× |
| sanitize | `sanitize-article-100k/pdfc-sanitize` | `sanitize-article-100k/ammonia` | 687.9 | 1666.1 | 1 | 2.422× |
| sanitize | `sanitize-article-1m/pdfc-sanitize` | `sanitize-article-1m/ammonia` | 7262.5 | 17118 | 1 | 2.357× |
| sanitize | `sanitize-hostile-200k/pdfc-sanitize` | `sanitize-hostile-200k/ammonia` | 2085.7 | 5217.6 | 1 | 2.502× |
| webp | `webp-anim-encode-lossless/8x512/pdfc-webp` | `webp-anim-encode-lossless/8x512/webp` | 294360 | 823130 | 1 | 2.796× |
| webp | `webp-anim-encode-lossy-q75/8x512/pdfc-webp` | `webp-anim-encode-lossy-q75/8x512/webp` | 83812 | 139060 | 1 | 1.659× |
| webp | `webp-encode-lossless/photo/pdfc-webp` | `webp-encode-lossless/photo/webp` | 394560 | 594390 | 3 | 1.506× |
| webp | `webp-encode-lossless/screen/pdfc-webp` | `webp-encode-lossless/screen/webp` | 284170 | 604310 | 2 | 2.127× |
| webp | `webp-encode-lossy-q75/photo/pdfc-webp` | `webp-encode-lossy-q75/photo/webp` | 71233 | 120620 | 2 | 1.693× |
| zip | `zip-read-all/pdfc-zip` | `zip-read-all/zip` | 2075.7 | 4045.8 | 1 | 1.949× |
| zip | `zip-write-level6/pdfc-zip` | `zip-write-level6/zip` | 58464 | 93804 | 2 | 1.604× |

## Rust context

The previous Rust references and the other PDF engines, measured on the same run. These don't count toward the target.

| Group | pdf-common | Reference | pdf-common µs | Reference µs | Runs | Speedup |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| creation | `build/text-20p/pdfc-build` | `build/text-20p/lopdf` | 345.94 | 549.04 | 1 | 1.587× |
| crypto | `aes256-cbc-decrypt-1MB/pdfc-crypto` | `aes256-cbc-decrypt-1MB/aes+cbc` | 101.04 | 177.15 | 3 | 1.753× |
| crypto | `hash-4MB/md5/pdfc-crypto` | `hash-4MB/md5/md-5` | 6212.1 | 6168.6 | 1 | 0.993× |
| crypto | `hash-4MB/sha256/pdfc-crypto` | `hash-4MB/sha256/sha2` | 1813.7 | 1780.5 | 1 | 0.9817× |
| crypto | `hash-4MB/sha512/pdfc-crypto` | `hash-4MB/sha512/sha2` | 2756.7 | 2760.8 | 1 | 1.001× |
| editing | `delete-every-other/text-400p/pdfc-ops` | `delete-every-other/text-400p/lopdf` | 725.12 | 916.62 | 1 | 1.264× |
| editing | `encrypt-aes256/text-400p/pdfc-ops` | `encrypt-aes256/text-400p/lopdf` | 1529.2 | 2990.7 | 1 | 1.956× |
| editing | `extract-100/text-400p/pdfc-ops` | `extract-100/text-400p/lopdf` | 626.04 | 1005.8 | 1 | 1.607× |
| editing | `n-up-4/text-400p/pdfc-ops` | `n-up-4/text-400p/lopdf` | 1410.8 | 2404.4 | 1 | 1.704× |
| editing | `split-singles/text-400p/pdfc-ops` | `split-singles/text-400p/lopdf` | 5096.4 | 140300 | 2 | 27.53× |
| editing | `stamp-text/text-400p/pdfc-ops` | `stamp-text/text-400p/lopdf` | 1181.1 | 1680.3 | 1 | 1.423× |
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
| flate | `adler32/4MB/pdfc-flate` | `adler32/4MB/adler2` | 80.786 | 649.96 | 2 | 8.045× |
| flate | `crc32/4MB/pdfc-flate` | `crc32/4MB/crc32fast` | 53.891 | 53.159 | 2 | 0.9864× |
| flate | `zlib-compress/content-stream-2MB/pdfc-flate/1` | `zlib-compress/content-stream-2MB/flate2/1` | 1790.1 | 3281.7 | 3 | 1.833× |
| flate | `zlib-compress/content-stream-2MB/pdfc-flate/6` | `zlib-compress/content-stream-2MB/flate2/6` | 12561 | 12122 | 3 | 0.9651× |
| flate | `zlib-compress/content-stream-2MB/pdfc-flate/9` | `zlib-compress/content-stream-2MB/flate2/9` | 21950 | 24893 | 3 | 1.134× |
| flate | `zlib-compress/random-4MB/pdfc-flate/1` | `zlib-compress/random-4MB/flate2/1` | 4147.4 | 33404 | 2 | 8.054× |
| flate | `zlib-compress/random-4MB/pdfc-flate/6` | `zlib-compress/random-4MB/flate2/6` | 4644.6 | 57315 | 2 | 12.34× |
| flate | `zlib-compress/random-4MB/pdfc-flate/9` | `zlib-compress/random-4MB/flate2/9` | 4754.6 | 64648 | 2 | 13.6× |
| flate | `zlib-compress/text-4MB/pdfc-flate/1` | `zlib-compress/text-4MB/flate2/1` | 6653 | 9165.2 | 2 | 1.378× |
| flate | `zlib-compress/text-4MB/pdfc-flate/6` | `zlib-compress/text-4MB/flate2/6` | 59322 | 81068 | 2 | 1.367× |
| flate | `zlib-compress/text-4MB/pdfc-flate/9` | `zlib-compress/text-4MB/flate2/9` | 120560 | 124590 | 2 | 1.033× |
| flate | `zlib-decompress/content-stream-2MB/pdfc-flate` | `zlib-decompress/content-stream-2MB/flate2` | 650.86 | 965.71 | 1 | 1.484× |
| flate | `zlib-decompress/random-4MB/pdfc-flate` | `zlib-decompress/random-4MB/flate2` | 200.39 | 388.86 | 1 | 1.941× |
| flate | `zlib-decompress/text-4MB/pdfc-flate` | `zlib-decompress/text-4MB/flate2` | 1730.1 | 2800.6 | 1 | 1.619× |
| font | `font-layout/cff-inter/pdfc-font` | `font-layout/cff-inter/harfrust` | 21673 | 8776.3 | 1 | 0.4049× |
| font | `font-layout/truetype-dejavu/pdfc-font` | `font-layout/truetype-dejavu/harfrust` | 4979.7 | 3510.4 | 1 | 0.7049× |
| font | `font-outlines/cff-inter/pdfc-font` | `font-outlines/cff-inter/skrifa` | 678.52 | 1310.1 | 1 | 1.931× |
| font | `font-outlines/truetype-dejavu/pdfc-font` | `font-outlines/truetype-dejavu/skrifa` | 1300.4 | 2633 | 1 | 2.025× |
| font | `font-parse-cmap/cff-inter/pdfc-font` | `font-parse-cmap/cff-inter/skrifa` | 1175.3 | 1413.3 | 2 | 1.203× |
| font | `font-parse-cmap/truetype-dejavu/pdfc-font` | `font-parse-cmap/truetype-dejavu/skrifa` | 954.17 | 933.99 | 1 | 0.9789× |
| font | `font-subset/cff-inter/pdfc-font` | `font-subset/cff-inter/subsetter` | 111.03 | 282.59 | 1 | 2.545× |
| font | `font-subset/truetype-dejavu/pdfc-font` | `font-subset/truetype-dejavu/subsetter` | 27.736 | 113.06 | 1 | 4.076× |
| jpeg | `jpeg-encode-letter-200dpi/pdfc-jpeg/65` | `jpeg-encode-letter-200dpi/jpeg-encoder/65` | 14250 | 29301 | 2 | 2.056× |
| jpeg | `jpeg-encode-letter-200dpi/pdfc-jpeg/85` | `jpeg-encode-letter-200dpi/jpeg-encoder/85` | 17043 | 38943 | 2 | 2.285× |
| jpeg | `jpeg-encode-letter-200dpi/pdfc-jpeg/97` | `jpeg-encode-letter-200dpi/jpeg-encoder/97` | 33954 | 91533 | 2 | 2.696× |
| jpeg | `jpeg-encode-progressive-letter-200dpi/pdfc-jpeg/65` | `jpeg-encode-progressive-letter-200dpi/jpeg-encoder/65` | 59213 | 33145 | 1 | 0.5598× |
| jpeg | `jpeg-encode-progressive-letter-200dpi/pdfc-jpeg/85` | `jpeg-encode-progressive-letter-200dpi/jpeg-encoder/85` | 69857 | 42335 | 1 | 0.606× |
| jpeg_decode | `jpeg-decode-baseline-420/pdfc-jpeg` | `jpeg-decode-baseline-420/zune-jpeg` | 9061.2 | 20602 | 2 | 2.274× |
| jpeg_decode | `jpeg-decode-baseline-444/pdfc-jpeg` | `jpeg-decode-baseline-444/zune-jpeg` | 12430 | 27797 | 2 | 2.236× |
| jpeg_decode | `jpeg-decode-cmyk/pdfc-jpeg` | `jpeg-decode-cmyk/zune-jpeg` | 17783 | 36680 | 2 | 2.063× |
| jpeg_decode | `jpeg-decode-gray/pdfc-jpeg` | `jpeg-decode-gray/zune-jpeg` | 6791.2 | 12980 | 3 | 1.911× |
| jpeg_decode | `jpeg-decode-progressive-420/pdfc-jpeg` | `jpeg-decode-progressive-420/zune-jpeg` | 14741 | 24862 | 2 | 1.687× |
| jpeg_decode | `jpeg-decode-restart-420/pdfc-jpeg` | `jpeg-decode-restart-420/zune-jpeg` | 9242.4 | 20205 | 2 | 2.186× |
| pdf | `load/image-6MiB/pdfc-core` | `load/image-6MiB/lopdf` | 3.3229 | 119.82 | 1 | 36.06× |
| pdf | `load/text-400p/pdfc-core` | `load/text-400p/lopdf` | 323.68 | 485.02 | 1 | 1.498× |
| pdf | `load/text-40p-objstm/pdfc-core` | `load/text-40p-objstm/lopdf` | 33.318 | 56.786 | 1 | 1.704× |
| pdf | `load/text-40p/pdfc-core` | `load/text-40p/lopdf` | 26.453 | 53.19 | 1 | 2.011× |
| pdf | `merge-2x/image-6MiB/pdfc-ops` | `merge-2x/image-6MiB/lopdf` | 231.69 | 1564.6 | 1 | 6.753× |
| pdf | `merge-2x/text-400p/pdfc-ops` | `merge-2x/text-400p/lopdf` | 2352.7 | 4077 | 1 | 1.733× |
| pdf | `merge-2x/text-40p-objstm/pdfc-ops` | `merge-2x/text-40p-objstm/lopdf` | 214.22 | 372.51 | 1 | 1.739× |
| pdf | `merge-2x/text-40p/pdfc-ops` | `merge-2x/text-40p/lopdf` | 198.74 | 369.57 | 1 | 1.86× |
| pdf | `rotate-90/image-6MiB/pdfc-ops` | `rotate-90/image-6MiB/lopdf` | 119.49 | 650.29 | 1 | 5.442× |
| pdf | `rotate-90/text-400p/pdfc-ops` | `rotate-90/text-400p/lopdf` | 712.52 | 1200.5 | 1 | 1.685× |
| pdf | `rotate-90/text-40p-objstm/pdfc-ops` | `rotate-90/text-40p-objstm/lopdf` | 73.073 | 127.3 | 1 | 1.742× |
| pdf | `rotate-90/text-40p/pdfc-ops` | `rotate-90/text-40p/lopdf` | 64.574 | 124.64 | 1 | 1.93× |
| pdf | `size-analysis/image-6MiB/pdfc-ops` | `size-analysis/image-6MiB/lopdf` | 3.5377 | 117.52 | 1 | 33.22× |
| pdf | `size-analysis/text-400p/pdfc-ops` | `size-analysis/text-400p/lopdf` | 383 | 678.39 | 1 | 1.771× |
| pdf | `size-analysis/text-40p-objstm/pdfc-ops` | `size-analysis/text-40p-objstm/lopdf` | 37.107 | 71.371 | 1 | 1.923× |
| pdf | `size-analysis/text-40p/pdfc-ops` | `size-analysis/text-40p/lopdf` | 30.023 | 67.871 | 1 | 2.261× |
| raster | `blend-luminosity-2000/pdfc-raster` | `blend-luminosity-2000/tiny-skia` | 14394 | 43378 | 1 | 3.014× |
| raster | `blend-multiply-2000/pdfc-raster` | `blend-multiply-2000/tiny-skia` | 5649.4 | 29333 | 1 | 5.192× |
| raster | `blend-normal-2000/pdfc-raster` | `blend-normal-2000/tiny-skia` | 9546.5 | 24193 | 1 | 2.534× |
| raster | `blend-overlay-2000/pdfc-raster` | `blend-overlay-2000/tiny-skia` | 6627.9 | 34427 | 1 | 5.194× |
| raster | `blend-softlight-2000/pdfc-raster` | `blend-softlight-2000/tiny-skia` | 16088 | 37624 | 1 | 2.339× |
| raster | `clip-then-fill/pdfc-raster` | `clip-then-fill/tiny-skia` | 2353.2 | 2512.5 | 1 | 1.068× |
| raster | `fill-glyphs-evenodd/pdfc-raster` | `fill-glyphs-evenodd/tiny-skia` | 8359.8 | 9817.4 | 1 | 1.174× |
| raster | `fill-glyphs-nonzero/pdfc-raster` | `fill-glyphs-nonzero/tiny-skia` | 18170 | 7637.9 | 1 | 0.4204× |
| raster | `image-rotated-bilinear-1000/pdfc-raster` | `image-rotated-bilinear-1000/tiny-skia` | 3501.6 | 13614 | 1 | 3.888× |
| raster | `linear-gradient-1000/pdfc-raster` | `linear-gradient-1000/tiny-skia` | 1260.1 | 5213 | 1 | 4.137× |
| raster | `many-small-rects/pdfc-raster` | `many-small-rects/tiny-skia` | 2211.8 | 15305 | 1 | 6.92× |
| raster | `stroke-round-dashed/pdfc-raster` | `stroke-round-dashed/tiny-skia` | 167.55 | 3225.2 | 1 | 19.25× |
| reading | `extract/45-lines/PDFium/pdfc-text` | `extract/45-lines/PDFium/PDFium` † | 14.783 | 490.37 | 1 | 33.17× |
| reading | `extract/45-lines/PyMuPDF/pdfc-text` | `extract/45-lines/PyMuPDF/PyMuPDF` † | 14.775 | 2431 | 1 | 164.5× |
| reading | `extract/45-lines/pdf.js/pdfc-text` | `extract/45-lines/pdf.js/pdf.js` † | 14.897 | 704.15 | 1 | 47.27× |
| reading | `extract/45-lines/pdfc-text` | `extract/45-lines/lopdf` | 14.793 | 20.211 | 1 | 1.366× |
| reading | `render/Courier/PyMuPDF/pdfc-render` | `render/Courier/PyMuPDF/PyMuPDF` † | 2939 | 595.39 | 1 | 0.2026× |
| reading | `render/Courier/pdf.js/pdfc-render` | `render/Courier/pdf.js/pdf.js` † | 2937.5 | 9337.4 | 1 | 3.179× |
| reading | `render/Helvetica/PyMuPDF/pdfc-render` | `render/Helvetica/PyMuPDF/PyMuPDF` † | 2193.8 | 601.31 | 1 | 0.2741× |
| reading | `render/Helvetica/pdf.js/pdfc-render` | `render/Helvetica/pdf.js/pdf.js` † | 2197.4 | 8063.6 | 1 | 3.67× |
| reading | `render/Times-Roman/PyMuPDF/pdfc-render` | `render/Times-Roman/PyMuPDF/PyMuPDF` † | 3050.9 | 600.9 | 1 | 0.197× |
| reading | `render/Times-Roman/pdf.js/pdfc-render` | `render/Times-Roman/pdf.js/pdf.js` † | 3045.3 | 9138.8 | 1 | 3.001× |
| reading | `render/grid-900/PDFium/pdfc-render` | `render/grid-900/PDFium/PDFium` † | 395.78 | 220.2 | 1 | 0.5564× |
| reading | `render/grid-900/PyMuPDF/pdfc-render` | `render/grid-900/PyMuPDF/PyMuPDF` † | 396.07 | 926.98 | 1 | 2.34× |
| reading | `render/grid-900/pdf.js/pdfc-render` | `render/grid-900/pdf.js/pdf.js` † | 395.94 | 5067.3 | 1 | 12.8× |
| reading | `walk/grid-900/pdfc-content` | `walk/grid-900/lopdf` | 159.57 | 634.24 | 1 | 3.975× |
| webp | `webp-anim-stream-decode-lossless/8x512/pdfc-webp` | `webp-anim-stream-decode-lossless/8x512/image-webp` | 31610 | 43776 | 2 | 1.385× |
| webp | `webp-anim-stream-decode-lossy/8x512/pdfc-webp` | `webp-anim-stream-decode-lossy/8x512/image-webp` | 18952 | 23800 | 1 | 1.256× |

## Reproduce

```sh
brew install openssl@3 zlib freetype harfbuzz jpeg-turbo little-cms2 qpdf ghostscript tesseract pkgconf
brew install --cask libreoffice
export PKG_CONFIG_PATH="$(brew --prefix zlib)/lib/pkgconfig:$(brew --prefix openssl@3)/lib/pkgconfig"
export OPENSSL_DIR="$(brew --prefix openssl@3)"
scripts/fetch-pdfium.sh && export PDFC_PDFIUM_LIB="$PWD/target/pdfium/lib/libpdfium.dylib"
(cd crates/pdfc-bench && npm ci)
uv venv --python 3.12 crates/pdfc-bench/.venv
uv pip install --python crates/pdfc-bench/.venv/bin/python -r crates/pdfc-bench/requirements.txt
export PDFC_BENCH_FONT_DIR=/path/to/fonts   # truetype/dejavu/DejaVuSans.ttf, opentype/inter/Inter-Regular.otf
export PDFC_OCR_MODEL="$(brew --prefix)/share/tessdata/eng.traineddata"
cargo bench --locked -p pdfc-bench --features industry-refs
```
