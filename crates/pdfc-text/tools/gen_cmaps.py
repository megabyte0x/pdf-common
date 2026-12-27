#!/usr/bin/env python3
"""Generate compressed binary predefined CJK CMap tables for pdfc-text.

Usage:
    python3 crates/pdfc-text/tools/gen_cmaps.py <cmap-resources-dir> <mapping-resources-pdf-dir> \
        [--cmap-commit <sha>] [--mapping-commit <sha>]

Sources (both BSD-3-Clause, Adobe):
    - https://github.com/adobe-type-tools/cmap-resources
    - https://github.com/adobe-type-tools/mapping-resources-pdf
"""

from __future__ import annotations

import argparse
import os
import re
import struct
import sys
import zlib
from pathlib import Path

ENCODING_CMAPS: list[tuple[str, str]] = [
    # Adobe-GB1
    ("Adobe-GB1-*", "UniGB-UCS2-H"),
    ("Adobe-GB1-*", "UniGB-UTF16-H"),
    ("Adobe-GB1-*", "GBK-EUC-H"),
    ("Adobe-GB1-*", "GB-EUC-H"),
    # Adobe-CNS1
    ("Adobe-CNS1-*", "UniCNS-UCS2-H"),
    ("Adobe-CNS1-*", "UniCNS-UTF16-H"),
    ("Adobe-CNS1-*", "ETen-B5-H"),
    ("Adobe-CNS1-*", "B5pc-H"),
    # Adobe-Japan1
    ("Adobe-Japan1-*", "UniJIS-UCS2-H"),
    ("Adobe-Japan1-*", "UniJIS-UTF16-H"),
    ("Adobe-Japan1-*", "90ms-RKSJ-H"),
    ("Adobe-Japan1-*", "90msp-RKSJ-H"),
    ("Adobe-Japan1-*", "EUC-H"),
    ("Adobe-Japan1-*", "H"),
    # Adobe-Korea1
    ("Adobe-Korea1-*", "UniKS-UCS2-H"),
    ("Adobe-Korea1-*", "UniKS-UTF16-H"),
    ("Adobe-Korea1-*", "KSCms-UHC-H"),
    ("Adobe-Korea1-*", "KSC-EUC-H"),
]

UNICODE_CMAPS: list[str] = [
    "Adobe-GB1-UCS2",
    "Adobe-CNS1-UCS2",
    "Adobe-Japan1-UCS2",
    "Adobe-Korea1-UCS2",
]

MAX_TOTAL_COMPRESSED_BYTES = 2 << 20
MAX_UNCOMPRESSED_BYTES = 4 << 20

TOKEN_RE = re.compile(
    r"%[^\r\n]*"
    r"|<([0-9A-Fa-f\s]*)>"
    r"|(\[|\])"
    r"|/([^\s/<>\[\]()]+)"
    r"|([^\s/<>\[\]()]+)"
)


def parse_hex(s: str) -> tuple[int, int]:
    cleaned = re.sub(r"\s+", "", s)
    assert len(cleaned) % 2 == 0 and 2 <= len(cleaned) <= 8, f"bad hex: <{s}>"
    return len(cleaned) // 2, int(cleaned, 16)


def decode_utf16be_hex(s: str, offset: int = 0) -> list[int]:
    cleaned = re.sub(r"\s+", "", s)
    raw = bytes.fromhex(cleaned)
    assert len(raw) >= 2 and len(raw) % 2 == 0, f"bad UTF-16BE hex: <{s}>"
    units = [int.from_bytes(raw[i : i + 2], "big") for i in range(0, len(raw), 2)]
    if offset:
        units[-1] += offset
        assert 0 <= units[-1] <= 0xFFFF, f"UTF-16 overflow: <{s}> + {offset}"
    data = b"".join(u.to_bytes(2, "big") for u in units)
    text = data.decode("utf-16-be")
    return [ord(ch) for ch in text]


def tokenize(text: str) -> list[tuple[str, str]]:
    tokens: list[tuple[str, str]] = []
    for m in TOKEN_RE.finditer(text):
        if m.group(1) is not None:
            tokens.append(("hex", m.group(1)))
        elif m.group(2) is not None:
            tokens.append(("bracket", m.group(2)))
        elif m.group(3) is not None:
            tokens.append(("name", m.group(3)))
        elif m.group(4) is not None:
            tokens.append(("word", m.group(4)))
    return tokens


def find_cmap_file(root: Path, dir_glob: str, name: str) -> Path:
    matches = list(root.glob(f"{dir_glob}/CMap/{name}"))
    if not matches:
        matches = list(root.glob(f"*/CMap/{name}"))
    assert len(matches) == 1, f"expected 1 match for {name} in {root}, got {matches}"
    return matches[0]


