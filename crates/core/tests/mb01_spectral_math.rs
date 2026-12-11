//! MB-01: the spectral tree. The worked examples of TDD §3.1, the extremes
//! of every generator, fractional depth, gain conservation and bounds over
//! the admitted ranges, coinciding partials, and the engine against the
//! closed forms (a reference sine at depth zero, the analytic model above it).

mod common;

use common::*;
use mb_core::analysis::{render, Timeline};
use mb_core::midi::EventKind;
use mb_core::params::{ParamId as P, DESCRIPTORS};
use mb_core::spectrum::*;
use std::f64::consts::PI;

fn tp(ratio: f64, offset: f64, branch: f64, decay: f64) -> TreeParams {
    TreeParams { ratio, offset, branch, decay }
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-12 * a.abs().max(b.abs()).max(1.0)
}

/// Nodes of level `n` as `(q, w)` in heap order.
fn level(tree: &Tree, n: usize) -> Vec<(f64, f64)> {
    let s = level_start(n);
    (s..s + (1 << n)).map(|i| (tree.q[i], tree.w[i])).collect()
}

/// Effective `(q, w * gate)` pairs with a non-zero weight, in heap order.
fn sounding(tree: &Tree, depth: f64) -> Vec<(f64, f64)> {
    (0..NODES).map(|i| (tree.q[i], tree.w[i] * depth_gate(level_of(i), depth))).filter(|p| p.1 > 0.0).collect()
}

#[test]
fn tdd_example_1_left_spine() {
    // r=2, b=0, a=0.5, D=3: (q,w) = (1,1), (2,.5), (4,.25), (8,.125).
    let tree = Tree::build(&tp(2.0, 1.0, 0.0, 0.5));
    assert_eq!(sounding(&tree, 3.0), vec![(1.0, 1.0), (2.0, 0.5), (4.0, 0.25), (8.0, 0.125)]);
    // Every right child has weight exactly zero at b = 0, whatever the offset.
    for i in 1..NODES {
        let mut on_left_spine = true;
        let mut n = i;
        while n > 0 {
            on_left_spine &= !is_right(n);
            n = parent(n);
        }
        assert_eq!(tree.w[i] > 0.0, on_left_spine, "node {i}");
    }
}

#[test]
fn tdd_example_2_binary_branching() {
    // r=2, δ=1, b=.5, a=.6, D=2: level 1 q=2,3 each w=.3; level 2 q=4,5,6,7 each w=.09.
    let tree = Tree::build(&tp(2.0, 1.0, 0.5, 0.6));
    assert_eq!(level(&tree, 0), vec![(1.0, 1.0)]);
    let l1 = level(&tree, 1);
    assert_eq!(l1.iter().map(|p| p.0).collect::<Vec<_>>(), vec![2.0, 3.0]);
    assert!(l1.iter().all(|p| close(p.1, 0.3)));
    let l2 = level(&tree, 2);
    assert_eq!(l2.iter().map(|p| p.0).collect::<Vec<_>>(), vec![4.0, 5.0, 6.0, 7.0]);
    assert!(l2.iter().all(|p| close(p.1, 0.09)));
    // At D=2 exactly levels 0..2 sound: 1 + 2 + 4 partials.
    assert_eq!(sounding(&tree, 2.0).len(), 7);
    // The whole tree is the harmonic series 1..=63 once: q[i] = i + 1.
    for i in 0..NODES {
        assert_eq!(tree.q[i], (i + 1) as f64);
    }
}

#[test]
fn tdd_example_3_golden_family_is_inharmonic() {
    let phi = (1.0 + 5f64.sqrt()) / 2.0;
    let tree = Tree::build(&tp(phi, 0.37, 0.5, 0.6));
    assert!(close(tree.q[1], phi) && close(tree.q[2], phi + 0.37));
    assert!(close(tree.q[3], phi * phi) && close(tree.q[4], phi * phi + 0.37));
    assert!(close(tree.q[5], phi * (phi + 0.37)) && close(tree.q[6], phi * (phi + 0.37) + 0.37));
    // No partial above the root is a whole multiple of the fundamental, and
    // no common period exists: the family cannot be one repeating cycle.
    for i in 1..NODES {
        assert!((tree.q[i] - tree.q[i].round()).abs() > 1e-3, "q[{i}] = {} is suspiciously integer", tree.q[i]);
    }
    // The golden ratio is one of the "special ratios" of TDD §3.1: because
    // φ² = φ + 1, the paths left-right-right and right-left-left end on the
    // same multiplier (φ³ + φδ + δ = φ³ + φ²δ) for every offset. The 63
    // partials therefore sit on 46 distinct frequencies; coinciding ones add
    // coherently and are counted once.
    assert!(close(tree.q[10], tree.q[11]));
    assert!(close(tree.q[10], phi.powi(3) + phi * 0.37 + 0.37));
    let mut qs = tree.q.to_vec();
    qs.sort_by(f64::total_cmp);
    let distinct = 1 + qs.windows(2).filter(|w| w[1] - w[0] > 1e-9).count();
    assert_eq!(distinct, 46);
    let voicing = Voicing { tree: tp(phi, 0.37, 0.5, 0.6), depth: 5.0, dispersion: 0.0, spread: 0.0 };
    let lines = Snapshot::new(&voicing, 110.0, 192_000.0).lines(1e-6);
    assert_eq!(lines.len(), 46);
    assert_eq!(lines.iter().map(|l| l.count).sum::<usize>(), NODES);
    // A ratio next to it has no such identity: all 63 are distinct.
    let other = Tree::build(&tp(1.6, 0.37, 0.5, 0.6));
    let mut qs = other.q.to_vec();
    qs.sort_by(f64::total_cmp);
    assert!(qs.windows(2).all(|w| w[1] - w[0] > 1e-9));
}

