#!/usr/bin/env python3
"""Generates src/tables/saslprep.rs and tests/data/saslprep.tsv.

SASLprep (RFC 4013) is a profile of stringprep (RFC 3454), which is defined
on Unicode 3.2. The tables here are therefore the Unicode 3.2 data that
Python ships for exactly this purpose: the `stringprep` module (the tables of
RFC 3454) and `unicodedata.ucd_3_2_0` (decompositions, combining classes and
compositions).

Usage: python3 tools/gen_saslprep.py   (from the crate directory)

The test vectors are produced by the reference implementation in this file,
which follows RFC 4013 step by step with the same Python modules.
"""
import random
import stringprep
import sys
import unicodedata
from pathlib import Path

UCD = unicodedata.ucd_3_2_0
CRATE = Path(__file__).resolve().parent.parent
MAX = 0x110000
HANGUL = range(0xAC00, 0xD7A4)


def ranges(predicate):
    out, start = [], None
    for cp in range(MAX):
        if predicate(chr(cp)):
            if start is None:
                start = cp
        elif start is not None:
            out.append((start, cp - 1))
            start = None
    if start is not None:
        out.append((start, MAX - 1))
    return out


def prohibited(c):
    return (stringprep.in_table_c12(c) or stringprep.in_table_c21_c22(c) or stringprep.in_table_c3(c)
            or stringprep.in_table_c4(c) or stringprep.in_table_c5(c) or stringprep.in_table_c6(c)
            or stringprep.in_table_c7(c) or stringprep.in_table_c8(c) or stringprep.in_table_c9(c))


def normalize_32(text):
    """NFKC as Unicode 3.2 defines it.

    A code point that Unicode 3.2 does not assign has combining class 0 and
    no decomposition there, so it is a barrier: nothing is reordered across
    it and nothing composes with it. Python's `ucd_3_2_0.normalize` orders
    marks by today's combining classes, which differs for marks added after
    3.2, so the text is normalized piece by piece between such code points.
    """
    out, piece = [], []
    for c in text:
        if stringprep.in_table_a1(c):
            out.append(UCD.normalize("NFKC", "".join(piece)))
            out.append(c)
            piece = []
        else:
            piece.append(c)
    out.append(UCD.normalize("NFKC", "".join(piece)))
    return "".join(out)


def reference(text, allow_unassigned):
    """RFC 4013: returns the prepared string, or the name of the error."""
    mapped = "".join(" " if stringprep.in_table_c12(c) else c for c in text if not stringprep.in_table_b1(c))
    normalized = normalize_32(mapped)
    for c in normalized:
        if prohibited(c):
            return "prohibited"
    for c in normalized:
        if not allow_unassigned and stringprep.in_table_a1(c):
            return "unassigned"
    if any(stringprep.in_table_d1(c) for c in normalized):
        if any(stringprep.in_table_d2(c) for c in normalized):
            return "bidi"
        if not (stringprep.in_table_d1(normalized[0]) and stringprep.in_table_d1(normalized[-1])):
            return "bidi"
    return normalized


def rust_ranges(name, doc, items):
    lines = [f"/// {doc}", f"pub(crate) static {name}: [(u32, u32); {len(items)}] = ["]
    row = []
    for start, end in items:
        row.append(f"(0x{start:X}, 0x{end:X})")
        if len(row) == 6:
            lines.append("    " + ", ".join(row) + ",")
            row = []
    if row:
        lines.append("    " + ", ".join(row) + ",")
    lines.append("];")
    return "\n".join(lines)


def rust_array(name, doc, kind, items, per_row=12, fmt="0x{:X}"):
    lines = [f"/// {doc}", f"pub(crate) static {name}: [{kind}; {len(items)}] = ["]
    for i in range(0, len(items), per_row):
        lines.append("    " + ", ".join(fmt.format(v) for v in items[i:i + per_row]) + ",")
    lines.append("];")
    return "\n".join(lines)


