"""Merge, split, encrypt, read, draw, compress and OCR PDFs.

>>> import pdfc
>>> document = pdfc.open("report.pdf")
>>> text = document[0].text()

Guide: https://github.com/megabyte0x/pdf-common/blob/main/docs/PYTHON.md
"""

from ._pdfc import (
    Document,
    Encryption,
    Font,
    Glyph,
    Image,
    InternalError,
    InvalidFileError,
    LimitError,
    MergeNote,
    OcrModel,
    OcrPage,
    OcrWord,
    Page,
    PasswordError,
    PdfaFinding,
    PdfcError,
    SignedError,
    TextSpan,
    UnsupportedError,
    __version__,
    merge,
    merge_to_file,
    office_to_pdf,
    open,
)

__all__ = [
    "Document",
    "Encryption",
    "Font",
    "Glyph",
    "Image",
    "InternalError",
    "InvalidFileError",
    "LimitError",
    "MergeNote",
    "OcrModel",
    "OcrPage",
    "OcrWord",
    "Page",
    "PasswordError",
    "PdfaFinding",
    "PdfcError",
    "SignedError",
    "TextSpan",
    "UnsupportedError",
    "__version__",
    "merge",
    "merge_to_file",
    "office_to_pdf",
    "open",
]
