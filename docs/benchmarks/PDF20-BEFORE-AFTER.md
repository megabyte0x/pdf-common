# PDF 2.0 work: every benchmark before and after

What the PDF 2.0 work did to the speed of the jobs pdf-common already had.
[../PDF20.md](../PDF20.md#the-whole-build-before-and-after) says how to read
it.

- **Before:** main as it stood when the work began (commit `327d160`), with
  the benchmarks of the first pull request added (`5918bd5`; that pull
  request changed no library code).
- **After:** main with pull request 23 merged (`8946c6b`), which holds all
  fifteen pull requests of the PDF 2.0 work and the pull requests other work
  merged meanwhile (merging real files, PDF/UA, the new page viewer).
- **How:** `scripts/bench-compare.py --instructions` on 2026-12-30, Linux
  x86-64. Each race is run under valgrind in a process of its own and the
  instructions of five calls are counted, for both builds. `Base / head`
  above 1 means the new build executes fewer instructions. Counts do not
  depend on what else the machine does; they do not show memory and cache
  effects.
- **Groups:** the eleven whose crates changed: pdf, editing, creation,
  accessibility, crypto, encoding, flate, font, png, zip, reading.

- Races compared: 115
- Geometric mean of base / head: **1.017** (pass line 0.99)
- Races below 0.97: **0**
- Result: **pass**

| Bench | Race | Base | Head | Base / head |
| --- | --- | ---: | ---: | ---: |
| accessibility | check-ua1/krilla-20p/pdfc-ua | 58,033,310 | 58,402,153 | 0.994 |
| accessibility | check-ua1/report-200p/pdfc-ua | 508,270,901 | 511,992,282 | 0.993 |
| accessibility | check-ua1/report-20p/pdfc-ua | 52,038,544 | 52,432,440 | 0.992 |
| accessibility | check-ua2/report-20p/pdfc-ua | 54,079,316 | 55,408,180 | 0.976 |
| accessibility | ua-create/report-1p/pdfc-build | 8,255,757 | 8,246,266 | 1.001 |
| accessibility | ua-create/report-1p/pdfc-build-untagged | 6,681,461 | 6,681,409 | 1.000 |
| accessibility | ua-create/report-200p/pdfc-build | 593,285,897 | 593,094,768 | 1.000 |
| accessibility | ua-create/report-200p/pdfc-build-untagged | 230,809,745 | 230,741,102 | 1.000 |
| accessibility | ua-create/report-20p/pdfc-build | 61,584,958 | 61,549,457 | 1.001 |
| accessibility | ua-create/report-20p/pdfc-build-untagged | 27,891,888 | 27,895,034 | 1.000 |
| accessibility | ua-extract/100-of-200p/pdfc-ops | 338,085,800 | 342,466,344 | 0.987 |
| accessibility | ua-merge/20x20p/pdfc-ops | 894,822,469 | 889,833,794 | 1.006 |
| accessibility | ua-merge/2x20p/pdfc-ops | 86,368,776 | 85,928,761 | 1.005 |
| accessibility | ua-read-tree/200p/pdfc-ua | 149,331,804 | 149,939,331 | 0.996 |
| accessibility | ua2-create/report-20p/pdfc-build | 61,771,319 | 63,283,631 | 0.976 |
| creation | build/text-20p/pdfc-build | 9,430,176 | 9,430,022 | 1.000 |
| creation | compress/at-dpi/pdfc-compress | 70,671,570 | 70,671,895 | 1.000 |
| creation | compress/downsample/pdfc-compress | 83,697,845 | 83,698,199 | 1.000 |
| creation | compress/lossless/pdfc-compress | 454,127,244 | 454,127,562 | 1.000 |
| creation | office/docx/pdfc-office | 769,705 | 771,508 | 0.998 |
| creation | office/pptx/pdfc-office | 99,202,895 | 99,286,887 | 0.999 |
| creation | office/xlsx/pdfc-office | 1,776,911 | 1,777,484 | 1.000 |
| crypto | aes256-cbc-decrypt-1MB/pdfc-crypto | 1,598,837 | 1,599,467 | 1.000 |
| crypto | hash-4MB/md5/pdfc-crypto | 42,664,789 | 42,664,816 | 1.000 |
| crypto | hash-4MB/sha256/pdfc-crypto | 232,459,979 | 232,460,006 | 1.000 |
| crypto | hash-4MB/sha512/pdfc-crypto | 149,918,498 | 149,918,604 | 1.000 |
| editing | delete-every-other/text-400p/pdfc-ops | 10,349,294 | 10,355,147 | 0.999 |
| editing | encrypt-aes256/text-400p/pdfc-ops | 11,512,384 | 11,530,575 | 0.998 |
| editing | extract-100/text-400p/pdfc-ops | 9,505,955 | 9,554,767 | 0.995 |
| editing | n-up-4/text-400p/pdfc-ops | 20,955,880 | 21,225,859 | 0.987 |
| editing | split-ranges-4x100/text-400p/pdfc-ops | 21,235,343 | 20,968,498 | 1.013 |
| editing | split-singles/text-400p/pdfc-ops | 125,679,907 | 127,048,503 | 0.989 |
| editing | stamp-text/text-400p/pdfc-ops | 17,783,236 | 17,917,365 | 0.993 |
| encoding | gbk-decode/chinese/pdfc-encoding | 13,270,668 | 13,270,662 | 1.000 |
| encoding | shift_jis-decode/japanese/pdfc-encoding | 12,875,353 | 12,875,353 | 1.000 |
| encoding | text-string-decode/pdfdoc/pdfc-encoding | 6,689,491 | 4,919,017 | 1.360 |
| encoding | text-string-decode/utf16be/pdfc-encoding | 8,381,159 | 6,132,198 | 1.367 |
| encoding | text-string-decode/utf8/pdfc-encoding | 3,513,960 | 2,946,182 | 1.193 |
| encoding | text-string-encode/latin/pdfc-encoding | 8,772,255 | 3,843,323 | 2.282 |
| encoding | text-string-encode/mixed/pdfc-encoding | 7,888,012 | 6,409,874 | 1.231 |
| encoding | utf16be-decode/ascii/pdfc-encoding | 1,147,606 | 1,147,606 | 1.000 |
| encoding | utf16be-decode/mixed/pdfc-encoding | 1,878,587 | 1,878,614 | 1.000 |
| encoding | utf8-decode/ascii/pdfc-encoding | 61,725 | 61,725 | 1.000 |
| encoding | utf8-decode/mixed-malformed/pdfc-encoding | 4,732,163 | 4,739,231 | 0.999 |
| encoding | utf8-decode/mixed/pdfc-encoding | 863,572 | 863,931 | 1.000 |
| encoding | utf8-validate/ascii/pdfc-encoding | 61,716 | 61,716 | 1.000 |
| encoding | utf8-validate/mixed/pdfc-encoding | 863,563 | 863,922 | 1.000 |
| encoding | windows-1252-decode/latin/pdfc-encoding | 3,930,785 | 3,930,538 | 1.000 |
| encoding | windows-1252-encode/latin/pdfc-encoding | 3,071,148 | 3,071,142 | 1.000 |
| flate | adler32/4MB/pdfc-flate | 1,116,712 | 1,116,712 | 1.000 |
| flate | crc32/4MB/pdfc-flate | 1,769,647 | 1,769,647 | 1.000 |
| flate | zlib-compress/content-stream-2MB/pdfc-flate/1 | 24,831,064 | 24,830,992 | 1.000 |
| flate | zlib-compress/content-stream-2MB/pdfc-flate/6 | 233,096,674 | 233,096,611 | 1.000 |
| flate | zlib-compress/content-stream-2MB/pdfc-flate/9 | 443,162,826 | 443,162,763 | 1.000 |
| flate | zlib-compress/random-4MB/pdfc-flate/1 | 184,131,454 | 184,130,551 | 1.000 |
| flate | zlib-compress/random-4MB/pdfc-flate/6 | 196,913,473 | 196,912,570 | 1.000 |
| flate | zlib-compress/random-4MB/pdfc-flate/9 | 197,090,080 | 197,089,177 | 1.000 |
| flate | zlib-compress/text-4MB/pdfc-flate/1 | 69,313,913 | 69,313,823 | 1.000 |
| flate | zlib-compress/text-4MB/pdfc-flate/6 | 1,115,239,772 | 1,115,239,718 | 1.000 |
| flate | zlib-compress/text-4MB/pdfc-flate/9 | 2,411,076,757 | 2,411,076,703 | 1.000 |
| flate | zlib-decompress/content-stream-2MB/pdfc-flate | 11,287,753 | 11,287,753 | 1.000 |
| flate | zlib-decompress/random-4MB/pdfc-flate | 5,624,646 | 5,624,646 | 1.000 |
| flate | zlib-decompress/text-4MB/pdfc-flate | 33,577,378 | 33,577,378 | 1.000 |
| font | font-layout/cff-inter/pdfc-font | 134,666,290 | 134,666,290 | 1.000 |
| font | font-layout/truetype-dejavu/pdfc-font | 53,266,908 | 53,266,908 | 1.000 |
| font | font-outlines/cff-inter/pdfc-font | 11,905,778 | 11,905,778 | 1.000 |
| font | font-outlines/truetype-dejavu/pdfc-font | 30,556,275 | 30,556,275 | 1.000 |
| font | font-parse-cmap/cff-inter/pdfc-font | 4,257,183 | 4,257,183 | 1.000 |
| font | font-parse-cmap/truetype-dejavu/pdfc-font | 4,171,644 | 4,171,644 | 1.000 |
| font | font-subset/cff-inter/pdfc-font | 2,063,637 | 2,063,637 | 1.000 |
| font | font-subset/truetype-dejavu/pdfc-font | 693,090 | 693,090 | 1.000 |
| pdf | load-encrypted/aes128-text-400p/pdfc-core | 8,886,005 | 8,914,370 | 0.997 |
| pdf | load-encrypted/aes256-text-400p/pdfc-core | 29,485,368 | 25,683,906 | 1.148 |
| pdf | load-encrypted/rc4-128-text-400p/pdfc-core | 10,263,290 | 10,279,191 | 0.998 |
| pdf | load/image-6MiB/pdfc-core | 52,308 | 52,334 | 0.999 |
| pdf | load/text-400p/pdfc-core | 4,240,124 | 4,240,193 | 1.000 |
| pdf | load/text-40p-objstm/pdfc-core | 636,757 | 636,360 | 1.001 |
| pdf | load/text-40p/pdfc-core | 468,647 | 468,688 | 1.000 |
| pdf | merge-2x/image-6MiB/pdfc-ops | 1,702,501 | 1,698,695 | 1.002 |
| pdf | merge-2x/text-400p/pdfc-ops | 34,799,444 | 34,009,047 | 1.023 |
| pdf | merge-2x/text-40p-objstm/pdfc-ops | 3,993,215 | 3,911,895 | 1.021 |
| pdf | merge-2x/text-40p/pdfc-ops | 3,654,682 | 3,573,319 | 1.023 |
| pdf | rotate-90/image-6MiB/pdfc-ops | 1,016,078 | 1,016,498 | 1.000 |
| pdf | rotate-90/text-400p/pdfc-ops | 10,901,321 | 10,900,298 | 1.000 |
| pdf | rotate-90/text-40p-objstm/pdfc-ops | 1,521,103 | 1,521,009 | 1.000 |
| pdf | rotate-90/text-40p/pdfc-ops | 1,357,426 | 1,357,783 | 1.000 |
| pdf | size-analysis/image-6MiB/pdfc-ops | 57,597 | 57,497 | 1.002 |
| pdf | size-analysis/text-400p/pdfc-ops | 4,971,081 | 4,969,747 | 1.000 |
| pdf | size-analysis/text-40p-objstm/pdfc-ops | 711,979 | 710,976 | 1.001 |
| pdf | size-analysis/text-40p/pdfc-ops | 545,148 | 545,717 | 0.999 |
| png | apng-encode/rgba8-8x512/default/pdfc-png | 212,796,382 | 212,796,382 | 1.000 |
| png | apng-encode/rgba8-8x512/fast/pdfc-png | 156,337,950 | 156,337,950 | 1.000 |
| png | png-decode/gray16-photo/pdfc-png | 185,089,076 | 185,089,076 | 1.000 |
| png | png-decode/palette8-screenshot/pdfc-png | 37,095,896 | 37,095,896 | 1.000 |
| png | png-decode/rgb8-photo-interlaced/pdfc-png | 216,392,305 | 216,392,305 | 1.000 |
| png | png-decode/rgb8-photo/pdfc-png | 270,678,061 | 270,678,061 | 1.000 |
| png | png-decode/rgb8-screenshot/pdfc-png | 41,463,555 | 41,463,555 | 1.000 |
| png | png-decode/rgba8-photo/pdfc-png | 330,359,110 | 330,359,110 | 1.000 |
| png | png-decode/rgba8-screenshot/pdfc-png | 45,473,628 | 45,473,628 | 1.000 |
| png | png-encode/rgb8-photo/default/pdfc-png | 313,561,029 | 313,561,029 | 1.000 |
| png | png-encode/rgb8-photo/fast/pdfc-png | 215,904,040 | 215,904,040 | 1.000 |
| png | png-encode/rgb8-screenshot/default/pdfc-png | 328,160,865 | 328,160,865 | 1.000 |
| png | png-encode/rgb8-screenshot/fast/pdfc-png | 85,353,234 | 85,353,234 | 1.000 |
| reading | extract/45-lines/PDFium/pdfc-text | 274,325 | 274,321 | 1.000 |
| reading | extract/45-lines/PyMuPDF/pdfc-text | 274,200 | 274,198 | 1.000 |
| reading | extract/45-lines/pdf.js/pdfc-text | 274,191 | 274,187 | 1.000 |
| reading | extract/45-lines/pdfc-text | 275,043 | 275,039 | 1.000 |
| reading | render/grid-900/PDFium/pdfc-render | 7,724,432 | 7,724,426 | 1.000 |
| reading | render/grid-900/PyMuPDF/pdfc-render | 7,724,521 | 7,724,515 | 1.000 |
| reading | render/grid-900/pdf.js/pdfc-render | 7,724,432 | 7,724,426 | 1.000 |
| reading | render/grid-900/pdfc-render | 7,723,298 | 7,721,492 | 1.000 |
| reading | render/images-icc-transparency/pdfc-render | 434,229,903 | 434,228,154 | 1.000 |
| reading | walk/grid-900/pdfc-content | 1,988,093 | 1,988,087 | 1.000 |
| zip | zip-read-all/pdfc-zip | 42,494,088 | 42,494,078 | 1.000 |
| zip | zip-write-level6/pdfc-zip | 1,185,691,972 | 1,185,692,119 | 1.000 |

New races (no base to compare with):

| Bench | Race | Instructions per call |
| --- | --- | ---: |
| accessibility | ua-split/200p/pdfc-ops | 759,376,704 |
| accessibility | ua-split/20p/pdfc-ops | 66,111,749 |
| crypto | aes256-gcm-decrypt-1MB/pdfc-crypto | 4,286,731 |
| crypto | aes256-gcm-decrypt-256x4KiB/pdfc-crypto | 4,723,443 |
| crypto | aes256-gcm-encrypt-1MB/pdfc-crypto | 4,262,324 |
| crypto | hash-4MB/sha1/pdfc-crypto | 92,669,675 |
| crypto | hash-4MB/sha3-256/pdfc-crypto | 195,409,119 |
| crypto | signature-verify-pdf/ecdsa-p256/pdfc-sign | 6,274,105 |
| crypto | signature-verify-pdf/later-changes-two-signers/pdfc-sign | 1,737,382 |
| crypto | signature-verify-pdf/prepare-and-wrap-signature/pdfc-sign | 2,054,502 |
| crypto | signature-verify-pdf/rsa2048-revocation-store/pdfc-sign | 9,465,889 |
| crypto | signature-verify-pdf/rsa2048-timestamped/pdfc-sign | 7,843,064 |
| crypto | signature-verify-pdf/rsa2048/pdfc-sign | 5,148,204 |
| crypto | signature-verify-pdf/two-signers/pdfc-sign | 11,866,170 |
| crypto | signature-verify/ecdsa-p256/pdfc-crypto | 2,101,700 |
| crypto | signature-verify/ecdsa-p384/pdfc-crypto | 6,066,599 |
| crypto | signature-verify/ed25519/pdfc-crypto | 1,463,991 |
| crypto | signature-verify/ed448/pdfc-crypto | 6,453,217 |
| crypto | signature-verify/rsa2048-pkcs1/pdfc-crypto | 448,943 |
| crypto | signature-verify/rsa2048-pss/pdfc-crypto | 487,691 |
| editing | append-revision/text-400p/pdfc-core | 9,755,658 |
| editing | encrypt-aes256-gcm-with-code/text-400p/pdfc-ops | 21,942,850 |
| editing | fill-form/200-fields/pdfc-ops | 35,654,929 |
| editing | open-aes256-gcm-check-code/text-400p/pdfc-ops | 68,346,650 |
| encoding | password-prepare/ascii/pdfc-encoding | 946,202 |
| encoding | password-prepare/latin/pdfc-encoding | 492,638 |
| flate | brotli-compress/content-stream-2MB/pdfc-brotli | 221,845,168 |
| flate | brotli-compress/text-4MB/pdfc-brotli | 914,112,837 |
| flate | brotli-decompress/content-stream-2MB/pdfc-brotli | 29,241,401 |
| flate | brotli-decompress/text-4MB/pdfc-brotli | 111,467,368 |
| pdf | check-model/image-6MiB/pdfc-check | 74,960 |
| pdf | check-model/text-400p/pdfc-check | 9,852,411 |
| pdf | check-model/text-40p-objstm/pdfc-check | 1,022,565 |
| pdf | check-model/text-40p/pdfc-check | 1,026,437 |
