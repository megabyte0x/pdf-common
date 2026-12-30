#!/usr/bin/env python3
"""Publish the workspace crates to crates.io, in an order that works.

The release workflow (.github/workflows/publish-crates.yml) runs this when a
GitHub release is published. It is safe to run again: a crate whose version is
already on crates.io is skipped, so a run that stopped half way carries on
where it stopped.

Modes (exactly one):

  --check     Offline and fast. Every crate that would be published has the
              fields crates.io requires, depends only on crates that are
              published too, at the version in this workspace, and the
              dependencies form no cycle. CI runs this on every pull request.
  --plan      --check, then ask the crates.io index what is already there and
              print what a release would upload. Uploads nothing.
  --dry-run   --check, then package and build every crate the way a publish
              would (`cargo package`). Uploads nothing.
  --publish   --check, then upload every crate version that is not on
              crates.io yet. Needs CARGO_REGISTRY_TOKEN. Publishing is
              permanent: a version can be yanked but never removed or reused.

With --tag, the tag (with or without a leading "v") must equal the version of
the crates, so a release named for one version cannot publish another.

Standard library only, like every script in this folder.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import time
import urllib.error
import urllib.request
from typing import NoReturn

INDEX_URL = "https://index.crates.io"
INDEX_TIMEOUT_SECONDS = 30
INDEX_FETCH_ATTEMPTS_MAX = 4
USER_AGENT = "pdf-common-publish-script (https://github.com/megabyte0x/pdf-common)"

# crates.io lets a burst of uploads through, then asks for a pause, a longer
# one for a crate it has never seen (about ten minutes at 0.1.0) than for a
# new version of one it knows. On a pause the script waits this long and
# tries again; a wait that was too short only costs another round.
WAIT_NEW_CRATE_SECONDS = 610
WAIT_NEW_VERSION_SECONDS = 65
# After an upload the index can lag for a moment; wait before asking again.
WAIT_INDEX_SECONDS = 20
# One round is one `cargo publish` call. A round that uploads nothing and was
# not rate limited is a failure; these bound the rounds that make progress or
# wait, so the loop always ends.
PUBLISH_ROUNDS_MAX = 60
STALLED_ROUNDS_MAX = 2

REQUIRED_FIELDS = ("description", "repository")
RATE_LIMIT_PATTERN = re.compile(r"\b429\b|too many requests|try again after", re.IGNORECASE)
NEW_CRATE_LIMIT_PATTERN = re.compile(r"too many new crates", re.IGNORECASE)


def fail(message: str) -> NoReturn:
    print(f"error: {message}", file=sys.stderr)
    sys.exit(1)


def workspace_packages() -> list[dict]:
    """Every workspace member, as `cargo metadata` describes it."""
    result = subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--no-deps", "--locked"],
        check=False,
        capture_output=True,
        text=True,
    )
    if result.returncode != 0:
        fail(f"cargo metadata failed:\n{result.stderr.strip()}")
    packages = json.loads(result.stdout)["packages"]
    assert packages, "a workspace has at least one member"
    return packages


def is_publishable(package: dict) -> bool:
    """`publish = false` shows up as an empty list of registries."""
    return package["publish"] is None or len(package["publish"]) > 0


def published_dependencies(package: dict, by_name: dict[str, dict]) -> list[dict]:
    """Workspace dependencies that stay in the packaged manifest.

    A dev-dependency given by path alone is dropped when cargo packages the
    crate, so it does not need to be on crates.io and is left out here.
    """
    kept = []
    for dependency in package["dependencies"]:
        if dependency.get("path") is None or dependency["name"] not in by_name:
            continue
        if dependency["kind"] == "dev" and dependency["req"] == "*":
            continue
        kept.append(dependency)
    return kept


def check(packages: list[dict]) -> list[dict]:
    """Return the publishable crates in dependency order, or exit on a fault."""
    by_name = {package["name"]: package for package in packages}
    publishable = [package for package in packages if is_publishable(package)]
    if not publishable:
        fail("no crate in this workspace is publishable")
    faults = []

    versions = {package["version"] for package in publishable}
    if len(versions) != 1:
        faults.append(f"publishable crates carry more than one version: {sorted(versions)}")

    for package in publishable:
        name = package["name"]
        for field in REQUIRED_FIELDS:
            if not package.get(field):
                faults.append(f"{name}: `{field}` is missing, and crates.io requires it")
        if not package.get("license") and not package.get("license_file"):
            faults.append(f"{name}: `license` is missing, and crates.io requires it")
        for dependency in published_dependencies(package, by_name):
            target = by_name[dependency["name"]]
            kind = dependency["kind"] or "normal"
            if not is_publishable(target):
                faults.append(
                    f"{name}: {kind} dependency {target['name']} has `publish = false`, "
                    "so the packaged crate could not be built"
                )
            if dependency["req"] == "*":
                faults.append(
                    f"{name}: {kind} dependency {target['name']} has a path but no version, "
                    "and crates.io refuses that"
                )
            elif dependency["req"].lstrip("^=") != target["version"]:
                faults.append(
                    f"{name}: asks for {target['name']} {dependency['req']}, "
                    f"but the workspace has {target['version']}"
                )

    ordered = dependency_order(publishable, by_name, faults)
    if faults:
        for fault in faults:
            print(f"error: {fault}", file=sys.stderr)
        sys.exit(1)
    return ordered


def dependency_order(
    publishable: list[dict], by_name: dict[str, dict], faults: list[str]
) -> list[dict]:
    """Order the crates so each one comes after the crates it depends on."""
    names = {package["name"] for package in publishable}
    waiting = {
        package["name"]: {
            dependency["name"]
            for dependency in published_dependencies(package, by_name)
            if dependency["name"] in names
        }
        for package in publishable
    }
    ordered: list[dict] = []
    # Each pass places at least one crate or stops, so this ends.
    while waiting:
        ready = sorted(name for name, needs in waiting.items() if not needs)
        if not ready:
            faults.append(
                "these crates depend on each other in a circle, so none can be published "
                f"first: {sorted(waiting)}"
            )
            break
        for name in ready:
            ordered.append(by_name[name])
            del waiting[name]
        for needs in waiting.values():
            needs.difference_update(ready)
    return ordered


def index_path(name: str) -> str:
    """Where the sparse index keeps a crate (see the Cargo book, 'Index files')."""
    lowered = name.lower()
    if len(lowered) == 1:
        return f"1/{lowered}"
    if len(lowered) == 2:
        return f"2/{lowered}"
    if len(lowered) == 3:
        return f"3/{lowered[0]}/{lowered}"
    return f"{lowered[0:2]}/{lowered[2:4]}/{lowered}"


def versions_on_crates_io(name: str) -> set[str] | None:
    """Versions of a crate on crates.io; None when the crate was never published."""
    request = urllib.request.Request(
        f"{INDEX_URL}/{index_path(name)}", headers={"User-Agent": USER_AGENT}
    )
    last_error = ""
    for attempt in range(1, INDEX_FETCH_ATTEMPTS_MAX + 1):
        try:
            with urllib.request.urlopen(request, timeout=INDEX_TIMEOUT_SECONDS) as response:
                lines = response.read().decode("utf-8").splitlines()
            return {json.loads(line)["vers"] for line in lines if line.strip()}
        except urllib.error.HTTPError as error:
            if error.code in (404, 410, 451):
                return None
            last_error = f"HTTP {error.code}"
        except (urllib.error.URLError, TimeoutError, json.JSONDecodeError) as error:
            last_error = str(error)
        time.sleep(attempt * 2)
    # Guessing here could upload a version twice or skip one, so stop instead.
    fail(f"could not read the crates.io index for {name}: {last_error}")


def split_by_state(ordered: list[dict]) -> tuple[list[dict], list[dict], list[dict]]:
    """Sort crates into: never published, new version to publish, already up."""
    new_crates, new_versions, already_up = [], [], []
    for package in ordered:
        versions = versions_on_crates_io(package["name"])
        if versions is None:
            new_crates.append(package)
        elif package["version"] in versions:
            already_up.append(package)
        else:
            new_versions.append(package)
    return new_crates, new_versions, already_up


def print_plan(ordered: list[dict]) -> list[dict]:
    """Print what a publish would do and return the crates still to upload."""
    new_crates, new_versions, already_up = split_by_state(ordered)
    version = ordered[0]["version"]
    print(f"Version {version}, {len(ordered)} publishable crates.")
    print(f"  already on crates.io: {len(already_up)}")
    print(f"  new version of a published crate: {len(new_versions)}")
    print(f"  never published before: {len(new_crates)}")
    for package in new_crates:
        print(f"    new crate: {package['name']}")
    pending_names = {package["name"] for package in new_crates + new_versions}
    pending = [package for package in ordered if package["name"] in pending_names]
    if pending:
        print("Upload order: " + " ".join(package["name"] for package in pending))
    return pending


def package_arguments(packages: list[dict]) -> list[str]:
    arguments = []
    for package in packages:
        arguments += ["-p", package["name"]]
    return arguments


def check_tag(tag: str, ordered: list[dict]) -> None:
    version = ordered[0]["version"]
    if tag.removeprefix("v") != version:
        fail(
            f"the release is tagged {tag!r} but the crates are at version {version}. "
            "Nothing was published. Tag a commit whose Cargo.toml has the version "
            "the tag names."
        )


def dry_run(ordered: list[dict]) -> None:
    command = ["cargo", "package", "--locked"] + package_arguments(ordered)
    print("+ " + " ".join(command), flush=True)
    result = subprocess.run(command, check=False)
    if result.returncode != 0:
        fail("packaging failed, so a publish would fail the same way")
    print(f"All {len(ordered)} crates package and build. Nothing was uploaded.")


def run_cargo_publish(pending: list[dict]) -> tuple[int, str]:
    """Run one `cargo publish`, show its output as it comes, and keep a copy."""
    command = ["cargo", "publish", "--locked"] + package_arguments(pending)
    print("+ " + " ".join(command), flush=True)
    process = subprocess.Popen(
        command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True
    )
    assert process.stdout is not None
    captured = []
    for line in process.stdout:
        sys.stdout.write(line)
        sys.stdout.flush()
        captured.append(line)
    return process.wait(), "".join(captured)


def publish(ordered: list[dict]) -> None:
    stalled_rounds = 0
    for _ in range(PUBLISH_ROUNDS_MAX):
        pending = print_plan(ordered)
        if not pending:
            print(f"All {len(ordered)} crates are on crates.io at {ordered[0]['version']}.")
            return
        if not os.environ.get("CARGO_REGISTRY_TOKEN"):
            fail(
                "CARGO_REGISTRY_TOKEN is not set. Add a crates.io API token as the "
                "repository secret CARGO_REGISTRY_TOKEN (see docs/RELEASING.md)."
            )
        status, output = run_cargo_publish(pending)
        if status == 0:
            time.sleep(WAIT_INDEX_SECONDS)
            continue
        if RATE_LIMIT_PATTERN.search(output):
            wait = (
                WAIT_NEW_CRATE_SECONDS
                if NEW_CRATE_LIMIT_PATTERN.search(output)
                else WAIT_NEW_VERSION_SECONDS
            )
            print(f"crates.io asked for a pause. Carrying on in {wait} seconds.", flush=True)
            time.sleep(wait)
            continue
        # Not a rate limit. If this round still uploaded something (an upload
        # can succeed and then time out waiting for the index), carry on with
        # the rest; if it uploaded nothing, the error is real.
        time.sleep(WAIT_INDEX_SECONDS)
        still_pending = split_by_state(pending)
        left = len(still_pending[0]) + len(still_pending[1])
        if left < len(pending):
            stalled_rounds = 0
            continue
        stalled_rounds += 1
        if stalled_rounds >= STALLED_ROUNDS_MAX:
            fail(
                "cargo publish failed and uploaded nothing (see above). Fix the cause "
                "and run this again: it skips what is already on crates.io."
            )
    fail("gave up after too many rounds. Run this again: it skips what is already up.")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split("\n", maxsplit=1)[0])
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--check", action="store_true", help="offline checks only")
    mode.add_argument("--plan", action="store_true", help="show what would be uploaded")
    mode.add_argument("--dry-run", action="store_true", help="package and build, upload nothing")
    mode.add_argument("--publish", action="store_true", help="upload to crates.io")
    parser.add_argument("--tag", help="release tag that must match the crate version")
    arguments = parser.parse_args()

    ordered = check(workspace_packages())
    if arguments.tag:
        check_tag(arguments.tag, ordered)

    if arguments.check:
        print(
            f"{len(ordered)} crates are fit to publish at {ordered[0]['version']}: "
            + " ".join(package["name"] for package in ordered)
        )
    elif arguments.plan:
        print_plan(ordered)
    elif arguments.dry_run:
        dry_run(ordered)
    else:
        publish(ordered)


if __name__ == "__main__":
    main()
