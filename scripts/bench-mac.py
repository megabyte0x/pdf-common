#!/usr/bin/env python3
"""Runs the whole benchmark suite on a Mac with Apple silicon.

Usage:
  scripts/bench-mac.py --check      say what is there and what is missing;
                                    downloads, builds and changes nothing
  scripts/bench-mac.py              the whole run, about three hours
  scripts/bench-mac.py --only pptx,creation   some benches only

Start it again after an interruption and it goes on where it stopped: a bench
whose log is complete is not run again. Keep the Mac plugged in, its lid open
and otherwise idle. The script keeps it awake while it runs.

What it does:
  1. downloads two test fonts (33 MB) and PDFium (under 10 MB), and checks
     their SHA-256;
  2. builds the benches against the reference libraries that Homebrew has
     installed. Cargo downloads the crates that Cargo.lock names, and the
     build of skia-safe downloads Skia;
  3. runs every bench `--rounds` times (3 by default), one after the other;
  4. times our side against the code of `--base` (v0.2.0 by default) with
     scripts/bench-compare.py;
  5. writes target/bench-mac/results/, a few small text files without the
     name of your home folder.

It installs nothing. Races against a program that is not there are left out,
and `--check` names them. Everything it writes is in target/, apart from
Cargo's own cache and a Git worktree of the base, also in target/.

Python 3.9 or later, standard library only.
"""
import argparse
import hashlib
import io
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import time
import urllib.request
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
WORK = ROOT / "target" / "bench-mac"
CRATE = ROOT / "crates" / "pdfc-bench"
FREE_GB_MIN = 15
BENCH_SECONDS_MAX = 3600
ROUNDS_MAX = 9
DOWNLOAD_BYTES_MAX = 64 << 20
# Homebrew formulas the build links; without them there is nothing to race.
LINKED = ["zlib", "openssl@3", "freetype", "harfbuzz", "little-cms2", "jpeg-turbo", "qpdf", "pkgconf"]
FONTS = [
    ("truetype/dejavu/DejaVuSans.ttf", "dejavu-fonts-ttf-2.37/ttf/DejaVuSans.ttf",
     "https://github.com/dejavu-fonts/dejavu-fonts/releases/download/version_2_37/dejavu-fonts-ttf-2.37.zip",
     "7576310b219e04159d35ff61dd4a4ec4cdba4f35c00e002a136f00e96a908b0a"),
    ("opentype/inter/Inter-Regular.otf", "extras/otf/Inter-Regular.otf",
     "https://github.com/rsms/inter/releases/download/v4.0/Inter-4.0.zip",
     "ff970a5d4561a04f102a7cb781adbd6ac4e9b6c460914c7a101f15acb7f7d1a4"),
]


def say(text):
    print(time.strftime("%H:%M:%S ") + text, flush=True)


def ask(*cmd, env=None, cwd=None):
    """The output of a command, or None when it is missing or fails."""
    try:
        done = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
                              errors="replace", env=env, cwd=cwd, timeout=120)
    except (OSError, subprocess.TimeoutExpired):
        return None
    return done.stdout.strip() if done.returncode == 0 else None


def first_line(text):
    return text.splitlines()[0].strip() if text else None


def brew_prefix(formula):
    path = ask("brew", "--prefix", formula)
    return Path(path) if path and Path(path).is_dir() else None


def bench_names():
    return re.findall(r'^\[\[bench\]\]\nname = "([^"]+)"', (CRATE / "Cargo.toml").read_text(), re.M)


def python_of_the_benches():
    own = CRATE / ".venv" / "bin" / "python"
    return str(own) if own.is_file() else "python3"


