# MANDELBROT — Technical Design Document and Acceptance Contract
**Version:** 1.0 (design) · **Target:** 0.1.0 · **Date:** 2026-12-11  
**Product:** Mandelbrot, a recursive spectral synthesizer  
**Proposed repository:** `leo-aa88/mandelbrot` (independent of both rawDAWg and Event Horizon)  
**Platforms:** Windows x64 (MSVC), Ubuntu x86_64 (22.04 minimum) · **Formats:** CLAP, VST3  
**License:** AGPL v3, same license text and `AGPL-3.0-or-later` expression as Event Horizon.

This is the implementation and review contract, not a feature wishlist. Requirements and acceptance IDs are normative. Architectural details explicitly called illustrative may be adapted without weakening a requirement. Proposed identity and publisher strings are for the owner's confirmation before publication. No release, tag, remote write or modification of another repository is authorized by this document.

## 1. Product thesis

A playable instrument in which a few mathematical rules generate a hierarchy of oscillatory components. A musician shapes a whole spectrum by changing recursion, frequency scaling, branching and decay, rather than editing dozens of independent harmonics. At one extreme: organic harmonic timbres. At the other: glass, bells, inharmonic metallic tones and evolving alien instruments.

Mandelbrot generates sound; Event Horizon transforms sound into space. They must work together via normal host routing with no coupling. rawDAWg already provides additive/FM/subtractive synthesis, randomization, Evolve and morphing. Rebuilding those generic tools is not the selling point. The distinctive feature is a continuously controllable, branching, finite self-similar spectrum with expressive motion. The name is a mathematical theme, **not** a claim that v0.1 computes the complex Mandelbrot set or a genuinely infinite fractal.

### Scope of 0.1
- A single recursive additive engine, two-branch topology, continuous branch mix and fractional depth; deterministic, phase-continuous changes.
- 16 polyphonic voices, 63 candidate partials per voice (depth 0–5), expressive velocity, pitch bend, sustain, per-note identity where provided, ADSR, two focused LFOs, stereo distribution, safe output and real-time metrics.
- Embedded native editor, generic host parameters, state/presets, ≥12 factory presets, waveform and spectrum plots tied to real synthesis, and clear operating limits.
- Ordinary CLAP and VST3 instrument binaries for both platforms, end-to-end tests, independent rendering tools, reproducible packaging, CI and release automation.

Explicitly **not** in 0.1: genetic breeding/evolution, arbitrary DSP graphs, user scripting, fractal image sonification, Mandelbrot/Julia escape-time algorithms, Cantor or chaotic synth modes, PCM sampling, external audio inputs, built-in reverbs, filters, delay, sequencers, multitimbral engines, MPE/per-note expression beyond the supported note lifecycle, AU/AAX/LV2/VST2, standalone DAW, macOS, native Wayland, cloud services, paid features, or runtime dependency on another project. Do not implement these behind experimental flags. Consider future algorithms only after listening proves the core musically valuable. Do not call this a generic additive synthesizer with a decorative fractal visualizer.

## 2. Reference repository and invariants

