# Whole-file jobs on real PDFs, against programs and libraries that do the same

The rows in `benches/` time single crates on generated input. This harness times what an app
does with a file: draw it, read its text, merge, split, turn, compress, encrypt. It also says
**which files each tool gets right**, because a fast wrong answer is worth nothing.

| Rival | Version | Jobs | How it runs |
| --- | --- | --- | --- |
| [darkline](https://github.com/anomalyco/darkline) | 1.10.2, its release build for Linux x64 | all | its program |
| [pdfblood](https://github.com/ohernandezdev/pdfblood) | 0.7.1, the program in its PyPI package | all but drawing | its program |
| [hayro](https://github.com/LaurenzV/hayro) | 0.10.0 | drawing | in process |
| PDFium | chromium/8244 (pdfium-binaries) | drawing, text | in process |
| MuPDF | 1.28.7, through PyMuPDF 2.3 | drawing, text | in process, warm Python |
| [pdf_oxide](https://github.com/yfedoseev/pdf_oxide) | 0.3.82, its PyPI package | text | in process, warm Python |

| File | What it does |
| --- | --- |
| `src/main.rs` | `pdfc-docs`: each job as a command, and the in-process races |
| `coverage.py` | runs every tool on every file and checks what comes out against MuPDF, Poppler and qpdf |
| `summary.py` | prints the counts; writes the lists of files that all engines draw right |
| `speed.py`, `meas.c` | time and peak memory of the programs, by turns, only on files that all of them got right |
| `python_engines.py` | the in-process races for MuPDF and pdf_oxide |
| `pdfblood-run.patch` | adds `pdfc-docs` to pdfblood's own benchmark (`benchmark/run.py` at v0.7.1) |

The rule for drawing in process is that of hayro's own `render_bench`: open the file from
memory, draw the pages at one pixel per point, write no picture files.

## Files

646 PDFs: 200 from Ubuntu 24.04 packages and 446 from the source packages of eleven PDF tools
on PyPI. They are not ours to republish, so the repository holds no copy.
Two of them are left out because MuPDF, one of the judges, hangs on them.

## Commands

```sh
cargo build --release && cc -O2 -o meas meas.c
export PDFC_DOCS=$PWD/target/release/pdfc-docs DARKLINE=/path/to/darkline PDFBLOOD=/path/to/pdfblood
export MEAS=$PWD/meas PDFC_PDFIUM_LIB=/path/to/libpdfium.so
pip install pymupdf==2.3 pdf-oxide==0.3.82 numpy      # and poppler-utils, qpdf from the system

python3 coverage.py corpus coverage.jsonl
python3 summary.py coverage corpus=coverage.jsonl --lists .
for op in text draw rotate split compress encrypt merge; do
  python3 speed.py speed-$op.json 3 $op corpus=coverage.jsonl
done

$PDFC_DOCS draw draw.list 5 > draw.tsv;  python3 python_engines.py draw draw.list 5 > draw-mupdf.tsv
$PDFC_DOCS read read.list 5 > read.tsv;  python3 python_engines.py read read.list 5 > read-python.tsv
python3 summary.py inprocess draw.tsv draw-mupdf.tsv
```

Results are in [`docs/benchmarks/UPSTREAM.md`](../../../../docs/benchmarks/UPSTREAM.md).
