# Mandelbrot — progress and evidence log

Branch: `impl/mandelbrot-v0.1`, pushed with the owner's go-ahead and open as pull request #1 against `main`
(https://github.com/rawdawg-audio/mandelbrot/pull/1). **Nothing has been merged, tagged or released; `main` is
untouched; the Release workflow has never run.** Last updated 2026-12-12.

Contract: [Mandelbrot-TDD.md](Mandelbrot-TDD.md) (unchanged). Plan: [docs/IMPLEMENTATION_PLAN.md](docs/IMPLEMENTATION_PLAN.md).
Decisions: [docs/adr/](docs/adr/). Evidence: [docs/verification/](docs/verification/README.md), per requirement in
[docs/verification/acceptance.md](docs/verification/acceptance.md).

Status words: **DONE** (implemented and verified by a command that was run here), **PARTIAL** (the named part is
done, the named rest is open), **BLOCKED** (cannot be run here; reason given), **NOT RUN** (could be run, was not;
command given). Nothing is DONE without a run on this machine.

## Where it stands

Version 0.1.0 of the instrument is implemented as the TDD describes it: the recursive spectral engine, 16 voices,
the note and controller contract, state and presets, the editor, the CLAP and the VST3 adapter, the tools, the
packaging, the workflows and the documents. Every automated gate that can run on this machine passes on the final
code, for Linux and for a Windows build of the same sources. What is open is listed under "Open gates": it is what
needs a person (listening), a sound card, a host or tool that is not installed, or an authorization (pushing, so
that CI and the release dry run can run; downloading validators).

Two adversarial reviews were made (`docs/verification/review-2026-12-11.md`): 23 findings, then 13 in the fixes
of the first and in the test tooling; every one was resolved and has a test. Plugin code: commit `2f39430`. The
commit after it changes the host-journey driver and records.

## Machine

i7-12650H, WSL2 (Ubuntu 22.04) on Windows 11. X11 through WSLg, **software OpenGL** for every GUI run on Linux.
**No sound card.** Rust 1.99.0 (pinned). Windows results are of a **MinGW (`x86_64-pc-windows-gnu`) build** run on
that Windows 11 through WSL interop: not MSVC.

## Slices

| Slice | State | Evidence |
|---|---|---|
| A. Workspace, schema, tree math, oscillator (MB-01, MB-02) | DONE | `mb01_spectral_math` 10, `mb02_pitch_alias` 7 |
| B. Envelope, voices, note ownership, engine, timeline, real time (MB-03 … MB-06) | DONE | `mb03_motion_stereo` 9, `mb04_notes` 16, `mb05_timing` 9, `mb06_realtime` 9; soak |
| C. State, presets, tools, CLAP (MB-07, MB-09, MB-12) | DONE, except listening (owner) | `mb07_state` 6, `mb07_clap_editor_path` 12, `mb09_clap_abi` 15, `mb09_clap_gui` 1, listening manifest |
| D. Editor, VST3 (MB-08, MB-10) | DONE | `mb08_editor` 17, `mb10_vst3_abi` 15, `mb10_vst3_gui` 1 |
| E. Performance, mutation, hosts, validators, review (MB-11, MB-12, MB-14) | PARTIAL | bench, soak, mutation, rawDAWg journey, review: done. Validators, other hosts, listening, real device: open |
| F. Packaging, CI, release, documents (MB-13, MB-15) | PARTIAL | packages, ABI smoke, release scripts and their tests, local replay of the release build: done. CI on GitHub: the Ubuntu job passed in its first run, the audit job failed on a tool install (fixed), the Windows job has not completed yet. The Release workflow has never run |

## Last gate run (final code, 2026-12-11/12)

Exit status 0 for every line unless said otherwise. Logs in [docs/verification/logs/](docs/verification/logs/).

| Command | Result |
|---|---|
| `cargo fmt --all -- --check` | clean |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | clean |
| `cargo clippy --workspace --all-targets --locked --target x86_64-pc-windows-gnu -- -D warnings` | clean |
| `MB_REQUIRE_DISPLAY=1 LIBGL_ALWAYS_SOFTWARE=1 cargo test --workspace --locked --no-fail-fast` | 193 passed, 0 failed, 17 targets |
| `python3 scripts/check_test_inventory.py <that log>` | all 17 test targets ran and passed |
| `scripts/windows_gnu_tests.sh` (gnu build, run on Windows 11) | 193 passed, 0 failed, 18 executables; every test target ran |
| `cargo build --workspace --release --locked` | built |
| `cargo deny check licenses sources` | licenses ok, sources ok |
| `cargo xtask package` | `dist/mandelbrot-0.1.0-linux-x86_64`; `sha256sum -c SHA256SUMS` all OK |
| `cargo xtask abi-smoke --package dist/mandelbrot-0.1.0-linux-x86_64 --expect-version 0.1.0` | passed: both formats bit-identical to the engine |
| `cargo xtask package --target x86_64-pc-windows-gnu`, then `xtask.exe abi-smoke --package …` on Windows | passed |
| `python3 scripts/test_release_scripts.py --package` | 45 tests OK |
| `python3 scripts/mutation_check.py --out docs/verification/mutation.md` | 116 of 116 killed, each guarding test passing without its mutation first; tree restored |
| `cargo xtask bench --seconds 20 --target-minutes 10 --out docs/verification/bench.md` | written; MB-11 target: p99 21.0 % (met), slowest block 128.1 % (not met; 1 block of 225 000) |
| `cargo xtask soak --minutes 30 --log docs/verification/logs/soak.txt` | passed: 90 engine instances, 270 583 blocks, 2.5 hours of audio at four sample rates under random admissible input; every sample finite and at or below 0.99 (largest 0.9890), fault count 0, resident set growth 0 KiB |
| `cargo xtask listen --out artifacts/listening --manifest docs/verification/listening-manifest.md` | 42 files; closest presets 4.8 dB apart |
| `cargo xtask render --preset "Golden Spiral" --input chord --seconds 10 --out artifacts/golden.wav` | written, ends in silence |
| `python3 scripts/rawdawg_journey.py …` (unmodified rawDAWg `ef18f64`, isolated) | 35 checks passed, 0 failed, on the final build (after failed and disturbed runs, see `docs/verification/rawdawg.md`) |
| Release build path replayed in a clean clone (resolve 0.1.1, stamp, package, archive, unpack, smoke test) | passed; no tag |

## Open gates

| Gate | Status | Blocker, and how to close it |
|---|---|---|
| Human listening (MB-12) | NOT RUN | Needs ears and a sound device. `cargo xtask listen --out artifacts/listening`, then the checklist at the end of `docs/verification/listening-manifest.md`. |
| Real audio device: xruns, latency (MB-11) | BLOCKED | The machine has no sound card. On one that has: a host at 48 kHz / 128 frames, 16 voices of "Singularity" held for 10 minutes, watch the host's xrun counter. |
| MB-11 maximum (slowest block < 100 % of the deadline) | PARTIAL | Met in one of five runs here (1 to 9 blocks of 225 000 over in the others); the outliers are most likely the scheduler (WSL2, normal priority), not proven. On a physical machine: `cargo xtask bench --seconds 20 --target-minutes 10 --enforce-target`. |
| clap-validator, pluginval (MB-14) | NOT RUN | Neither is on the machine. Running a downloaded binary needs the owner's approval. Commands in `docs/verification/hosts-and-validators.md`. |
| Steinberg `validator` (MB-14) | NOT RUN | Needs the VST3 SDK built from source. |
| A second host per format; any host on Windows (MB-14) | NOT RUN | None installed. rawDAWg on Windows would use the owner's live settings (its settings folder cannot be redirected). |
| In rawDAWg: live MIDI, recording, automation clips, bend and sustain from the host, hearing it (MB-14) | NOT RUN | No MIDI device, no sound card; no automation entry for a third-party parameter was found. Steps in `docs/verification/rawdawg.md`. |
| MSVC build and tests on Windows (MB-09, MB-10, MB-13) | NOT RUN | Exists only as the CI workflow's Windows job. |
| CI workflow on GitHub (MB-15) | PARTIAL | First run, on pull request #1 (run 48910856665): **Ubuntu job passed** (format, clippy, every test under Xvfb, inventory, release build, package, ABI smoke, checksums, release-script tests, benchmark). **Audit job failed**: `cargo install … cargo-about@0.9.2` installs no binary without the `cli` feature (fixed in `b08c291`; the steps after it pass when run locally as the job runs them). **Windows (MSVC) job** was still running when the fix was pushed, which cancels it; the next run is its first result. |
| Release workflow dry run on GitHub (MB-15) | NOT RUN | Needs the above, a green CI run on a push to `main`, and the owner dispatching Release with `dry_run: true`. |
| Editor on a Linux GPU driver | NOT RUN | Software rendering was used (WSL's GPU driver crashes in the driver). On a native Linux desktop: `MB_REQUIRE_DISPLAY=1 cargo test --workspace --locked --no-fail-fast`, without `LIBGL_ALWAYS_SOFTWARE`. |

## Decisions that are the owner's

1. **Repository and identities.** The remote is `rawdawg-audio/mandelbrot`; the TDD proposed `leo-aa88/mandelbrot`.
   URLs use the remote; the vendor string `leo-aa88`, the CLAP ID `com.leo-aa88.mandelbrot` and the two VST3 class
   IDs are as the TDD proposes (ADR 0001). They become permanent with the first release: confirm or change them
   before it.
2. **Licence.** `AGPL-3.0-or-later` with the AGPL v3 text in `LICENSE`, as proposed. No publisher identity or code
   signing was invented; packages are unsigned.
3. **Pushing.** Whether to push `impl/mandelbrot-v0.1`, open a pull request, and run CI.
4. **Validators.** Whether clap-validator and pluginval may be downloaded and run (where: this machine or a
   disposable one).
5. **First release version.** A dispatch of Release with `bump: patch` and no existing tag yields 0.1.1 (the
   convention taken from Event Horizon). To release exactly 0.1.0, push the tag `v0.1.0` instead.
6. **AI notice.** The development environment prints a notice asking for an `AI_NOTICE.md` in projects with
   AI-generated code. Neither sibling repository has one; none was added here.

## Boundary (what was and was not touched)

* **rawDAWg** (`~/GitHub/rawDAWg`, read at `ca709fd`, then `ef18f64` after an owner commit): only read, and its
  existing release binary was executed with `HOME`, `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, the catalogue, the plugin
  folders and the projects all in a scratch directory. No file in the checkout was created, changed or built. The
  owner's rawDAWg settings, catalogue, projects and installed plugins were not read or written.
* **Event Horizon** (`~/GitHub/event-horizon`, read at `d23a241`; the checkout has since moved to `f45c0a2` by the
  owner): only read. Its existing local package's `Event Horizon.clap` was **copied** into the scratch plugin
  folder for the routing test. Nothing in the checkout was changed.
* No code was copied from rawDAWg; no plugin ID of either project is reused; nothing in Mandelbrot depends on
  either. Infrastructure adapted from Event Horizon is listed in ADR 0001.
* Nothing was installed system-wide, nothing was downloaded and executed, no elevated command was run, no remote
  was written to, no tag or release was created.
* Synthetic pointer input was sent to the X server (the host journey and one embedding test). It acts on the
  desktop's one pointer; it was only aimed at windows these runs had opened.
* `Mandelbrot-TDD.md` and `LICENSE` are unchanged.

## Findings for the owner's other projects (nothing was changed there)

* rawDAWg: `docs/verification/rawdawg-host-findings.md` (silent offline export of third-party instruments,
  parameter values narrowed to 32 bits, `--screenshot` not exiting with a plugin window open, and what was read in
  its source about bend, controllers and panic).
* Event Horizon: its dlopen-based "no allocation" tests probably observe nothing (a dynamically loaded library has
  its own allocator; the same blind spot was found and fixed here), and its window code pins libraries the same way
  as here (ADR 0002, limitation 7).

## Exact next action

1. Owner: decide items 1 to 4 above.
2. Read the CI run of the fix on pull request #1: the audit job and the Windows (MSVC) job have no green run yet.
   After merging and a green run on `main`, dispatch Release with `dry_run: true`.
3. If validators are authorized: run them and add the logs to `docs/verification/logs/`.
4. Owner: listen (the manifest's checklist), and run the benchmark and a host on a machine with a sound card.
