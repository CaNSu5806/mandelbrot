## What this changes

<!-- One or two sentences. Link the issue if there is one: "Closes #123". -->

## Why

<!-- The problem or requirement (section or test ID from Mandelbrot-TDD.md, for example MB-04). -->

## How it was tested

<!-- Paste the commands you ran and their actual output. Say what you could not run. -->

- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --workspace --all-targets --locked -- -D warnings`
- [ ] `cargo test --workspace --locked` (the embedding tests need a display; on a headless Ubuntu: `MB_REQUIRE_DISPLAY=1 xvfb-run -a cargo test --workspace --locked`)
- [ ] `cargo build --workspace --release --locked`
- [ ] `cargo xtask package` and `cargo xtask abi-smoke --package dist/<package>`, if an adapter, the state format or packaging changed
- [ ] `python3 scripts/test_release_scripts.py`, if a workflow or a release script changed
- [ ] Clippy for the other OS (`--target x86_64-pc-windows-gnu` from Linux), if platform code changed
- [ ] Listened / looked: describe what you checked by ear or on screen, in which host, on which OS

## Not run

<!-- Audio hardware, a display, Windows, real hosts or validators you could not check. Write
"none" otherwise. These stay open gates; never mark them passed without running them. -->

## Checklist

- [ ] Nothing new on the audio path allocates, locks, blocks, does I/O, logs or can panic.
- [ ] Every new `unsafe` block has a `SAFETY:` comment stating its invariants.
- [ ] Output does not depend on block partition, and every phase still advances every sample (no dropped partials, no block-rate shortcuts).
- [ ] Parameter IDs, keys, ranges and defaults, the plugin IDs and the state format are unchanged, or the change is versioned, migrates old sessions and has an ADR.
- [ ] CLAP and VST3 still share one parameter, state and DSP implementation (no per-format behaviour).
- [ ] Tests exercise the real behaviour (no hard-coded success, fake buffers or skipped assertions), and new tests were mutation-checked.
- [ ] `docs/USER_GUIDE.md`, `PROGRESS.md` and `docs/verification/` are updated where behaviour or evidence changed; decisions have an ADR.
- [ ] New dependencies are from crates.io, pinned, and pass `cargo deny check licenses sources`; `THIRD-PARTY-NOTICES.md` is regenerated.
- [ ] Nothing host-specific was added (no special case for rawDAWg or any other host), and no rawDAWg code or IDs.
