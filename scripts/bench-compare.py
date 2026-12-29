#!/usr/bin/env python3
"""Before and after: times this checkout against another one, race by race.

Usage:
  scripts/bench-compare.py --base <git-ref-or-checkout> [--groups pdf,editing]
                           [--rounds 7] [--full] [--filter rotate-90]
                           [--instructions [--calls 5] [--jobs 4]]
                           [--out report.md] [--json rows.json]

Both checkouts are built into their own target folder (cargo can otherwise
reuse a build of the other checkout and time the wrong code), then every
selected bench target runs in alternating rounds: base, head, head, base, ...
Only pdf-common's own side of each race is timed (the harness filter
`/pdfc`), so no reference library is needed.

For each race the script reports two readings of `base time / head time`
(1.00 is a tie, below 1.00 means this checkout is slower): the median over
rounds of the ratio within a round, and the ratio of the best time each side
reached in any round. Background load only ever adds time, so the best times
are the steadier reading on a busy machine, and the medians the steadier one
when a change makes the time vary more.

The pass line is the one in docs/PDF20.md: no race below 0.97 on both
readings, and the geometric mean of the medians at or above 0.99. A race
below the line on one reading only is marked `?` and is worth timing again
with `--full --filter <race>`. Races that exist only in this checkout are
listed with their time and take no part in the pass line.

Base and head must run the same benchmark program: a race that exists on one
side only changes the state of the allocator for the races after it, which
shows as a difference that the library does not have. Merge new races first
and compare against a base that has them.

Run it on a quiet machine. Where there is none, `--instructions` counts the
instructions one call of each race executes in place of timing it (needs
valgrind). The count does not depend on what else the machine is doing, so
it shows reliably whether a change made a code path longer; it does not
see memory and cache effects, which only timing shows. Both sides need a
harness that knows `--list` and `--count` (crates/pdfc-bench/src/harness.rs).

Standard library only.
"""
import argparse
import concurrent.futures
import json
import math
import os
import re
import statistics
import subprocess
import sys
import tempfile
from pathlib import Path

UNIT = {"ns": 1e-3, "µs": 1.0, "us": 1.0, "ms": 1e3, "s": 1e6}
TIME = re.compile(r"^(\S+)\s+time:\s+\[([\d.e+-]+) (\S+) ([\d.e+-]+) (\S+) ([\d.e+-]+) (\S+)\]")
# The allocator settings of docs/BENCHMARKS.md.
TUNABLES = "glibc.malloc.mmap_threshold=268435456:glibc.malloc.trim_threshold=268435456"
RACE_PASS = 0.97
MEAN_PASS = 0.99
ROUNDS_MAX = 99
OURS_FILTER = "/pdfc"


def run(cmd, cwd, env=None, capture=True):
    result = subprocess.run(cmd, cwd=cwd, env=env, text=True, errors="replace",
                            stdout=subprocess.PIPE if capture else None,
                            stderr=subprocess.PIPE if capture else None)
    if result.returncode != 0:
        sys.stderr.write(result.stderr or "")
        raise SystemExit(f"command failed in {cwd}: {' '.join(map(str, cmd))}")
    return result.stdout or ""


def checkout_of(base, head, work):
    """The base checkout: an existing directory, or a worktree of a git ref."""
    if Path(base).is_dir():
        return Path(base).resolve()
    commit = run(["git", "rev-parse", "--verify", f"{base}^{{commit}}"], head).strip()
    tree = work / f"src-{commit[:12]}"
    if not tree.is_dir():
        run(["git", "worktree", "add", "--detach", str(tree), commit], head)
    return tree


