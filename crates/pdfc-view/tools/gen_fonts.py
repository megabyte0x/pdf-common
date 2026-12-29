#!/usr/bin/env python3
"""Makes data/fonts/*.z, the fonts drawn when a document does not embed its own.

    python3 gen_fonts.py <liberation-dir> <pdfium>/core/fxge/fontdata/chromefontdata <out-dir>

Needs fontTools. The Liberation fonts are cut down to the characters below,
lose their hints, layout tables and names, and are renamed because their
licence reserves the name. The Foxit fonts are bare CFF and stay as they are.
Every result is one zlib stream.
"""
import re
import sys
import zlib
from pathlib import Path

from fontTools import subset
from fontTools.ttLib import TTFont

STYLES = {"Regular": "regular", "Bold": "bold", "Italic": "italic", "BoldItalic": "bolditalic"}
RANGES = [
    (0x20, 0x7E), (0xA0, 0x24F), (0x2B0, 0x2FF), (0x370, 0x3FF), (0x400, 0x52F), (0x1E00, 0x1EFF),
    (0x2000, 0x209F), (0x20A0, 0x20CF), (0x2100, 0x218F), (0x2190, 0x23FF), (0x2500, 0x26FF), (0xFB00, 0xFB06),
]


def liberation(path, out, name):
    font = TTFont(path)
    o = subset.Options()
    o.hinting = False
    o.layout_features = []
    o.drop_tables += ["GDEF", "GPOS", "GSUB", "DSIG", "gasp", "FFTM", "kern", "OS/2", "PfEd", "meta"]
    o.glyph_names = False
    o.legacy_cmap = False
    o.symbol_cmap = False
    o.notdef_outline = True
    o.name_IDs = [0, 13]
    o.name_languages = [0x409]
    s = subset.Subsetter(o)
    s.populate(unicodes=[c for a, b in RANGES for c in range(a, b + 1)])
    s.subset(font)
    font["name"].setName(name, 1, 3, 1, 0x409)
    font["name"].setName(name, 4, 3, 1, 0x409)
    font["head"].modified = font["head"].created
    font.recalcTimestamp = False
    tmp = out.with_suffix(".tmp")
    font.save(tmp)
    raw = tmp.read_bytes()
    tmp.unlink()
    return raw, font["maxp"].numGlyphs


def main():
    lib, foxit, out = map(Path, sys.argv[1:4])
    total = 0
    for family, short in (("Sans", "sans"), ("Serif", "serif"), ("Mono", "mono")):
        for style, s in STYLES.items():
            target = out / f"{short}-{s}.z"
            raw, n = liberation(lib / f"Liberation{family}-{style}.ttf", target, f"pdfc {family} {style}")
            z = zlib.compress(raw, 9)
            target.write_bytes(z)
            total += len(z)
            print(target.name, n, "glyphs", len(raw), "->", len(z))
    for source, short in (("FoxitSymbol", "symbol"), ("FoxitDingbats", "dingbats")):
        text = (foxit / f"{source}.cpp").read_text()
        body = text[text.index("{") + 1:text.rindex("}")]
        raw = bytes(int(x, 0) for x in re.findall(r"0x[0-9A-Fa-f]+|\b\d+\b", body))
        z = zlib.compress(raw, 9)
        (out / f"{short}.z").write_bytes(z)
        total += len(z)
        print(short, raw[:4].hex(), len(raw), "->", len(z))
    print("total", total)


main()