def optional_programs():
    """(what, version or None, the races that need it)."""
    node_env = dict(os.environ, NODE_PATH=str(CRATE / "node_modules"))

    def node(package):
        return ask("node", "-e", "const p=process.argv[1];require.resolve(p);console.log('there')",
                   package, env=node_env)

    def module(name):
        return ask(python_of_the_benches(), "-c", f"import {name}; print('there')")

    brew = ask("brew", "--prefix") or "/opt/homebrew"
    model = Path(brew) / "share" / "tessdata" / "eng.traineddata"
    java = os.environ.get("PDFC_BENCH_JAVA_LIBS")
    return [
        ("tesseract", first_line(ask("tesseract", "--version")) if model.is_file() else None, "ocr"),
        ("gs (Ghostscript)", ask("gs", "--version"), "creation: compress/downsample, compress/at-dpi"),
        ("soffice (LibreOffice)", "there" if shutil.which("soffice") else None, "creation: office/*"),
        ("pdf-lib (npm)", node("pdf-lib"), "creation: build/text-20p; editing: stamp-text, n-up-4"),
        ("pptxgenjs (npm)", node("pptxgenjs"), "pptx"),
        ("pdfjs-dist (npm)", node("pdfjs-dist/package.json"), "reading: pdf.js, context only"),
        ("pypdfium2 (Python)", module("pypdfium2"), "reading: render/<font>/PDFium"),
        ("pymupdf (Python)", module("pymupdf"), "reading: PyMuPDF, context only"),
        ("pikepdf (Python)", module("pikepdf"), "accessibility: pikepdf, context only"),
        ("Java libraries", java if java and Path(java).is_dir() else None,
         "accessibility: PDFBox, veraPDF, iText (PDFC_BENCH_JAVA_LIBS)"),
    ]


def machine():
    power = ask("pmset", "-g", "batt") or ""
    settings = ask("pmset", "-g") or ""
    low = re.search(r"lowpowermode\s+(\d)", settings)
    cores = ask("sysctl", "-n", "hw.perflevel0.physicalcpu", "hw.perflevel1.physicalcpu") or ""
    return {
        "chip": ask("sysctl", "-n", "machdep.cpu.brand_string"),
        "cores": " + ".join(cores.split()),
        "memory_gb": round(int(ask("sysctl", "-n", "hw.memsize") or 0) / (1 << 30)),
        "macos": ask("sw_vers", "-productVersion"),
        "rust": first_line(ask("rustc", "--version")),
        "python": platform.python_version(),
        "plugged_in": "AC Power" in power,
        "low_power_mode": bool(low and low.group(1) == "1"),
        "free_gb": shutil.disk_usage(ROOT).free // 10 ** 9,
    }


def check():
    """Prints what is there; returns (machine, formulas, missing formulas)."""
    facts = machine()
    print("This Mac:")
    for key, value in facts.items():
        print(f"  {key}: {value}")
    versions = {f: ask("brew", "list", "--versions", f) for f in LINKED}
    print("Libraries the benches link (Homebrew):")
    for formula in LINKED:
        print(f"  {versions[formula] or formula + ': MISSING'}")
    missing = [f for f in LINKED if not versions[f]]
    print("Other programs to race against:")
    programs = optional_programs()
    for what, version, races in programs:
        print(f"  {what}: {version or 'missing'}   [{races}]")
    return facts, versions, missing, {w: v for w, v, _ in programs}


def download(url, sha256):
    say(f"downloading {url}")
    with urllib.request.urlopen(url, timeout=120) as reply:  # noqa: S310 (fixed https addresses)
        data = reply.read(DOWNLOAD_BYTES_MAX + 1)
    found = hashlib.sha256(data).hexdigest()
    if found != sha256:
        raise SystemExit(f"{url} has SHA-256 {found}, expected {sha256}; nothing was unpacked")
    return data


def fetch_fonts():
    fonts = WORK / "fonts"
    for path, member, url, sha256 in FONTS:
        target = fonts / path
        if not target.is_file():
            data = zipfile.ZipFile(io.BytesIO(download(url, sha256))).read(member)
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(data)
    return fonts


def fetch_pdfium():
    library = ROOT / "target" / "pdfium" / "lib" / "libpdfium.dylib"
    if not library.is_file():
        subprocess.run(["bash", "scripts/fetch-pdfium.sh"], cwd=ROOT, check=True)
    return library


