//! MB-02: pitch and alias behaviour, measured on rendered audio.
//!
//! Spectra are taken from the sustained part of a held note with a
//! Blackman-Harris window of 65536 samples (bin width 0.73 Hz at 48 kHz,
//! 1.46 Hz at 96 kHz; side lobes below -92 dB). Amplitudes of single lines
//! are measured by correlation at the predicted frequency ([`tone`]).
//!
//! What is *not* claimed: perfect alias elimination under modulation. The
//! mask removes partials above 0.48 fs and tapers them from 0.40 fs; a
//! partial that glides (ratio automation, LFO, bend) is a frequency-modulated
//! sine and has sidebands like any other. The last two tests measure that
//! residual instead of asserting it away.

mod common;

use common::*;
use mb_core::analysis::{blackman_harris, db, render, spectrum, tone, Timeline};
use mb_core::midi::EventKind;
use mb_core::params::{ParamId as P, ParamValues};
use mb_core::spectrum::{Snapshot, TreeParams, Voicing};
use std::f64::consts::FRAC_1_SQRT_2;

const N: usize = 1 << 16;

fn voicing(p: &ParamValues) -> Voicing {
    Voicing {
        tree: TreeParams { ratio: p.get(P::Ratio), offset: p.get(P::Offset), branch: p.get(P::BranchMix), decay: p.get(P::Decay) },
        depth: p.get(P::Depth),
        dispersion: p.get(P::Dispersion),
        spread: p.get(P::Spread),
    }
}

/// Left channel of the sustained note, as `f64`.
fn sustained(fs: f64, patch: &ParamValues, key: u8) -> Vec<f64> {
    let skip = (fs * 0.05) as usize;
    held_note(fs, patch, key, 1.0, skip, N).l.iter().map(|v| *v as f64).collect()
}

/// Index of the largest bin within `±reach` bins of `centre`.
fn peak_near(spec: &[f64], centre: f64, reach: usize) -> usize {
    let c = centre.round() as usize;
    let (lo, hi) = (c.saturating_sub(reach), (c + reach).min(spec.len() - 1));
    (lo..=hi).max_by(|a, b| spec[*a].total_cmp(&spec[*b])).unwrap()
}

#[test]
fn fundamental_and_partials_are_where_and_as_loud_as_predicted() {
    let patches = [
        ("harmonic 1..15", flat_patch().with(P::Depth, 3.0).with(P::Ratio, 2.0).with(P::Offset, 1.0).with(P::Decay, 0.7)),
        ("left spine r=3", flat_patch().with(P::Depth, 4.0).with(P::Ratio, 3.0).with(P::BranchMix, 0.0).with(P::Decay, 0.8)),
        (
            "inharmonic",
            flat_patch().with(P::Depth, 3.0).with(P::Ratio, 1.47).with(P::Offset, 0.61).with(P::BranchMix, 0.4).with(P::Decay, 0.75),
        ),
        (
            "inharmonic stereo dispersed",
            flat_patch()
                .with(P::Depth, 2.0)
                .with(P::Ratio, 2.31)
                .with(P::Offset, 0.83)
                .with(P::Decay, 0.9)
                .with(P::Dispersion, 0.7)
                .with(P::Spread, 0.6),
        ),
    ];
    for fs in [48_000.0, 96_000.0] {
        let bin = fs / N as f64;
        for (name, patch) in patches.iter() {
            for key in [45u8, 57, 69] {
                let f0 = hz(key as f64);
                let snapshot = Snapshot::new(&voicing(patch), f0, fs);
                let lines = snapshot.lines(1e-6);
                let x = sustained(fs, patch, key);
                let spec = spectrum(&x, &blackman_harris(N));
                let strongest = lines.iter().map(|l| l.amp_left()).fold(0.0, f64::max) * 0.25;
                let mut predicted_bins = vec![false; spec.len()];
                for line in lines.iter() {
                    let expected = line.amp_left() * 0.25;
                    let centre = line.freq / bin;
                    for b in centre.floor() as usize - 5..=centre.ceil() as usize + 5 {
                        predicted_bins[b] = true;
                    }
                    // A line is "isolated" if no other line is within 12 bins.
                    let isolated = lines.iter().all(|o| o.freq == line.freq || (o.freq - line.freq).abs() > 12.0 * bin);
                    if !isolated || db(expected / strongest) < -70.0 {
                        continue;
                    }
                    // Frequency: the spectral peak is within one bin of the prediction.
                    let peak = peak_near(&spec, centre, 4);
                    assert!(
                        (peak as f64 - centre).abs() <= 1.0,
                        "{name} fs {fs} key {key}: line {:.2} Hz peaks {} bins away",
                        line.freq,
                        peak as f64 - centre
                    );
                    // Level: within 1 dB of w·g/normalizer (measured: far closer).
                    let (amp, _) = tone(&x, fs, line.freq);
                    let error = db(amp / expected);
                    assert!(error.abs() < 0.05, "{name} fs {fs} key {key}: line {:.2} Hz is {error:+.3} dB off", line.freq);
                }
                // Nothing strong anywhere else: -60 dBc away from the predicted lobes.
                let mut spur = 0.0f64;
                for (b, v) in spec.iter().enumerate().skip(8) {
                    if !predicted_bins[b] {
                        spur = spur.max(*v);
                    }
                }
                let spur_db = db(spur / strongest);
                assert!(spur_db < -90.0, "{name} fs {fs} key {key}: unexpected component at {spur_db:.1} dBc");
            }
        }
    }
}

