"""PDF/A and Office files."""

from __future__ import annotations

import io
from pathlib import Path

import docx
import openpyxl
import pdfc
import pptx
import pytest
from conftest import make_pdf, read_pages
from PIL import Image, ImageCms


def test_pdfa_of_a_document_with_embedded_fonts(truetype: Path) -> None:
    letter = docx.Document()
    letter.add_paragraph("For the archive")
    letter.styles["Normal"].font.name = "House Style"
    fonts = [pdfc.Font(truetype, "House Style")]
    plain = pdfc.open(pdfc.office_to_pdf(saved(letter), fonts=fonts))
    assert {finding.rule for finding in plain.check_pdfa()} >= {"metadata", "output-intent"}
    archive = plain.to_pdfa(title="A <title> & more")
    assert pdfc.open(archive).check_pdfa() == []
    assert read_pages(archive) == ["For the archive"]


def test_pdfa_needs_pictures_for_other_documents() -> None:
    # Helvetica is not embedded.
    document = pdfc.open(make_pdf(["Plain"]))
    with pytest.raises(pdfc.UnsupportedError, match="rasterize_dpi"):
        document.to_pdfa()
    for level in ("1b", "2b", "3b"):
        archive = pdfc.open(document.to_pdfa(level, rasterize_dpi=50))
        assert archive.check_pdfa(level) == []
        assert min(archive[0].render(dpi=50).data) < 128, "an empty page"
    with pytest.raises(ValueError, match="level"):
        document.to_pdfa("4")  # type: ignore[arg-type]
    with pytest.raises(ValueError, match="rasterize_dpi"):
        document.to_pdfa(rasterize_dpi=601)
    with pytest.raises(pdfc.LimitError, match="split"):
        pdfc.open(make_pdf(["x"] * 5)).to_pdfa(rasterize_dpi=300)


def test_the_built_in_color_profile_is_srgb() -> None:
    pikepdf = pytest.importorskip("pikepdf")
    archive = pdfc.open(make_pdf(["x"])).to_pdfa(rasterize_dpi=20)
    with pikepdf.open(io.BytesIO(archive)) as document:
        profile = document.Root.OutputIntents[0].DestOutputProfile.read_bytes()
    colors = Image.frombytes("RGB", (256, 3), bytes(i * 37 % 256 for i in range(256 * 9)))
    converted = ImageCms.profileToProfile(
        colors,
        ImageCms.ImageCmsProfile(io.BytesIO(profile)),
        ImageCms.createProfile("sRGB"),
    )
    assert converted is not None
    worst = max(abs(a - b) for a, b in zip(colors.tobytes(), converted.tobytes(), strict=True))
    assert worst <= 1


def saved(document: object) -> bytes:
    file = io.BytesIO()
    document.save(file)  # type: ignore[attr-defined]
    return file.getvalue()


def test_word() -> None:
    document = docx.Document()
    document.add_heading("Report", 1)
    document.add_paragraph("Everything went well.")
    table = document.add_table(1, 2)
    table.cell(0, 0).text, table.cell(0, 1).text = "left", "right"
    (text,) = read_pages(pdfc.office_to_pdf(saved(document)))
    for part in ("Report", "Everything went well.", "left", "right"):
        assert part in text


def test_excel(tmp_path: Path) -> None:
    book = openpyxl.Workbook()
    sheet = book.create_sheet("Prices", 0)
    sheet.append(["Item", "Price"])
    sheet.append(["Pencil", 1.5])
    path = tmp_path / "prices.xlsx"
    book.save(path)
    text = " ".join(read_pages(pdfc.office_to_pdf(path)))
    assert "Pencil" in text and "1.5" in text


def test_powerpoint() -> None:
    show = pptx.Presentation()
    for title in ("First", "Second"):
        slide = show.slides.add_slide(show.slide_layouts[5])
        slide.shapes.title.text = title
    pages = read_pages(pdfc.office_to_pdf(saved(show)))
    assert len(pages) == 2 and "First" in pages[0] and "Second" in pages[1]
    with pytest.raises(pdfc.LimitError):
        pdfc.office_to_pdf(saved(show), max_pages=1)


def test_fonts_for_other_scripts(truetype: Path) -> None:
    document = docx.Document()
    document.add_paragraph("Привет, мир")
    data = saved(document)
    with pytest.raises(pdfc.PdfcError):
        pdfc.office_to_pdf(data)
    (text,) = read_pages(pdfc.office_to_pdf(data, fonts=[pdfc.Font(truetype)]))
    assert text == "Привет, мир"


def test_office_errors() -> None:
    with pytest.raises(pdfc.PdfcError):
        pdfc.office_to_pdf(b"not a zip")
    with pytest.raises(ValueError, match="max_pages"):
        pdfc.office_to_pdf(b"", max_pages=0)
