#!/usr/bin/env python3
"""Runs PDF Arena's own tests on this checkout, on your machine.

Usage:
  scripts/try-pdf-arena.py            quick: right or wrong, and how fast, on
                                      all but the pages that take gigabytes
  scripts/try-pdf-arena.py --all      all 16 heavy pages, and how close each
                                      drawing is to its computed answer (needs
                                      about 6 GB, and far longer)
  scripts/try-pdf-arena.py --new-seed draws a new set of test files

Needs Git, Cargo and Python 3.9 or later. Everything it downloads or writes
stays in target/pdf-arena, so deleting that folder undoes it:

  1. the arena's repository, at the commit named below, from GitHub;
  2. a private Python environment with numpy, from PyPI;
  3. crates/pdfc-arena, built from this checkout for this processor;
  4. the arena's test files, which its generators write from a seed.

No other reader is downloaded or built, and nothing is sent anywhere. The
arena's score has two more parts that need three other readers as judges, and
are not measured here: real PDFs, and most of interactivity. So this prints
the parts, not a final score.
"""

import argparse
import hashlib
import json
import os
import platform
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
WORK = os.path.join(ROOT, "target", "pdf-arena")
ARENA = os.path.join(WORK, "arena")
ENTRY = os.path.join(ROOT, "crates", "pdfc-arena", "entry")
ARENA_URL = "https://github.com/devruso-php-caca/pdf-arena.git"
ARENA_COMMIT = "d3f74f60f3a176f4cf82412c42544994e88bfb4b"
READER = "pdf-common"
# Files of a few megabytes at most, in about the order of their cost.
QUICK = ["babel", "oraculo", "firmamento", "enigma", "guiones", "ovillo", "cebolla", "fractal"]
# `pergamino` is only for interactivity; `abismo` and `malla` have no computed answer.
HEAVY = ["pergamino", "helipuerto", "abismo", "malla", "infinito", "gigapixel"]
NO_ANSWER = {"abismo", "malla"}
QUICK_FREE_GB, ALL_FREE_GB = 3, 8
ENGLISH = {
    "portada": "first page", "aleatoria": "random page", "honda": "deep page", "zoom": "zoomed in",
    "scroll": "next page", "salto": "first page", "gigante": "giant plan",
}  # fmt: skip


def say(text):
    print(text, flush=True)


def run(command, log=None, **options):
    """Runs a command. Its output goes to `log`, whose end is shown when the command fails."""
    if log is None:
        done = subprocess.run(command, **options)
    else:
        path = os.path.join(WORK, log)
        with open(path, "w") as out:
            done = subprocess.run(command, stdout=out, stderr=subprocess.STDOUT, **options)
    if done.returncode:
        if log:
            with open(path, errors="replace") as out:
                say("".join(out.readlines()[-15:]))
        raise SystemExit("failed: %s" % " ".join(command))


# ------------------------------------------------------------------- set-up


def set_up(python):
    os.makedirs(WORK, exist_ok=True)
    if not os.path.isdir(os.path.join(ARENA, "medir")):
        say("Fetching the arena at %s ..." % ARENA_COMMIT[:8])
        shutil.rmtree(ARENA, ignore_errors=True)
        run(["git", "init", "-q", ARENA])
        run(["git", "-C", ARENA, "fetch", "-q", "--depth", "1", ARENA_URL, ARENA_COMMIT])
        run(["git", "-C", ARENA, "-c", "advice.detachedHead=false", "checkout", "-q", "FETCH_HEAD"])
        run(["git", "-C", ARENA, "apply", os.path.join(ENTRY, "arena.patch")])
        # Spotlight leaves folders named *.noindex alone; indexing the test files would disturb the times.
        for folder in ("out", "lectores"):
            os.makedirs(os.path.join(ARENA, folder + ".noindex"))
            os.symlink(folder + ".noindex", os.path.join(ARENA, folder))
    shutil.copy(os.path.join(ENTRY, "pdf-common.json"), os.path.join(ARENA, "medir", "contrincantes"))
    if not os.path.exists(python):
        say("Making a Python environment with numpy ...")
        run([sys.executable, "-m", "venv", os.path.join(WORK, "venv")])
    if subprocess.run([python, "-c", "import numpy"], stderr=subprocess.DEVNULL).returncode:
        run([python, "-m", "pip", "install", "-q", "--only-binary", ":all:", "numpy"], "pip.log")
    say("Building the reader for this processor ...")
    env = dict(os.environ, RUSTFLAGS="-C target-cpu=native", CARGO_TARGET_DIR=os.path.join(WORK, "build"))
    run(["cargo", "build", "--release", "--locked", "-p", "pdfc-arena"], "build.log", cwd=ROOT, env=env)
    os.makedirs(os.path.join(ARENA, "lectores", "bin"), exist_ok=True)
    # A new file, not new contents: macOS stops a program whose file changed after it was signed.
    target = os.path.join(ARENA, "lectores", "bin", READER)
    shutil.copy(os.path.join(WORK, "build", "release", "pdfc-arena"), target + ".new")
    os.replace(target + ".new", target)