def bench_env(fonts, pdfium):
    zlib, openssl = brew_prefix("zlib"), brew_prefix("openssl@3")
    pkg = [str(p / "lib" / "pkgconfig") for p in (zlib, openssl, brew_prefix("jpeg-turbo")) if p]
    if os.environ.get("PKG_CONFIG_PATH"):
        pkg.append(os.environ["PKG_CONFIG_PATH"])
    brew = ask("brew", "--prefix") or "/opt/homebrew"
    return dict(
        os.environ,
        PKG_CONFIG_PATH=":".join(pkg),
        OPENSSL_DIR=str(openssl),
        PDFC_PDFIUM_LIB=str(pdfium),
        PDFC_BENCH_FONT_DIR=str(fonts),
        PDFC_OCR_MODEL=str(Path(brew) / "share" / "tessdata" / "eng.traineddata"),
        # Race against the versions that are installed, and print them.
        PDFC_BENCH_REFS="installed",
        CARGO_TARGET_DIR=str(WORK / "build"),
    )


def build(env):
    """Builds the benches with the reference libraries: {name: executable}."""
    say("building the benches (this takes a while the first time)")
    (ROOT / "target").mkdir(exist_ok=True)
    done = subprocess.run(["cargo", "bench", "--locked", "-p", "pdfc-bench", "--features", "industry-refs",
                           "--no-run", "--message-format=json"], cwd=ROOT, env=env,
                          stdout=subprocess.PIPE, text=True, errors="replace")
    if done.returncode != 0:
        for line in done.stdout.splitlines():
            if line.startswith("{"):
                message = json.loads(line).get("message")
                if isinstance(message, dict) and message.get("level") == "error":
                    print(message.get("rendered"), file=sys.stderr)
        raise SystemExit("the build failed")
    executables = {}
    for line in done.stdout.splitlines():
        if line.startswith("{"):
            message = json.loads(line)
            if message.get("executable") and "bench" in message.get("target", {}).get("kind", []):
                executables[message["target"]["name"]] = message["executable"]
    return executables


def run_bench(executable, log, env):
    """Runs one bench into `log`. The log gets its final name only at the end."""
    part = log.with_suffix(".part")
    with part.open("w") as out:
        try:
            code = subprocess.run([executable, "--bench"], cwd=CRATE, env=env, stdout=out,
                                  stderr=subprocess.STDOUT, timeout=BENCH_SECONDS_MAX).returncode
        except subprocess.TimeoutExpired:
            code = "timeout"
    if code == 0:
        part.rename(log)
        return True
    part.replace(log.with_suffix(".failed"))
    tail = log.with_suffix(".failed").read_text(errors="replace").splitlines()[-8:]
    say(f"{log.stem} failed ({code}): " + " | ".join(tail))
    return False


def private(text):
    """`text` without the name of the home folder."""
    return text.replace(str(Path.home()), "~")


def write_results(run_dir, facts, versions, programs, commit, rounds, failed, compare):
    results = WORK / "results"
    shutil.rmtree(results, ignore_errors=True)
    results.mkdir(parents=True)
    dirs = [d for d in (run_dir / f"round{i + 1}" for i in range(rounds)) if any(d.glob("*.log"))]
    rows = subprocess.run([sys.executable, "scripts/parse-bench-logs.py", *map(str, dirs)], cwd=ROOT,
                          stdout=subprocess.PIPE, text=True, check=True).stdout
    (results / "mac-after.json").write_text(rows)
    linked = sorted({line for d in dirs for log in d.glob("*.log")
                     for line in log.read_text(errors="replace").splitlines() if line.startswith("ref libs")})
    (results / "machine.json").write_text(private(json.dumps(
        {"commit": commit, "rounds": len(dirs), "machine": facts, "homebrew": versions, "linked": linked,
         "programs": programs, "failed": sorted(failed), "finished": time.strftime("%Y-%m-%d %H:%M %z")},
        indent=1)) + "\n")
    skipped = sorted({line for d in dirs for log in d.glob("*.log")
                      for line in log.read_text(errors="replace").splitlines() if "skip" in line.lower()})
    (results / "skipped.txt").write_text(private("\n".join(skipped)) + "\n")
    for name in ("compare.md", "compare.json"):
        if (compare / name).is_file():
            (results / name).write_text(private((compare / name).read_text()))
    target = [r for r in json.loads(rows) if r["kind"] == "target"]
    won = sum(r["ratio"] >= 1.5 for r in target)
    faster = sum(r["ratio"] > 1 for r in target)
    say(f"{won} of {len(target)} races at 1.5x or better, {faster} faster than the reference")
    for row in sorted(target, key=lambda r: r["ratio"]):
        if row["ratio"] < 1.5:
            print(f"  {row['ratio']:6.2f}x  {row['ours']}  vs {row['ref']}")
    say(f"results are in {private(str(results))}")


