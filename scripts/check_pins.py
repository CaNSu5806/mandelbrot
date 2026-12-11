#!/usr/bin/env python3
"""Checks the dependency policy: crates.io only, every requirement an exact pin.

    cargo metadata --format-version 1 --locked | python3 scripts/check_pins.py

Reads what cargo itself resolved, not the text of the manifests, so the form a requirement is
written in (`"=1.2.3"`, `{ version = "=1.2.3", features = [...] }`, a `[target.…]` table, a
workspace dependency) makes no difference. For every package of this workspace, every
dependency must be either another package of the workspace (a path) or a crates.io crate whose
requirement is one exact version (`=x.y.z`). Every package of the resolved graph must come
from crates.io or from this workspace. Exit 0 if so, 1 with the list otherwise, 2 for input
that is not `cargo metadata` output.
"""
import json
import re
import sys

CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"
EXACT = re.compile(r"^=\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$")


def check(metadata):
    """Returns the list of violations (empty when the policy holds)."""
    packages = metadata["packages"]
    members = set(metadata["workspace_members"])
    problems = []
    seen_members = 0
    for package in packages:
        source = package.get("source")
        if package["id"] not in members:
            if source != CRATES_IO:
                problems.append(f"{package['name']} {package['version']} comes from {source or 'a local path outside the workspace'}, not crates.io")
            continue
        seen_members += 1
        if source is not None:
            problems.append(f"workspace member {package['name']} has a source ({source})")
        for dep in package["dependencies"]:
            where = f"{package['name']} -> {dep['name']}"
            if dep.get("path"):
                if dep.get("source") is not None:
                    problems.append(f"{where}: a path dependency with a source")
                continue
            if dep.get("source") != CRATES_IO:
                problems.append(f"{where}: source {dep.get('source')!r} is not crates.io")
            if not EXACT.match(dep.get("req", "")):
                problems.append(f"{where}: requirement {dep.get('req')!r} is not an exact pin (=x.y.z)")
    if seen_members == 0 or seen_members != len(members):
        problems.append("the metadata does not describe the workspace members")
    return problems


def main():
    try:
        metadata = json.load(sys.stdin)
        problems = check(metadata)
    except (ValueError, KeyError, TypeError) as error:
        print(f"check_pins: not `cargo metadata --format-version 1` output: {error!r}", file=sys.stderr)
        return 2
    for problem in problems:
        print(f"::error::{problem}")
    if problems:
        return 1
    count = sum(len(p["dependencies"]) for p in metadata["packages"] if p["id"] in set(metadata["workspace_members"]))
    print(f"dependency policy holds: {count} requirements of {len(metadata['workspace_members'])} workspace packages, {len(metadata['packages'])} packages resolved")
    return 0


if __name__ == "__main__":
    sys.exit(main())
