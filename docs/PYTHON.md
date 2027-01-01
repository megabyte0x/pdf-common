# pdfc for Python

`pdfc` is a Python package made from the Rust crates in this repository. One wheel holds everything: no qpdf, Tesseract, Ghostscript or LibreOffice to install, and no Python dependencies. The package is a thin layer. Every operation is a call into a `pdfc-*` crate.

It isn't on PyPI yet. Until it is, [build it from this repository](#build-it-yourself).

## Use it

```python
import pdfc

document = pdfc.open("report.pdf")
```

A source is a path, `bytes`, a binary file or a `Document`, in every function that takes one. Page numbers start at 0, as Python counts; `document[-1]` is the last page.

### Merge, split and turn

```python
# In one go, in memory.
both = pdfc.merge(["cover.pdf", document])

# For large files: reads one input at a time and writes as it goes.
notes = pdfc.merge_to_file(["cover.pdf", "report.pdf"], "both.pdf")
for note in notes:
    print(note.input, note.kind, note.count)

singles = document.split()                    # one PDF for each page
halves = document.split([range(2), [2, 3]])   # pages 0 and 1, then 2 and 3
picked = document.extract([3, 0])             # page 3, then page 0

document.rotate(90)                           # every page, clockwise
document.rotate(180, pages=[0])
document.save("turned.pdf")
```

A signed PDF raises `SignedError` in everything that writes a PDF, because the change would break the signature. Call `document.remove_signatures()` first, or pass `remove_signatures=True` to a merge, if you want it without.

### Encrypt and decrypt

```python
locked = document.to_bytes(
    encryption=pdfc.Encryption(
        user_password="open sesame",
        owner_password="a different one",
        allow=["print", "accessibility"],
    )
)

opened = pdfc.open(locked, password="open sesame")
opened.save("unlocked.pdf")   # without encryption, unless you ask for it
```

`allow` is a request to the program that shows the PDF, as it is in every PDF. Only the password protects the content.

### Read text

```python
page = document[0]
print(page.text())                    # in the order of the file
print(page.text(order="top-down"))    # by place on the page

for span in page.spans():
    print(span.text, span.bounds, span.font, span.size)
for glyph in page.glyphs():
    print(glyph.text, glyph.bounds)
```

Boxes are left, bottom, right and top in points, counted upward from the lower left corner, as `page.bounds` is.

### Draw pages

```python
image = page.render(dpi=150)
png = image.to_png()
width, height = image.size
rgb = image.data              # for Pillow: Image.frombytes("RGB", image.size, image.data)
```

A page that takes over 60 seconds raises `LimitError`. Set `timeout` to change that.

### OCR

