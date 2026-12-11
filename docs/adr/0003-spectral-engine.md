# ADR 0003 — The spectral engine

Status: accepted · 2026-12-11
Contract: TDD §3. Code: `crates/core/src/{spectrum,osc,envelope,voice,engine}.rs`. Reference model:
`crates/core/tests/common/mod.rs` (`Oracle`).

Everything below is exact: the tests compare the engine against these formulas, sample for sample.

## The tree

63 candidate partials per voice in a binary heap: node `i` has children `2i+1` (left) and `2i+2` (right), level
`floor(log2(i+1))`, levels 0…5. With ratio `r`, offset `δ`, branch mix `b`, decay `a`:

```text
q[0] = 1                 w[0] = 1
q[2i+1] = r·q[i]         w[2i+1] = a·(1−b)·w[i]
q[2i+2] = r·q[i] + δ     w[2i+2] = a·b·w[i]
```

The tree is fixed. It is never rebuilt, resized or allocated; only its 126 numbers change.

* **Depth gate** `g(n, D) = clamp(D − n + 1, 0, 1)`, root always 1.
* **Frequency mask** over `x = f·q/fs`: 1 for `x ≤ 0.40`, `½(1 + cos(π(x − 0.40)/0.08))` between, 0 for `x ≥ 0.48`.
* **Normalizer** per voice: `max(1, Σ w·g)` over all 63 nodes, **before** the mask. The sum of level `n` is `aⁿ`
  however it is split, so the normalizer depends on depth and decay only and masking never boosts what remains.
* **Amplitude** of partial `i`: `w[i]·g·mask / normalizer`.
* **Phase offset** in cycles: `dispersion · o[i]`, `o[0] = 0`, and for `i ≥ 1`
  `o[i] = (h(i) >> 8) / 2²⁴ − ½ ∈ [−½, ½)` where `h` is Murmur3's 32-bit finalizer applied to `i · 0x9E3779B9`
  (wrapping). Integer arithmetic only: the same on every platform. `h(1) = 0x92CA2F0E`, `h(62) = 0xF9D656F3`
  (pinned by a test against an independent implementation).
* **Pan** `p[i] = spread · s[i]`, where the signed path value `s[i]` adds `−2⁻ᵏ` for a left turn and `+2⁻ᵏ` for a right
  turn at level `k` (`s = 0, ∓½, ∓¾, ∓¼, …`; `|s| < 1`). Equal power: `L = cos((1+p)π/4)`, `R = cos((1−p)π/4)`. Both
  sides are one function of `±p`, so spread 0 gives bit-identical channels. A centred partial is −3 dB per side.
* **Oscillator**: `sin(2π(φ[i] + dispersion·o[i]))`, `φ[i]` a double in `[0, 1)` that starts at 0 at note-on and
  advances by `f·q[i]/fs` every sample, for all 63 nodes, sounding or not. Nothing resets a phase afterwards.
* **Fundamental** `f = 440 · 2^((m − 69 + bend)/12)`, bend in semitones, ±2, smoothed.

Special ratios make paths coincide (ratio 2 with offset 0; ratio φ with any offset, because φ² = φ + 1: 63 partials on
46 frequencies). Coinciding partials are simply summed, with their phases; they are never detuned apart and never
counted twice in any analysis (`Snapshot::lines`).

## Sample timeline

Per output sample, in this order:

1. Twelve controls take one smoothing step: depth, ratio, offset, branch mix, decay, dispersion, spread, linear
   output gain, and the rate and amount of both LFOs. One-pole, `y += k·(target − y)`, `k = 1 − exp(−1/(0.010·fs))`;
   a remaining distance of `1e-9` or less is closed in one step, so smoothing ends on the exact target.
2. `ratio_eff = clamp(ratio + ratio_amount·sin(2π·lfo_r), 1.1, 3.0)`;
   `depth_base = depth + depth_amount·sin(2π·lfo_d)`. Then each LFO phase advances by `rate/fs`. Both LFOs are
   instance-wide, start at phase 0 at preparation and reset, and run during silence. These two sines are exact
   (`f64::sin`), not table look-ups: an error in the ratio is a frequency error and would accumulate as phase.
3. The shared tables are rebuilt if (and only if) their inputs changed since the previous sample.
4. Each channel's bend takes one smoothing step (`k = 1 − exp(−1/(0.005·fs))`, same snap).
5. Each voice: `depth_v = clamp(depth_base + velocity_depth·v, 0, 5)`; its 63 increments and amplitudes for this
   sample; the sum; all 63 phases advance; the envelope advances; times `1 − s + s·v` (velocity).
6. Sum of voices and de-click tails × 0.25 (fixed headroom) × smoothed gain → soft ceiling.

Events are applied between samples (`Engine::handle`), before the sample at their offset. There is no block-rate
anything: the result cannot depend on block boundaries, and `mb05_timing` shows it is bit-identical for eight
partitions at four sample rates.

**When a parameter change is heard** (`params::Scope`): smoothed controls at once through the smoother; attack and
velocity routings at the next note-on; decay time and the decay target at decay entry; release time at release
entry; the sustain level during sustain through a 10 ms one-pole.

## Envelope

`N = max(1, round(seconds·fs))`, latched when a stage is entered.

