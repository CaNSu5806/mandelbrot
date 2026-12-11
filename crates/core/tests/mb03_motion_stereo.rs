//! MB-03: motion and stereo. Automation of every smoothed control without
//! phase resets, the depth fade, both LFOs, velocity, the stereo field, and
//! the absence of anything tied to block boundaries.

mod common;

use common::*;
use mb_core::analysis::{db, render, render_into, tone, Stereo, Timeline};
use mb_core::midi::EventKind;
use mb_core::params::{ParamId as P, ParamValues};
use mb_core::spectrum::NODES;

fn note_on(t: &mut Timeline, at: u64, key: u8, velocity: f32) {
    t.at(at, EventKind::NoteOn { channel: 0, key, note_id: -1, velocity });
}

/// Largest sample-to-sample step in either channel over `range`.
fn max_step(out: &Stereo, range: std::ops::Range<usize>) -> f32 {
    let mut worst = 0.0f32;
    for n in range.start.max(1)..range.end {
        worst = worst.max((out.l[n] - out.l[n - 1]).abs()).max((out.r[n] - out.r[n - 1]).abs());
    }
    worst
}

#[test]
fn automating_every_smoothed_control_never_resets_a_phase() {
    // The base phase of partial i after N samples is the running sum of its
    // increments, whatever else moved. Controls that do not change
    // frequency (depth, decay, branch mix, dispersion, spread, gain) leave
    // every phase exactly where an unautomated run has it.
    let fs = 48_000.0;
    let patch = flat_patch().with(P::Depth, 3.0).with(P::Ratio, 1.7).with(P::Offset, 0.4);
    let frames = 6_000;
    let phases_after = |extra: &dyn Fn(&mut Timeline)| -> [f64; NODES] {
        let mut t = Timeline::new();
        note_on(&mut t, 0, 60, 1.0);
        extra(&mut t);
        let mut e = engine(fs, &patch);
        let _ = render_into(&mut e, &mut t, frames, &[64]);
        *e.bank().voices[0].phases()
    };
    let reference = phases_after(&|_| {});
    for (id, from, to) in [
        (P::Depth, 3.0, 0.0),
        (P::Depth, 0.0, 5.0),
        (P::Decay, 0.55, 0.9),
        (P::BranchMix, 0.5, 0.0),
        (P::Dispersion, 0.0, 1.0),
        (P::Spread, 0.0, 1.0),
        (P::GainDb, 0.0, -30.0),
        (P::Sustain, 1.0, 0.2),
    ] {
        let got = phases_after(&|t| {
            t.ramp(500, 3_000, 7, id, from, to);
        });
        for i in 0..NODES {
            assert_eq!(got[i].to_bits(), reference[i].to_bits(), "{id:?} automation moved the phase of partial {i}");
        }
    }
    // Analytic check of the reference itself: partial i advanced by f·q_i/fs per sample.
    let tree = mb_core::spectrum::Tree::build(&mb_core::spectrum::TreeParams { ratio: 1.7, offset: 0.4, branch: 0.5, decay: 0.55 });
    for i in 0..NODES {
        let inc = hz(60.0) / fs * tree.q[i];
        let want = (inc * frames as f64).fract();
        let d = (reference[i] - want).abs();
        assert!(d.min(1.0 - d) < 1e-9, "partial {i}: phase {} vs {want}", reference[i]);
    }
    // Ratio and offset automation does move phases (it is frequency), but
    // the root, whose multiplier is always 1, is untouched.
    for id in [P::Ratio, P::Offset] {
        let got = phases_after(&|t| {
            t.ramp(500, 3_000, 7, id, id.desc().min, id.desc().max);
        });
        assert_eq!(got[0].to_bits(), reference[0].to_bits(), "{id:?}: the root's phase must not move");
        // The right child's multiplier is r + δ: both controls move it.
        assert_ne!(got[2].to_bits(), reference[2].to_bits());
    }
}

