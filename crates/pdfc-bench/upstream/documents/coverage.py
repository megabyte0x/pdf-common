"""Which real PDFs each tool handles, and whether what it makes is right.

Usage: coverage.py CORPUS OUT.jsonl [--jobs N] [--only FILE]
Tools: ours (pdfc-docs), dark (darkline), blood (pdfblood); drawing also hayro and
PDFium, through `pdfc-docs draw`. Paths come from PDFC_DOCS, DARKLINE, PDFBLOOD.
Judges, never judged themselves: MuPDF (PyMuPDF) and Poppler (pdftotext, pdftoppm);
qpdf --check for the structure of what was written.

A page of text is right when its words match MuPDF's or Poppler's at 0.9 or more
(F1 of the word counts). A drawn page is right when at most 2% of its 4x4-pixel
blocks are more than 24 grey levels from MuPDF's or Poppler's drawing. A page of a
written file is right when it draws as the source page does. Up to 6 pages a file
are looked at for drawings and written files, all of them for text.
"""
import collections, json, os, pathlib, re, subprocess, sys, tempfile, unicodedata
from concurrent.futures import ThreadPoolExecutor

import numpy as np
import pymupdf

pymupdf.TOOLS.mupdf_display_errors(False)
pymupdf.TOOLS.mupdf_display_warnings(False)
P, D, B = (os.environ.get(v, "") for v in ("PDFC_DOCS", "DARKLINE", "PDFBLOOD"))
SECONDS_MAX = 60


def run(*a, t=SECONDS_MAX):
    try:
        r = subprocess.run(a, capture_output=True, timeout=t)
        return r.returncode, r.stdout, r.stderr.decode("utf8", "replace")
    except subprocess.TimeoutExpired:
        return "timeout", b"", ""


def bag(s):
    s = unicodedata.normalize("NFKC", s).replace("\u00ad", "")
    return collections.Counter(re.findall(r"\w+", s.lower()))


def f1(a, b):
    n = sum(a.values()) + sum(b.values())
    return 2 * sum((a & b).values()) / n if n else 1.0


def sample(n, k=6):
    return sorted({round(j * (n - 1) / (k - 1)) for j in range(k)}) if n > 1 else [0]


def pix(d, i, rot=None):
    p = d[i]
    if rot is not None:
        p.set_rotation(rot)
    m = p.get_pixmap(dpi=40, colorspace=pymupdf.csGRAY, alpha=False)
    return m.width, m.height, m.samples


