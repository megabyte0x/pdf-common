#!/usr/bin/env python3
"""Check what the Python package in bindings/python shares with the rest.

The package is a Cargo workspace of its own, so nothing in the root workspace
keeps the two in step. This fails when:

  - its version, or that of a crate in its lock file, is not the version in
    the root Cargo.toml;
  - it could reach crates.io, or has become part of the root workspace;
  - it depends on anything besides PyO3 and the crates of this repository;
  - the licences that go into the wheel are not those of what is in it.

With --tag, the tag (with or without a leading "v") must name the version as
well. With --write, the licences are written instead of compared.

Standard library only, like every script in this folder. Python 3.11 or later.
"""

from __future__ import annotations

import argparse
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PACKAGE = ROOT / "bindings" / "python"
# Third-party crates whose code ends up in the wheel, all three under the MIT
# licence or Apache 2.0; RUST-LIBRARIES.txt has their texts. What else is in
# the lock file only runs while the wheel is built.
IN_THE_WHEEL = {"pyo3", "pyo3-ffi", "libc", "once_cell", "portable-atomic"}
ONLY_AT_BUILD_TIME = {
    "heck",
    "proc-macro2",
    "pyo3-build-config",
    "pyo3-macros",
    "pyo3-macros-backend",
    "quote",
    "syn",
    "target-lexicon",
    "unicode-ident",
}
WRITTEN_BY_HAND = {"RUST-LIBRARIES.txt"}


def read_toml(path: Path) -> dict:
    return tomllib.loads(path.read_text(encoding="utf-8"))


def licences(crates: list[str]) -> dict[Path, bytes]:
    """The licence files of the package, and what belongs into each."""
    files = {PACKAGE / name: (ROOT / name).read_bytes() for name in ("LICENSE", "NOTICE")}
    for crate in crates:
        folder = ROOT / "crates" / crate
        for source in sorted([*folder.glob("THIRD-PARTY-NOTICES"), *folder.glob("*/**/LICENSE-*")]):
            files[PACKAGE / "licenses" / f"{crate}-{source.stem}.txt"] = source.read_bytes()
    return files


def main() -> int:
    parser = argparse.ArgumentParser(description=(__doc__ or "").partition("\n")[0])
    parser.add_argument("--tag", help="a release tag that must name the version")
    parser.add_argument("--write", action="store_true", help="write the licence files")
    options = parser.parse_args()

    problems: list[str] = []
    root = read_toml(ROOT / "Cargo.toml")["workspace"]
    manifest = read_toml(PACKAGE / "Cargo.toml")
    locked = read_toml(PACKAGE / "Cargo.lock")["package"]
    version = root["package"]["version"]

    package = manifest["package"]
    if package["version"] != version:
        problems.append(
            f"bindings/python/Cargo.toml has version {package['version']}, the crates have {version}"
        )
    if options.tag and options.tag.removeprefix("v") != version:
        problems.append(f"the tag {options.tag} does not name version {version}")
    if package.get("publish") is not False:
        problems.append("bindings/python/Cargo.toml must keep `publish = false`")
    if "workspace" not in manifest or any("bindings" in member for member in root["members"]):
        problems.append("bindings/python must stay a workspace of its own")

    for name, dependency in manifest["dependencies"].items():
        if name != "pyo3" and (
            not isinstance(dependency, dict) or dependency.get("path") != f"../../crates/{name}"
        ):
            problems.append(f"bindings/python depends on {name}, which is not a crate of this repository")
    own = [entry for entry in locked if entry["name"].startswith("pdfc-")]
    old = [entry["name"] for entry in own if "source" in entry or entry["version"] != version]
    if old:
        problems.append(
            f"bindings/python/Cargo.lock has {len(old)} crates, such as {old[0]}, that are not {version} "
            "from this repository: run `cargo update --workspace` in bindings/python"
        )
    for name in {entry["name"] for entry in locked if entry not in own} - IN_THE_WHEEL - ONLY_AT_BUILD_TIME:
        problems.append(
            f"bindings/python/Cargo.lock has a new third-party crate, {name}: see whether its code "
            "ends up in the wheel, then add it to this script and its licence to bindings/python/licenses"
        )

    expected = licences([entry["name"] for entry in own if entry["name"] != package["name"]])
    for path, text in expected.items():
        if options.write:
            path.write_bytes(text)
        elif not path.is_file() or path.read_bytes() != text:
            problems.append(f"{path.relative_to(ROOT)} is missing or old: run this script with --write")
    present = {path.name for path in (PACKAGE / "licenses").iterdir()}
    for name in sorted(present - {path.name for path in expected} - WRITTEN_BY_HAND):
        problems.append(f"bindings/python/licenses/{name} belongs to nothing in the wheel")
    for name in sorted(WRITTEN_BY_HAND - present):
        problems.append(f"bindings/python/licenses/{name} is missing")

    for problem in problems:
        print(f"error: {problem}", file=sys.stderr)
    if not problems:
        print(f"The Python package {version} is in step with the crates.")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