#[test]
fn automation_sweeps_match_the_reference_model_sample_for_sample() {
    // Every smoothed control swept at once while a chord sounds. Agreement
    // with the per-sample reference shows the smoothing law, the sample at
    // which each change lands, and phase continuity through all of it.
    let fs = 48_000.0;
    let patch = ParamValues::default().with(P::VelocityDepth, 0.5).with(P::Sustain, 0.8).with(P::Attack, 0.004).with(P::DecayTime, 0.03);
    let mut t = Timeline::new();
    note_on(&mut t, 0, 48, 0.9);
    note_on(&mut t, 300, 55, 0.5);
    note_on(&mut t, 901, 67, 1.0);
    t.ramp(1_000, 8_000, 13, P::Depth, 3.0, 5.0);
    t.ramp(2_000, 6_000, 5, P::Ratio, 2.0, 1.3);
    t.ramp(3_000, 4_000, 1, P::Offset, 1.0, 0.1);
    t.ramp(1_500, 9_000, 64, P::BranchMix, 0.5, 0.95);
    t.ramp(4_000, 3_000, 9, P::Decay, 0.55, 0.9);
    t.ramp(500, 12_000, 31, P::Dispersion, 0.15, 1.0);
    t.ramp(6_000, 5_000, 17, P::Spread, 0.3, 1.0);
    t.ramp(9_000, 4_000, 3, P::GainDb, -12.0, 0.0);
    t.param(7_777, P::Sustain, 0.3);
    t.param(10_001, P::Depth, 1.25);
    let frames = 16_000;
    let (out, err) = against_oracle(fs, &patch, &mut t, frames);
    assert!(err < 3.0e-6, "engine vs reference under automation: {err:e}");
    assert!(out.peak() > 0.05 && out.is_finite());
}

#[test]
fn a_depth_step_is_a_smooth_monotonic_fade_of_exactly_one_level() {
    // Left spine, ratio 2: root, 2f (level 1), 4f (level 2). Depth steps
    // from 1 to 2 at one sample: the 4f partial must rise from nothing to its
    // level monotonically, with no overshoot, and the others must not move.
    let fs = 48_000.0;
    let patch = flat_patch().with(P::Depth, 1.0).with(P::BranchMix, 0.0).with(P::Decay, 0.5);
    let step_at = 12_000u64;
    let mut t = Timeline::new();
    note_on(&mut t, 0, 57, 1.0);
    t.param(step_at, P::Depth, 2.0);
    let frames = 24_000;
    let (out, _) = render(&patch, fs, &mut t, frames, &[64]);
    let f0 = hz(57.0);
    // Short-window level of one partial: 480 samples = 10 ms = 2.2 cycles of
    // f0 (the Hann window's first nulls keep 2f and 4f apart at 220 Hz spacing).
    let window = 960;
    let level = |freq: f64, start: usize| -> f64 {
        let x: Vec<f64> = out.l[start..start + window].iter().map(|v| *v as f64).collect();
        tone(&x, fs, freq).0
    };
    let unit = 0.25 * std::f64::consts::FRAC_1_SQRT_2;
    // Before the step: root and 2f at w/normalizer, 4f absent.
    let norm_before = 1.5;
    let norm_after = 1.75;
    assert!((level(f0, 6_000) - unit / norm_before).abs() < 2e-4);
    assert!((level(2.0 * f0, 6_000) - unit * 0.5 / norm_before).abs() < 2e-4);
    // (The floor of this short-window measurement is the window's leakage from 2f, about 1e-4 of full scale.)
    let floor = level(4.0 * f0, 6_000);
    assert!(floor < 1.5e-4, "level 2 is silent at depth 1: {floor:e}");
    // After the fade: all three at their new levels (the normalizer grew).
    assert!((level(f0, 20_000) - unit / norm_after).abs() < 2e-4);
    assert!((level(4.0 * f0, 20_000) - unit * 0.25 / norm_after).abs() < 2e-4);
    // During it: monotonic and bounded.
    let mut last = 0.0;
    let mut reached = None;
    for k in 0..60 {
        let start = step_at as usize - 480 + k * 96;
        let v = level(4.0 * f0, start);
        assert!(v >= last - 2.0 * floor - 1e-5, "the fade went backwards at window {k}: {v} after {last}");
        assert!(v <= unit * 0.25 / norm_after + 2e-4, "overshoot at window {k}: {v}");
        if reached.is_none() && v > 0.99 * unit * 0.25 / norm_after {
            reached = Some(start + window / 2);
        }
        last = v;
    }
    // A 10 ms one-pole reaches 99 % after 4.6 time constants (46 ms = 2210 samples); allow for the measuring window.
    let settle = reached.expect("the fade completes") as i64 - step_at as i64;
    assert!((1_200..3_400).contains(&settle), "99 % reached after {settle} samples");
    // No click: the largest step around the change is what the sines themselves produce.
    let quiet = max_step(&out, 6_000..8_000);
    let around = max_step(&out, step_at as usize - 50..step_at as usize + 3_000);
    assert!(around < quiet * 1.6, "discontinuity at the depth step: {around} vs {quiet} in steady state");
}

