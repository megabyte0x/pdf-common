#!/usr/bin/env python3
"""Turns `cargo bench -p pdfc-bench` logs into JSON rows for benchmark-report.py.

Usage: parse-bench-logs.py <run-dir> [<run-dir> ...] > rows.json

Each run directory holds one `<bench>.log` per bench, as printed by the harness:
`name  time: [min median max]` lines, then the speedup table. When the same row
appears in several run directories, the row's times are the median over runs
(the race's own median time in each run), and `runs` says how many there were.
Standard library only.
"""
import json
import re
import statistics
import sys
from pathlib import Path

UNIT = {"ns": 1e-3, "µs": 1.0, "us": 1.0, "ms": 1e3, "s": 1e6}
TIME = re.compile(r"^(\S+)\s+time:\s+\[([\d.e+-]+) (\S+) ([\d.e+-]+) (\S+) ([\d.e+-]+) (\S+)\]")
PAIR = re.compile(r"^\s+(\S+)\s+([\d.e+-]+)x\s+vs\s+(\S+)(?:\s+(.*))?$")


def parse_run(directory):
    rows = {}
    for log in sorted(Path(directory).glob("*.log")):
        times = {}
        for line in log.read_text(errors="replace").splitlines():
            m = TIME.match(line)
            if m:
                times[m.group(1)] = float(m.group(4)) * UNIT[m.group(5)]
                continue
            m = PAIR.match(line)
            if m:
                ours, ref, tag = m.group(1), m.group(3), (m.group(4) or "").strip()
                if ours in times and ref in times:
                    kind = "context" if "context" in tag else "target"
                    rows[(ours, ref)] = {"bench": log.stem, "ours": ours, "ref": ref, "kind": kind,
                                         "ours_us": times[ours], "ref_us": times[ref]}
    return rows


def main():
    runs = [parse_run(d) for d in sys.argv[1:]]
    keys = []
    for run in runs:
        keys += [k for k in run if k not in keys]
    out = []
    for key in keys:
        seen = [run[key] for run in runs if key in run]
        row = dict(seen[0])
        ratios = [s["ref_us"] / s["ours_us"] for s in seen]
        # Use the run whose ratio is the median, so times and ratio agree.
        mid = sorted(range(len(seen)), key=lambda i: ratios[i])[len(seen) // 2]
        row.update(ours_us=seen[mid]["ours_us"], ref_us=seen[mid]["ref_us"],
                   ratio=statistics.median(ratios) if len(seen) % 2 else ratios[mid], runs=len(seen))
        out.append(row)
    json.dump(out, sys.stdout, indent=1)
    sys.stdout.write("\n")


if __name__ == "__main__":
    main()
