#!/usr/bin/env python3
"""Summarises run_cli.sh output: per task and file, the median and mean
time of each tool (in the tools' own millisecond resolution), the ratio
libwebp / pdfc-webp of both, and the output size of encoders."""
import collections
import statistics
import sys

times = collections.defaultdict(list)
sizes = {}
for line in list(open(sys.argv[1]))[1:]:
    task, name, tool, _run, seconds, size = line.rstrip("\n").split("\t")
    if seconds:
        times[(task, name, tool)].append(float(seconds) * 1e3)
    if size:
        sizes[(task, name, tool)] = int(size)
print("task\tfile\tlibwebp_med_ms\tours_med_ms\tspeedup_med\tlibwebp_mean_ms\tours_mean_ms\tspeedup_mean\tlibwebp_bytes\tours_bytes")
keys = sorted({(t, n) for t, n, _ in times})
for task, name in keys:
    ref_tool = "cwebp" if task.startswith("encode") else "dwebp"
    our_tool = "pdfc_" + ref_tool
    r, o = times[(task, name, ref_tool)], times[(task, name, our_tool)]
    rm, om = statistics.median(r), statistics.median(o)
    ra, oa = statistics.mean(r), statistics.mean(o)
    print(f"{task}\t{name}\t{rm:.0f}\t{om:.0f}\t{rm / max(om, 1):.2f}\t{ra:.1f}\t{oa:.1f}\t{ra / oa:.2f}\t"
          f"{sizes.get((task, name, ref_tool), '')}\t{sizes.get((task, name, our_tool), '')}")
