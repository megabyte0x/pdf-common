# Predefined CMaps

`cmaps.bin` holds the CMaps that ISO 32000-2 lists in Table 116 (and
UniJIS2004-UTF16) and the Unicode values of the CIDs of the four Adobe CJK
collections. They come from

- <https://github.com/adobe-type-tools/cmap-resources>, commit f5cf3bca7fdfeaceb77aa82847e974f2306c20b4
- <https://github.com/adobe-type-tools/mapping-resources-pdf>, commit 2dd5e53fb74a01718b9dfd448a0d1cce6fff2aa5

both BSD 3-Clause (`LICENSE-cmap-resources.txt`). Made with
`tools/gen_cmaps.py`, which also describes the format.