#[test]
fn branch_and_depth_extremes() {
    // b = 1: only the right spine carries weight, and its multipliers follow q -> r q + δ.
    let tree = Tree::build(&tp(1.5, 0.25, 1.0, 0.8));
    let mut i = 0;
    let mut q = 1.0;
    for n in 0..LEVELS {
        assert!(close(tree.q[i], q) && close(tree.w[i], 0.8f64.powi(n as i32)), "right spine level {n}");
        q = 1.5 * q + 0.25;
        i = 2 * i + 2;
    }
    assert_eq!(tree.w.iter().filter(|w| **w > 0.0).count(), LEVELS);
    // a = 0: nothing but the root has weight, at any depth.
    let tree = Tree::build(&tp(2.0, 1.0, 0.5, 0.0));
    assert_eq!(sounding(&tree, 5.0), vec![(1.0, 1.0)]);
    // D = 0: only the root sounds whatever the generators are.
    let tree = Tree::build(&tp(3.0, 1.5, 0.5, 0.9));
    assert_eq!(sounding(&tree, 0.0), vec![(1.0, 1.0)]);
    // D = 5: all 63 sound.
    assert_eq!(sounding(&tree, 5.0).len(), NODES);
    // δ = 0 is a valid degenerate tree: both children share one multiplier.
    let tree = Tree::build(&tp(2.0, 0.0, 0.3, 0.5));
    for i in 0..NODES / 2 {
        assert_eq!(tree.q[2 * i + 1], tree.q[2 * i + 2]);
    }
}

#[test]
fn fractional_depth_fades_exactly_one_level() {
    let tree = Tree::build(&tp(2.0, 1.0, 0.5, 0.6));
    // D = 1.5: level 1 at full weight, level 2 at half, level 3 silent.
    let s = sounding(&tree, 1.5);
    assert_eq!(s.len(), 1 + 2 + 4);
    assert!(s[1..3].iter().all(|p| close(p.1, 0.3)));
    assert!(s[3..7].iter().all(|p| close(p.1, 0.045)));
    // Sweeping D raises exactly one level's gate at a time, linearly.
    for step in 0..=500 {
        let d = step as f64 / 100.0;
        let fading = d.floor() as usize + 1;
        for n in 0..LEVELS {
            let g = depth_gate(n, d);
            let want = if n == 0 || n < fading {
                1.0
            } else if n == fading {
                d - d.floor()
            } else {
                0.0
            };
            assert!((g - want).abs() < 1e-12, "D={d} level {n}: {g} vs {want}");
        }
    }
}

