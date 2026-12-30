#!/usr/bin/env python3
"""Builds the object model that pdfc-check carries, from the Arlington PDF Model.

The Arlington PDF Model (PDF Association, Apache-2.0) describes every PDF
object in one TSV file: its keys, their types, the version that introduced or
retired each, whether it is required, the values it may take and the objects
it may point to. This script joins those files into one,
crates/pdfc-check/src/model.tsv, and drops the column the checker does not
use (the note).

Usage:
  scripts/pdf20-model.py --import <arlington>/tsv/latest    rebuild model.tsv
  scripts/pdf20-model.py --stats                            count what the file holds

Format of model.tsv: a line `>Name` starts an object; every following line is
one key of it, with eleven tab-separated fields: Key, Type, SinceVersion,
DeprecatedIn, Required, IndirectReference, Inheritable, DefaultValue,
PossibleValues, SpecialCase, Link. Empty fields at the end of a line are left
out. Standard library only.
"""
import csv
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MODEL = ROOT / "crates" / "pdfc-check" / "src" / "model.tsv"
COLUMNS = ("Key", "Type", "SinceVersion", "DeprecatedIn", "Required", "IndirectReference",
           "Inheritable", "DefaultValue", "PossibleValues", "SpecialCase", "Link")
HEADER = ("# The object model of PDF, joined from the Arlington PDF Model\n"
          "# (https://github.com/pdf-association/arlington-pdf-model),\n"
          "# Copyright 2021-2026 PDF Association, Inc., Apache License 2.0.\n"
          "# Changed: one file instead of one per object; the Note column is\n"
          "# dropped. Rebuild with scripts/pdf20-model.py --import.\n")


def build(source: Path) -> str:
    files = sorted(source.glob("*.tsv"), key=lambda p: p.stem)
    if not files:
        sys.exit(f"no .tsv files in {source}")
    out = [HEADER]
    for path in files:
        out.append(f">{path.stem}\n")
        with path.open(newline="", encoding="utf-8") as handle:
            for row in csv.DictReader(handle, delimiter="\t", quoting=csv.QUOTE_NONE):
                fields = [(row.get(column) or "").strip() for column in COLUMNS]
                if any("\t" in field or "\n" in field for field in fields):
                    sys.exit(f"{path.name}: a field holds a tab or a line break")
                out.append("\t".join(fields).rstrip("\t") + "\n")
    return "".join(out)


def stats() -> None:
    objects = keys = 0
    for line in MODEL.read_text(encoding="utf-8").splitlines():
        if line.startswith(">"):
            objects += 1
        elif line and not line.startswith("#"):
            keys += 1
    print(f"{objects} objects, {keys} keys, {MODEL.stat().st_size} bytes")


def main() -> None:
    args = sys.argv[1:]
    if args[:1] == ["--import"] and len(args) == 2:
        MODEL.write_text(build(Path(args[1])), encoding="utf-8")
        stats()
    elif args == ["--stats"]:
        stats()
    else:
        sys.exit(__doc__)


if __name__ == "__main__":
    main()
