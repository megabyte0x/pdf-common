#!/usr/bin/env python3
"""Builds the benchmark charts, tables and site data from measured runs.

Standard library only. Inputs:
  docs/benchmarks/data/<platform>-after.json   rows from the current code
  docs/benchmarks/data/<platform>-before.json  rows from the older code named in the meta file (optional)
  docs/benchmarks/data/<platform>-earlier.json rows of an earlier run, shown as a column only (optional)
  docs/benchmarks/data/<platform>-notes.json   row notes that replace those of site/explain.json (optional)
  docs/benchmarks/data/<platform>-meta.json    the machine, dates, commits and labels; `own_notes` leaves out the
                                               row notes of site/explain.json, and `other` names a second platform
                                               whose ratios and totals the site shows beside this one's,
                                               with the races that only ran there
  site/content.json, site/explain.json         plain-language text for the site

Outputs:
  docs/benchmarks/<platform>-overview.svg, <platform>-rows.svg, <platform>-crates.svg
  docs/benchmarks/RESULTS-<platform>.md
  site/data.js, only with --site

Usage: python3 scripts/benchmark-report.py [platform] [--site]   (default: x86; the site shows mac)

The JSON row files are made by scripts/parse-bench-logs.py from `cargo bench` output.
"""
import html
import json
import math
import re
import statistics
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BENCH = ROOT / "docs" / "benchmarks"
GOAL = 1.5
# Validated categorical slots 1 and 2 of the reference palette (light surface).
AFTER, BEFORE = "#257de0", "#f47230"
INK, INK2, GRID, SURFACE = "#191919", "#666666", "#e6e6e6", "#ffffff"
FONT = "font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Helvetica,Arial,sans-serif"


def crate_of(name):
    return next((p for p in name.split("/") if p.startswith("pdfc-")), "?")


def label_of(name):
    return "/".join(p for p in name.split("/") if not p.startswith("pdfc-"))


def ref_lib(ours, ref):
    a, b = ours.split("/"), ref.split("/")
    diff = [y for x, y in zip(a, b) if x != y]
    return diff[0] if diff else ref


def target_ratios(platform):
    """Speedup of every counted race in a platform's current rows, keyed by our row name."""
    rows = json.loads((BENCH / "data" / f"{platform}-after.json").read_text())
    return {r["ours"]: r["ratio"] for r in rows if r["kind"] == "target" and r["ours_us"] and r["ref_us"]}


def load_rows(platform, meta):
    data = BENCH / "data"
    after = json.loads((data / f"{platform}-after.json").read_text())
    before_path = data / f"{platform}-before.json"
    before = json.loads(before_path.read_text()) if before_path.exists() else []
    before = {r["ours"]: r for r in before if r["kind"] == "target"}
    other = target_ratios(meta["other"]) if "other" in meta else {}
    notes = {} if meta.get("own_notes") else json.loads((ROOT / "site" / "explain.json").read_text())["rows"]
    notes_path = data / f"{platform}-notes.json"
    if notes_path.exists():
        notes.update(json.loads(notes_path.read_text()))
    earlier_path = data / f"{platform}-earlier.json"
    earlier = json.loads(earlier_path.read_text()) if earlier_path.exists() else []
    earlier = {r["ours"]: r["ratio"] for r in earlier if r["kind"] == "target"}
    rows = []
    for r in after:
        if r["kind"] != "target" or r["ours_us"] is None or r["ref_us"] is None:
            continue
        old = before.get(r["ours"])
        note = notes.get(r["ours"], {})
        rows.append({
            "id": r["ours"],
            "crate": crate_of(r["ours"]),
            "bench": r["bench"],
            "label": label_of(r["ours"]),
            "ref": r["ref"],
            "ref_lib": ref_lib(r["ours"], r["ref"]),
            "ours_us": r["ours_us"],
            "ref_us": r["ref_us"],
            "ratio": r["ratio"],
            "runs": r.get("runs", 1),
            "before": old["ratio"] if old else None,
            "earlier": earlier.get(r["ours"]),
            "other": other.get(r["ours"]),
            "note": note.get("note"),
            "parked": note.get("parked"),
            "separate_process": r["ref"].endswith("†") or note.get("separate_process", False),
        })
    return rows


def svg(w, h, body, title):
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}" '
            f'role="img" aria-label="{html.escape(title)}" style="{FONT};background:{SURFACE}">'
            f"<title>{html.escape(title)}</title>{body}</svg>\n")