#[test]
fn the_root_level_and_centre_pan_are_exact() {
    // One sine: amplitude = headroom 0.25 × cos(π/4) (the -3 dB of a centred
    // equal-power pan) × output gain, on both channels.
    for (gain_db, fs) in [(0.0, 48_000.0), (-12.0, 96_000.0), (-36.0, 44_100.0)] {
        let patch = flat_patch().with(P::Depth, 0.0).with(P::GainDb, gain_db);
        let skip = (fs * 0.05) as usize;
        let out = held_note(fs, &patch, 69, 1.0, skip, N);
        let want = 0.25 * FRAC_1_SQRT_2 * 10f64.powf(gain_db / 20.0);
        for channel in [&out.l, &out.r] {
            let x: Vec<f64> = channel.iter().map(|v| *v as f64).collect();
            let (amp, _) = tone(&x, fs, 440.0);
            assert!(db(amp / want).abs() < 0.001, "gain {gain_db} dB at {fs}: {:+.5} dB", db(amp / want));
        }
    }
}

#[test]
fn every_midi_key_is_in_tune_and_nothing_folds() {
    // Root only. For each key the energy sits at 440·2^((m-69)/12): the
    // correlation at the exact frequency returns the full amplitude, and a
    // quarter tone either side returns almost nothing.
    for fs in [44_100.0, 48_000.0, 96_000.0] {
        let patch = flat_patch().with(P::Depth, 0.0);
        for key in (0..=127u8).step_by(7).chain([1, 126, 127]) {
            let f = hz(key as f64);
            // At least 100 cycles in the window (key 0 is 8.18 Hz).
            let n = ((100.0 * fs / f) as usize).max(1 << 15);
            let skip = (fs * 0.02) as usize;
            let out = held_note(fs, &patch, key, 1.0, skip, n);
            let x: Vec<f64> = out.l.iter().map(|v| *v as f64).collect();
            let want = 0.25 * FRAC_1_SQRT_2;
            let (amp, _) = tone(&x, fs, f);
            assert!(db(amp / want).abs() < 0.01, "fs {fs} key {key} ({f:.2} Hz): {:+.4} dB at the expected pitch", db(amp / want));
            // The Hann window's own side lobes are below -80 dB only some 30
            // bins out; skip the low keys where a quarter tone is closer than that.
            if f * (2f64.powf(1.0 / 24.0) - 1.0) > 30.0 * fs / n as f64 {
                for off in [f * 2f64.powf(1.0 / 24.0), f / 2f64.powf(1.0 / 24.0)] {
                    let (leak, _) = tone(&x, fs, off);
                    assert!(db(leak / want) < -80.0, "fs {fs} key {key}: energy a quarter tone away ({:.1} dB)", db(leak / want));
                }
            }
            // The total power is that of one sine: nothing folded in from elsewhere.
            // (Mean power equals A²/2 only over many cycles: skip keys with fewer than 500 in the window.)
            if f * n as f64 / fs > 500.0 {
                let power: f64 = x.iter().map(|v| v * v).sum::<f64>() / x.len() as f64;
                assert!(db(power.sqrt() / (want * FRAC_1_SQRT_2)).abs() < 0.02, "fs {fs} key {key}: extra power");
            }
        }
    }
    // The highest pitch an event sequence can ask for (key 127, bend +2) stays below 0.48 fs at every supported rate.
    let top = hz(129.0);
    assert!(top / 32_000.0 < 0.48 && top / 44_100.0 < 0.40);
}

