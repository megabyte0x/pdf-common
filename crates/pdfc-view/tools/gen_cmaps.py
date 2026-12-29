#!/usr/bin/env python3
"""Packs the predefined CJK CMaps of ISO 32000 into data/cmaps/cmaps.bin.

    python3 gen_cmaps.py <cmap-resources> <mapping-resources-pdf> <out.bin>

Sources (Adobe, BSD-3-Clause):
    https://github.com/adobe-type-tools/cmap-resources
    https://github.com/adobe-type-tools/mapping-resources-pdf

File: "PVCM", u16 member count, then per member: u8 name length, name, u32
offset from the end of the directory, u32 compressed length. All integers are
little endian. Every member is a zlib stream; `varint` is LEB128 and `zigzag`
a varint with the sign in bit 0.

Encoding CMap:  u8 vertical, u8 base name length, base name (looked up when a
code is not in this map), u8 codespace count, count * (u8 length, u32 low,
u32 high), then for each code length 1..4 a column block of ranges.
CID to Unicode: one column block, where codes are CIDs and values Unicode.
Column block: varint count, then three columns of `count` varints: the gap
after the previous range, the length less one, and the zigzag difference from
the value that would continue the previous range.
"""
import re
import struct
import sys
import zlib
from pathlib import Path

HV = lambda *names: [n + s for n in names for s in ("-H", "-V")]
CMAPS = {
    "Adobe-GB1": HV("GB-EUC", "GBpc-EUC", "GBK-EUC", "GBKp-EUC", "GBK2K", "UniGB-UCS2", "UniGB-UTF16"),
    "Adobe-CNS1": HV("B5pc", "HKscs-B5", "ETen-B5", "ETenms-B5", "CNS-EUC", "UniCNS-UCS2", "UniCNS-UTF16"),
    "Adobe-Japan1": ["83pv-RKSJ-H", "90pv-RKSJ-H", "H", "V"]
    + HV("90ms-RKSJ", "90msp-RKSJ", "Add-RKSJ", "EUC", "Ext-RKSJ", "UniJIS-UCS2", "UniJIS-UCS2-HW",
         "UniJIS-UTF16", "UniJIS2004-UTF16"),
    "Adobe-Korea1": ["KSCpc-EUC-H"]
    + HV("KSC-EUC", "KSCms-UHC", "KSCms-UHC-HW", "UniKS-UCS2", "UniKS-UTF16"),
}
TOKEN = re.compile(r"%[^\r\n]*|<([0-9A-Fa-f\s]*)>|/([^\s/<>\[\]()]+)|([^\s/<>\[\]()]+|\[|\])")


def tokens(path):
    out = []
    for m in TOKEN.finditer(path.read_text(encoding="latin-1")):
        if m.group(1) is not None:
            h = re.sub(r"\s", "", m.group(1))
            out.append(("hex", bytes.fromhex(h)))
        elif m.group(2) is not None:
            out.append(("name", m.group(2)))
        elif m.group(3) is not None:
            out.append(("word", m.group(3)))
    return out


def blocks(toks, kind, width):
    """The operands of every begin<kind> ... end<kind>, `width` at a time."""
    i = 0
    while i < len(toks):
        if toks[i] == ("word", "begin" + kind):
            i += 1
            while toks[i] != ("word", "end" + kind):
                yield [t[1] for t in toks[i:i + width]]
                i += width
        i += 1


def find(root, name):
    got = [p for p in root.rglob(name) if p.is_file() and "CMap" in str(p.parent) or p.parent.name == "pdf2unicode"]
    got = [p for p in got if p.name == name]
    assert got, name
    return got[0]


def read_cmap(root, name):
    toks = tokens(find(root, name))
    spaces, codes = [], {}
    for i, t in enumerate(toks):
        if t == ("word", "usecmap"):
            _, spaces, codes = read_cmap(root, toks[i - 1][1])
            spaces, codes = list(spaces), dict(codes)
    vertical = any(toks[i] == ("name", "WMode") and toks[i + 1][1] == "1" for i in range(len(toks) - 1))
    for lo, hi in blocks(toks, "codespacerange", 2):
        s = (len(lo), int.from_bytes(lo, "big"), int.from_bytes(hi, "big"))
        if s not in spaces:
            spaces.append(s)
    for lo, hi, cid in blocks(toks, "cidrange", 3):
        a, b = int.from_bytes(lo, "big"), int.from_bytes(hi, "big")
        for k in range(b - a + 1):
            codes[len(lo), a + k] = int(cid) + k
    for c, cid in blocks(toks, "cidchar", 2):
        codes[len(c), int.from_bytes(c, "big")] = int(cid)
    return vertical, spaces, codes