def overview_svg(rows, machine, old, new):
    both = [r for r in rows if r["before"] is not None]
    n = len(both)
    nb = sum(r["before"] >= GOAL for r in both)
    na = sum(r["ratio"] >= GOAL for r in both)
    w, left, bar = 760, 120, 520
    out = [f'<text x="20" y="32" font-size="18" font-weight="600" fill="{INK}">Races won by at least 1.5x</text>',
           f'<text x="20" y="54" font-size="13" fill="{INK2}">The same {n} races on the same machine. {html.escape(machine)}.</text>']
    for i, (label, val, color) in enumerate([(old, nb, BEFORE), (new, na, AFTER)]):
        y = 78 + i * 46
        out.append(f'<text x="{left - 12}" y="{y + 19}" font-size="14" text-anchor="end" fill="{INK}">{label}</text>')
        out.append(f'<rect x="{left}" y="{y}" width="{bar}" height="28" rx="4" fill="{GRID}"/>')
        out.append(f'<rect x="{left}" y="{y}" width="{bar * val / n:.1f}" height="28" rx="4" fill="{color}"/>')
        out.append(f'<text x="{left + bar + 10}" y="{y + 19}" font-size="14" font-weight="600" fill="{INK}">{val} of {n}</text>')
    return svg(w, 180, "".join(out), f"{old}: {nb} of {n} races at 1.5x or better. {new}: {na} of {n}.")


def rows_svg(rows, machine, only_moved, old, new):
    rs = [r for r in rows if r["before"] is not None]
    if only_moved:
        rs = [r for r in rs if r["before"] < GOAL or r["ratio"] < GOAL]
    rs.sort(key=lambda r: (r["crate"], -r["ratio"]))
    lo = 0.1
    hi = max(10.0, max(max(r["ratio"], r["before"]) for r in rs) * 1.2)
    left, plot, row_h, head_h, top = 300, 460, 20, 24, 100
    crates = []
    for r in rs:
        if not crates or crates[-1] != r["crate"]:
            crates.append(r["crate"])
    h = top + row_h * len(rs) + head_h * len(crates) + 40
    w = left + plot + 110

    def x(v):
        return left + plot * (math.log10(max(v, lo)) - math.log10(lo)) / (math.log10(hi) - math.log10(lo))

    out = [f'<text x="20" y="30" font-size="18" font-weight="600" fill="{INK}">Speedup over the reference, race by race</text>',
           f'<text x="20" y="52" font-size="13" fill="{INK2}">Reference time divided by ours. Right of the dashed line meets the 1.5x goal. Log scale. {html.escape(machine)}.</text>',
           f'<circle cx="26" cy="74" r="5" fill="{BEFORE}"/><text x="36" y="78" font-size="13" fill="{INK}">{old}</text>',
           f'<circle cx="100" cy="74" r="5" fill="{AFTER}"/><text x="110" y="78" font-size="13" fill="{INK}">{new}</text>']
    for t in [0.1, 0.25, 0.5, 1, 1.5, 2, 5, 10, 20, 50, 100, 1000]:
        if t > hi:
            break
        dash = ' stroke-dasharray="4 3"' if t == GOAL else ""
        stroke = INK2 if t in (1, GOAL) else GRID
        out.append(f'<line x1="{x(t):.1f}" y1="{top - 6}" x2="{x(t):.1f}" y2="{h - 34}" stroke="{stroke}"{dash}/>')
        out.append(f'<text x="{x(t):.1f}" y="{h - 16}" font-size="11" text-anchor="middle" fill="{INK2}">{t:g}x</text>')
    y = top
    current = None
    for r in rs:
        if r["crate"] != current:
            current = r["crate"]
            y += head_h
            out.append(f'<text x="20" y="{y - 6}" font-size="13" font-weight="600" fill="{INK}">{current}</text>')
        cy = y + row_h / 2
        xb, xa = x(r["before"]), x(r["ratio"])
        out.append(f'<text x="{left - 10}" y="{cy + 4}" font-size="12" text-anchor="end" fill="{INK}">{html.escape(r["label"])}</text>')
        out.append(f'<line x1="{xb:.1f}" y1="{cy}" x2="{xa:.1f}" y2="{cy}" stroke="{GRID}" stroke-width="2"/>')
        out.append(f'<circle cx="{xb:.1f}" cy="{cy}" r="4.5" fill="{BEFORE}" stroke="{SURFACE}" stroke-width="2"/>')
        out.append(f'<circle cx="{xa:.1f}" cy="{cy}" r="5" fill="{AFTER}" stroke="{SURFACE}" stroke-width="2"/>')
        out.append(f'<text x="{left + plot + 14}" y="{cy + 4}" font-size="11" fill="{INK2}">{r["before"]:.2f} → '
                   f'<tspan fill="{INK}" font-weight="600">{r["ratio"]:.2f}x</tspan></text>')
        y += row_h
    return svg(w, h, "".join(out), f"Speedup per race, {old} and {new}, {machine}")


def fmt_us(v):
    return f"{v:.4g}"


