#!/usr/bin/env python3
"""Checks that a `cargo test` log ran every test target that exists in the repository.

    cargo test --workspace --locked --no-fail-fast 2>&1 | tee test.log
    python3 scripts/check_test_inventory.py test.log

CI runs this on both systems so that a test target cannot be left out by a name pattern, a
package filter, a feature gate or a platform condition without the job failing. Every file
directly under a `tests/` directory of a workspace member is a test target; each must appear
in the log as `Running tests/<name>.rs` with a passing `test result:` and at least one test
executed. The same holds for the unit tests of every member whose sources contain a `#[test]`
(`Running unittests src/lib.rs (…/deps/<crate>-<hash>)`).
"""
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def expected_targets():
    targets = []
    for d in sorted(list((ROOT / "crates").glob("*/tests")) + [ROOT / "xtask" / "tests"]):
        for f in sorted(d.glob("*.rs")):
            targets.append(f"tests/{f.name}")
    return targets


def crate_name(member):
    """The name cargo gives the member's test executable: `[lib] name`, else the package name."""
    text = (member / "Cargo.toml").read_text()
    lib = re.search(r"^\[lib\][^\[]*?^name\s*=\s*\"([^\"]+)\"", text, re.M | re.S)
    package = re.search(r"^\[package\][^\[]*?^name\s*=\s*\"([^\"]+)\"", text, re.M | re.S)
    return (lib or package).group(1).replace("-", "_")


def expected_unit_targets():
    """`unit:<crate>` for every workspace member with a `#[test]` in its sources."""
    targets = []
    for member in sorted(list((ROOT / "crates").glob("*")) + [ROOT / "xtask"]):
        if (member / "Cargo.toml").is_file() and any("#[test]" in f.read_text() for f in (member / "src").rglob("*.rs")):
            targets.append(f"unit:{crate_name(member)}")
    return targets


# Terminal colour and style codes. CI sets CARGO_TERM_COLOR=always, and cargo then writes
# `ESC[1mESC[92m     RunningESC[0m tests/…` even into a file.
ANSI = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")


def ran_targets(log):
    """Maps each `Running tests/x.rs` (or `unit:<crate>`) to (ok, passed, failed) of the result that follows it."""
    ran = {}
    current = None
    for line in ANSI.sub("", log).splitlines():
        m = re.search(r"Running (tests[/\\][A-Za-z0-9_]+\.rs)", line)
        if m:
            current = m.group(1).replace("\\", "/")
            continue
        m = re.search(r"Running unittests src[/\\](?:lib|main)\.rs \(.*[/\\]([A-Za-z0-9_]+)-[0-9a-f]+(?:\.exe)?\)", line)
        if m:
            current = f"unit:{m.group(1)}"
            continue
        if re.search(r"Running (unittests|src)", line) or "Doc-tests" in line:
            current = None
            continue
        m = re.search(r"test result: (\w+)\. (\d+) passed; (\d+) failed", line)
        if m and current:
            ran[current] = (m.group(1) == "ok", int(m.group(2)), int(m.group(3)))
            current = None
    return ran


def check(log, expected):
    ran = ran_targets(log)
    problems = []
    for target in expected:
        if target not in ran:
            problems.append(f"{target} did not run")
        else:
            ok, passed, failed = ran[target]
            if not ok or failed:
                problems.append(f"{target} failed ({failed} failed)")
            elif passed == 0:
                problems.append(f"{target} ran no tests")
    return problems, ran


def main(argv):
    if len(argv) != 2:
        print("usage: check_test_inventory.py <cargo test log>", file=sys.stderr)
        return 2
    log = Path(argv[1]).read_text(encoding="utf-8", errors="replace")
    expected = expected_targets() + expected_unit_targets()
    if not expected_targets() or not expected_unit_targets():
        print("::error::no test targets found in the repository")
        return 1
    problems, ran = check(log, expected)
    if problems:
        print("::error::the test run did not cover every test target:")
        for p in problems:
            print(f"  {p}")
        return 1
    total = sum(v[1] for k, v in ran.items() if k in expected)
    print(f"all {len(expected)} test targets ran and passed ({total} tests in them)")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