def build(checkout, target_dir):
    """Builds the bench targets; returns {bench name: executable path}."""
    env = dict(os.environ, CARGO_TARGET_DIR=str(target_dir))
    # Some benches keep scratch files in the checkout's own target folder.
    (checkout / "target").mkdir(exist_ok=True)
    out = run(["cargo", "bench", "--locked", "-p", "pdfc-bench", "--no-run",
               "--message-format=json"], checkout, env)
    executables = {}
    for line in out.splitlines():
        if not line.startswith("{"):
            continue
        message = json.loads(line)
        target = message.get("target", {})
        if message.get("reason") == "compiler-artifact" and "bench" in target.get("kind", []) \
                and message.get("executable"):
            executables[target["name"]] = message["executable"]
    return executables


def time_once(executable, checkout, full, race_filter):
    """One run of one bench target: {race: microseconds per call}."""
    env = dict(os.environ, GLIBC_TUNABLES=TUNABLES)
    cmd = [executable, "--bench", race_filter] + ([] if full else ["--quick"])
    out = run(cmd, checkout / "crates" / "pdfc-bench", env)
    times = {}
    for line in out.splitlines():
        m = TIME.match(line)
        # A custom filter can let reference rows through; keep our own.
        if m and OURS_FILTER in m.group(1):
            times[m.group(1)] = float(m.group(4)) * UNIT[m.group(5)]
    return times


def list_races(executable, checkout, race_filter):
    """The names of our side of the races of one bench target."""
    out = run([executable, "--bench", "--list", race_filter], checkout / "crates" / "pdfc-bench")
    if "time:" in out:
        raise SystemExit(f"{executable} timed its races when asked to list them: this checkout's "
                         "harness has no --list. Copy crates/pdfc-bench/src/harness.rs to it first.")
    return [line.strip() for line in out.splitlines() if OURS_FILTER in line]


def count_once(executable, checkout, race, calls):
    """Instructions per call of one race, or None when it cannot be told."""
    env = dict(os.environ, GLIBC_TUNABLES=TUNABLES)
    with tempfile.NamedTemporaryFile(prefix="callgrind.", suffix=".out") as profile:
        cmd = ["valgrind", "--tool=callgrind", "--toggle-collect=*counted_call*",
               f"--callgrind-out-file={profile.name}", executable, "--bench", f"--count={calls}",
               "--exact", race]
        out = run(cmd, checkout / "crates" / "pdfc-bench", env)
        if sum("counted:" in line for line in out.splitlines()) != 1:
            return None
        total = None
        for line in Path(profile.name).read_text(errors="replace").splitlines():
            if line.startswith(("summary:", "totals:")):
                total = int(line.split()[1])
                if line.startswith("summary:"):
                    break
    return total / calls if total else None


def count_instructions(exes, checkouts, wanted, args):
    """{side: {(group, race): instructions per call}} for every selected race."""
    jobs = []
    for group in wanted:
        for side in ("base", "head"):
            if group in exes[side]:
                for race in list_races(exes[side][group], checkouts[side], args.filter):
                    jobs.append((side, group, race))
    counts = {"base": {}, "head": {}}
    done = 0
    with concurrent.futures.ThreadPoolExecutor(max_workers=args.jobs) as pool:
        futures = {pool.submit(count_once, exes[side][group], checkouts[side], race, args.calls):
                   (side, group, race) for side, group, race in jobs}
        for future in concurrent.futures.as_completed(futures):
            side, group, race = futures[future]
            count = future.result()
            if count is None:
                sys.stderr.write(f"  no count for {side} {group}:{race}\n")
            else:
                counts[side][(group, race)] = count
            done += 1
            if done % 10 == 0 or done == len(jobs):
                sys.stderr.write(f"  counted {done}/{len(jobs)}\n")
    return counts


