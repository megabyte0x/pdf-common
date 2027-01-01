# Results on Intel Xeon @ 2.30 GHz (family 6 model 167; AVX-512, VNNI, SHA, VAES), 4 vCPUs in a cloud VM, 15 GB RAM, Ubuntu 24.04, x86-64

Measured on 2027-01-01 at commit `6110ff6`, Rust 1.100.1, built with `--features industry-refs`.
Speedup is the reference's median time divided by ours. **Runs** is how many full runs the time is the median of.
**0.1.0** is the same race on the same machine with the code of `a25dfcb`, in shorter runs. **Dec 23** is an earlier run on another machine: 2026-12-23, commit `f342fee`, a 2.10 GHz Xeon of another model, so small differences mean nothing.

## Below 1.5× (32)

| Group | pdf-common | Reference | Ours µs | Reference µs | Runs | Dec 23 | 0.1.0 | Speedup |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| crypto | `hash-4MB/md5/pdfc-crypto` | `hash-4MB/md5/openssl` | 4349 | 4898 | 3 | 1.16× | 1.13× | 1.13× |
| crypto | `hash-4MB/sha1/pdfc-crypto` | `hash-4MB/sha1/openssl` | 1702 | 2070 | 3 | – | – | 1.22× |
| crypto | `hash-4MB/sha256/pdfc-crypto` | `hash-4MB/sha256/openssl` | 2202 | 2268 | 3 | 1.02× | 1× | 1.03× |
| crypto | `hash-4MB/sha3-256/pdfc-crypto` | `hash-4MB/sha3-256/openssl` | 4983 | 7293 | 3 | – | – | 1.46× |
| crypto | `hash-4MB/sha512/pdfc-crypto` | `hash-4MB/sha512/openssl` | 6114 | 5149 | 3 | 0.828× | 0.838× | 0.842× |
| engines | `jbig2/arith-generic/pdfc-jbig2` | `jbig2/arith-generic/hayro-jbig2` | 138.2 | 152.8 | 3 | 1.14× | 1.08× | 1.11× |
| engines | `jbig2/symbol-text/pdfc-jbig2` | `jbig2/symbol-text/hayro-jbig2` | 53.31 | 56.42 | 3 | 1.07× | 1.06× | 1.06× |
| engines | `shape/arabic/pdfc-shape` | `shape/arabic/harfbuzz` | 0.3459 | 0.4836 | 3 | 1.46× | 1.37× | 1.4× |
| engines | `shape/bidi/pdfc-shape` | `shape/bidi/harfbuzz` | 1.063 | 1.465 | 3 | 1.4× | 1.42× | 1.38× |
| engines | `shape/latin/pdfc-shape` | `shape/latin/harfbuzz` | 1.05 | 0.9768 | 3 | 1.01× | 0.974× | 0.93× |
| engines | `shape/marks-arabic/pdfc-shape` | `shape/marks-arabic/harfbuzz` | 2.398 | 2.187 | 3 | 0.984× | 0.92× | 0.912× |
| engines | `shape/marks-latin/pdfc-shape` | `shape/marks-latin/harfbuzz` | 1.818 | 1.669 | 3 | 0.943× | 0.938× | 0.918× |
| font | `font-layout/cff-inter/pdfc-font` | `font-layout/cff-inter/harfbuzz` | 7295 | 1.073e+04 | 1 | 1.44× | 1.41× | 1.47× |
| font | `font-layout/truetype-dejavu/pdfc-font` | `font-layout/truetype-dejavu/harfbuzz` | 3726 | 4657 | 1 | 1.22× | 1.21× | 1.25× |
| pdf | `load-encrypted/aes128-text-400p/pdfc-core` | `load-encrypted/aes128-text-400p/qpdf` | 357.6 | 438.3 | 3 | – | – | 1.23× |
| pdf | `load-encrypted/rc4-128-text-400p/pdfc-core` | `load-encrypted/rc4-128-text-400p/qpdf` | 495.2 | 441.1 | 3 | – | – | 0.891× |
| pdf | `load/text-400p/pdfc-core` | `load/text-400p/qpdf` | 239.7 | 169.2 | 3 | 0.631× | 0.648× | 0.706× |
| pdf | `load/text-40p/pdfc-core` | `load/text-40p/qpdf` | 25.31 | 24.17 | 3 | 0.83× | 0.821× | 0.955× |
| png | `png-decode/rgb8-photo-interlaced/pdfc-png` | `png-decode/rgb8-photo-interlaced/png` | 1.826e+04 | 2.676e+04 | 3 | 1.49× | 1.57× | 1.47× |
| raster | `clip-then-fill/pdfc-raster` | `clip-then-fill/skia` | 1990 | 1734 | 3 | 0.873× | 0.893× | 0.871× |
| raster | `fill-glyphs-evenodd/pdfc-raster` | `fill-glyphs-evenodd/skia` | 9812 | 8867 | 3 | 0.909× | 0.907× | 0.904× |
| raster | `fill-glyphs-nonzero/pdfc-raster` | `fill-glyphs-nonzero/skia` | 8906 | 6556 | 3 | 0.73× | 0.738× | 0.736× |
| reading | `render/Courier/PDFium/pdfc-render` | `render/Courier/PDFium/PDFium` | 4021 | 1196 | 3 | 0.272× | 0.307× | 0.297× |
| reading | `render/Helvetica/PDFium/pdfc-render` | `render/Helvetica/PDFium/PDFium` | 3748 | 1242 | 3 | 0.312× | 0.337× | 0.331× |
| reading | `render/Times-Roman/PDFium/pdfc-render` | `render/Times-Roman/PDFium/PDFium` | 3996 | 1203 | 3 | 0.281× | 0.303× | 0.301× |
| reading | `render/grid-900/pdfc-render` | `render/grid-900/pdfium` | 409.1 | 396 | 3 | 0.886× | 0.936× | 0.968× |
| reading | `walk/grid-900/pdfc-content` | `walk/grid-900/pdfium` | 82.58 | 92.64 | 3 | 1.04× | 0.994× | 1.12× |
| webp | `webp-anim-stream-decode-lossless/8x512/pdfc-webp` | `webp-anim-stream-decode-lossless/8x512/webp` | 2.419e+04 | 3.561e+04 | 3 | 1.48× | 1.49× | 1.47× |
| webp | `webp-anim-stream-decode-lossy/8x512/pdfc-webp` | `webp-anim-stream-decode-lossy/8x512/webp` | 1.43e+04 | 1.579e+04 | 3 | 1.09× | 1.1× | 1.1× |
| webp | `webp-decode-lossy/photo/pdfc-webp` | `webp-decode-lossy/photo/webp` | 7763 | 1.113e+04 | 3 | 1.44× | 1.28× | 1.43× |
| webp | `webp-decode-lossy/screen/pdfc-webp` | `webp-decode-lossy/screen/webp` | 1.261e+04 | 1.774e+04 | 3 | 1.44× | 1.39× | 1.41× |
| webp | `webp-encode-lossless/photo/pdfc-webp` | `webp-encode-lossless/photo/webp` | 5.613e+05 | 5.711e+05 | 3 | 1.11× | 1.07× | 1.02× |

