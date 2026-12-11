# Mandelbrot — progress and evidence log

Branch: `impl/mandelbrot-v0.1` (local commits only; nothing pushed; `main` is untouched). Last updated 2026-12-11.
Contract: [Mandelbrot-TDD.md](Mandelbrot-TDD.md). Plan: [docs/IMPLEMENTATION_PLAN.md](docs/IMPLEMENTATION_PLAN.md).
Decisions: [docs/adr/](docs/adr/). Evidence: [docs/verification/](docs/verification/README.md).

Status words used here: **DONE** (implemented and verified by the command shown), **PARTIAL**, **BLOCKED** (cannot
run here; reason given), **NOT RUN** (could be run, was not). Nothing is marked DONE without a command that was
actually run on this machine.

## Boundary

* This repository is `rawdawg-audio/mandelbrot` (the remote of the checkout; the TDD proposed `leo-aa88/mandelbrot`,
  see ADR 0001). Nothing has been pushed, tagged or released from this work.
* Event Horizon (`~/GitHub/event-horizon`, `d23a24141b18fcf472f4c8d906dec3ed61cbc933`) and rawDAWg
  (`~/GitHub/rawDAWg`, `ca709fdfd2c4f1494c08c12b7ec5f5a3b337afab` at the start, `ef18f646401d3482074f7ade084bb3d475c84aef`
  after an owner commit during the work) are read-only references. No file in either was created, changed, built or
  committed by this work.

## Slices

| Slice | State | Evidence |
|---|---|---|
| A. Workspace, schema, tree math, oscillator (MB-01, MB-02) | DONE | `cargo test -p mandelbrot-core --test mb01_spectral_math --test mb02_pitch_alias`: 10 + 7 passed |
| B. Envelope, voices, note ownership, engine, timeline, RT (MB-03 … MB-06) | DONE (engine side) | `--test mb03_motion_stereo --test mb04_notes --test mb05_timing --test mb06_realtime`: 9 + 16 + 9 + 7 passed |
| C. State, presets, tools, CLAP | IN PROGRESS: state, presets and transport implemented with unit tests | 50 unit tests in `mandelbrot-core` |
| D. Editor, VST3 | NOT STARTED | |
| E. Performance, validators, hosts, mutation | NOT STARTED (first CPU measurement taken, ADR 0003) | |
| F. Packaging, CI, release, OSS documents | NOT STARTED | |

## Exact next action

Slice C: `xtask render`/`listen`, then the CLAP adapter and `mb09_clap_abi`.