def pick_seed(asked, new):
    """The seed of the last run, unless another one is asked for."""
    path = os.path.join(WORK, "seed")
    if asked is None and not new and os.path.exists(path):
        with open(path) as f:
            return int(f.read())
    seed = asked if asked is not None else int.from_bytes(os.urandom(4), "big") % 10**9
    with open(path, "w") as f:
        f.write(str(seed))
    return seed


def write_files(python, seed, monsters, answers):
    """The arena's generators, for what is not there yet with this seed."""
    done_path = os.path.join(WORK, "written.json")
    done = []
    if os.path.exists(done_path):
        with open(done_path) as f:
            saved = json.load(f)
        done = saved["done"] if saved["seed"] == seed else []
    lock = threading.Lock()

    def make(name, *command):
        if name in done:
            return
        start = time.time()
        run([python, *command], "%s.log" % name.replace(" ", "-"), cwd=ARENA)
        with lock:
            done.append(name)
            with open(done_path + ".new", "w") as f:
                json.dump({"seed": seed, "done": done}, f)
            os.replace(done_path + ".new", done_path)
        say("  %-24s %5.0f s" % (name, time.time() - start))

    say("Writing the test files (seed %d) ..." % seed)
    s = ["--semilla", str(seed)]
    make("features", "conforme.py", "todos", *s)
    with ThreadPoolExecutor(1) as beside:  # the longest one; it leaves two cores for the others
        everyday_pages = beside.submit(make, "everyday pages", "corrientes.py", *s)
        make("damaged files", "hostil.py", "todos", *s)
        make("random damage", "hostil.py", "fuzz", *s)
        for m in monsters:
            make(m, "generar.py", m, *s)
            if answers and m not in NO_ANSWER:
                make(m + " answer", os.path.join("medir", "referencia.py"), m)
        everyday_pages.result()


# ------------------------------------------------- measuring (inside the venv)


def older_python():
    """Two things the arena's programs use that came with Python 3.10 and 3.11. The one that comes with macOS is 3.9."""
    folder = tempfile.TemporaryDirectory

    class Folder(folder):
        def __init__(self, *args, ignore_cleanup_errors=False, **options):
            super().__init__(*args, **options)
            self._forgiving = ignore_cleanup_errors

        def cleanup(self):
            try:
                super().cleanup()
            except OSError:
                if not self._forgiving:
                    raise

    def file_digest(file, name):
        digest = hashlib.new(name)
        for block in iter(lambda: file.read(1 << 20), b""):
            digest.update(block)
        return digest

    tempfile.TemporaryDirectory, hashlib.file_digest = Folder, file_digest


def measure(seed, monsters):
    if sys.version_info < (3, 11):
        older_python()
    sys.path[:0] = [os.path.join(ARENA, "medir"), ARENA]
    os.chdir(ARENA)
    import arena

    side = arena._generar().lado_ronda(seed)
    result = {
        "machine": arena.maquina(),
        "system": platform.platform(),
        "commit": subprocess.run(["git", "-C", ROOT, "rev-parse", "HEAD"], capture_output=True, text=True).stdout.strip(),
        "arena": ARENA_COMMIT,
        "seed": seed,
        "failures": [],
    }
    say("\n%s, seed %d" % (result["machine"], seed))
    busy = arena.ocupacion(1)
    if busy is not None and busy > arena.OCUPADO_ALTO:
        say("The machine is %d%% busy, so the times will read high. Close other programs for better ones." % busy)
    for name, part in (("Features (conformance)", features), ("Everyday pages", everyday), ("Damaged files (stability)", damaged)):
        good, total, failures = part(arena, side)
        result[part.__name__] = [good, total]
        result["failures"] += failures
        say("%-28s %d of %d right" % (name, good, total))
    result["pages"] = heavy_pages(arena, side, monsters)
    if set(HEAVY) <= set(monsters):
        result["interactivity"] = big_documents(arena)
    path = os.path.join(WORK, "result.json")
    with open(path, "w") as f:
        json.dump(result, f, ensure_ascii=False, indent=1)
    for failure in result["failures"]:
        say("  WRONG: " + failure)
    say("\nEverything above is also in %s" % os.path.relpath(path, ROOT))