## At least 1.5× (161)

| Group | pdf-common | Reference | Ours µs | Reference µs | Runs | Dec 23 | 0.1.0 | Speedup |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| accessibility | `check-ua1/krilla-20p/pdfc-ua` | `check-ua1/krilla-20p/verapdf` | 3918 | 1.501e+05 | 3 | – | – | 38.3× |
| accessibility | `check-ua1/report-200p/pdfc-ua` | `check-ua1/report-200p/verapdf` | 3.604e+04 | 1.49e+06 | 3 | – | – | 41.4× |
| accessibility | `check-ua1/report-20p/pdfc-ua` | `check-ua1/report-20p/verapdf` | 3479 | 1.332e+05 | 3 | – | – | 38.3× |
| accessibility | `check-ua2/report-20p/pdfc-ua` | `check-ua2/report-20p/verapdf` | 3660 | 1.679e+05 | 3 | – | – | 45.9× |
| accessibility | `ua-create/report-1p/pdfc-build` | `ua-create/report-1p/krilla` | 513.4 | 789.6 | 3 | – | – | 1.54× |
| accessibility | `ua-create/report-200p/pdfc-build` | `ua-create/report-200p/krilla` | 2.902e+04 | 7.825e+04 | 3 | – | – | 2.7× |
| accessibility | `ua-create/report-20p/pdfc-build` | `ua-create/report-20p/krilla` | 3173 | 8116 | 3 | – | – | 2.56× |
| accessibility | `ua-extract/100-of-200p/pdfc-ops` | `ua-extract/100-of-200p/pdfbox` | 2.89e+04 | 9.203e+04 | 3 | – | – | 3.18× |
| accessibility | `ua-merge/20x20p/pdfc-ops` | `ua-merge/20x20p/pdfbox` | 6.628e+04 | 2.04e+05 | 3 | – | – | 3.08× |
| accessibility | `ua-merge/2x20p/pdfc-ops` | `ua-merge/2x20p/pdfbox` | 6101 | 1.693e+04 | 3 | – | – | 2.78× |
| accessibility | `ua-read-tree/200p/pdfc-ua` | `ua-read-tree/200p/pdfbox` | 1.025e+04 | 4.872e+04 | 3 | – | – | 4.75× |
| accessibility | `ua-split/200p/pdfc-ops` | `ua-split/200p/pdfbox` | 6.169e+04 | 3.994e+05 | 3 | – | – | 6.47× |
| accessibility | `ua-split/20p/pdfc-ops` | `ua-split/20p/pdfbox` | 4912 | 1.41e+04 | 3 | – | – | 2.87× |
| creation | `build/text-20p/pdfc-build` | `build/text-20p/pdf-lib` | 456 | 2.961e+04 | 3 | – | – | 64.9× |
| creation | `compress/at-dpi/pdfc-compress` | `compress/at-dpi/gs` | 4057 | 4.798e+04 | 3 | – | – | 11.8× |
| creation | `compress/downsample/pdfc-compress` | `compress/downsample/gs` | 5118 | 7.182e+04 | 3 | – | – | 14× |
| creation | `compress/lossless/pdfc-compress` | `compress/lossless/lopdf` | 3.797e+04 | 7.685e+04 | 1 | – | – | 2.02× |
| creation | `office/docx/pdfc-office` | `office/docx/LibreOffice` | 33.77 | 1e+06 | 1 | – | – | 2.96e+04× |
| creation | `office/pptx/pdfc-office` | `office/pptx/LibreOffice` | 6853 | 1.241e+06 | 1 | – | – | 181× |
| creation | `office/xlsx/pdfc-office` | `office/xlsx/LibreOffice` | 100.4 | 6.535e+05 | 1 | – | – | 6.51e+03× |
| crypto | `aes256-cbc-decrypt-1MB/pdfc-crypto` | `aes256-cbc-decrypt-1MB/openssl` | 61.16 | 144 | 3 | 2.28× | 2.3× | 2.35× |
| crypto | `signature-verify/ecdsa-p256/pdfc-crypto` | `signature-verify/ecdsa-p256/openssl` | 31.24 | 60.93 | 3 | – | – | 1.95× |
| crypto | `signature-verify/ecdsa-p384/pdfc-crypto` | `signature-verify/ecdsa-p384/openssl` | 215.2 | 480.3 | 3 | – | – | 2.23× |
| crypto | `signature-verify/ed25519/pdfc-crypto` | `signature-verify/ed25519/openssl` | 36.93 | 84.08 | 3 | – | – | 2.28× |
| crypto | `signature-verify/ed448/pdfc-crypto` | `signature-verify/ed448/openssl` | 88.84 | 155.2 | 3 | – | – | 1.75× |
| crypto | `signature-verify/rsa2048-pkcs1/pdfc-crypto` | `signature-verify/rsa2048-pkcs1/openssl` | 6.193 | 16.51 | 3 | – | – | 2.67× |
| crypto | `signature-verify/rsa2048-pss/pdfc-crypto` | `signature-verify/rsa2048-pss/openssl` | 6.852 | 17.9 | 3 | – | – | 2.61× |
| editing | `delete-every-other/text-400p/pdfc-ops` | `delete-every-other/text-400p/qpdf` | 630.1 | 3010 | 1 | 3.93× | 4.13× | 4.78× |
| editing | `encrypt-aes256/text-400p/pdfc-ops` | `encrypt-aes256/text-400p/qpdf` | 1808 | 1.635e+04 | 1 | 8.82× | 7.45× | 9.04× |
| editing | `extract-100/text-400p/pdfc-ops` | `extract-100/text-400p/qpdf` | 595 | 2755 | 1 | 3.83× | 4.01× | 4.63× |
| editing | `n-up-4/text-400p/pdfc-ops` | `n-up-4/text-400p/pdf-lib` | 1556 | 1.448e+05 | 3 | – | – | 93× |
| editing | `overlay-pages/text-400p/pdfc-ops` | `overlay-pages/text-400p/qpdf` | 3790 | 4.646e+04 | 1 | – | – | 12.3× |
| editing | `split-ranges-4x100/text-400p/pdfc-ops` | `split-ranges-4x100/text-400p/qpdf` | 1218 | 1.139e+04 | 1 | – | – | 9.35× |
| editing | `split-singles/text-400p/pdfc-ops` | `split-singles/text-400p/qpdf` | 5128 | 1.065e+04 | 1 | 2.02× | 2.12× | 2.08× |
| editing | `stamp-text/text-400p/pdfc-ops` | `stamp-text/text-400p/pdf-lib` | 1343 | 1.811e+05 | 3 | – | – | 135× |
| encoding | `gbk-decode/chinese/pdfc-encoding` | `gbk-decode/chinese/encoding_rs` | 860.9 | 1373 | 3 | 1.61× | 1.58× | 1.6× |
| encoding | `password-prepare/ascii/pdfc-encoding` | `password-prepare/ascii/stringprep` | 36.66 | 109.7 | 3 | – | – | 2.99× |
| encoding | `password-prepare/latin/pdfc-encoding` | `password-prepare/latin/stringprep` | 52.41 | 443.6 | 3 | – | – | 8.46× |
| encoding | `shift_jis-decode/japanese/pdfc-encoding` | `shift_jis-decode/japanese/encoding_rs` | 857.7 | 4014 | 3 | 4.91× | 4.55× | 4.68× |
| encoding | `text-string-decode/pdfdoc/pdfc-encoding` | `text-string-decode/pdfdoc/encoding_rs` | 158.2 | 312.7 | 3 | – | – | 1.98× |
| encoding | `text-string-decode/utf16be/pdfc-encoding` | `text-string-decode/utf16be/encoding_rs` | 142.8 | 309.5 | 3 | – | – | 2.17× |
| encoding | `text-string-decode/utf8/pdfc-encoding` | `text-string-decode/utf8/encoding_rs` | 66.6 | 191.1 | 3 | – | – | 2.87× |
| encoding | `utf16be-decode/ascii/pdfc-encoding` | `utf16be-decode/ascii/encoding_rs` | 145.3 | 449.6 | 3 | 5.09× | 3.31× | 3.1× |
| encoding | `utf16be-decode/mixed/pdfc-encoding` | `utf16be-decode/mixed/encoding_rs` | 39.48 | 583.1 | 3 | 4.97× | 4.92× | 14.8× |
| encoding | `utf8-decode/ascii/pdfc-encoding` | `utf8-decode/ascii/encoding_rs` | 6.011 | 12.68 | 3 | 1.41× | 2.08× | 2.11× |
| encoding | `utf8-decode/mixed-malformed/pdfc-encoding` | `utf8-decode/mixed-malformed/encoding_rs` | 358.3 | 1365 | 3 | 3.73× | 3.71× | 3.81× |
| encoding | `utf8-decode/mixed/pdfc-encoding` | `utf8-decode/mixed/encoding_rs` | 32.67 | 61.88 | 3 | 1.82× | 1.86× | 1.89× |
| encoding | `utf8-validate/ascii/pdfc-encoding` | `utf8-validate/ascii/encoding_rs` | 5.948 | 12.42 | 3 | 1.39× | 2.1× | 2.09× |
| encoding | `utf8-validate/mixed/pdfc-encoding` | `utf8-validate/mixed/encoding_rs` | 32.58 | 60.75 | 3 | 1.84× | 1.87× | 1.86× |
| encoding | `windows-1252-decode/latin/pdfc-encoding` | `windows-1252-decode/latin/encoding_rs` | 326.5 | 1152 | 3 | 3.64× | 3.6× | 3.53× |
| encoding | `windows-1252-encode/latin/pdfc-encoding` | `windows-1252-encode/latin/encoding_rs` | 271.9 | 1225 | 3 | 4.89× | 4.1× | 4.51× |
| engines | `ccitt/g3-2701x210/pdfc-ccitt` | `ccitt/g3-2701x210/fax` | 6.455 | 12.51 | 3 | 2.01× | 1.94× | 1.94× |
| engines | `ccitt/g4-2701x210/pdfc-ccitt` | `ccitt/g4-2701x210/fax` | 4.466 | 7.053 | 3 | 1.67× | 1.64× | 1.58× |
| engines | `icc-cmyk/lut16/pdfc-color` | `icc-cmyk/lut16/lcms2` | 37.53 | 107.4 | 3 | 2.32× | 2.16× | 2.86× |
| engines | `icc-cmyk/lut8/pdfc-color` | `icc-cmyk/lut8/lcms2` | 37.19 | 105.6 | 3 | 2.35× | 1.93× | 2.84× |
| engines | `icc-cmyk/mab/pdfc-color` | `icc-cmyk/mab/lcms2` | 34.17 | 107.3 | 3 | 2.74× | 2.3× | 3.14× |
| engines | `icc-lut/rgb-lut16/pdfc-color` | `icc-lut/rgb-lut16/lcms2` | 35.49 | 83.94 | 3 | 1.78× | 1.49× | 2.37× |
| engines | `icc-lut/rgb-mab/pdfc-color` | `icc-lut/rgb-mab/lcms2` | 35.04 | 82.1 | 3 | 1.72× | 1.46× | 2.34× |
| engines | `icc-rgb/v2/pdfc-color` | `icc-rgb/v2/lcms2` | 10.77 | 29.56 | 3 | 2.76× | 2.75× | 2.75× |
| engines | `icc-rgb/v4/pdfc-color` | `icc-rgb/v4/lcms2` | 10.6 | 28.66 | 3 | 2.79× | 2.71× | 2.7× |
| engines | `jbig2/mmr-overlap/pdfc-jbig2` | `jbig2/mmr-overlap/hayro-jbig2` | 35.31 | 279.7 | 3 | 8.73× | 7.94× | 7.92× |
| engines | `jbig2/mmr-single/pdfc-jbig2` | `jbig2/mmr-single/hayro-jbig2` | 9.854 | 39.59 | 3 | 4.45× | 4.06× | 4.02× |
| engines | `jpx/j2k-119x101/pdfc-jpx` | `jpx/j2k-119x101/hayro-jpeg2000` | 686.4 | 1967 | 3 | 2.98× | 2.9× | 2.87× |
| engines | `jpx/jp2-64x64/pdfc-jpx` | `jpx/jp2-64x64/hayro-jpeg2000` | 201 | 450.6 | 3 | 2.46× | 2.31× | 2.24× |
| engines | `jpx/rgb-53-128x128/pdfc-jpx` | `jpx/rgb-53-128x128/hayro-jpeg2000` | 2912 | 5658 | 3 | 2.02× | 2× | 1.94× |
| engines | `jpx/rgb-97-128x128/pdfc-jpx` | `jpx/rgb-97-128x128/hayro-jpeg2000` | 2773 | 5170 | 3 | 1.89× | 1.94× | 1.86× |
| engines | `lab/d50/pdfc-color` | `lab/d50/lcms2` | 19.17 | 84.56 | 3 | 2.57× | 2.75× | 4.41× |
| flate | `adler32/4MB/pdfc-flate` | `adler32/4MB/zlib` | 296.4 | 1489 | 3 | 9.47× | 8.22× | 5.02× |
| flate | `crc32/4MB/pdfc-flate` | `crc32/4MB/zlib` | 145.1 | 796.5 | 3 | 7.23× | 8.04× | 5.49× |
| flate | `zlib-compress/content-stream-2MB/pdfc-flate/1` | `zlib-compress/content-stream-2MB/zlib/1` | 2131 | 7398 | 3 | 3.61× | 3.57× | 3.47× |
| flate | `zlib-compress/content-stream-2MB/pdfc-flate/6` | `zlib-compress/content-stream-2MB/zlib/6` | 1.148e+04 | 2.358e+04 | 3 | 1.5× | 1.52× | 2.05× |
| flate | `zlib-compress/content-stream-2MB/pdfc-flate/9` | `zlib-compress/content-stream-2MB/zlib/9` | 2.275e+04 | 1.321e+05 | 3 | 5.02× | 5.17× | 5.81× |
| flate | `zlib-compress/random-4MB/pdfc-flate/1` | `zlib-compress/random-4MB/zlib/1` | 3821 | 7.136e+04 | 3 | 12.4× | 7.7× | 18.7× |
| flate | `zlib-compress/random-4MB/pdfc-flate/6` | `zlib-compress/random-4MB/zlib/6` | 4564 | 7.701e+04 | 3 | 10.5× | 8.17× | 16.9× |
| flate | `zlib-compress/random-4MB/pdfc-flate/9` | `zlib-compress/random-4MB/zlib/9` | 4666 | 7.718e+04 | 3 | 10.3× | 8.29× | 16.5× |
| flate | `zlib-compress/text-4MB/pdfc-flate/1` | `zlib-compress/text-4MB/zlib/1` | 7447 | 2.786e+04 | 3 | 3.9× | 3.79× | 3.74× |
| flate | `zlib-compress/text-4MB/pdfc-flate/6` | `zlib-compress/text-4MB/zlib/6` | 4.654e+04 | 1.738e+05 | 3 | 2.36× | 2.43× | 3.74× |
| flate | `zlib-compress/text-4MB/pdfc-flate/9` | `zlib-compress/text-4MB/zlib/9` | 1.198e+05 | 4.13e+05 | 3 | 3.12× | 3.13× | 3.45× |
| flate | `zlib-decompress/content-stream-2MB/pdfc-flate` | `zlib-decompress/content-stream-2MB/zlib` | 711.7 | 2615 | 3 | 3.11× | 3.13× | 3.67× |
| flate | `zlib-decompress/random-4MB/pdfc-flate` | `zlib-decompress/random-4MB/zlib` | 408.9 | 1692 | 3 | 5.1× | 4.35× | 4.14× |
| flate | `zlib-decompress/text-4MB/pdfc-flate` | `zlib-decompress/text-4MB/zlib` | 1990 | 8436 | 3 | 4.01× | 3.94× | 4.24× |
| font | `font-outlines/cff-inter/pdfc-font` | `font-outlines/cff-inter/freetype` | 840.3 | 4999 | 1 | 6.48× | 5.9× | 5.95× |
| font | `font-outlines/truetype-dejavu/pdfc-font` | `font-outlines/truetype-dejavu/freetype` | 1710 | 3246 | 1 | 1.92× | 1.9× | 1.9× |
| font | `font-parse-cmap/cff-inter/pdfc-font` | `font-parse-cmap/cff-inter/freetype` | 171.8 | 1456 | 1 | 8.88× | 8.67× | 8.48× |
| font | `font-parse-cmap/truetype-dejavu/pdfc-font` | `font-parse-cmap/truetype-dejavu/freetype` | 172.6 | 958.8 | 1 | 5.55× | 5.68× | 5.55× |
| font | `font-subset/cff-inter/pdfc-font` | `font-subset/cff-inter/hb-subset` | 118 | 1069 | 1 | 8.97× | 9.12× | 9.06× |
| font | `font-subset/truetype-dejavu/pdfc-font` | `font-subset/truetype-dejavu/hb-subset` | 32.4 | 449.1 | 1 | 14.1× | 14.1× | 13.9× |
| http | `http-concurrent/pdfc-http/64-connections` | `http-concurrent/hyper/64-connections` | 1321 | 6412 | 1 | 5.7× | 5.1× | 4.85× |
| http | `http-keepalive/pdfc-http/small-response` | `http-keepalive/hyper/small-response` | 37.25 | 4.4e+04 | 1 | 1.15e+03× | 1.21e+03× | 1.18e+03× |
| http | `http-parse/pdfc-http/browser-get-13-headers` | `http-parse/hyper/browser-get-13-headers` | 0.2972 | 0.913 | 1 | 3.54× | 3.15× | 3.07× |
| http | `http-static/pdfc-http/1mb-file` | `http-static/hyper/1mb-file` | 290.2 | 442.5 | 1 | 2.54× | 1.62× | 1.52× |
| jpeg | `jpeg-encode-letter-200dpi/pdfc-jpeg/65` | `jpeg-encode-letter-200dpi/libjpeg-turbo/65` | 1.278e+04 | 2.009e+04 | 1 | 1.37× | 1.53× | 1.57× |
| jpeg | `jpeg-encode-letter-200dpi/pdfc-jpeg/85` | `jpeg-encode-letter-200dpi/libjpeg-turbo/85` | 1.771e+04 | 2.912e+04 | 1 | 1.62× | 1.64× | 1.64× |
| jpeg | `jpeg-encode-letter-200dpi/pdfc-jpeg/97` | `jpeg-encode-letter-200dpi/libjpeg-turbo/97` | 4.798e+04 | 7.816e+04 | 1 | 1.69× | 1.58× | 1.63× |
| jpeg | `jpeg-encode-progressive-letter-200dpi/pdfc-jpeg/65` | `jpeg-encode-progressive-letter-200dpi/libjpeg-turbo/65` | 1.661e+04 | 4.559e+04 | 1 | 2.2× | 3.05× | 2.74× |
| jpeg | `jpeg-encode-progressive-letter-200dpi/pdfc-jpeg/85` | `jpeg-encode-progressive-letter-200dpi/libjpeg-turbo/85` | 2.182e+04 | 5.934e+04 | 1 | 2.31× | 2.79× | 2.72× |
| jpeg_decode | `jpeg-decode-baseline-420/pdfc-jpeg` | `jpeg-decode-baseline-420/libjpeg-turbo` | 7152 | 2.018e+04 | 1 | 2× | 1.67× | 2.82× |
| jpeg_decode | `jpeg-decode-baseline-444/pdfc-jpeg` | `jpeg-decode-baseline-444/libjpeg-turbo` | 8933 | 2.552e+04 | 1 | 1.98× | 1.69× | 2.86× |
| jpeg_decode | `jpeg-decode-cmyk/pdfc-jpeg` | `jpeg-decode-cmyk/libjpeg-turbo` | 1.006e+04 | 3.108e+04 | 1 | 2.12× | 1.74× | 3.09× |
| jpeg_decode | `jpeg-decode-gray/pdfc-jpeg` | `jpeg-decode-gray/libjpeg-turbo` | 4000 | 1.034e+04 | 1 | 1.82× | 1.58× | 2.58× |
| jpeg_decode | `jpeg-decode-progressive-420/pdfc-jpeg` | `jpeg-decode-progressive-420/libjpeg-turbo` | 1.598e+04 | 3.273e+04 | 1 | 2.08× | 1.72× | 2.05× |
| jpeg_decode | `jpeg-decode-restart-420/pdfc-jpeg` | `jpeg-decode-restart-420/libjpeg-turbo` | 7218 | 2.058e+04 | 1 | 2.05× | 1.81× | 2.85× |
| jpeg_decode | `jpeg-decode-thumbnail-1-8/pdfc-jpeg` | `jpeg-decode-thumbnail-1-8/libjpeg-turbo` | 4366 | 8179 | 1 | 1.84× | 1.85× | 1.87× |
| ocr | `ocr-page-14px-sans-lexicon/pdfc-ocr` | `ocr-page-14px-sans-lexicon/tesseract` | 5.792e+05 | 1.115e+06 | 3 | 2.7× | 1.9× | 1.93× |
| ocr | `ocr-page-14px-sans-orientation-cw90/pdfc-ocr` | `ocr-page-14px-sans-orientation-cw90/tesseract` | 1.03e+06 | 1.865e+06 | 2 | 2.14× | 1.74× | 1.81× |
| ocr | `ocr-page-14px-sans/pdfc-ocr` | `ocr-page-14px-sans/tesseract` | 5.762e+05 | 1.1e+06 | 3 | 2.63× | 1.9× | 1.91× |
| ocr | `ocr-page-20px-serif-noisy-rotated/pdfc-ocr` | `ocr-page-20px-serif-noisy-rotated/tesseract` | 5.355e+05 | 9.453e+05 | 3 | 2.57× | 1.76× | 1.77× |
| ocr | `ocr-page-32px-mono/pdfc-ocr` | `ocr-page-32px-mono/tesseract` | 3.592e+05 | 8.167e+05 | 3 | 3.25× | 2.28× | 2.27× |
| pdf | `load-encrypted/aes256-text-400p/pdfc-core` | `load-encrypted/aes256-text-400p/qpdf` | 1118 | 1.324e+04 | 3 | – | – | 11.8× |
| pdf | `load/image-6MiB/pdfc-core` | `load/image-6MiB/qpdf` | 3.352 | 464.1 | 3 | 98.8× | 141× | 138× |
| pdf | `load/text-40p-objstm/pdfc-core` | `load/text-40p-objstm/qpdf` | 31.89 | 82.3 | 3 | 2.09× | 2.05× | 2.58× |
| pdf | `merge-2x/image-6MiB/pdfc-ops` | `merge-2x/image-6MiB/qpdf` | 933.2 | 3.834e+05 | 3 | 533× | 409× | 411× |
| pdf | `merge-2x/text-400p/pdfc-ops` | `merge-2x/text-400p/qpdf` | 2073 | 9693 | 3 | 3.5× | 3.46× | 4.68× |
| pdf | `merge-2x/text-40p-objstm/pdfc-ops` | `merge-2x/text-40p-objstm/qpdf` | 215.3 | 959.7 | 3 | 3.01× | 3.03× | 4.46× |
| pdf | `merge-2x/text-40p/pdfc-ops` | `merge-2x/text-40p/qpdf` | 197.4 | 1001 | 3 | 3.48× | 3.51× | 5.07× |
| pdf | `rotate-90/image-6MiB/pdfc-ops` | `rotate-90/image-6MiB/qpdf` | 469.3 | 1.904e+05 | 3 | 504× | 347× | 406× |
| pdf | `rotate-90/text-400p/pdfc-ops` | `rotate-90/text-400p/qpdf` | 714.5 | 3330 | 3 | 4.09× | 4.15× | 4.66× |
| pdf | `rotate-90/text-40p-objstm/pdfc-ops` | `rotate-90/text-40p-objstm/qpdf` | 76.31 | 387.6 | 3 | 4.39× | 4.07× | 5.08× |
| pdf | `rotate-90/text-40p/pdfc-ops` | `rotate-90/text-40p/qpdf` | 71.69 | 341.2 | 3 | 4.33× | 4.27× | 4.76× |
| pdf | `size-analysis/image-6MiB/pdfc-ops` | `size-analysis/image-6MiB/qpdf` | 3.689 | 483.9 | 3 | 100× | 140× | 131× |
| pdf | `size-analysis/text-400p/pdfc-ops` | `size-analysis/text-400p/qpdf` | 306.6 | 2714 | 3 | 7.49× | 7.83× | 8.85× |
| pdf | `size-analysis/text-40p-objstm/pdfc-ops` | `size-analysis/text-40p-objstm/qpdf` | 36.32 | 248.3 | 3 | 5.33× | 5.22× | 6.84× |
| pdf | `size-analysis/text-40p/pdfc-ops` | `size-analysis/text-40p/qpdf` | 30.73 | 263.3 | 3 | 7.31× | 7.13× | 8.57× |
| png | `apng-encode/rgba8-8x512/default/pdfc-png` | `apng-encode/rgba8-8x512/default/png` | 1.297e+04 | 1.23e+05 | 3 | 8.84× | 8.18× | 9.48× |
| png | `apng-encode/rgba8-8x512/fast/pdfc-png` | `apng-encode/rgba8-8x512/fast/png` | 7841 | 1.377e+04 | 3 | 1.88× | 1.65× | 1.76× |
| png | `png-decode/gray16-photo/pdfc-png` | `png-decode/gray16-photo/png` | 1.368e+04 | 2.257e+04 | 3 | 1.66× | 1.62× | 1.65× |
| png | `png-decode/palette8-screenshot/pdfc-png` | `png-decode/palette8-screenshot/png` | 1922 | 3334 | 3 | 1.67× | 1.69× | 1.73× |
| png | `png-decode/rgb8-photo/pdfc-png` | `png-decode/rgb8-photo/png` | 1.995e+04 | 3.295e+04 | 3 | 1.61× | 1.6× | 1.65× |
| png | `png-decode/rgb8-screenshot/pdfc-png` | `png-decode/rgb8-screenshot/png` | 2730 | 4426 | 3 | 1.65× | 1.63× | 1.62× |
| png | `png-decode/rgba8-photo/pdfc-png` | `png-decode/rgba8-photo/png` | 2.655e+04 | 4.44e+04 | 3 | 1.64× | 1.64× | 1.67× |
| png | `png-decode/rgba8-screenshot/pdfc-png` | `png-decode/rgba8-screenshot/png` | 3043 | 5310 | 3 | 1.81× | 1.77× | 1.75× |
| png | `png-encode/rgb8-photo/default/pdfc-png` | `png-encode/rgb8-photo/default/png` | 1.862e+04 | 1.584e+05 | 3 | 8.57× | 6.73× | 8.51× |
| png | `png-encode/rgb8-photo/fast/pdfc-png` | `png-encode/rgb8-photo/fast/png` | 1.118e+04 | 2.022e+04 | 3 | 1.8× | 1.68× | 1.81× |
| png | `png-encode/rgb8-screenshot/default/pdfc-png` | `png-encode/rgb8-screenshot/default/png` | 2.569e+04 | 4.279e+04 | 3 | 1.53× | 1.35× | 1.67× |
| png | `png-encode/rgb8-screenshot/fast/pdfc-png` | `png-encode/rgb8-screenshot/fast/png` | 6358 | 1.065e+04 | 3 | 1.85× | 1.57× | 1.68× |
| pptx | `pptx-media/pdfc-pptx` | `pptx-media/pptxgenjs` | 1328 | 2.878e+05 | 1 | – | – | 217× |
| pptx | `pptx-table/pdfc-pptx` | `pptx-table/pptxgenjs` | 7441 | 1.466e+05 | 1 | – | – | 19.7× |
| pptx | `pptx-text/pdfc-pptx` | `pptx-text/pptxgenjs` | 3487 | 5.541e+04 | 1 | – | – | 15.9× |
| raster | `blend-luminosity-2000/pdfc-raster` | `blend-luminosity-2000/skia` | 8024 | 2.524e+04 | 3 | 3.02× | 2.6× | 3.15× |
| raster | `blend-multiply-2000/pdfc-raster` | `blend-multiply-2000/skia` | 1842 | 4563 | 3 | 2.6× | 1.38× | 2.48× |
| raster | `blend-normal-2000/pdfc-raster` | `blend-normal-2000/skia` | 1115 | 4156 | 3 | 4.4× | 9.56× | 3.73× |
| raster | `blend-overlay-2000/pdfc-raster` | `blend-overlay-2000/skia` | 3218 | 7064 | 3 | 2.24× | 0.745× | 2.2× |
| raster | `blend-softlight-2000/pdfc-raster` | `blend-softlight-2000/skia` | 9160 | 2.209e+04 | 3 | 2.36× | 2.16× | 2.41× |
| raster | `image-rotated-bilinear-1000/pdfc-raster` | `image-rotated-bilinear-1000/skia` | 1469 | 5305 | 3 | 3.99× | 3.1× | 3.61× |
| raster | `linear-gradient-1000/pdfc-raster` | `linear-gradient-1000/skia` | 2356 | 4164 | 3 | 1.75× | 1.68× | 1.77× |
| raster | `many-small-rects/pdfc-raster` | `many-small-rects/skia` | 2696 | 7319 | 3 | 2.96× | 2.74× | 2.72× |
| raster | `stroke-round-dashed/pdfc-raster` | `stroke-round-dashed/skia` | 175.6 | 2577 | 3 | 15.2× | 15.2× | 14.7× |
| reading | `extract/45-lines/pdfc-text` | `extract/45-lines/pdfium` | 12.57 | 567.5 | 3 | 35.9× | 36.3× | 45.2× |
| reading | `render/images-icc-transparency/pdfc-render` | `render/images-icc-transparency/pdfium` | 6234 | 2.824e+04 | 3 | – | – | 4.53× |
| sanitize | `sanitize-article-100k/pdfc-sanitize` | `sanitize-article-100k/ammonia` | 798.5 | 1848 | 1 | 2.26× | 2.28× | 2.31× |
| sanitize | `sanitize-article-1m/pdfc-sanitize` | `sanitize-article-1m/ammonia` | 8577 | 2.255e+04 | 1 | 2.39× | 2.44× | 2.63× |
| sanitize | `sanitize-hostile-200k/pdfc-sanitize` | `sanitize-hostile-200k/ammonia` | 2404 | 5586 | 1 | 2.35× | 2.33× | 2.32× |
| webp | `webp-anim-encode-lossless/8x512/pdfc-webp` | `webp-anim-encode-lossless/8x512/webp` | 3.198e+05 | 7.707e+05 | 3 | 2.62× | 2.48× | 2.41× |
| webp | `webp-anim-encode-lossy-q75/8x512/pdfc-webp` | `webp-anim-encode-lossy-q75/8x512/webp` | 8.021e+04 | 1.666e+05 | 3 | 2.04× | 2.09× | 2.08× |
| webp | `webp-decode-lossless/photo/pdfc-webp` | `webp-decode-lossless/photo/webp` | 2.01e+04 | 3.584e+04 | 3 | 1.8× | 1.65× | 1.78× |
| webp | `webp-decode-lossless/screen/pdfc-webp` | `webp-decode-lossless/screen/webp` | 4500 | 7844 | 3 | 1.81× | 1.69× | 1.74× |
| webp | `webp-encode-lossless/screen/pdfc-webp` | `webp-encode-lossless/screen/webp` | 2.748e+05 | 5.386e+05 | 3 | 2× | 1.95× | 1.96× |
| webp | `webp-encode-lossy-q75/photo/pdfc-webp` | `webp-encode-lossy-q75/photo/webp` | 6.724e+04 | 1.508e+05 | 3 | 2.14× | 2.21× | 2.24× |
| webp | `webp-encode-lossy-q75/screen/pdfc-webp` | `webp-encode-lossy-q75/screen/webp` | 7.903e+04 | 1.41e+05 | 3 | 1.73× | 1.78× | 1.78× |
| zip | `zip-read-all/pdfc-zip` | `zip-read-all/zip` | 2151 | 4532 | 1 | 2.09× | 1.98× | 2.11× |
| zip | `zip-write-level6/pdfc-zip` | `zip-write-level6/zip` | 5.197e+04 | 1.379e+05 | 1 | 1.8× | 1.81× | 2.65× |