def report_instructions(counts, args):
    rows, new_rows = [], []
    for key, head_count in counts["head"].items():
        base_count = counts["base"].get(key)
        if base_count is None:
            new_rows.append({"bench": key[0], "race": key[1], "head": head_count})
        else:
            rows.append({"bench": key[0], "race": key[1], "base": base_count, "head": head_count,
                         "ratio": base_count / head_count})
    removed = sorted(k for k in counts["base"] if k not in counts["head"])
    mean = math.exp(sum(math.log(r["ratio"]) for r in rows) / len(rows)) if rows else 1.0
    slow = [r for r in rows if r["ratio"] < RACE_PASS]
    passed = not slow and mean >= MEAN_PASS
    lines = [f"Before and after in instructions per call ({args.calls} calls each), our side only.",
             "",
             f"- Races compared: {len(rows)}",
             f"- Geometric mean of base / head: **{mean:.3f}** (pass line {MEAN_PASS})",
             f"- Races below {RACE_PASS}: **{len(slow)}**",
             f"- Result: **{'pass' if passed else 'MISS'}**",
             "",
             "| Bench | Race | Base | Head | Base / head |",
             "| --- | --- | ---: | ---: | ---: |"]
    for r in sorted(rows, key=lambda r: (r["bench"], r["race"])):
        mark = " ⚠" if r in slow else ""
        lines.append(f"| {r['bench']} | {r['race']} | {r['base']:,.0f} | {r['head']:,.0f} "
                     f"| {r['ratio']:.3f}{mark} |")
    if new_rows:
        lines += ["", "New races (no base to compare with):", "",
                  "| Bench | Race | Instructions per call |", "| --- | --- | ---: |"]
        lines += [f"| {r['bench']} | {r['race']} | {r['head']:,.0f} |"
                  for r in sorted(new_rows, key=lambda r: (r["bench"], r["race"]))]
    if removed:
        lines += ["", "Races only in base: " + ", ".join(f"{g}:{n}" for g, n in removed)]
    report = "\n".join(lines) + "\n"
    sys.stdout.write(report)
    if args.out:
        Path(args.out).write_text(report)
    if args.json:
        Path(args.json).write_text(json.dumps({"mean": mean, "passed": passed, "rows": rows,
                                               "new": new_rows}, indent=1) + "\n")
    return 0 if passed else 1


