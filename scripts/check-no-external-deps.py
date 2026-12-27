#!/usr/bin/env python3
"""Fail if any library crate in the workspace depends on a crate outside it.

pdf-common's rule is that every shipping crate is written from scratch with
no third-party code. Only `pdfc-bench`, which exists to race our crates
against the libraries they replace, may pull in external crates.
"""
import json
from pathlib import Path
import subprocess
import sys

ALLOWED_EXTERNAL = {"pdfc-bench"}

metadata = json.loads(
    subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--no-deps", "--locked", "--offline"],
        check=True,
        capture_output=True,
        text=True,
    ).stdout
)
members = {
    package["name"]: Path(package["manifest_path"]).parent.resolve()
    for package in metadata["packages"]
}
failures = []
for package in metadata["packages"]:
    if package["name"] in ALLOWED_EXTERNAL:
        continue
    for dependency in package["dependencies"]:
        path = dependency.get("path")
        name = dependency["name"]
        if not path or name in ALLOWED_EXTERNAL or members.get(name) != Path(path).resolve():
            failures.append(f'{package["name"]} -> {dependency["name"]} ({dependency.get("kind") or "normal"})')

if failures:
    print("External dependencies are not allowed in pdf-common library crates:")
    for failure in failures:
        print(f"  {failure}")
    sys.exit(1)
print(f"OK: {len(members) - len(ALLOWED_EXTERNAL & members.keys())} library crates use only workspace crates.")
