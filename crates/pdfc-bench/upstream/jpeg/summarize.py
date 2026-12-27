#!/usr/bin/env python3
"""Summarizes the output of run.sh: for each test, the best throughput of
each side over the rounds, and the speedup (ours / tjbench, in Mpixels/s).

Usage: summarize.py run-output.txt
"""
import os
import re
import sys

# tjbench -quiet rows: "RGB (TD)  8 /4:2:0  95  120  96  124.1  2.014  64.41"
# or, decompressing a JPEG file: "GRAY(TD)  8 /GRAY /GRAY  2500 3300  N/A  N/A  348.3"
# or "RGB (TD)  8 /YCbCr/4:2:0  2500 3300  N/A  N/A  227.7"
TJ_COMP = re.compile(r"^\S+ ?\(\w+\)\s+8 /(\S+)\s+(\d+)\s+(\d+)\s+(\d+)\s+(\S+)\s+(\S+)\s+(\S+)")
TJ_FILE = re.compile(r"^\S+ ?\(\w+\)\s+8 /.*?\s(\d+)\s+(\d+)\s+N/A\s+N/A\s+(\S+)\s*$")
# pdfc-tjbench rows: "RGB  4:2:0  95  120  96  71.99  2.422  95.74  1" (the
# last field is the thread count, 0 for one per core)
OURS = re.compile(r"^(RGB|Gray)\s+(\S+)\s+(\S+)\s+(\d+)\s+(\d+)\s+(\S+)\s+(\S+)\s+(\S+)\s+(\d+)")


def number(text):
    try:
        return float(text)
    except ValueError:
        return None


def label(args):
    """The test: image file name plus the options both tools share."""
    words = args.split()
    image = os.path.basename(words[0])
    keep = []
    skip = False
    for w in words[1:]:
        if skip:
            skip = False
        elif w == "-threads":
            skip = True
        elif w not in ("-pixelformat", "rgb", "gray"):
            keep.append(w)
    return " ".join([image] + keep)


def main():
    tj_best = {}  # (test, subsamp) -> [comp, decomp]
    ours_best = {}  # (test, subsamp, threads) -> [comp, decomp]
    side = test = None
    with open(sys.argv[1], encoding="utf-8") as f:
        for line in f:
            line = line.rstrip("\n")
            if line.startswith("## "):
                tool, args = line[3:].split(" ", 1)
                side = "ours" if tool == "pdfc-tjbench" else "tj"
                test = label(args)
                continue
            fields = None
            threads = None
            if side == "tj":
                m = TJ_FILE.match(line)
                if m:
                    fields = ("file", None, number(m.group(3)))
                else:
                    m = TJ_COMP.match(line)
                    if m:
                        fields = (m.group(1), number(m.group(5)), number(m.group(7)))
            elif side == "ours":
                m = OURS.match(line)
                if m and "skipped" not in line:
                    fields = (m.group(2), number(m.group(6)), number(m.group(8)))
                    threads = m.group(9)
            if not fields:
                continue
            subsamp, comp, decomp = fields
            if side == "tj":
                entry = tj_best.setdefault((test, subsamp), [None, None])
            else:
                entry = ours_best.setdefault((test, subsamp, threads), [None, None])
            for i, value in enumerate((comp, decomp)):
                if value is not None:
                    entry[i] = value if entry[i] is None else max(entry[i], value)
    print("| Test | Subsampling | Our threads | Compress tjbench | Compress ours | Speedup | Decompress tjbench | Decompress ours | Speedup |")
    print("| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |")
    for (test, subsamp, threads), ours in ours_best.items():
        tj = tj_best.get((test, subsamp), [None, None])
        cells = []
        for i in (0, 1):
            if tj[i] is None or ours[i] is None:
                cells += ["-", "-", "-"]
            else:
                cells += [f"{tj[i]:.1f}", f"{ours[i]:.1f}", f"{ours[i] / tj[i]:.2f}x"]
        shown = "all" if threads == "0" else threads
        print(f"| {test} | {subsamp} | {shown} | " + " | ".join(cells) + " |")
    for (test, subsamp), tj in tj_best.items():
        if not any(key[:2] == (test, subsamp) for key in ours_best):
            print(f"| {test} | {subsamp} | (not run: tjbench only) | {tj[0] or '-'} | - | - | {tj[1] or '-'} | - | - |")


if __name__ == "__main__":
    main()
