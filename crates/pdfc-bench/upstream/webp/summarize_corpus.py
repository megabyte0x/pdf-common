#!/usr/bin/env python3
"""Summarises the TSV printed by pdfc_corpus: per kind, the number of
files, sums of per-file medians and minima, the speedup on those sums
(libwebp / pdfc-webp) and the median per-file speedup."""
import statistics
import sys

rows = [line.rstrip("\n").split("\t") for line in open(sys.argv[1])][1:]
rows = [r for r in rows if len(r) == 9]
print("kind\tfiles\tidentical\tours_sum_med_ms\tlibwebp_sum_med_ms\tspeedup_sum_med\tspeedup_sum_min\tmedian_file_speedup\tmin_file\tmax_file")
for kind in ("lossy", "lossless", "all"):
    sel = [r for r in rows if kind == "all" or r[1] == kind]
    if not sel:
        continue
    om = sum(float(r[6]) for r in sel) / 1e3
    rm = sum(float(r[8]) for r in sel) / 1e3
    omin = sum(float(r[5]) for r in sel)
    rmin = sum(float(r[7]) for r in sel)
    ratios = [float(r[8]) / max(float(r[6]), 1.0) for r in sel]
    same = sum(r[4] == "true" for r in sel)
    print(f"{kind}\t{len(sel)}\t{same}\t{om:.1f}\t{rm:.1f}\t{rm / om:.2f}\t{rmin / omin:.2f}\t"
          f"{statistics.median(ratios):.2f}\t{min(ratios):.2f}\t{max(ratios):.2f}")