#[test]
fn partials_above_the_mask_are_absent_and_nothing_folds_back() {
    // A bright patch on high notes at 48 kHz: many candidates lie above
    // 0.48 fs. Reference: the same note at 192 kHz, where they are legal.
    let patch = flat_patch().with(P::Depth, 5.0).with(P::Ratio, 3.0).with(P::Offset, 1.0).with(P::Decay, 0.9);
    for key in [72u8, 84, 96, 108] {
        let f0 = hz(key as f64);
        let low = Snapshot::new(&voicing(&patch), f0, 48_000.0);
        let high = Snapshot::new(&voicing(&patch), f0, 192_000.0);
        let silenced = low.partials.iter().filter(|p| p.gate > 0.0 && p.mask == 0.0).count();
        assert!(silenced >= 20, "key {key}: only {silenced} partials above 0.48 fs; the test would prove little");
        assert!(low.audible_count() < high.audible_count());

        let x = sustained(48_000.0, &patch, key);
        let spec = spectrum(&x, &blackman_harris(N));
        let bin = 48_000.0 / N as f64;
        let lines = low.lines(1e-6);
        let strongest = lines.iter().map(|l| l.amp_left()).fold(0.0, f64::max) * 0.25;
        let mut allowed = vec![false; spec.len()];
        for line in lines.iter() {
            let c = line.freq / bin;
            for b in (c.floor() as usize).saturating_sub(5)..=(c.ceil() as usize + 5).min(spec.len() - 1) {
                allowed[b] = true;
            }
        }
        // Everything in the rendered spectrum is a predicted line below 0.48 fs.
        let spur = spec.iter().enumerate().skip(8).filter(|(b, _)| !allowed[*b]).map(|(_, v)| *v).fold(0.0, f64::max);
        assert!(db(spur / strongest) < -90.0, "key {key}: component outside the predicted lines at {:.1} dBc", db(spur / strongest));
        // In particular nothing sits where a silenced partial would alias to.
        for p in low.partials.iter().filter(|p| p.gate > 0.0 && p.mask == 0.0) {
            let folded = (p.freq / 48_000.0).fract();
            let alias = 48_000.0 * if folded > 0.5 { 1.0 - folded } else { folded };
            let near_a_real_line = lines.iter().any(|l| (l.freq - alias).abs() < 12.0 * bin);
            if !near_a_real_line && alias > 8.0 * bin {
                let (leak, _) = tone(&x, 48_000.0, alias);
                assert!(
                    db(leak / strongest) < -90.0,
                    "key {key}: alias of {:.0} Hz at {alias:.0} Hz reads {:.1} dBc",
                    p.freq,
                    db(leak / strongest)
                );
            }
        }
        // Above the taper start nothing is at full level, above 0.48 fs nothing at all.
        let above =
            spec.iter().enumerate().filter(|(b, _)| *b as f64 * bin > 0.48 * 48_000.0 + 6.0 * bin).map(|(_, v)| *v).fold(0.0, f64::max);
        assert!(db(above / strongest) < -100.0, "key {key}: energy above 0.48 fs ({:.1} dBc)", db(above / strongest));

        // The partials both renders keep (below 0.40·48k) have the same
        // amplitude relative to the root in both: masking removes, it never renormalizes.
        let y = sustained(192_000.0, &patch, key);
        let (root_low, _) = tone(&x, 48_000.0, f0);
        let (root_high, _) = tone(&y, 192_000.0, f0);
        assert!(db(root_low / root_high).abs() < 0.01, "key {key}: the root's level changed when partials were masked");
        for line in lines.iter().filter(|l| l.freq < 0.40 * 48_000.0) {
            let isolated = high.lines(1e-6).iter().all(|o| (o.freq - line.freq).abs() < 1e-6 || (o.freq - line.freq).abs() > 40.0);
            if isolated && db(line.amp_left() * 0.25 / strongest) > -50.0 {
                let (a, _) = tone(&x, 48_000.0, line.freq);
                let (b, _) = tone(&y, 192_000.0, line.freq);
                assert!(db(a / b).abs() < 0.05, "key {key}: {:.0} Hz differs by {:+.3} dB between 48k and 192k", line.freq, db(a / b));
            }
        }
    }
}

