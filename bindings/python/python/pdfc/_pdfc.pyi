"""Types and documentation of the compiled module.

Everything public is in ``pdfc``; this module is where it comes from.
"""

import os
from collections.abc import Iterable, Iterator
from typing import Literal, Protocol, SupportsIndex, TypeAlias, final, overload

class _BinaryFile(Protocol):
    def read(self) -> bytes: ...

_Path: TypeAlias = str | os.PathLike[str]
_Source: TypeAlias = _Path | bytes | bytearray | memoryview | _BinaryFile | Document
_Order: TypeAlias = Literal["content", "top-down"]
_PdfaLevel: TypeAlias = Literal["1b", "2b", "3b"]
_Permission: TypeAlias = Literal[
    "print",
    "print-high-quality",
    "modify",
    "copy",
    "annotate",
    "fill-forms",
    "accessibility",
    "assemble",
]

__version__: str

class PdfcError(Exception):
    """Base class of everything that can go wrong with a file."""

class InvalidFileError(PdfcError):
    """The input is damaged, or is not the kind of file it should be."""

class PasswordError(PdfcError):
    """The PDF needs a password, or the password is wrong."""

class UnsupportedError(PdfcError):
    """The input is fine, but uses something pdfc can't handle here."""

class SignedError(UnsupportedError):
    """The PDF is digitally signed, and the operation would break the signature."""

class LimitError(PdfcError):
    """The input needs more memory or work than pdfc allows."""

class InternalError(PdfcError):
    """A bug in pdfc. Please report it, with the file if you can share it."""

def open(source: _Source, *, password: str | None = None) -> Document:
    """Open a PDF from a path, bytes or a binary file.

    The whole file is read into memory. A damaged file is repaired where that
    is possible (see ``Document.is_repaired``).

    Raises ``PasswordError`` when the PDF needs a password or the password is
    wrong, and ``InvalidFileError`` when it is not a readable PDF.
    """

def merge(sources: Iterable[_Source], *, remove_signatures: bool = False) -> bytes:
    """Join PDFs into one, in the order you list them.

    Bookmarks, links, form fields, attachments, layers and tags are kept. At
    most 1,024 inputs.

    A signed input raises ``SignedError``, because merging breaks the
    signature. ``remove_signatures=True`` merges it without. An encrypted
    input has to be opened with ``pdfc.open`` first, and passed as a
    ``Document``.
    """

def merge_to_file(
    sources: Iterable[_Source], path: _Path, *, remove_signatures: bool = False
) -> list[MergeNote]:
    """Join PDFs into a file, and tell what had to be changed in them.

    As ``merge``, but the inputs are read one at a time and the result is
    written as it is made, so this needs far less memory for large files. The
    file at ``path`` is only replaced once the merge is complete, and can be
    one of the inputs.
    """

def office_to_pdf(
    source: _Source, *, fonts: Iterable[Font] | None = None, max_pages: int = 500
) -> bytes:
    """Convert a DOCX, XLSX or PPTX file to PDF.

    For simple documents. What can't be converted faithfully enough raises
    ``UnsupportedError``, but some layout settings are ignored without one, so
    compare the result with the original.

    Without ``fonts`` the text is set in Helvetica, Times and Courier, which
    have Western European letters only. Pass fonts for other scripts.
    """