Use these as read-only references (current main read 2026-12-11; record actual commit SHAs at implementation start):
- [Event Horizon README](https://github.com/leo-aa88/event-horizon/blob/main/README.md), [AGENTS.md](https://github.com/leo-aa88/event-horizon/blob/main/AGENTS.md), [CONTRIBUTING.md](https://github.com/leo-aa88/event-horizon/blob/main/CONTRIBUTING.md), [PROGRESS.md](https://github.com/leo-aa88/event-horizon/blob/main/PROGRESS.md).
- [CI](https://github.com/leo-aa88/event-horizon/blob/main/.github/workflows/ci.yml), [Release](https://github.com/leo-aa88/event-horizon/blob/main/.github/workflows/release.yml), [Dependabot](https://github.com/leo-aa88/event-horizon/blob/main/.github/dependabot.yml), [Cargo](https://github.com/leo-aa88/event-horizon/blob/main/Cargo.toml), [toolchain](https://github.com/leo-aa88/event-horizon/blob/main/rust-toolchain.toml).
- [rawDAWg plugin API](https://github.com/leo-aa88/rawDAWg/blob/main/docs/PLUGIN_API.md), [known host findings](https://github.com/leo-aa88/event-horizon/blob/main/docs/verification/rawdawg-host-findings.md).

**Boundary:** No rawDAWg or Event Horizon changes, code dependency, shared runtime, native IDs or host-specific branches. Reuse the repository *conventions* and compatible infrastructure patterns; write Mandelbrot-specific DSP and instrument adapters. Owner-authorized reuse of boilerplate from Event Horizon must preserve notices and attribution. Never copy rawDAWg code. Keep both reference repositories read-only. If a reference host fails, document a minimal standard-plugin reproduction and keep developing independently.

**Invariants:** finite bounded output for every admitted event/parameter sequence; no RT allocations or frees, locks, blocking, logging, formatting, I/O, panic or thread creation; bounded per-sample and per-event work; one source of parameter/state/DSP truth; deterministic for the same seed, initial patch, event timeline and sample rate, irrespective of host block partition (same target/build); complete and ordered note lifecycle; no silent degradation, false capabilities or invented evidence; stable identity/schema across releases.

## 3. Mathematical engine (MB-01, MB-02, MB-03)

### 3.1 Fixed binary spectral tree

Let a held note's fundamental be f = 440 × 2^((m − 69 + bend)/12), with MIDI pitch m, bend in semitones. Define dimensionless partial multipliers q and nominal nonnegative gains w. Each node has a stable binary heap index i (root 0; children 2i+1 and 2i+2), level n and path. Parameters r (scale), δ (offset), b (branch mix), a (decay):

```text
q[0] = 1, w[0] = 1
left:  q[2i+1] = r*q[i]        w[2i+1] = a*(1-b)*w[i]
right: q[2i+2] = r*q[i] + δ    w[2i+2] = a*b*w[i]
```

Evaluate levels 0–5 inclusive, at most 63 nodes. With b=0, the left spine is the familiar finite sum of sinusoidal terms at f*r^n weighted a^n. With b>0 and δ>0, affine branching yields distinct intermediate partials; some may coincide, particularly at special ratios/offsets. Their phase-coherent sum is deliberate; do not silently detune, invent extra energy or count duplicate frequencies as distinct audible peaks. δ=0 remains a valid degenerate case.

For effective depth D ∈ [0,5], gate each level by g(n,D)=clamp(D−n+1,0,1), except root g=1. At D=0 only root is heard; D=1.5 adds a fully weighted first level and half of level two. Multiply nominal gain by g and the frequency mask below. Fractional depth permits smooth automation and velocity/LFO modulation. Keep the entire fixed tree even when depth/mix is zero; no signal graph allocation/rebuild in process.

Examples (before normalization and phase/panning):
- r=2, b=0, a=0.5, D=3: (q,w) = (1,1), (2,.5), (4,.25), (8,.125).
- r=2, δ=1, b=.5, a=.6, D=2: level 1 q=2,3 each w=.3; level 2 q=4,5,6,7 each w=.09.
- r=1.618…, δ=.37, b=.5: an inharmonic family; never force it into a single repeating fundamental-period wavetable.

### 3.2 Oscillators and motion

Each candidate partial has its own double-precision normalized base phase φ, advanced by instantaneous nonnegative f*q/fs modulo 1, at every active voice sample, including muted candidates. On note onset start base phases at zero. The output oscillator is sin(2π(φ + dispersion*offset[i])), with a deterministic fixed path-hash offset in [-.5,.5] cycles (root offset 0). Document exact stable hash/integer-to-float mapping; do not use platform-dependent randomized hashing. Dispersion is smoothed and alters the phase offset rather than resetting the base phase. A single shared precomputed sine table (≥4096 points plus interpolation; allocate at preparation) or measured equivalent is acceptable. No sin calculation for every partial/sample if it fails CPU target. No pitch jumps from phase resets during controls or bend. Frequency/gain tables derive from the exact smoothed shared r, δ, b, a at each rendered sample; no unbounded background task, no block-size-dependent interpolation or stale patch-plan delivery. Optimize invariant computations, but preserve sample-timeline semantics.

For each voice, voice-local depth and frequency mask choose effective contributions, and the stereo sum multiplies ADSR, velocity amplitude, output gain and gain staging. Define mask band in normalized frequency x = f*q/fs: 1 for x ≤ .40, raised-cosine taper from 1 to 0 over .40–.48, zero for x ≥ .48. Keep phases advancing for muted high components without evaluating sine. This mitigates aliasing from high partials; fast frequency/phase modulation produces sidebands, so do not claim ideal mathematical alias elimination. Proof/test includes swept controls and high notes. Ratio/depth LFO speeds and smoothing are bounded; no audio-rate FM in v0.1.

Normalize per voice by max(1, sum of w*g BEFORE Nyquist mask). The recurrence gives total nominal level weight a^n, so the division is stable across branch mix and prevents recursive energy explosion. Do not renormalize after frequency masking (which would boost highs/alter loudness as components disappear). Use pan p in [-spread,+spread] from stable signed path values (root centered); equal-power L/R (cached/math lookup), apply before summation. At spread 0 L=R exactly. Note that equal-power centered root is −3 dB each side.

No added latency or lookahead. Default output gain −12 dB and fixed polyphonic headroom (1/4 per voice, documented so single notes are quieter than many notes); apply bounded zero-latency soft ceiling only near full scale (e.g. linear below |x|=.85, monotonic exponential knee asymptotic to .99; continuous value and slope, odd symmetry). Track pre-ceiling excursions and actual output peaks separately. Output silence is exact with no active voice/steal tail. No compressor/limiter lookahead or hidden voice-count-dependent normalization. NaN/Inf in incoming controls must be ignored; finite out-of-range values clamp for automation and reject for state. Validate at adapters and core. Non-finite internal sample is a fault, zero it and increment a finite atomic fault counter; test clean inputs never hit it.

### 3.3 Modulation and musical parameters

Single authoritative parameter schema: stable numeric IDs below, keys, units, linear/log mapping, defaults, range, parse/format, flags, smoothing and applicable scope. VST3 normalized mapping and CLAP plain values derive from it. Automatable except read-only telemetry and preset metadata. Log mapping for envelope times and LFO rates; remaining continuous parameters linear. All float targets finite and clamped. Do not repurpose IDs. Host automation and GUI base values update the same schema; modulation is internal, never writes base parameters or echoes automation.

| ID | Key | Range | Default | Unit / interpretation |
|---:|---|---|---:|---|
| 100 | depth | 0–5 | 3 | levels; fractional allowed |
| 101 | ratio | 1.10–3.00 | 2.00 | frequency multiplier |
| 102 | offset | 0–1.50 | 1.00 | dimensionless affine offset |
| 103 | branch_mix | 0–1 | .50 | child weight split |
| 104 | decay | 0–.90 | .55 | per-level amplitude multiplier |
| 105 | dispersion | 0–1 | .15 | phase-offset scale |
| 106 | spread | 0–1 | .30 | stereo width |
| 107 | gain_db | −36–0 | −12 | dB |
| 108 | attack | .002–4 | .02 | seconds |
| 109 | decay_time | .005–4 | .25 | seconds; ADSR decay (no hold stage) |
| 110 | sustain | 0–1 | .75 | linear amplitude |
| 111 | release | .005–8 | .35 | seconds |
| 112 | velocity_amp | 0–1 | .70 | amplitude sensitivity |
| 113 | velocity_depth | 0–5 | 1 | levels; positive extension |
| 114 | ratio_lfo_rate | .05–10 | .20 | Hz |
| 115 | ratio_lfo_amount | 0–.8 | 0 | dimensionless bipolar |
| 116 | depth_lfo_rate | .05–10 | .35 | Hz |
| 117 | depth_lfo_amount | 0–3 | 0 | levels bipolar |

Smooth ratio, offset, branch mix, decay, depth, dispersion, spread, gain and modulation rate/amount with a specified sample-rate-correct 10 ms one-pole time constant; initialize immediately from patch on prepare/reset, advance even during silence. Sustain target smooth 10 ms during sustain. Envelope stage durations latch at stage entry (automation applies to the next entry); finite sample count = max(1, round(seconds*fs)). Linear attack from 0 to 1, decay 1 to sustain target latched at decay entry, sustain tracks the smoothed current level, release from exact current amplitude to 0. Define continuous handoff (including sustain change during decay) and document exact endpoints/test them. Voice velocity fixed at note-on, mapped [0,1]; amp factor = 1−sensitivity + sensitivity*v; effective depth = clamp(smoothed depth + velocity_depth*v + depth_lfo_amount*sin(phase),0,5). Set velocity_depth=0 for strict depth-zero test. Both LFOs are instance-global free-running from phase zero on reset, advance every sample while processing, including silence; no sleep that stops their timeline. Effective ratio = clamp(smoothed ratio + ratio_lfo_amount*sin(phase),1.1,3). No tempo sync, transport dependency or external modulation matrix. Channel pitch bend ±2 semitones fixed; bend smooth ~5 ms without resetting phases; no RPN range negotiation. Document MIDI capability limits honestly.

## 4. Voice lifecycle and instrument contract (MB-04, MB-05)

No audio input; one MIDI/note input; stereo f32 output, no sidechain, no f64 unless implemented and tested. Accept 44.1, 48, 88.2, 96, 176.4, 192 kHz (also any finite rate within [32k,192k]); max callback 8192 frames with actual zero-to-max; fail unsupported sample rate/layout/preparation cleanly. A zero-frame flush handles permitted parameter events without generating samples. Fixed maximum voices = 16. 16 channels; CLAP note-address port/channel/key/note_id including valid wildcard matching for release/choke, VST3 note ID and channel/pitch or documented protocol fallback, MIDI1 channel/key without ID (FIFO same-key overlap). Distinguish identical notes from distinct provided IDs; never release another channel or a newly stolen note due to a late stale note-off. Non-ID overlapping notes require a fixed bounded ledger of logical note-ons (including stolen ones) with FIFO releases; specify overflow as explicit channel panic/reset before accepting a new note with a diagnostic, not silent misrouting. Standard note-on velocity zero semantics for MIDI1; honor native dialect semantics separately.

Allocation: idle first, then quietest released voice (stable tie oldest), then oldest active voice; monotonic bounded age/order counter with safe wrap policy. Each voice has preallocated short de-click steal tail from last per-voice stereo sample, 64 samples fading to zero (if stolen again during fade, combine current tail and last sample in a bounded slot without history growth); document audible limitation under extreme stealing. New note starts attack; voice slot reuse does not inherit phase/envelope or note identity. Release begins at current amplitude, exact zero at end, no stuck voice. Sustain CC64 per channel (threshold >=64) defers key releases; pedal-up releases only held-but-key-up notes of that channel. CC123 releases notes respecting sustain; CC120 immediate channel choke with bounded declick; CC121 resets supported channel controllers with release of deferred notes as appropriate. CLAP native note choke must not leave held state; reset clears all voices, tails, controllers, ledger, ages and phases. Send CLAP NOTE_END when a voice actually ends/stolen for host bookkeeping, respecting output-event refusal with a bounded policy; do not emit fabricated note ends or advertise unsupported poly modulation. VST3 use defined event bus and standard IMidiMapping controller parameters when applicable for pitch bend, sustain and channel modes; non-patch controller mapping IDs in separate stable range, not serialized as patch settings. Document host API limitations, test real mapping end-to-end. No per-channel MIDI state leaks between instances.

Events processed at sample offsets before corresponding sample in stable arrival order for ties (within each format's ordering contract; define deterministic merge of VST3 note events and param queues, document tie policy and compare equivalent sequences). Process note releases, controller transitions and automation even when saturated; never truncate arbitrary prefixes of events. No unbounded sort/allocation: stream sorted protocol events; merge finite schema queues with bounded cursors. Document event count admission limits per block (e.g. 4096 total events, including automation) and malformed/oversize failure policy: fail closed to silence with reset all note ownership and report a diagnostic, consume/validate base patch according to documented convention; no backlog that silently loses note-offs. For normal admissible timeline, partition invariance is required; overflow is an explicitly exceptional input. No host processing calls from GUI while holding a lock, no feedback loops.

## 5. Architecture and real-time contract (MB-06)

```text
 shared editor ─── HostPort / gestures / telemetry ─── CLAP adapter
             ╲                                    ╱
              └──── shared parameters/state ─────┤
                   mandelbrot-core               ├── VST3 adapter
                   Engine / DSP / voice bank     │
                   analysis / presets            └── xtask renderer and tests
```

Cargo workspace, resolver 2, Rust edition 2021, pinned Rust 1.99.0 (reference toolchain; confirm available before implementing, record an ADR for any required change), workspace version 0.1.0, publish=false. Keep core `#![forbid(unsafe_code)]`; adapters/window plumbing only justified unsafe with SAFETY comments and deny undocumented_unsafe_blocks + unsafe_op_in_unsafe_fn. Exact crate versions (`=`), crates.io only, committed lockfile. Reference stack: clack-plugin/host/extensions, vst3 bindings, egui + egui-baseview + baseview (OpenGL) + raw-window-handle; serde/serde_json float_roundtrip, hound for offline WAV. Follow tested reference versions where applicable, add note-port features as needed. Read actual installed APIs; no invented symbols. No generic framework, JUCE, dependency DSP engine or webview. Exclude unused deps. Audit licenses with cargo-deny and cargo-about; regenerate notices and pin Actions/tool downloads by commit/hash. Incompatible or additional copyleft dependencies require owner review; do not silently accept.

Core modules: `params`, `state`, `presets`, `spectrum` (scalar tree math incl analytic visual snapshot), `osc`, `envelope`, `voice`, `midi`, `engine`, `rt`, `analysis`. `prepare` non-RT allocates fixed-capacity arrays, LUT and transport; `process` uses caller buffers/events and preallocated scratch; `reset` bounded no alloc/free. No dynamic DSP tree generation needed: fixed topology, analytic per-sample recurrences. Share computed multipliers/gains/pans across voices when identical; vectorize/optimize only after measurement. Hard bound 16*63 candidate voices per sample plus 16 declick tails, 63 common tree entries, fixed schema event handling, O(1) telemetry per block; no arbitrary recursion or crossfade doubling voice banks. Record actual algorithm cost and upper bounds.

Thread communication: a single-writer sequence-aware bounded mailbox for complete validated state snapshots, atomics for current parameter readback/telemetry, bounded ordered editor queue with explicit full behavior (coalesce only replaceable values, preserve gesture pairs or reject with visible status). State restore transitions must not allow queued pre-restore edits to resurrect stale values; define revision and exact ownership. A validated snapshot applies at deterministic process boundary, reset voices/controllers/phase and fade or explicitly document transport discontinuity; snapshot copy preallocated; no audio thread drops of heap ownership. Host state save/control calls non-RT; serialize consistent coherent snapshot, reject invalid docs atomically without changing patch. Do not acquire GUI/host locks from process. RT load callback must have correct thread annotations and no unwinding.

## 6. Host adapters, native editor and state (MB-07–MB-10)

### 6.1 Stable identities
Proposed values, freeze and record in ADR 0001 before first release:
- Display: Mandelbrot; vendor `leo-aa88`; CLAP ID `com.leo-aa88.mandelbrot`; instrument/synth/stereo categories (not effect).
- VST3 processor class ID `7F68D91F9BEB4C7292F650C3A016EF83`; controller `27C5C6402B5141BDB621C5CE6E5AABC0`; canonical byte ordering documented, verify not reused in references.
- `mandelbrot-state` version 1 and `mandelbrot-preset` version 1, suffix `.mandelbrotpreset`. Initial version 0.1.0; stable IDs even when product version changes.
- Bundle names `Mandelbrot.clap`, `Mandelbrot.vst3`; package `mandelbrot-<version>-<linux|windows>-x86_64`.

CLAP: real exported entry/factory, activation/start/stop/deactivate/destroy, audio ports/no input, note port native CLAP + MIDI1 dialect, parameters, state, latency=0, finite tail or conservative status as contract allows, embedded GUI, timer notifications/thread checks when available. Remain processable during silence due to free-running LFOs; do not report SLEEP incorrectly. Correct note-end and event output semantics, state flush and main-thread callbacks. CLAP event priority/offset tests.

VST3: real factory + component/processor/controller and IPlugView, event input and stereo output, valid bus arrangements and symbolic sample size negotiation, setup/active/processing lifecycle, sample-offset param queues, controller mapping, component/controller state sync, proper reference counts, silence flags based on actual rendered samples, latency=0, conservative finite release tail (8s + steal-tail allowance when no notes held), held notes/pedal not finite tail claim. No audio input, no fake host bus, no undocumented callbacks. Guard FFI and document pointer/size/lifetime assumptions. Use official ABI and validate both real binaries. Unsupported extensions clearly not advertised.

### 6.2 UI

Designed as a musician's instrument, not a programming console. Dark native editor with resizable layout (target 900×600, min 700×480; responsive to DPI). One screen: header preset selector previous/next, save/load, master gain and real peak/protection indicators. Central split: **live spectral tree** with levels and weighted branches + **linear/log spectrum** with frequency vs amplitude, and a short waveform display of actual synthesized steady-state model at selected reference note or last note (clearly labeled model vs actual output; never imply periodicity for noninteger ratios). Highlight masked partials and audible count, show current depth, ratio and fundamental. Actual buffered audio scope/meter via decimated preallocated snapshot optional; if implemented label accurately. All visuals use real engine parameters and math, not independent random decorative graphics. At silence show patch preview with A4; during playing show last active fundamental and effective controls using coherent telemetry. Bounded snapshot rate ≤30 Hz, editor never controls processing clock.

Primary controls: Depth, Ratio (quick picks 1.5, φ≈1.618, 2, 3), Offset, Branch Mix, Decay, Dispersion, Spread. Visible compact ADSR. Advanced disclosure: velocity amplitude/depth, LFO rates and amounts; all parameters accessible in generic host UI. Tooltip units and audible ramifications. Keyboard accessible and readable; no animation that obscures labels, no fake/missing controls. Host parameter begin/set/end gestures exactly once per gesture, programmatic state/automation refresh without loops. Persist patch only, not editor dimensions in host state unless justified. Embedded editor Linux X11/XWayland and Win32 via reference OpenGL stack; fails safely without valid display and retains audio, parameters, state. Handle host parent destruction, repeated open/close and resize, DPI, no crash/hang. Avoid code paths specific to rawDAWg. Native plugin host keyboard passes note events; editor need not provide its own MIDI keyboard.

### 6.3 Presets/state
Versioned bounded UTF-8 document (≤64KiB accepted), strict schema, exact float round-trip, stable keys and all defaults; validate full document before commit, reject unknown schema/version, missing/duplicate required keys, nonfinite/out-of-range, oversize/truncated/malformed content (define unknown-key policy; prefer reject v1). No live notes, phases, LFO runtime, host controller values or external assets persisted. Preset document adds display name with Unicode and bounded UTF-8 length (≤128 bytes); validate filenames and portable path safety, user-selected file save atomic where OS permits. Host state is self-contained and format-portable as core bytes. Same state and deterministic event sequence yield same sound; plugin state restore resets performance state as specified. User presets user directory with no admin permissions; never silently replace existing presets. No random generation at load or runtime.

≥12 curated factory patches with fixed parameter data; all exposed in editor, reproducible:
1. Pure Origin — root-only sine (depth=0, velocity_depth=0, LFO amounts=0).
2. Harmonic Ladder — r=2, left spine.
3. Golden Spiral — phi ratio, nonzero offset, gentle motion.
4. Obsidian Bell — inharmonic attack/decay.
5. Glass Cathedral — bright branching, long release.
6. Fractal Reed — integer ratios, asymmetric split, expressive depth.
7. Binary Organ — harmonic r=2, δ=1.
8. Iron Bloom — dense short envelope.
9. Astral Dust — slow LFO changes, high dispersion.
10. Hollow Signal — sparse partials and restrained stereo.
11. Alien Choir — wide, slow attack, moving density.
12. Singularity — extreme but safe branch depth/decay.
No presets that require Event Horizon. Provide exact factory data and listening fixtures with note/octave/chord instructions; verify diversity quantitatively AND audition manually before claiming musical quality.

## 7. Verification matrix (acceptance contract)

Every automated test runs production code, asserts behavior (not just no crash), includes positive and negative cases; test real adapters via dynamic loading. Use measured evidence, clean logs, timestamps, source SHA, platform, sample rate, block sizes, exact commands + exit status. For all primary audio tests vary 44.1/48/96/192k and callback partitions 1, 17, 64, 128, 257, 1024, 8192 where feasible. Compare sample-timeline equivalent runs bitwise within same build/target; if library/platform math differs document tolerance (e.g. peak absolute ≤1e−6 and RMS ≤1e−7 for cross-build comparison); never reduce thresholds to hide bugs. Tests below include deterministic seed/event generation.

| ID | Required evidence |
|---|---|
| MB-01 Spectral math | exact known tree examples above; depth/branch extremes, fractional level propagation, gain conservation, bounds all admitted parameter ranges; collisions accounted for; reference sine at depth zero. |
| MB-02 Pitch & alias behavior | steady-state FFT/Goertzel using coherent windows or explicit window/tolerance: f0 and predicted partials at 48/96k within one bin, normalized gain within 1 dB in unmasked isolated partial cases; no unexpected strong peaks (unmodulated, −60 dBc target away from predicted lobes); masked above .48*fs contributions zero and test high notes/ratio sweep with reference oversampled analysis; document modulation residual instead of claiming perfect alias elimination. Verify frequency accuracy across MIDI range and no pitch folding. |
| MB-03 Motion & stereo | automation across depth, ratio, decay, dispersion, spread without phase reset; per-sample timeline test and monotonic bounded fade at depth transitions; LFO rate/amount and velocity direction, spread 0 exact L=R, nonzero spread changes stereo, no discontinuity from block boundaries. |
| MB-04 Notes & voice ownership | simultaneous 16, 17+ steal and same-key/channel/note-ID overlaps, stale release, sustain up/down, CC120/121/123, choke, ledger saturation, reset, dual instances, voice release during seek/stop/host reset, exact zero after 8s+tail when all keys/pedal released. Prove note ownership and priority, not merely audio present. |
| MB-05 Timing & API | offsets at 0/last sample, ties, zero flush, irregular blocks, dense valid events, malformed/out-of-range/overflow policy, sample-rate changes after deactivate, pitch-bend and sustain at real ABI boundaries. Same canonical event timeline produces same sound (except explicitly exceptional overflow). |
| MB-06 RT & safety | counting allocator catches alloc AND dealloc in engine and adapters for automation, 16 poly, 63 partials, voice stealing, saturation and reset; static review of all RT callees; randomized adversarial event and parameter sequences, finite peak ≤.99 (+ float epsilon), clean-input fault count 0, exact silence idle, no denormal stall, no unbounded queues. |
| MB-07 Patch/state | roundtrip every param and preset, byte schema identity, cross-format bytes, corrupted/truncated/oversized/duplicate/missing/out-of-range rejection without changes; concurrent editor/automation/load epochs and gestures; old queued edits cannot override new restore. |
| MB-08 Editor | egui_kittest actual pointer/keyboard edits, preset selection/save/load, all parameters reachable; visual model checks against spectrum math; real telemetry, keyboard access, narrow layout and DPI screenshots; gesture count, restore/automation sync and queue saturation; no fake controls. |
| MB-09 CLAP ABI | dynamic load actual built cdylib through clap_entry, descriptor/IDs, instrument/no input + stereo out, note port dialects, native and MIDI1, parameters/automation, state, note-end, lifecycle/reset, tails/status, render vs core, real X11 and Win32 editor parent lifecycle; counting allocator across process. |
| MB-10 VST3 ABI | actual bundle factory GetPluginFactory, processor+controller identities, event input/stereo out, note events, MIDI controller mapping, normalized param sample offsets, sample-size/layout rejection, state handoff, silence/tail/latency and lifecycle; render vs core; actual IPlugView embedding on both platforms. |
| MB-11 Performance | release benchmark 48/96k, 64/128/512 blocks, single/16 voices, depth 0/5, LFO motion and dense automation. Record machine/CPU/compiler, mean/p50/p95/p99/max processing time, deadline fractions and active/masked counts. Target on a documented modern x64 physical owner machine at 48k/128 and 16 voices depth5: p99 ≤50% of 2.667ms buffer, max <100% during 10 min controlled benchmark; 30min soak with no invariant violation. Shared CI benchmark informational, real device xrun gate manual. No arbitrary hidden quality reduction. |
| MB-12 Musical quality | render 12+ preset fixtures at 48k incl note, chord, velocity contrast, bend, and automation motion; WAV peak/RMS and spectral metrics, manifest/hashes; manual listening not automated. Owner judges audible distinction from plain additive ladder, pitch usability, transitions, no unexpected clicks, musical utility with Event Horizon. |
| MB-13 Distribution | both OS native release packages, correct bundle paths and architecture, license/notices/install/checksum, install/rescan from scratch user path, unpack archive and load both real formats, verify exact version and known note/control/state render against core. Wrong version/missing file/corrupt checksum fails closed. |
| MB-14 Hosts/validators | clap-validator and pluginval pass where available, Steinberg VST3 validator separately; real independent host(s) per format/OS, rawDAWg reference journey scan/instrument/MIDI/sustain/automation/state/editor/record/playback/export, then route to Event Horizon. Document verified host/version, paths, logs; validator isn't real-host evidence. Host limitation captured separately. |
| MB-15 Repository/release | clean checkout/build locked on both OS, fmt/clippy/tests/ABI/packaging CI, license audit and notices, all OSS docs/templates, Dependabot YAML, dry-run release after green CI on exact commit, no tag or release made by dry run, version stamping and archive tests. Test script failures inject stale/wrong CI, malformed tag, bad lock diff, missing files/corruption. |

Mutation-check critical tests: break frequency scale, branch split, taper, depth gate, note identity, sustain scope, steal ordering, event offset, RT allocation, state atomicity, schema/ABI version, idle silence/ceiling, and release guards one at a time. Confirm intended assertion fails and restore (clean diff). Record mutation command and outcomes, never count unrelated compilation errors as detection. Add regression tests for any review-reproduced failure.

Known reference limitation: Event Horizon's host finding confirmed rawDAWg offline export at SHA 26876b0… omitted third-party plugins; re-evaluate current host with standard reproduction, do not infer exact instrument behavior from effect-only evidence. Do not patch rawDAWg in this project or claim offline export passed if omitted. Validate Mandelbrot offline through own core renderer and an independent host with real plugin export. If a host gate is blocked, document minimal reproduction and continue independent tests. Re-run native Windows device/UI and listening on real hardware before declaring release-quality. Windows cross-check under WSL is not native MSVC CI. Record hardware, OS, drivers, sample rate/buffer and callback load/dropouts.

## 8. Repository, workflow and distribution (MB-13, MB-15)

Mirror Event Horizon's maintainable structure, not its effect-only DSP or adapter semantics:
```text
mandelbrot/
  Mandelbrot-TDD.md       # exact design contract, preserve
  README.md LICENSE CONTRIBUTING.md CODE_OF_CONDUCT.md SECURITY.md
  AGENTS.md CLAUDE.md PROGRESS.md CHANGELOG.md THIRD-PARTY-NOTICES.md
  Cargo.toml Cargo.lock rust-toolchain.toml rustfmt.toml deny.toml
  about.toml about.hbs .gitignore .cargo/config.toml
  .github/workflows/{ci,release}.yml
  .github/dependabot.yml
  .github/ISSUE_TEMPLATE/{bug,host-compatibility,feature,question,...}.yml
  .github/pull_request_template.md
  crates/{core,editor,clap,vst3}/
  test-support/
  scripts/mutation_check.py
  xtask/
  docs/{USER_GUIDE,IMPLEMENTATION_PLAN}.md
  docs/adr/0001-scope-identities-license.md
  docs/adr/0002-invariants-failure-model.md
  docs/adr/0003-spectral-engine.md
  docs/verification/{README,acceptance,hosts-and-validators,rawdawg,
                      rawdawg-host-findings,bench,mutation,listening-manifest}.md
  docs/verification/{logs,screenshots}/
```

Naming may be adapted to match reference exactly. `CLAUDE.md` imports AGENTS.md; no conflicting duplicated agent instructions. README includes purpose, screenshots only real, CI/release/license badges, support matrix, install paths, build/test commands, sound design and known limitations, progress and user guide. OSS docs mirror Event Horizon policy but use correct repo/name/links; no unsupported claims or fictitious contact details. Security policy uses GitHub private vulnerability reporting if enabled, honest fallback. AGPL full text and expression as reference; don't modify copyright/legal publisher without owner decision. Third-party notices generated from exact locked graph and policy. No fabricated release assets/licenses.

### Commands and packaging
Provide cargo xtask alias and real commands (document precise flags):
- `cargo xtask render --preset "Golden Spiral" --input chord --seconds 10 --out golden.wav`: explicit event scenario or documented MIDI/event fixture, finite release, deterministic 32-bit float WAV; no audio device, real core engine.
- `cargo xtask listen --out artifacts/listening`: all factory presets and motion/velocity/pedal/steal cases, manifest with patch+note timelines, sample rate, RMS/peak, hashes.
- `cargo xtask bench --out docs/verification/bench.md`, `cargo xtask soak --minutes 30`.
- `cargo xtask package`: build locked release, package correct standard CLAP and VST3 bundle with platform binary and metadata/resources as required; no test/GPU runtime DLLs.
- `cargo xtask install --from <directory>`: explicit user-level install, no admin, refuse overwrite without opt-in; verify checksums, never auto-run on developer machine.
- `cargo xtask abi-smoke --clap "<bundle>/Mandelbrot.clap" --vst3 "<bundle>/Mandelbrot.vst3" --expect-version <version>`: load actual packaged libraries, assert IDs/version/ports + play deterministic note, automation, release and state reload against shared engine; error if wrong shape/version or placeholder audio.

Package contents: `Mandelbrot.clap`, `Mandelbrot.vst3` standard bundle, `LICENSE`, `THIRD-PARTY-NOTICES.md`, `INSTALL.txt`, `SHA256SUMS` covering every payload file recursively with relative paths. Linux x86_64 `mandelbrot-<version>-linux-x86_64.tar.gz`; Windows x64 `mandelbrot-<version>-windows-x86_64.zip`; archive-level SHA256SUMS.txt. Install paths as Event Horizon: Linux ~/.clap and ~/.vst3, Windows %LOCALAPPDATA%\\Programs\\Common\\CLAP and VST3; supported host may use additional configured paths; no administrator. Packages unsigned; state so and defer signing/publisher choices.

### CI (same behavior as Event Horizon)
GitHub Actions `name: CI` on main pushes, pull_request, workflow_dispatch; read-only contents permissions, concurrency cancels stale checks. Ubuntu 22.04 x86_64 + Windows 2022 MSVC x64. Pin Actions to verified commit SHAs; copy current reference layout and adapt all names. Install actual native dev deps on Ubuntu, Xvfb/software GL for embed tests; Windows pinned version+SHA256 Mesa software OpenGL only for embedding tests (do not distribute it). Both jobs execute fmt, clippy --workspace --all-targets --locked -- -D warnings, all applicable workspace tests including real embedding and ABI, release build --locked, package, ABI smoke and checksum verification, informational short bench, upload artifacts. If Windows tests are split, ensure every test target actually runs; no glob accidentally excludes new regressions. Required display switches `MB_REQUIRE_DISPLAY=1` (missing display fails, local non-required skip printed NOT RUN and tracked as such). Ensure CI artifact paths derived from Cargo version, not hardcoded 0.1.0. Add license/source audit and notice freshness gate with pinned tools, no unauthorized license exceptions. No release unless the complete matrix for exact SHA is green.

### Release (same semantics as Event Horizon)
Copy/adapt actual `.github/workflows/release.yml` and xtask contract, not a superficial workflow that publishes untested builds. Preserve:
1. Manual workflow_dispatch semver patch/minor/major bump (default patch) + dry_run Boolean; tag push v*.*.* (validate exact semver incl prerelease suffix, reject invalid). No scheduled/push-main publication.
2. Resolve target commit and version from highest stable vX.Y.Z tag or workspace Cargo version if none; dispatch computes next bump, rejects existing tag; tag push uses tag version. Thus first dispatch patch from committed 0.1.0 gives 0.1.1; owner may explicitly tag v0.1.0 on a green SHA instead. Version job checks successful CI for **that SHA** (resolve annotated tag to commit), not merely any green branch. Prerelease flag correct. No commit to main.
3. Checkout exact immutable SHA/ref for both OS, no persisted credentials, pin toolchain. Stamp workspace package version in disposable runner copy; refresh only workspace package entries in Cargo.lock (validate graph, not only version-line text), fail if unexpected external dependencies change. Version reported by actual plugins, package directory/archive/name and notes must equal tag.
4. Build both packages; archive, unpack separate directory, verify every file and internal checksum, run real note-driven ABI smoke with expected version. Upload both artifacts; fail closed if any platform/build/test/hash missing.
5. Publish job only after all gates and not dry_run; only job has contents:write. Download both archives, generate SHA256SUMS.txt, release notes with installation and open gates, unsigned notice, publish release with artifacts and correct target tag/SHA. Manual dispatch creates tag only at publish step; tag-push path necessarily already has tag (do not promise it disappears on failure). No accidental tag overwrite; use concurrency and guard publish race. Dry run performs everything other than publish and creates no tags/releases. Verify this via workflow evidence on a green commit when authorized. Never dispatch real publish or push a release tag without separate user direction.

Dependabot v2 Cargo and github-actions weekly Monday, Rust PR limit 5, group minor/patch, deliberately coordinate editor stack (egui/baseview/egui-baseview/egui_kittest) and CLAP/VST3 ABI binding breaking/minor updates, pin Actions commit SHAs. Security settings separate owner-side configuration; don't falsely claim enabled. Update notices and run both OS tests after deps change. Use Event Horizon's `deny.toml` policy, inspect package graph before adding exceptions.

## 9. Implementation sequence and review boundary

Plan in docs/IMPLEMENTATION_PLAN.md and make small vertical slices; do not repeat rawDAWg's mega-PR incident. Each slice has a defined scope/invariants/failure model/limitations, regression tests, evidence and a small commit. Keep tests green where possible, no changes in reference repos:
1. Foundation/ADRs, schema, deterministic recurrence/oscillator and simple note render, core test and CLI fixture (MB-01–02).
2. Voice lifecycle, controller/timing, envelopes, modulation, stereo/protection, RT verification (MB-03–06).
3. State, factory patches, first listen set, real CLAP instrument+ABI tests (MB-07,09,12).
4. Shared editor wired through CLAP then VST3 component/controller and host mappings; finish identical core behavior and native embedding on both OS (MB-08–10).
5. Performance measurements, validation, compatibility journey, review reproductions, mutation tests (MB-11,12,14).
6. Final CI/package, license/OSS docs, release dry run (if authorized), audit acceptance matrix and clean checkout (MB-13,15).

Parallel platform testing within each slice, not postponing Windows until the end. If blocked, continue unrelated permitted work; mark PARTIAL, BLOCKED or NOT RUN and exact next command; don't quietly redefine requirements. Preserve TDD; propose explicit owner-approved amendment for changes. Ask owner only for irreversible/external decisions or real musical scope changes, keep independent work moving.

### Definition of done
All MB IDs addressed with evidence; automated and reachable core/ABI/UI/state behaviors verified, both formats and OS supported with genuine artifacts, no unresolved reproducible contract violation within scope, real-device/host/listening gates honestly open if environment cannot run them. A release-ready claim requires those manual gates, not just green CI. Deliver repo, exact commit, known limits, verified commands/results, release artifacts (where authorized), open gates and owner decisions. Never conflate implemented, tested, manually heard, and published.
