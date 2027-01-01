# pdfc

Merge, split, turn, encrypt, read, draw, compress and OCR PDFs, and turn Office files into PDFs. One wheel holds everything: there is no qpdf, Poppler, Ghostscript, Tesseract or LibreOffice to install, and no other Python package.

`pdfc` is a thin layer over the Rust crates of [pdf-common](https://github.com/megabyte0x/pdf-common), which are written from scratch from the public specifications.

```sh
pip install pdfc
```

Python 3.10 or later, on Linux (x86-64 and ARM64, glibc 2.17 or later), macOS (Apple silicon and Intel) and Windows (x86-64).

```python
import pdfc

document = pdfc.open("report.pdf")
print(len(document), "pages")
print(document[0].text())

with open("first-page.png", "wb") as file:
    file.write(document[0].render(dpi=150).to_png())

pdfc.merge_to_file(["cover.pdf", "report.pdf"], "both.pdf")
```

- **Edit:** merge, split, pick and turn pages, add or remove a password (AES-256 or AES-128). A merge keeps bookmarks, links, forms, attachments, layers and tags.
- **Read:** the text of a page, and every piece of text or glyph with its box.
- **Draw:** any page as RGB pixels or PNG.
- **OCR:** printed text, with a Tesseract model you supply.
- **Shrink and archive:** drop what a file doesn't use, scale pictures down, write and check PDF/A.
- **Convert:** DOCX, XLSX and PPTX to PDF.

The package is typed. Long work runs without the GIL, so threads run side by side. Whatever a file does wrong comes back as an exception under `pdfc.PdfcError`.

## What it can't do

- **Text:** pages with Type 3 fonts raise an exception. In our test of 612 real files, the text was right on 92% of the pages; other programs reach 98%.
- **PDF/A:** only plain files with embedded fonts convert as they are. For the others it can make a picture of each page.
- **Office files:** simple documents only. Compare the result with the original.
- **Files:** a PDF is read into memory whole.

The [guide](https://github.com/megabyte0x/pdf-common/blob/main/docs/PYTHON.md) has every function with an example, all limits, and why the package is built this way.

## Licence

[Apache-2.0](https://github.com/megabyte0x/pdf-common/blob/main/LICENSE). If you pass it on, or something built with it, include the licence and the credit in `NOTICE`. The wheel also holds fonts and tables under other free licences, whose texts are in it.
