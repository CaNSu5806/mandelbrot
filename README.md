# Mandelbrot

[![CI](https://github.com/rawdawg-audio/mandelbrot/actions/workflows/ci.yml/badge.svg)](https://github.com/rawdawg-audio/mandelbrot/actions/workflows/ci.yml)
[![Release](https://github.com/rawdawg-audio/mandelbrot/actions/workflows/release.yml/badge.svg)](https://github.com/rawdawg-audio/mandelbrot/actions/workflows/release.yml)
[![License: AGPL v3](https://img.shields.io/badge/License-AGPL_v3-blue.svg)](LICENSE)

A recursive spectral synthesizer. Four numbers (how far each partial is from its parent, how the two children differ,
how the weight is split between them, how fast it decays) grow a tree of up to 63 sine partials per voice. You shape a
whole spectrum by changing the rule, not by editing harmonics one at a time: from a single sine through organs and
reeds to bells, glass and inharmonic metal.

Mandelbrot is an ordinary third-party **instrument** plugin, distributed as **CLAP** and **VST3** for **Windows x64**
and **Ubuntu x86_64**. It is developed and tested against [rawDAWg](https://github.com/rawdawg-audio/rawDAWg) as a
reference host but does not depend on it, is not part of it, and works in other CLAP/VST3 hosts. It makes sound;
[Event Horizon](https://github.com/rawdawg-audio/event-horizon) turns sound into space. The two are routed together
in a host like any instrument and effect; neither needs the other.

The name is a mathematical theme. Mandelbrot does not compute the Mandelbrot set, and the tree is finite.

> Status: version 0.1.0, **not released**. Nobody has listened to it yet: every claim about its sound in this
> repository is a measurement, not a judgement. What is verified, and what is not yet, is listed in
> [PROGRESS.md](PROGRESS.md) and [docs/verification/](docs/verification/README.md).

![The editor, embedded in rawDAWg's plugin window (CLAP, Linux)](docs/verification/screenshots/rawdawg-clap-2-editor-opened.png)

## What it does

- **The tree.** Node 0 is the fundamental. Every node has a left child at `ratio ×` its frequency and a right child
  at `ratio × + offset`, six levels deep. **Depth** opens the levels one after another (fractions fade a level in),
  **Branch Mix** splits each node's weight between its children, **Decay** sets how much quieter each level is.
  Ratio 2 with offset 1 is every harmonic; ratio 2 with branch mix 0 is octaves only; the golden ratio or 1.31 with an
  offset is a bell.
- **16 voices, 63 partials each**, every partial with its own double-precision phase. Changing any control moves
  frequencies and levels smoothly; nothing ever resets a phase.
- **Playing.** Velocity to level and to depth (harder is brighter), an ADSR envelope, pitch bend (±2 semitones), the
  sustain pedal, two slow LFOs (one sweeps Ratio, one breathes Depth), stereo spread that follows the tree's
  branches, a fixed phase-dispersion pattern.
- **12 factory presets**, your own preset files, and an editor that draws the tree, the spectrum and a model
  waveform from the same math the engine plays.
- **Safe output.** Partials above 0.48 × the sample rate are never synthesized. The output cannot exceed 0.99 of full
  scale, and it is exactly silent when nothing plays.

Not in 0.1, on purpose: effects, filters, a sequencer, MPE, tempo sync, other fractal algorithms, macOS, other plugin
formats. See the [user guide](docs/USER_GUIDE.md) for limits.

## Install

Download the archive for your system from [Releases](https://github.com/rawdawg-audio/mandelbrot/releases) (when
there is one) and copy the two items inside. No administrator rights are needed.

| | CLAP | VST3 |
|---|---|---|
| Ubuntu | `Mandelbrot.clap` → `~/.clap/` | folder `Mandelbrot.vst3` → `~/.vst3/` |
| Windows | `Mandelbrot.clap` → `%LOCALAPPDATA%\Programs\Common\CLAP\` | folder `Mandelbrot.vst3` → `%LOCALAPPDATA%\Programs\Common\VST3\` |

Then rescan plugins in your host and add Mandelbrot **as an instrument** on a track. The packages are unsigned;
verify them with the `SHA256SUMS.txt` attached to the release. The editor needs a working OpenGL driver; without one
the plugin still plays and is controlled through the host's own parameter view.

## Build

Requirements: Rust (the toolchain pinned in `rust-toolchain.toml` is installed automatically by `rustup`). On Ubuntu
22.04 or later also:

```bash
sudo apt install build-essential pkg-config libx11-dev libx11-xcb-dev libxcb1-dev libxcursor-dev libgl1-mesa-dev libegl1-mesa-dev
```

On Windows: the MSVC Build Tools with a Windows SDK.

```bash
cargo xtask package
```

writes `dist/mandelbrot-<version>-<linux|windows>-x86_64/` with both plugins, the licence, the third-party notices,
`INSTALL.txt` and `SHA256SUMS`.

```bash
cargo xtask install --from dist/mandelbrot-<version>-linux-x86_64
```

copies them into your user plugin folders. It verifies the package first and refuses to replace an installed copy
unless you add `--force`.

Hear it without a host (writes a WAV with the production engine; no audio device is opened):

```bash
cargo xtask render --preset "Golden Spiral" --input chord --seconds 10 --out golden.wav
```

```bash
cargo xtask listen --out artifacts/listening
```

## Test

```bash
cargo fmt --all -- --check
```

```bash
cargo clippy --workspace --all-targets --locked -- -D warnings
```

```bash
cargo test --workspace --locked --no-fail-fast
```

The two editor embedding tests need a display; on a headless Ubuntu machine use
`MB_REQUIRE_DISPLAY=1 xvfb-run -a cargo test --workspace --locked --no-fail-fast`. The tests load the built plugin
binaries through their real `clap_entry` and `GetPluginFactory` and compare their audio with the engine bit for bit.
More: [CONTRIBUTING.md](CONTRIBUTING.md).

## Using it in a host

- **rawDAWg:** install, then Settings → Plugins → scan; put Mandelbrot on a channel as its instrument (CLAP or
  VST3). Its offline export does not run third-party plugins, so an exported file has silence where Mandelbrot
  played (confirmed by running it). According to rawDAWg's source, pitch bend and the sustain pedal reach the CLAP
  version only; a VST3 instrument gets neither there. What was exercised in rawDAWg and what was not:
  [docs/verification/rawdawg.md](docs/verification/rawdawg.md).
- **Other hosts:** add it as an instrument, play it from a MIDI track or keyboard. All 18 parameters are automatable.
  To use it with Event Horizon, put Event Horizon on the same track as an insert after Mandelbrot, or on a bus and
  send to it.

## Documentation

- [User guide](docs/USER_GUIDE.md): the controls, the presets, MIDI support, loudness, limits.
- [Design contract](Mandelbrot-TDD.md) and decisions: [scope and identities](docs/adr/0001-scope-identities-license.md),
  [invariants and failure model](docs/adr/0002-invariants-failure-model.md),
  [the spectral engine](docs/adr/0003-spectral-engine.md).
- [Progress and open gates](PROGRESS.md), [verification evidence](docs/verification/README.md).
- [Changelog](CHANGELOG.md), [contributing](CONTRIBUTING.md), [security policy](SECURITY.md),
  [code of conduct](CODE_OF_CONDUCT.md).

## Licence

GNU Affero General Public License v3 or later; see [LICENSE](LICENSE). Third-party software in the plugin binaries is
listed in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
