"""Text, boxes, drawings and OCR."""

from __future__ import annotations

import io
from pathlib import Path

import fpdf
import pdfc
import pypdfium2
import pytest
from conftest import make_pdf
from PIL import Image, ImageChops, ImageStat


def picture(image: pdfc.Image) -> Image.Image:
    return Image.frombytes("RGB", image.size, image.data)


@pytest.fixture(scope="module")
def embedded(truetype: Path) -> bytes:
    """Text in an embedded font, two sizes on a line, three lines."""
    pdf = fpdf.FPDF()
    pdf.add_font("Body", fname=str(truetype))
    pdf.add_page()
    for x, y, size, text in (
        (20, 40, 20, "Größe zählt"),
        (70, 40, 36, "doch"),
        (20, 70, 20, "Αθήνα и Москва"),
    ):
        pdf.set_font("Body", size=size)
        pdf.text(x, y, text)
    return bytes(pdf.output())


def test_text(embedded: bytes) -> None:
    page = pdfc.open(embedded)[0]
    assert page.text().split("\n") == ["Größe zählt doch", "Αθήνα и Москва"]
    assert page.text(order="top-down").split("\n") == ["Größe zählt doch", "Αθήνα и Москва"]
    spans = page.spans()
    assert "".join(span.text for span in spans) == "Größe zählt dochΑθήνα и Москва"
    assert [round(span.size) for span in spans] == [20, 36, 20]
    assert [span.line_break for span in spans] == [False, True, False]
    with pytest.raises(ValueError, match="order"):
        page.text(order="random")  # type: ignore[arg-type]


def test_glyph_boxes_agree_with_pdfium(embedded: bytes) -> None:
    glyphs = [glyph for glyph in pdfc.open(embedded)[0].glyphs() if glyph.text.strip()]
    textpage = pypdfium2.PdfDocument(embedded)[0].get_textpage()
    others = [
        (textpage.get_text_range(index, 1), textpage.get_charbox(index, loose=False))
        for index in range(textpage.count_chars())
    ]
    others = [(text, box) for text, box in others if text.strip()]
    assert [glyph.text for glyph in glyphs] == [text for text, _ in others]
    for glyph, (text, (left, bottom, right, top)) in zip(glyphs, others, strict=True):
        # PDFium's box is around the ink, ours around the space it takes up.
        x0, y0, x1, y1 = glyph.bounds
        slack = 0.1 * glyph.size
        assert x0 - slack <= left <= right <= x1 + slack, text
        assert y0 - slack <= bottom <= top <= y1 + slack, text
        assert x1 - x0 <= right - left + 0.5 * glyph.size, text
        assert glyph.origin[0] == pytest.approx(x0, abs=0.01)


@pytest.mark.parametrize("rotation", [0, 90, 180, 270])
def test_render_agrees_with_pdfium(embedded: bytes, rotation: int) -> None:
    document = pdfc.open(embedded)
    document.rotate(rotation)
    ours = picture(document[0].render(dpi=144))
    page = pypdfium2.PdfDocument(document.to_bytes())[0]
    theirs = page.render(scale=2).to_pil().convert("RGB").resize(ours.size)
    assert ImageStat.Stat(ours.convert("L")).mean[0] < 254.5, "nothing drawn"
    difference = ImageStat.Stat(ImageChops.difference(ours, theirs)).mean
    assert max(difference) < 1.0


def test_image(embedded: bytes) -> None:
    image = pdfc.open(embedded)[0].render(dpi=72)
    assert image.size == (595, 842)
    assert len(image.data) == 595 * 842 * 3
    png = Image.open(io.BytesIO(image.to_png()))
    assert png.format == "PNG"
    assert png.convert("RGB").tobytes() == image.data


def test_render_limits(embedded: bytes) -> None:
    page = pdfc.open(embedded)[0]
    for dpi in (0, -1, float("nan"), float("inf")):
        with pytest.raises(ValueError, match="dpi"):
            page.render(dpi=dpi)
    with pytest.raises(pdfc.LimitError, match="dpi"):
        page.render(dpi=5000)
    for timeout in (0, -1, float("nan"), 1e9):
        with pytest.raises(ValueError, match="timeout"):
            page.render(timeout=timeout)
    page.render(dpi=10, timeout=None, threads=1, annotations=False)


def test_ocr_of_a_picture(ocr_model: Path, scan: bytes) -> None:
    model = pdfc.OcrModel(ocr_model)
    page = model.recognize(scan)
    assert [line for line in page.text.splitlines() if line] == [
        "The quick brown fox jumps",
        "over the lazy dog while",
        "42 invoices wait for payment",
    ]
    assert page.size == (1400, 420)
    assert page.confidence > 80
    fox = next(word for word in page.words if word.text == "fox")
    left, top, right, bottom = fox.bounds
    assert fox.line == 0 and 50 <= top < bottom <= 130 and 60 < left < right < 1400
    hocr = page.to_hocr()
    assert hocr.count("ocrx_word") >= 14 and "jumps" in hocr


def test_ocr_of_a_drawn_page(ocr_model: Path) -> None:
    document = pdfc.open(make_pdf(["Reading machines"]))
    model = pdfc.OcrModel(ocr_model.read_bytes(), words=["Reading", "machines"])
    assert model.recognize(document[0].render(dpi=300), threads=2).text == "Reading machines\n"
    assert model.recognize(document[0].render(dpi=300), layout="block").rotation == 0


def test_ocr_of_a_page_on_its_side(ocr_model: Path, scan: bytes) -> None:
    turned = io.BytesIO()
    Image.open(io.BytesIO(scan)).transpose(Image.Transpose.ROTATE_90).save(turned, "PNG")
    page = pdfc.OcrModel(ocr_model).recognize(turned.getvalue(), detect_rotation=True)
    assert page.rotation == 90
    assert page.text.startswith("The quick brown fox jumps\n")


def test_ocr_errors(ocr_model: Path, scan: bytes) -> None:
    with pytest.raises(pdfc.PdfcError):
        pdfc.OcrModel(b"no model")
    with pytest.raises(pdfc.InvalidFileError):
        pdfc.OcrModel(ocr_model.read_bytes()[:100_000])
    model = pdfc.OcrModel(ocr_model)
    with pytest.raises(pdfc.UnsupportedError):
        model.recognize(b"GIF89a")
    with pytest.raises(pdfc.PdfcError):
        model.recognize(scan[:500])
    with pytest.raises(ValueError, match="layout"):
        model.recognize(scan, layout="table")  # type: ignore[arg-type]
    with pytest.raises(ValueError, match="threads"):
        model.recognize(scan, threads=0)
