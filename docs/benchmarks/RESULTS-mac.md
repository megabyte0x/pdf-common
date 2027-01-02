# Results on Apple M2 Pro (6 performance and 4 efficiency cores), 32 GB RAM, macOS 27.3, arm64, on battery

Measured on 2027-01-02 at commit `cfe394c`, Rust 1.100.1, built with `--features industry-refs`.
Speedup is the reference's median time divided by ours. **Runs** is how many full runs the time is the median of.
**December 2026** is the same race on the same machine with the code of `8e442f6`, measured on 2026-12-15, mostly in one run.

## Below 1.5× (41)

| Group | pdf-common | Reference | Ours µs | Reference µs | Runs | December 2026 | Speedup |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: |
| accessibility | `ua-create/report-1p/pdfc-build` | `ua-create/report-1p/krilla` | 430.6 | 571.5 | 3 | – | 1.33× |
| crypto | `hash-4MB/md5/pdfc-crypto` | `hash-4MB/md5/openssl` | 5475 | 5446 | 3 | 0.929× | 0.995× |
| crypto | `hash-4MB/sha1/pdfc-crypto` | `hash-4MB/sha1/openssl` | 9618 | 1788 | 3 | – | 0.186× |
| crypto | `hash-4MB/sha256/pdfc-crypto` | `hash-4MB/sha256/openssl` | 1609 | 1582 | 3 | 0.897× | 0.983× |
| crypto | `hash-4MB/sha3-256/pdfc-crypto` | `hash-4MB/sha3-256/openssl` | 6497 | 4293 | 3 | – | 0.661× |
| crypto | `hash-4MB/sha512/pdfc-crypto` | `hash-4MB/sha512/openssl` | 2714 | 2723 | 3 | 1.01× | 1× |
| crypto | `signature-verify/ecdsa-p256/pdfc-crypto` | `signature-verify/ecdsa-p256/openssl` | 62.26 | 56.85 | 3 | – | 0.913× |
| crypto | `signature-verify/ed448/pdfc-crypto` | `signature-verify/ed448/openssl` | 100.5 | 148.8 | 3 | – | 1.48× |
| crypto | `signature-verify/rsa2048-pkcs1/pdfc-crypto` | `signature-verify/rsa2048-pkcs1/openssl` | 33.46 | 14.69 | 3 | – | 0.439× |
| crypto | `signature-verify/rsa2048-pss/pdfc-crypto` | `signature-verify/rsa2048-pss/openssl` | 34.36 | 16.65 | 3 | – | 0.485× |
| encoding | `text-string-decode/utf16be/pdfc-encoding` | `text-string-decode/utf16be/encoding_rs` | 281.7 | 279.3 | 3 | – | 0.992× |
| encoding | `text-string-decode/utf8/pdfc-encoding` | `text-string-decode/utf8/encoding_rs` | 275.1 | 160.2 | 3 | – | 0.582× |
| engines | `jbig2/arith-generic/pdfc-jbig2` | `jbig2/arith-generic/hayro-jbig2` | 112.5 | 137.4 | 3 | 0.199× | 1.22× |
| engines | `jbig2/symbol-text/pdfc-jbig2` | `jbig2/symbol-text/hayro-jbig2` | 49.66 | 60.02 | 3 | 0.387× | 1.21× |
| engines | `shape/devanagari/pdfc-shape` | `shape/devanagari/harfbuzz` | 4.018 | 5.988 | 3 | 0.971× | 1.49× |
| engines | `shape/gujarati/pdfc-shape` | `shape/gujarati/harfbuzz` | 1.7 | 2.51 | 3 | 0.971× | 1.48× |
| engines | `shape/gurmukhi/pdfc-shape` | `shape/gurmukhi/harfbuzz` | 0.6057 | 0.8058 | 3 | 0.731× | 1.33× |
| engines | `shape/latin/pdfc-shape` | `shape/latin/harfbuzz` | 0.9239 | 1.154 | 3 | 0.56× | 1.25× |
| engines | `shape/marks-arabic/pdfc-shape` | `shape/marks-arabic/harfbuzz` | 2.353 | 2.908 | 3 | 0.845× | 1.24× |
| engines | `shape/marks-latin/pdfc-shape` | `shape/marks-latin/harfbuzz` | 1.683 | 1.961 | 3 | 0.817× | 1.17× |
| ocr | `ocr-page-14px-sans-lexicon/pdfc-ocr` | `ocr-page-14px-sans-lexicon/tesseract` | 2.813e+06 | 9.6e+05 | 3 | 0.488× | 0.341× |
| ocr | `ocr-page-14px-sans-orientation-cw90/pdfc-ocr` | `ocr-page-14px-sans-orientation-cw90/tesseract` | 4.538e+06 | 1.306e+06 | 3 | 0.295× | 0.288× |
| ocr | `ocr-page-14px-sans/pdfc-ocr` | `ocr-page-14px-sans/tesseract` | 2.796e+06 | 9.512e+05 | 3 | 0.488× | 0.34× |
| pdf | `load-encrypted/aes128-text-400p/pdfc-core` | `load-encrypted/aes128-text-400p/qpdf` | 347.5 | 365.1 | 3 | – | 1.05× |
| pdf | `load-encrypted/rc4-128-text-400p/pdfc-core` | `load-encrypted/rc4-128-text-400p/qpdf` | 396.5 | 363.2 | 3 | – | 0.916× |
| pdf | `load/text-400p/pdfc-core` | `load/text-400p/qpdf` | 211.8 | 155.3 | 3 | 0.446× | 0.733× |
| pdf | `load/text-40p/pdfc-core` | `load/text-40p/qpdf` | 21.04 | 18.86 | 3 | 0.72× | 0.896× |
| raster | `blend-luminosity-2000/pdfc-raster` | `blend-luminosity-2000/skia` | 1.162e+04 | 1.519e+04 | 3 | 1.01× | 1.31× |
| raster | `blend-multiply-2000/pdfc-raster` | `blend-multiply-2000/skia` | 1712 | 2399 | 3 | 0.481× | 1.4× |
| raster | `blend-normal-2000/pdfc-raster` | `blend-normal-2000/skia` | 929.4 | 1188 | 3 | 0.148× | 1.28× |
| raster | `blend-overlay-2000/pdfc-raster` | `blend-overlay-2000/skia` | 2915 | 3942 | 3 | 0.58× | 1.35× |
| raster | `blend-softlight-2000/pdfc-raster` | `blend-softlight-2000/skia` | 1.225e+04 | 1.377e+04 | 3 | 0.866× | 1.12× |
| raster | `clip-then-fill/pdfc-raster` | `clip-then-fill/skia` | 1921 | 1432 | 3 | 0.583× | 0.745× |
| raster | `fill-glyphs-evenodd/pdfc-raster` | `fill-glyphs-evenodd/skia` | 7768 | 6245 | 3 | 0.783× | 0.804× |
| raster | `fill-glyphs-nonzero/pdfc-raster` | `fill-glyphs-nonzero/skia` | 7944 | 5094 | 3 | 0.317× | 0.641× |
| raster | `image-rotated-bilinear-1000/pdfc-raster` | `image-rotated-bilinear-1000/skia` | 2206 | 2692 | 3 | 0.784× | 1.22× |
| raster | `many-small-rects/pdfc-raster` | `many-small-rects/skia` | 2002 | 2099 | 3 | 0.926× | 1.05× |
| reading | `render/grid-900/pdfc-render` | `render/grid-900/pdfium` | 326.8 | 242.6 | 3 | 0.55× | 0.742× |
| reading | `walk/grid-900/pdfc-content` | `walk/grid-900/pdfium` | 79.77 | 84.4 | 3 | 0.545× | 1.06× |
| webp | `webp-decode-lossless/screen/pdfc-webp` | `webp-decode-lossless/screen/webp` | 8380 | 9141 | 3 | 0.697× | 1.09× |
| webp | `webp-decode-lossy/photo/pdfc-webp` | `webp-decode-lossy/photo/webp` | 5733 | 8373 | 3 | 0.444× | 1.46× |

