"""Errors, hostile files, threads."""

from __future__ import annotations

import random
import threading
import time
from collections.abc import Callable
from concurrent.futures import ThreadPoolExecutor

import pdfc
import pytest
from conftest import WORDS, make_pdf
from pdfc import _pdfc

# Half of the smallest stack that CPython gives a thread on Linux, macOS or
# Windows. Without optimization, functions need several times as much.
DEBUG_BUILD = hasattr(_pdfc, "panic")
STACK_BYTES = (2048 if DEBUG_BUILD else 512) * 1024


def test_the_exceptions_form_a_family() -> None:
    for error in (
        pdfc.InvalidFileError,
        pdfc.PasswordError,
        pdfc.UnsupportedError,
        pdfc.LimitError,
        pdfc.InternalError,
    ):
        assert issubclass(error, pdfc.PdfcError)
        assert error.__module__ == "pdfc"
    assert issubclass(pdfc.SignedError, pdfc.UnsupportedError)
    assert issubclass(pdfc.PdfcError, Exception)


def test_what_is_not_a_file() -> None:
    for data in (b"", b"%PDF-1.7", b"\x00" * 1000, b"%PDF-1.7\n%%EOF"):
        with pytest.raises(pdfc.InvalidFileError):
            pdfc.open(data)
    with pytest.raises(FileNotFoundError) as caught:
        pdfc.open("no such file.pdf")
    assert caught.value.filename == "no such file.pdf"
    for wrong in (None, 5, ["a.pdf"]):
        with pytest.raises(TypeError, match="expected a path"):
            pdfc.open(wrong)  # type: ignore[arg-type]


def test_a_text_file_object_is_a_type_error(tmp_path) -> None:  # type: ignore[no-untyped-def]
    path = tmp_path / "x.pdf"
    path.write_text("x")
    with open(path) as file, pytest.raises(TypeError, match="binary"):
        pdfc.open(file)  # type: ignore[arg-type]


def use(data: bytes) -> None:
    """Does everything to a file, which may only fail as it should."""
    try:
        document = pdfc.open(data)
    except pdfc.InternalError:
        raise
    except pdfc.PdfcError:
        return
    operations: list[Callable[[], object]] = [
        document.to_bytes,
        document.split,
        document.compress,
        document.check_pdfa,
        document.to_pdfa,
        lambda: pdfc.merge([document, data]),
        lambda: document[0].text(),
        lambda: document[0].spans(),
        lambda: document[0].glyphs(),
        lambda: document[0].render(dpi=20, threads=1, timeout=5),
        lambda: document.rotate(90),
    ]
    for operation in operations:
        try:
            operation()
        except pdfc.InternalError:
            raise
        except pdfc.PdfcError:
            pass


@pytest.mark.parametrize("seed", range(8))
def test_damaged_files_never_crash(five_pages: bytes, picture_pdf: bytes, seed: int) -> None:
    rng = random.Random(seed)
    for base in (five_pages, picture_pdf, pdfc.open(five_pages).to_bytes()):
        for _ in range(6):
            data = bytearray(base)
            for _ in range(rng.randint(1, 30)):
                data[rng.randrange(len(data))] = rng.randrange(256)
            if rng.random() < 0.3:
                del data[rng.randrange(len(data)) :]
            use(bytes(data))


def deep(depth: int) -> bytes:
    """A page whose dictionary and contents nest `depth` levels."""
    nest = b"[" * depth + b"]" * depth
    content = b"q " * depth + b"/Span <</A " + nest + b">> BDC EMC"
    return (
        b"%PDF-1.7\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n"
        b"2 0 obj<</Type/Pages/Count 1/Kids[3 0 R]>>endobj\n"
        b"3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 9 9]/Contents 4 0 R/X "
        + nest
        + b">>endobj\n4 0 obj<</Length %d>>stream\n" % len(content)
        + content
        + b"\nendstream endobj\ntrailer<</Root 1 0 R/Size 5>>\n%%EOF"
    )


