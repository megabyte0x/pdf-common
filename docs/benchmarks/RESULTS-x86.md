# Results on Intel Xeon @ 2.30 GHz (family 6 model 167; AVX-512, VNNI, SHA, VAES), 4 vCPUs in a cloud VM, 15 GB RAM, Ubuntu 24.04, x86-64

Measured on 2026-12-31 and 2027-01-01 at commit `d0b475f`, Rust 1.100.1, built with `--features industry-refs`.
Speedup is the reference's median time divided by ours. **Runs** is how many full runs the time is the median of.
**0.1.0** is the same race on the same machine with the code of `a25dfcb`, in shorter runs. **Dec 23** is an earlier run on another machine: 2026-12-23, commit `f342fee`, a 2.10 GHz Xeon of another model, so small differences mean nothing.

## Below 1.5× (48)

| Group | pdf-common | Reference | Ours µs | Reference µs | Runs | Dec 23 | 0.1.0 | Speedup |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| accessibility | `ua-create/report-1p/pdfc-build` | `ua-create/report-1p/krilla` | 572.8 | 776.4 | 3 | – | – | 1.36× |
| crypto | `hash-4MB/md5/pdfc-crypto` | `hash-4MB/md5/openssl` | 4431 | 5006 | 3 | 1.16× | 1.13× | 1.13× |
| crypto | `hash-4MB/sha1/pdfc-crypto` | `hash-4MB/sha1/openssl` | 7640 | 2030 | 3 | – | – | 0.266× |
| crypto | `hash-4MB/sha256/pdfc-crypto` | `hash-4MB/sha256/openssl` | 2272 | 2276 | 3 | 1.02× | 1× | 1× |
| crypto | `hash-4MB/sha3-256/pdfc-crypto` | `hash-4MB/sha3-256/openssl` | 1e+04 | 7847 | 3 | – | – | 0.784× |
| crypto | `hash-4MB/sha512/pdfc-crypto` | `hash-4MB/sha512/openssl` | 6196 | 5167 | 3 | 0.828× | 0.838× | 0.834× |
| crypto | `signature-verify/ecdsa-p256/pdfc-crypto` | `signature-verify/ecdsa-p256/openssl` | 124.8 | 62.91 | 3 | – | – | 0.504× |
| crypto | `signature-verify/ecdsa-p384/pdfc-crypto` | `signature-verify/ecdsa-p384/openssl` | 385.9 | 485.6 | 3 | – | – | 1.26× |
| crypto | `signature-verify/ed25519/pdfc-crypto` | `signature-verify/ed25519/openssl` | 81.79 | 84.31 | 3 | – | – | 1.03× |
| crypto | `signature-verify/ed448/pdfc-crypto` | `signature-verify/ed448/openssl` | 372.2 | 156.4 | 3 | – | – | 0.42× |
| crypto | `signature-verify/rsa2048-pkcs1/pdfc-crypto` | `signature-verify/rsa2048-pkcs1/openssl` | 28.39 | 16.49 | 3 | – | – | 0.581× |
| crypto | `signature-verify/rsa2048-pss/pdfc-crypto` | `signature-verify/rsa2048-pss/openssl` | 29.43 | 18.56 | 3 | – | – | 0.631× |
| encoding | `text-string-decode/pdfdoc/pdfc-encoding` | `text-string-decode/pdfdoc/encoding_rs` | 511.9 | 320.9 | 3 | – | – | 0.627× |
| encoding | `text-string-decode/utf16be/pdfc-encoding` | `text-string-decode/utf16be/encoding_rs` | 374.2 | 317.2 | 3 | – | – | 0.848× |
| encoding | `text-string-decode/utf8/pdfc-encoding` | `text-string-decode/utf8/encoding_rs` | 428.6 | 282 | 3 | – | – | 0.658× |
| engines | `icc-cmyk/lut8/pdfc-color` | `icc-cmyk/lut8/lcms2` | 81.57 | 113.5 | 3 | 2.35× | 1.93× | 1.39× |
| engines | `icc-lut/rgb-lut16/pdfc-color` | `icc-lut/rgb-lut16/lcms2` | 58.68 | 87.25 | 3 | 1.78× | 1.49× | 1.49× |
| engines | `icc-lut/rgb-mab/pdfc-color` | `icc-lut/rgb-mab/lcms2` | 61.04 | 89.92 | 3 | 1.72× | 1.46× | 1.47× |
| engines | `jbig2/arith-generic/pdfc-jbig2` | `jbig2/arith-generic/hayro-jbig2` | 146.7 | 162.3 | 3 | 1.14× | 1.08× | 1.11× |
| engines | `jbig2/symbol-text/pdfc-jbig2` | `jbig2/symbol-text/hayro-jbig2` | 54.88 | 57.9 | 3 | 1.07× | 1.06× | 1.06× |
| engines | `shape/arabic/pdfc-shape` | `shape/arabic/harfbuzz` | 0.3715 | 0.5007 | 3 | 1.46× | 1.37× | 1.35× |
| engines | `shape/bidi/pdfc-shape` | `shape/bidi/harfbuzz` | 1.081 | 1.563 | 3 | 1.4× | 1.42× | 1.45× |
| engines | `shape/latin/pdfc-shape` | `shape/latin/harfbuzz` | 1.095 | 1.031 | 3 | 1.01× | 0.974× | 0.941× |
| engines | `shape/marks-arabic/pdfc-shape` | `shape/marks-arabic/harfbuzz` | 2.377 | 2.21 | 3 | 0.984× | 0.92× | 0.93× |
| engines | `shape/marks-latin/pdfc-shape` | `shape/marks-latin/harfbuzz` | 1.87 | 1.71 | 3 | 0.943× | 0.938× | 0.915× |
| font | `font-layout/cff-inter/pdfc-font` | `font-layout/cff-inter/harfbuzz` | 8960 | 1.173e+04 | 3 | 1.44× | 1.41× | 1.31× |
| font | `font-layout/truetype-dejavu/pdfc-font` | `font-layout/truetype-dejavu/harfbuzz` | 4863 | 5744 | 3 | 1.22× | 1.21× | 1.18× |
| pdf | `load-encrypted/aes128-text-400p/pdfc-core` | `load-encrypted/aes128-text-400p/qpdf` | 682.8 | 451.1 | 3 | – | – | 0.661× |
| pdf | `load-encrypted/rc4-128-text-400p/pdfc-core` | `load-encrypted/rc4-128-text-400p/qpdf` | 922.4 | 451.6 | 3 | – | – | 0.49× |
| pdf | `load/text-400p/pdfc-core` | `load/text-400p/qpdf` | 363.8 | 244.7 | 3 | 0.631× | 0.648× | 0.673× |
| pdf | `load/text-40p/pdfc-core` | `load/text-40p/qpdf` | 28.57 | 27.85 | 3 | 0.83× | 0.821× | 0.975× |
| png | `png-encode/rgb8-screenshot/default/pdfc-png` | `png-encode/rgb8-screenshot/default/png` | 3.385e+04 | 4.729e+04 | 3 | 1.53× | 1.35× | 1.4× |
| raster | `blend-multiply-2000/pdfc-raster` | `blend-multiply-2000/skia` | 9071 | 1.154e+04 | 3 | 2.6× | 1.38× | 1.27× |
| raster | `blend-overlay-2000/pdfc-raster` | `blend-overlay-2000/skia` | 1.438e+04 | 1.033e+04 | 3 | 2.24× | 0.745× | 0.719× |
| raster | `clip-then-fill/pdfc-raster` | `clip-then-fill/skia` | 2098 | 1809 | 3 | 0.873× | 0.893× | 0.862× |
| raster | `fill-glyphs-evenodd/pdfc-raster` | `fill-glyphs-evenodd/skia` | 1.045e+04 | 9464 | 3 | 0.909× | 0.907× | 0.905× |
| raster | `fill-glyphs-nonzero/pdfc-raster` | `fill-glyphs-nonzero/skia` | 9483 | 6866 | 3 | 0.73× | 0.738× | 0.724× |
| reading | `render/Courier/PDFium/pdfc-render` | `render/Courier/PDFium/PDFium` | 4021 | 1196 | 3 | 0.272× | 0.307× | 0.297× |
| reading | `render/Helvetica/PDFium/pdfc-render` | `render/Helvetica/PDFium/PDFium` | 3748 | 1242 | 3 | 0.312× | 0.337× | 0.331× |
| reading | `render/Times-Roman/PDFium/pdfc-render` | `render/Times-Roman/PDFium/PDFium` | 3996 | 1203 | 3 | 0.281× | 0.303× | 0.301× |
| reading | `render/grid-900/pdfc-render` | `render/grid-900/pdfium` | 444.4 | 447.3 | 3 | 0.886× | 0.936× | 1.01× |
| reading | `render/images-icc-transparency/pdfc-render` | `render/images-icc-transparency/pdfium` | 3.994e+04 | 2.696e+04 | 3 | – | – | 0.675× |
| reading | `walk/grid-900/pdfc-content` | `walk/grid-900/pdfium` | 86.01 | 93.97 | 3 | 1.04× | 0.994× | 1.09× |
| webp | `webp-anim-stream-decode-lossless/8x512/pdfc-webp` | `webp-anim-stream-decode-lossless/8x512/webp` | 2.501e+04 | 3.712e+04 | 3 | 1.48× | 1.49× | 1.48× |
| webp | `webp-anim-stream-decode-lossy/8x512/pdfc-webp` | `webp-anim-stream-decode-lossy/8x512/webp` | 1.457e+04 | 1.601e+04 | 3 | 1.09× | 1.1× | 1.1× |
| webp | `webp-decode-lossy/photo/pdfc-webp` | `webp-decode-lossy/photo/webp` | 1.035e+04 | 1.161e+04 | 3 | 1.44× | 1.28× | 1.12× |
| webp | `webp-decode-lossy/screen/pdfc-webp` | `webp-decode-lossy/screen/webp` | 1.332e+04 | 1.822e+04 | 3 | 1.44× | 1.39× | 1.37× |
| webp | `webp-encode-lossless/photo/pdfc-webp` | `webp-encode-lossless/photo/webp` | 6.705e+05 | 6.607e+05 | 3 | 1.11× | 1.07× | 0.985× |

