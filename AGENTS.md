# Mandelbrot — instructions for coding agents

This file is the single source of instructions for AI coding agents working in this repository
(Claude Code reads it through `CLAUDE.md`). Human contributors: see `CONTRIBUTING.md`.

## Product identity

- Product name and display brand: **Mandelbrot**, a recursive spectral synthesizer: a playable
  instrument, distributed as **CLAP** and **VST3** for **Windows x64** and **Ubuntu x86_64**.
  The name is a mathematical theme. It does not compute the Mandelbrot set.
- Repository `rawdawg-audio/mandelbrot`; packages `mandelbrot-<version>-<linux|windows>-x86_64`;
  plugin files `Mandelbrot.clap` and `Mandelbrot.vst3`; preset files end in `.mandelbrotpreset`.
- Stable identities (ADR 0001; changing any of them breaks saved sessions): CLAP ID
  `com.leo-aa88.mandelbrot`, the two VST3 class IDs in `crates/vst3`, vendor `leo-aa88`, the 18
  parameter IDs (100…117) and keys in `crates/core/src/params.rs`, the MIDI-controller parameter
  IDs (1000…1079) in `crates/vst3`, state document `mandelbrot-state` version 1.
- The vendor string, the CLAP ID, the class IDs and the licence expression (`AGPL-3.0-or-later`
  against the AGPL v3 text in `LICENSE`) are implemented as the TDD proposes and are the owner's
  to confirm. Do not change them, `LICENSE`, or the legal publisher identity on your own.

## Boundaries