def same(a, b):
    if a[:2] != b[:2]:
        return False
    x, y = (np.frombuffer(v[2], np.uint8).astype(int) for v in (a, b))
    return int((np.abs(x - y) > 32).sum()) <= max(2, len(a[2]) // 2000)


def facts(d):
    links = fields = 0
    for i in range(min(d.page_count, 1000)):
        try:
            links += sum(1 for l in d[i].get_links() if l["kind"] != pymupdf.LINK_NONE)
            fields += sum(1 for _ in d[i].widgets()) if d.is_form_pdf else 0
        except Exception:
            pass
    try:
        toc = len(d.get_toc(simple=True))
    except Exception:
        toc = -1
    return dict(links=links, toc=toc, fields=fields)


def written(out, src, want, rot=False, pw=None):
    """What a written file holds, next to its source."""
    try:
        d = pymupdf.open(out)
        if pw is not None and not (d.needs_pass and d.authenticate(pw)):
            return dict(opens=False)
    except Exception:
        return dict(opens=False)
    r = dict(opens=True, pages_ok=d.page_count == want, size=os.path.getsize(out), **facts(d))
    if r["pages_ok"]:
        bad = 0
        for i in sample(want):
            try:
                a = pix(src, i, (src[i].rotation + 90) % 360 if rot else None)
                bad += not same(a, pix(d, i))
            except Exception:
                bad += 1
        r["bad_pages"] = bad
    r["qpdf"] = run("qpdf", "--check", *([f"--password={pw}"] if pw else []), str(out))[0]
    return r


def netpbm(b):
    m = re.match(rb"P([56])\s+(\d+)\s+(\d+)\s+(\d+)\s", b)
    if not m:
        return None
    w, h, c = int(m[2]), int(m[3]), 1 if m[1] == b"5" else 3
    a = np.frombuffer(b[m.end() : m.end() + w * h * c], np.uint8).reshape(h, w, c).astype(np.float32)
    return a[:, :, 0] if c == 1 else a @ np.array([0.299, 0.587, 0.114], np.float32)


def apart(a, b):
    """Share of 4x4 blocks more than 24 grey levels apart; None for other sizes."""
    if a is None or b is None or abs(a.shape[0] - b.shape[0]) > 2 or abs(a.shape[1] - b.shape[1]) > 2:
        return None
    h, w = min(a.shape[0], b.shape[0]) // 4 * 4, min(a.shape[1], b.shape[1]) // 4 * 4
    if h < 8 or w < 8:
        return None
    x, y = (v[:h, :w].reshape(h // 4, 4, w // 4, 4).mean(axis=(1, 3)) for v in (a, b))
    return round(float((np.abs(x - y) > 24).mean()), 5)


def one(f):
    r = {"file": f.name, "size": f.stat().st_size}
    try:
        s = pymupdf.open(f)
        r["ref"] = "password" if s.needs_pass else ("ok" if s.page_count else "no pages")
    except Exception:
        r["ref"] = "MuPDF cannot open"
    if r["ref"] != "ok":
        return r
    n = s.page_count
    r["pages"], r["encrypted"], r["src"] = n, bool(s.metadata.get("encryption")), facts(s)
    # Text.
    poppler = run("pdftotext", "-enc", "UTF-8", str(f), "-")[1].decode("utf8", "replace").split("\x0c")
    refs = []
    for i in range(n):
        try:
            m = bag(s[i].get_text())
        except Exception:
            m = collections.Counter()
        refs.append((m, bag(poppler[i]) if i < len(poppler) else collections.Counter()))
    r["text"] = {}
    for t, a in (("ours", (P, "text", str(f))), ("dark", (D, "text", str(f))), ("blood", (B, "text", str(f)))):
        c, o, e = run(*a)
        pages = o.decode("utf8", "replace").split("\x0c")
        score = [
            round(max(f1(bag(pages[i]) if i < len(pages) else collections.Counter(), x) for x in both), 3)
            for i, both in enumerate(refs)
            if max(sum(x.values()) for x in both) >= 5
        ]
        r["text"][t] = dict(code=c, err=e[:200], score=score)
    with tempfile.TemporaryDirectory(dir="/dev/shm") as td:
        # Drawing at 72 dpi.
        pages = sample(n)
        listed = ",".join(str(i + 1) for i in pages)
        pathlib.Path(td + "/list").write_text(f"{f}\t{listed}\n")
        for x in ("o", "d", "h", "s1", "s2", "s3"):
            os.mkdir(f"{td}/{x}")
        run(P, "render", str(f), td + "/o", "1.0", listed, t=120)
        run(D, "render", str(f), "--scale", "1", "-p", listed, "-o", td + "/d/{page}.png", t=120)
        r["draw_code"] = run(P, "draw", td + "/list", "0", td + "/h", t=240)[0]
        r["draw"] = []
        for i in pages:
            judges = []
            try:
                m = s[i].get_pixmap(dpi=72, colorspace=pymupdf.csGRAY, alpha=False)
                judges.append(np.frombuffer(m.samples, np.uint8).reshape(m.height, m.width).astype(np.float32))
            except Exception:
                pass
            judges.append(netpbm(run("pdftoppm", "-r", "72", "-gray", "-f", str(i + 1), "-l", str(i + 1), str(f), t=120)[1]))
            x = dict(page=i + 1, judges=apart(*judges) if len(judges) == 2 else None)
            pictures = dict(
                ours=f"{td}/o/p{i + 1:05d}.ppm",
                dark=next((str(q) for q in pathlib.Path(td + "/d").glob("*.png") if int(re.sub(r"\D", "", q.stem)) == i + 1), ""),
                hayro=f"{td}/h/{f.name}.{i + 1}.hayro.ppm",
                pdfium=f"{td}/h/{f.name}.{i + 1}.pdfium.ppm",
            )
            for t, path in pictures.items():
                if not os.path.isfile(path):
                    x[t] = "none"
                    continue
                if path.endswith("png"):
                    m = pymupdf.Pixmap(path)
                    m = pymupdf.Pixmap(m, 0) if m.alpha else m
                    m = m if m.n == 1 else pymupdf.Pixmap(pymupdf.csGRAY, m)
                    a = np.frombuffer(m.samples, np.uint8).reshape(m.height, m.width).astype(np.float32)
                else:
                    a = netpbm(pathlib.Path(path).read_bytes())
                d = [v for v in (apart(j, a) for j in judges) if v is not None]
                x[t] = min(d) if d else "size"
            r["draw"].append(x)
        # Files written.
        for k, v in (("u", "userpw"), ("w", "ownerpw")):
            pathlib.Path(f"{td}/{k}").write_text(v + "\n")
            os.chmod(f"{td}/{k}", 0o600)
        F, out = str(f), td + "/out.pdf"
        jobs = {
            "rotate": dict(ours=(P, "rotate", F, out), dark=(D, "rotate", F, "-o", out), blood=(B, "rotate", F, "--by", "90", "-o", out)),
            "compress": dict(ours=(P, "compress", F, out), dark=(D, "optimize", F, "-o", out), blood=(B, "compress", F, "-o", out)),
            "encrypt": dict(
                ours=(P, "encrypt", F, out, "userpw", "ownerpw"),
                dark=(D, "encrypt", F, "--user-password-file", td + "/u", "--owner-password-file", td + "/w", "-o", out),
                blood=(B, "encrypt", F, "--password-file", td + "/u", "-o", out),
            ),
        }
        for job, tools in jobs.items():
            r[job] = {}
            for t, a in tools.items():
                if os.path.exists(out):
                    os.unlink(out)
                c, _, e = run(*a)
                r[job][t] = dict(code=c, err=e[:200])
                if os.path.exists(out):
                    r[job][t].update(written(out, pymupdf.open(f), n, job == "rotate", "userpw" if job == "encrypt" else None))
        r["split"] = {}
        for t, a, d in (
            ("ours", (P, "split", F, td + "/s1"), "s1"),
            ("dark", (D, "split", F, "--every", "1", "-o", td + "/s2/p{n}.pdf"), "s2"),
            ("blood", (B, "split", F, "-o", td + "/s3"), "s3"),
        ):
            c, _, e = run(*a, t=120)
            parts = sorted(pathlib.Path(f"{td}/{d}").glob("*.pdf"), key=lambda q: [int(v) for v in re.findall(r"\d+", q.stem)][-1:])
            x = dict(code=c, err=e[-200:], pages_ok=len(parts) == n)
            if x["pages_ok"]:
                bad = 0
                for i in sample(n):
                    try:
                        q = pymupdf.open(parts[i])
                        bad += q.page_count != 1 or not same(pix(s, i), pix(q, 0))
                    except Exception:
                        bad += 1
                x["bad_pages"] = bad
            r["split"][t] = x
    return r


def isolated(f):
    try:
        o = subprocess.run([sys.executable, __file__, str(f.parent), "-", "--only", f.name], capture_output=True, text=True, timeout=900)
        line = o.stdout.strip().splitlines()[-1]
        json.loads(line)
        return line
    except Exception as e:
        return json.dumps({"file": f.name, "harness_error": type(e).__name__})


if __name__ == "__main__":
    folder = pathlib.Path(sys.argv[1])
    if "--only" in sys.argv:
        print(json.dumps(one(folder / sys.argv[sys.argv.index("--only") + 1])))
        sys.exit()
    jobs = int(sys.argv[sys.argv.index("--jobs") + 1]) if "--jobs" in sys.argv else 4
    files = sorted(folder.glob("*.pdf"), key=lambda f: -f.stat().st_size)
    with ThreadPoolExecutor(jobs) as pool, open(sys.argv[2], "w") as o:
        for line in pool.map(isolated, files):
            o.write(line + "\n")
            o.flush()
