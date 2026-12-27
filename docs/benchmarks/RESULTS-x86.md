# Results on Intel Xeon @ 2.10 GHz (family 6 model 207, a 5th-generation Xeon Scalable; AVX-512, VNNI, SHA, VAES), 4 vCPUs in a cloud VM, 15 GB RAM, Ubuntu 24.04, x86-64

Measured on 2026-12-23 and 2026-12-24 at commit `f342fee`, Rust 1.100.1, built with `--features industry-refs`.
Speedup is the reference's median time divided by ours. **Before** is the same race on the same machine at `main` `6e70725`, before this round of work. **Runs** is how many full runs the time is the median of.

## Below 1.5× (31)

| Group | pdf-common | Reference | Ours µs | Reference µs | Runs | Before | Speedup |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: |
| crypto | `hash-4MB/md5/pdfc-crypto` | `hash-4MB/md5/openssl` | 5547 | 6417 | 1 | 1.13× | 1.16× |
| crypto | `hash-4MB/sha256/pdfc-crypto` | `hash-4MB/sha256/openssl` | 2725 | 2793 | 1 | 1× | 1.02× |
| crypto | `hash-4MB/sha512/pdfc-crypto` | `hash-4MB/sha512/openssl` | 7633 | 6323 | 1 | 0.831× | 0.828× |
| encoding | `utf8-decode/ascii/pdfc-encoding` | `utf8-decode/ascii/encoding_rs` | 7.647 | 10.75 | 3 | 0.358× | 1.41× |
| encoding | `utf8-validate/ascii/pdfc-encoding` | `utf8-validate/ascii/encoding_rs` | 7.548 | 10.52 | 3 | 0.904× | 1.39× |
| engines | `jbig2/arith-generic/pdfc-jbig2` | `jbig2/arith-generic/hayro-jbig2` | 185 | 210.9 | 3 | 0.164× | 1.14× |
| engines | `jbig2/symbol-text/pdfc-jbig2` | `jbig2/symbol-text/hayro-jbig2` | 69.81 | 74.96 | 3 | 0.364× | 1.07× |
| engines | `shape/arabic/pdfc-shape` | `shape/arabic/harfbuzz` | 0.4779 | 0.6961 | 3 | 0.352× | 1.46× |
| engines | `shape/bidi/pdfc-shape` | `shape/bidi/harfbuzz` | 1.479 | 2.076 | 3 | 0.507× | 1.4× |
| engines | `shape/latin/pdfc-shape` | `shape/latin/harfbuzz` | 1.378 | 1.389 | 3 | 0.418× | 1.01× |
| engines | `shape/marks-arabic/pdfc-shape` | `shape/marks-arabic/harfbuzz` | 3.288 | 3.237 | 3 | 0.687× | 0.984× |
| engines | `shape/marks-latin/pdfc-shape` | `shape/marks-latin/harfbuzz` | 2.546 | 2.401 | 3 | 0.627× | 0.943× |
| font | `font-layout/cff-inter/pdfc-font` | `font-layout/cff-inter/harfbuzz` | 9736 | 1.401e+04 | 3 | 0.522× | 1.44× |
| font | `font-layout/truetype-dejavu/pdfc-font` | `font-layout/truetype-dejavu/harfbuzz` | 4771 | 5821 | 3 | 0.695× | 1.22× |
| jpeg | `jpeg-encode-letter-200dpi/pdfc-jpeg/65` | `jpeg-encode-letter-200dpi/libjpeg-turbo/65` | 1.628e+04 | 2.236e+04 | 3 | 0.95× | 1.37× |
| pdf | `load/text-400p/pdfc-core` | `load/text-400p/qpdf` | 378.6 | 238.9 | 1 | 0.407× | 0.631× |
| pdf | `load/text-40p/pdfc-core` | `load/text-40p/qpdf` | 42.08 | 34.91 | 1 | 0.759× | 0.83× |
| png | `png-decode/rgb8-photo-interlaced/pdfc-png` | `png-decode/rgb8-photo-interlaced/png` | 2.444e+04 | 3.641e+04 | 3 | 1.21× | 1.49× |
| raster | `clip-then-fill/pdfc-raster` | `clip-then-fill/skia` | 2862 | 2500 | 3 | 0.754× | 0.873× |
| raster | `fill-glyphs-evenodd/pdfc-raster` | `fill-glyphs-evenodd/skia` | 1.366e+04 | 1.242e+04 | 3 | 0.884× | 0.909× |
| raster | `fill-glyphs-nonzero/pdfc-raster` | `fill-glyphs-nonzero/skia` | 1.255e+04 | 9163 | 3 | 0.715× | 0.73× |
| reading | `render/Courier/PDFium/pdfc-render` | `render/Courier/PDFium/PDFium` | 5758 | 1568 | 3 | 0.275× | 0.272× |
| reading | `render/Helvetica/PDFium/pdfc-render` | `render/Helvetica/PDFium/PDFium` | 5453 | 1702 | 3 | 0.309× | 0.312× |
| reading | `render/Times-Roman/PDFium/pdfc-render` | `render/Times-Roman/PDFium/PDFium` | 5193 | 1458 | 3 | 0.28× | 0.281× |
| reading | `render/grid-900/pdfc-render` | `render/grid-900/pdfium` | 568.3 | 503.7 | 3 | 0.658× | 0.886× |
| reading | `walk/grid-900/pdfc-content` | `walk/grid-900/pdfium` | 120.4 | 125.5 | 3 | 0.481× | 1.04× |
| webp | `webp-anim-stream-decode-lossless/8x512/pdfc-webp` | `webp-anim-stream-decode-lossless/8x512/webp` | 3.086e+04 | 4.569e+04 | 3 | 1.23× | 1.48× |
| webp | `webp-anim-stream-decode-lossy/8x512/pdfc-webp` | `webp-anim-stream-decode-lossy/8x512/webp` | 1.9e+04 | 2.062e+04 | 3 | 0.655× | 1.09× |
| webp | `webp-decode-lossy/photo/pdfc-webp` | `webp-decode-lossy/photo/webp` | 1.011e+04 | 1.453e+04 | 3 | 0.466× | 1.44× |
| webp | `webp-decode-lossy/screen/pdfc-webp` | `webp-decode-lossy/screen/webp` | 1.659e+04 | 2.384e+04 | 3 | 0.663× | 1.44× |
| webp | `webp-encode-lossless/photo/pdfc-webp` | `webp-encode-lossless/photo/webp` | 6.733e+05 | 7.492e+05 | 3 | 1.13× | 1.11× |