def forms(depth: int) -> bytes:
    """A page that draws a form that draws a form, and so on."""
    objects = [
        b"<</Type/Catalog/Pages 2 0 R>>",
        b"<</Type/Pages/Count 1/Kids[3 0 R]>>",
        b"<</Type/Page/Parent 2 0 R/MediaBox[0 0 9 9]/Contents 4 0 R/Resources 5 0 R>>",
        b"<</Length 5>>stream\n/F Do\nendstream",
        b"<</XObject<</F 6 0 R>>>>",
    ]
    for number in range(7, 7 + depth):
        objects.append(
            b"<</Type/XObject/Subtype/Form/BBox[0 0 9 9]/Length 5"
            b"/Resources<</XObject<</F %d 0 R>>>>>>stream\n/F Do\nendstream" % number
        )
    body = b"".join(b"%d 0 obj%s endobj\n" % pair for pair in enumerate(objects, 1))
    return b"%PDF-1.7\n" + body + b"trailer<</Root 1 0 R/Size 5>>\n%%EOF"


@pytest.mark.parametrize("make", [deep, forms])
@pytest.mark.parametrize("depth", [30, 200, 255, 256, 257, 5_000, 200_000])
def test_deep_nesting_fits_a_small_stack(make: Callable[[int], bytes], depth: int) -> None:
    """A stack overflow would end the process, not raise."""
    failures: list[BaseException] = []

    def work() -> None:
        try:
            use(make(depth))
        except BaseException as error:  # noqa: BLE001
            failures.append(error)

    before = threading.stack_size(STACK_BYTES)
    try:
        thread = threading.Thread(target=work)
        thread.start()
        thread.join()
    finally:
        threading.stack_size(before)
    assert failures == []


def longest_wait_during(work: Callable[[], object]) -> tuple[float, float]:
    """How long `work` took, and how long it kept other threads waiting."""
    running = threading.Event()
    done = threading.Event()
    longest = 0.0

    def tick() -> None:
        nonlocal longest
        last = time.perf_counter()
        running.set()
        while not done.is_set():
            time.sleep(0.001)
            now = time.perf_counter()
            longest = max(longest, now - last)
            last = now

    ticker = threading.Thread(target=tick)
    ticker.start()
    running.wait()
    start = time.perf_counter()
    work()
    took = time.perf_counter() - start
    done.set()
    ticker.join()
    return took, longest


def test_other_threads_run_meanwhile() -> None:
    """Holding the GIL would stop the ticking for as long as the work takes."""
    big = make_pdf([f"Page {number}" for number in range(300)])
    document = pdfc.open(big)
    merged = pdfc.merge([big] * 40)
    drawn = document[0].render(dpi=600)
    operations: dict[str, Callable[[], object]] = {
        "open": lambda: pdfc.open(merged),
        "merge": lambda: pdfc.merge([big] * 40),
        "split": document.split,
        "render": lambda: document[0].render(dpi=600, threads=1),
        "png": drawn.to_png,
    }
    for name, operation in operations.items():
        # The machine may be busy with something else for a moment.
        attempts = [longest_wait_during(operation) for _ in range(3)]
        assert any(wait < max(took / 2, 0.03) for took, wait in attempts), (name, attempts)


def test_one_document_in_many_threads(five_pages: bytes) -> None:
    document = pdfc.open(five_pages)

    def work(number: int) -> str:
        page = document[number % 5]
        if number % 7 == 0:
            document.rotate(360)
        if number % 3 == 0:
            page.render(dpi=30, threads=1)
        document.to_bytes()
        return page.text().strip()

    with ThreadPoolExecutor(8) as pool:
        assert list(pool.map(work, range(100))) == WORDS * 20


def test_a_panic_becomes_an_exception() -> None:
    if not DEBUG_BUILD:
        pytest.skip("built without the panic-test feature, as it should be for users")
    with pytest.raises(pdfc.InternalError, match="internal error in pdfc: a test"):
        _pdfc.panic()  # type: ignore[attr-defined]
