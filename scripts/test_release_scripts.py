#!/usr/bin/env python3
"""Tests of the release logic in scripts/release/ and of scripts/check_test_inventory.py.

    python3 scripts/test_release_scripts.py            # the script logic (no network, no cargo)
    python3 scripts/test_release_scripts.py --package  # also: a real package with wrong expectations

Each test runs the real script the Release workflow runs, in a throw-away git repository or on
real files, and checks both that the good case passes and that each bad case fails closed.
Nothing here touches the network, a remote, or this repository's tags.
"""
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
REL = ROOT / "scripts" / "release"
sys.path.insert(0, str(REL))
sys.path.insert(0, str(ROOT / "scripts"))
import check_ci  # noqa: E402
import check_pins  # noqa: E402
import check_test_inventory  # noqa: E402
import verify_lock  # noqa: E402

BASH = shutil.which("bash")


def git(cwd, *args):
    env = dict(os.environ, GIT_AUTHOR_NAME="t", GIT_AUTHOR_EMAIL="t@example.invalid", GIT_COMMITTER_NAME="t", GIT_COMMITTER_EMAIL="t@example.invalid")
    return subprocess.run(["git", "-c", "init.defaultBranch=main", "-c", "tag.gpgSign=false", "-c", "commit.gpgSign=false", *args], cwd=cwd, env=env, capture_output=True, text=True, check=True).stdout.strip()


class Repo:
    """A throw-away repository with a Cargo.toml like this workspace's."""

    def __init__(self, version="0.1.0"):
        self.dir = Path(tempfile.mkdtemp(prefix="mb-release-test-"))
        (self.dir / "Cargo.toml").write_text(
            '[workspace]\nmembers = []\n\n[workspace.package]\nversion = "%s"\nedition = "2021"\n\n[workspace.dependencies]\nserde = { version = "=1.0.230" }\n' % version
        )
        git(self.dir, "init", "-q")
        git(self.dir, "add", "-A")
        git(self.dir, "commit", "-q", "-m", "one")
        self.sha = git(self.dir, "rev-parse", "HEAD")

    def commit(self, text="x"):
        (self.dir / "file").write_text(text)
        git(self.dir, "add", "-A")
        git(self.dir, "commit", "-q", "-m", text)
        return git(self.dir, "rev-parse", "HEAD")

    def tag(self, name, annotated=False, at=None):
        args = ["tag"] + (["-a", "-m", name] if annotated else []) + [name] + ([at] if at else [])
        git(self.dir, *args)

    def resolve(self, **env):
        out = self.dir / "out.txt"
        if out.exists():
            out.unlink()
        full = dict(os.environ, GITHUB_OUTPUT=str(out))
        for k in ("EVENT_NAME", "INPUT_BUMP", "INPUT_DRY_RUN", "REF_NAME", "SHA"):
            full.pop(k, None)
        full.update(env)
        p = subprocess.run([BASH, str(REL / "resolve_version.sh")], cwd=self.dir, env=full, capture_output=True, text=True)
        values = dict(line.split("=", 1) for line in out.read_text().splitlines()) if out.exists() else {}
        return p.returncode, values, p.stderr

    def close(self):
        shutil.rmtree(self.dir, ignore_errors=True)