#[test]
fn depth_lfo_breathes_at_its_rate_and_amount() {
    // Depth 1, LFO ±1 at 4 Hz, left spine: level 2 (4f) opens only in the
    // positive half of each LFO cycle; level 1 (2f) closes in the negative half.
    let fs = 48_000.0;
    let patch = flat_patch()
        .with(P::Depth, 1.0)
        .with(P::BranchMix, 0.0)
        .with(P::Decay, 0.5)
        .with(P::DepthLfoRate, 4.0)
        .with(P::DepthLfoAmount, 1.0);
    let mut t = Timeline::new();
    note_on(&mut t, 0, 69, 1.0);
    let frames = 48_000;
    let (out, _) = render(&patch, fs, &mut t, frames, &[128]);
    let window = 600;
    let level = |freq: f64, centre: usize| -> f64 {
        let x: Vec<f64> = out.l[centre - window / 2..centre + window / 2].iter().map(|v| *v as f64).collect();
        tone(&x, fs, freq).0
    };
    let period = 12_000; // 4 Hz at 48 kHz; the LFO starts at phase 0 with the engine.
    for cycle in 1..4 {
        let base = cycle * period;
        let (peak, trough) = (base + period / 4, base + 3 * period / 4);
        // sin = +1: depth 2 -> 4f fully in.  sin = -1: depth 0 -> only the root.
        assert!(level(1760.0, peak) > 0.02, "cycle {cycle}: level 2 should be open at the LFO peak");
        assert!(level(1760.0, trough) < 1e-4, "cycle {cycle}: level 2 should be closed at the LFO trough");
        assert!(level(880.0, peak) > 0.04 && level(880.0, trough) < 1e-3, "cycle {cycle}: level 1 follows too");
        assert!(level(440.0, trough) > level(440.0, peak), "cycle {cycle}: with fewer partials the normalizer gives the root more");
    }
    // Amount 0 is exactly the unmodulated patch.
    let still = patch.with(P::DepthLfoAmount, 0.0);
    let (a, _) = render(&still, fs, &mut t, 8_000, &[128]);
    let (b, _) = render(&still.with(P::DepthLfoRate, 9.0), fs, &mut t, 8_000, &[128]);
    assert!(a.bit_equal(&b), "with amount 0 the LFO rate must not matter");
}

#[test]
fn ratio_lfo_glides_the_partials_and_leaves_the_root() {
    // Ratio 2 ± 0.3 at 2 Hz, left spine, depth 1: the second partial's
    // frequency swings between 1.7 f0 and 2.3 f0; the root stays at f0.
    let fs = 48_000.0;
    let patch = flat_patch()
        .with(P::Depth, 1.0)
        .with(P::BranchMix, 0.0)
        .with(P::Decay, 0.9)
        .with(P::RatioLfoRate, 2.0)
        .with(P::RatioLfoAmount, 0.3);
    let mut t = Timeline::new();
    note_on(&mut t, 0, 69, 1.0);
    let (out, _) = render(&patch, fs, &mut t, 48_000, &[128]);
    let window = 2_048;
    let level = |freq: f64, centre: usize| -> f64 {
        let x: Vec<f64> = out.l[centre - window / 2..centre + window / 2].iter().map(|v| *v as f64).collect();
        tone(&x, fs, freq).0
    };
    let period = 24_000;
    let (peak, trough, zero) = (period / 4, 3 * period / 4, period / 2);
    let full = 0.25 * std::f64::consts::FRAC_1_SQRT_2 * 0.9 / 1.9;
    // At the extremes the partial dwells at 2.3 f0 / 1.7 f0.
    assert!(level(440.0 * 2.3, peak) > 0.8 * full && level(440.0 * 1.7, peak) < 0.05 * full);
    assert!(level(440.0 * 1.7, trough) > 0.8 * full && level(440.0 * 2.3, trough) < 0.05 * full);
    // Through the centre it passes 2 f0 (moving fastest, so the short window sees less of it).
    assert!(level(880.0, zero) > level(440.0 * 2.3, zero) && level(880.0, zero) > level(440.0 * 1.7, zero));
    // The root is a steady sine throughout.
    for centre in [peak, zero, trough] {
        assert!(db(level(440.0, centre) / (0.25 * std::f64::consts::FRAC_1_SQRT_2 / 1.9)).abs() < 0.05);
    }
    // The effective ratio is clamped to the schema's range whatever the sum is.
    let extreme = patch.with(P::Ratio, 3.0).with(P::RatioLfoAmount, 0.8);
    let mut e = engine(fs, &extreme);
    let mut seen = (f64::MAX, f64::MIN);
    let (mut l, mut r) = (vec![0.0f32; 64], vec![0.0f32; 64]);
    for _ in 0..800 {
        e.render(&mut l, &mut r);
        let (_, ratio) = e.effective();
        seen = (seen.0.min(ratio), seen.1.max(ratio));
    }
    assert!(seen.1 == 3.0 && seen.0 >= 2.2 - 1e-9 && seen.0 < 2.25, "effective ratio range {seen:?}");
}

