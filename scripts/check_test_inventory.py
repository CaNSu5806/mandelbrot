#!/usr/bin/env python3
"""Checks that a `cargo test` log ran every test target that exists in the repository.

    cargo test --workspace --locked --no-fail-fast 2>&1 | tee test.log
    python3 scripts/check_test_inventory.py test.log

CI runs this on both systems so that a test file cannot be left out by a name pattern, a
feature gate or a platform condition without the job failing. Every file directly under a
`tests/` directory of a workspace member is a test target; each must appear in the log as
`Running tests/<name>.rs` with a passing `test result:` and at least one test executed.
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


def ran_targets(log):
    """Maps each `Running tests/x.rs` line to (passed, failed) of the result that follows it."""
    ran = {}
    current = None
    for line in log.splitlines():
        m = re.search(r"Running (tests[/\\][A-Za-z0-9_]+\.rs)", line)
        if m:
            current = m.group(1).replace("\\", "/")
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
    expected = expected_targets()
    if not expected:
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