## At least 1.5× (128)

| Group | pdf-common | Reference | Ours µs | Reference µs | Runs | December 2026 | Speedup |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: |
| accessibility | `ua-create/report-200p/pdfc-build` | `ua-create/report-200p/krilla` | 2.288e+04 | 4.58e+04 | 3 | – | 2× |
| accessibility | `ua-create/report-20p/pdfc-build` | `ua-create/report-20p/krilla` | 2797 | 5343 | 3 | – | 1.91× |
| creation | `compress/at-dpi/pdfc-compress` | `compress/at-dpi/gs` | 2971 | 4.624e+04 | 3 | 14.2× | 15.6× |
| creation | `compress/downsample/pdfc-compress` | `compress/downsample/gs` | 3544 | 7.726e+04 | 3 | 42.1× | 21.8× |
| creation | `compress/lossless/pdfc-compress` | `compress/lossless/lopdf` | 3.593e+04 | 6.943e+04 | 3 | 1.91× | 1.93× |
| creation | `office/docx/pdfc-office` | `office/docx/LibreOffice` | 30.18 | 2.209e+06 | 3 | 4.16e+04× | 7.32e+04× |
| creation | `office/pptx/pdfc-office` | `office/pptx/LibreOffice` | 4751 | 1.17e+06 | 3 | 210× | 246× |
| creation | `office/xlsx/pdfc-office` | `office/xlsx/LibreOffice` | 73.92 | 6.436e+05 | 3 | 7.88e+03× | 8.71e+03× |
| crypto | `aes256-cbc-decrypt-1MB/pdfc-crypto` | `aes256-cbc-decrypt-1MB/openssl` | 87.73 | 146.5 | 3 | 1.49× | 1.67× |
| crypto | `signature-verify/ecdsa-p384/pdfc-crypto` | `signature-verify/ecdsa-p384/openssl` | 191.3 | 294.1 | 3 | – | 1.54× |
| crypto | `signature-verify/ed25519/pdfc-crypto` | `signature-verify/ed25519/openssl` | 28.78 | 80.18 | 3 | – | 2.79× |
| editing | `delete-every-other/text-400p/pdfc-ops` | `delete-every-other/text-400p/qpdf` | 541 | 2493 | 3 | 3.07× | 4.61× |
| editing | `encrypt-aes256/text-400p/pdfc-ops` | `encrypt-aes256/text-400p/qpdf` | 1412 | 1.755e+04 | 3 | 10.7× | 12.4× |
| editing | `extract-100/text-400p/pdfc-ops` | `extract-100/text-400p/qpdf` | 445.1 | 2056 | 3 | 3.2× | 4.62× |
| editing | `overlay-pages/text-400p/pdfc-ops` | `overlay-pages/text-400p/qpdf` | 2974 | 3.864e+04 | 3 | – | 13× |
| editing | `split-ranges-4x100/text-400p/pdfc-ops` | `split-ranges-4x100/text-400p/qpdf` | 982.5 | 8107 | 3 | – | 8.25× |
| editing | `split-singles/text-400p/pdfc-ops` | `split-singles/text-400p/qpdf` | 5081 | 8648 | 3 | 1.52× | 1.7× |
| encoding | `gbk-decode/chinese/pdfc-encoding` | `gbk-decode/chinese/encoding_rs` | 703.8 | 1250 | 3 | 1.77× | 1.78× |
| encoding | `password-prepare/ascii/pdfc-encoding` | `password-prepare/ascii/stringprep` | 40.1 | 83.55 | 3 | – | 2.08× |
| encoding | `password-prepare/latin/pdfc-encoding` | `password-prepare/latin/stringprep` | 39.58 | 363.6 | 3 | – | 9.19× |
| encoding | `shift_jis-decode/japanese/pdfc-encoding` | `shift_jis-decode/japanese/encoding_rs` | 723.1 | 3438 | 3 | 4.75× | 4.75× |
| encoding | `text-string-decode/pdfdoc/pdfc-encoding` | `text-string-decode/pdfdoc/encoding_rs` | 168.8 | 281.9 | 3 | – | 1.67× |
| encoding | `utf16be-decode/ascii/pdfc-encoding` | `utf16be-decode/ascii/encoding_rs` | 92.12 | 522.8 | 3 | 5.66× | 5.68× |
| encoding | `utf16be-decode/mixed/pdfc-encoding` | `utf16be-decode/mixed/encoding_rs` | 149 | 499.8 | 3 | 3.26× | 3.36× |
| encoding | `utf8-decode/ascii/pdfc-encoding` | `utf8-decode/ascii/encoding_rs` | 4.227 | 11.41 | 3 | 2.79× | 2.7× |
| encoding | `utf8-decode/mixed-malformed/pdfc-encoding` | `utf8-decode/mixed-malformed/encoding_rs` | 452.6 | 1146 | 3 | 2.54× | 2.53× |
| encoding | `utf8-decode/mixed/pdfc-encoding` | `utf8-decode/mixed/encoding_rs` | 21.67 | 87.5 | 3 | 4.11× | 4.04× |
| encoding | `utf8-validate/ascii/pdfc-encoding` | `utf8-validate/ascii/encoding_rs` | 4.209 | 11.42 | 3 | 2.77× | 2.71× |
| encoding | `utf8-validate/mixed/pdfc-encoding` | `utf8-validate/mixed/encoding_rs` | 21.61 | 87.67 | 3 | 3.89× | 4.06× |
| encoding | `windows-1252-decode/latin/pdfc-encoding` | `windows-1252-decode/latin/encoding_rs` | 277.9 | 869.4 | 3 | 3.07× | 3.13× |
| encoding | `windows-1252-encode/latin/pdfc-encoding` | `windows-1252-encode/latin/encoding_rs` | 454.5 | 900.7 | 3 | 1.96× | 1.98× |
| engines | `ccitt/g3-2701x210/pdfc-ccitt` | `ccitt/g3-2701x210/fax` | 6.602 | 14.14 | 3 | 1.72× | 2.14× |
| engines | `ccitt/g4-2701x210/pdfc-ccitt` | `ccitt/g4-2701x210/fax` | 5.114 | 9.524 | 3 | 1.49× | 1.86× |
| engines | `icc-cmyk/lut16/pdfc-color` | `icc-cmyk/lut16/lcms2` | 23.29 | 116.3 | 3 | 5.34× | 4.99× |
| engines | `icc-cmyk/lut8/pdfc-color` | `icc-cmyk/lut8/lcms2` | 21 | 104.4 | 3 | 5.21× | 4.97× |
| engines | `icc-cmyk/mab/pdfc-color` | `icc-cmyk/mab/lcms2` | 18.12 | 117 | 3 | 6.55× | 6.46× |
| engines | `icc-lut/rgb-lut16/pdfc-color` | `icc-lut/rgb-lut16/lcms2` | 23.14 | 72.36 | 3 | 3.34× | 3.13× |
| engines | `icc-lut/rgb-mab/pdfc-color` | `icc-lut/rgb-mab/lcms2` | 23.01 | 69.81 | 3 | 3.23× | 3.03× |
| engines | `icc-rgb/v2/pdfc-color` | `icc-rgb/v2/lcms2` | 8.339 | 26.46 | 3 | 1.82× | 3.17× |
| engines | `icc-rgb/v4/pdfc-color` | `icc-rgb/v4/lcms2` | 8.261 | 26.35 | 3 | 3.16× | 3.19× |
| engines | `jbig2/mmr-overlap/pdfc-jbig2` | `jbig2/mmr-overlap/hayro-jbig2` | 29.49 | 347 | 3 | 11.6× | 11.8× |
| engines | `jbig2/mmr-single/pdfc-jbig2` | `jbig2/mmr-single/hayro-jbig2` | 9.162 | 73.71 | 3 | 7.3× | 8.05× |
| engines | `jpx/j2k-119x101/pdfc-jpx` | `jpx/j2k-119x101/hayro-jpeg2000` | 568.5 | 1446 | 3 | 1.9× | 2.54× |
| engines | `jpx/jp2-64x64/pdfc-jpx` | `jpx/jp2-64x64/hayro-jpeg2000` | 182.7 | 378.3 | 3 | 1.68× | 2.07× |
| engines | `jpx/rgb-53-128x128/pdfc-jpx` | `jpx/rgb-53-128x128/hayro-jpeg2000` | 2342 | 4417 | 3 | 2.91× | 1.89× |
| engines | `jpx/rgb-97-128x128/pdfc-jpx` | `jpx/rgb-97-128x128/hayro-jpeg2000` | 2550 | 4569 | 3 | 1.35× | 1.79× |
| engines | `lab/d50/pdfc-color` | `lab/d50/lcms2` | 9.808 | 53.02 | 3 | 5.93× | 5.41× |
| engines | `shape/arabic/pdfc-shape` | `shape/arabic/harfbuzz` | 0.3094 | 0.5921 | 3 | 0.397× | 1.91× |
| engines | `shape/bengali/pdfc-shape` | `shape/bengali/harfbuzz` | 4.359 | 7.834 | 3 | 1.07× | 1.8× |
| engines | `shape/bidi/pdfc-shape` | `shape/bidi/harfbuzz` | 1.039 | 1.648 | 3 | 0.572× | 1.59× |
| flate | `adler32/4MB/pdfc-flate` | `adler32/4MB/zlib` | 78.47 | 1294 | 3 | 16.9× | 16.5× |
| flate | `crc32/4MB/pdfc-flate` | `crc32/4MB/zlib` | 53.49 | 168.2 | 3 | 3.16× | 3.14× |
| flate | `zlib-compress/content-stream-2MB/pdfc-flate/1` | `zlib-compress/content-stream-2MB/zlib/1` | 1873 | 6715 | 3 | 3.73× | 3.58× |
| flate | `zlib-compress/content-stream-2MB/pdfc-flate/6` | `zlib-compress/content-stream-2MB/zlib/6` | 9722 | 1.984e+04 | 3 | 1.55× | 2.04× |
| flate | `zlib-compress/content-stream-2MB/pdfc-flate/9` | `zlib-compress/content-stream-2MB/zlib/9` | 2.02e+04 | 8.103e+04 | 3 | 3.81× | 4.01× |
| flate | `zlib-compress/random-4MB/pdfc-flate/1` | `zlib-compress/random-4MB/zlib/1` | 3249 | 6.62e+04 | 3 | 16.2× | 20.4× |
| flate | `zlib-compress/random-4MB/pdfc-flate/6` | `zlib-compress/random-4MB/zlib/6` | 3570 | 6.934e+04 | 3 | 15.2× | 19.4× |
| flate | `zlib-compress/random-4MB/pdfc-flate/9` | `zlib-compress/random-4MB/zlib/9` | 3668 | 6.906e+04 | 3 | 15.3× | 18.8× |
| flate | `zlib-compress/text-4MB/pdfc-flate/1` | `zlib-compress/text-4MB/zlib/1` | 6496 | 2.297e+04 | 3 | 3.54× | 3.54× |
| flate | `zlib-compress/text-4MB/pdfc-flate/6` | `zlib-compress/text-4MB/zlib/6` | 4.077e+04 | 1.325e+05 | 3 | 2.26× | 3.25× |
| flate | `zlib-compress/text-4MB/pdfc-flate/9` | `zlib-compress/text-4MB/zlib/9` | 1.175e+05 | 2.701e+05 | 3 | 2.34× | 2.3× |
| flate | `zlib-decompress/content-stream-2MB/pdfc-flate` | `zlib-decompress/content-stream-2MB/zlib` | 546.4 | 2255 | 3 | 3.52× | 4.13× |
| flate | `zlib-decompress/random-4MB/pdfc-flate` | `zlib-decompress/random-4MB/zlib` | 203.6 | 1444 | 3 | 7.17× | 7.09× |
| flate | `zlib-decompress/text-4MB/pdfc-flate` | `zlib-decompress/text-4MB/zlib` | 1708 | 6622 | 3 | 3.86× | 3.88× |
| font | `font-layout/cff-inter/pdfc-font` | `font-layout/cff-inter/harfbuzz` | 6756 | 2.409e+04 | 3 | 0.974× | 3.57× |
| font | `font-layout/truetype-dejavu/pdfc-font` | `font-layout/truetype-dejavu/harfbuzz` | 2637 | 5084 | 3 | 1.04× | 1.93× |
| font | `font-outlines/cff-inter/pdfc-font` | `font-outlines/cff-inter/freetype` | 732.3 | 5566 | 3 | 5.46× | 7.6× |
| font | `font-outlines/truetype-dejavu/pdfc-font` | `font-outlines/truetype-dejavu/freetype` | 1410 | 2748 | 3 | 2.01× | 1.95× |
| font | `font-parse-cmap/cff-inter/pdfc-font` | `font-parse-cmap/cff-inter/freetype` | 161.9 | 1547 | 3 | 1.26× | 9.55× |
| font | `font-parse-cmap/truetype-dejavu/pdfc-font` | `font-parse-cmap/truetype-dejavu/freetype` | 147.1 | 947 | 3 | 1.01× | 6.44× |
| font | `font-subset/cff-inter/pdfc-font` | `font-subset/cff-inter/hb-subset` | 109.8 | 1072 | 3 | 11.4× | 9.76× |
| font | `font-subset/truetype-dejavu/pdfc-font` | `font-subset/truetype-dejavu/hb-subset` | 29.03 | 389.2 | 3 | 15.4× | 13.4× |
| http | `http-concurrent/pdfc-http/64-connections` | `http-concurrent/hyper/64-connections` | 2481 | 5500 | 3 | 1.7× | 2.22× |
| http | `http-keepalive/pdfc-http/small-response` | `http-keepalive/hyper/small-response` | 21.79 | 46.53 | 3 | 1.97× | 2.14× |
| http | `http-parse/pdfc-http/browser-get-13-headers` | `http-parse/hyper/browser-get-13-headers` | 0.2946 | 0.8912 | 3 | 2.96× | 3.03× |
| http | `http-static/pdfc-http/1mb-file` | `http-static/hyper/1mb-file` | 109.3 | 189.8 | 3 | 1.56× | 1.74× |
| jpeg | `jpeg-encode-letter-200dpi/pdfc-jpeg/65` | `jpeg-encode-letter-200dpi/libjpeg-turbo/65` | 9168 | 2.067e+04 | 3 | 1.36× | 2.25× |
| jpeg | `jpeg-encode-letter-200dpi/pdfc-jpeg/85` | `jpeg-encode-letter-200dpi/libjpeg-turbo/85` | 1.258e+04 | 2.818e+04 | 3 | 1.54× | 2.24× |
| jpeg | `jpeg-encode-letter-200dpi/pdfc-jpeg/97` | `jpeg-encode-letter-200dpi/libjpeg-turbo/97` | 2.894e+04 | 6.765e+04 | 3 | 1.86× | 2.34× |
| jpeg | `jpeg-encode-progressive-letter-200dpi/pdfc-jpeg/65` | `jpeg-encode-progressive-letter-200dpi/libjpeg-turbo/65` | 1.067e+04 | 3.267e+04 | 3 | 0.563× | 3.06× |
| jpeg | `jpeg-encode-progressive-letter-200dpi/pdfc-jpeg/85` | `jpeg-encode-progressive-letter-200dpi/libjpeg-turbo/85` | 1.464e+04 | 4.513e+04 | 3 | 0.65× | 3.08× |
| jpeg_decode | `jpeg-decode-baseline-420/pdfc-jpeg` | `jpeg-decode-baseline-420/libjpeg-turbo` | 3622 | 1.444e+04 | 3 | 1.67× | 3.99× |
| jpeg_decode | `jpeg-decode-baseline-444/pdfc-jpeg` | `jpeg-decode-baseline-444/libjpeg-turbo` | 4444 | 1.917e+04 | 3 | 1.59× | 4.31× |
| jpeg_decode | `jpeg-decode-cmyk/pdfc-jpeg` | `jpeg-decode-cmyk/libjpeg-turbo` | 5559 | 3.031e+04 | 3 | 1.62× | 5.45× |
| jpeg_decode | `jpeg-decode-gray/pdfc-jpeg` | `jpeg-decode-gray/libjpeg-turbo` | 1923 | 9598 | 3 | 1.46× | 4.99× |
| jpeg_decode | `jpeg-decode-progressive-420/pdfc-jpeg` | `jpeg-decode-progressive-420/libjpeg-turbo` | 1.155e+04 | 1.917e+04 | 3 | 1.35× | 1.66× |
| jpeg_decode | `jpeg-decode-restart-420/pdfc-jpeg` | `jpeg-decode-restart-420/libjpeg-turbo` | 3794 | 1.518e+04 | 3 | 1.66× | 4× |
| jpeg_decode | `jpeg-decode-thumbnail-1-8/pdfc-jpeg` | `jpeg-decode-thumbnail-1-8/libjpeg-turbo` | 4317 | 8168 | 3 | 1.12× | 1.89× |
| pdf | `load-encrypted/aes256-text-400p/pdfc-core` | `load-encrypted/aes256-text-400p/qpdf` | 798.7 | 1.344e+04 | 3 | – | 16.8× |
| pdf | `load/image-6MiB/pdfc-core` | `load/image-6MiB/qpdf` | 3.337 | 107.2 | 3 | 34.2× | 32.1× |
| pdf | `load/text-40p-objstm/pdfc-core` | `load/text-40p-objstm/qpdf` | 27.66 | 69.69 | 3 | 1.98× | 2.52× |
| pdf | `merge-2x/image-6MiB/pdfc-ops` | `merge-2x/image-6MiB/qpdf` | 225 | 3.264e+05 | 3 | 1.42e+03× | 1.45e+03× |
| pdf | `merge-2x/text-400p/pdfc-ops` | `merge-2x/text-400p/qpdf` | 1637 | 6339 | 3 | 2.76× | 3.87× |
| pdf | `merge-2x/text-40p-objstm/pdfc-ops` | `merge-2x/text-40p-objstm/qpdf` | 172.1 | 608.9 | 3 | 2.79× | 3.54× |
| pdf | `merge-2x/text-40p/pdfc-ops` | `merge-2x/text-40p/qpdf` | 162.3 | 631.7 | 3 | 3.11× | 3.89× |
| pdf | `rotate-90/image-6MiB/pdfc-ops` | `rotate-90/image-6MiB/qpdf` | 113.8 | 1.634e+05 | 3 | 1.36e+03× | 1.44e+03× |
| pdf | `rotate-90/text-400p/pdfc-ops` | `rotate-90/text-400p/qpdf` | 584.4 | 2446 | 3 | 3.34× | 4.19× |
| pdf | `rotate-90/text-40p-objstm/pdfc-ops` | `rotate-90/text-40p-objstm/qpdf` | 65.84 | 271.3 | 3 | 3.74× | 4.12× |
| pdf | `rotate-90/text-40p/pdfc-ops` | `rotate-90/text-40p/qpdf` | 60.65 | 250.3 | 3 | 3.66× | 4.13× |
| pdf | `size-analysis/image-6MiB/pdfc-ops` | `size-analysis/image-6MiB/qpdf` | 3.465 | 119.2 | 3 | 34.6× | 34.4× |
| pdf | `size-analysis/text-400p/pdfc-ops` | `size-analysis/text-400p/qpdf` | 231 | 1968 | 3 | 5.2× | 8.52× |
| pdf | `size-analysis/text-40p-objstm/pdfc-ops` | `size-analysis/text-40p-objstm/qpdf` | 27.83 | 181.2 | 3 | 4.98× | 6.51× |
| pdf | `size-analysis/text-40p/pdfc-ops` | `size-analysis/text-40p/qpdf` | 23.13 | 193.1 | 3 | 6.57× | 8.35× |
| png | `apng-encode/rgba8-8x512/default/pdfc-png` | `apng-encode/rgba8-8x512/default/png` | 9338 | 1.141e+05 | 3 | 11.2× | 12.2× |
| png | `apng-encode/rgba8-8x512/fast/pdfc-png` | `apng-encode/rgba8-8x512/fast/png` | 6776 | 1.288e+04 | 3 | 1.92× | 1.9× |
| png | `png-decode/gray16-photo/pdfc-png` | `png-decode/gray16-photo/png` | 1.168e+04 | 1.926e+04 | 3 | 1.96× | 1.65× |
| png | `png-decode/palette8-screenshot/pdfc-png` | `png-decode/palette8-screenshot/png` | 1645 | 3055 | 3 | 2.29× | 1.86× |
| png | `png-decode/rgb8-photo-interlaced/pdfc-png` | `png-decode/rgb8-photo-interlaced/png` | 1.593e+04 | 3.04e+04 | 3 | 2.24× | 1.91× |
| png | `png-decode/rgb8-photo/pdfc-png` | `png-decode/rgb8-photo/png` | 1.646e+04 | 2.783e+04 | 3 | 1.66× | 1.69× |
| png | `png-decode/rgb8-screenshot/pdfc-png` | `png-decode/rgb8-screenshot/png` | 1873 | 3645 | 3 | 1.89× | 1.95× |
| png | `png-decode/rgba8-photo/pdfc-png` | `png-decode/rgba8-photo/png` | 2.065e+04 | 3.934e+04 | 3 | 1.87× | 1.9× |
| png | `png-decode/rgba8-screenshot/pdfc-png` | `png-decode/rgba8-screenshot/png` | 2124 | 4080 | 3 | 2× | 1.92× |
| png | `png-encode/rgb8-photo/default/pdfc-png` | `png-encode/rgb8-photo/default/png` | 1.361e+04 | 1.554e+05 | 3 | 12.1× | 11.4× |
| png | `png-encode/rgb8-photo/fast/pdfc-png` | `png-encode/rgb8-photo/fast/png` | 8686 | 1.691e+04 | 3 | 2.44× | 1.95× |
| png | `png-encode/rgb8-screenshot/default/pdfc-png` | `png-encode/rgb8-screenshot/default/png` | 2.352e+04 | 4.343e+04 | 3 | 1.8× | 1.85× |
| png | `png-encode/rgb8-screenshot/fast/pdfc-png` | `png-encode/rgb8-screenshot/fast/png` | 5662 | 1.093e+04 | 3 | 1.94× | 1.93× |
| raster | `linear-gradient-1000/pdfc-raster` | `linear-gradient-1000/skia` | 1041 | 3054 | 3 | 2.3× | 2.93× |
| raster | `stroke-round-dashed/pdfc-raster` | `stroke-round-dashed/skia` | 161.9 | 2039 | 3 | 13× | 12.6× |
| reading | `extract/45-lines/pdfc-text` | `extract/45-lines/pdfium` | 11.05 | 468.2 | 3 | 32.2× | 42.4× |
| reading | `render/images-icc-transparency/pdfc-render` | `render/images-icc-transparency/pdfium` | 4493 | 2.357e+04 | 3 | – | 5.25× |
| sanitize | `sanitize-article-100k/pdfc-sanitize` | `sanitize-article-100k/ammonia` | 683.1 | 1651 | 3 | 2.42× | 2.42× |
| sanitize | `sanitize-article-1m/pdfc-sanitize` | `sanitize-article-1m/ammonia` | 7711 | 1.826e+04 | 3 | 2.36× | 2.37× |
| sanitize | `sanitize-hostile-200k/pdfc-sanitize` | `sanitize-hostile-200k/ammonia` | 2028 | 5157 | 3 | 2.5× | 2.54× |
| webp | `webp-decode-lossless/photo/pdfc-webp` | `webp-decode-lossless/photo/webp` | 2.365e+04 | 4.117e+04 | 3 | 1.25× | 1.74× |
| webp | `webp-decode-lossy/screen/pdfc-webp` | `webp-decode-lossy/screen/webp` | 1.038e+04 | 1.601e+04 | 3 | 0.778× | 1.54× |
| webp | `webp-encode-lossless/photo/pdfc-webp` | `webp-encode-lossless/photo/webp` | 3.702e+05 | 5.853e+05 | 3 | 1.51× | 1.58× |
| webp | `webp-encode-lossless/screen/pdfc-webp` | `webp-encode-lossless/screen/webp` | 2.933e+05 | 6.442e+05 | 3 | 2.13× | 2.2× |
| webp | `webp-encode-lossy-q75/photo/pdfc-webp` | `webp-encode-lossy-q75/photo/webp` | 7.487e+04 | 1.275e+05 | 3 | 1.69× | 1.7× |