#[test]
fn velocity_raises_level_and_depth_in_the_documented_direction() {
    let fs = 48_000.0;
    let n = 1 << 14;
    let skip = 4_800;
    // Level: amp = 1 - s + s·v.
    for sens in [0.0, 0.3, 0.7, 1.0] {
        let patch = flat_patch().with(P::Depth, 0.0).with(P::VelocityAmp, sens);
        let mut last = -1.0;
        for velocity in [0.0f32, 0.25, 0.5, 1.0] {
            let out = held_note(fs, &patch, 69, velocity, skip, n);
            let x: Vec<f64> = out.l.iter().map(|v| *v as f64).collect();
            let (amp, _) = tone(&x, fs, 440.0);
            let want = 0.25 * std::f64::consts::FRAC_1_SQRT_2 * (1.0 - sens + sens * velocity as f64);
            assert!((amp - want).abs() < 2e-6, "sensitivity {sens} velocity {velocity}: {amp} vs {want}");
            assert!(amp >= last - 1e-9, "level must not fall as velocity rises");
            last = amp;
        }
    }
    // Sensitivity 1, velocity 0: a note-on that is exactly silent.
    let silent = held_note(fs, &flat_patch().with(P::VelocityAmp, 1.0), 69, 0.0, 0, 2_000);
    assert_eq!(silent.peak(), 0.0);
    // Depth: effective depth = depth + velocity_depth·v. Left spine, depth 0,
    // velocity_depth 2: v = 0 is the root alone, v = 0.5 adds 2f, v = 1 adds 4f.
    let patch = flat_patch().with(P::Depth, 0.0).with(P::VelocityDepth, 2.0).with(P::BranchMix, 0.0).with(P::Decay, 0.5);
    let partial = |velocity: f32, harmonic: f64| -> f64 {
        let out = held_note(fs, &patch, 57, velocity, skip, n);
        let x: Vec<f64> = out.l.iter().map(|v| *v as f64).collect();
        tone(&x, fs, 220.0 * harmonic).0
    };
    assert!(partial(0.0, 2.0) < 1e-6 && partial(0.0, 4.0) < 1e-6, "velocity 0: root only");
    assert!(partial(0.5, 2.0) > 0.02 && partial(0.5, 4.0) < 1e-6, "velocity 0.5: one level");
    assert!(partial(1.0, 2.0) > 0.02 && partial(1.0, 4.0) > 0.01, "velocity 1: two levels");
    // With velocity_depth 0 the spectrum does not depend on velocity at all.
    let fixed = patch.with(P::VelocityDepth, 0.0).with(P::Depth, 2.0);
    let a = held_note(fs, &fixed, 57, 0.2, skip, 4_096);
    let b = held_note(fs, &fixed, 57, 1.0, skip, 4_096);
    assert!(a.bit_equal(&b), "velocity routing is off: identical output");
}