class ResolveVersion(unittest.TestCase):
    def setUp(self):
        self.repo = Repo()
        self.addCleanup(self.repo.close)

    def dispatch(self, bump="patch", dry="false", sha=None):
        return self.repo.resolve(EVENT_NAME="workflow_dispatch", INPUT_BUMP=bump, INPUT_DRY_RUN=dry, SHA=sha or self.repo.sha)

    def test_first_dispatch_bumps_the_cargo_version(self):
        code, v, err = self.dispatch()
        self.assertEqual(code, 0, err)
        self.assertEqual(v, {"tag": "v0.1.1", "version": "0.1.1", "ref": self.repo.sha, "sha": self.repo.sha, "prerelease": "false", "dry_run": "false"})
        self.assertEqual(self.dispatch("minor")[1]["version"], "0.2.0")
        self.assertEqual(self.dispatch("major")[1]["version"], "1.0.0")
        self.assertEqual(git(self.repo.dir, "tag", "-l"), "", "resolving creates no tag")

    def test_dispatch_bumps_from_the_highest_stable_tag(self):
        for t in ("v0.1.0", "v0.9.0", "v0.10.2", "v0.10.3-rc.1", "v1.0.0-beta.2", "vnext", "v2", "v0.10.2.1"):
            self.repo.tag(t)
        self.assertEqual(self.dispatch("patch")[1]["version"], "0.10.3", "0.10.2 is the highest stable tag (not 0.9.0, not a prerelease)")
        self.assertEqual(self.dispatch("minor")[1]["version"], "0.11.0")
        self.assertEqual(self.dispatch("major")[1]["version"], "1.0.0")

    def test_dry_run_is_reported_and_validated(self):
        code, v, _ = self.dispatch(dry="true")
        self.assertEqual((code, v["dry_run"]), (0, "true"))
        self.assertNotEqual(self.dispatch(dry="yes")[0], 0)

    def test_an_existing_target_tag_is_refused(self):
        # The target is always above the highest stable tag, so it can only already exist if a
        # tag appeared after the tags were listed (a concurrent release). Simulate exactly that:
        # the listing sees no tags, the existence check does.
        r = Repo("0.5.0")
        self.addCleanup(r.close)
        r.tag("v0.5.1")
        shim = r.dir / "shim"
        shim.mkdir()
        real = shutil.which("git")
        (shim / "git").write_text('#!/usr/bin/env bash\nif [ "$1" = "tag" ] && [ "$2" = "-l" ]; then exit 0; fi\nexec "%s" "$@"\n' % real)
        (shim / "git").chmod(0o755)
        code, v, err = r.resolve(EVENT_NAME="workflow_dispatch", INPUT_BUMP="patch", INPUT_DRY_RUN="false", SHA=r.sha, PATH=f"{shim}{os.pathsep}{os.environ['PATH']}")
        self.assertNotEqual(code, 0, "an existing target tag must stop the release")
        self.assertIn("tag v0.5.1 already exists", err)
        self.assertEqual(v, {}, "nothing is written to the outputs on failure")
        # Without the race the same repository simply moves on to the next version.
        code, v, err = r.resolve(EVENT_NAME="workflow_dispatch", INPUT_BUMP="patch", INPUT_DRY_RUN="false", SHA=r.sha)
        self.assertEqual((code, v.get("version")), (0, "0.5.2"), err)

    def test_bad_dispatch_inputs_are_refused(self):
        self.assertNotEqual(self.dispatch("huge")[0], 0)
        self.assertNotEqual(self.dispatch(sha="deadbeef")[0], 0, "a short hash")
        self.assertNotEqual(self.dispatch(sha="0" * 40)[0], 0, "a commit that is not in the checkout")
        self.assertNotEqual(self.repo.resolve(EVENT_NAME="schedule", SHA=self.repo.sha)[0], 0)
        self.assertNotEqual(self.repo.resolve(EVENT_NAME="pull_request", SHA=self.repo.sha)[0], 0)
        self.assertNotEqual(self.repo.resolve(SHA=self.repo.sha)[0], 0, "no event name")
        (self.repo.dir / "Cargo.toml").write_text("[workspace]\nmembers = []\n")
        self.assertNotEqual(self.dispatch()[0], 0, "no version to bump")

    def test_tag_push_uses_the_tag_and_validates_it(self):
        self.repo.tag("v0.1.0")
        code, v, err = self.repo.resolve(EVENT_NAME="push", REF_NAME="v0.1.0", SHA=self.repo.sha)
        self.assertEqual(code, 0, err)
        self.assertEqual(v, {"tag": "v0.1.0", "version": "0.1.0", "ref": "v0.1.0", "sha": self.repo.sha, "prerelease": "false", "dry_run": "false"})
        self.repo.tag("v1.2.3-rc.1")
        code, v, _ = self.repo.resolve(EVENT_NAME="push", REF_NAME="v1.2.3-rc.1", SHA=self.repo.sha)
        self.assertEqual((code, v["version"], v["prerelease"]), (0, "1.2.3-rc.1", "true"))
        # An annotated tag is resolved to its commit.
        self.repo.tag("v2.0.0", annotated=True)
        code, v, err = self.repo.resolve(EVENT_NAME="push", REF_NAME="v2.0.0", SHA=self.repo.sha)
        self.assertEqual((code, v.get("sha")), (0, self.repo.sha), err)

    def test_malformed_tags_are_refused(self):
        for bad in ("v1", "v1.2", "v1.2.3.4", "v01.2.3", "v1.2.3-", "v1.2.3+build", "v1.2.x", "1.2.3", "release-1.2.3", "v1.2.3 ", "v1.2.3-rc_1", "v"):
            try:
                self.repo.tag(bad)
            except subprocess.CalledProcessError:
                pass  # git itself refuses some of these names
            code, v, _ = self.repo.resolve(EVENT_NAME="push", REF_NAME=bad, SHA=self.repo.sha)
            self.assertNotEqual(code, 0, f"{bad!r} was accepted")
            self.assertEqual(v, {})

    def test_a_tag_that_points_elsewhere_or_does_not_exist_is_refused(self):
        self.repo.tag("v0.3.0")
        newer = self.repo.commit("two")
        code, _, err = self.repo.resolve(EVENT_NAME="push", REF_NAME="v0.3.0", SHA=newer)
        self.assertNotEqual(code, 0)
        self.assertIn("points at", err)
        self.assertNotEqual(self.repo.resolve(EVENT_NAME="push", REF_NAME="v0.4.0", SHA=newer)[0], 0, "a tag that is not there")


SHA_A = "a" * 40
SHA_B = "b" * 40


def run(sha, status="completed", conclusion="success", created="2026-12-11T10:00:00Z", ident=1, event="push"):
    return {"databaseId": ident, "headSha": sha, "status": status, "conclusion": conclusion, "createdAt": created, "event": event}