pdfc has no models in it. Get the one for your language from [tessdata_fast](https://github.com/tesseract-ocr/tessdata_fast).

```python
model = pdfc.OcrModel("eng.traineddata")
result = model.recognize(page.render(dpi=300))
print(result.text)
for word in result.words:
    print(word.text, word.confidence, word.bounds)
```

It also takes a PNG, JPEG, PGM, PPM or PBM file. One model can be used from many threads.

### Compress and PDF/A

```python
smaller = document.compress()            # no picture changes
smallest = document.compress(dpi=150)    # pictures scaled down to 150 dpi, as JPEG

try:
    archive = document.to_pdfa("2b", title="Report")
except pdfc.UnsupportedError:
    # A picture of every page, in which nobody can search.
    archive = document.to_pdfa("2b", title="Report", rasterize_dpi=100)

for finding in document.check_pdfa("2b"):
    print(finding.rule, finding.detail)
```

### Office files

```python
pdf = pdfc.office_to_pdf("letter.docx")
pdf = pdfc.office_to_pdf("letter.docx", fonts=[pdfc.Font("DejaVuSans.ttf", "DejaVu Sans")])
```

Without fonts the text is set in Helvetica, Times and Courier, which have Western European letters only.

### When something is wrong

```
PdfcError
├── InvalidFileError    damaged, or not the kind of file it should be
├── PasswordError       needs a password, or the password is wrong
├── UnsupportedError    fine, but uses something pdfc can't handle here
│   └── SignedError     signed, and this would break the signature
├── LimitError          needs more memory or time than pdfc allows
└── InternalError       a bug in pdfc; please report it
```

A wrong argument raises `ValueError`, `TypeError` or `IndexError`, and a file that can't be read or written raises `OSError`, as elsewhere in Python. A panic in the Rust code becomes an `InternalError`. Two things can still end the program: running out of memory in Rust code, and a hostile file in a thread whose stack you made very small (under 128 KB).

### Threads

Everything but small lookups runs without the GIL, so a `ThreadPoolExecutor` uses all processors. A `Document` can be used from several threads at once; a change waits for the reads to end. `render` uses every processor for one page by itself; pass `threads=1` when you draw many pages side by side.

## What it can't do

| | |
| --- | --- |
| Text | Pages with Type 3 fonts, and some with optional content, raise `UnsupportedError`. On 612 real files the text was right on 92.0% of the pages, where other programs reach 98.5% ([details](benchmarks/UPSTREAM.md)). |
| Merging | At most 1,024 inputs. |
| Compressing | PDFs up to 64 MiB. Without `dpi` the gain is small for files that are already well made. JPEG and PNG pictures with decoding parameters are not scaled. |
| PDF/A | As it is, only for plain files with embedded fonts. As pictures, up to 40 million pixels in all: 18 A4 pages at 150 dpi. `check_pdfa` covers the rules pdfc knows; use veraPDF where you need certainty. |
| Office files | [The limits of pdfc-office](MEG-117.md). Some layout is ignored without an exception. |
| Files | Read into memory whole, up to 4 GiB. |
| Systems | No wheels for Alpine Linux (musl), Windows on ARM, free-threaded Python or PyPy. |
| Not in Python yet | Creating PDFs, filling forms, stamps, redaction, signatures, PDF/UA. The crates do these. |

## Build it yourself

You need Rust 1.88 or later and [maturin](https://www.maturin.rs).

```sh
git clone https://github.com/megabyte0x/pdf-common
cd pdf-common/bindings/python
python3 -m venv .venv && . .venv/bin/activate
pip install 'maturin>=1.9.4,<2'
maturin develop --release
```

To run the tests: `pip install -r tests/requirements.txt && pytest`. They make their inputs with other programs (fpdf2, python-docx and so on) and check what pdfc wrote with pikepdf (qpdf) and PDFium. Set `PDFC_OCR_MODEL` to an `eng.traineddata` file to run the OCR tests too.

`python3 scripts/check-python-package.py` checks that the version and licences are in step with the crates. After a change to a crate's dependencies, run `cargo update --workspace` in `bindings/python` for its lock file.

## Why it is built this way

The choices, made on January 1, 2027, and what else there was.

### What people use today

| Project | Python | What it uses for PDF work |
| --- | --- | --- |
| paperless-ngx | 3.11+ | OCRmyPDF, pikepdf (qpdf), pdf2image (Poppler) |
| OCRmyPDF | 3.11+ | pikepdf, pypdfium2, pdfminer.six, fpdf2, img2pdf, and the Tesseract program |
| markitdown | 3.10+ | pdfminer.six, pdfplumber, mammoth, python-pptx, openpyxl |
| docling | 3.10+ | pypdfium2, its own parser, Tesseract through tesserocr as an option |
| ragflow | 3.13 | python-docx, python-pptx, openpyxl, Pillow |
| marker | 3.10+ | pdftext (pypdfium2), surya-ocr |

These all start from a wheel or a system package for each job, and the usual trouble is the second kind: Poppler, Tesseract and LibreOffice don't come with `pip install`. So one wheel with no system library is the point of the package. Python 3.10 is the oldest version that three of the six still support.

### The choices

| Choice | Instead of | Why |
| --- | --- | --- |
| PyO3 | A C interface with ctypes or cffi | The crates have no C interface for this, and writing one means unsafe code. PyO3 lets the binding forbid unsafe code, and it turns a panic into an exception. It is the one outside library the package is built on. |
| maturin | setuptools-rust with cibuildwheel | One tool builds and names the wheel. With one wheel per system there is nothing for cibuildwheel to loop over. |
| One wheel for Python 3.10 and up (abi3) | One for each Python version | Five files for a release instead of 25, and the next Python works on the day it comes out. The cost: no free-threaded Python. |
| A Cargo workspace of its own in `bindings/python` | A crate under `crates/` | The crates have no outside dependencies and a check keeps it so. They also abort on a panic in release builds, where Python needs it to unwind. Nothing here can reach crates.io. |
| `pdfc` on PyPI | `pdfc-py`, `pdf-common` | The same as the crate, and the same as the name you import. |
| `pdfc.open()`, then `document[0]` | One function per job on file paths | pikepdf, pypdfium2 and PyMuPDF look alike here, so it reads as people expect. |
| Pages from 0 | Pages from 1, as in the crates | pikepdf, pypdf, PyMuPDF and pypdfium2 all do. |
| Exceptions by what you can do about them | One class per crate | A caller wants to ask for a password or skip a file, not to know which crate stopped. |
| `render` with `pdfc-view` | `pdfc-render` | `pdfc-view` draws any page and leaves out what is broken; `pdfc-render` refuses pages it can't draw exactly. |
| PyPI's trusted publishing | An API token | PyPI lets this repository's workflow upload, so there is no secret to keep or to leak. |

### Size

The Linux x86-64 wheel is 6.3 MB, with the fonts and tables for drawing pages without embedded fonts. For comparison, on January 1, 2027: pikepdf 3.0 MB, pypdfium2 4.1 MB, tesserocr 5.6 MB and PyMuPDF 69 MB.
