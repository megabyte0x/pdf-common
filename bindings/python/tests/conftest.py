"""Inputs for the tests, made by other programs than pdfc, and the checks
that open what pdfc wrote with other programs."""

from __future__ import annotations

import io
import os
from pathlib import Path

import fpdf
import pypdfium2
import pytest
from PIL import Image, ImageDraw, ImageFont

REPOSITORY = Path(__file__).resolve().parents[3]
SIGNED = REPOSITORY / "crates/pdfc-sign/tests/data/certified.pdf"
WORDS = ["Alpha", "Bravo", "Charlie", "Delta", "Echo"]


def make_pdf(pages: list[str], size: str = "A4", font: str = "Helvetica") -> bytes:
    """A PDF by fpdf2 with one line of text on each page."""
    pdf = fpdf.FPDF(format=size)
    for text in pages:
        pdf.add_page()
        pdf.set_font(font, size=24)
        pdf.cell(text=text)
    return bytes(pdf.output())


def read_pages(data: bytes, password: str | None = None) -> list[str]:
    """The text of every page, as PDFium reads it."""
    document = pypdfium2.PdfDocument(data, password=password)
    try:
        return [page.get_textpage().get_text_range().strip() for page in document]
    finally:
        document.close()


@pytest.fixture(scope="session")
def five_pages() -> bytes:
    return make_pdf(WORDS)


@pytest.fixture(scope="session")
def picture_pdf() -> bytes:
    """A page with a JPEG picture at 600 dpi, by Pillow."""
    file = io.BytesIO()
    photo = Image.effect_noise((1200, 1200), 60).convert("RGB")
    photo.save(file, "PDF", resolution=600, quality=95)
    return file.getvalue()


@pytest.fixture(scope="session")
def truetype() -> Path:
    """A TrueType font, which every machine has somewhere."""
    font = ImageFont.truetype("DejaVuSans.ttf") if _has_dejavu() else None
    if font is not None:
        return Path(str(font.path))
    for path in (
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "C:/Windows/Fonts/arial.ttf",
    ):
        if Path(path).exists():
            return Path(path)
    pytest.skip("no TrueType font found")


def _has_dejavu() -> bool:
    try:
        ImageFont.truetype("DejaVuSans.ttf")
    except OSError:
        return False
    return True


@pytest.fixture(scope="session")
def ocr_model() -> Path:
    path = os.environ.get("PDFC_OCR_MODEL")
    if not path:
        pytest.skip("PDFC_OCR_MODEL names no eng.traineddata")
    return Path(path)


@pytest.fixture(scope="session")
def scan(truetype: Path) -> bytes:
    """A picture of three lines of print, as a PNG file."""
    image = Image.new("L", (1400, 420), 255)
    draw = ImageDraw.Draw(image)
    font = ImageFont.truetype(str(truetype), 56)
    for line, text in enumerate(
        ["The quick brown fox jumps", "over the lazy dog while", "42 invoices wait for payment"]
    ):
        draw.text((60, 50 + 110 * line), text, font=font, fill=0)
    file = io.BytesIO()
    image.save(file, "PNG")
    return file.getvalue()