class CheckCi(unittest.TestCase):
    def test_a_green_run_for_the_exact_commit_passes(self):
        ok, msg = check_ci.decide([run(SHA_A)], SHA_A)
        self.assertTrue(ok, msg)

    def test_missing_runs_fail(self):
        self.assertFalse(check_ci.decide([], SHA_A)[0])
        self.assertFalse(check_ci.decide(None, SHA_A)[0])
        self.assertFalse(check_ci.decide({"headSha": SHA_A}, SHA_A)[0])

    def test_a_green_run_for_another_commit_is_stale(self):
        ok, msg = check_ci.decide([run(SHA_B), run(SHA_B, ident=2)], SHA_A)
        self.assertFalse(ok)
        self.assertIn("no CI run for", msg)

    def test_failed_cancelled_and_unfinished_runs_fail(self):
        cases = (
            ("completed", "failure"),
            ("completed", "cancelled"),
            ("completed", "skipped"),
            ("completed", None),
            ("in_progress", None),
            ("queued", None),
            ("completed", "timed_out"),
            # Inconsistent data must not pass either: a run that is not finished is not green,
            # whatever its conclusion field says.
            ("in_progress", "success"),
            ("queued", "success"),
            (None, "success"),
        )
        for status, conclusion in cases:
            self.assertFalse(check_ci.decide([run(SHA_A, status, conclusion)], SHA_A)[0], (status, conclusion))

    def test_only_a_run_on_a_push_counts(self):
        # A pull-request run is filed under the branch's head commit but tested the merge with
        # the base branch: not the tree a tag on that commit releases.
        for event in ("pull_request", "pull_request_target", "workflow_dispatch", "schedule", None):
            ok, msg = check_ci.decide([run(SHA_A, event=event)], SHA_A)
            self.assertFalse(ok, f"a green {event} run was accepted")
            self.assertIn("push", msg)
        # A green pull-request run does not rescue a failed push run, nor hide a green one.
        red_push = run(SHA_A, "completed", "failure", created="2026-12-11T10:00:00Z", ident=1)
        green_pr = run(SHA_A, created="2026-12-11T11:00:00Z", ident=2, event="pull_request")
        self.assertFalse(check_ci.decide([red_push, green_pr], SHA_A)[0])
        red_pr = run(SHA_A, "completed", "failure", created="2026-12-11T11:00:00Z", ident=2, event="pull_request")
        self.assertTrue(check_ci.decide([run(SHA_A), red_pr], SHA_A)[0])
        # A run list without the event field cannot be judged.
        bare = {k: v for k, v in run(SHA_A).items() if k != "event"}
        self.assertFalse(check_ci.decide([bare], SHA_A)[0])

    def test_the_newest_run_decides(self):
        old_green = run(SHA_A, created="2026-12-11T10:00:00Z", ident=1)
        new_red = run(SHA_A, "completed", "failure", created="2026-12-11T11:00:00Z", ident=2)
        new_running = run(SHA_A, "in_progress", None, created="2026-12-11T12:00:00Z", ident=3)
        self.assertFalse(check_ci.decide([old_green, new_red], SHA_A)[0], "a later failed re-run revokes an earlier pass")
        self.assertFalse(check_ci.decide([new_red, old_green], SHA_A)[0], "whatever order the list is in")
        self.assertFalse(check_ci.decide([old_green, new_running], SHA_A)[0], "a re-run in progress is not yet green")
        old_red = run(SHA_A, "completed", "failure", created="2026-12-11T09:00:00Z", ident=0)
        self.assertTrue(check_ci.decide([old_red, old_green, run(SHA_B, "completed", "failure", created="2026-12-11T13:00:00Z", ident=9)], SHA_A)[0])

    def test_command_line(self):
        def call(stdin, *args):
            return subprocess.run([sys.executable, str(REL / "check_ci.py"), *args], input=stdin, capture_output=True, text=True).returncode

        self.assertEqual(call(json.dumps([run(SHA_A)]), "--sha", SHA_A), 0)
        self.assertEqual(call(json.dumps([run(SHA_B)]), "--sha", SHA_A), 1)
        self.assertEqual(call("not json", "--sha", SHA_A), 1)
        self.assertEqual(call("", "--sha", SHA_A), 1)
        self.assertEqual(call(json.dumps([run(SHA_A)]), "--sha", "abc"), 2)
        self.assertEqual(call(json.dumps([run(SHA_A)])), 2)


CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"


def metadata(deps, extra_packages=()):
    """`cargo metadata` output of a one-member workspace with the given dependencies."""
    member = {"name": "mandelbrot-core", "version": "0.1.0", "id": "path+file:///ws/crates/core#0.1.0", "source": None, "dependencies": list(deps)}
    serde = {"name": "serde", "version": "1.0.230", "id": f"{CRATES_IO}#serde@1.0.230", "source": CRATES_IO, "dependencies": []}
    return {"packages": [member, serde, *extra_packages], "workspace_members": [member["id"]]}


def dep(name="serde", req="=1.0.230", source=CRATES_IO, **more):
    return {"name": name, "req": req, "source": source, "kind": None, **more}


