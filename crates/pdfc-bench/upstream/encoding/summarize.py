#!/usr/bin/env python3
"""Pairs encoding_bench results (bench_X, encoding_rs) with their
pdfc-encoding twins (bench_pdfc_X) and prints a Markdown table.
Usage: summarize.py results.txt"""
import re
import sys

times = {}
for line in open(sys.argv[1]):
    m = re.match(r"test (\S+)\s+\.\.\. bench:\s+([\d,.]+) ns/iter \(\+/- ([\d,.]+)\)", line)
    if m:
        # The twins live in module `pdfc_benches`.
        name = m.group(1).rsplit("::", 1)[-1]
        times[name] = float(m.group(2).replace(",", ""))

print("| Benchmark | encoding_rs µs | pdfc-encoding µs | Speedup |")
print("| --- | ---: | ---: | ---: |")
rows = 0
for name in sorted(times):
    if name.startswith("bench_pdfc_"):
        continue
    twin = "bench_pdfc_" + name[len("bench_"):]
    if twin not in times:
        continue
    ref, ours = times[name], times[twin]
    print(f"| {name[len('bench_'):]} | {ref / 1000:.2f} | {ours / 1000:.2f} | {ref / ours:.2f}x |")
    rows += 1
print(f"\n{rows} pairs")