def parse_encoding_cmap(
    root: Path, dir_glob: str, name: str
) -> tuple[list[tuple[int, int, int]], list[tuple[int, int, int, int]]]:
    path = find_cmap_file(root, dir_glob, name)
    tokens = tokenize(path.read_text(encoding="latin-1"))

    codespaces: list[tuple[int, int, int]] = []
    # Map (length, code) -> cid; later entries override inherited ones.
    cid_map: dict[tuple[int, int], int] = {}

    i = 0
    n = len(tokens)
    while i < n:
        kind, val = tokens[i]
        if kind == "word" and val == "usecmap":
            assert i > 0 and tokens[i - 1][0] == "name", f"bad usecmap in {name}"
            parent = tokens[i - 1][1]
            p_cs, p_ranges = parse_encoding_cmap(root, dir_glob, parent)
            codespaces = list(p_cs)
            for rlen, lo, hi, cid in p_ranges:
                for offset in range(hi - lo + 1):
                    cid_map[(rlen, lo + offset)] = cid + offset
            i += 1
        elif kind == "word" and val == "begincodespacerange":
            i += 1
            while i < n and not (tokens[i] == ("word", "endcodespacerange")):
                assert tokens[i][0] == "hex" and tokens[i + 1][0] == "hex"
                l1, lo = parse_hex(tokens[i][1])
                l2, hi = parse_hex(tokens[i + 1][1])
                assert l1 == l2 and lo <= hi
                codespaces.append((l1, lo, hi))
                i += 2
            i += 1
        elif kind == "word" and val == "begincidchar":
            i += 1
            while i < n and not (tokens[i] == ("word", "endcidchar")):
                assert tokens[i][0] == "hex" and tokens[i + 1][0] == "word"
                clen, code = parse_hex(tokens[i][1])
                cid = int(tokens[i + 1][1])
                assert 0 <= cid <= 0xFFFF
                cid_map[(clen, code)] = cid
                i += 2
            i += 1
        elif kind == "word" and val == "begincidrange":
            i += 1
            while i < n and not (tokens[i] == ("word", "endcidrange")):
                assert (
                    tokens[i][0] == "hex"
                    and tokens[i + 1][0] == "hex"
                    and tokens[i + 2][0] == "word"
                )
                l1, lo = parse_hex(tokens[i][1])
                l2, hi = parse_hex(tokens[i + 1][1])
                cid = int(tokens[i + 2][1])
                assert l1 == l2 and lo <= hi
                for offset in range(hi - lo + 1):
                    c = cid + offset
                    assert 0 <= c <= 0xFFFF
                    cid_map[(l1, lo + offset)] = c
                i += 3
            i += 1
        else:
            i += 1

    assert 1 <= len(codespaces) <= 16, f"{name}: codespaces={len(codespaces)}"

    # Sort and coalesce ranges.
    ranges: list[tuple[int, int, int, int]] = []
    for (clen, code), cid in sorted(cid_map.items()):
        if ranges:
            plen, plo, phi, pcid = ranges[-1]
            if plen == clen and phi + 1 == code and pcid + (phi - plo + 1) == cid:
                ranges[-1] = (plen, plo, code, pcid)
                continue
        ranges.append((clen, code, code, cid))

    return codespaces, ranges


def encode_pcm1(
    codespaces: list[tuple[int, int, int]],
    ranges: list[tuple[int, int, int, int]],
) -> bytes:
    out = bytearray(b"PCM1")
    out += struct.pack("<B", len(codespaces))
    for clen, lo, hi in codespaces:
        out += struct.pack("<BII", clen, lo, hi)
    out += struct.pack("<I", len(ranges))
    for clen, lo, hi, cid in ranges:
        out += struct.pack("<BIIH", clen, lo, hi, cid)
    return bytes(out)