class Pins(unittest.TestCase):
    def test_exact_crates_io_pins_and_workspace_paths_pass(self):
        ok = metadata([dep(), dep("mb-editor", "*", None, path="/ws/crates/editor"), dep("x11rb", "=0.14.0", kind="dev", target="cfg(unix)")])
        self.assertEqual(check_pins.check(ok), [])
        self.assertEqual(check_pins.check(metadata([dep(req="=1.0.0-rc.1")])), [], "an exact pre-release is exact")

    def test_every_loose_requirement_is_refused(self):
        for req in ("1.0.230", "^1.0.230", "~1.0", "*", ">=1", "=1.0", "=1", "1", "", "=1.0.230, <2", ">=1.0.230, =1.0.230"):
            problems = check_pins.check(metadata([dep(req=req)]))
            self.assertEqual(len(problems), 1, f"`{req}` was accepted")
            self.assertIn("not an exact pin", problems[0])

    def test_git_other_registries_and_outside_paths_are_refused(self):
        git = "git+https://github.com/example/serde?rev=abc#abc"
        self.assertTrue(check_pins.check(metadata([dep(source=git)])), "a Git dependency")
        self.assertTrue(check_pins.check(metadata([dep(source="registry+https://example.invalid/index")])), "another registry")
        transitive = {"name": "evil", "version": "1.0.0", "id": f"{git}#evil@1.0.0", "source": git, "dependencies": []}
        problems = check_pins.check(metadata([dep()], [transitive]))
        self.assertEqual(len(problems), 1, "a Git source anywhere in the resolved graph")
        outside = {"name": "local", "version": "1.0.0", "id": "path+file:///elsewhere#1.0.0", "source": None, "dependencies": []}
        self.assertTrue(check_pins.check(metadata([dep()], [outside])), "a path package that is not a workspace member")

    def test_input_that_is_not_metadata_is_an_error_not_a_pass(self):
        def call(stdin):
            return subprocess.run([sys.executable, str(ROOT / "scripts" / "check_pins.py")], input=stdin, capture_output=True, text=True).returncode

        self.assertEqual(call(json.dumps(metadata([dep()]))), 0)
        self.assertEqual(call(json.dumps(metadata([dep(req="1")]))), 1)
        self.assertEqual(call(""), 2)
        self.assertEqual(call("{}"), 2)
        self.assertEqual(call(json.dumps({"packages": [], "workspace_members": []})), 1, "an empty workspace proves nothing")

    def test_the_real_workspace_passes(self):
        # The check CI runs, on this repository (the step that used to match `resolver = "2"`).
        resolved = subprocess.run(["cargo", "metadata", "--format-version", "1", "--locked"], cwd=ROOT, capture_output=True, text=True)
        self.assertEqual(resolved.returncode, 0, resolved.stderr)
        self.assertEqual(check_pins.check(json.loads(resolved.stdout)), [])


LOCK = """# This file is automatically @generated by Cargo.
version = 4

[[package]]
name = "mandelbrot-core"
version = "0.1.0"
dependencies = [
 "serde",
 "serde_json",
]

[[package]]
name = "serde"
version = "1.0.230"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "aaaa"

[[package]]
name = "serde_json"
version = "1.0.157"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "bbbb"
dependencies = [
 "serde",
]

[[package]]
name = "xtask"
version = "0.1.0"
dependencies = [
 "mandelbrot-core",
]
"""


class VerifyLock(unittest.TestCase):
    def stamped(self, version="0.2.0"):
        return LOCK.replace('name = "mandelbrot-core"\nversion = "0.1.0"', f'name = "mandelbrot-core"\nversion = "{version}"').replace('name = "xtask"\nversion = "0.1.0"', f'name = "xtask"\nversion = "{version}"')

    def test_only_workspace_versions_changed(self):
        self.assertEqual(verify_lock.compare(LOCK, self.stamped(), "0.2.0"), [])
        self.assertEqual(verify_lock.compare(LOCK, LOCK, "0.1.0"), [], "stamping the version that is already there")

    def test_external_changes_are_refused(self):
        after = self.stamped()
        cases = {
            "version": after.replace('version = "1.0.230"', 'version = "1.0.231"'),
            "checksum": after.replace('checksum = "aaaa"', 'checksum = "cccc"'),
            "source": after.replace('name = "serde_json"\nversion = "1.0.157"\nsource = "registry+https://github.com/rust-lang/crates.io-index"', 'name = "serde_json"\nversion = "1.0.157"\nsource = "git+https://example.invalid/serde_json"'),
            "added": after + '\n[[package]]\nname = "sneaky"\nversion = "9.9.9"\nsource = "registry+https://github.com/rust-lang/crates.io-index"\nchecksum = "dddd"\n',
            "removed": after.replace('[[package]]\nname = "serde"\nversion = "1.0.230"\nsource = "registry+https://github.com/rust-lang/crates.io-index"\nchecksum = "aaaa"\n\n', ""),
            "external deps": after.replace('checksum = "bbbb"\ndependencies = [\n "serde",\n]', 'checksum = "bbbb"\ndependencies = [\n "serde",\n "sneaky",\n]'),
        }
        for name, text in cases.items():
            self.assertNotEqual(verify_lock.compare(LOCK, text, "0.2.0"), [], f"a changed external {name} was accepted")

    def test_workspace_changes_other_than_the_version_are_refused(self):
        after = self.stamped()
        self.assertNotEqual(verify_lock.compare(LOCK, after, "0.3.0"), [], "the lock says 0.2.0, the release is 0.3.0")
        self.assertNotEqual(verify_lock.compare(LOCK, after.replace('name = "xtask"\nversion = "0.2.0"', 'name = "xtask"\nversion = "0.1.0"'), "0.2.0"), [], "one crate was not stamped")
        self.assertNotEqual(verify_lock.compare(LOCK, after.replace(' "serde",\n "serde_json",\n]', ' "serde",\n]'), "0.2.0"), [], "a workspace crate lost a dependency")
        self.assertNotEqual(verify_lock.compare(LOCK, after.replace('name = "xtask"', 'name = "ytask"'), "0.2.0"), [], "a workspace crate was renamed")
        self.assertNotEqual(verify_lock.compare(LOCK, "version = 4\n", "0.2.0"), [], "an empty lockfile")

    def test_the_real_lockfile_parses_and_matches_itself(self):
        text = (ROOT / "Cargo.lock").read_text()
        packages = verify_lock.parse(text)
        own = sorted(p["name"] for p in packages if "source" not in p)
        self.assertEqual(own, ["mandelbrot-clap", "mandelbrot-core", "mandelbrot-editor", "mandelbrot-vst3", "xtask"])
        self.assertGreater(len(packages), 200)
        version = own and next(p["version"] for p in packages if p["name"] == "mandelbrot-core")
        self.assertEqual(verify_lock.compare(text, text, version), [])
        # No Git or path-registry sources anywhere in the graph.
        self.assertTrue(all(p.get("source", "registry+https://github.com/rust-lang/crates.io-index") == "registry+https://github.com/rust-lang/crates.io-index" for p in packages))

    def test_malformed_lockfiles_are_errors_not_passes(self):
        with tempfile.TemporaryDirectory() as d:
            a, b = Path(d) / "a.lock", Path(d) / "b.lock"
            a.write_text(LOCK)
            b.write_text(LOCK + "\n[[package]]\nname = \"broken\"\n")
            code = subprocess.run([sys.executable, str(REL / "verify_lock.py"), str(a), str(b), "0.1.0"], capture_output=True, text=True).returncode
            self.assertEqual(code, 1)
            code = subprocess.run([sys.executable, str(REL / "verify_lock.py"), str(a), str(Path(d) / "missing.lock"), "0.1.0"], capture_output=True, text=True).returncode
            self.assertEqual(code, 1)
            self.assertEqual(subprocess.run([sys.executable, str(REL / "verify_lock.py"), str(a), str(a), "0.1.0"], capture_output=True, text=True).returncode, 0)


