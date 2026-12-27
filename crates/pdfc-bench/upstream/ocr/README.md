# Tesseract's own recognition benchmark, run through pdfc-ocr

Tesseract has no benchmark suite for recognition speed in its build. Its
source does carry a documented method, in `benchmark/lstm/README.md` of the
5.5.5 release ("Recognition time"): 36 pages, made of 12 copies each of
`phototest.tif`, `eurotext.tif` and `8087_054.3B.tif` from the
[tesseract-ocr/test](https://github.com/tesseract-ocr/test) repository,
listed in a text file and recognized by one process:

    tesseract pages.txt out --tessdata-dir MODELS -l eng --oem 1

`run.sh` times exactly that command and the same page list through pdfc-ocr,
alternating the two several times, then compares the text of each image with
the ground truth that the test repository provides.

## What is compared

| | Tesseract 5.5.5 | pdfc-ocr |
| --- | --- | --- |
| Input | the TIFFs (upstream form), and the same pages as 8-bit PGM | the PGMs (pdfc-ocr has no TIFF reader; `run.sh` converts with Pillow) |
| Model | `tessdata_fast` `eng.traineddata` | the same file |
| Threads | one (`OMP_THREAD_LIMIT=1`; the `/opt/refs` build has OpenMP off) | one (`Options::default()`) |
| Timed | the whole process for 36 pages (start-up and model load included, about 70 ms) | reading, decoding and recognizing the 36 pages; model load (under 10 ms) printed separately |
| Settings | defaults: page segmentation mode 3, LSTM engine | defaults: automatic page segmentation, beam width 8 |

## Fixtures

| File | SHA-256 |
| --- | --- |
| `phototest.tif` | `d2241a1eb6d6cd2eb6544b8e228c2862c852b7467d16ed636caa32179b780692` |
| `eurotext.tif` | `7b9bd14aba7d5e30df686fbb6f71782a97f48f81b32dc201a1b75afe6de747d6` |
| `8087_054.3B.tif` | `dab6db0f4c32296f313c7f1e7e139b13d7c69be65c64d6016f85ea67ebca9102` |
| `phototest.txt` (truth) | `76ef157baeb6ab275b7d90f310477a8060d5822aea2b2e05d480f459b016a6ed` |
| `eurotext.txt` (truth) | `26a43b5107b51054910b89f6fea67a03125b5737c0200e588121d4d132c7f3cb` |
| `eng.traineddata` (`tessdata_fast` tag 4.1.0, the file Homebrew's `tesseract` installs) | `7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2` |

The images come from `https://raw.githubusercontent.com/tesseract-ocr/test/main/testing/`,
the model from `https://raw.githubusercontent.com/tesseract-ocr/tessdata_fast/4.1.0/eng.traineddata`.
`run.sh` refuses files with other checksums. `8087_054.3B.tif` has no ground
truth in the test repository; for it the script reports how far pdfc-ocr's
text is from Tesseract's.

## Commands

    mkdir -p /tmp/tess-test /tmp/tessdata
    for f in phototest.tif eurotext.tif 8087_054.3B.tif phototest.txt eurotext.txt; do
      curl -sSfL -o /tmp/tess-test/$f \
        https://raw.githubusercontent.com/tesseract-ocr/test/main/testing/$f
    done
    curl -sSfL -o /tmp/tessdata/eng.traineddata \
      https://raw.githubusercontent.com/tesseract-ocr/tessdata_fast/4.1.0/eng.traineddata
    export PATH=/opt/refs/bin:$PATH LD_LIBRARY_PATH=/opt/refs/lib
    crates/pdfc-bench/upstream/ocr/run.sh /tmp/tess-test /tmp/tessdata /tmp/ocr-upstream 5

## Results (x86-64, shared machine)

4-core Intel Xeon (AVX-512 VNNI), Ubuntu 24.04, Rust 1.97, Tesseract 5.5.5
built from source in `/opt/refs` (Release, OpenMP off, AVX2 integer kernel).
The machine was shared with other jobs (load average about 2 during this
run); the runs alternate, so both sides saw the same load. `run.sh ... 3`
on branch `perf/ocr-x86`:

| Round | Tesseract, TIFF list | Tesseract, PGM list | pdfc-ocr |
| --- | ---: | ---: | ---: |
| 1 | 30.8 s | 31.0 s | 15.9 s |
| 2 | 30.6 s | 29.8 s | 12.1 s |
| 3 | 29.9 s | 29.3 s | 14.4 s |

pdfc-ocr on `main` before that branch, same 36 PGM pages, alternating with
it: 17.3, 17.9 and 16.5 s (branch: 11.8, 12.1, 11.6 s). The text of every
page is identical before and after.

Accuracy (character error rate, whitespace-normalized, lower is better):

| Image | Tesseract (TIFF) | Tesseract (PGM) | pdfc-ocr |
| --- | ---: | ---: | ---: |
| `phototest` | 0.0000 | 0.0000 | 0.0000 |
| `eurotext` | 0.0218 | 0.0218 | 0.0218 |
| `8087_054.3B` | (no truth) | | 0.0677 away from Tesseract's text |

The third page is a 2560 x 3300 scan with a complex layout, where the two
engines' page segmentation differs; without a ground truth this says only
that the outputs differ, not which is better.