| Stage | Sample `k` of the stage |
|---|---|
| Attack | `k/N_a`, `k = 0…N_a−1`; the first sample of a note is exactly 0 |
| Decay | `1 + (S₀ − 1)·k/N_d`, `k = 0…N_d−1`; `S₀` = sustain level at decay entry |
| Sustain | starts at exactly `S₀`, then follows the sustain level through the 10 ms one-pole |
| Release | `A₀·(1 − k/N_r)`, `k = 0…N_r`; `A₀` = the value the envelope had for that sample anyway; exactly 0 at `k = N_r`, then the voice is idle |

Every handoff is continuous. A release from amplitude 0 ends at once.

## Output staging

Per-voice headroom 0.25 (16 voices at full level sum to 4, so one note is 12 dB below what sixteen can reach; a
single full-velocity note at the default −12 dB gain peaks at about −27 dBFS per channel when centred). The soft
ceiling is the identity for `|x| ≤ 0.85` and `0.85 + 0.14·(1 − exp(−(|x| − 0.85)/0.14))` above: odd, monotonic,
continuous in value and slope, never above 0.99, zero latency, no look-ahead. The meter reports the peak before the
ceiling and the real output peak separately. With no voice and no tail the output is exactly `+0.0`. A non-finite
sample (never produced by admitted input; `faults` stays 0 in every test) is replaced by silence, the voices are
cleared and the fault is counted.

## How it is computed, and what that costs

One 4096-point sine table (plus a guard point), linear interpolation, worst error `2.9e-7` (−130 dB), built once at
preparation. The mask's raised cosine and the pan law read the same table. Measured against the exact-sine oracle the
whole engine differs by less than `3e-6` (about −110 dB) in every scenario tested, including sweeps and both LFOs at
their limits.

Semantically equivalent optimizations, each checked against the oracle and by `set_table_caching(false)`:

* The tree, its level sums, the pans and the phase offsets are shared by all voices and recomputed only on samples
  where their inputs changed.
* A voice recomputes its 63 increments and amplitudes only on samples where the shared tables, its (bent)
  fundamental or its depth changed.
* Only partials with a non-zero amplitude are evaluated; all 63 phases advance regardless.
* The phase wrap `x − floor(x)` is written with the 2⁵² rounding idiom, exact, because a float-to-integer cast
  saturates and is slow in this loop on baseline x86-64.

Hard bounds per sample: 12 smoothing steps, 2 sines, at most 126 tree updates and 126 pan cosines, 16 bend steps,
16 × (63 phase advances + at most 63 table reads + one envelope step), 16 tail steps. Per event: at most one pass over
the 128-entry ledger and the 16 voices. Nothing recurses and nothing grows.

Measured cost: `docs/verification/bench.md`. On the development machine (i7-12650H under WSL2, 48 kHz, 128-frame
blocks, 16 voices × 63 partials all sounding): mean 15 % of the block time, p99 22 %; with both LFOs moving every
table every sample: mean 24 %, p99 32 %. The amplitude floors of "Denormal safety" did not change the mean (about
390 µs per block before and after).

## Denormal safety

Two floors keep subnormal numbers out of the voice loop (TDD MB-06). They were added after a review showed that
Decay gliding to 0 with all levels open leaves the level-5 weights, `(decay/2)^5`, between 1e-38 and 1e-45 (subnormal
in `f32`) for about 2000 samples, 32 partials per voice.

* `params::TINY = 1e-30`: a parameter value, velocity or pitch bend of smaller magnitude is exactly 0 where it enters
  the instrument (`sanitize_plain`, state parsing, note-on). With control smoothing ending at a distance of 1e-9, no
  `f64` product in the tree math can then underflow.
* `voice::QUIET = 1e-20` (−400 dBFS): a tree weight, a depth gate, a velocity gain or a per-channel partial amplitude
  below it is exactly 0, and a partial with nothing on either channel is left out of the sum. This is not a quality
  reduction: such a partial is some 250 dB below the resolution of the 32-bit output, and against the exact model the
  error stays at the size it had (`mb06_realtime`). Its phase still advances like every other partial's.

## Accepted limitations

1. **Modulation sidebands.** The mask bounds *where partials are*, not the spectrum of a partial that glides. Ratio
   automation, the ratio LFO and pitch bend frequency-modulate partials; their sidebands can reach above 0.48 fs and
   fold. Rates are bounded (LFO ≤ 10 Hz, 10 ms control smoothing, no audio-rate modulation), and the measured
   residual in the worst sweep tested is below −110 dBc (`mb02_pitch_alias`). This is not claimed to be zero.
2. **Level steps when depth or decay change** are smoothed, but the normalizer makes every partial's level depend on
   depth and decay: opening a level makes the existing partials slightly quieter.
3. **Loudness.** One voice is deliberately quiet (fixed headroom); loud dense chords reach the soft ceiling, which
   shapes peaks audibly. There is no compressor and no automatic level compensation.
4. **Cross-platform bit identity is not promised.** Within one build the output is bit-reproducible. Between
   platforms the standard library's `sin`, `exp` and `powf` may differ in the last bit; the documented tolerance for
   cross-build comparison is peak ≤ 1e-6 and RMS ≤ 1e-7.
5. **Single precision output path.** Amplitudes, table values and sums are `f32`; phases and all control math are
   `f64`.