class StampVersion(unittest.TestCase):
    """Runs the real stamp script in a copy of a tiny workspace with a stand-in `cargo`."""

    def workspace(self, cargo_script):
        d = Path(tempfile.mkdtemp(prefix="mb-stamp-test-"))
        self.addCleanup(shutil.rmtree, d, True)
        (d / "Cargo.toml").write_text('[workspace]\nmembers = ["a"]\n\n[workspace.package]\nversion = "0.1.0"\nedition = "2021"\n\n[workspace.dependencies]\nserde = "=1.0.230"\n')
        (d / "Cargo.lock").write_text(LOCK)
        cargo = d / "fake-cargo"
        cargo.write_text("#!/usr/bin/env bash\n" + cargo_script)
        cargo.chmod(0o755)
        return d, cargo

    def stamp(self, d, cargo, version):
        return subprocess.run([BASH, str(REL / "stamp_version.sh"), version], cwd=d, env=dict(os.environ, CARGO=str(cargo)), capture_output=True, text=True)

    def test_a_clean_stamp(self):
        # What `cargo update --workspace` does: rewrite the workspace crates' versions.
        d, cargo = self.workspace('v=$(sed -n \'/^\\[workspace.package\\]/,/^\\[/{s/^version = "\\(.*\\)"$/\\1/p}\' Cargo.toml | head -1)\npython3 - "$v" <<\'PY\'\nimport re,sys\ns=open("Cargo.lock").read()\nfor n in ("mandelbrot-core","xtask"):\n    s=s.replace(\'name = "%s"\\nversion = "0.1.0"\' % n, \'name = "%s"\\nversion = "%s"\' % (n, sys.argv[1]))\nopen("Cargo.lock","w").write(s)\nPY\n')
        p = self.stamp(d, cargo, "0.4.2")
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        self.assertIn('version = "0.4.2"', (d / "Cargo.toml").read_text())
        self.assertIn('serde = "=1.0.230"', (d / "Cargo.toml").read_text(), "only the workspace version line is touched")
        self.assertIn('name = "xtask"\nversion = "0.4.2"', (d / "Cargo.lock").read_text())

    def test_a_lockfile_that_drifts_stops_the_build(self):
        d, cargo = self.workspace('sed -i \'s/version = "1.0.230"/version = "1.0.231"/\' Cargo.lock\n')
        p = self.stamp(d, cargo, "0.4.2")
        self.assertNotEqual(p.returncode, 0, "an external dependency changed during the stamp")
        self.assertIn("Cargo.lock changed beyond", p.stdout + p.stderr)

    def test_a_lockfile_that_was_not_refreshed_stops_the_build(self):
        d, cargo = self.workspace("exit 0\n")
        p = self.stamp(d, cargo, "0.4.2")
        self.assertNotEqual(p.returncode, 0, "the workspace crates still say 0.1.0")

    def test_a_stamp_that_does_not_land_stops_the_build(self):
        d, cargo = self.workspace("exit 0\n")
        (d / "Cargo.toml").write_text('[workspace]\nmembers = ["a"]\n\n[package]\nversion = "0.1.0"\n')
        p = self.stamp(d, cargo, "0.4.2")
        self.assertNotEqual(p.returncode, 0)
        self.assertIn("version stamp failed", p.stdout + p.stderr)

    def test_bad_versions_are_refused_before_anything_is_touched(self):
        d, cargo = self.workspace("exit 0\n")
        before = (d / "Cargo.toml").read_text()
        for bad in ("", "1.2", "v1.2.3", "1.2.3; rm -rf x", "01.2.3", "1.2.3-"):
            p = self.stamp(d, cargo, bad) if bad else subprocess.run([BASH, str(REL / "stamp_version.sh")], cwd=d, capture_output=True, text=True)
            self.assertNotEqual(p.returncode, 0, repr(bad))
            self.assertEqual((d / "Cargo.toml").read_text(), before)