def main():
    parser = argparse.ArgumentParser(description="Runs the benchmark suite on a Mac.")
    parser.add_argument("--check", action="store_true", help="only say what is there and what is missing")
    parser.add_argument("--only", default="", help="comma-separated benches (default: all)")
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--base", default="v0.2.0", help="older code to time our side against; '' for none")
    args = parser.parse_args()
    if platform.system() != "Darwin" or platform.machine() != "arm64":
        raise SystemExit("this script is for a Mac with Apple silicon; see docs/BENCHMARKS.md for others")
    if not 1 <= args.rounds <= ROUNDS_MAX:
        raise SystemExit(f"--rounds must be 1..{ROUNDS_MAX}")
    names = bench_names()
    wanted = [n for n in args.only.split(",") if n] or names
    unknown = [n for n in wanted if n not in names]
    if unknown:
        raise SystemExit(f"no such bench: {', '.join(unknown)}; there are {', '.join(names)}")

    facts, versions, missing, programs = check()
    problems = [f"Homebrew has no {f}" for f in missing]
    if facts["free_gb"] < FREE_GB_MIN:
        problems.append(f"only {facts['free_gb']} GB free, {FREE_GB_MIN} needed")
    if not facts["plugged_in"]:
        problems.append("the Mac runs on its battery")
    if facts["low_power_mode"]:
        problems.append("Low Power Mode is on")
    if problems:
        print("Can't start: " + "; ".join(problems))
        return 1
    if args.check:
        print("Ready to run.")
        return 0

    subprocess.Popen(["caffeinate", "-dimsu", "-w", str(os.getpid())])
    commit = ask("git", "rev-parse", "HEAD", cwd=ROOT)
    dirty = ask("git", "status", "--porcelain", "--untracked-files=no", cwd=ROOT)
    if not commit or dirty:
        raise SystemExit("the checkout has changes of its own; the numbers would not belong to a commit")
    run_dir = WORK / commit[:12]
    env = bench_env(fetch_fonts(), fetch_pdfium())
    executables = build(env)
    failed = set()
    for number in range(1, args.rounds + 1):
        folder = run_dir / f"round{number}"
        folder.mkdir(parents=True, exist_ok=True)
        for name in wanted:
            log = folder / f"{name}.log"
            if log.is_file() or name in failed:
                continue
            say(f"round {number} of {args.rounds}: {name} (load {os.getloadavg()[0]:.1f})")
            if not run_bench(executables[name], log, env):
                failed.add(name)
    compare = run_dir / "compare"
    compare.mkdir(exist_ok=True)
    if args.base and not (compare / "compare.json").is_file():
        say(f"timing our side against {args.base}, 5 rounds")
        # Its exit code says whether a race got slower, which is a result.
        plain = {k: v for k, v in env.items() if k != "CARGO_TARGET_DIR"}
        subprocess.run([sys.executable, "scripts/bench-compare.py", "--base", args.base, "--rounds", "5",
                        "--groups", ",".join(wanted), "--out", str(compare / "compare.md"),
                        "--json", str(compare / "compare.json")],
                       cwd=ROOT, env=plain, stdout=subprocess.DEVNULL)
    write_results(run_dir, facts, versions, programs, commit, args.rounds, failed, compare)
    return 0


if __name__ == "__main__":
    sys.exit(main())