def features(arena, _side):
    import conformidad

    tests, seed = conformidad.importar_pruebas()
    arena.LADO = arena._generar().lado_de(seed)

    def one(name):
        pdf = os.path.join(conformidad.CONFORME, name + ".pdf")
        return name, conformidad.una(READER, name, tests[name][2], pdf, conformidad.LIMITE, seed)["clase"]

    with ThreadPoolExecutor(3) as pool:
        got = list(pool.map(one, tests))
    bad = ["feature %s: %s" % x for x in got if x[1] != "bien"]
    return len(got) - len(bad), len(got), bad


def everyday(arena, _side):
    import paginas_corrientes as pages

    with open(os.path.join(pages.CORPUS, "indice.json")) as f:
        index = json.load(f)
    arena.LADO = index["lado"]

    def one(i):
        return i, pages.dibujar(READER, i, index["paginas"][i], pages.CORPUS)[0]

    timed = [i for i, p in enumerate(index["paginas"]) if "limite" in p]
    with ThreadPoolExecutor(3) as pool:
        got = list(pool.map(one, [i for i in range(len(index["paginas"])) if i not in timed]))
    got += [one(i) for i in timed]  # these have a time limit of their own, so one at a time
    bad = ["everyday page %d: %s" % x for x in got if x[1] != "bien"]
    return len(got) - len(bad), len(got), bad


def damaged(arena, side):
    import estabilidad

    arena.LADO = side
    folder = os.path.join(estabilidad.HOSTIL, "fuzz")
    names = list(estabilidad.importar_casos())
    names += ["fuzz/" + f[:-4] for f in sorted(os.listdir(folder)) if f.endswith(".pdf")]

    def one(name):
        pdf = os.path.join(estabilidad.HOSTIL, name + ".pdf")
        return name, estabilidad.una(READER, name.replace("/", "_"), pdf, estabilidad.LIMITE, False)["estado"]

    with ThreadPoolExecutor(2) as pool:
        got = dict(pool.map(one, names))
    got.update(one(n) for n, state in got.items() if state != "aguanta")  # alone, so that no neighbour is to blame
    bad = ["damaged file %s: %s" % x for x in got.items() if x[1] != "aguanta"]
    return len(got) - len(bad), len(got), bad


def published(arena):
    """What the arena last published for its leader, on its own Mac and with its own seed."""
    with open(os.path.join(arena.DOCS, "datos.js")) as f:
        text = f.read()
    data = json.loads(text[text.index("{") : text.rindex("}") + 1])
    return {k[len("emipdf:") :]: v for k, v in data["resultados"].items() if k.startswith("emipdf:")}


