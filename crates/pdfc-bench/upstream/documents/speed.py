"""Time and peak memory of whole programs on real PDFs, one process per file, the tools by turns.

Usage: speed.py OUT.json RUNS OP CORPUS=COVERAGE.jsonl [CORPUS=COVERAGE.jsonl ..]
OP is text, draw, rotate, split, compress, encrypt or merge. MEAS names the small timing
program (`cc -O2 -o meas meas.c`). Only files that every tool got right in the coverage
pass are timed (merge: random pairs, checked here first, page count and up to 8 drawn pages).
Each program runs as it does by default, so it may use every core. Files come from memory.
"""
import json, math, os, pathlib, random, shutil, statistics, subprocess, sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import coverage as c

P, D, B = c.P, c.D, c.B
MEAS = os.environ["MEAS"]
out, runs, op = sys.argv[1], int(sys.argv[2]), sys.argv[3]
T = pathlib.Path("/dev/shm/docs-speed")
shutil.rmtree(T, ignore_errors=True)
(T / "x").mkdir(parents=True)
for k, v in (("u", "userpw"), ("w", "ownerpw")):
    (T / k).write_text(v + "\n")
    os.chmod(T / k, 0o600)


def right(job, t):
    x = job[t]
    if "score" in x:
        return x["code"] == 0 and all(s >= 0.9 for s in x["score"])
    return x["code"] == 0 and x.get("pages_ok") and x.get("bad_pages") == 0


rows = []
for pair in sys.argv[4:]:
    folder, coverage = pair.split("=")
    for line in open(coverage):
        r = json.loads(line)
        if r.get("ref") == "ok" and "text" in r and r["pages"] <= 600:
            r["path"] = f"{folder}/{r['file']}"
            rows.append(r)
tools = ("ours", "dark") if op == "draw" else ("ours", "dark", "blood")
O = str(T / "out.pdf")


def command(t, r):
    f = r["path"]
    if op == "text":
        return {"ours": P, "dark": D, "blood": B}[t], "text", f
    if op == "draw":
        pages = ",".join(str(i + 1) for i in c.sample(r["pages"]))
        return (P, "render", f, str(T / "x"), "1.0", pages) if t == "ours" else (D, "render", f, "--scale", "1", "-p", pages, "-o", f"{T}/x/{{page}}.png")
    if op == "merge":
        return {"ours": (P, "merge", O, f, r["b"]), "dark": (D, "merge", f, r["b"], "-o", O), "blood": (B, "merge", f, r["b"], "-o", O)}[t]
    u, w = str(T / "u"), str(T / "w")
    return {
        "rotate": dict(ours=(P, op, f, O), dark=(D, op, f, "-o", O), blood=(B, op, f, "--by", "90", "-o", O)),
        "compress": dict(ours=(P, op, f, O), dark=(D, "optimize", f, "-o", O), blood=(B, op, f, "-o", O)),
        "encrypt": dict(
            ours=(P, op, f, O, "userpw", "ownerpw"),
            dark=(D, op, f, "--user-password-file", u, "--owner-password-file", w, "-o", O),
            blood=(B, op, f, "--password-file", u, "-o", O),
        ),
        "split": dict(ours=(P, op, f, str(T / "x")), dark=(D, op, f, "--every", "1", "-o", f"{T}/x/p{{n}}.pdf"), blood=(B, op, f, "-o", str(T / "x"), "--force")),
    }[op][t]


def clean():
    for x in (T / "x").iterdir():
        x.unlink()
    pathlib.Path(O).unlink(missing_ok=True)


if op == "draw":
    good = lambda r: all(isinstance(p[t], float) and p[t] <= 0.02 for p in r["draw"] for t in tools)
elif op == "merge":
    files = sorted((r for r in rows if not r["encrypted"] and r["pages"] <= 400), key=lambda r: r["path"])
    other = files[:]
    random.Random(20261229).shuffle(other)
    rows, made = [], {t: dict(refused=0, wrong=0, right=0) for t in tools}
    for a, b in zip(files, other):
        r = dict(file=f"{a['file']}+{b['file']}", path=a["path"], b=b["path"], pages=a["pages"] + b["pages"])
        A, Z = c.pymupdf.open(a["path"]), c.pymupdf.open(b["path"])
        r["all"] = True
        for t in tools:
            clean()
            code = c.run(*command(t, r))[0]
            state = "refused"
            if code == 0 and os.path.exists(O):
                try:
                    m = c.pymupdf.open(O)
                    where = lambda i: (A, i) if i < A.page_count else (Z, i - A.page_count)
                    ok = m.page_count == r["pages"] and all(c.same(c.pix(*where(i)), c.pix(m, i)) for i in c.sample(r["pages"], 8))
                    f = c.facts(m)
                    kept = all(f[k] == a["src"][k] + b["src"][k] for k in ("links", "fields")) and f["toc"] >= a["src"]["toc"] + b["src"]["toc"]
                    state = "right" if ok and kept else "wrong"
                except Exception:
                    state = "wrong"
            made[t][state] += 1
            r.setdefault("state", {})[t] = state
            r["all"] &= state == "right"
        rows.append(r)
    print("merge pairs", len(rows), json.dumps(made))
    good = lambda r: r["all"]
else:
    good = lambda r: all(right(r[op], t) for t in tools)
states = {r["file"]: r["state"] for r in rows if "state" in r}
rows = [r for r in rows if good(r)]
times = {r["file"]: {t: [] for t in tools} for r in rows}
rnd = random.Random(1)
for k in range(runs + 1):
    rnd.shuffle(rows)
    for r in rows:
        for t in tools if k % 2 else tools[::-1]:
            clean()
            l = subprocess.run([MEAS, "1", "/dev/null", *command(t, r)], capture_output=True, text=True).stdout.split()
            if k:
                times[r["file"]][t].append([int(l[0]) / 1e6, int(l[1]) / 1024, int(l[2])])
clean()
pages = {r["file"]: r["pages"] for r in rows}
json.dump(dict(op=op, runs=runs, pages=pages, times=times, states=states), open(out, "w"))
middle = {t: [statistics.median(x[0] for x in times[f][t]) for f in times] for t in tools}
print(f"{op}: {len(times)} files, {sum(pages.values())} pages, bad exits", {t: sum(x[2] != 0 for f in times for x in times[f][t]) for t in tools})
for t in tools:
    peak = [max(x[1] for x in times[f][t]) for f in times]
    line = f"  {t}: total {sum(middle[t]):.0f} ms, median {statistics.median(middle[t]):.2f} ms, peak memory median {statistics.median(peak):.1f} MB, largest {max(peak):.0f} MB"
    if t != "ours":
        ratios = [b / a for a, b in zip(middle["ours"], middle[t])]
        line += f" | theirs / ours: total {sum(middle[t]) / sum(middle['ours']):.2f}, geometric mean {math.exp(statistics.mean(map(math.log, ratios))):.2f}, ours faster on {sum(x > 1 for x in ratios)}"
    print(line)