## Notes and reasons

Read these before quoting a row. **Parked** rows are under 1.5× and aren't being worked on until something changes.

- `compress/at-dpi/pdfc-compress` (15.6×): **Note:** The time of Ghostscript includes starting the program.
- `compress/downsample/pdfc-compress` (21.8×): **Note:** The time of Ghostscript includes starting the program.
- `office/docx/pdfc-office` (7.32e+04×): **Note:** LibreOffice starts a whole office program for each file, and its layout engine does far more. Don't quote this ratio.
- `office/pptx/pdfc-office` (246×): **Note:** LibreOffice starts a whole office program for each file, and its layout engine does far more. Don't quote this ratio.
- `office/xlsx/pdfc-office` (8.71e+03×): **Note:** LibreOffice starts a whole office program for each file, and its layout engine does far more. Don't quote this ratio.
- `hash-4MB/md5/pdfc-crypto` (0.995×): **Note:** A message is one long chain in which each step waits for the one before, so both sides are close to the limit of the chip.
- `hash-4MB/sha1/pdfc-crypto` (0.186×): **Note:** OpenSSL uses the SHA-1 instructions of the chip. pdf-common has them for Intel and AMD chips only, so the plain code runs here.
- `hash-4MB/sha256/pdfc-crypto` (0.983×): **Note:** Both sides use the SHA instructions of the chip.
- `hash-4MB/sha3-256/pdfc-crypto` (0.661×): **Note:** OpenSSL has code for the SHA-3 instructions of Apple chips; pdf-common has only plain code.
- `hash-4MB/sha512/pdfc-crypto` (1×): **Note:** Both sides use the SHA instructions of the chip.
- `signature-verify/ecdsa-p256/pdfc-crypto` (0.913×): **Note:** Our fast path for this needs AVX-512, which only some Intel and AMD chips have. On Apple chips the plain code runs.
- `signature-verify/ed25519/pdfc-crypto` (2.79×): **Note:** On the Intel server the Rust crate ed25519-dalek is about 1.1× as fast as us. It wasn't raced here.
- `signature-verify/rsa2048-pkcs1/pdfc-crypto` (0.439×): **Note:** Our fast path for this needs AVX-512, which only some Intel and AMD chips have. On Apple chips the plain code runs.
- `signature-verify/rsa2048-pss/pdfc-crypto` (0.485×): **Note:** Our fast path for this needs AVX-512, which only some Intel and AMD chips have. On Apple chips the plain code runs.
- `text-string-decode/pdfdoc/pdfc-encoding` (1.67×): **Note:** encoding_rs has no PDFDocEncoding, so it decodes windows-1252 here, which is nearly the same table.
- `text-string-decode/utf16be/pdfc-encoding` (0.992×): **Note:** Our fast path for this needs AVX-512, which only some Intel and AMD chips have. On Apple chips the plain code runs.
- `text-string-decode/utf8/pdfc-encoding` (0.582×): **Note:** Our fast path for this needs AVX-512, which only some Intel and AMD chips have. On Apple chips the plain code runs.
- `jpeg-decode-baseline-420/pdfc-jpeg` (3.99×): **Note:** pdf-common decodes large images on several cores by default; libjpeg-turbo uses one.
- `jpeg-decode-progressive-420/pdfc-jpeg` (1.66×): **Note:** Decodes different parts of a progressive file on several cores; libjpeg-turbo uses one.
- `ocr-page-14px-sans-lexicon/pdfc-ocr` (0.341×): **Note:** Our fast path for this is for Intel and AMD chips. Apple chips still run the plain code, and Tesseract has its own for them.
- `ocr-page-14px-sans-orientation-cw90/pdfc-ocr` (0.288×): **Note:** Our fast path for this is for Intel and AMD chips. Apple chips still run the plain code, and Tesseract has its own for them.
- `ocr-page-14px-sans/pdfc-ocr` (0.34×): **Note:** Our fast path for this is for Intel and AMD chips. Apple chips still run the plain code, and Tesseract has its own for them.
- `load-encrypted/aes128-text-400p/pdfc-core` (1.05×): **Note:** qpdf only reads the file's index when it opens a PDF and parses each object when it's first used. pdf-common reads every object at once.
- `load-encrypted/rc4-128-text-400p/pdfc-core` (0.916×): **Note:** qpdf only reads the file's index when it opens a PDF and parses each object when it's first used. pdf-common reads every object at once.
- `load/image-6MiB/pdfc-core` (32.1×): **Note:** This file is mostly one large image. The gap probably reflects how much work each library does with that image rather than raw speed, and wasn't investigated, so don't quote this ratio on its own.
- `load/text-400p/pdfc-core` (0.733×): **Note:** qpdf only reads the file's index when it opens a PDF and parses each object when it's first used. pdf-common reads every object at once.
- `load/text-40p/pdfc-core` (0.896×): **Note:** qpdf only reads the file's index when it opens a PDF and parses each object when it's first used. pdf-common reads every object at once.
- `merge-2x/image-6MiB/pdfc-ops` (1.45e+03×): **Note:** This file is mostly one large image. The gap probably reflects how much work each library does with that image rather than raw speed, and wasn't investigated, so don't quote this ratio on its own.
- `rotate-90/image-6MiB/pdfc-ops` (1.44e+03×): **Note:** This file is mostly one large image. The gap probably reflects how much work each library does with that image rather than raw speed, and wasn't investigated, so don't quote this ratio on its own.
- `size-analysis/image-6MiB/pdfc-ops` (34.4×): **Note:** This file is mostly one large image. The gap probably reflects how much work each library does with that image rather than raw speed, and wasn't investigated, so don't quote this ratio on its own.
- `clip-then-fill/pdfc-raster` (0.745×): **Note:** pdf-common works out exactly how much of a pixel is covered where outlines overlap; Skia doesn't. Faster code would change some pixels.
- `fill-glyphs-evenodd/pdfc-raster` (0.804×): **Note:** pdf-common works out exactly how much of a pixel is covered where outlines overlap; Skia doesn't. Faster code would change some pixels.
- `fill-glyphs-nonzero/pdfc-raster` (0.641×): **Note:** pdf-common works out exactly how much of a pixel is covered where outlines overlap; Skia doesn't. Faster code would change some pixels.
- `walk/grid-900/pdfc-content` (1.06×): **Note:** PDFium's number leaves out parsing, which it does when the page loads, before the timer starts.
- `webp-decode-lossless/photo/pdfc-webp` (1.74×): **Note:** Uses two threads for frames of half a megapixel or more; libwebp's simple API uses one.
- `webp-decode-lossless/screen/pdfc-webp` (1.09×): **Note:** Uses two threads for frames of half a megapixel or more; libwebp's simple API uses one.
- `webp-decode-lossy/photo/pdfc-webp` (1.46×): **Note:** Uses two threads for frames of half a megapixel or more; libwebp's simple API uses one.
- `webp-decode-lossy/screen/pdfc-webp` (1.54×): **Note:** Uses two threads for frames of half a megapixel or more; libwebp's simple API uses one.

## Not measured on this machine

- All three runs were taken on battery, with a browser open and other programs busy at times. The Mac slept once during the second run, and the OCR group of that run was measured again afterwards. Both sides of a race ran in the same conditions, but times can be longer than on a quiet Mac on power.
- pdf-lib, pptxgenjs, pypdfium2 and the Java libraries (PDFBox, veraPDF, iText) weren't installed, so the races against them are missing: PowerPoint files, text stamps, several pages on one sheet, a new text PDF, most PDF/UA jobs and the three font pages against PDFium, which are slower than PDFium on the Intel server. For those, see [RESULTS-x86.md](RESULTS-x86.md).
- `ocr-page-20px-serif-noisy-rotated` and `ocr-page-32px-mono` need fonts that this Mac doesn't have.
- The libraries are the versions that REFERENCES.md names. Ghostscript (10.08.1), Tesseract (5.5.6) and LibreOffice are the ones that were installed; the version of LibreOffice wasn't recorded.