def fmt_time(us):
    for unit, scale in (("s", 1e6), ("ms", 1e3), ("µs", 1.0)):
        if us >= scale:
            return f"{us / scale:.3g} {unit}"
    return f"{us * 1e3:.3g} ns"


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--base", required=True, help="git ref or path of the checkout to compare with")
    ap.add_argument("--groups", default="", help="comma-separated bench targets (default: all)")
    ap.add_argument("--rounds", type=int, default=7)
    ap.add_argument("--full", action="store_true", help="full timing instead of --quick")
    ap.add_argument("--filter", default=OURS_FILTER,
                    help="substring of group/id to run, to re-time a few races (default: our side of all)")
    ap.add_argument("--instructions", action="store_true",
                    help="count instructions per call with valgrind in place of timing")
    ap.add_argument("--calls", type=int, default=5, help="calls counted per race with --instructions")
    ap.add_argument("--jobs", type=int, default=4, help="races counted at once with --instructions")
    ap.add_argument("--out", help="write the markdown report here as well")
    ap.add_argument("--json", help="write the rows as JSON here")
    args = ap.parse_args()
    if not 1 <= args.rounds <= ROUNDS_MAX:
        raise SystemExit(f"--rounds must be 1..{ROUNDS_MAX}")

    head = Path(__file__).resolve().parent.parent
    work = Path(os.environ.get("PDFC_BENCH_COMPARE_DIR", head / "target" / "bench-compare"))
    work.mkdir(parents=True, exist_ok=True)
    base = checkout_of(args.base, head, work)
    sys.stderr.write(f"building base ({base}) and head ({head})\n")
    exes = {"base": build(base, work / "target-base"), "head": build(head, work / "target-head")}
    wanted = [g for g in args.groups.split(",") if g] or sorted(exes["head"])
    missing = [g for g in wanted if g not in exes["head"]]
    if missing:
        raise SystemExit(f"unknown bench target(s): {', '.join(missing)}")

    if args.instructions:
        if not (1 <= args.calls <= 1000 and 1 <= args.jobs <= 64):
            raise SystemExit("--calls must be 1..1000 and --jobs 1..64")
        counts = count_instructions(exes, {"base": base, "head": head}, wanted, args)
        return report_instructions(counts, args)

    samples = {"base": {}, "head": {}}
    for round_index in range(args.rounds):
        order = ("base", "head") if round_index % 2 == 0 else ("head", "base")
        for group in wanted:
            for side in order:
                if group not in exes[side]:
                    continue
                checkout = base if side == "base" else head
                for race, us in time_once(exes[side][group], checkout, args.full, args.filter).items():
                    samples[side].setdefault((group, race), []).append(us)
            sys.stderr.write(f"  round {round_index + 1}: {group}\n")
        sys.stderr.write(f"round {round_index + 1}/{args.rounds} done\n")

    rows, new_rows = [], []
    for key, head_times in samples["head"].items():
        base_times = samples["base"].get(key)
        if not base_times:
            new_rows.append({"bench": key[0], "race": key[1], "head_us": statistics.median(head_times)})
            continue
        ratios = [b / h for b, h in zip(base_times, head_times)]
        rows.append({"bench": key[0], "race": key[1],
                     "base_us": statistics.median(base_times),
                     "head_us": statistics.median(head_times),
                     "ratio": statistics.median(ratios),
                     "best": min(base_times) / min(head_times),
                     "ratio_min": min(ratios), "ratio_max": max(ratios)})
    removed = sorted(k for k in samples["base"] if k not in samples["head"])

    mean = math.exp(sum(math.log(r["ratio"]) for r in rows) / len(rows)) if rows else 1.0
    slow = [r for r in rows if r["ratio"] < RACE_PASS and r["best"] < RACE_PASS]
    doubtful = [r for r in rows if (r["ratio"] < RACE_PASS) != (r["best"] < RACE_PASS)]
    passed = not slow and mean >= MEAN_PASS
    mode = "full" if args.full else "quick"
    lines = [f"Before and after, {args.rounds} alternating rounds ({mode} timing), our side only.",
             "",
             f"- Races compared: {len(rows)}",
             f"- Geometric mean of base time / head time: **{mean:.3f}** (pass line {MEAN_PASS})",
             f"- Races below {RACE_PASS} on both readings: **{len(slow)}**",
             f"- Races below {RACE_PASS} on one reading only (time again): **{len(doubtful)}**",
             f"- Result: **{'pass' if passed else 'MISS'}**",
             "",
             "| Bench | Race | Base | Head | Base / head (median) | Base / head (best times) "
             "| Range over rounds |",
             "| --- | --- | ---: | ---: | ---: | ---: | --- |"]
    for r in sorted(rows, key=lambda r: (r["bench"], r["race"])):
        mark = " ⚠" if r in slow else " ?" if r in doubtful else ""
        lines.append(f"| {r['bench']} | {r['race']} | {fmt_time(r['base_us'])} | {fmt_time(r['head_us'])} "
                     f"| {r['ratio']:.3f} | {r['best']:.3f}{mark} "
                     f"| {r['ratio_min']:.2f} to {r['ratio_max']:.2f} |")
    if new_rows:
        lines += ["", "New races (no base to compare with):", "", "| Bench | Race | Time |", "| --- | --- | ---: |"]
        lines += [f"| {r['bench']} | {r['race']} | {fmt_time(r['head_us'])} |"
                  for r in sorted(new_rows, key=lambda r: (r["bench"], r["race"]))]
    if removed:
        lines += ["", "Races only in base: " + ", ".join(f"{g}:{n}" for g, n in removed)]
    report = "\n".join(lines) + "\n"
    sys.stdout.write(report)
    if args.out:
        Path(args.out).write_text(report)
    if args.json:
        Path(args.json).write_text(json.dumps({"mean": mean, "passed": passed, "rows": rows,
                                               "new": new_rows}, indent=1) + "\n")
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
