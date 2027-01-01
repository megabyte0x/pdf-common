"""Opening, turning, cutting, joining and saving."""

from __future__ import annotations

import io
import os
from pathlib import Path
from typing import Any

import pdfc
import pypdfium2
import pytest
from conftest import SIGNED, WORDS, make_pdf, read_pages


@pytest.mark.parametrize("kind", ["str", "path", "bytes", "bytearray", "memoryview", "file", "io"])
def test_open_takes_what_python_calls_a_file(five_pages: bytes, tmp_path: Path, kind: str) -> None:
    path = tmp_path / "fünf Seiten.pdf"
    path.write_bytes(five_pages)
    with open(path, "rb") as file:
        sources: dict[str, Any] = {
            "str": str(path),
            "path": path,
            "bytes": five_pages,
            "bytearray": bytearray(five_pages),
            "memoryview": memoryview(five_pages),
            "file": file,
            "io": io.BytesIO(five_pages),
        }
        document = pdfc.open(sources[kind])
    assert len(document) == document.page_count == 5
    assert not document.is_encrypted
    assert not document.is_signed
    assert not document.is_repaired


def test_pages_are_a_sequence(five_pages: bytes) -> None:
    document = pdfc.open(five_pages)
    assert [page.text().strip() for page in document] == WORDS
    assert document[-1].index == 4
    assert [page.index for page in document[1:4]] == [1, 2, 3]
    assert [page.index for page in document[::-2]] == [4, 2, 0]
    for number in (5, -6, 10**30):
        with pytest.raises(IndexError):
            document[number]
    with pytest.raises(TypeError):
        document["1"]  # type: ignore[call-overload]


def test_page_size_and_rotation(five_pages: bytes) -> None:
    document = pdfc.open(five_pages)
    page = document[0]
    assert page.size == pytest.approx((595.28, 841.89), abs=0.01)
    assert page.bounds == pytest.approx((0, 0, 595.28, 841.89), abs=0.01)
    document.rotate(90, [0, 2])
    document.rotate(-90, [2])
    assert [page.rotation for page in document] == [90, 0, 0, 0, 0]
    assert page.size == pytest.approx((841.89, 595.28), abs=0.01)
    document.rotate(180, absolute=True)
    assert [page.rotation for page in document] == [180] * 5
    saved = pypdfium2.PdfDocument(document.to_bytes())
    assert [page.get_rotation() for page in saved] == [180] * 5
    with pytest.raises(ValueError, match="90"):
        document.rotate(45)
    with pytest.raises(IndexError):
        document.rotate(90, [5])


def test_extract_and_split(five_pages: bytes) -> None:
    document = pdfc.open(five_pages)
    assert read_pages(document.extract([4, 0, 0])) == ["Echo", "Alpha", "Alpha"]
    assert read_pages(document.extract(range(1, 3))) == ["Bravo", "Charlie"]
    assert [read_pages(part) for part in document.split()] == [[word] for word in WORDS]
    assert [len(read_pages(part)) for part in document.split(2)] == [2, 2, 1]
    parts = document.split([range(3), [3, -1]])
    assert [read_pages(part) for part in parts] == [WORDS[:3], WORDS[3:]]
    wrong: Any
    for wrong in (0, -1, [[]]):
        with pytest.raises(ValueError, match="page"):
            document.split(wrong)
    with pytest.raises(ValueError, match="no pages"):
        document.extract([])
    with pytest.raises(IndexError):
        document.extract([5])


def test_save(five_pages: bytes, tmp_path: Path) -> None:
    path = tmp_path / "out.pdf"
    pdfc.open(five_pages).save(path)
    assert read_pages(path.read_bytes()) == WORDS
    with pytest.raises(FileNotFoundError) as caught:
        pdfc.open(five_pages).save(tmp_path / "no" / "out.pdf")
    assert Path(caught.value.filename) == tmp_path / "no" / "out.pdf"