- **rawDAWg** (<https://github.com/rawdawg-audio/rawDAWg>) is a reference **host**. **Event
  Horizon** (<https://github.com/rawdawg-audio/event-horizon>) is a sibling plugin whose
  repository conventions this one follows. Neither is a dependency, runtime, package or
  distribution vehicle of Mandelbrot.
- Never change either repository. Treat local checkouts as read-only. Run rawDAWg only with its
  configuration, data and plugin folders redirected to a scratch directory, on copies of
  projects.
- Never copy rawDAWg code or reuse its IDs. Infrastructure adapted from Event Horizon (same
  owner, same licence) is listed in ADR 0001; keep that list current.
- Never special-case a host in the plugin. A host defect gets a minimal standard-plugin
  reproduction in `docs/verification/rawdawg-host-findings.md`; development continues.
- Verify host behaviour by running the host; do not assume documented features work.

## Mission

Build Mandelbrot as `Mandelbrot-TDD.md` describes it: a real, finished instrument, not a plan,
scaffold, demo, mockup or generic parameter panel. The differentiator is the recursive spectral
engine (ADR 0003). Out of scope for 0.1 and not to be added behind flags: genetic breeding,
arbitrary DSP graphs, other fractal algorithms, built-in effects, filters, sequencers, MPE,
tempo sync, macOS, other plugin formats (TDD §1).

- Stack: native Rust; `clack` (CLAP), `vst3` bindings, `baseview` + `egui-baseview` + `egui`
  (editor), `serde`/`serde_json`. Libraries are infrastructure only; the synthesis is implemented
  here. No plugin framework, no external synth or DSP engine.
- Windows and Ubuntu are built and tested together, never one after the other.

## Where things are

| Path | What it holds |
|---|---|
| `Mandelbrot-TDD.md` | The design and acceptance contract (MB-01 … MB-15). **Authoritative.** |
| `docs/IMPLEMENTATION_PLAN.md` | The slices the work is built in, each with scope, invariants, failure model, verification |
| `docs/adr/0001-*.md` | Scope, boundaries, identities, dependencies, licence, reference SHAs |
| `docs/adr/0002-*.md` | Invariants, failure model, accepted limitations, verification layers |
| `docs/adr/0003-*.md` | The spectral engine: exact math, smoothing, envelope, cost |
| `docs/USER_GUIDE.md` | User-facing help; update it with every user-visible change |
| `PROGRESS.md` | Current state, last gate run, open gates, owner decisions, next action. Read it first. |
| `docs/verification/` | Evidence: `README.md` (gate table), `acceptance.md`, `hosts-and-validators.md`, `rawdawg.md`, `rawdawg-host-findings.md`, `bench.md`, `mutation.md`, `listening-manifest.md`, `logs/`, `screenshots/` |

Code (Cargo workspace, toolchain pinned in `rust-toolchain.toml`, every dependency pinned with `=`):

| Crate | Role |
|---|---|
| `crates/core` (`mb_core`) | Everything format-independent: parameter schema (`params.rs`), the tree math (`spectrum.rs`), sine table (`osc.rs`), ADSR (`envelope.rs`), voices and note ownership (`voice.rs`), events and MIDI decoding (`midi.rs`), the instrument (`engine.rs`), state and presets (`state.rs`, `presets.rs`), thread transport (`rt.rs`), measurement and offline rendering (`analysis.rs`). `#![forbid(unsafe_code)]`. Acceptance tests `tests/mb01_*` … `mb07_*`; `tests/common/mod.rs` holds an independent reference model (the "oracle"). |
| `crates/editor` (`mb_editor`) | The shared egui editor (`ui.rs`), the `HostPort` trait the adapters implement (`port.rs`), preset files (`library.rs`), the embedded window (`window.rs`). `tests/mb08_editor.rs` drives it with real pointer and keyboard input through `egui_kittest`. |
| `crates/clap` | The CLAP adapter. `tests/mb09_clap_abi.rs` loads the built library through `clap_entry`; `tests/mb09_clap_gui.rs` embeds the editor in a real X11/Win32 window. |
| `crates/vst3` | The VST3 adapter (processor, controller, view, MIDI mapping). `tests/mb10_vst3_abi.rs`, `tests/mb10_vst3_gui.rs`. |
| `test-support/` | A counting allocator (`alloc_guard.rs`) and a native test host window (`host_window.rs`), included by tests with `#[path]`. |
| `xtask` | `render`, `listen`, `bench`, `soak`, `package`, `install`, `abi-smoke` |
| `scripts/` | `mutation_check.py` (breaks the code on purpose and checks the tests notice), `release/` (the release workflow's logic as scripts), `check_pins.py` and `check_test_inventory.py` (CI gates), `test_release_scripts.py` (the negative cases of all of these), `windows_gnu_tests.sh` (the whole suite as Windows executables, from WSL), `rawdawg_journey.py` and `rawdawg_drive.py` (the host journey in an unmodified rawDAWg, with real pointer input) |

## How to work

1. **Orient.** Read `PROGRESS.md`, the relevant part of the TDD and the ADRs, the branch and the
   working tree. Read the actual dependency APIs (in `~/.cargo/registry`) before coding against
   them.
2. **Plan nontrivial features before implementing them.** A plan entry or an ADR defines the
   **scope**, the **invariants**, the **failure model**, the **accepted limitations** and the
   **verification criteria**. Reviews judge findings against these: a counter-example to an
   invariant or the failure model is a defect; a scenario listed as an accepted limitation is
   not.
3. **Work in small vertical slices:** implement the behaviour in `crates/core`, test it on the
   production engine, expose it through the one parameter and state implementation, reach it from
   the editor and both adapters, update the user guide and the evidence, then move on.
4. **Keep the records.** `PROGRESS.md` holds facts only: state, exact commands with exit
   statuses, open gates, blockers and the next action. Update it and `docs/verification/` as you
   go. Record decisions as ADRs.
5. **Do not stop at a plan.** Implement, and continue while time and context allow. Before your
   context runs out, write the exact status and the next concrete action to `PROGRESS.md`.
6. **Ask the owner** only for irreversible or product-level decisions; continue independent work
   meanwhile.

Requirements are not negotiable by implementation convenience:

- Do not silently remove or weaken a requirement, a threshold or a test, hide degraded quality,
  or redefine "done".
- Preserve `Mandelbrot-TDD.md`. To change it, propose an explicit amendment (and an ADR when it
  is a decision); do not rewrite requirements to fit the code.

Dependencies:

- crates.io only, pinned exactly in `Cargo.toml` with `Cargo.lock` committed; no Git
  dependencies. After adding or replacing a crate run `cargo deny check licenses sources` and
  regenerate the notices (`cargo about generate about.hbs -o THIRD-PARTY-NOTICES.md`).
- No copyleft or commercially restricted dependency without owner review.

## Engineering rules

Audio path (`Engine::process_block` and everything it calls, and the adapters' process callbacks):

- No heap allocation **or deallocation**, mutex acquisition, blocking, file or network I/O,
  formatting or logging, thread creation, or panic. `mb06_realtime` and the adapters' ABI tests
  run it under a counting allocator.
- Events are applied at their sample offset; output must not depend on how the host partitions
  blocks (`mb05_timing`: bit-identical for eight partitions at four rates).
- Every partial's phase advances every sample, sounding or not, and nothing resets a phase after
  note-on. Optimizations must be semantically equivalent: no dropped partials, no reduced
  quality, no block-rate shortcuts. The oracle in `crates/core/tests/common` is the referee.
- Output stays finite and at or below 0.99 for any admitted input; idle output is exactly 0.0.
- Everything is prepared off the audio thread and handed over through `crates/core/src/rt.rs`.
  Never hand a mutex to the audio thread.

One implementation:

- Parameters, their ranges and text, state and presets, note ownership and the DSP exist once,
  in `crates/core`. The adapters translate protocol events into `mb_core::midi::EventKind`; the
  editor talks to them only through `HostPort`. Audio through the CLAP and VST3 entry points
  must stay bit-identical to the engine (`mb09_*`, `mb10_*`, `cargo xtask abi-smoke`).
- State and preset documents are validated as a whole and rejected as a whole; a rejected
  document leaves the current patch untouched (`mb07_state`). Version 1 rejects unknown keys.
- Every `unsafe` block has a `SAFETY:` comment stating its invariants
  (`undocumented_unsafe_blocks` is denied).

Editor:

- Dark only. The tree, the spectrum and the waveform are drawn from `mb_core::spectrum::Snapshot`
  of the real parameter values; the waveform is labelled as a model. Meters show real engine
  telemetry or say that audio is not running; never a simulation.
- Edits reach the host as begin/set/end gestures, exactly once per gesture; host automation and
  state restores update the editor without feedback loops.
- Embedded only (X11 including XWayland, Win32). It needs a working OpenGL driver; without one it
  must refuse to open cleanly and leave audio, parameters and state working (ADR 0002).

## Checks

Run these continuously, and all of them before every commit you push (CI runs the same on Ubuntu
22.04 and Windows 2022):

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy --workspace --all-targets --locked --target x86_64-pc-windows-gnu -- -D warnings   # Windows code, checked from Linux (needs a MinGW-w64 linker)
cargo test --workspace --locked --no-fail-fast    # embedding tests need a display; headless Ubuntu: MB_REQUIRE_DISPLAY=1 xvfb-run -a cargo test --workspace --locked --no-fail-fast
cargo build --workspace --release --locked
cargo deny check licenses sources
cargo xtask package
cargo xtask abi-smoke --clap "dist/<package>/Mandelbrot.clap" --vst3 "dist/<package>/Mandelbrot.vst3"
python3 scripts/test_release_scripts.py
```

When the change touches them: `python3 scripts/mutation_check.py`, `cargo xtask bench --out
docs/verification/bench.md`, `cargo xtask soak --minutes 30`, `cargo xtask listen --out
artifacts/listening`, and the validators (`clap-validator`, `pluginval`; commands in
`docs/verification/hosts-and-validators.md`).

## Tests and evidence

- Tests exercise real behaviour: the production engine, the real exported entry points loaded
  from the built library, the real editor driven by input events. No hard-coded success, fake
  sample buffers, skipped assertions, or mocks presented as working features.
- Tests that need a display print `NOT RUN` and return when there is none; with
  `MB_REQUIRE_DISPLAY` set (CI) a missing display is a failure. Never turn that into a pass.
- **Mutation-check new tests:** break the behaviour on purpose and confirm the test fails, then
  restore it. Add engine mutations to `scripts/mutation_check.py`. A test that survives its
  mutation is not evidence.
- **Never fabricate evidence.** If the environment cannot run a display, real audio devices,
  Windows, real hosts, validators or listening, run what is available, mark the rest `BLOCKED`
  or `NOT RUN` in `PROGRESS.md` with the command that would run it, and continue with
  independent work. Never present a validator as a host pass, a cross-build as an MSVC pass,
  a software-GL run as a GPU run, a rendered file as a listening result, or a dry run as a
  release.

## Definition of done

- A **feature** is complete only when it is reachable from the editor and from host automation
  in both formats, behaves as the TDD specifies, handles failures, survives save and reload, and
  its tests and evidence pass.
- A **release gate** is passed only when it was exercised. Blocked gates may allow independent
  later work, but they stay open in `PROGRESS.md`.
- Report what passed, what failed, what was not run and what remains. No vague completion
  percentages, and no TODOs presented as finished functionality.

## Git, GitHub and safety

- Preserve user work. Never reset, force-push, rewrite pushed history, or delete user files.
- **Commits:** write the summary as what changed and the body as the why; add the attribution
  trailer your tool requires.
- **Pushes, tags, releases, repository settings:** not authorized by default in this repository.
  Do not push, open pull requests, push a `v*` tag, run the Release workflow (not even its dry
  run) or change settings unless the owner asked for exactly that. An authorization given for
  Event Horizon or rawDAWg does not apply here.
- Never access secrets, publish packages, run elevated commands, or install anything system-wide
  without permission. Do not run downloaded third-party binaries on the owner's machine without
  asking. `cargo xtask install` is run only when the owner asks, or into a scratch directory.

## Known pitfalls

- **`HostPort` implementations only queue.** A host may call straight back into the plugin from
  its own callback (`getState` from `endEdit`); host calls made from the editor's thread belong
  in `HostPort::frame_done`.
- **The instrument never sleeps.** The LFOs run on the sample clock during silence, so the CLAP
  adapter always returns `CONTINUE`. VST3 silence flags are set only for blocks whose samples
  were all exactly zero.
- **Editor edits and state restores race.** Edits carry the restore generation they were made in
  (`EditEvent::epoch`); keep that in mind when touching the edit queue, `load`/`setState` or the
  mailbox.
- **Golden ratio collisions.** With ratio φ, paths left-right-right and right-left-left land on
  the same multiplier (φ² = φ + 1): 63 partials, 46 frequencies. Tests that count spectral lines
  must merge coinciding partials (`Snapshot::lines`).
- **Float-to-integer casts are slow in the inner loop** (they saturate). The phase wrap uses the
  2^52 rounding idiom (`osc::wrap_unit`); the same idiom for the table index measured *slower*
  and was not kept. Measure before "optimizing" the voice loop (`cargo xtask bench`).
- **Subnormal numbers.** A weight that glides to nothing passes through 1e-38 … 1e-45 on the way,
  and arithmetic on such numbers can be a hundred times slower. Values below 1e-30 are zero at
  admission (`params::flush_tiny`) and amplitudes below 1e-20 are zero in the voice
  (`voice::quiet`). Keep both when touching the amplitude path; `mb06_realtime` inspects the
  tables sample by sample.
- **Who writes the value the host reads back.** `SharedParams` is written by the editor's
  thread, the main thread (restores) and the audio thread. The order rules are in ADR 0002
  ("The store the host reads back"): the editor publishes before it queues, a restore and an
  edit are serialized by a non-real-time mutex, and the audio thread republishes the patch when
  it takes a restore. A change that reorders any of these brings back a store that disagrees
  with the engine.
- **Synthetic input in tests** (XTEST, `mb10_vst3_gui`, `scripts/rawdawg_drive.py`): wait for
  the server's answer after every fake event (`check()` / `XSync`). A release that is still in
  the socket when the connection closes is lost, and the button stays down for every X client
  on the machine until something releases it.
- **Stale plugin binaries in tests.** The ABI and embedding tests load the library that sits
  next to the test executable (`target/<profile>/deps/`). `target/<profile>/` itself is only
  refreshed by `cargo build` and may be stale.
- **WSL (the development machine).** WSL2 with WSLg, no sound card. Its D3D12 OpenGL driver
  crashes intermittently when GL contexts are created and destroyed (in the driver, not in the
  plugin): run GUI tests and `pluginval` there with `LIBGL_ALWAYS_SOFTWARE=1`. Windows test
  executables cross-built for `x86_64-pc-windows-gnu` run natively through WSL interop; that is
  not an MSVC build.
- **GPU-less Windows machines** (GitHub's runners) offer no usable OpenGL: the editor refuses to
  open there. CI places Mesa's software OpenGL next to the test executables for the embedding
  tests only.
- **GL libraries are pinned on Linux.** After the first editor window, the libraries its GL
  context loaded stay loaded (`RTLD_NODELETE`); unloading them crashes the host on the next
  thread exit.
- **Windows-only lints.** Integer types of the bindings differ per platform, so clippy can pass
  on Linux and fail on Windows: run it for the Windows target too.
- **Exact floats.** `serde_json` needs the `float_roundtrip` feature for state to round-trip
  exactly. Parameters are stored in plain units everywhere.
- **`egui-baseview`** needs its `tracing` feature to compile. `rustfmt.toml` sets a width of 140.
- **rawDAWg** renders its offline export without third-party plugins (an instrument is silent
  there), reads no plugin output events, sends controllers to CLAP plugins only as MIDI and
  only if the note port declares the MIDI dialect, and has no VST3 `IMidiMapping` (no bend or
  sustain for a VST3 instrument). Details in `docs/verification/rawdawg-host-findings.md`.