#[test]
fn taper_band_levels_follow_the_raised_cosine() {
    // Put single partials inside 0.40..0.48 fs and read their level.
    let fs = 48_000.0;
    // Left spine, ratio 2: partials at f0·2^n. Choose f0 so 2f0 lands in the band.
    for target_x in [0.41f64, 0.44, 0.47] {
        let f0 = target_x * fs / 2.0;
        let key: f64 = 69.0 + 12.0 * (f0 / 440.0).log2();
        // Use the nearest key and recompute what that key really gives.
        let key = key.round() as u8;
        let f0 = hz(key as f64);
        let x_norm = 2.0 * f0 / fs;
        if !(0.401..0.479).contains(&x_norm) {
            continue;
        }
        let patch = flat_patch().with(P::Depth, 1.0).with(P::BranchMix, 0.0).with(P::Decay, 0.9);
        let x = sustained(fs, &patch, key);
        let (root, _) = tone(&x, fs, f0);
        let (second, _) = tone(&x, fs, 2.0 * f0);
        let want = 0.9 * mb_core::spectrum::mask(x_norm);
        assert!((second / root - want).abs() < 2e-4, "x = {x_norm:.4}: second/root {:.5}, expected {want:.5}", second / root);
        assert!(want < 0.9 && want > 0.0);
    }
}

#[test]
fn ratio_sweep_on_a_high_note_tracks_the_reference_and_its_residual_is_measured() {
    // Ratio automated from 1.1 to 3.0 and back on a high note with all 63
    // candidates: partials cross the taper and the mask continuously.
    // The independent reference integrates every partial's instantaneous
    // frequency with exact sines; agreement within the sine table's error
    // shows there is no phase reset, no stale table and no folding.
    let fs = 48_000.0;
    let patch = flat_patch().with(P::Depth, 5.0).with(P::Ratio, 1.1).with(P::Offset, 0.5).with(P::Decay, 0.85).with(P::Spread, 0.5);
    let mut t = Timeline::new();
    t.at(0, EventKind::NoteOn { channel: 0, key: 96, note_id: -1, velocity: 1.0 });
    t.ramp(2_000, 12_000, 16, P::Ratio, 1.1, 3.0);
    t.ramp(14_000, 6_000, 1, P::Ratio, 3.0, 1.1);
    let frames = 22_000;
    let (out, err) = against_oracle(fs, &patch, &mut t, frames);
    assert!(err < 3.0e-6, "engine vs reference during the sweep: {err:e}");
    assert!(out.peak() > 0.05);

    // Residual of the modulation itself, for the record: energy above
    // 0.48 fs while partials glide through the taper. A gliding sine is not
    // band-limited; the taper keeps what leaks small, not zero.
    let n = 1 << 14;
    let x: Vec<f64> = out.l[4_000..4_000 + n].iter().map(|v| *v as f64).collect();
    let spec = spectrum(&x, &blackman_harris(n));
    let bin = fs / n as f64;
    let total = spec.iter().fold(0.0, |m: f64, v| m.max(*v));
    let above = spec.iter().enumerate().filter(|(b, _)| *b as f64 * bin > 0.485 * fs).map(|(_, v)| *v).fold(0.0, f64::max);
    println!("MB-02 ratio sweep 1.1->3.0 in 0.25 s, key 96, 48 kHz: strongest component above 0.485 fs = {:.1} dBc", db(above / total));
    assert!(db(above / total) < -40.0, "modulation residual above 0.485 fs is {:.1} dBc", db(above / total));
}

#[test]
fn ratio_lfo_at_full_rate_and_amount_stays_on_the_reference() {
    // The fastest, deepest ratio LFO the schema admits (10 Hz, ±0.8), plus
    // bend, on a chord: still the reference model, still bounded.
    let fs = 96_000.0;
    let patch = flat_patch()
        .with(P::Depth, 4.0)
        .with(P::Ratio, 2.0)
        .with(P::RatioLfoRate, 10.0)
        .with(P::RatioLfoAmount, 0.8)
        .with(P::DepthLfoRate, 7.0)
        .with(P::DepthLfoAmount, 2.0)
        .with(P::Dispersion, 0.3)
        .with(P::Spread, 0.4);
    let mut t = Timeline::new();
    for (i, key) in [60u8, 67, 88].iter().enumerate() {
        t.at(i as u64 * 500, EventKind::NoteOn { channel: 0, key: *key, note_id: -1, velocity: 0.8 });
    }
    t.at(6_000, EventKind::PitchBend { channel: 0, value: 1.0 });
    t.at(20_000, EventKind::PitchBend { channel: 0, value: -0.5 });
    let frames = 40_000;
    let (out, err) = against_oracle(fs, &patch, &mut t, frames);
    assert!(err < 3.0e-6, "engine vs reference with both LFOs at their limits: {err:e}");
    assert!(out.is_finite() && out.peak() < 0.75);
    let (_, log) = render(&patch, fs, &mut t, frames, &[64]);
    assert_eq!(log.last.faults, 0);
}