#[test]
fn spread_zero_is_exact_mono_and_spread_widens_symmetrically() {
    let fs = 48_000.0;
    let base = flat_patch().with(P::Depth, 4.0).with(P::Ratio, 1.9).with(P::Offset, 0.7).with(P::Dispersion, 0.5);
    let mono = held_note(fs, &base, 60, 1.0, 0, 20_000);
    for n in 0..mono.len() {
        assert_eq!(mono.l[n].to_bits(), mono.r[n].to_bits(), "spread 0: L and R differ at sample {n}");
    }
    assert!(mono.peak() > 0.05);
    let side_energy = |out: &Stereo| -> f64 { out.l.iter().zip(out.r.iter()).map(|(a, b)| ((a - b) as f64).powi(2)).sum::<f64>() };
    let mut last = 0.0;
    for spread in [0.1, 0.3, 0.6, 1.0] {
        let wide = held_note(fs, &base.with(P::Spread, spread), 60, 1.0, 4_800, 20_000);
        let side = side_energy(&wide);
        assert!(side > last * 1.5, "spread {spread}: side energy {side} did not grow (was {last})");
        last = side;
    }
    // The root stays centred at any spread: with depth 0 the output is mono.
    let root_only = held_note(fs, &base.with(P::Depth, 0.0).with(P::Spread, 1.0), 60, 1.0, 0, 4_000);
    assert_eq!(side_energy(&root_only), 0.0);
    // Left branches lean left: the first left child (ratio·f0) is louder on
    // the left, its mirror (ratio·f0 + offset·f0) louder on the right, by the same factor.
    let two = flat_patch().with(P::Depth, 1.0).with(P::Ratio, 2.0).with(P::Offset, 1.0).with(P::Spread, 1.0).with(P::Decay, 0.9);
    let out = held_note(fs, &two, 57, 1.0, 4_800, 1 << 15);
    let chan = |c: &[f32], f: f64| tone(&c.iter().map(|v| *v as f64).collect::<Vec<_>>(), fs, f).0;
    let (ll, lr) = (chan(&out.l, 440.0), chan(&out.r, 440.0));
    let (rl, rr) = (chan(&out.l, 660.0), chan(&out.r, 660.0));
    assert!(ll > 2.0 * lr, "the left child is on the left: L {ll} R {lr}");
    assert!((ll - rr).abs() < 1e-6 && (lr - rl).abs() < 1e-6, "mirror symmetry");
    // Equal power: L² + R² of a panned partial equals the centred value.
    let centred = held_note(fs, &two.with(P::Spread, 0.0), 57, 1.0, 4_800, 1 << 15);
    let c = chan(&centred.l, 440.0);
    assert!(((ll * ll + lr * lr) - 2.0 * c * c).abs() < 1e-7);
}

#[test]
fn spread_automation_never_breaks_mono_compatibility_at_zero() {
    // Sweep to wide and back to exactly 0: after the smoother has landed on
    // the target the channels are bit-identical again.
    let fs = 48_000.0;
    let patch = flat_patch().with(P::Depth, 3.0);
    let mut t = Timeline::new();
    note_on(&mut t, 0, 60, 1.0);
    t.ramp(1_000, 4_000, 16, P::Spread, 0.0, 1.0);
    t.ramp(8_000, 4_000, 16, P::Spread, 1.0, 0.0);
    let (out, _) = render(&patch, fs, &mut t, 30_000, &[64]);
    assert!((6_000..7_000).any(|n| out.l[n] != out.r[n]), "wide in the middle");
    for n in 24_000..30_000 {
        assert_eq!(out.l[n].to_bits(), out.r[n].to_bits(), "back at spread 0: sample {n}");
    }
}

#[test]
fn block_boundaries_leave_no_trace() {
    // The same performance with heavy motion, rendered with eight block
    // partitions: identical bits. And the per-sample step size around block
    // boundaries of the 257-frame render is no larger than elsewhere.
    let fs = 48_000.0;
    let patch = ParamValues::default()
        .with(P::RatioLfoAmount, 0.2)
        .with(P::RatioLfoRate, 3.0)
        .with(P::DepthLfoAmount, 1.5)
        .with(P::DepthLfoRate, 5.0)
        .with(P::Dispersion, 0.6)
        .with(P::Spread, 0.8);
    let mut t = Timeline::new();
    t.note(100, 20_000, 0, 52, 0.9).note(333, 15_000, 0, 59, 0.6).note(4_099, 9_000, 1, 71, 1.0);
    t.ramp(2_000, 10_000, 11, P::Ratio, 2.0, 2.8);
    t.ramp(5_000, 5_000, 3, P::Depth, 3.0, 0.5);
    t.at(7_000, EventKind::PitchBend { channel: 0, value: 0.7 });
    let frames = 30_000;
    let (reference, _) = render(&patch, fs, &mut t, frames, &[1]);
    for partition in PARTITIONS {
        let (out, log) = render(&patch, fs, &mut t, frames, partition);
        assert!(out.bit_equal(&reference), "partition {partition:?} changed the output");
        assert_eq!(log.last.faults, 0);
    }
    let boundary = (257..frames - 1).step_by(257).map(|b| (reference.l[b] - reference.l[b - 1]).abs()).fold(0.0f32, f32::max);
    let overall = max_step(&reference, 300..frames);
    assert!(boundary <= overall, "a block boundary carries the largest step");
}