def heavy_pages(arena, side, monsters):
    say("\nHeavy pages (90 s is the limit; up to about 36 s goes into a finer drawing on purpose):")
    say("%-23s %-6s %8s %9s   %s" % ("", "", "seconds", "distance", "emiPDF's distance, as published by the arena"))
    wanted = [s for s in arena.SESIONES if s[0] in monsters]
    log = os.path.join(WORK, "pages.log")
    arena.avisar_carga = lambda: None  # `measure` has said it once, in English
    leader, verdicts, rows = published(arena), arena.cargar_veredictos(), []
    for pdf, session, pages in wanted:
        options = argparse.Namespace(lectores=[READER], pdfs=[pdf], sesiones=[session], limite=arena.LIMITE)
        stdout = sys.stdout
        with open(log, "a") as sys.stdout:
            try:
                arena.medir(options)
            finally:
                sys.stdout = stdout
        arena.LADO, page = side, pages[0]
        record = arena.ultimos()[READER, pdf, session]
        image = arena.dibujo(record, page)
        distance = arena.diferencia(image, pdf, page, record["semilla"])
        sizes = None if distance is not None else arena.otras_medidas(image, pdf, page, record["semilla"])
        state, seconds, reason = arena.valor_paso(record, verdicts, "pagina", page, con_versiones=False)
        state, reason = arena.con_referencia(state, reason, pdf, distance, sizes)
        rows.append({"page": "%s:%s" % (pdf, session), "right": state == "ok", "seconds": seconds, "distance": distance,
                     "memory_mb": record["rss_mb"], "reason": reason})
        number = lambda v, digits: "-" if v is None else "%.*f" % (digits, v)
        say("%-23s %-6s %8s %9s   %-6s %s" % ("%s, %s" % (pdf, ENGLISH[session]), "right" if state == "ok" else "WRONG", number(seconds, 1),
            number(distance, 2), number(leader.get("%s:%s" % (pdf, session), {}).get("dif"), 2), reason or ""))
    good = sum(r["right"] for r in rows)
    scored = [r for r in rows if r["distance"] is not None]
    say("%-28s %d of %d right" % ("Heavy pages (performance)", good, len(rows)))
    if scored:
        mark = lambda distances: 100 * sum(max(0, 1 - d / 16) for d in distances) / len(scored)
        theirs = [leader.get(r["page"], {}) for r in scored]
        ours, theirs = mark(r["distance"] for r in scored if r["right"]), mark(t["dif"] for t in theirs if t.get("clase") == "ok")
        say("%-28s %.2f%% over the %d pages with a computed answer; emiPDF, as published: %.2f%%"
            % ("Fidelity", ours, len(scored), theirs))
    return rows


def big_documents(arena):
    """The quarter of interactivity that needs no judges: three moves in `pergamino` and one page of `abismo`."""
    import interactividad as it

    record = it.medir_lector(READER, it.LIMITE)
    wrong, took, marks = record.get("dibujo") or {}, it.latencias(record), {}
    for key, (_, best, worst) in it.SUBPRUEBAS.items():
        marks[key] = 0.0 if key in wrong else it.nota(took[key], best, worst)
    say("%-28s %.2f%%  (%s)" % ("Interactivity, big files", 100 * sum(marks.values()) / len(marks),
        ", ".join("%s %s ms" % (ENGLISH[k], took[k]) for k in marks)))
    return {"milliseconds": took, "marks": marks, "wrong": sorted(wrong)}


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--all", action="store_true", help="every heavy page, and the computed answers")
    ap.add_argument("--new-seed", action="store_true", help="a new set of test files")
    ap.add_argument("--seed", type=int, help="this set of test files")
    ap.add_argument("--inside", action="store_true", help=argparse.SUPPRESS)
    args = ap.parse_args()
    monsters = QUICK + (HEAVY if args.all else [])
    python = os.path.join(WORK, "venv", "bin", "python")
    if args.inside:
        return measure(args.seed, monsters)
    if sys.version_info < (3, 9):
        raise SystemExit("needs Python 3.9 or later; this is %s" % platform.python_version())
    for tool, hint in (("git", "xcode-select --install"), ("cargo", "https://rustup.rs")):
        if not shutil.which(tool):
            raise SystemExit("needs %s: %s" % (tool, hint))
    free, need = shutil.disk_usage(ROOT).free / 1e9, ALL_FREE_GB if args.all else QUICK_FREE_GB
    if free < need and not os.path.exists(os.path.join(WORK, "written.json")):
        raise SystemExit("needs %d GB free; there are %.1f" % (need, free))
    start = time.time()
    set_up(python)
    seed = pick_seed(args.seed, args.new_seed)
    write_files(python, seed, monsters, args.all)
    inside = [python, os.path.abspath(__file__), "--inside", "--seed", str(seed)] + (["--all"] if args.all else [])
    if shutil.which("caffeinate"):  # macOS: no sleep while it measures
        inside = ["caffeinate", "-i", *inside]
    code = subprocess.run(inside).returncode
    say("Took %.0f minutes." % ((time.time() - start) / 60))
    return code


if __name__ == "__main__":
    sys.exit(main())
