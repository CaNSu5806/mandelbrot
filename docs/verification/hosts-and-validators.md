# ABI tests, embedding, packages, validators and hosts (MB-09, MB-10, MB-13, MB-14)

What was run, where, and with which build. The distinctions matter and are kept throughout:

* **Linux** means the development machine: WSL2 (Ubuntu 22.04) on Windows 11, i7-12650H, X11 through WSLg,
  **software OpenGL** (`LIBGL_ALWAYS_SOFTWARE=1`; WSL's D3D12 driver crashes intermittently, see `AGENTS.md`). Not a
  bare-metal Ubuntu, not a GPU driver, no sound card.
* **Windows (gnu build)** means test executables cross-built for `x86_64-pc-windows-gnu` and run on that machine's
  Windows 11 through WSL interop, with its real GPU driver. **It is not the MSVC build** that CI makes and a release
  ships.
* **Windows (MSVC)** and **Ubuntu on GitHub's runners** exist only in the CI workflow. Its first run (pull request
  #1) passed the Ubuntu job; the Windows job has not completed a run yet (see "Workflows").

## Automated ABI tests (run with every `cargo test`)

Both adapters are tested through their real exported entry points, loaded from the built library with `dlopen` /
`LoadLibrary`, and again statically linked into the test so that a counting allocator can see the audio callback
(a dynamically loaded library has its own allocator; the dlopen tests alone would observe nothing).

| Target | Tests | What they do |
|---|---:|---|
| `mb09_clap_abi` | 15 | `clap_entry`, factory, descriptor and IDs; no audio input, stereo output; note port dialects (CLAP and MIDI); notes by event and by MIDI; parameters, automation at sample offsets, text; state save, load and rejection; `NOTE_END`; lifecycle, reset, tail, process status; audio bit-identical to the engine for any block size; no allocation or deallocation in `process` under worst-case load; independent instances |
| `mb07_clap_editor_path` | 12 | editor gestures to the engine and the host exactly once; edits against restores (generations); a restore no block took, at deactivation; a host output queue that is full for a while, and one that keeps refusing; a full backlog; a real second thread editing while restores and blocks run |
| `mb09_clap_gui` | 1 | the editor embedded in a real parent window (X11 / Win32): create, size limits, attach, resize, three open/close rounds, destroy with the editor open |
| `mb10_vst3_abi` | 15 | `GetPluginFactory`, both class IDs; event input and stereo output only; rejected layouts and 64-bit samples; note events; `IMidiMapping` (bend, CC64, CC120, CC121, CC123 on 16 channels); normalized parameters at sample offsets; the tie order between queues and events; component and controller state; silence flags, tail, latency; lifecycle and sample-rate changes; overflow; audio bit-identical to the engine; no allocation in `process` |
| `mb10_vst3_gui` | 1 | `IPlugView` in a real parent window with a host `IRunLoop`: attach, resize, three rounds; on Linux a control is held with **real pointer input** while the view is removed: the gesture ends, on the host's UI thread |

| Run | Result | Log |
|---|---|---|
| Linux, whole workspace | **193 passed, 0 failed** in 17 test targets (13 test files, 4 crates' unit tests); `MB_REQUIRE_DISPLAY=1` | [logs/cargo-test-linux.txt](logs/cargo-test-linux.txt), [logs/gates-linux.txt](logs/gates-linux.txt) |
| Windows (gnu build), whole workspace | **193 passed, 0 failed** in 18 executables, inventory complete, both Win32 embedding tests included, `MB_REQUIRE_DISPLAY=1` | [logs/cargo-test-windows-gnu.txt](logs/cargo-test-windows-gnu.txt) |
| Windows (MSVC) | NOT RUN | `cargo test --workspace --locked --no-fail-fast` in the CI workflow's Windows job |
| Ubuntu 22.04 under Xvfb (GitHub runner) | NOT RUN | the CI workflow's Linux job |

```bash
MB_REQUIRE_DISPLAY=1 LIBGL_ALWAYS_SOFTWARE=1 cargo test --workspace --locked --no-fail-fast
```

```bash
scripts/windows_gnu_tests.sh
```

Two tests are platform-specific: one about a dangling symbolic link runs on Unix only, one about a link to a folder
(a junction where symbolic links are not permitted) on Windows only. The Windows runner ends with the same check
CI makes, that every test target ran and ran tests (`scripts/check_test_inventory.py`).

## Packages

| Step | Linux | Windows (gnu build, run on Windows) |
|---|---|---|
| `cargo xtask package` | `dist/mandelbrot-0.1.0-linux-x86_64`: `Mandelbrot.clap`, `Mandelbrot.vst3/Contents/x86_64-linux/Mandelbrot.so`, `LICENSE`, `THIRD-PARTY-NOTICES.md`, `INSTALL.txt`, `SHA256SUMS` | `dist/mandelbrot-0.1.0-windows-x86_64`: the same with `Mandelbrot.vst3/Contents/x86_64-win/Mandelbrot.vst3` |
| `sha256sum -c SHA256SUMS` | all OK | checked by `abi-smoke` |
| `cargo xtask abi-smoke --package … --expect-version 0.1.0` | **passed**: exact payload, checksums, both binaries loaded through their entry points, version 0.1.0, instrument shape, a performance with notes, automation, pedal and bend **bit-identical to the engine**, state canonical, a truncated state rejected | **passed**, by `xtask.exe` running on Windows ([log](logs/package-abi-smoke-windows-gnu.txt)) |
| Wrong expectations fail | `python3 scripts/test_release_scripts.py --package`: 45 tests OK. A wrong version (by folder name and by what each binary reports), a corrupted file, a missing file, an extra file and a renamed folder all fail | not run on Windows |
| Install from the package into an empty per-user folder and scan | done by the host journey ([rawdawg.md](rawdawg.md)) | NOT RUN |
| Release archive: stamp a version, package, archive, unpack, verify, load, play | **passed** as a local replay in a clean clone ([log](logs/release-dry-run-local.txt)): 0.1.1 stamped, `mandelbrot-0.1.1-linux-x86_64.tar.gz` built and smoke-tested from the unpacked archive, no tag created. **Not the workflow**: see below | NOT RUN (the `.zip` is made by the workflow's Windows job) |

Logs: [logs/gates-linux.txt](logs/gates-linux.txt), [logs/abi-smoke-linux.txt](logs/abi-smoke-linux.txt).

The clean clone also shows that a fresh checkout builds with `--locked` on Linux. On Windows that is not shown.

## Workflows

| Workflow | Status |
|---|---|
| `.github/workflows/ci.yml` (Ubuntu 22.04 and Windows 2022: format, clippy, all tests, inventory of the tests that ran, release build, package, ABI smoke, release-script tests, benchmark; licence audit, notices freshness, dependency pins) | **Never run.** Its logic is covered statically and with negative cases by `scripts/test_release_scripts.py` (42 tests, 45 with a package). Each of the two reviews found a reason it could never pass (a pin check that matched `resolver = "2"`; a test inventory that could not read cargo's coloured output); both were reproduced, fixed and tested ([review](review-2026-12-11.md)). **First run** (pull request #1, run 48910856665): the **Ubuntu job passed**, every step, under Xvfb. The **audit job failed**: `cargo install --locked cargo-deny@0.20.2 cargo-about@0.9.2` installed no `cargo-about` binary (it needs the `cli` feature; cargo only warns), so "Third-party notices are current" failed with "no such command: about". Reproduced in a scratch directory; fixed in `b08c291` (each tool installed on its own, `cargo-about` with `--features cli`, both run once in the install step), with a workflow test and a mutation entry; the two steps after it pass when run locally as the job runs them. The **Windows job** was cancelled by the push of the fix before it completed. |
| `.github/workflows/release.yml` (dispatch with a bump and a dry-run switch, or a tag push; needs green CI on the exact commit; stamps the version in a disposable checkout; builds on both systems; tests the archive it uploads; one job with write permission) | **Never run, not even as a dry run.** The build path was replayed locally on Linux (above). The CI check, the Windows job and publishing exist only on GitHub. |

The branch is pushed and open as pull request #1. The Release workflow needs a merge, a green CI run on `main` and a dispatch with `dry_run: true`.

## Validators

| Validator | Result | How to run |
|---|---|---|
| clap-validator | **NOT RUN**: not on the machine; downloading and running a third-party binary needs the owner's approval | `clap-validator validate dist/mandelbrot-0.1.0-linux-x86_64/Mandelbrot.clap` |
| pluginval | **NOT RUN**: same reason | `LIBGL_ALWAYS_SOFTWARE=1 pluginval --strictness-level 10 --validate-in-process --validate dist/mandelbrot-0.1.0-linux-x86_64/Mandelbrot.vst3` |
| Steinberg `validator` (VST3 SDK) | **NOT RUN**: needs the SDK built from source | `git clone --recursive https://github.com/steinbergmedia/vst3sdk && cmake -B build vst3sdk && cmake --build build --target validator`, then `validator dist/…/Mandelbrot.vst3` |

A validator is not a host. Neither replaces the other.

## Hosts

| Host | System | Result |
|---|---|---|
| rawDAWg 0.1.0 (`ef18f64`), unmodified, isolated | Linux | **Journey run for CLAP and VST3**, 35 machine-checked results: [rawdawg.md](rawdawg.md). Nothing was heard (no sound card); live MIDI, recording, host automation clips and bend/sustain from the host were not exercised. |
| rawDAWg | Windows | NOT RUN: its settings folder cannot be redirected by an environment variable, so a run would use the owner's live settings ([findings, 5](rawdawg-host-findings.md)) |
| Any other host (REAPER, Bitwig, Ardour, …) | both | NOT RUN: none is installed; installing one needs the owner's approval |

Host limitations found are in [rawdawg-host-findings.md](rawdawg-host-findings.md); none is worked around in the
plugin.