## Notes and reasons

Read these before quoting a row. **Parked** rows are under 1.5× and aren't being worked on until something changes.

- `office/docx/pdfc-office` (2.96e+04×): **Note:** LibreOffice starts a whole office program for each file, and its layout engine does far more. Don't quote this ratio.
- `office/pptx/pdfc-office` (181×): **Note:** LibreOffice starts a whole office program for each file, and its layout engine does far more. Don't quote this ratio.
- `office/xlsx/pdfc-office` (6.51e+03×): **Note:** LibreOffice starts a whole office program for each file, and its layout engine does far more. Don't quote this ratio.
- `hash-4MB/md5/pdfc-crypto` (1.13×): **Parked:** A 4 MB message is one long chain where each step waits for the one before. OpenSSL already runs close to the fastest that chain can go on this chip, so about 1.1x is the ceiling. Beating it by 1.5x needs hashing several messages at once, which is a new API.
- `hash-4MB/sha1/pdfc-crypto` (1.22×): **Parked:** Both sides use the processor's SHA instructions, and what is left is the time one instruction waits for the one before it.
- `hash-4MB/sha256/pdfc-crypto` (1.03×): **Parked:** Both sides use the chip's SHA instructions, and ours is within 5-10% of a loop that does nothing but those instructions. The ceiling is about 1.05-1.15x for one message.
- `hash-4MB/sha3-256/pdfc-crypto` (1.46×): **Parked:** Just under the line. Each of the 24 rounds waits for the one before it, so more registers don't help.
- `hash-4MB/sha512/pdfc-crypto` (0.842×): **Parked:** A bare loop of only SHA-512's 80 rounds, with nothing else, is already about as slow as OpenSSL's whole hash, so even a perfect version tops out near 1.1x. Ours is still 15-20% behind OpenSSL on this chip.
- `signature-verify/ed25519/pdfc-crypto` (2.28×): **Note:** The Rust crate ed25519-dalek is about 1.1× as fast as us.
- `text-string-decode/pdfdoc/pdfc-encoding` (1.98×): **Note:** encoding_rs has no PDFDocEncoding, so it decodes windows-1252 here, which is nearly the same table.
- `utf8-decode/ascii/pdfc-encoding` (2.11×): **Note:** The benchmark's input buffer starts 16 bytes past a cache line, which slows encoding_rs (its checker doesn't align its reads) but not us. On aligned input this row is about 1.41-1.46x, which is close to what one core can do.
- `utf8-decode/mixed/pdfc-encoding` (1.89×): **Note:** Uses AVX-512. One of the three runs gave only 1.06x: our times in that run were split between about 42 µs and 81 µs, so this row is unstable and the cause isn't known yet. On chips with only AVX2 it is about level with encoding_rs (0.99x).
- `utf8-validate/ascii/pdfc-encoding` (2.09×): **Note:** simdutf, which is faster than encoding_rs here, is level with us: see UPSTREAM.md.
- `jbig2/arith-generic/pdfc-jbig2` (1.11×): **Parked:** The per-pixel decode needs more live values than x86 has registers, so about a third of the loop's instructions touch the stack (87 instructions per pixel vs hayro's 68). Four rewrites were tried and none helped.
- `jbig2/symbol-text/pdfc-jbig2` (1.06×): **Parked:** Same per-pixel decode as the generic row. Four rewrites were tried and none helped.
- `shape/arabic/pdfc-shape` (1.4×): **Parked:** Each call takes well under a microsecond, so runs swing: 1.28-1.35x across three runs.
- `shape/bidi/pdfc-shape` (1.38×): **Parked:** Close to the goal and noisy from run to run; no further change was found that clearly helped.
- `shape/latin/pdfc-shape` (0.93×): **Parked:** The remaining cost is spread over many small steps, none over about 15%. Reaching 1.5x needs roughly 40% fewer instructions per call, for example decoded mark and anchor arrays and a combined fast path for short runs.
- `shape/marks-arabic/pdfc-shape` (0.912×): **Parked:** Same as shape/latin: no single hot spot is left.
- `shape/marks-latin/pdfc-shape` (0.918×): **Parked:** Same as shape/latin: no single hot spot is left.
- `font-layout/cff-inter/pdfc-font` (1.47×): **Parked:** 1.01-1.38x across three runs. Most of what's left is pair kerning and chained-context rules.
- `font-layout/truetype-dejavu/pdfc-font` (1.25×): **Parked:** What's left is pair kerning (about 13M instructions), one chained-context rule (6.7M) and character mapping (4M). HarfRust, the Rust port of HarfBuzz, is about as fast as we are here.
- `http-keepalive/pdfc-http/small-response` (1.18e+03×): **Note:** hyper took about 44 ms per request in this Linux run (it was about 51 µs on the Mac), which points to a networking delay on this machine rather than hyper's own speed. The cause wasn't confirmed, so don't quote this ratio.
- `jpeg-decode-baseline-420/pdfc-jpeg` (2.82×): **Note:** pdf-common decodes large images on several cores by default; libjpeg-turbo uses one. On one core it is 0.60-0.97x by libjpeg-turbo's own benchmark.
- `jpeg-decode-progressive-420/pdfc-jpeg` (2.05×): **Note:** Decodes different parts of a progressive file on several cores; libjpeg-turbo uses one.
- `ocr-page-14px-sans/pdfc-ocr` (1.91×): **Note:** The fast path uses AVX-512 VNNI. On chips with only AVX2 the gain is smaller; on Apple Silicon these rows still need NEON kernels.
- `load-encrypted/aes128-text-400p/pdfc-core` (1.23×): **Parked:** Twice as fast as in 0.2.0. qpdf decrypts each object when it's first used, pdf-common decrypts and reads everything at once.
- `load-encrypted/aes256-text-400p/pdfc-core` (11.8×): **Note:** The gap is far bigger than for AES-128, and the cause wasn't looked into, so don't quote this ratio on its own.
- `load-encrypted/rc4-128-text-400p/pdfc-core` (0.891×): **Parked:** Twice as fast as in 0.2.0. qpdf decrypts each object when it's first used, pdf-common decrypts and reads everything at once. RC4 itself works one byte after the other.
- `load/image-6MiB/pdfc-core` (138×): **Note:** This file is mostly one large image. The gap is far bigger than on text files, so it probably reflects how much work each library does with that image rather than raw speed. It wasn't investigated, so don't quote this ratio on its own.
- `load/text-400p/pdfc-core` (0.706×): **Parked:** Same reason as the 40-page row: qpdf opens lazily, pdf-common parses everything at once. Needs an API change to fix.
- `load/text-40p/pdfc-core` (0.955×): **Parked:** qpdf only reads the file's index when it opens a PDF and parses each object later, when it's first used. pdf-common builds every object up front. Allocating memory for those objects alone uses most of the time budget, so reaching 1.5x needs a lazy document or names that borrow from the file, which changes the public API.
- `merge-2x/image-6MiB/pdfc-ops` (411×): **Note:** This file is mostly one large image. The gap is far bigger than on text files, so it probably reflects how much work each library does with that image rather than raw speed. It wasn't investigated, so don't quote this ratio on its own.
- `rotate-90/image-6MiB/pdfc-ops` (406×): **Note:** This file is mostly one large image. The gap is far bigger than on text files, so it probably reflects how much work each library does with that image rather than raw speed. It wasn't investigated, so don't quote this ratio on its own.
- `size-analysis/image-6MiB/pdfc-ops` (131×): **Note:** This file is mostly one large image. The gap is far bigger than on text files, so it probably reflects how much work each library does with that image rather than raw speed. It wasn't investigated, so don't quote this ratio on its own.
- `png-decode/rgb8-photo-interlaced/pdfc-png` (1.47×): **Parked:** Right at the line: 1.44-1.60x across three runs, 1.62x the night before. Our time did not grow.
- `clip-then-fill/pdfc-raster` (0.871×): **Parked:** Same path-filling code as the glyph rows; faster code would change output bytes.
- `fill-glyphs-evenodd/pdfc-raster` (0.904×): **Parked:** Same as fill-glyphs-nonzero: exact overlap coverage; faster code would change output bytes.
- `fill-glyphs-nonzero/pdfc-raster` (0.736×): **Parked:** pdf-common computes exact coverage where a glyph's outlines overlap inside a pixel; Skia doesn't. Any real speedup here changes some output bytes, which this work wasn't allowed to do. It needs a decision to accept slightly different pixels.
- `render/Courier/PDFium/pdfc-render` (0.297×): **Note:** Fonts: Liberation Mono stands in for Courier New on Linux, for both engines. **Parked:** Same as the Helvetica page: glyph rasterization dominates.
- `render/Helvetica/PDFium/pdfc-render` (0.331×): **Note:** Fonts: Liberation Sans stands in for Arial on Linux, for both engines. PDFium runs through pypdfium2 in a separate process that times itself. **Parked:** About 60% of the time is rasterizing glyphs in pdfc-raster. Keeping output identical forces about 428 glyph rasterizations per page. A glyph cache kept between pages would help (estimated 0.3x to 0.5x) but adds process-wide state and needs a maintainer decision.
- `render/Times-Roman/PDFium/pdfc-render` (0.301×): **Note:** Fonts: Liberation Serif stands in for Times New Roman on Linux, for both engines. **Parked:** Same as the Helvetica page: glyph rasterization dominates.
- `render/grid-900/pdfc-render` (0.968×): **Parked:** About half of what's left is in pdfc-raster: setting up a blank 2 MB canvas and filling 900 rectangles.
- `render/images-icc-transparency/pdfc-render` (4.53×): **Note:** 4 of 501,000 pixels differ by one level from 0.2.0.
- `walk/grid-900/pdfc-content` (1.12×): **Parked:** Decompressing the page is about a fifth of the work and reading the instructions about half. The next step would be an AVX2 tokenizer, the first unsafe code in pdfc-content, so it was left for a decision. PDFium's number here excludes parsing, which it does when the page loads, before the timer starts.
- `webp-anim-stream-decode-lossless/8x512/pdfc-webp` (1.47×): **Parked:** 1.48-1.51x across runs; each 512x512 frame is too small for the second thread.
- `webp-anim-stream-decode-lossy/8x512/pdfc-webp` (1.1×): **Parked:** Each 512x512 frame is too small for the second thread, and token reading is the bottleneck.
- `webp-decode-lossless/photo/pdfc-webp` (1.78×): **Note:** Uses two threads for frames of half a megapixel or more; libwebp's simple API uses one.
- `webp-decode-lossless/screen/pdfc-webp` (1.74×): **Note:** Uses two threads for frames of half a megapixel or more; libwebp's simple API uses one.
- `webp-decode-lossy/photo/pdfc-webp` (1.43×): **Note:** Uses two threads for frames of half a megapixel or more; libwebp's simple API uses one. **Parked:** 1.11-1.42x even with the second thread. On one thread it is about level with libwebp; the token reader is the bottleneck.
- `webp-decode-lossy/screen/pdfc-webp` (1.41×): **Note:** Uses two threads for frames of half a megapixel or more; libwebp's simple API uses one. **Parked:** Reading the compressed tokens is one long chain of dependent decisions and is now the bottleneck; our token reader costs about the same as libwebp's.
- `webp-encode-lossless/photo/pdfc-webp` (1.02×): **Parked:** The lossless encoder wasn't worked on in this round.

## Not measured on this machine

- Indic shaping rows (Bengali, Devanagari, Gujarati, Gurmukhi): they use macOS system fonts.
- LibreOffice is Ubuntu's 24.2.7, not the 26.8.3 that REFERENCES.md names.
- Font pages use Liberation Sans, Serif and Mono in place of Arial, Times New Roman and Courier New, for both engines.
- Fonts for the font and engines groups are the Ubuntu packages (DejaVu Sans 2.37, Inter 4.0); the pinned files named in engines.md weren't available.
- 26 rows keep their times from the run of the night before, at `d0b475f`, because their references were not on the machine any more: the OCR, Office and PDF/UA rows other than `ua-create`, the rows against pdf-lib, pptxgenjs and Ghostscript, and the three font pages against PDFium.
- The raster rows include the change to blending that was merged together with these tables.