## At least 1.5× (118)

| Group | pdf-common | Reference | Ours µs | Reference µs | Runs | Before | Speedup |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: |
| crypto | `aes256-cbc-decrypt-1MB/pdfc-crypto` | `aes256-cbc-decrypt-1MB/openssl` | 77.29 | 176.3 | 1 | 1.76× | 2.28× |
| editing | `delete-every-other/text-400p/pdfc-ops` | `delete-every-other/text-400p/qpdf` | 1025 | 4032 | 1 | – | 3.93× |
| editing | `encrypt-aes256/text-400p/pdfc-ops` | `encrypt-aes256/text-400p/qpdf` | 2970 | 2.619e+04 | 1 | – | 8.82× |
| editing | `extract-100/text-400p/pdfc-ops` | `extract-100/text-400p/qpdf` | 1018 | 3899 | 1 | – | 3.83× |
| editing | `split-singles/text-400p/pdfc-ops` | `split-singles/text-400p/qpdf` | 7719 | 1.562e+04 | 1 | – | 2.02× |
| encoding | `gbk-decode/chinese/pdfc-encoding` | `gbk-decode/chinese/encoding_rs` | 1131 | 1822 | 3 | 0.974× | 1.61× |
| encoding | `shift_jis-decode/japanese/pdfc-encoding` | `shift_jis-decode/japanese/encoding_rs` | 1127 | 5531 | 3 | 6.04× | 4.91× |
| encoding | `utf16be-decode/ascii/pdfc-encoding` | `utf16be-decode/ascii/encoding_rs` | 107.6 | 547.4 | 3 | 0.704× | 5.09× |
| encoding | `utf16be-decode/mixed/pdfc-encoding` | `utf16be-decode/mixed/encoding_rs` | 161.3 | 802.5 | 3 | 0.609× | 4.97× |
| encoding | `utf8-decode/mixed-malformed/pdfc-encoding` | `utf8-decode/mixed-malformed/encoding_rs` | 488.4 | 1822 | 3 | 0.975× | 3.73× |
| encoding | `utf8-decode/mixed/pdfc-encoding` | `utf8-decode/mixed/encoding_rs` | 43.23 | 78.81 | 3 | 0.0467× | 1.82× |
| encoding | `utf8-validate/mixed/pdfc-encoding` | `utf8-validate/mixed/encoding_rs` | 42.93 | 79.2 | 3 | 1× | 1.84× |
| encoding | `windows-1252-decode/latin/pdfc-encoding` | `windows-1252-decode/latin/encoding_rs` | 434.5 | 1583 | 3 | 0.668× | 3.64× |
| encoding | `windows-1252-encode/latin/pdfc-encoding` | `windows-1252-encode/latin/encoding_rs` | 352.1 | 1723 | 3 | 1.17× | 4.89× |
| engines | `ccitt/g3-2701x210/pdfc-ccitt` | `ccitt/g3-2701x210/fax` | 8.32 | 16.76 | 3 | 1.75× | 2.01× |
| engines | `ccitt/g4-2701x210/pdfc-ccitt` | `ccitt/g4-2701x210/fax` | 5.862 | 9.784 | 3 | 1.29× | 1.67× |
| engines | `icc-cmyk/lut16/pdfc-color` | `icc-cmyk/lut16/lcms2` | 73.53 | 170.4 | 3 | 2.29× | 2.32× |
| engines | `icc-cmyk/lut8/pdfc-color` | `icc-cmyk/lut8/lcms2` | 72.54 | 170.7 | 3 | 2.3× | 2.35× |
| engines | `icc-cmyk/mab/pdfc-color` | `icc-cmyk/mab/lcms2` | 62.18 | 170.7 | 3 | 2.68× | 2.74× |
| engines | `icc-lut/rgb-lut16/pdfc-color` | `icc-lut/rgb-lut16/lcms2` | 72.66 | 129.3 | 3 | 1.75× | 1.78× |
| engines | `icc-lut/rgb-mab/pdfc-color` | `icc-lut/rgb-mab/lcms2` | 72.45 | 124.6 | 3 | 1.73× | 1.72× |
| engines | `icc-rgb/v2/pdfc-color` | `icc-rgb/v2/lcms2` | 14.78 | 40.86 | 3 | 2.72× | 2.76× |
| engines | `icc-rgb/v4/pdfc-color` | `icc-rgb/v4/lcms2` | 14.1 | 39.28 | 3 | 2.7× | 2.79× |
| engines | `jbig2/mmr-overlap/pdfc-jbig2` | `jbig2/mmr-overlap/hayro-jbig2` | 44.74 | 390.4 | 3 | 8.07× | 8.73× |
| engines | `jbig2/mmr-single/pdfc-jbig2` | `jbig2/mmr-single/hayro-jbig2` | 12.9 | 57.45 | 3 | 4.46× | 4.45× |
| engines | `jpx/j2k-119x101/pdfc-jpx` | `jpx/j2k-119x101/hayro-jpeg2000` | 868.2 | 2591 | 3 | 2.5× | 2.98× |
| engines | `jpx/jp2-64x64/pdfc-jpx` | `jpx/jp2-64x64/hayro-jpeg2000` | 246.6 | 606.5 | 3 | 2.17× | 2.46× |
| engines | `jpx/rgb-53-128x128/pdfc-jpx` | `jpx/rgb-53-128x128/hayro-jpeg2000` | 3755 | 7592 | 3 | 1.64× | 2.02× |
| engines | `jpx/rgb-97-128x128/pdfc-jpx` | `jpx/rgb-97-128x128/hayro-jpeg2000` | 3710 | 6996 | 3 | 1.42× | 1.89× |
| engines | `lab/d50/pdfc-color` | `lab/d50/lcms2` | 43.5 | 111.6 | 3 | 2.54× | 2.57× |
| flate | `adler32/4MB/pdfc-flate` | `adler32/4MB/zlib` | 163 | 1543 | 1 | – | 9.47× |
| flate | `crc32/4MB/pdfc-flate` | `crc32/4MB/zlib` | 146.4 | 1058 | 1 | – | 7.23× |
| flate | `zlib-compress/content-stream-2MB/pdfc-flate/1` | `zlib-compress/content-stream-2MB/zlib/1` | 2880 | 1.04e+04 | 1 | – | 3.61× |
| flate | `zlib-compress/content-stream-2MB/pdfc-flate/6` | `zlib-compress/content-stream-2MB/zlib/6` | 2.142e+04 | 3.213e+04 | 1 | – | 1.5× |
| flate | `zlib-compress/content-stream-2MB/pdfc-flate/9` | `zlib-compress/content-stream-2MB/zlib/9` | 3.531e+04 | 1.773e+05 | 1 | – | 5.02× |
| flate | `zlib-compress/random-4MB/pdfc-flate/1` | `zlib-compress/random-4MB/zlib/1` | 8270 | 1.03e+05 | 1 | – | 12.4× |
| flate | `zlib-compress/random-4MB/pdfc-flate/6` | `zlib-compress/random-4MB/zlib/6` | 9960 | 1.047e+05 | 1 | – | 10.5× |
| flate | `zlib-compress/random-4MB/pdfc-flate/9` | `zlib-compress/random-4MB/zlib/9` | 1.014e+04 | 1.04e+05 | 1 | – | 10.3× |
| flate | `zlib-compress/text-4MB/pdfc-flate/1` | `zlib-compress/text-4MB/zlib/1` | 1.005e+04 | 3.919e+04 | 1 | – | 3.9× |
| flate | `zlib-compress/text-4MB/pdfc-flate/6` | `zlib-compress/text-4MB/zlib/6` | 1.005e+05 | 2.374e+05 | 1 | – | 2.36× |
| flate | `zlib-compress/text-4MB/pdfc-flate/9` | `zlib-compress/text-4MB/zlib/9` | 1.78e+05 | 5.553e+05 | 1 | – | 3.12× |
| flate | `zlib-decompress/content-stream-2MB/pdfc-flate` | `zlib-decompress/content-stream-2MB/zlib` | 1082 | 3366 | 1 | – | 3.11× |
| flate | `zlib-decompress/random-4MB/pdfc-flate` | `zlib-decompress/random-4MB/zlib` | 391.7 | 1996 | 1 | – | 5.1× |
| flate | `zlib-decompress/text-4MB/pdfc-flate` | `zlib-decompress/text-4MB/zlib` | 2746 | 1.101e+04 | 1 | – | 4.01× |
| font | `font-outlines/cff-inter/pdfc-font` | `font-outlines/cff-inter/freetype` | 1164 | 7540 | 3 | 6.51× | 6.48× |
| font | `font-outlines/truetype-dejavu/pdfc-font` | `font-outlines/truetype-dejavu/freetype` | 2220 | 4273 | 3 | 1.96× | 1.92× |
| font | `font-parse-cmap/cff-inter/pdfc-font` | `font-parse-cmap/cff-inter/freetype` | 227.4 | 2019 | 3 | 0.924× | 8.88× |
| font | `font-parse-cmap/truetype-dejavu/pdfc-font` | `font-parse-cmap/truetype-dejavu/freetype` | 222.6 | 1236 | 3 | 0.678× | 5.55× |
| font | `font-subset/cff-inter/pdfc-font` | `font-subset/cff-inter/hb-subset` | 166.4 | 1493 | 3 | 9.22× | 8.97× |
| font | `font-subset/truetype-dejavu/pdfc-font` | `font-subset/truetype-dejavu/hb-subset` | 45.08 | 633.9 | 3 | 15.1× | 14.1× |
| http | `http-concurrent/pdfc-http/64-connections` | `http-concurrent/hyper/64-connections` | 1509 | 8592 | 1 | – | 5.7× |
| http | `http-keepalive/pdfc-http/small-response` | `http-keepalive/hyper/small-response` | 38.14 | 4.4e+04 | 1 | – | 1.15e+03× |
| http | `http-parse/pdfc-http/browser-get-13-headers` | `http-parse/hyper/browser-get-13-headers` | 0.3734 | 1.321 | 1 | – | 3.54× |
| http | `http-static/pdfc-http/1mb-file` | `http-static/hyper/1mb-file` | 218.3 | 554.8 | 1 | – | 2.54× |
| jpeg | `jpeg-encode-letter-200dpi/pdfc-jpeg/85` | `jpeg-encode-letter-200dpi/libjpeg-turbo/85` | 2.21e+04 | 3.587e+04 | 3 | 1.17× | 1.62× |
| jpeg | `jpeg-encode-letter-200dpi/pdfc-jpeg/97` | `jpeg-encode-letter-200dpi/libjpeg-turbo/97` | 6.37e+04 | 1.075e+05 | 3 | 1.44× | 1.69× |
| jpeg | `jpeg-encode-progressive-letter-200dpi/pdfc-jpeg/65` | `jpeg-encode-progressive-letter-200dpi/libjpeg-turbo/65` | 2.066e+04 | 4.542e+04 | 3 | 0.428× | 2.2× |
| jpeg | `jpeg-encode-progressive-letter-200dpi/pdfc-jpeg/85` | `jpeg-encode-progressive-letter-200dpi/libjpeg-turbo/85` | 2.817e+04 | 6.515e+04 | 3 | 0.532× | 2.31× |
| jpeg_decode | `jpeg-decode-baseline-420/pdfc-jpeg` | `jpeg-decode-baseline-420/libjpeg-turbo` | 1.266e+04 | 2.535e+04 | 3 | 1.78× | 2× |
| jpeg_decode | `jpeg-decode-baseline-444/pdfc-jpeg` | `jpeg-decode-baseline-444/libjpeg-turbo` | 1.738e+04 | 3.438e+04 | 3 | 1.77× | 1.98× |
| jpeg_decode | `jpeg-decode-cmyk/pdfc-jpeg` | `jpeg-decode-cmyk/libjpeg-turbo` | 2.212e+04 | 4.69e+04 | 3 | 1.96× | 2.12× |
| jpeg_decode | `jpeg-decode-gray/pdfc-jpeg` | `jpeg-decode-gray/libjpeg-turbo` | 8076 | 1.471e+04 | 3 | 1.77× | 1.82× |
| jpeg_decode | `jpeg-decode-progressive-420/pdfc-jpeg` | `jpeg-decode-progressive-420/libjpeg-turbo` | 1.902e+04 | 3.967e+04 | 3 | 1.81× | 2.08× |
| jpeg_decode | `jpeg-decode-restart-420/pdfc-jpeg` | `jpeg-decode-restart-420/libjpeg-turbo` | 1.27e+04 | 2.606e+04 | 3 | 1.8× | 2.05× |
| jpeg_decode | `jpeg-decode-thumbnail-1-8/pdfc-jpeg` | `jpeg-decode-thumbnail-1-8/libjpeg-turbo` | 6032 | 1.109e+04 | 3 | 0.997× | 1.84× |
| ocr | `ocr-page-14px-sans-lexicon/pdfc-ocr` | `ocr-page-14px-sans-lexicon/tesseract` | 6.666e+05 | 1.797e+06 | 1 | 1.3× | 2.7× |
| ocr | `ocr-page-14px-sans-orientation-cw90/pdfc-ocr` | `ocr-page-14px-sans-orientation-cw90/tesseract` | 1.211e+06 | 2.588e+06 | 1 | 0.868× | 2.14× |
| ocr | `ocr-page-14px-sans/pdfc-ocr` | `ocr-page-14px-sans/tesseract` | 6.618e+05 | 1.738e+06 | 1 | 1.3× | 2.63× |
| ocr | `ocr-page-20px-serif-noisy-rotated/pdfc-ocr` | `ocr-page-20px-serif-noisy-rotated/tesseract` | 6.345e+05 | 1.629e+06 | 1 | 1.44× | 2.57× |
| ocr | `ocr-page-32px-mono/pdfc-ocr` | `ocr-page-32px-mono/tesseract` | 4.155e+05 | 1.351e+06 | 1 | 1.77× | 3.25× |
| pdf | `load/image-6MiB/pdfc-core` | `load/image-6MiB/qpdf` | 4.715 | 465.9 | 1 | 102× | 98.8× |
| pdf | `load/text-40p-objstm/pdfc-core` | `load/text-40p-objstm/qpdf` | 55.5 | 115.8 | 1 | 1.94× | 2.09× |
| pdf | `merge-2x/image-6MiB/pdfc-ops` | `merge-2x/image-6MiB/qpdf` | 987.8 | 5.261e+05 | 1 | 540× | 533× |
| pdf | `merge-2x/text-400p/pdfc-ops` | `merge-2x/text-400p/qpdf` | 3393 | 1.186e+04 | 1 | 3.07× | 3.5× |
| pdf | `merge-2x/text-40p-objstm/pdfc-ops` | `merge-2x/text-40p-objstm/qpdf` | 413.6 | 1246 | 1 | 2.85× | 3.01× |
| pdf | `merge-2x/text-40p/pdfc-ops` | `merge-2x/text-40p/qpdf` | 369.4 | 1285 | 1 | 3.2× | 3.48× |
| pdf | `rotate-90/image-6MiB/pdfc-ops` | `rotate-90/image-6MiB/qpdf` | 517.2 | 2.605e+05 | 1 | 498× | 504× |
| pdf | `rotate-90/text-400p/pdfc-ops` | `rotate-90/text-400p/qpdf` | 1036 | 4234 | 1 | 3.46× | 4.09× |
| pdf | `rotate-90/text-40p-objstm/pdfc-ops` | `rotate-90/text-40p-objstm/qpdf` | 124.5 | 545.8 | 1 | 4.18× | 4.39× |
| pdf | `rotate-90/text-40p/pdfc-ops` | `rotate-90/text-40p/qpdf` | 106.4 | 461.1 | 1 | 4.11× | 4.33× |
| pdf | `size-analysis/image-6MiB/pdfc-ops` | `size-analysis/image-6MiB/qpdf` | 5.037 | 503.5 | 1 | 99.5× | 100× |
| pdf | `size-analysis/text-400p/pdfc-ops` | `size-analysis/text-400p/qpdf` | 465.3 | 3487 | 1 | 5.28× | 7.49× |
| pdf | `size-analysis/text-40p-objstm/pdfc-ops` | `size-analysis/text-40p-objstm/qpdf` | 61.96 | 330.2 | 1 | 5.08× | 5.33× |
| pdf | `size-analysis/text-40p/pdfc-ops` | `size-analysis/text-40p/qpdf` | 47.93 | 350.5 | 1 | 6.77× | 7.31× |
| png | `apng-encode/rgba8-8x512/default/pdfc-png` | `apng-encode/rgba8-8x512/default/png` | 1.826e+04 | 1.614e+05 | 3 | 8.45× | 8.84× |
| png | `apng-encode/rgba8-8x512/fast/pdfc-png` | `apng-encode/rgba8-8x512/fast/png` | 1.007e+04 | 1.89e+04 | 3 | 1.83× | 1.88× |
| png | `png-decode/gray16-photo/pdfc-png` | `png-decode/gray16-photo/png` | 1.822e+04 | 3.023e+04 | 3 | 1.23× | 1.66× |
| png | `png-decode/palette8-screenshot/pdfc-png` | `png-decode/palette8-screenshot/png` | 2620 | 4377 | 3 | 1.63× | 1.67× |
| png | `png-decode/rgb8-photo/pdfc-png` | `png-decode/rgb8-photo/png` | 3.753e+04 | 6.06e+04 | 3 | 1.33× | 1.61× |
| png | `png-decode/rgb8-screenshot/pdfc-png` | `png-decode/rgb8-screenshot/png` | 3488 | 5755 | 3 | 1.57× | 1.65× |
| png | `png-decode/rgba8-photo/pdfc-png` | `png-decode/rgba8-photo/png` | 3.467e+04 | 5.669e+04 | 3 | 1.35× | 1.64× |
| png | `png-decode/rgba8-screenshot/pdfc-png` | `png-decode/rgba8-screenshot/png` | 3711 | 6708 | 3 | 1.48× | 1.81× |
| png | `png-encode/rgb8-photo/default/pdfc-png` | `png-encode/rgb8-photo/default/png` | 2.595e+04 | 2.224e+05 | 3 | 8.37× | 8.57× |
| png | `png-encode/rgb8-photo/fast/pdfc-png` | `png-encode/rgb8-photo/fast/png` | 1.566e+04 | 2.82e+04 | 3 | 1.86× | 1.8× |
| png | `png-encode/rgb8-screenshot/default/pdfc-png` | `png-encode/rgb8-screenshot/default/png` | 3.653e+04 | 5.577e+04 | 3 | 1.63× | 1.53× |
| png | `png-encode/rgb8-screenshot/fast/pdfc-png` | `png-encode/rgb8-screenshot/fast/png` | 7910 | 1.465e+04 | 3 | 1.83× | 1.85× |
| raster | `blend-luminosity-2000/pdfc-raster` | `blend-luminosity-2000/skia` | 1.089e+04 | 3.288e+04 | 3 | 1.09× | 3.02× |
| raster | `blend-multiply-2000/pdfc-raster` | `blend-multiply-2000/skia` | 2392 | 6228 | 3 | 0.518× | 2.6× |
| raster | `blend-normal-2000/pdfc-raster` | `blend-normal-2000/skia` | 1300 | 5717 | 3 | 0.522× | 4.4× |
| raster | `blend-overlay-2000/pdfc-raster` | `blend-overlay-2000/skia` | 4051 | 9057 | 3 | 0.659× | 2.24× |
| raster | `blend-softlight-2000/pdfc-raster` | `blend-softlight-2000/skia` | 1.306e+04 | 3.086e+04 | 3 | 0.967× | 2.36× |
| raster | `image-rotated-bilinear-1000/pdfc-raster` | `image-rotated-bilinear-1000/skia` | 1765 | 7039 | 3 | 1.23× | 3.99× |
| raster | `linear-gradient-1000/pdfc-raster` | `linear-gradient-1000/skia` | 3076 | 5369 | 3 | 1.55× | 1.75× |
| raster | `many-small-rects/pdfc-raster` | `many-small-rects/skia` | 3463 | 1.026e+04 | 3 | 2.73× | 2.96× |
| raster | `stroke-round-dashed/pdfc-raster` | `stroke-round-dashed/skia` | 231.4 | 3524 | 3 | 15.3× | 15.2× |
| reading | `extract/45-lines/pdfc-text` | `extract/45-lines/pdfium` | 19.71 | 707.8 | 3 | 35× | 35.9× |
| sanitize | `sanitize-article-100k/pdfc-sanitize` | `sanitize-article-100k/ammonia` | 1145 | 2592 | 1 | – | 2.26× |
| sanitize | `sanitize-article-1m/pdfc-sanitize` | `sanitize-article-1m/ammonia` | 1.145e+04 | 2.731e+04 | 1 | – | 2.39× |
| sanitize | `sanitize-hostile-200k/pdfc-sanitize` | `sanitize-hostile-200k/ammonia` | 3366 | 7898 | 1 | – | 2.35× |
| webp | `webp-anim-encode-lossless/8x512/pdfc-webp` | `webp-anim-encode-lossless/8x512/webp` | 3.729e+05 | 9.769e+05 | 3 | 2.68× | 2.62× |
| webp | `webp-anim-encode-lossy-q75/8x512/pdfc-webp` | `webp-anim-encode-lossy-q75/8x512/webp` | 1.074e+05 | 2.187e+05 | 3 | 1.49× | 2.04× |
| webp | `webp-decode-lossless/photo/pdfc-webp` | `webp-decode-lossless/photo/webp` | 2.748e+04 | 4.945e+04 | 3 | 1.21× | 1.8× |
| webp | `webp-decode-lossless/screen/pdfc-webp` | `webp-decode-lossless/screen/webp` | 6135 | 1.113e+04 | 3 | 0.674× | 1.81× |
| webp | `webp-encode-lossless/screen/pdfc-webp` | `webp-encode-lossless/screen/webp` | 3.588e+05 | 7.164e+05 | 3 | 1.97× | 2× |
| webp | `webp-encode-lossy-q75/photo/pdfc-webp` | `webp-encode-lossy-q75/photo/webp` | 8.838e+04 | 1.89e+05 | 3 | 1.47× | 2.14× |
| webp | `webp-encode-lossy-q75/screen/pdfc-webp` | `webp-encode-lossy-q75/screen/webp` | 1.074e+05 | 1.861e+05 | 3 | 1.32× | 1.73× |
| zip | `zip-read-all/pdfc-zip` | `zip-read-all/zip` | 3021 | 6315 | 1 | – | 2.09× |
| zip | `zip-write-level6/pdfc-zip` | `zip-write-level6/zip` | 1.039e+05 | 1.867e+05 | 1 | – | 1.8× |