#[test]
fn gain_is_conserved_and_everything_is_bounded_over_the_admitted_ranges() {
    let (ratio, offset, branch, decay) = (P::Ratio.desc(), P::Offset.desc(), P::BranchMix.desc(), P::Decay.desc());
    let steps = 6;
    let mut trees = 0;
    for ri in 0..=steps {
        for oi in 0..=steps {
            for bi in 0..=steps {
                for ai in 0..=steps {
                    let p = tp(
                        ratio.to_plain(ri as f64 / steps as f64),
                        offset.to_plain(oi as f64 / steps as f64),
                        branch.to_plain(bi as f64 / steps as f64),
                        decay.to_plain(ai as f64 / steps as f64),
                    );
                    let tree = Tree::build(&p);
                    trees += 1;
                    // The weight of level n is a^n however it is split.
                    for n in 0..LEVELS {
                        let want = p.decay.powi(n as i32);
                        assert!((tree.level_weight(n) - want).abs() <= 1e-12, "{p:?} level {n}");
                    }
                    for i in 0..NODES {
                        assert!(tree.w[i] >= 0.0 && tree.w[i] <= 1.0 && tree.w[i].is_finite());
                        // 1 <= q <= r^5 + δ (r^4 + … + 1) <= 424.5.
                        assert!(tree.q[i] >= 1.0 && tree.q[i] <= 424.5 + 1e-9, "{p:?} q[{i}] = {}", tree.q[i]);
                        if i > 0 {
                            assert!(tree.q[i] >= p.ratio * tree.q[parent(i)] - 1e-12, "children are never below r times the parent");
                        }
                    }
                    for di in 0..=10 {
                        let depth = di as f64 / 2.0;
                        let norm = normalizer(&tree, depth);
                        let total: f64 = (0..NODES).map(|i| tree.w[i] * depth_gate(level_of(i), depth)).sum();
                        assert!(norm >= 1.0 && (norm - total.max(1.0)).abs() < 1e-12);
                        // After normalization the amplitudes sum to at most 1: no recursive energy explosion.
                        assert!(total / norm <= 1.0 + 1e-12);
                    }
                }
            }
        }
    }
    assert_eq!(trees, 7 * 7 * 7 * 7);
    // The largest multiplier is reached at the corner of the ranges.
    let top = Tree::build(&tp(3.0, 1.5, 0.5, 0.9));
    assert!(close(top.q[62], 243.0 + 1.5 * (81.0 + 27.0 + 9.0 + 3.0 + 1.0)));
    // The schema's ranges are the ones this test walked.
    assert_eq!((ratio.min, ratio.max, offset.max, decay.max), (1.1, 3.0, 1.5, 0.9));
    assert_eq!(DESCRIPTORS[P::Depth.index()].max, MAX_DEPTH);
}

#[test]
fn coinciding_partials_are_one_line_with_their_coherent_sum() {
    let v = |tree: TreeParams, dispersion: f64| Voicing { tree, depth: 5.0, dispersion, spread: 0.0 };
    // δ = 0, r = 2: each level collapses onto one frequency; six lines carry a^n each.
    let s = Snapshot::new(&v(tp(2.0, 0.0, 0.5, 0.5), 0.0), 100.0, 48_000.0);
    assert_eq!(s.audible_count(), 63);
    let lines = s.lines(1e-6);
    assert_eq!(lines.len(), 6, "63 partials, 6 distinct frequencies");
    let norm = s.normalizer;
    for (n, line) in lines.iter().enumerate() {
        assert!(close(line.freq, 100.0 * 2f64.powi(n as i32)));
        assert_eq!(line.count, 1 << n);
        // In phase (dispersion 0): amplitudes add linearly. Mono centre: cos(π/4) per side.
        let want = 0.5f64.powi(n as i32) / norm * (PI / 4.0).cos();
        assert!((line.amp_left() - want).abs() < 1e-12 && (line.amp_right() - want).abs() < 1e-12);
    }
    // r = 2, δ = 2: q = 4 is reached on two different paths (level 1 right, level 2 left-left).
    let s = Snapshot::new(&v(tp(2.0, 2.0, 0.5, 0.5), 0.0), 100.0, 48_000.0);
    let lines = s.lines(1e-6);
    assert!(lines.len() < 63);
    let at_400 = lines.iter().find(|l| close(l.freq, 400.0)).expect("a line at 4 f0");
    assert_eq!(at_400.count, 2);
    let want = (0.25 + 0.0625) / s.normalizer * (PI / 4.0).cos();
    assert!((at_400.amp_left() - want).abs() < 1e-12);
    // With dispersion the coinciding partials have different phases: the
    // line is their vector sum, smaller than the sum of magnitudes and not
    // "extra" energy.
    let s = Snapshot::new(&v(tp(2.0, 0.0, 0.5, 0.5), 1.0), 100.0, 48_000.0);
    let lines = s.lines(1e-6);
    assert_eq!(lines.len(), 6);
    for (n, line) in lines.iter().enumerate().skip(1) {
        let plain_sum = 0.5f64.powi(n as i32) / s.normalizer * (PI / 4.0).cos();
        assert!(line.amp_left() < plain_sum, "level {n}: phases differ, so the sum is smaller");
    }
    assert_eq!(lines.iter().map(|l| l.count).sum::<usize>(), 63, "every partial is accounted for exactly once");
}

