"""Read a PDF on stdin. Return seconds per warm operation and the last output."""
import statistics
import sys
import time

engine, mode, repeats = sys.argv[1:]
data = sys.stdin.buffer.read()
if engine == "PyMuPDF":
    import pymupdf

    doc = pymupdf.open(stream=data, filetype="pdf")
    page = doc[0]

    def text():
        return page.get_text("text")

    def render():
        return page.get_pixmap(alpha=False, annots=False)

    def rgb(result):
        assert (result.width, result.height, result.n) == (595, 842, 3)
        return result.samples

    def position():
        line = page.get_text("dict")["blocks"][0]["lines"][0]
        x, y = line["spans"][0]["origin"]
        return x, 842 - y

else:
    import pypdfium2 as pdfium

    doc = pdfium.PdfDocument(data)
    page = doc[0]

    def text():
        tp = page.get_textpage()
        try:
            return tp.get_text_bounded()
        finally:
            tp.close()

    def render():
        return page.render(scale=1, rev_byteorder=True, draw_annots=False,
                           force_bitmap_format=pdfium.raw.FPDFBitmap_BGR)

    def rgb(result):
        assert (result.width, result.height, result.n_channels) == (595, 842, 3)
        buf = bytes(result.buffer)
        return b"".join(buf[i:i + 595 * 3] for i in range(0, len(buf), result.stride))

    def position():
        import ctypes
        tp = page.get_textpage()
        x, y = ctypes.c_double(), ctypes.c_double()
        assert pdfium.raw.FPDFText_GetCharOrigin(tp, 0, x, y)
        tp.close()
        return x.value, y.value

op = text if mode == "text" else render
for _ in range(3):
    op()
times = []
count = int(repeats)
assert 1 <= count <= 100
for _ in range(5):
    start = time.perf_counter()
    for _ in range(count):
        result = op()
    times.append((time.perf_counter() - start) / count)
payload = result.encode() if mode == "text" else rgb(result)
x, y = position() if mode == "text" else (0, 0)
sys.stdout.buffer.write(f"{statistics.median(times)} {x} {y}\n".encode() + payload)