@final
class Document:
    """An open PDF. Make one with ``pdfc.open``.

    ``document[0]`` is the first page, ``document[-1]`` the last, and a
    ``for`` loop gives them all. A document can be used from several threads
    at once.
    """

    @classmethod
    def open(cls, source: _Source, *, password: str | None = None) -> Document:
        """The same as ``pdfc.open``."""

    @property
    def page_count(self) -> int:
        """How many pages the PDF has, as ``len(document)`` also says."""

    @property
    def is_encrypted(self) -> bool:
        """Whether the file was encrypted.

        Saving writes the PDF without encryption unless you ask for it.
        """

    @property
    def is_repaired(self) -> bool:
        """Whether the file was damaged and had to be repaired to be read."""

    @property
    def is_signed(self) -> bool:
        """Whether the PDF carries a digital signature.

        Everything that writes a PDF raises ``SignedError`` for such a
        document until you call ``remove_signatures``.
        """

    def __len__(self) -> int: ...
    @overload
    def __getitem__(self, key: SupportsIndex, /) -> Page: ...
    @overload
    def __getitem__(self, key: slice, /) -> list[Page]: ...
    def __iter__(self) -> Iterator[Page]: ...
    def rotate(
        self, degrees: int, pages: Iterable[int] | None = None, *, absolute: bool = False
    ) -> None:
        """Turn pages clockwise, by a multiple of 90 degrees.

        ``pages`` are page numbers from 0; without it, every page turns.
        ``absolute=True`` turns them to this angle instead of by it.
        """

    def remove_signatures(self) -> int:
        """Remove the digital signatures, so that the PDF can be changed.

        Returns how many were removed.
        """

    def to_bytes(self, *, encryption: Encryption | None = None) -> bytes:
        """The PDF as bytes, written anew."""

    def save(self, path: _Path, *, encryption: Encryption | None = None) -> None:
        """Write the PDF to a file."""

    def extract(self, pages: Iterable[int]) -> bytes:
        """A new PDF with some of the pages, in the order you list them.

        Page numbers start at 0. A page can come more than once.
        """

    def split(self, parts: int | Iterable[Iterable[int]] = 1) -> list[bytes]:
        """Cut the PDF into several.

        A number makes a PDF of every so many pages. A list of lists of page
        numbers makes one PDF for each list: ``split([range(3), [3, 5]])``.
        """

    def compress(
        self, *, dpi: int | None = None, quality: int = 75, subset_fonts: bool = True
    ) -> bytes:
        """A smaller copy of the PDF, or the same when nothing can be saved.

        Without ``dpi`` no picture changes. With it, pictures that are shown
        at a higher resolution are scaled down to it and stored as JPEG, at a
        quality from 1 to 100; some kinds of picture stay as they are.
        ``subset_fonts`` drops the letters of embedded
        fonts that the PDF doesn't use, and fonts that are in it twice.
        """

    def to_pdfa(
        self,
        level: _PdfaLevel = "2b",
        *,
        title: str | None = None,
        rasterize_dpi: int | None = None,
        icc_profile: _Source | None = None,
    ) -> bytes:
        """The PDF as PDF/A, the format for archives.

        PDF/A forbids a lot, and pdfc converts plain documents with embedded
        fonts only. Others raise ``UnsupportedError``. For those,
        ``rasterize_dpi`` (1 to 600) makes a picture of every page, in which
        text can no longer be searched or copied. All pictures together may
        have 40 million pixels: 18 A4 pages at 150 dpi, or 4 at 300.

        ``icc_profile`` says what the colors mean; sRGB unless you pass one.
        """

    def check_pdfa(self, level: _PdfaLevel = "2b") -> list[PdfaFinding]:
        """What keeps the file from being PDF/A. Empty when nothing was found.

        This covers the rules pdfc knows, not the whole standard. Use veraPDF
        where you need certainty.
        """

@final
class Page:
    """A page of a ``Document``."""

    @property
    def index(self) -> int:
        """Where the page is in the document: 0 for the first."""

    @property
    def bounds(self) -> tuple[float, float, float, float]:
        """The visible part of the page: left, bottom, right, top.

        In PDF coordinates: points (1/72 inch), counted upward, before the
        page is turned. Boxes of text are in the same coordinates.
        """

    @property
    def size(self) -> tuple[float, float]:
        """Width and height as shown, in points."""

    @property
    def rotation(self) -> int:
        """How far the page is turned clockwise: 0, 90, 180 or 270."""

    def text(self, *, order: _Order = "content") -> str:
        """The text of the page, with a line break after each line.

        ``"content"`` gives it in the order of the file, which for most files
        is the order to read it in; ``"top-down"`` sorts the lines by their
        place on the page. A letter that the file gives no meaning becomes
        U+FFFD. Pages whose text pdfc can't read raise ``UnsupportedError``
        or ``InvalidFileError``, among them those with Type 3 fonts.
        """

    def spans(self, *, order: _Order = "content") -> list[TextSpan]:
        """Pieces of text in one font and size on one line, with their boxes."""

    def glyphs(self) -> list[Glyph]:
        """Every glyph with its box, in the order the page draws them."""

    def render(
        self,
        *,
        dpi: float = 150.0,
        annotations: bool = True,
        threads: int = 0,
        timeout: float | None = 60.0,
    ) -> Image:
        """Draw the page.

        ``threads=0`` uses every processor. A page that takes longer than
        ``timeout`` seconds raises ``LimitError``; None waits however long it
        takes, which for a hostile file can be very long.
        """

@final
class Glyph:
    """One glyph on a page."""

    @property
    def text(self) -> str:
        """The character, or several for a ligature."""

    @property
    def bounds(self) -> tuple[float, float, float, float]:
        """Left, bottom, right and top in PDF coordinates, as ``Page.bounds``.

        As wide as the space the glyph takes up, and from the lowest to the
        highest the font reaches, so the ink is usually smaller.
        """

    @property
    def origin(self) -> tuple[float, float]:
        """Where the glyph stands on its line."""

    @property
    def size(self) -> float:
        """The font size in points, as it appears on the page."""

    @property
    def font(self) -> str:
        """The font's name in the file."""

@final
class TextSpan:
    """A piece of text in one font and size on one line."""

    @property
    def text(self) -> str:
        """The text. It ends in a space when more follows on the line."""

    @property
    def bounds(self) -> tuple[float, float, float, float]:
        """Left, bottom, right and top in PDF coordinates, as ``Page.bounds``."""

    @property
    def size(self) -> float:
        """The font size in points, as it appears on the page."""

    @property
    def font(self) -> str:
        """The font's name in the file."""

    @property
    def line_break(self) -> bool:
        """Whether the line ends after this piece."""

