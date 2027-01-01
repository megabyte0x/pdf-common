"""Prints what coverage.py found, per job and tool, and writes the lists of files to time.

Usage: summary.py coverage CORPUS=COVERAGE.jsonl [..] [--lists DIR]
       summary.py inprocess RESULTS.tsv [RESULTS.tsv ..]   (first engine named is ours)
       summary.py text KEPT_DIR LIST ENGINE [ENGINE ..]    (words against MuPDF's)
"""
import collections, json, math, pathlib, statistics, sys

DRAWN_MAX = 0.02


def coverage(args):
    lists = args[args.index("--lists") + 1] if "--lists" in args else None
    rows, total = [], collections.Counter()
    for pair in (a for a in args if "=" in a):
        folder, path = pair.split("=")
        for line in open(path):
            r = json.loads(line)
            total[r.get("ref") or "the judges hung on it"] += 1
            if r.get("ref") == "ok" and "split" in r:
                rows.append(dict(r, path=f"{folder}/{r['file']}"))
    print("files", dict(total), "| used", len(rows), "files,", sum(r["pages"] for r in rows), "pages")
    for t in ("ours", "dark", "blood"):
        s = [x for r in rows for x in r["text"][t]["score"]]
        whole = sum(r["text"][t]["code"] == 0 and all(x >= 0.9 for x in r["text"][t]["score"]) for r in rows)
        print(f"text     {t:7} pages right {sum(x >= 0.9 for x in s)} of {len(s)} = {100 * sum(x >= 0.9 for x in s) / len(s):.1f}%, whole files {whole}")
    pages = [(r, p) for r in rows for p in r["draw"]]
    agree = [p for _, p in pages if p["judges"] is not None and p["judges"] <= DRAWN_MAX]
    for t in ("ours", "dark", "hayro", "pdfium"):
        good = lambda p: isinstance(p[t], float) and p[t] <= DRAWN_MAX
        print(
            f"draw     {t:7} pages right {sum(good(p) for _, p in pages)} of {len(pages)} = {100 * sum(good(p) for _, p in pages) / len(pages):.1f}%,"
            f" no picture {sum(p[t] == 'none' for _, p in pages)}, other size {sum(p[t] == 'size' for _, p in pages)};"
            f" where the judges agree {sum(map(good, agree))} of {len(agree)}"
        )
    for job in ("rotate", "split", "compress", "encrypt"):
        for t in ("ours", "dark", "blood"):
            done = [r for r in rows if r[job][t]["code"] == 0]
            ok = [r for r in done if r[job][t].get("pages_ok") and r[job][t].get("bad_pages") == 0]
            line = f"{job:8} {t:7} made {len(done)}, pages right {len(ok)}"
            if job != "split":
                kept = [r for r in ok if all(r[job][t][k] == r["src"][k] for k in ("links", "toc", "fields"))]
                line += f", links, bookmarks and fields kept too {len(kept)}, qpdf finds errors in {sum(r[job][t].get('qpdf') == 2 for r in done)}"
            if job == "compress":
                both = [r for r in rows if all(r[job][x]["code"] == 0 and r[job][x].get("bad_pages") == 0 for x in ("ours", "dark", "blood"))]
                line += f"; on the {len(both)} files all got right: {sum(r['size'] for r in both) / 1e6:.1f} MB to {sum(r[job][t]['size'] for r in both) / 1e6:.1f} MB"
            print(line)
            why = collections.Counter("".join(c for c in r[job][t]["err"].split("\n")[0].replace(r["file"], "FILE") if not c.isdigit())[-90:] for r in rows if r[job][t]["code"] != 0)
            if why:
                print("            refused:", why.most_common(4))
            wrong = [r["file"] for r in done if r not in ok]
            if wrong:
                print("            wrong:", len(wrong), wrong[:6])
    if lists:
        folder = pathlib.Path(lists)
        good = lambda p, t: isinstance(p[t], float) and p[t] <= DRAWN_MAX
        fits = [r for r in rows if all(good(p, t) for p in r["draw"] for t in ("ours", "hayro", "pdfium"))]
        (folder / "draw.list").write_text("".join(f"{r['path']}\t{','.join(str(p['page']) for p in r['draw'])}\n" for r in fits))
        reads = [r for r in rows if r["pages"] <= 1000]
        (folder / "read.list").write_text("".join(f"{r['path']}\t{','.join(str(n + 1) for n in range(r['pages']))}\n" for r in reads))
        print("lists: draw", len(fits), "files, read", len(reads), "files")


def inprocess(args):
    times, errors, pages, first = collections.defaultdict(dict), collections.defaultdict(dict), {}, None
    for path in args:
        for line in open(path):
            f = line.rstrip("\n").split("\t")
            if len(f) != 5:
                continue
            first = first or f[0]
            if f[3] == "ERROR":
                errors[f[0]][f[1]] = f[4]
            else:
                times[f[0]][f[1]], pages[f[1]] = float(f[4]), int(f[2])
    for e in sorted(set(times) | set(errors)):
        both = [n for n in times[first] if n in times[e]]
        a, b = [times[first][n] for n in both], [times[e][n] for n in both]
        ratios = [y / x for x, y in zip(a, b)]
        print(
            f"{e:10} {len(times[e])} files, {len(errors[e])} failed | on {len(both)} files, {sum(pages[n] for n in both)} pages: "
            f"ours {sum(a):.0f} ms, theirs {sum(b):.0f} ms = {sum(b) / sum(a):.2f}x, geometric mean {math.exp(statistics.mean(map(math.log, ratios))):.2f}x, "
            f"median {statistics.median(ratios):.2f}x, ours faster on {sum(r > 1 for r in ratios)}"
        )


def text(args):
    import coverage as c

    for engine in args[2:]:
        good = seen = files = 0
        for line in open(args[1]):
            name = line.split("\t")[0].rsplit("/", 1)[-1]
            want = pathlib.Path(args[0], f"{name}.mupdf.txt")
            got = pathlib.Path(args[0], f"{name}.{engine}.txt")
            if not want.exists():
                continue
            files += got.exists()
            theirs = got.read_text(errors="replace").split("\x0c") if got.exists() else []
            for i, page in enumerate(want.read_text(errors="replace").split("\x0c")):
                a = c.bag(page)
                if sum(a.values()) >= 5:
                    seen += 1
                    good += i < len(theirs) and c.f1(a, c.bag(theirs[i])) >= 0.9
        print(f"{engine:10} text of {files} files; pages whose words match MuPDF's: {good} of {seen} = {100 * good / max(seen, 1):.1f}%")


dict(coverage=coverage, inprocess=inprocess, text=text)[sys.argv[1]](sys.argv[2:])