class Inventory(unittest.TestCase):
    def log(self, targets, failed=None, empty=None):
        lines = []
        for t in targets:
            if t.startswith("unit:"):
                source = "main" if t == "unit:xtask" else "lib"
                lines.append(f"     Running unittests src/{source}.rs (target/debug/deps/{t[5:]}-0123456789abcdef)")
            else:
                lines.append(f"     Running {t} (target/debug/deps/x)")
            if t == failed:
                lines.append("test result: FAILED. 3 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out")
            elif t == empty:
                lines.append("test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out")
            else:
                lines.append("test result: ok. 7 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out")
        return "\n".join(lines)

    def test_every_test_file_in_the_repository_is_expected(self):
        expected = check_test_inventory.expected_targets()
        for name in ("mb01_spectral_math", "mb06_realtime", "mb07_state", "mb08_editor", "mb09_clap_abi", "mb09_clap_gui", "mb10_vst3_abi", "mb10_vst3_gui"):
            self.assertIn(f"tests/{name}.rs", expected)
        self.assertNotIn("tests/mod.rs", expected, "tests/common/mod.rs is a module, not a target")

    def test_unit_tests_are_test_targets_too(self):
        units = check_test_inventory.expected_unit_targets()
        self.assertEqual(units, ["unit:mb_core", "unit:mb_editor", "unit:mandelbrot_vst3", "unit:xtask"], "members whose sources have tests")
        expected = check_test_inventory.expected_targets() + units
        self.assertEqual(check_test_inventory.check(self.log(expected), expected)[0], [])
        # `cargo test --workspace --exclude xtask`, or `-p mandelbrot-core`: the package tests are gone.
        without = [t for t in expected if t != "unit:xtask"]
        self.assertEqual(check_test_inventory.check(self.log(without), expected)[0], ["unit:xtask did not run"])
        self.assertEqual(check_test_inventory.check(self.log(expected, empty="unit:mb_core"), expected)[0], ["unit:mb_core ran no tests"])
        # The executable's name on Windows.
        windows = self.log(expected).replace("/", "\\").replace("0123456789abcdef)", "0123456789abcdef.exe)")
        self.assertEqual(check_test_inventory.check(windows, expected)[0], [])

    def test_a_coloured_log_is_read_like_a_plain_one(self):
        # CI sets CARGO_TERM_COLOR=always: cargo then styles its status words even in a file.
        expected = check_test_inventory.expected_targets() + check_test_inventory.expected_unit_targets()
        plain = self.log(expected)
        coloured = plain.replace("     Running", "\x1b[1m\x1b[92m     Running\x1b[0m").replace("test result: ok.", "test result: \x1b[32mok\x1b[0m.")
        self.assertNotEqual(coloured, plain)
        self.assertEqual(check_test_inventory.check(coloured, expected)[0], [])
        self.assertEqual(check_test_inventory.check(self.log(expected[:-1]).replace("     Running", "\x1b[1m\x1b[92m     Running\x1b[0m"), expected)[0], [f"{expected[-1]} did not run"])

    def test_a_complete_log_passes_and_gaps_fail(self):
        expected = check_test_inventory.expected_targets()
        self.assertEqual(check_test_inventory.check(self.log(expected), expected)[0], [])
        problems, _ = check_test_inventory.check(self.log(expected[:-1]), expected)
        self.assertEqual(problems, [f"{expected[-1]} did not run"], "a test target that was filtered out")
        problems, _ = check_test_inventory.check(self.log(expected, failed=expected[2]), expected)
        self.assertEqual(len(problems), 1)
        problems, _ = check_test_inventory.check(self.log(expected, empty=expected[3]), expected)
        self.assertEqual(problems, [f"{expected[3]} ran no tests"], "a target whose tests were all compiled out")
        self.assertNotEqual(check_test_inventory.check("", expected)[0], [])
        # Windows path separators in the log are understood.
        windows = self.log(expected).replace("Running tests/", "Running tests\\")
        self.assertEqual(check_test_inventory.check(windows, expected)[0], [])


class MutationRepair(unittest.TestCase):
    """A mutation run that was killed outright is repaired at the next start, without destroying newer work."""

    def setUp(self):
        import mutation_check

        self.m = mutation_check
        self.saved = (mutation_check.ROOT, mutation_check.BACKUP)
        self.tmp = tempfile.TemporaryDirectory()
        root = Path(self.tmp.name)
        mutation_check.ROOT, mutation_check.BACKUP = root, root / "target" / "mutation-backup"
        (root / "src").mkdir()
        self.file = root / "src" / "engine.rs"

    def tearDown(self):
        self.m.ROOT, self.m.BACKUP = self.saved
        self.tmp.cleanup()

    def kill_during(self, original, mutated):
        self.file.write_text(mutated)
        return self.m.save_backup(Path("src/engine.rs"), original, mutated)

    def test_a_file_left_mutated_is_restored(self):
        backup = self.kill_during("good", "broken")
        self.assertTrue(self.m.repair_interrupted_run())
        self.assertEqual(self.file.read_text(), "good")
        self.assertFalse(backup.exists())

    def test_a_file_changed_since_is_left_alone_and_the_run_stops(self):
        backup = self.kill_during("good", "broken")
        self.file.write_text("the user's newer work")
        self.assertFalse(self.m.repair_interrupted_run())
        self.assertEqual(self.file.read_text(), "the user's newer work")
        self.assertTrue(backup.exists(), "the backup stays for the user to compare")

    def test_a_file_already_repaired_only_loses_its_backup(self):
        backup = self.kill_during("good", "broken")
        self.file.write_text("good")
        self.assertTrue(self.m.repair_interrupted_run())
        self.assertEqual(self.file.read_text(), "good")
        self.assertFalse(backup.exists())

    def test_an_incomplete_or_unreadable_backup_restores_nothing(self):
        self.file.write_text("current")
        self.m.BACKUP.joinpath("src").mkdir(parents=True)
        self.m.BACKUP.joinpath("src", "engine.rs.json.partial").write_text('{"file": "src/engine.rs", "orig')
        self.m.BACKUP.joinpath("src", "other.rs.json").write_text("")
        self.assertFalse(self.m.repair_interrupted_run(), "an unreadable backup stops the run")
        self.assertEqual(self.file.read_text(), "current")
        self.assertFalse(self.m.BACKUP.joinpath("src", "engine.rs.json.partial").exists())