def parse_unicode_cmap(
    path: Path,
) -> tuple[list[tuple[int, int, int]], list[tuple[int, list[int]]]]:
    tokens = tokenize(path.read_text(encoding="latin-1"))
    cid_to_scalars: dict[int, list[int]] = {}

    i = 0
    n = len(tokens)
    while i < n:
        kind, val = tokens[i]
        if kind == "word" and val == "beginbfchar":
            i += 1
            while i < n and not (tokens[i] == ("word", "endbfchar")):
                assert tokens[i][0] == "hex" and tokens[i + 1][0] == "hex"
                _, cid = parse_hex(tokens[i][1])
                assert 0 <= cid <= 0xFFFF
                scalars = decode_utf16be_hex(tokens[i + 1][1])
                cid_to_scalars[cid] = scalars
                i += 2
            i += 1
        elif kind == "word" and val == "beginbfrange":
            i += 1
            while i < n and not (tokens[i] == ("word", "endbfrange")):
                assert tokens[i][0] == "hex" and tokens[i + 1][0] == "hex"
                _, lo = parse_hex(tokens[i][1])
                _, hi = parse_hex(tokens[i + 1][1])
                assert 0 <= lo <= hi <= 0xFFFF
                i += 2
                if tokens[i] == ("bracket", "["):
                    i += 1
                    for cid in range(lo, hi + 1):
                        assert tokens[i][0] == "hex"
                        cid_to_scalars[cid] = decode_utf16be_hex(tokens[i][1])
                        i += 1
                    assert tokens[i] == ("bracket", "]")
                    i += 1
                else:
                    assert tokens[i][0] == "hex"
                    base_hex = tokens[i][1]
                    for offset, cid in enumerate(range(lo, hi + 1)):
                        cid_to_scalars[cid] = decode_utf16be_hex(base_hex, offset)
                    i += 1
            i += 1
        else:
            i += 1

    single_ranges: list[tuple[int, int, int]] = []
    multi: list[tuple[int, list[int]]] = []
    for cid in sorted(cid_to_scalars):
        scalars = cid_to_scalars[cid]
        if len(scalars) == 1:
            sc = scalars[0]
            if single_ranges:
                plo, phi, psc = single_ranges[-1]
                if phi + 1 == cid and psc + (phi - plo + 1) == sc:
                    single_ranges[-1] = (plo, cid, psc)
                    continue
            single_ranges.append((cid, cid, sc))
        else:
            assert 2 <= len(scalars) <= 8, f"{path.name}: cid {cid} len={len(scalars)}"
            multi.append((cid, scalars))

    return single_ranges, multi


def encode_pcu1(
    ranges: list[tuple[int, int, int]],
    multi: list[tuple[int, list[int]]],
) -> bytes:
    out = bytearray(b"PCU1")
    out += struct.pack("<I", len(ranges))
    for lo, hi, first_scalar in ranges:
        out += struct.pack("<HHI", lo, hi, first_scalar)
    out += struct.pack("<I", len(multi))
    for cid, scalars in multi:
        out += struct.pack("<HB", cid, len(scalars))
        for sc in scalars:
            out += struct.pack("<I", sc)
    return bytes(out)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cmap_resources", type=Path, help="Path to adobe-type-tools/cmap-resources")
    parser.add_argument(
        "mapping_resources",
        type=Path,
        help="Path to adobe-type-tools/mapping-resources-pdf",
    )
    parser.add_argument("--cmap-commit", default="unknown")
    parser.add_argument("--mapping-commit", default="unknown")
    args = parser.parse_args()

    out_dir = Path(__file__).resolve().parent.parent / "src" / "cmaps"
    out_dir.mkdir(parents=True, exist_ok=True)

    total_compressed = 0
    total_raw = 0

    for dir_glob, name in ENCODING_CMAPS:
        cs, ranges = parse_encoding_cmap(args.cmap_resources, dir_glob, name)
        raw = encode_pcm1(cs, ranges)
        assert len(raw) <= MAX_UNCOMPRESSED_BYTES, f"{name} raw={len(raw)} > 4 MiB"
        comp = zlib.compress(raw, level=9)
        (out_dir / f"{name}.bin").write_bytes(comp)
        total_raw += len(raw)
        total_compressed += len(comp)
        print(f"  {name:20s} cs={len(cs):2d} ranges={len(ranges):6d} raw={len(raw):7d} comp={len(comp):6d}")

    for name in UNICODE_CMAPS:
        src = args.mapping_resources / "pdf2unicode" / name
        ranges, multi = parse_unicode_cmap(src)
        raw = encode_pcu1(ranges, multi)
        assert len(raw) <= MAX_UNCOMPRESSED_BYTES, f"{name} raw={len(raw)} > 4 MiB"
        comp = zlib.compress(raw, level=9)
        (out_dir / f"{name}.bin").write_bytes(comp)
        total_raw += len(raw)
        total_compressed += len(comp)
        print(
            f"  {name:20s} ranges={len(ranges):6d} multi={len(multi):4d} raw={len(raw):7d} comp={len(comp):6d}"
        )

    assert (
        total_compressed <= MAX_TOTAL_COMPRESSED_BYTES
    ), f"total compressed {total_compressed} > {MAX_TOTAL_COMPRESSED_BYTES}"

    license_src = args.cmap_resources / "LICENSE.md"
    license_text = license_src.read_text(encoding="utf-8")
    header = (
        f"Upstream sources:\n"
        f"  https://github.com/adobe-type-tools/cmap-resources (commit {args.cmap_commit})\n"
        f"  https://github.com/adobe-type-tools/mapping-resources-pdf (commit {args.mapping_commit})\n\n"
    )
    (out_dir / "LICENSE-cmap-resources.txt").write_text(header + license_text, encoding="utf-8")

    print(
        f"TOTAL: raw={total_raw} bytes ({total_raw / 1024:.1f} KiB), "
        f"compressed={total_compressed} bytes ({total_compressed / 1024:.1f} KiB)"
    )


if __name__ == "__main__":
    main()
