# Mandelbrot — implementation plan

Contract: [Mandelbrot-TDD.md](../Mandelbrot-TDD.md) (MB-01 … MB-15). Decisions: [ADR 0001](adr/0001-scope-identities-license.md),
[ADR 0002](adr/0002-invariants-failure-model.md), [ADR 0003](adr/0003-spectral-engine.md). Status and evidence:
[PROGRESS.md](../PROGRESS.md), [docs/verification/](verification/README.md).

The work is built in six vertical slices. Each slice states its scope, the invariants it must keep, how it can fail,
what is accepted as a limitation, and how it is verified. A slice is finished when its tests and evidence exist, not
when its code compiles. Windows is checked inside every slice (clippy and tests for `x86_64-pc-windows-gnu`, run
natively through WSL interop), not at the end; native MSVC is CI's job and is recorded separately.

Scope guard for the whole plan: one recursive additive engine with the two-branch tree. No breeding, no DSP graph,
no other fractal algorithm, no built-in effects (TDD §1).

## Slice A — repository and DSP math (MB-01, MB-02)

* **Scope.** Workspace, pinned toolchain and dependencies, lints. `params` (the schema), `spectrum` (tree, gate,
  mask, hash offsets, pans, analytic snapshot), `osc` (sine table), a note renderer.
* **Invariants.** The recurrence and every derived quantity are exactly the TDD's formulas (ADR 0003); bounds over
  all admitted ranges; partials above 0.48 fs contribute nothing; no single-cycle wavetable.
* **Failure model.** Non-finite or out-of-range parameter input: ignored or clamped (automation). Nothing else can
  fail in pure math.
* **Accepted limitations.** Table-sine accuracy (−130 dB); modulation sidebands (ADR 0003).
* **Verification.** `mb01_spectral_math` (worked examples, extremes, conservation, collisions, reference sine,
  engine vs analytic model, engine vs oracle), `mb02_pitch_alias` (line frequencies and levels at 48/96 kHz, spurious
  search, every MIDI key, masked partials against a 192 kHz reference, taper levels, sweep residual).

## Slice B — playable engine (MB-03 … MB-06)

* **Scope.** `envelope`, `voice` (16 voices, allocation, de-click, ledger, pedals, note ends), `midi` (events, MIDI
  1.0 decoding, bounded event buffer), `engine` (smoothing, LFOs, bend, output staging, block timeline, overflow
  policy, reset, restore, meter), `analysis` (offline rendering, measurement).
* **Invariants.** ADR 0002 "Invariants" and "Notes and ownership"; partition invariance; no heap traffic.
* **Failure model.** ADR 0002 "Event timeline" and "Overload".
* **Accepted limitations.** ADR 0002 items 1, 2, 4, 11.
* **Verification.** `mb03_motion_stereo`, `mb04_notes`, `mb05_timing`, `mb06_realtime`; a first CPU measurement
  before anything else is added.

## Slice C — state, presets, tools, CLAP (MB-07, MB-09, MB-12)

* **Scope.** `state` (strict versioned documents), `presets` (12 factory patches), `rt` (transport), `xtask render`
  and `listen`, the CLAP adapter (entry, audio and note ports with CLAP and MIDI dialects, parameters, state, tail,
  latency, note ends, reset), its ABI tests.
* **Invariants.** A rejected document changes nothing; round trips are bit-exact; the CLAP binary is bit-identical
  to the engine for the same timeline; `process` allocates nothing.
* **Failure model.** Malformed, truncated, oversized, duplicate-key, missing-key, unknown-key, out-of-range
  documents: rejected whole. Host output queue full: note ends and parameter echoes wait. Unsupported port layout
  or sample format: error from `process`, no sound, no crash.
* **Accepted limitations.** ADR 0002 items 2, 5.
* **Verification.** `state` unit tests, `mb07_state`, `mb09_clap_abi` (real `clap_entry`), listening set with
  manifest and hashes. Listening itself is a manual gate.

## Slice D — editor and VST3 (MB-08, MB-10)

* **Scope.** `mb_editor` (tree view, spectrum, model waveform, presets, every parameter, meters, status), embedding
  through CLAP then VST3; the VST3 adapter (factory, processor with event bus and stereo output, controller with
  `IMidiMapping`, view), tie order for its event streams.
* **Invariants.** Visuals are `Snapshot` of the real values; one begin/end pair per gesture; no feedback loops; no
  host call under a lock; a failed editor leaves audio untouched; both formats bit-identical to the engine.
* **Failure model.** No display, no OpenGL, parent destroyed, repeated open/close, resize below the minimum; full
  edit backlog (ADR 0002 "Thread transport"); unsupported VST3 arrangements and sample sizes refused.
* **Accepted limitations.** ADR 0002 items 3, 6 – 10.
* **Verification.** `mb08_editor` (`egui_kittest`, real input events), `mb09_clap_gui`, `mb10_vst3_abi`,
  `mb10_vst3_gui` (real X11 and Win32 parents), screenshots.

## Slice E — musical and real-time proof (MB-11, MB-12, MB-14)

* **Scope.** `xtask bench` and `soak`; mutation script; validators; rawDAWg journey with isolated configuration;
  routing into Event Horizon; adversarial review against the ADRs with regression tests for what it finds.
* **Invariants.** Every earlier invariant under load; numbers are measured, not estimated.
* **Failure model.** A gate that cannot run here is recorded as BLOCKED or NOT RUN with the command that runs it.
* **Verification.** `docs/verification/bench.md`, `mutation.md`, `hosts-and-validators.md`, `rawdawg.md`,
  `listening-manifest.md`, soak log.

## Slice F — distribution and review (MB-13, MB-15)

* **Scope.** `xtask package`, `install`, `abi-smoke`; CI and release workflows; release scripts with negative-case
  tests; Dependabot; OSS documents and templates; licence audit and notices; clean-checkout check; audit of every
  MB ID.
* **Invariants.** Packages contain exactly the payload; versions agree everywhere; a release needs green CI on the
  exact commit; a dry run publishes nothing; nothing is pushed or published without the owner asking.
* **Failure model.** Stale or missing CI, malformed tag, existing tag, failed stamp, lock-file drift, missing or
  corrupted payload: each fails closed, each has a test.
* **Verification.** `scripts/test_release_scripts.py`, packaged ABI smoke, `cargo deny`, the acceptance matrix.
