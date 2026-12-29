#!/usr/bin/env python3
"""Compares the fonts of pdfc-view with MuPDF and FreeType on real files.

    ls corpus/*.pdf > list; mkdir dump
    FONT_DUMP_IN=list FONT_DUMP_OUT=dump cargo test --release -p pdfc-view -- --ignored dump_corpus
    python3 compare_fonts.py list dump

Needs pymupdf and freetype-py. For the first page of every file it tells how
many of the characters MuPDF shows are at the same place and with the same
glyph here, and how many glyphs of embedded fonts have the box that FreeType
finds without hints (fonts FreeType always hints will differ).
"""
import collections
import io
import multiprocessing
import sys
from pathlib import Path

import freetype
import pymupdf

pymupdf.TOOLS.mupdf_display_errors(False)
pymupdf.TOOLS.mupdf_display_warnings(False)
FLAGS = freetype.FT_LOAD_NO_SCALE | freetype.FT_LOAD_NO_HINTING | freetype.FT_LOAD_NO_BITMAP

Char = collections.namedtuple("Char", "font code glyph gid x y width box")


def read_dump(path):
    fonts, chars = {}, []
    for line in path.read_text(errors="replace").splitlines():
        w = line.split()
        if w and w[0] == "F":
            fonts[w[1]] = (w[2], int(w[3]), " ".join(w[4:]))
        elif w and w[0] == "C":
            box = None if w[8] == "-" else [float(v) for v in w[8:12]]
            chars.append(Char(w[1], int(w[2]), int(w[3]), int(w[4]), *map(float, w[5:8]), box))
    return fonts, chars


def compare_text(doc, fonts, chars):
    """Characters MuPDF shows, those also placed here, those of embedded
    fonts and those of them with the same glyph."""
    page = doc[0]
    page.set_rotation(0)
    back = ~page.transformation_matrix
    grid = collections.defaultdict(list)
    for c in chars:
        grid[round(c.x * 2), round(c.y * 2)].append(c)
    n = collections.Counter()
    for span in page.get_texttrace():
        size = span["size"]
        for _, gid, origin, _ in span["chars"]:
            p = pymupdf.Point(origin) * back
            reach = 1 + int(size / 10)
            near = [
                c
                for i in range(-reach, reach + 1)
                for j in (-1, 0, 1)
                for c in grid.get((round(p.x * 2) + i, round(p.y * 2) + j), ())
                if abs(c.x - p.x) < 0.06 + abs(p.x) * 1e-4 + size / 20 and abs(c.y - p.y) < 0.06 + abs(p.y) * 1e-4
            ]
            n["shown"] += 1
            n["placed"] += bool(near)
            near = [c for c in near if fonts[c.font][1] and fonts[c.font][0] != "type3"]
            n["embedded"] += bool(near)
            # A negative glyph is one more character of a ligature.
            n["same glyph"] += any(gid < 0 or gid in (c.gid, c.glyph) or (gid == 0 and c.gid < 0) for c in near)
    return n


def outline_box(outline):
    """The box of the control points on the curve's contours of two or more."""
    start, points = 0, []
    for end in outline.contours:
        if end > start:
            points += outline.points[start : end + 1]
        start = end + 1
    if not points:
        return None
    xs, ys = zip(*points)
    return [min(xs), min(ys), max(xs), max(ys)]


def compare_shapes(doc, fonts, chars):
    n, faces = collections.Counter(), {}
    for c in {(c.font, c.glyph): c for c in chars}.values():
        kind, xref, _ = fonts[c.font]
        if not xref or kind == "type3" or c.gid < 0:
            continue
        if xref not in faces:
            data = doc.xref_stream(xref)
            try:
                faces[xref] = freetype.Face(io.BytesIO(data)), data[:1] == b"\x01" and kind == "composite"
            except Exception:
                faces[xref] = None
        if not faces[xref]:
            continue
        face, by_cid = faces[xref]
        try:
            face.load_glyph(c.glyph if by_cid else c.gid, FLAGS)
        except Exception:
            continue
        box = outline_box(face.glyph.outline)
        n["glyphs"] += 1
        if box is None or c.box is None:
            n["same box"] += box is None and c.box is None
        else:
            # Controls may lie outside the curve, never inside its box.
            e, units = 0.004, face.units_per_EM
            b = [v / units for v in box]
            inside = b[0] - e <= c.box[0] and b[1] - e <= c.box[1] and b[2] + e >= c.box[2] and b[3] + e >= c.box[3]
            close = all(abs(p - q) < 0.06 for p, q in zip(b, c.box))
            n["same box"] += inside and close
    return n


def compare(job):
    path, dump = job
    try:
        doc = pymupdf.open(path)
        if doc.needs_pass:
            doc.authenticate("")
        fonts, chars = read_dump(dump / (Path(path).stem + ".txt"))
        return path, compare_text(doc, fonts, chars) + compare_shapes(doc, fonts, chars)
    except Exception as e:
        return path, str(e)


def main():
    paths, dump = Path(sys.argv[1]).read_text().splitlines(), Path(sys.argv[2])
    total = collections.Counter()
    with multiprocessing.Pool() as pool:
        for path, n in pool.imap_unordered(compare, [(p, dump) for p in paths], 4):
            if isinstance(n, str):
                total["files not read"] += 1
                continue
            total += n
            if n["placed"] < n["shown"] or n["same glyph"] < n["embedded"] or n["same box"] < n["glyphs"]:
                print(path, dict(n))
    print(dict(total))


if __name__ == "__main__":
    main()