#[test]
fn depth_zero_is_the_reference_sine() {
    // Root only: the output is one sine, exactly where the formula puts it.
    for fs in [44_100.0, 48_000.0, 96_000.0, 192_000.0] {
        let patch = flat_patch().with(P::Depth, 0.0).with(P::GainDb, 0.0);
        let key = 69u8;
        let mut t = Timeline::new();
        t.at(0, EventKind::NoteOn { channel: 0, key, note_id: -1, velocity: 1.0 });
        let frames = (fs * 0.25) as usize;
        let (out, log) = render(&patch, fs, &mut t, frames, &[64]);
        assert_eq!(log.last.faults, 0);
        let attack = stage(0.002, fs) as usize;
        let decay = stage(0.005, fs) as usize;
        // Phase starts at zero at the note-on sample and advances by f/fs per sample.
        let amp = 0.25 * (PI / 4.0).cos();
        let mut worst = 0.0f64;
        for n in 0..frames {
            let env = if n < attack { n as f64 / attack as f64 } else { 1.0 };
            let _ = decay; // sustain is 1: the decay ramp is flat
            let want = amp * env * (2.0 * PI * 440.0 * n as f64 / fs).sin();
            worst = worst.max((out.l[n] as f64 - want).abs());
            assert_eq!(out.l[n].to_bits(), out.r[n].to_bits(), "mono patch: L == R");
        }
        assert!(worst < 4.0e-7, "fs {fs}: worst deviation from the reference sine {worst:e}");
        assert_eq!(out.l[0], 0.0, "the first sample of a note is exactly zero");
    }
}

#[test]
fn the_engine_plays_the_analytic_model() {
    // Steady state of several patches against Snapshot::waveform, which is
    // also what the editor draws as "model".
    let fs = 48_000.0;
    let patches = [
        flat_patch().with(P::Depth, 5.0),
        flat_patch()
            .with(P::Depth, 2.5)
            .with(P::Ratio, mb_core::presets::PHI)
            .with(P::Offset, 0.37)
            .with(P::Dispersion, 0.6)
            .with(P::Spread, 0.8),
        flat_patch()
            .with(P::Depth, 4.0)
            .with(P::Ratio, 3.0)
            .with(P::Offset, 1.5)
            .with(P::BranchMix, 0.2)
            .with(P::Decay, 0.9)
            .with(P::Spread, 1.0),
        flat_patch().with(P::Depth, 5.0).with(P::Ratio, 1.1).with(P::Offset, 0.0).with(P::Decay, 0.9).with(P::Dispersion, 1.0),
    ];
    for (k, patch) in patches.iter().enumerate() {
        for key in [33u8, 60, 84] {
            let voicing = Voicing {
                tree: tp(patch.get(P::Ratio), patch.get(P::Offset), patch.get(P::BranchMix), patch.get(P::Decay)),
                depth: patch.get(P::Depth),
                dispersion: patch.get(P::Dispersion),
                spread: patch.get(P::Spread),
            };
            let snapshot = Snapshot::new(&voicing, hz(key as f64), fs);
            let frames = 4096;
            let (ml, mr) = snapshot.waveform(frames);
            let mut t = Timeline::new();
            t.at(0, EventKind::NoteOn { channel: 0, key, note_id: -1, velocity: 1.0 });
            let (out, _) = render(patch, fs, &mut t, frames, &[64]);
            let attack = stage(0.002, fs) as usize;
            let mut worst = 0.0f32;
            for n in attack..frames {
                // Headroom 0.25, gain 0 dB, envelope and velocity at 1.
                worst = worst.max((out.l[n] - 0.25 * ml[n]).abs()).max((out.r[n] - 0.25 * mr[n]).abs());
            }
            assert!(worst < 2.0e-6, "patch {k} key {key}: engine differs from the model by {worst:e}");
            assert!(out.peak() > 0.01);
        }
    }
}

#[test]
fn the_engine_matches_the_independent_reference_model() {
    // Whole notes (attack, decay, sustain, release) with velocity routing
    // and stereo, against the oracle in tests/common.
    let fs = 48_000.0;
    let patch = mb_core::params::ParamValues::default()
        .with(P::Depth, 2.0)
        .with(P::Dispersion, 0.4)
        .with(P::Spread, 0.7)
        .with(P::Sustain, 0.6)
        .with(P::Attack, 0.01)
        .with(P::DecayTime, 0.05)
        .with(P::Release, 0.08);
    let mut t = Timeline::new();
    t.note(0, 9_000, 0, 57, 1.0).note(1_000, 6_000, 0, 64, 0.3).note(2_500, 9_000, 1, 76, 0.7);
    let (out, err) = against_oracle(fs, &patch, &mut t, 16_000);
    assert!(err < 2.0e-6, "difference to the reference model: {err:e}");
    assert!(out.peak() > 0.02);
    assert_eq!(out.l[15_999], 0.0, "everything has been released");
}
