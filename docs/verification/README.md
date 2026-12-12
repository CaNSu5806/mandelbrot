# Verification evidence

What was run, on what, and what came out. Statuses: **PASS** (run, passed), **PARTIAL** (the named part passed, the
named rest did not run or was not met), **NOT RUN** (with the command that would run it). Where a result holds only
for a particular build or environment, that is said in the row.

The plugin code these results are of is commit `2f39430` (after the second adversarial review). The commit after it
changes the host-journey driver and these records, not the plugin; the mutation check and the soak ran on it. Machine: i7-12650H, WSL2 (Ubuntu 22.04) on Windows 11, X11 through WSLg with software OpenGL, no sound
card. Rust 1.99.0.

## Gates

| Gate | Result | Evidence |
|---|---|---|
| `cargo fmt --all -- --check` | PASS | [logs/gates-linux.txt](logs/gates-linux.txt) |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | PASS | same |
| The same for `--target x86_64-pc-windows-gnu` (the Windows code, checked from Linux) | PASS | same |
| `cargo test --workspace --locked --no-fail-fast`, Linux, `MB_REQUIRE_DISPLAY=1` | PASS: 193 tests in 17 targets, 0 failed | [logs/cargo-test-linux.txt](logs/cargo-test-linux.txt) |
| The whole suite as Windows executables (**gnu build**, run on Windows 11) | PASS: 193 tests in 18 executables, 0 failed, both Win32 embedding tests included, every target accounted for | [logs/cargo-test-windows-gnu.txt](logs/cargo-test-windows-gnu.txt) |
| The suite built with MSVC | NOT RUN | CI workflow, Windows job |
| `cargo build --workspace --release --locked` | PASS | [logs/gates-linux.txt](logs/gates-linux.txt) |
| Locked build of a clean clone (Linux) | PASS | [logs/release-dry-run-local.txt](logs/release-dry-run-local.txt) |
| `cargo deny check licenses sources` | PASS: licenses ok, sources ok | [logs/gates-linux.txt](logs/gates-linux.txt) |
| `cargo xtask package` and `sha256sum -c SHA256SUMS` | PASS (Linux); PASS for a Windows gnu-build package | [hosts-and-validators.md](hosts-and-validators.md#packages) |
| `cargo xtask abi-smoke --package …` (both formats loaded from the package, audio bit-identical to the engine) | PASS (Linux); PASS for the Windows gnu-build package, run on Windows | [logs/abi-smoke-linux.txt](logs/abi-smoke-linux.txt), [logs/package-abi-smoke-windows-gnu.txt](logs/package-abi-smoke-windows-gnu.txt) |
| `python3 scripts/test_release_scripts.py --package` | PASS: 45 tests | [logs/gates-linux.txt](logs/gates-linux.txt) |
| `python3 scripts/mutation_check.py` | PASS: **116 of 116 mutations killed**, each by a named test that passes without the mutation; tree restored | [mutation.md](mutation.md) |
| `cargo xtask bench --seconds 20 --target-minutes 10` | PARTIAL: p99 within the MB-11 target in every run, the slowest block not | [bench.md](bench.md), below |
| `cargo xtask soak --minutes 30` | PASS: 270 583 blocks (2.5 hours of audio) of random admissible input at four sample rates; every sample finite and at or below 0.99, fault count 0, resident set growth 0 KiB | [logs/soak.txt](logs/soak.txt) |
| `cargo xtask listen` | PASS as a tool: 42 files, manifest and hashes. **Listening itself NOT RUN** | [listening-manifest.md](listening-manifest.md) |
| rawDAWg journey, Linux, CLAP and VST3, isolated | PASS: 35 machine-checked results; what it does not cover is listed | [rawdawg.md](rawdawg.md), [logs/rawdawg-journey.txt](logs/rawdawg-journey.txt) |
| clap-validator, pluginval, Steinberg validator | NOT RUN: need approval to download and run | [hosts-and-validators.md](hosts-and-validators.md#validators) |
| Other hosts; any host on Windows | NOT RUN | [hosts-and-validators.md](hosts-and-validators.md#hosts) |
| CI workflow on GitHub (Ubuntu 22.04, Windows 2022 MSVC) | PARTIAL: first run on pull request #1, Ubuntu job PASS; audit job FAIL on a tool install (fixed, see below); Windows job not yet completed | [hosts-and-validators.md](hosts-and-validators.md#workflows) |
| Release workflow, dry run | NOT RUN on GitHub; its build path replayed locally on Linux: PASS | [logs/release-dry-run-local.txt](logs/release-dry-run-local.txt) |
| Real audio device (xruns, latency) | NOT RUN: no sound card | |
| Human listening | NOT RUN | [listening-manifest.md](listening-manifest.md), the checklist at its end |

## Per requirement

[acceptance.md](acceptance.md): MB-01 … MB-15 with status and the tests behind each.

## Performance in numbers (MB-11)

48 kHz, 128-frame blocks (deadline 2.667 ms), 16 voices, all 63 partials of each sounding (1008 sines), one thread:

| Case | Mean | p99 | Slowest block |
|---|---:|---:|---:|
| Depth 5, static controls | 15 % of the deadline | 21 % | 38 % |
| Depth 5, both LFOs at full amount (every table rebuilt every sample) | 25 % | 35 % | 78 % |
| Depth 5, dense automation | 25 % | 34 % | 58 % |
| The target case, 10 minutes of audio (225 000 blocks) | 14 % | **21 %** (target ≤ 50 %) | **128 %** in the recorded run (target < 100 %) |

The target case was run five times while this was written (four on the build of the first review, the recorded one
on the final build). p99 was 21 to 24 % every time. The slowest block was 340 %, 83 %, 135 %, 235 % and 128 % of
the deadline, with 6, 0, 3, 9 and 1 blocks of 225 000 over it. The first run shared the machine with other work;
the others were pinned to one processor with nothing else started. A block that takes
five to twenty times the mean is the scheduler, not the engine: the process runs at normal priority inside WSL2. So
on this machine the p99 target is met and the maximum target is **not reliably met**; whether it is met on a
physical machine with an audio thread's priority is for the owner to measure
(`cargo xtask bench --target-minutes 10 --enforce-target`). The full table, with 96 kHz and the other block sizes,
is in [bench.md](bench.md). At 96 kHz with 64-frame blocks (a deadline of 0.667 ms), 16 voices at depth 5 are near
the limit on this machine: p99 is 51 % of the deadline with static controls, 75 % with both LFOs and 89 % with dense
automation in the run before the last; 51 %, 74 % and 74 % in the recorded one.

## Records

| File | What it is |
|---|---|
| [acceptance.md](acceptance.md) | The acceptance matrix |
| [hosts-and-validators.md](hosts-and-validators.md) | ABI tests, embedding, packages, workflows, validators, hosts |
| [rawdawg.md](rawdawg.md) | The journey in the reference host |
| [rawdawg-host-findings.md](rawdawg-host-findings.md) | What was learned about the host, with reproductions; nothing in the plugin depends on it |
| [review-2026-12-11.md](review-2026-12-11.md) | The two adversarial reviews: 23 and 13 findings, how each was confirmed and resolved |
| [mutation.md](mutation.md) | Every mutation and the test that kills it |
| [bench.md](bench.md) | The benchmark report |
| [listening-manifest.md](listening-manifest.md) | The listening set: files, measurements, hashes, the owner's checklist |
| [logs/](logs/) | Outputs of the runs above |
| [screenshots/](screenshots/) | The editor inside rawDAWg, and rawDAWg while it plays Mandelbrot |
