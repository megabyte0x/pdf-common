# Bundled fonts

Drawn when a document does not embed its fonts. Every `.z` file is one zlib
stream, inflated the first time it is needed.

| File | Source | Licence |
| --- | --- | --- |
| `sans-*.z`, `serif-*.z`, `mono-*.z` | Liberation Sans, Serif and Mono 2.1.5 (<https://github.com/liberationfonts/liberation-fonts>) | SIL OFL 1.1, `LICENSE-Liberation-OFL.txt` |
| `symbol.z`, `dingbats.z` | `FoxitSymbol.cpp` and `FoxitDingbats.cpp` of PDFium, commit a84323421e94f484faca52dd9d027934eba42ab8, `core/fxge/fontdata/chromefontdata` (<https://pdfium.googlesource.com/pdfium>) | BSD 3-Clause, `LICENSE-Foxit-PDFium-BSD.txt` |

The Liberation fonts were cut down to Latin, Greek, Cyrillic, punctuation and
symbols, without hints and layout tables, and renamed "pdfc Sans", "pdfc
Serif" and "pdfc Mono", since the licence reserves the name of the originals.
The Foxit fonts are unchanged. Make the files again with

```sh
python3 tools/gen_fonts.py /usr/share/fonts/truetype/liberation <pdfium>/core/fxge/fontdata/chromefontdata data/fonts
```