## Notes and reasons

Read these before quoting a row. **Parked** rows are under 1.5× for a measured reason and aren't being worked on until something changes.

- `hash-4MB/md5/pdfc-crypto` (1.16×): **Parked:** A 4 MB message is one long chain where each step waits for the one before. OpenSSL already runs close to the fastest that chain can go on this chip, so about 1.1x is the ceiling. Beating it by 1.5x needs hashing several messages at once, which is a new API.
- `hash-4MB/sha256/pdfc-crypto` (1.02×): **Parked:** Both sides use the chip's SHA instructions, and ours is within 5-10% of a loop that does nothing but those instructions. The ceiling is about 1.05-1.15x for one message.
- `hash-4MB/sha512/pdfc-crypto` (0.828×): **Parked:** A bare loop of only SHA-512's 80 rounds, with nothing else, is already about as slow as OpenSSL's whole hash, so even a perfect version tops out near 1.1x. Ours is still 15-20% behind OpenSSL on this chip.
- `utf8-decode/ascii/pdfc-encoding` (1.41×): **Note:** The benchmark's input buffer starts 16 bytes past a cache line, which slows encoding_rs (its checker doesn't align its reads) but not us. On aligned input this row is about 1.41-1.46x, which is close to what one core can do. **Parked:** 1.35-1.41x in the official runs; close to what one core can do, see the note.
- `utf8-decode/mixed/pdfc-encoding` (1.82×): **Note:** Uses AVX-512. One of the three runs gave only 1.06x: our times in that run were split between about 42 µs and 81 µs, so this row is unstable and the cause isn't known yet. On chips with only AVX2 it is about level with encoding_rs (0.99x).
- `utf8-validate/ascii/pdfc-encoding` (1.39×): **Note:** The benchmark's input buffer starts 16 bytes past a cache line, which slows encoding_rs (its checker doesn't align its reads) but not us. On aligned input this row is about 1.41-1.46x, which is close to what one core can do. **Parked:** 1.34-1.39x in the official runs; close to what one core can do, see the note.
- `jbig2/arith-generic/pdfc-jbig2` (1.14×): **Parked:** The per-pixel decode needs more live values than x86 has registers, so about a third of the loop's instructions touch the stack (87 instructions per pixel vs hayro's 68). Four rewrites were tried and none helped.
- `jbig2/symbol-text/pdfc-jbig2` (1.07×): **Parked:** Same per-pixel decode as the generic row. Four rewrites were tried and none helped.
- `shape/arabic/pdfc-shape` (1.46×): **Parked:** Each call takes well under a microsecond, so runs swing: 1.46-1.52x across three runs.
- `shape/bidi/pdfc-shape` (1.4×): **Parked:** Close to the goal and noisy from run to run; no further change was found that clearly helped.
- `shape/latin/pdfc-shape` (1.01×): **Parked:** The remaining cost is spread over many small steps, none over about 15%. Reaching 1.5x needs roughly 40% fewer instructions per call, for example decoded mark and anchor arrays and a combined fast path for short runs.
- `shape/marks-arabic/pdfc-shape` (0.984×): **Parked:** Same as shape/latin: no single hot spot is left.
- `shape/marks-latin/pdfc-shape` (0.943×): **Parked:** Same as shape/latin: no single hot spot is left.
- `font-layout/cff-inter/pdfc-font` (1.44×): **Parked:** 1.42-1.44x in the official runs (about 1.5x in the interleaved harness). Most of what's left is pair kerning and chained-context rules.
- `font-layout/truetype-dejavu/pdfc-font` (1.22×): **Parked:** What's left is pair kerning (about 13M instructions), one chained-context rule (6.7M) and character mapping (4M). HarfRust, the Rust port of HarfBuzz, is about as fast as we are here.
- `http-keepalive/pdfc-http/small-response` (1.15e+03×): **Note:** hyper took about 44 ms per request in this Linux run (it was about 51 µs on the Mac), which points to a networking delay on this machine rather than hyper's own speed. The cause wasn't confirmed, so don't quote this ratio.
- `jpeg-encode-letter-200dpi/pdfc-jpeg/65` (1.37×): **Parked:** Close to the line: 1.29-1.37x in the official runs, although the interleaved harness used while building it measured about 1.6x. Not yet settled which is closer to the truth.
- `jpeg-decode-baseline-420/pdfc-jpeg` (2×): **Note:** pdf-common decodes large images on several cores by default; libjpeg-turbo uses one. On one core it is 0.81-1.11x.
- `jpeg-decode-progressive-420/pdfc-jpeg` (2.08×): **Note:** Decodes different parts of a progressive file on several cores; libjpeg-turbo uses one.
- `ocr-page-14px-sans/pdfc-ocr` (2.63×): **Note:** The fast path uses AVX-512 VNNI. On chips with only AVX2 the gain is smaller; on Apple Silicon these rows still need NEON kernels.
- `load/image-6MiB/pdfc-core` (98.8×): **Note:** This file is mostly one large image. The gap is far bigger than on text files, so it probably reflects how much work each library does with that image rather than raw speed. It wasn't investigated, so don't quote this ratio on its own.
- `load/text-400p/pdfc-core` (0.631×): **Parked:** Same reason as the 40-page row: qpdf opens lazily, pdf-common parses everything at once. Needs an API change to fix.
- `load/text-40p/pdfc-core` (0.83×): **Parked:** qpdf only reads the file's index when it opens a PDF and parses each object later, when it's first used. pdf-common builds every object up front. Allocating memory for those objects alone uses most of the time budget, so reaching 1.5x needs a lazy document or names that borrow from the file, which changes the public API.
- `merge-2x/image-6MiB/pdfc-ops` (533×): **Note:** This file is mostly one large image. The gap is far bigger than on text files, so it probably reflects how much work each library does with that image rather than raw speed. It wasn't investigated, so don't quote this ratio on its own.
- `rotate-90/image-6MiB/pdfc-ops` (504×): **Note:** This file is mostly one large image. The gap is far bigger than on text files, so it probably reflects how much work each library does with that image rather than raw speed. It wasn't investigated, so don't quote this ratio on its own.
- `size-analysis/image-6MiB/pdfc-ops` (100×): **Note:** This file is mostly one large image. The gap is far bigger than on text files, so it probably reflects how much work each library does with that image rather than raw speed. It wasn't investigated, so don't quote this ratio on its own.
- `png-decode/rgb8-photo-interlaced/pdfc-png` (1.49×): **Parked:** Right at the line: 1.49x median over three runs (1.50-1.52x in others). About 80% of the time is decompressing a stream that is almost half literals; going clearly past 1.5x needs a new design for literal runs.
- `clip-then-fill/pdfc-raster` (0.873×): **Parked:** Same path-filling code as the glyph rows; faster code would change output bytes.
- `fill-glyphs-evenodd/pdfc-raster` (0.909×): **Parked:** Same as fill-glyphs-nonzero: exact overlap coverage; faster code would change output bytes.
- `fill-glyphs-nonzero/pdfc-raster` (0.73×): **Parked:** pdf-common computes exact coverage where a glyph's outlines overlap inside a pixel; Skia doesn't. Any real speedup here changes some output bytes, which this work wasn't allowed to do. It needs a decision to accept slightly different pixels.
- `render/Courier/PDFium/pdfc-render` (0.272×): **Note:** Fonts: Liberation Mono stands in for Courier New on Linux, for both engines. **Parked:** Same as the Helvetica page: glyph rasterization dominates.
- `render/Helvetica/PDFium/pdfc-render` (0.312×): **Note:** Fonts: Liberation Sans stands in for Arial on Linux, for both engines. PDFium runs through pypdfium2 in a separate process that times itself. **Parked:** About 60% of the time is rasterizing glyphs in pdfc-raster. Keeping output identical forces about 428 glyph rasterizations per page. A glyph cache kept between pages would help (estimated 0.3x to 0.5x) but adds process-wide state and needs a maintainer decision.
- `render/Times-Roman/PDFium/pdfc-render` (0.281×): **Note:** Fonts: Liberation Serif stands in for Times New Roman on Linux, for both engines. **Parked:** Same as the Helvetica page: glyph rasterization dominates.
- `render/grid-900/pdfc-render` (0.886×): **Parked:** About half of what's left is in pdfc-raster: setting up a blank 2 MB canvas and filling 900 rectangles.
- `walk/grid-900/pdfc-content` (1.04×): **Parked:** Decompressing the page is about a fifth of the work and reading the instructions about half. The next step would be an AVX2 tokenizer, the first unsafe code in pdfc-content, so it was left for a decision. PDFium's number here excludes parsing, which it does when the page loads, before the timer starts.
- `webp-anim-stream-decode-lossless/8x512/pdfc-webp` (1.48×): **Parked:** 1.39-1.48x across runs; each 512x512 frame is too small for the second thread.
- `webp-anim-stream-decode-lossy/8x512/pdfc-webp` (1.09×): **Parked:** Each 512x512 frame is too small for the second thread, and token reading is the bottleneck.
- `webp-decode-lossless/photo/pdfc-webp` (1.8×): **Note:** Uses two threads for frames of half a megapixel or more; libwebp's simple API uses one.
- `webp-decode-lossless/screen/pdfc-webp` (1.81×): **Note:** Uses two threads for frames of half a megapixel or more; libwebp's simple API uses one.
- `webp-decode-lossy/photo/pdfc-webp` (1.44×): **Note:** Uses two threads for frames of half a megapixel or more; libwebp's simple API uses one. **Parked:** 1.43-1.44x even with the second thread. On one thread it is about level with libwebp; the token reader is the bottleneck.
- `webp-decode-lossy/screen/pdfc-webp` (1.44×): **Note:** Uses two threads for frames of half a megapixel or more; libwebp's simple API uses one. **Parked:** Reading the compressed tokens is one long chain of dependent decisions and is now the bottleneck; our token reader costs about the same as libwebp's.
- `webp-encode-lossless/photo/pdfc-webp` (1.11×): **Parked:** The lossless encoder wasn't worked on in this round.

## Not measured on this machine

- pdf-lib, pptxgenjs, Ghostscript and LibreOffice rows (creation, editing n-up and stamp, pptx, Office): those reference tools weren't installed for this run. They measured 15× to 41,590× on the Mac.
- Indic shaping rows (Bengali, Devanagari, Gujarati, Gurmukhi): they use macOS system fonts.
- PyMuPDF and pdf.js context rows in the reading group.
- Font pages use Liberation Sans, Serif and Mono in place of Arial, Times New Roman and Courier New, for both engines.
- Fonts for the font and engines groups are the Ubuntu packages (DejaVu Sans 2.37, Inter 4.0); the pinned files named in engines.md weren't available.