## At least 1.5× (145)

| Group | pdf-common | Reference | Ours µs | Reference µs | Runs | Dec 23 | 0.1.0 | Speedup |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| accessibility | `check-ua1/krilla-20p/pdfc-ua` | `check-ua1/krilla-20p/verapdf` | 3918 | 1.501e+05 | 3 | – | – | 38.3× |
| accessibility | `check-ua1/report-200p/pdfc-ua` | `check-ua1/report-200p/verapdf` | 3.604e+04 | 1.49e+06 | 3 | – | – | 41.4× |
| accessibility | `check-ua1/report-20p/pdfc-ua` | `check-ua1/report-20p/verapdf` | 3479 | 1.332e+05 | 3 | – | – | 38.3× |
| accessibility | `check-ua2/report-20p/pdfc-ua` | `check-ua2/report-20p/verapdf` | 3660 | 1.679e+05 | 3 | – | – | 45.9× |
| accessibility | `ua-create/report-200p/pdfc-build` | `ua-create/report-200p/krilla` | 4.099e+04 | 7.96e+04 | 3 | – | – | 1.94× |
| accessibility | `ua-create/report-20p/pdfc-build` | `ua-create/report-20p/krilla` | 3993 | 8212 | 3 | – | – | 2.06× |
| accessibility | `ua-extract/100-of-200p/pdfc-ops` | `ua-extract/100-of-200p/pdfbox` | 2.89e+04 | 9.203e+04 | 3 | – | – | 3.18× |
| accessibility | `ua-merge/20x20p/pdfc-ops` | `ua-merge/20x20p/pdfbox` | 6.628e+04 | 2.04e+05 | 3 | – | – | 3.08× |
| accessibility | `ua-merge/2x20p/pdfc-ops` | `ua-merge/2x20p/pdfbox` | 6101 | 1.693e+04 | 3 | – | – | 2.78× |
| accessibility | `ua-read-tree/200p/pdfc-ua` | `ua-read-tree/200p/pdfbox` | 1.025e+04 | 4.872e+04 | 3 | – | – | 4.75× |
| accessibility | `ua-split/200p/pdfc-ops` | `ua-split/200p/pdfbox` | 6.169e+04 | 3.994e+05 | 3 | – | – | 6.47× |
| accessibility | `ua-split/20p/pdfc-ops` | `ua-split/20p/pdfbox` | 4912 | 1.41e+04 | 3 | – | – | 2.87× |
| creation | `build/text-20p/pdfc-build` | `build/text-20p/pdf-lib` | 456 | 2.961e+04 | 3 | – | – | 64.9× |
| creation | `compress/at-dpi/pdfc-compress` | `compress/at-dpi/gs` | 4057 | 4.798e+04 | 3 | – | – | 11.8× |
| creation | `compress/downsample/pdfc-compress` | `compress/downsample/gs` | 5118 | 7.182e+04 | 3 | – | – | 14× |
| creation | `compress/lossless/pdfc-compress` | `compress/lossless/lopdf` | 3.945e+04 | 7.615e+04 | 3 | – | – | 1.93× |
| creation | `office/docx/pdfc-office` | `office/docx/LibreOffice` | 48.3 | 1.026e+06 | 3 | – | – | 2.13e+04× |
| creation | `office/pptx/pdfc-office` | `office/pptx/LibreOffice` | 7550 | 8.814e+05 | 3 | – | – | 117× |
| creation | `office/xlsx/pdfc-office` | `office/xlsx/LibreOffice` | 114.1 | 5.938e+05 | 3 | – | – | 5.2e+03× |
| crypto | `aes256-cbc-decrypt-1MB/pdfc-crypto` | `aes256-cbc-decrypt-1MB/openssl` | 64.3 | 149.7 | 3 | 2.28× | 2.3× | 2.33× |
| editing | `delete-every-other/text-400p/pdfc-ops` | `delete-every-other/text-400p/qpdf` | 706.2 | 3106 | 3 | 3.93× | 4.13× | 4.4× |
| editing | `encrypt-aes256/text-400p/pdfc-ops` | `encrypt-aes256/text-400p/qpdf` | 1985 | 1.704e+04 | 3 | 8.82× | 7.45× | 8.58× |
| editing | `extract-100/text-400p/pdfc-ops` | `extract-100/text-400p/qpdf` | 633.7 | 2829 | 3 | 3.83× | 4.01× | 4.46× |
| editing | `n-up-4/text-400p/pdfc-ops` | `n-up-4/text-400p/pdf-lib` | 1556 | 1.448e+05 | 3 | – | – | 93× |
| editing | `overlay-pages/text-400p/pdfc-ops` | `overlay-pages/text-400p/qpdf` | 3958 | 4.654e+04 | 3 | – | – | 11.8× |
| editing | `split-ranges-4x100/text-400p/pdfc-ops` | `split-ranges-4x100/text-400p/qpdf` | 1343 | 1.167e+04 | 3 | – | – | 8.69× |
| editing | `split-singles/text-400p/pdfc-ops` | `split-singles/text-400p/qpdf` | 5400 | 1.124e+04 | 3 | 2.02× | 2.12× | 2.08× |
| editing | `stamp-text/text-400p/pdfc-ops` | `stamp-text/text-400p/pdf-lib` | 1343 | 1.811e+05 | 3 | – | – | 135× |
| encoding | `gbk-decode/chinese/pdfc-encoding` | `gbk-decode/chinese/encoding_rs` | 889.3 | 1418 | 3 | 1.61× | 1.58× | 1.59× |
| encoding | `password-prepare/ascii/pdfc-encoding` | `password-prepare/ascii/stringprep` | 37.77 | 80.5 | 3 | – | – | 2.13× |
| encoding | `password-prepare/latin/pdfc-encoding` | `password-prepare/latin/stringprep` | 51.69 | 442.8 | 3 | – | – | 8.57× |
| encoding | `shift_jis-decode/japanese/pdfc-encoding` | `shift_jis-decode/japanese/encoding_rs` | 895.3 | 4012 | 3 | 4.91× | 4.55× | 4.48× |
| encoding | `utf16be-decode/ascii/pdfc-encoding` | `utf16be-decode/ascii/encoding_rs` | 139.9 | 470.7 | 3 | 5.09× | 3.31× | 3.36× |
| encoding | `utf16be-decode/mixed/pdfc-encoding` | `utf16be-decode/mixed/encoding_rs` | 117.1 | 606.9 | 3 | 4.97× | 4.92× | 5.18× |
| encoding | `utf8-decode/ascii/pdfc-encoding` | `utf8-decode/ascii/encoding_rs` | 6.199 | 12.93 | 3 | 1.41× | 2.08× | 2.09× |
| encoding | `utf8-decode/mixed-malformed/pdfc-encoding` | `utf8-decode/mixed-malformed/encoding_rs` | 376 | 1448 | 3 | 3.73× | 3.71× | 3.85× |
| encoding | `utf8-decode/mixed/pdfc-encoding` | `utf8-decode/mixed/encoding_rs` | 34.12 | 63.77 | 3 | 1.82× | 1.86× | 1.87× |
| encoding | `utf8-validate/ascii/pdfc-encoding` | `utf8-validate/ascii/encoding_rs` | 6.167 | 12.99 | 3 | 1.39× | 2.1× | 2.11× |
| encoding | `utf8-validate/mixed/pdfc-encoding` | `utf8-validate/mixed/encoding_rs` | 34.16 | 63.66 | 3 | 1.84× | 1.87× | 1.86× |
| encoding | `windows-1252-decode/latin/pdfc-encoding` | `windows-1252-decode/latin/encoding_rs` | 335.7 | 1200 | 3 | 3.64× | 3.6× | 3.58× |
| encoding | `windows-1252-encode/latin/pdfc-encoding` | `windows-1252-encode/latin/encoding_rs` | 293.2 | 1269 | 3 | 4.89× | 4.1× | 4.33× |
| engines | `ccitt/g3-2701x210/pdfc-ccitt` | `ccitt/g3-2701x210/fax` | 6.495 | 12.53 | 3 | 2.01× | 1.94× | 1.93× |
| engines | `ccitt/g4-2701x210/pdfc-ccitt` | `ccitt/g4-2701x210/fax` | 4.509 | 7.146 | 3 | 1.67× | 1.64× | 1.58× |
| engines | `icc-cmyk/lut16/pdfc-color` | `icc-cmyk/lut16/lcms2` | 56.3 | 108.8 | 3 | 2.32× | 2.16× | 1.93× |
| engines | `icc-cmyk/mab/pdfc-color` | `icc-cmyk/mab/lcms2` | 47.78 | 107.8 | 3 | 2.74× | 2.3× | 2.26× |
| engines | `icc-rgb/v2/pdfc-color` | `icc-rgb/v2/lcms2` | 10.84 | 30.84 | 3 | 2.76× | 2.75× | 2.85× |
| engines | `icc-rgb/v4/pdfc-color` | `icc-rgb/v4/lcms2` | 11.09 | 30.46 | 3 | 2.79× | 2.71× | 2.75× |
| engines | `jbig2/mmr-overlap/pdfc-jbig2` | `jbig2/mmr-overlap/hayro-jbig2` | 35.48 | 298.9 | 3 | 8.73× | 7.94× | 8.42× |
| engines | `jbig2/mmr-single/pdfc-jbig2` | `jbig2/mmr-single/hayro-jbig2` | 9.946 | 40.37 | 3 | 4.45× | 4.06× | 4.06× |
| engines | `jpx/j2k-119x101/pdfc-jpx` | `jpx/j2k-119x101/hayro-jpeg2000` | 698.5 | 1993 | 3 | 2.98× | 2.9× | 2.85× |
| engines | `jpx/jp2-64x64/pdfc-jpx` | `jpx/jp2-64x64/hayro-jpeg2000` | 202.1 | 453.4 | 3 | 2.46× | 2.31× | 2.24× |
| engines | `jpx/rgb-53-128x128/pdfc-jpx` | `jpx/rgb-53-128x128/hayro-jpeg2000` | 2905 | 5729 | 3 | 2.02× | 2× | 1.97× |
| engines | `jpx/rgb-97-128x128/pdfc-jpx` | `jpx/rgb-97-128x128/hayro-jpeg2000` | 2804 | 5293 | 3 | 1.89× | 1.94× | 1.89× |
| engines | `lab/d50/pdfc-color` | `lab/d50/lcms2` | 32.55 | 87.29 | 3 | 2.57× | 2.75× | 2.68× |
| flate | `adler32/4MB/pdfc-flate` | `adler32/4MB/zlib` | 218.6 | 1222 | 1 | 9.47× | 8.22× | 5.59× |
| flate | `crc32/4MB/pdfc-flate` | `crc32/4MB/zlib` | 145.3 | 801.1 | 1 | 7.23× | 8.04× | 5.51× |
| flate | `zlib-compress/content-stream-2MB/pdfc-flate/1` | `zlib-compress/content-stream-2MB/zlib/1` | 2140 | 7548 | 1 | 3.61× | 3.57× | 3.53× |
| flate | `zlib-compress/content-stream-2MB/pdfc-flate/6` | `zlib-compress/content-stream-2MB/zlib/6` | 1.58e+04 | 2.406e+04 | 1 | 1.5× | 1.52× | 1.52× |
| flate | `zlib-compress/content-stream-2MB/pdfc-flate/9` | `zlib-compress/content-stream-2MB/zlib/9` | 2.537e+04 | 1.461e+05 | 1 | 5.02× | 5.17× | 5.76× |
| flate | `zlib-compress/random-4MB/pdfc-flate/1` | `zlib-compress/random-4MB/zlib/1` | 6968 | 7.528e+04 | 1 | 12.4× | 7.7× | 10.8× |
| flate | `zlib-compress/random-4MB/pdfc-flate/6` | `zlib-compress/random-4MB/zlib/6` | 8872 | 7.721e+04 | 1 | 10.5× | 8.17× | 8.7× |
| flate | `zlib-compress/random-4MB/pdfc-flate/9` | `zlib-compress/random-4MB/zlib/9` | 8908 | 7.701e+04 | 1 | 10.3× | 8.29× | 8.64× |
| flate | `zlib-compress/text-4MB/pdfc-flate/1` | `zlib-compress/text-4MB/zlib/1` | 7699 | 2.89e+04 | 1 | 3.9× | 3.79× | 3.75× |
| flate | `zlib-compress/text-4MB/pdfc-flate/6` | `zlib-compress/text-4MB/zlib/6` | 7.214e+04 | 1.751e+05 | 1 | 2.36× | 2.43× | 2.43× |
| flate | `zlib-compress/text-4MB/pdfc-flate/9` | `zlib-compress/text-4MB/zlib/9` | 1.288e+05 | 4.156e+05 | 1 | 3.12× | 3.13× | 3.23× |
| flate | `zlib-decompress/content-stream-2MB/pdfc-flate` | `zlib-decompress/content-stream-2MB/zlib` | 894.5 | 2596 | 1 | 3.11× | 3.13× | 2.9× |
| flate | `zlib-decompress/random-4MB/pdfc-flate` | `zlib-decompress/random-4MB/zlib` | 423.1 | 1636 | 1 | 5.1× | 4.35× | 3.87× |
| flate | `zlib-decompress/text-4MB/pdfc-flate` | `zlib-decompress/text-4MB/zlib` | 2127 | 8285 | 1 | 4.01× | 3.94× | 3.89× |
| font | `font-outlines/cff-inter/pdfc-font` | `font-outlines/cff-inter/freetype` | 1265 | 7977 | 3 | 6.48× | 5.9× | 6.31× |
| font | `font-outlines/truetype-dejavu/pdfc-font` | `font-outlines/truetype-dejavu/freetype` | 1689 | 3275 | 3 | 1.92× | 1.9× | 1.94× |
| font | `font-parse-cmap/cff-inter/pdfc-font` | `font-parse-cmap/cff-inter/freetype` | 236 | 1592 | 3 | 8.88× | 8.67× | 6.75× |
| font | `font-parse-cmap/truetype-dejavu/pdfc-font` | `font-parse-cmap/truetype-dejavu/freetype` | 206 | 982.9 | 3 | 5.55× | 5.68× | 4.77× |
| font | `font-subset/cff-inter/pdfc-font` | `font-subset/cff-inter/hb-subset` | 118.8 | 1081 | 3 | 8.97× | 9.12× | 9.1× |
| font | `font-subset/truetype-dejavu/pdfc-font` | `font-subset/truetype-dejavu/hb-subset` | 32.53 | 479.1 | 3 | 14.1× | 14.1× | 14.7× |
| http | `http-concurrent/pdfc-http/64-connections` | `http-concurrent/hyper/64-connections` | 1401 | 7426 | 1 | 5.7× | 5.1× | 5.3× |
| http | `http-keepalive/pdfc-http/small-response` | `http-keepalive/hyper/small-response` | 38.65 | 4.4e+04 | 1 | 1.15e+03× | 1.21e+03× | 1.14e+03× |
| http | `http-parse/pdfc-http/browser-get-13-headers` | `http-parse/hyper/browser-get-13-headers` | 0.2988 | 0.9293 | 1 | 3.54× | 3.15× | 3.11× |
| http | `http-static/pdfc-http/1mb-file` | `http-static/hyper/1mb-file` | 291.9 | 484.4 | 1 | 2.54× | 1.62× | 1.66× |
| jpeg | `jpeg-encode-letter-200dpi/pdfc-jpeg/65` | `jpeg-encode-letter-200dpi/libjpeg-turbo/65` | 1.349e+04 | 2.067e+04 | 3 | 1.37× | 1.53× | 1.53× |
| jpeg | `jpeg-encode-letter-200dpi/pdfc-jpeg/85` | `jpeg-encode-letter-200dpi/libjpeg-turbo/85` | 1.855e+04 | 3.295e+04 | 3 | 1.62× | 1.64× | 1.78× |
| jpeg | `jpeg-encode-letter-200dpi/pdfc-jpeg/97` | `jpeg-encode-letter-200dpi/libjpeg-turbo/97` | 5.198e+04 | 9.705e+04 | 3 | 1.69× | 1.58× | 1.87× |
| jpeg | `jpeg-encode-progressive-letter-200dpi/pdfc-jpeg/65` | `jpeg-encode-progressive-letter-200dpi/libjpeg-turbo/65` | 1.765e+04 | 4.237e+04 | 3 | 2.2× | 3.05× | 2.4× |
| jpeg | `jpeg-encode-progressive-letter-200dpi/pdfc-jpeg/85` | `jpeg-encode-progressive-letter-200dpi/libjpeg-turbo/85` | 2.286e+04 | 5.836e+04 | 3 | 2.31× | 2.79× | 2.55× |
| jpeg_decode | `jpeg-decode-baseline-420/pdfc-jpeg` | `jpeg-decode-baseline-420/libjpeg-turbo` | 7877 | 1.976e+04 | 3 | 2× | 1.67× | 2.51× |
| jpeg_decode | `jpeg-decode-baseline-444/pdfc-jpeg` | `jpeg-decode-baseline-444/libjpeg-turbo` | 1.284e+04 | 2.808e+04 | 3 | 1.98× | 1.69× | 2.19× |
| jpeg_decode | `jpeg-decode-cmyk/pdfc-jpeg` | `jpeg-decode-cmyk/libjpeg-turbo` | 1.537e+04 | 3.809e+04 | 3 | 2.12× | 1.74× | 2.48× |
| jpeg_decode | `jpeg-decode-gray/pdfc-jpeg` | `jpeg-decode-gray/libjpeg-turbo` | 4929 | 1.146e+04 | 3 | 1.82× | 1.58× | 2.33× |
| jpeg_decode | `jpeg-decode-progressive-420/pdfc-jpeg` | `jpeg-decode-progressive-420/libjpeg-turbo` | 2.079e+04 | 3.572e+04 | 3 | 2.08× | 1.72× | 1.72× |
| jpeg_decode | `jpeg-decode-restart-420/pdfc-jpeg` | `jpeg-decode-restart-420/libjpeg-turbo` | 9550 | 2.139e+04 | 3 | 2.05× | 1.81× | 2.24× |
| jpeg_decode | `jpeg-decode-thumbnail-1-8/pdfc-jpeg` | `jpeg-decode-thumbnail-1-8/libjpeg-turbo` | 4773 | 8670 | 3 | 1.84× | 1.85× | 1.82× |
| ocr | `ocr-page-14px-sans-lexicon/pdfc-ocr` | `ocr-page-14px-sans-lexicon/tesseract` | 5.792e+05 | 1.115e+06 | 3 | 2.7× | 1.9× | 1.93× |
| ocr | `ocr-page-14px-sans-orientation-cw90/pdfc-ocr` | `ocr-page-14px-sans-orientation-cw90/tesseract` | 1.03e+06 | 1.865e+06 | 2 | 2.14× | 1.74× | 1.81× |
| ocr | `ocr-page-14px-sans/pdfc-ocr` | `ocr-page-14px-sans/tesseract` | 5.762e+05 | 1.1e+06 | 3 | 2.63× | 1.9× | 1.91× |
| ocr | `ocr-page-20px-serif-noisy-rotated/pdfc-ocr` | `ocr-page-20px-serif-noisy-rotated/tesseract` | 5.355e+05 | 9.453e+05 | 3 | 2.57× | 1.76× | 1.77× |
| ocr | `ocr-page-32px-mono/pdfc-ocr` | `ocr-page-32px-mono/tesseract` | 3.592e+05 | 8.167e+05 | 3 | 3.25× | 2.28× | 2.27× |
| pdf | `load-encrypted/aes256-text-400p/pdfc-core` | `load-encrypted/aes256-text-400p/qpdf` | 1227 | 1.339e+04 | 3 | – | – | 10.9× |
| pdf | `load/image-6MiB/pdfc-core` | `load/image-6MiB/qpdf` | 3.362 | 553.2 | 3 | 98.8× | 141× | 165× |
| pdf | `load/text-40p-objstm/pdfc-core` | `load/text-40p-objstm/qpdf` | 36.24 | 84.91 | 3 | 2.09× | 2.05× | 2.34× |
| pdf | `merge-2x/image-6MiB/pdfc-ops` | `merge-2x/image-6MiB/qpdf` | 1055 | 3.869e+05 | 3 | 533× | 409× | 367× |
| pdf | `merge-2x/text-400p/pdfc-ops` | `merge-2x/text-400p/qpdf` | 3654 | 2.037e+04 | 3 | 3.5× | 3.46× | 5.57× |
| pdf | `merge-2x/text-40p-objstm/pdfc-ops` | `merge-2x/text-40p-objstm/qpdf` | 247.5 | 982.5 | 3 | 3.01× | 3.03× | 3.97× |
| pdf | `merge-2x/text-40p/pdfc-ops` | `merge-2x/text-40p/qpdf` | 221.5 | 1013 | 3 | 3.48× | 3.51× | 4.57× |
| pdf | `rotate-90/image-6MiB/pdfc-ops` | `rotate-90/image-6MiB/qpdf` | 520 | 1.937e+05 | 3 | 504× | 347× | 373× |
| pdf | `rotate-90/text-400p/pdfc-ops` | `rotate-90/text-400p/qpdf` | 772.5 | 3494 | 3 | 4.09× | 4.15× | 4.52× |
| pdf | `rotate-90/text-40p-objstm/pdfc-ops` | `rotate-90/text-40p-objstm/qpdf` | 86.91 | 404.4 | 3 | 4.39× | 4.07× | 4.65× |
| pdf | `rotate-90/text-40p/pdfc-ops` | `rotate-90/text-40p/qpdf` | 73.04 | 343.7 | 3 | 4.33× | 4.27× | 4.71× |
| pdf | `size-analysis/image-6MiB/pdfc-ops` | `size-analysis/image-6MiB/qpdf` | 3.704 | 515 | 3 | 100× | 140× | 139× |
| pdf | `size-analysis/text-400p/pdfc-ops` | `size-analysis/text-400p/qpdf` | 319.9 | 2736 | 3 | 7.49× | 7.83× | 8.55× |
| pdf | `size-analysis/text-40p-objstm/pdfc-ops` | `size-analysis/text-40p-objstm/qpdf` | 41.03 | 248.9 | 3 | 5.33× | 5.22× | 6.07× |
| pdf | `size-analysis/text-40p/pdfc-ops` | `size-analysis/text-40p/qpdf` | 32.2 | 265.5 | 3 | 7.31× | 7.13× | 8.25× |
| png | `apng-encode/rgba8-8x512/default/pdfc-png` | `apng-encode/rgba8-8x512/default/png` | 1.506e+04 | 1.24e+05 | 3 | 8.84× | 8.18× | 8.24× |
| png | `apng-encode/rgba8-8x512/fast/pdfc-png` | `apng-encode/rgba8-8x512/fast/png` | 9618 | 1.585e+04 | 3 | 1.88× | 1.65× | 1.65× |
| png | `png-decode/gray16-photo/pdfc-png` | `png-decode/gray16-photo/png` | 1.546e+04 | 2.501e+04 | 3 | 1.66× | 1.62× | 1.62× |
| png | `png-decode/palette8-screenshot/pdfc-png` | `png-decode/palette8-screenshot/png` | 2016 | 3469 | 3 | 1.67× | 1.69× | 1.72× |
| png | `png-decode/rgb8-photo-interlaced/pdfc-png` | `png-decode/rgb8-photo-interlaced/png` | 2.133e+04 | 3.463e+04 | 3 | 1.49× | 1.57× | 1.62× |
| png | `png-decode/rgb8-photo/pdfc-png` | `png-decode/rgb8-photo/png` | 2.244e+04 | 3.616e+04 | 3 | 1.61× | 1.6× | 1.61× |
| png | `png-decode/rgb8-screenshot/pdfc-png` | `png-decode/rgb8-screenshot/png` | 2961 | 4851 | 3 | 1.65× | 1.63× | 1.64× |
| png | `png-decode/rgba8-photo/pdfc-png` | `png-decode/rgba8-photo/png` | 2.778e+04 | 4.581e+04 | 3 | 1.64× | 1.64× | 1.65× |
| png | `png-decode/rgba8-screenshot/pdfc-png` | `png-decode/rgba8-screenshot/png` | 3462 | 6040 | 3 | 1.81× | 1.77× | 1.74× |
| png | `png-encode/rgb8-photo/default/pdfc-png` | `png-encode/rgb8-photo/default/png` | 2.466e+04 | 1.752e+05 | 3 | 8.57× | 6.73× | 7.1× |
| png | `png-encode/rgb8-photo/fast/pdfc-png` | `png-encode/rgb8-photo/fast/png` | 1.325e+04 | 2.227e+04 | 3 | 1.8× | 1.68× | 1.68× |
| png | `png-encode/rgb8-screenshot/fast/pdfc-png` | `png-encode/rgb8-screenshot/fast/png` | 8038 | 1.263e+04 | 3 | 1.85× | 1.57× | 1.57× |
| pptx | `pptx-media/pdfc-pptx` | `pptx-media/pptxgenjs` | 1328 | 2.878e+05 | 1 | – | – | 217× |
| pptx | `pptx-table/pdfc-pptx` | `pptx-table/pptxgenjs` | 7441 | 1.466e+05 | 1 | – | – | 19.7× |
| pptx | `pptx-text/pdfc-pptx` | `pptx-text/pptxgenjs` | 3487 | 5.541e+04 | 1 | – | – | 15.9× |
| raster | `blend-luminosity-2000/pdfc-raster` | `blend-luminosity-2000/skia` | 1.062e+04 | 2.641e+04 | 3 | 3.02× | 2.6× | 2.49× |
| raster | `blend-normal-2000/pdfc-raster` | `blend-normal-2000/skia` | 1496 | 1.385e+04 | 3 | 4.4× | 9.56× | 9.26× |
| raster | `blend-softlight-2000/pdfc-raster` | `blend-softlight-2000/skia` | 1.127e+04 | 2.436e+04 | 3 | 2.36× | 2.16× | 2.16× |
| raster | `image-rotated-bilinear-1000/pdfc-raster` | `image-rotated-bilinear-1000/skia` | 1552 | 6101 | 3 | 3.99× | 3.1× | 3.93× |
| raster | `linear-gradient-1000/pdfc-raster` | `linear-gradient-1000/skia` | 2485 | 4168 | 3 | 1.75× | 1.68× | 1.68× |
| raster | `many-small-rects/pdfc-raster` | `many-small-rects/skia` | 3628 | 8584 | 3 | 2.96× | 2.74× | 2.37× |
| raster | `stroke-round-dashed/pdfc-raster` | `stroke-round-dashed/skia` | 179.9 | 2722 | 3 | 15.2× | 15.2× | 15.1× |
| reading | `extract/45-lines/pdfc-text` | `extract/45-lines/pdfium` | 15.72 | 566.9 | 3 | 35.9× | 36.3× | 36.1× |
| sanitize | `sanitize-article-100k/pdfc-sanitize` | `sanitize-article-100k/ammonia` | 886.7 | 1908 | 1 | 2.26× | 2.28× | 2.15× |
| sanitize | `sanitize-article-1m/pdfc-sanitize` | `sanitize-article-1m/ammonia` | 8710 | 2.09e+04 | 1 | 2.39× | 2.44× | 2.4× |
| sanitize | `sanitize-hostile-200k/pdfc-sanitize` | `sanitize-hostile-200k/ammonia` | 2407 | 5575 | 1 | 2.35× | 2.33× | 2.32× |
| webp | `webp-anim-encode-lossless/8x512/pdfc-webp` | `webp-anim-encode-lossless/8x512/webp` | 3.402e+05 | 8.049e+05 | 3 | 2.62× | 2.48× | 2.37× |
| webp | `webp-anim-encode-lossy-q75/8x512/pdfc-webp` | `webp-anim-encode-lossy-q75/8x512/webp` | 8.124e+04 | 1.707e+05 | 3 | 2.04× | 2.09× | 2.1× |
| webp | `webp-decode-lossless/photo/pdfc-webp` | `webp-decode-lossless/photo/webp` | 2.35e+04 | 3.889e+04 | 3 | 1.8× | 1.65× | 1.65× |
| webp | `webp-decode-lossless/screen/pdfc-webp` | `webp-decode-lossless/screen/webp` | 5788 | 9008 | 3 | 1.81× | 1.69× | 1.56× |
| webp | `webp-encode-lossless/screen/pdfc-webp` | `webp-encode-lossless/screen/webp` | 3.004e+05 | 5.839e+05 | 3 | 2× | 1.95× | 1.94× |
| webp | `webp-encode-lossy-q75/photo/pdfc-webp` | `webp-encode-lossy-q75/photo/webp` | 7.144e+04 | 1.546e+05 | 3 | 2.14× | 2.21× | 2.16× |
| webp | `webp-encode-lossy-q75/screen/pdfc-webp` | `webp-encode-lossy-q75/screen/webp` | 8.215e+04 | 1.459e+05 | 3 | 1.73× | 1.78× | 1.78× |
| zip | `zip-read-all/pdfc-zip` | `zip-read-all/zip` | 2373 | 4605 | 3 | 2.09× | 1.98× | 1.94× |
| zip | `zip-write-level6/pdfc-zip` | `zip-write-level6/zip` | 7.542e+04 | 1.41e+05 | 3 | 1.8× | 1.81× | 1.87× |