def varint(v):
    out = bytearray()
    while v > 127:
        out.append(v & 127 | 128)
        v >>= 7
    out.append(v)
    return bytes(out)


zigzag = lambda v: varint(v << 1 if v >= 0 else (-v << 1) - 1)


def columns(pairs):
    """`pairs`: a dictionary from code to value."""
    ranges = []
    for c in sorted(pairs):
        v = pairs[c]
        if ranges and ranges[-1][1] + 1 == c and ranges[-1][2] + c - ranges[-1][0] == v:
            ranges[-1][1] = c
        else:
            ranges.append([c, c, v])
    gaps, lens, vals, end, expect = b"", b"", b"", 0, 0
    gaps, lens, vals = [], [], []
    for lo, hi, v in ranges:
        gaps.append(varint(lo - end))
        lens.append(varint(hi - lo))
        vals.append(zigzag(v - expect))
        end, expect = hi + 1, v + hi - lo + 1
    return varint(len(ranges)) + b"".join(gaps) + b"".join(lens) + b"".join(vals)


def member(cmap, base_name="", base=None):
    vertical, spaces, codes = cmap
    if base:
        merged = {k: codes.get(k, 0) for k in base[2]} | codes
        codes = {k: v for k, v in merged.items() if base[2].get(k, 0) != v or (k not in base[2] and v)}
    out = bytes([vertical, len(base_name)]) + base_name.encode() + bytes([len(spaces)])
    for s in spaces:
        out += struct.pack("<BII", *s)
    for n in range(1, 5):
        out += columns({c: v for (k, c), v in codes.items() if k == n})
    return zlib.compress(out, 9)


def main():
    cmap_root, map_root, out = Path(sys.argv[1]), Path(sys.argv[2]), Path(sys.argv[3])
    members = {}
    for ros, names in CMAPS.items():
        maps = {n: read_cmap(cmap_root, n) for n in names}
        done = []
        for n in sorted(names, key=lambda n: -len(maps[n][2])):
            # Bases come first, so chains always end; keep them short.
            best = min([(len(member(maps[n])), "", 0)] + [
                (len(member(maps[n], b, maps[b])), b, d + 1) for b, d in done if d < 3])
            done.append((n, best[2]))
            members[n] = member(maps[n], best[1], maps.get(best[1]))
        ucs = {}
        utf32 = {"Adobe-GB1": "UniGB", "Adobe-CNS1": "UniCNS", "Adobe-Japan1": "UniJIS", "Adobe-Korea1": "UniKS"}[ros]
        for (_, code), cid in sorted(read_cmap(cmap_root, utf32 + "-UTF32-H")[2].items(), reverse=True):
            ucs[cid] = code
        toks = tokens(find(map_root, ros + "-UCS2"))
        one = lambda b: ord(s) if len(s := b.decode("utf-16-be")) == 1 else None
        i = 0
        while i < len(toks):
            if toks[i] == ("word", "beginbfchar"):
                i += 1
                while toks[i][1] != "endbfchar":
                    if (u := one(toks[i + 1][1])) is not None:
                        ucs[int.from_bytes(toks[i][1], "big")] = u
                    i += 2
            elif toks[i] == ("word", "beginbfrange"):
                i += 1
                while toks[i][1] != "endbfrange":
                    lo, hi = (int.from_bytes(toks[i + k][1], "big") for k in (0, 1))
                    if toks[i + 2][1] == "[":
                        for k in range(hi - lo + 1):
                            if (u := one(toks[i + 3 + k][1])) is not None:
                                ucs[lo + k] = u
                        i += 4 + hi - lo + 1
                    else:
                        if (u := one(toks[i + 2][1])) is not None:
                            for k in range(hi - lo + 1):
                                ucs[lo + k] = u + k
                        i += 3
            i += 1
        ucs.pop(0, None)
        members[ros + "-UCS2"] = zlib.compress(columns(ucs), 9)
    directory, body = b"", b""
    for n, m in sorted(members.items()):
        directory += bytes([len(n)]) + n.encode() + struct.pack("<II", len(body), len(m))
        body += m
    out.write_bytes(b"PVCM" + struct.pack("<H", len(members)) + directory + body)
    print(len(members), "members,", out.stat().st_size, "bytes")
    for n, m in sorted(members.items(), key=lambda x: -len(x[1]))[:12]:
        print(" ", n, len(m))


main()