def test_merge(five_pages: bytes, tmp_path: Path) -> None:
    other = make_pdf(["Foxtrot"])
    path = tmp_path / "in.pdf"
    path.write_bytes(other)
    turned = pdfc.open(other)
    turned.rotate(90)
    merged = pdfc.merge([five_pages, path, turned])
    assert read_pages(merged) == [*WORDS, "Foxtrot", "Foxtrot"]
    assert pdfc.open(merged)[6].rotation == 90
    with pytest.raises(ValueError, match="nothing"):
        pdfc.merge([])
    with pytest.raises(pdfc.InvalidFileError, match="input 1"):
        pdfc.merge([five_pages, b"not a PDF", five_pages])


def test_merge_to_file_can_replace_an_input(five_pages: bytes, tmp_path: Path) -> None:
    path = tmp_path / "all.pdf"
    path.write_bytes(five_pages)
    assert pdfc.merge_to_file([path, path, five_pages], path) == []
    assert read_pages(path.read_bytes()) == WORDS * 3
    assert os.listdir(tmp_path) == ["all.pdf"]


def test_a_failed_merge_leaves_the_file_alone(five_pages: bytes, tmp_path: Path) -> None:
    path = tmp_path / "all.pdf"
    path.write_bytes(b"precious")
    with pytest.raises(pdfc.InvalidFileError, match="input 1"):
        pdfc.merge_to_file([five_pages, b"broken"], path)
    with pytest.raises(FileNotFoundError, match="gone"):
        pdfc.merge_to_file([five_pages, tmp_path / "gone.pdf"], path)
    assert path.read_bytes() == b"precious"
    assert os.listdir(tmp_path) == ["all.pdf"]


def test_signed_documents_are_refused_until_asked() -> None:
    document = pdfc.open(SIGNED)
    assert document.is_signed
    document[0].text()
    document[0].render(dpi=20)
    for write in (
        document.to_bytes,
        lambda: document.rotate(90),
        lambda: document.extract([0]),
        document.split,
        document.compress,
        lambda: pdfc.merge([SIGNED]),
    ):
        with pytest.raises(pdfc.SignedError, match="signature"):
            write()
    assert len(read_pages(pdfc.merge([SIGNED], remove_signatures=True))) == len(document)
    assert document.remove_signatures() >= 1
    assert not document.is_signed
    assert len(read_pages(document.to_bytes())) == len(document)


def test_compress(picture_pdf: bytes) -> None:
    document = pdfc.open(picture_pdf)
    lossless = document.compress()
    assert len(lossless) <= len(picture_pdf)
    small = document.compress(dpi=100, quality=60)
    assert len(small) < len(picture_pdf) / 10
    image = next(iter(pypdfium2.PdfDocument(small)[0].get_objects()))
    assert max(image.get_px_size()) <= 210
    with pytest.raises(ValueError, match="quality"):
        document.compress(quality=0)
    with pytest.raises(ValueError, match="dpi"):
        document.compress(dpi=0)


def test_few_objects_with_high_numbers_are_numbered_anew() -> None:
    """qpdf takes object numbers far above the length of a file for damage."""
    pikepdf = pytest.importorskip("pikepdf")
    sparse = _numbered_from(6000)
    for data in (pdfc.open(sparse).to_bytes(), pdfc.open(sparse).compress()):
        with pikepdf.open(io.BytesIO(data)) as document:
            assert len(document.pages) == 1


def _numbered_from(first: int) -> bytes:
    bodies = [
        f"<</Type/Catalog/Pages {first + 1} 0 R>>",
        f"<</Type/Pages/Count 1/Kids[{first + 2} 0 R]>>",
        f"<</Type/Page/Parent {first + 1} 0 R/MediaBox[0 0 9 9]>>",
    ]
    data = b"%PDF-1.7\n"
    offsets = []
    for number, body in enumerate(bodies, first):
        offsets.append(len(data))
        data += f"{number} 0 obj\n{body}\nendobj\n".encode()
    start = len(data)
    entries = "".join(f"{offset:010} 00000 n \n" for offset in offsets)
    data += f"xref\n0 1\n0000000000 65535 f \n{first} 3\n{entries}".encode()
    data += f"trailer<</Size {first + 3}/Root {first} 0 R>>\nstartxref\n{start}\n%%EOF\n".encode()
    return data