@final
class Image:
    """A drawn page, with 8-bit red, green and blue for each pixel.

    For Pillow: ``PIL.Image.frombytes("RGB", image.size, image.data)``.
    """

    @property
    def size(self) -> tuple[int, int]:
        """Width and height in pixels."""

    @property
    def data(self) -> bytes:
        """The pixels: red, green and blue bytes, row by row from the top."""

    def to_png(self) -> bytes:
        """The picture as a PNG file."""

@final
class Encryption:
    """Passwords, cipher and permissions for a saved PDF.

    The user password opens the PDF. The owner password opens it too, and
    lifts the limits that ``allow`` sets. With an owner password alone,
    everyone can open the PDF.

    ``allow`` lists what people with the user password may do; None allows
    everything. Programs are asked to keep to it, but nothing forces them.

    Use ``"aes-128"`` only for readers that don't know ``"aes-256"``.
    """

    def __new__(
        cls,
        *,
        user_password: str = "",
        owner_password: str = "",
        algorithm: Literal["aes-256", "aes-128"] = "aes-256",
        allow: Iterable[_Permission] | None = None,
    ) -> Encryption: ...

@final
class MergeNote:
    """Something a merge changed or repaired in one of its inputs."""

    @property
    def input(self) -> int:
        """Which input, from 0."""

    @property
    def kind(self) -> str:
        """What happened.

        ``"recovered"``, ``"missing-objects"``, ``"page-tree-repaired"``,
        ``"signatures-removed"``, ``"xfa-removed"``, ``"fields-renamed"``,
        ``"scripts-not-followed"``, ``"untagged"``,
        ``"document-parts-removed"`` or ``"collection-removed"``.
        """

    @property
    def count(self) -> int | None:
        """How many, where the note counts something."""

@final
class PdfaFinding:
    """One thing that keeps a file from being PDF/A."""

    @property
    def rule(self) -> str:
        """What kind of rule it breaks, such as ``"font"`` or ``"metadata"``."""

    @property
    def detail(self) -> str:
        """What is wrong."""

    @property
    def object(self) -> int | None:
        """The number of the PDF object it is about, where there is one."""

@final
class Font:
    """A TrueType or OpenType font for ``office_to_pdf``.

    ``family`` is the name that the document calls it by. A font without one
    is used for letters that the others don't have.
    """

    def __new__(
        cls,
        source: _Source,
        family: str = "",
        *,
        bold: bool = False,
        italic: bool = False,
    ) -> Font: ...

@final
class OcrModel:
    """A model that reads printed text, from a Tesseract ``.traineddata`` file.

    pdfc comes without models. Get one for your language from
    https://github.com/tesseract-ocr/tessdata_fast.

    ``words`` makes the model prefer these words where it isn't sure.
    """

    def __new__(cls, source: _Source, *, words: Iterable[str] | None = None) -> OcrModel: ...
    def recognize(
        self,
        image: Image | _Source,
        *,
        layout: Literal["page", "block", "line"] = "page",
        deskew: bool = True,
        detect_rotation: bool = False,
        threads: int = 1,
    ) -> OcrPage:
        """Read the text in a picture.

        ``image`` is a drawn page, or a PNG, JPEG, PGM, PPM or PBM file. Draw
        pages at about 300 dpi for this. ``deskew`` straightens a slightly
        tilted scan, and ``detect_rotation`` finds out whether it lies on its
        side or upside down.
        """

@final
class OcrPage:
    """What a model read in a picture."""

    @property
    def text(self) -> str:
        """The text: a line for each line, and an empty one between blocks."""

    @property
    def words(self) -> list[OcrWord]:
        """The words in reading order."""

    @property
    def confidence(self) -> float:
        """How sure the model is of the words, on average: 0 to 100."""

    @property
    def rotation(self) -> int:
        """How far the picture had to be turned clockwise to be upright.

        0 unless ``detect_rotation`` was on.
        """

    @property
    def skew(self) -> float:
        """How far the lines were tilted, in degrees."""

    @property
    def size(self) -> tuple[int, int]:
        """Width and height of the picture in pixels."""

    def to_hocr(self) -> str:
        """The words and their places as an hOCR file."""

@final
class OcrWord:
    """One word a model read."""

    @property
    def text(self) -> str:
        """The word."""

    @property
    def bounds(self) -> tuple[int, int, int, int]:
        """Left, top, right and bottom in pixels, from the upper left corner."""

    @property
    def confidence(self) -> float:
        """How sure the model is: 0 to 100."""

    @property
    def line(self) -> int:
        """The line it is on, counted from 0 over the whole picture."""

    @property
    def block(self) -> int:
        """The block it is in, counted from 0."""