class Workflows(unittest.TestCase):
    """Static checks of the workflow files: what must never be weakened by an edit."""

    def setUp(self):
        self.ci = (ROOT / ".github" / "workflows" / "ci.yml").read_text()
        self.release = (ROOT / ".github" / "workflows" / "release.yml").read_text()

    def test_every_action_is_pinned_to_a_commit(self):
        import re

        for name, text in (("ci.yml", self.ci), ("release.yml", self.release)):
            uses = re.findall(r"uses:\s*(\S+)", text)
            self.assertTrue(uses, name)
            for u in uses:
                self.assertRegex(u, r"^[\w.-]+/[\w.-]+@[0-9a-f]{40}$", f"{name}: `{u}` is not pinned to a commit SHA")

    @staticmethod
    def jobs(text):
        """Splits a workflow into {job name: its text}."""
        import re

        body = text[text.index("\njobs:\n") + len("\njobs:\n"):]
        parts = re.split(r"(?m)^  ([A-Za-z0-9_-]+):\n", body)
        return dict(zip(parts[1::2], parts[2::2]))

    def test_permissions_are_read_only_except_for_publishing(self):
        import re

        self.assertIn("permissions:\n  contents: read", self.ci)
        self.assertIn("permissions:\n  contents: read", self.release)
        for name, text in (("ci.yml", self.ci), ("release.yml", self.release)):
            self.assertNotIn("write-all", text, name)
        # Every permission that is granted for writing, whatever its scope.
        written = lambda text: re.findall(r"(?m)^\s*([a-z-]+):\s*write\b", text)  # noqa: E731
        self.assertEqual(written(self.ci), [], "CI never writes")
        self.assertEqual(written(self.release), ["contents"], "exactly one job may write, and only contents")
        jobs = self.jobs(self.release)
        self.assertEqual(sorted(jobs), ["build", "publish", "version"])
        self.assertEqual(written(jobs["publish"]), ["contents"])
        self.assertIn("if: needs.version.outputs.dry_run != 'true'", jobs["publish"], "a dry run never reaches the publishing job")
        self.assertIn("needs: [version, build]", jobs["publish"])

    def test_release_uses_the_tested_scripts_and_never_persists_credentials(self):
        for script in ("resolve_version.sh", "check_ci.py", "stamp_version.sh", "archive.sh", "notes.sh"):
            self.assertIn(f"scripts/release/{script}", self.release, f"release.yml does not run {script}")
        checkouts = self.release.count("uses: actions/checkout@")
        self.assertEqual(checkouts, 3)
        self.assertEqual(self.release.count("persist-credentials: false"), checkouts, "every checkout of the release drops its credentials")
        self.assertNotIn("secrets.PAT", self.release)
        self.assertNotRegex(self.release, r"git push|git commit", "a release never commits or pushes from the workflow")
        self.assertIn("cancel-in-progress: false", self.release)
        self.assertIn("fail-fast: true", self.release)
        self.assertNotIn("schedule:", self.release)
        self.assertNotIn("branches:", self.release, "no publication on branch pushes")
        self.assertIn("--json databaseId,headSha,status,conclusion,createdAt,event", self.release, "check_ci.py needs the event of each run")

    def test_ci_runs_the_full_gate_on_both_systems_without_a_hard_coded_version(self):
        jobs = self.jobs(self.ci)
        self.assertEqual(sorted(jobs), ["audit", "linux", "windows"])
        self.assertIn("ubuntu-22.04", jobs["linux"])
        self.assertIn("windows-2022", jobs["windows"])
        # Each system runs every step of the gate itself: once in the file is not enough.
        for system in ("linux", "windows"):
            for needle in (
                "cargo fmt --all -- --check",
                "cargo clippy --workspace --all-targets --locked -- -D warnings",
                "cargo test --workspace --locked --no-fail-fast 2>&1 | tee test.log",
                "scripts/check_test_inventory.py test.log",
                "cargo build --workspace --release --locked",
                "cargo xtask package",
                'cargo xtask abi-smoke --package "dist/$PACKAGE" --expect-version "$VERSION"',
                "scripts/test_release_scripts.py --package",
                'MB_REQUIRE_DISPLAY: "1"',
            ):
                self.assertIn(needle, jobs[system], f"the {system} job lost `{needle}`")
        for needle in ("cargo deny check licenses sources", "cargo about generate about.hbs", "scripts/check_pins.py"):
            self.assertIn(needle, jobs["audit"], f"the audit job lost `{needle}`")
        # cargo-about installs its command only with the `cli` feature (without it, `cargo install`
        # succeeds and installs nothing: the first CI run failed on that), and each tool is run once
        # right after it is installed.
        installs = [line.strip() for line in jobs["audit"].splitlines() if line.strip().startswith("cargo install")]
        self.assertEqual(installs, ["cargo install --locked cargo-deny@0.20.2", "cargo install --locked --features cli cargo-about@0.9.2"])
        for check in ("cargo deny --version", "cargo about --version"):
            self.assertIn(check, jobs["audit"])
        self.assertIn("cancel-in-progress: true", self.ci)
        # No subset of the suite: a `cargo test` line is the whole workspace, or the build of it.
        whole = ("cargo test --workspace --locked --no-fail-fast 2>&1 | tee test.log", "cargo test --workspace --locked --no-run")
        for line in self.ci.splitlines():
            command = line.strip()
            if command.startswith("#") or "cargo test" not in command:
                continue
            command = command.removeprefix("run: ").removeprefix("xvfb-run -a ")
            self.assertIn(command, whole, f"ci.yml runs a subset of the tests: `{line.strip()}`")
        for text in (self.ci, self.release):
            self.assertNotIn("continue-on-error", text, "a step that may fail without failing the job")
            self.assertNotRegex(text, r"mandelbrot-0\.\d+\.\d+", "a package path with a hard-coded version")
        # The software OpenGL used for the Windows embedding tests is pinned by hash and never packaged.
        self.assertRegex(self.ci, r"\$sha = \"[0-9a-f]{64}\"")
        self.assertIn("Mesa archive checksum mismatch", self.ci)