def main():
    # Compatibility decompositions, fully expanded (Hangul is algorithmic).
    keys, offsets, data = [], [0], []
    for cp in range(MAX):
        if cp in HANGUL or 0xD800 <= cp <= 0xDFFF:
            continue
        decomposed = UCD.normalize("NFKD", chr(cp))
        if decomposed != chr(cp):
            keys.append(cp)
            data.extend(decomposed.encode("utf-16-be"))
            offsets.append(len(data) // 2)
    units = [int.from_bytes(data[i:i + 2], "big") for i in range(0, len(data), 2)]
    assert offsets[-1] < 1 << 16

    # Combining classes, as ranges of equal class.
    classes, start, current = [], None, 0
    for cp in range(MAX + 1):
        value = UCD.combining(chr(cp)) if cp < MAX else 0
        if value != current:
            if current:
                classes.append((start, cp - 1, current))
            start, current = cp, value

    # Primary composites: a canonical decomposition into two code points
    # that composes back (which leaves out the composition exclusions).
    pairs = []
    for cp in range(MAX):
        if cp in HANGUL:
            continue
        parts = UCD.decomposition(chr(cp)).split()
        if len(parts) == 2 and not parts[0].startswith("<"):
            first, second = (int(p, 16) for p in parts)
            if UCD.normalize("NFC", chr(first) + chr(second)) == chr(cp):
                pairs.append(((first << 21) | second, cp))
    pairs.sort()

    # Characters that preparation always leaves as they are, wherever they
    # stand: assigned, not mapped, not prohibited, not right-to-left, their
    # own NFKC form, not a combining mark and never the second half of a
    # composition. A string made only of these is its own prepared form.
    seconds = {key & ((1 << 21) - 1) for key, _ in pairs}
    seconds.update(range(0x1161, 0x1176))  # Hangul vowels compose by rule,
    seconds.update(range(0x11A8, 0x11C3))  # and so do trailing consonants.

    def plain(c):
        cp = ord(c)
        return not (cp < 0x80 or 0xD800 <= cp <= 0xDFFF
                    or stringprep.in_table_a1(c) or stringprep.in_table_b1(c)
                    or stringprep.in_table_c12(c) or prohibited(c) or stringprep.in_table_d1(c)
                    or UCD.combining(c) or cp in seconds or UCD.normalize("NFKC", c) != c)

    out = [
        "// @generated by tools/gen_saslprep.py. Do not edit by hand.",
        "//",
        "// Tables of RFC 3454 (stringprep) and the Unicode 3.2 normalization data that",
        "// stringprep is defined on, taken from Python's `stringprep` and",
        "// `unicodedata.ucd_3_2_0` modules.",
        "//",
        "// The Unicode data is used under the Unicode License; see THIRD-PARTY-NOTICES.",
        "",
        rust_ranges("MAP_TO_NOTHING", "RFC 3454 table B.1: commonly mapped to nothing.", ranges(stringprep.in_table_b1)),
        "",
        rust_ranges("NON_ASCII_SPACES", "RFC 3454 table C.1.2: non-ASCII space characters.", ranges(stringprep.in_table_c12)),
        "",
        rust_ranges("PROHIBITED", "RFC 3454 tables C.1.2, C.2.1, C.2.2 and C.3 to C.9, merged.", ranges(prohibited)),
        "",
        rust_ranges("UNASSIGNED", "RFC 3454 table A.1: unassigned in Unicode 3.2.", ranges(stringprep.in_table_a1)),
        "",
        rust_ranges("PLAIN", "Non-ASCII characters that preparation leaves unchanged in any context.", ranges(plain)),
        "",
        rust_ranges("RANDAL_CAT", "RFC 3454 table D.1: characters with bidirectional property R or AL.", ranges(stringprep.in_table_d1)),
        "",
        rust_ranges("L_CAT", "RFC 3454 table D.2: characters with bidirectional property L.", ranges(stringprep.in_table_d2)),
        "",
        rust_array("NFKD_KEYS", "Code points with a compatibility decomposition, ascending.", "u32", keys),
        "",
        rust_array("NFKD_OFFSETS", "Where each key's decomposition starts in `NFKD_UNITS`; one more entry ends the last.", "u16", offsets, 16, "{}"),
        "",
        rust_array("NFKD_UNITS", "The full compatibility decompositions, as UTF-16 code units.", "u16", units, 12),
        "",
        "/// Canonical combining classes other than 0: first, last, class.",
        f"pub(crate) static COMBINING_CLASSES: [(u32, u32, u8); {len(classes)}] = [",
    ]
    for i in range(0, len(classes), 5):
        out.append("    " + ", ".join(f"(0x{a:X}, 0x{b:X}, {c})" for a, b, c in classes[i:i + 5]) + ",")
    out += [
        "];",
        "",
        "/// Primary composites: `(first << 21) | second`, ascending, and the composite.",
        f"pub(crate) static COMPOSITIONS: [(u64, u32); {len(pairs)}] = [",
    ]
    for i in range(0, len(pairs), 5):
        out.append("    " + ", ".join(f"(0x{k:X}, 0x{v:X})" for k, v in pairs[i:i + 5]) + ",")
    out += ["];", ""]
    (CRATE / "src" / "tables" / "saslprep.rs").write_text("\n".join(out), encoding="utf-8")

    # Test vectors: input, then the query result and the stored result, each
    # either the prepared text or an error name. Code points in hex.
    rng = random.Random(4013)
    pools = [
        [chr(c) for c in range(0x20, 0x7F)],
        [chr(c) for c in range(0xA0, 0x250)],
        [chr(c) for c in range(0x300, 0x370)],
        [chr(c) for c in range(0x590, 0x700)],
        [chr(c) for c in list(range(0x1100, 0x1200)) + list(range(0xAC00, 0xAD00))],
        [chr(c) for c in range(0x2000, 0x2200)],
        [chr(c) for c in range(0x3040, 0x3100)],
        [chr(c) for c in range(0xFB00, 0xFE00)],
        [chr(c) for c in range(0xFF00, 0xFFF0)],
        [chr(c) for c in list(range(0x1D400, 0x1D500)) + list(range(0x1D15E, 0x1D165))],
        [chr(c) for c in keys],
        [chr(c) for c in [0, 7, 0x7F, 0x80, 0xAD, 0x200B, 0xFEFF, 0xE000, 0xFFFD, 0xFDD0, 0x2FF0, 0x200E,
                           0x202A, 0xE0001, 0x10FFFF, 0x0221, 0x1806, 0x3000, 0x1680]],
    ]
    cases = ["", "user", "USER", "I\u00ADX", "\u00AA", "\u2168", "\u0007", "\u0627\u0031", "\u0627\u0031\u0628",
             "a\u0300", "\u1E9B\u0323", "\uAC00", "\u1100\u1161\u11A8", "q\u0307\u0323", "\u212B", "\u00C5",
             "\u0041\u030A", "\u1D15E", "\uFB01", "\u00A0", "pass\u3000word", "\u05D0", "\u05D0a", "a\u05D0"]
    for _ in range(2500):
        pool_count = rng.choice([1, 1, 2, 3])
        chosen = [rng.choice(pools) for _ in range(pool_count)]
        cases.append("".join(rng.choice(rng.choice(chosen)) for _ in range(rng.randint(1, 8))))
    rows = ["# input\tquery (unassigned allowed)\tstored", "# @generated by tools/gen_saslprep.py"]
    encode = lambda text: " ".join(f"{ord(c):X}" for c in text) if text else "-"
    for text in cases:
        if any(0xD800 <= ord(c) <= 0xDFFF for c in text):
            continue
        results = []
        for allow in (True, False):
            result = reference(text, allow)
            results.append(result if result in ("prohibited", "unassigned", "bidi") else encode(result))
        rows.append(f"{encode(text)}\t{results[0]}\t{results[1]}")
    data_dir = CRATE / "tests" / "data"
    data_dir.mkdir(parents=True, exist_ok=True)
    (data_dir / "saslprep.tsv").write_text("\n".join(rows) + "\n", encoding="utf-8")
    sys.stderr.write(f"{len(keys)} decompositions, {len(units)} units, {len(classes)} class ranges, "
                     f"{len(pairs)} compositions, {len(rows) - 2} test vectors\n")


if __name__ == "__main__":
    main()