## Notes and reasons

Read these before quoting a row. **Parked** rows are under 1.5× and aren't being worked on until something changes.

- `ua-create/report-1p/pdfc-build` (1.36×): **Parked:** Added since Dec 23. The 20-page and 200-page reports are 2.06x and 1.94x.
- `office/docx/pdfc-office` (2.13e+04×): **Note:** LibreOffice starts a whole office program for each file, and its layout engine does far more. Don't quote this ratio.
- `office/pptx/pdfc-office` (117×): **Note:** LibreOffice starts a whole office program for each file, and its layout engine does far more. Don't quote this ratio.
- `office/xlsx/pdfc-office` (5.2e+03×): **Note:** LibreOffice starts a whole office program for each file, and its layout engine does far more. Don't quote this ratio.
- `hash-4MB/md5/pdfc-crypto` (1.13×): **Parked:** A 4 MB message is one long chain where each step waits for the one before. OpenSSL already runs close to the fastest that chain can go on this chip, so about 1.1x is the ceiling. Beating it by 1.5x needs hashing several messages at once, which is a new API.
- `hash-4MB/sha1/pdfc-crypto` (0.266×): **Parked:** Added since Dec 23. OpenSSL uses the processor's SHA instructions for SHA-1; our SHA-1 is plain Rust.
- `hash-4MB/sha256/pdfc-crypto` (1×): **Parked:** Both sides use the chip's SHA instructions, and ours is within 5-10% of a loop that does nothing but those instructions. The ceiling is about 1.05-1.15x for one message.
- `hash-4MB/sha3-256/pdfc-crypto` (0.784×): **Parked:** Added since Dec 23. Not worked on yet.
- `hash-4MB/sha512/pdfc-crypto` (0.834×): **Parked:** A bare loop of only SHA-512's 80 rounds, with nothing else, is already about as slow as OpenSSL's whole hash, so even a perfect version tops out near 1.1x. Ours is still 15-20% behind OpenSSL on this chip.
- `signature-verify/ecdsa-p256/pdfc-crypto` (0.504×): **Parked:** Added since Dec 23. Not worked on yet. Checking one signature takes about 0.12 ms.
- `signature-verify/ecdsa-p384/pdfc-crypto` (1.26×): **Parked:** Added since Dec 23. Not worked on yet.
- `signature-verify/ed25519/pdfc-crypto` (1.03×): **Parked:** Added since Dec 23. Not worked on yet. The Rust crate ed25519-dalek is about 2.7× as fast as us.
- `signature-verify/ed448/pdfc-crypto` (0.42×): **Parked:** Added since Dec 23. Not worked on yet. Checking one signature takes about 0.37 ms.
- `signature-verify/rsa2048-pkcs1/pdfc-crypto` (0.581×): **Parked:** Added since Dec 23. Not worked on yet. Checking one signature takes about 30 µs. 2× the `rsa` crate.
- `signature-verify/rsa2048-pss/pdfc-crypto` (0.631×): **Parked:** Added since Dec 23. Not worked on yet. Checking one signature takes about 30 µs.
- `text-string-decode/pdfdoc/pdfc-encoding` (0.627×): **Note:** encoding_rs has no PDFDocEncoding, so it decodes windows-1252 here, which is nearly the same table. **Parked:** Added since Dec 23. Thousands of very short strings, and not worked on yet.
- `text-string-decode/utf16be/pdfc-encoding` (0.848×): **Parked:** Added since Dec 23. Thousands of very short strings, and not worked on yet. 0.84-1.29x across runs.
- `text-string-decode/utf8/pdfc-encoding` (0.658×): **Parked:** Added since Dec 23. Thousands of very short strings, and not worked on yet.
- `utf8-decode/ascii/pdfc-encoding` (2.09×): **Note:** The benchmark's input buffer starts 16 bytes past a cache line, which slows encoding_rs (its checker doesn't align its reads) but not us. On aligned input this row is about 1.41-1.46x, which is close to what one core can do.
- `utf8-decode/mixed/pdfc-encoding` (1.87×): **Note:** Uses AVX-512. One of the three runs gave only 1.06x: our times in that run were split between about 42 µs and 81 µs, so this row is unstable and the cause isn't known yet. On chips with only AVX2 it is about level with encoding_rs (0.99x).
- `utf8-validate/ascii/pdfc-encoding` (2.11×): **Note:** simdutf, which is faster than encoding_rs here, is level with us: see UPSTREAM.md.
- `icc-cmyk/lut8/pdfc-color` (1.39×): **Parked:** 1.15-1.96x across three runs; 2.35x on the Dec 23 machine. On its own it takes 56 µs instead of 82, the same as 0.1.0.
- `icc-lut/rgb-lut16/pdfc-color` (1.49×): **Parked:** Right at the line: 1.46-1.92x across three runs.
- `icc-lut/rgb-mab/pdfc-color` (1.47×): **Parked:** Right at the line: 1.45-1.49x across three runs.
- `jbig2/arith-generic/pdfc-jbig2` (1.11×): **Parked:** The per-pixel decode needs more live values than x86 has registers, so about a third of the loop's instructions touch the stack (87 instructions per pixel vs hayro's 68). Four rewrites were tried and none helped.
- `jbig2/symbol-text/pdfc-jbig2` (1.06×): **Parked:** Same per-pixel decode as the generic row. Four rewrites were tried and none helped.
- `shape/arabic/pdfc-shape` (1.35×): **Parked:** Each call takes well under a microsecond, so runs swing: 1.28-1.35x across three runs.
- `shape/bidi/pdfc-shape` (1.45×): **Parked:** Close to the goal and noisy from run to run; no further change was found that clearly helped.
- `shape/latin/pdfc-shape` (0.941×): **Parked:** The remaining cost is spread over many small steps, none over about 15%. Reaching 1.5x needs roughly 40% fewer instructions per call, for example decoded mark and anchor arrays and a combined fast path for short runs.
- `shape/marks-arabic/pdfc-shape` (0.93×): **Parked:** Same as shape/latin: no single hot spot is left.
- `shape/marks-latin/pdfc-shape` (0.915×): **Parked:** Same as shape/latin: no single hot spot is left.
- `font-layout/cff-inter/pdfc-font` (1.31×): **Parked:** 1.01-1.38x across three runs. Most of what's left is pair kerning and chained-context rules.
- `font-layout/truetype-dejavu/pdfc-font` (1.18×): **Parked:** What's left is pair kerning (about 13M instructions), one chained-context rule (6.7M) and character mapping (4M). HarfRust, the Rust port of HarfBuzz, is about as fast as we are here.
- `http-keepalive/pdfc-http/small-response` (1.14e+03×): **Note:** hyper took about 44 ms per request in this Linux run (it was about 51 µs on the Mac), which points to a networking delay on this machine rather than hyper's own speed. The cause wasn't confirmed, so don't quote this ratio.
- `jpeg-decode-baseline-420/pdfc-jpeg` (2.51×): **Note:** pdf-common decodes large images on several cores by default; libjpeg-turbo uses one. On one core it is 0.60-0.97x by libjpeg-turbo's own benchmark.
- `jpeg-decode-progressive-420/pdfc-jpeg` (1.72×): **Note:** Decodes different parts of a progressive file on several cores; libjpeg-turbo uses one.
- `ocr-page-14px-sans/pdfc-ocr` (1.91×): **Note:** The fast path uses AVX-512 VNNI. On chips with only AVX2 the gain is smaller; on Apple Silicon these rows still need NEON kernels.
- `load-encrypted/aes128-text-400p/pdfc-core` (0.661×): **Parked:** Same reason as the plain 400-page row: qpdf decrypts each object when it's first used, pdf-common decrypts everything at once.
- `load-encrypted/aes256-text-400p/pdfc-core` (10.9×): **Note:** The gap is far bigger than for AES-128, and the cause wasn't looked into, so don't quote this ratio on its own.
- `load-encrypted/rc4-128-text-400p/pdfc-core` (0.49×): **Parked:** Same reason as the plain 400-page row: qpdf decrypts each object when it's first used, pdf-common decrypts everything at once.
- `load/image-6MiB/pdfc-core` (165×): **Note:** This file is mostly one large image. The gap is far bigger than on text files, so it probably reflects how much work each library does with that image rather than raw speed. It wasn't investigated, so don't quote this ratio on its own.
- `load/text-400p/pdfc-core` (0.673×): **Parked:** Same reason as the 40-page row: qpdf opens lazily, pdf-common parses everything at once. Needs an API change to fix.
- `load/text-40p/pdfc-core` (0.975×): **Parked:** qpdf only reads the file's index when it opens a PDF and parses each object later, when it's first used. pdf-common builds every object up front. Allocating memory for those objects alone uses most of the time budget, so reaching 1.5x needs a lazy document or names that borrow from the file, which changes the public API.
- `merge-2x/image-6MiB/pdfc-ops` (367×): **Note:** This file is mostly one large image. The gap is far bigger than on text files, so it probably reflects how much work each library does with that image rather than raw speed. It wasn't investigated, so don't quote this ratio on its own.
- `rotate-90/image-6MiB/pdfc-ops` (373×): **Note:** This file is mostly one large image. The gap is far bigger than on text files, so it probably reflects how much work each library does with that image rather than raw speed. It wasn't investigated, so don't quote this ratio on its own.
- `size-analysis/image-6MiB/pdfc-ops` (139×): **Note:** This file is mostly one large image. The gap is far bigger than on text files, so it probably reflects how much work each library does with that image rather than raw speed. It wasn't investigated, so don't quote this ratio on its own.
- `png-encode/rgb8-screenshot/default/pdfc-png` (1.4×): **Parked:** Close to the line: 1.34-1.46x across runs, 1.53x on Dec 23.
- `blend-multiply-2000/pdfc-raster` (1.27×): **Parked:** 2.6x on the Dec 23 machine. Run on its own it takes 2.6 ms here too, but 9 ms after the races before it, and 0.1.0 does the same. The cause wasn't found.
- `blend-overlay-2000/pdfc-raster` (0.719×): **Parked:** 2.24x on the Dec 23 machine. Our time swings between 6 and 15 ms on this one (4 ms then), and 0.1.0 does the same, so it isn't a code change. The cause wasn't found.
- `clip-then-fill/pdfc-raster` (0.862×): **Parked:** Same path-filling code as the glyph rows; faster code would change output bytes.
- `fill-glyphs-evenodd/pdfc-raster` (0.905×): **Parked:** Same as fill-glyphs-nonzero: exact overlap coverage; faster code would change output bytes.
- `fill-glyphs-nonzero/pdfc-raster` (0.724×): **Parked:** pdf-common computes exact coverage where a glyph's outlines overlap inside a pixel; Skia doesn't. Any real speedup here changes some output bytes, which this work wasn't allowed to do. It needs a decision to accept slightly different pixels.
- `render/Courier/PDFium/pdfc-render` (0.297×): **Note:** Fonts: Liberation Mono stands in for Courier New on Linux, for both engines. **Parked:** Same as the Helvetica page: glyph rasterization dominates.
- `render/Helvetica/PDFium/pdfc-render` (0.331×): **Note:** Fonts: Liberation Sans stands in for Arial on Linux, for both engines. PDFium runs through pypdfium2 in a separate process that times itself. **Parked:** About 60% of the time is rasterizing glyphs in pdfc-raster. Keeping output identical forces about 428 glyph rasterizations per page. A glyph cache kept between pages would help (estimated 0.3x to 0.5x) but adds process-wide state and needs a maintainer decision.
- `render/Times-Roman/PDFium/pdfc-render` (0.301×): **Note:** Fonts: Liberation Serif stands in for Times New Roman on Linux, for both engines. **Parked:** Same as the Helvetica page: glyph rasterization dominates.
- `render/grid-900/pdfc-render` (1.01×): **Parked:** About half of what's left is in pdfc-raster: setting up a blank 2 MB canvas and filling 900 rectangles.
- `render/images-icc-transparency/pdfc-render` (0.675×): **Parked:** Added since Dec 23. Not worked on yet: new drawing work went into pdfc-view, which isn't among these races (see UPSTREAM.md).
- `walk/grid-900/pdfc-content` (1.09×): **Parked:** Decompressing the page is about a fifth of the work and reading the instructions about half. The next step would be an AVX2 tokenizer, the first unsafe code in pdfc-content, so it was left for a decision. PDFium's number here excludes parsing, which it does when the page loads, before the timer starts.
- `webp-anim-stream-decode-lossless/8x512/pdfc-webp` (1.48×): **Parked:** 1.48-1.51x across runs; each 512x512 frame is too small for the second thread.
- `webp-anim-stream-decode-lossy/8x512/pdfc-webp` (1.1×): **Parked:** Each 512x512 frame is too small for the second thread, and token reading is the bottleneck.
- `webp-decode-lossless/photo/pdfc-webp` (1.65×): **Note:** Uses two threads for frames of half a megapixel or more; libwebp's simple API uses one.
- `webp-decode-lossless/screen/pdfc-webp` (1.56×): **Note:** Uses two threads for frames of half a megapixel or more; libwebp's simple API uses one.
- `webp-decode-lossy/photo/pdfc-webp` (1.12×): **Note:** Uses two threads for frames of half a megapixel or more; libwebp's simple API uses one. **Parked:** 1.11-1.42x even with the second thread. On one thread it is about level with libwebp; the token reader is the bottleneck.
- `webp-decode-lossy/screen/pdfc-webp` (1.37×): **Note:** Uses two threads for frames of half a megapixel or more; libwebp's simple API uses one. **Parked:** Reading the compressed tokens is one long chain of dependent decisions and is now the bottleneck; our token reader costs about the same as libwebp's.
- `webp-encode-lossless/photo/pdfc-webp` (0.985×): **Parked:** The lossless encoder wasn't worked on in this round.

## Not measured on this machine

- Indic shaping rows (Bengali, Devanagari, Gujarati, Gurmukhi): they use macOS system fonts.
- LibreOffice is Ubuntu's 24.2.7, not the 26.8.3 that REFERENCES.md names.
- Font pages use Liberation Sans, Serif and Mono in place of Arial, Times New Roman and Courier New, for both engines.
- Fonts for the font and engines groups are the Ubuntu packages (DejaVu Sans 2.37, Inter 4.0); the pinned files named in engines.md weren't available.