def results_md(rows, meta):
    lines = [f"# Results on {meta['platform']}", "",
             f"Measured on {meta['date']} at commit `{meta['commit']}`, Rust {meta['rust']}, built with `--features industry-refs`.",
             "Speedup is the reference's median time divided by ours. **Runs** is how many full runs the time is the median of.",
             f"**{meta['before_label']}** is the same race on the same machine with the code of `{meta['before_commit']}`, {meta.get('before_runs', 'in shorter runs')}."
             + (f" **{meta['earlier_label']}** is an earlier run on another machine: {meta['earlier']}." if "earlier" in meta else ""), ""]
    for title, keep in (("Below 1.5×", lambda r: r["ratio"] < GOAL), ("At least 1.5×", lambda r: r["ratio"] >= GOAL)):
        sel = sorted((r for r in rows if keep(r)), key=lambda r: (r["bench"], r["id"]))
        lines += [f"## {title} ({len(sel)})", "",
                  "| Group | pdf-common | Reference | Ours µs | Reference µs | Runs | "
                  + (f"{meta['earlier_label']} | " if "earlier" in meta else "") + f"{meta['before_label']} | Speedup |",
                  "| --- | --- | --- | ---: | ---: | ---: | ---: | ---: |" + (" ---: |" if "earlier" in meta else "")]
        for r in sel:
            before = f"{r['before']:.3g}×" if r["before"] is not None else "–"
            if "earlier" in meta:
                before = (f"{r['earlier']:.3g}×" if r["earlier"] is not None else "–") + " | " + before
            lines.append(f"| {r['bench']} | `{r['id']}` | `{r['ref']}` | {fmt_us(r['ours_us'])} | {fmt_us(r['ref_us'])} | "
                         f"{r['runs']} | {before} | {r['ratio']:.3g}× |")
        lines.append("")
    notes = sorted((r for r in rows if r["parked"] or r["note"]), key=lambda r: (r["bench"], r["id"]))
    if notes:
        lines += ["## Notes and reasons", "",
                  "Read these before quoting a row."
                  + (" **Parked** rows are under 1.5× and aren't being worked on until something changes."
                     if any(r["parked"] and r["ratio"] < GOAL for r in notes) else ""), ""]
        for r in notes:
            text = " ".join(t for t in ((f"**Note:** {r['note']}" if r["note"] else ""),
                                        (f"**Parked:** {r['parked']}" if r["parked"] and r["ratio"] < GOAL else "")) if t)
            if text:
                lines.append(f"- `{r['id']}` ({r['ratio']:.3g}×): {text}")
        lines.append("")
    lines += ["## Not measured on this machine", ""] + [f"- {t}" for t in meta.get("not_measured", [])] + [""]
    return "\n".join(lines)


def main():
    args = [a for a in sys.argv[1:] if a != "--site"]
    platform = args[0] if args else "x86"
    meta = json.loads((BENCH / "data" / f"{platform}-meta.json").read_text())
    rows = load_rows(platform, meta)
    machine = meta["short"]
    (BENCH / f"{platform}-overview.svg").write_text(overview_svg(rows, machine, meta["before_label"], meta["label"]))
    (BENCH / f"{platform}-rows.svg").write_text(rows_svg(rows, machine, only_moved=True, old=meta["before_label"], new=meta["label"]))
    (BENCH / f"RESULTS-{platform}.md").write_text(results_md(rows, meta))
    if "--site" in sys.argv:
        content = json.loads((ROOT / "site" / "content.json").read_text())
        explain = json.loads((ROOT / "site" / "explain.json").read_text())
        crates = content["crates"]
        for name, extra in explain["crates"].items():
            crates.setdefault(name, {}).update(extra)
        site_meta = {k: meta[k] for k in ("short", "in_words", "when", "commit", "before_label")}
        site_rows = list(rows)
        if "other" in meta:
            other = json.loads((BENCH / "data" / f"{meta['other']}-meta.json").read_text())
            ratios = target_ratios(meta["other"]).values()
            # The races that only ran on the other machine, slow ones included. They say so on the site.
            here = {r["id"] for r in rows}
            only = [r for r in load_rows(meta["other"], other) if r["id"] not in here]
            site_rows += [{**r, "before": None, "earlier": None, "other_only": True} for r in only]
            site_meta["other"] = {"in_words": other["in_words"], "when": other["when"], "races": len(ratios),
                                  "faster": sum(v > 1 for v in ratios), "met": sum(v >= GOAL for v in ratios)}
        data = {"meta": site_meta, "rows": site_rows, "crates": crates}
        (ROOT / "site" / "data.js").write_text(
            "// Generated by scripts/benchmark-report.py. Do not edit by hand.\nwindow.PDFC = "
            + json.dumps(data, indent=1, ensure_ascii=False).replace("<", "\\u003c") + ";\n")
    met = sum(r["ratio"] >= GOAL for r in rows)
    print(f"{len(rows)} target rows, {met} at 1.5x; median {statistics.median(r['ratio'] for r in rows):.2f}x")


if __name__ == "__main__":
    main()
