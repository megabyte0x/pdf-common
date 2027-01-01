"""MuPDF (through PyMuPDF) and pdf_oxide (its Python package) by the rule of `pdfc-docs draw` and `read`.

Usage: python_engines.py draw|read LIST ROUNDS [OUTDIR]
Same LIST and output lines as pdfc-docs. The work is done inside the C and Rust libraries; the
Python around each page costs microseconds. With OUTDIR, the text is kept for `text_check.py`.
"""
import os, sys, time

import pymupdf

pymupdf.TOOLS.mupdf_display_errors(False)
pymupdf.TOOLS.mupdf_display_warnings(False)
job, listed, rounds = sys.argv[1], sys.argv[2], int(sys.argv[3])
keep = sys.argv[4] if len(sys.argv) > 4 else None


def mupdf_draw(data, pages):
    doc = pymupdf.open(stream=data, filetype="pdf")
    for n in pages:
        doc[n - 1].get_pixmap(alpha=False)


def mupdf_read(data, pages):
    doc = pymupdf.open(stream=data, filetype="pdf")
    return [doc[n - 1].get_text() for n in pages]


engines = {"mupdf": mupdf_draw if job == "draw" else mupdf_read}
if job == "read":
    try:
        import pdf_oxide

        def oxide_read(data, pages):
            doc = pdf_oxide.PdfDocument.from_bytes(data)
            return [doc.extract_text(n - 1) for n in pages]

        engines["pdf_oxide"] = oxide_read
    except ImportError:
        pass
for line in open(listed):
    path, numbers = line.rstrip("\n").split("\t")
    pages = [int(n) for n in numbers.split(",")]
    name = os.path.basename(path)
    data = open(path, "rb").read()
    times, errors = {e: [] for e in engines}, {}
    for k in range(rounds + 1):
        for e, f in engines.items():
            if e in errors:
                continue
            start = time.perf_counter()
            try:
                got = f(data, pages)
            except Exception as x:
                errors[e] = repr(x)[:160].replace("\n", " ").replace("\t", " ")
                continue
            if k:
                times[e].append((time.perf_counter() - start) * 1e3)
            elif keep and got:
                with open(f"{keep}/{name}.{e}.txt", "w", errors="replace") as o:
                    o.write("\x0c".join(got))
    for e in engines:
        if e in errors:
            print(e, name, len(pages), "ERROR", errors[e], sep="\t", flush=True)
        elif rounds:
            t = sorted(times[e])
            print(e, name, len(pages), f"{t[0]:.4f}", f"{t[len(t) // 2]:.4f}", sep="\t", flush=True)