class PackageExpectations(unittest.TestCase):
    """Needs a built package (`--package`): wrong expectations about a real package must fail."""

    @classmethod
    def setUpClass(cls):
        version = None
        for line in (ROOT / "Cargo.toml").read_text().splitlines():
            if line.startswith("version = "):
                version = line.split('"')[1]
                break
        platform = "windows" if os.name == "nt" else "linux"
        cls.version = version
        cls.package = ROOT / "dist" / f"mandelbrot-{version}-{platform}-x86_64"
        if not cls.package.is_dir():
            # Asked for with `--package`: a missing package is a failure, never a skip.
            raise AssertionError(f"{cls.package} does not exist (run `cargo xtask package` first)")

    def smoke(self, package, version):
        return subprocess.run(["cargo", "xtask", "abi-smoke", "--package", str(package), "--expect-version", version], cwd=ROOT, capture_output=True, text=True)

    def test_the_real_package_passes_and_wrong_expectations_fail(self):
        good = self.smoke(self.package, self.version)
        self.assertEqual(good.returncode, 0, good.stdout + good.stderr)
        self.assertIn("ABI smoke test passed", good.stdout)
        wrong = self.smoke(self.package, "9.9.9")
        self.assertNotEqual(wrong.returncode, 0, "a package of another version must not pass")

    def test_the_version_the_binaries_report_is_checked_not_only_the_folder_name(self):
        # Without `--package` there is no folder name to compare: only what each plugin says about itself.
        def files(version):
            command = ["cargo", "xtask", "abi-smoke", "--clap", str(self.package / "Mandelbrot.clap"), "--vst3", str(self.package / "Mandelbrot.vst3"), "--expect-version", version]
            return subprocess.run(command, cwd=ROOT, capture_output=True, text=True)

        good = files(self.version)
        self.assertEqual(good.returncode, 0, good.stdout + good.stderr)
        wrong = files("9.9.9")
        self.assertNotEqual(wrong.returncode, 0, "binaries of another version passed")
        self.assertIn("reports version", wrong.stdout + wrong.stderr)
        self.assertIn("expected 9.9.9", wrong.stdout + wrong.stderr)
        # Each format on its own, so neither check hides behind the other.
        for flag, name in (("--clap", "Mandelbrot.clap"), ("--vst3", "Mandelbrot.vst3")):
            one = subprocess.run(["cargo", "xtask", "abi-smoke", flag, str(self.package / name), "--expect-version", "9.9.9"], cwd=ROOT, capture_output=True, text=True)
            self.assertNotEqual(one.returncode, 0, f"{name} of another version passed")
            self.assertIn("reports version", one.stdout + one.stderr, name)

    def test_tampered_copies_fail(self):
        with tempfile.TemporaryDirectory() as d:
            for case in ("corrupt", "missing", "extra", "renamed"):
                copy = Path(d) / case / self.package.name
                shutil.copytree(self.package, copy)
                if case == "corrupt":
                    with open(copy / "Mandelbrot.clap", "ab") as f:
                        f.write(b"x")
                elif case == "missing":
                    (copy / "LICENSE").unlink()
                elif case == "extra":
                    (copy / "opengl32.dll").write_bytes(b"not part of the product")
                else:
                    renamed = copy.with_name("mandelbrot-0.0.0-linux-x86_64")
                    copy.rename(renamed)
                    copy = renamed
                p = self.smoke(copy, self.version)
                self.assertNotEqual(p.returncode, 0, f"a {case} package passed the smoke test")
                self.assertNotIn("ABI smoke test passed", p.stdout)


if __name__ == "__main__":
    with_package = "--package" in sys.argv
    argv = [a for a in sys.argv if a != "--package"]
    if not with_package:
        del PackageExpectations
    unittest.main(argv=argv, verbosity=1)
