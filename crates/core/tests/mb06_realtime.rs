//! MB-06: the real-time and safety contract of the engine.
//!
//! A counting global allocator observes every allocation **and** every
//! deallocation the processing thread makes. Adversarial event and
//! parameter sequences are checked for finite output below the ceiling, a
//! zero fault count, exact silence when idle, and the absence of slow
//! (denormal) arithmetic. The adapters repeat the allocation checks through
//! their real entry points.

mod common;

#[path = "../../../test-support/alloc_guard.rs"]
mod alloc_guard;

use alloc_guard::{guarded, HeapUse};
use common::*;
use mb_core::analysis::{render, Rng, Stereo, Timeline};
use mb_core::engine::{soft_ceiling, Engine, CEILING};
use mb_core::midi::{EventBuffer, EventKind, NoteAddr, ANY, MAX_EVENTS};
use mb_core::params::{ParamId as P, ParamValues, DESCRIPTORS};
use mb_core::voice::NoteEnd;
use std::time::Instant;

#[global_allocator]
static ALLOC: alloc_guard::Counting = alloc_guard::Counting;

/// A random admissible event (and some inadmissible parameter values).
fn random_event(rng: &mut Rng) -> EventKind {
    let channel = rng.below(16) as u8;
    let key = rng.below(128) as u8;
    match rng.below(24) {
        0..=8 => EventKind::NoteOn {
            channel,
            key,
            note_id: if rng.below(2) == 0 { ANY } else { rng.below(64) as i32 },
            velocity: rng.unit() as f32,
        },
        9..=12 => EventKind::NoteOff {
            addr: NoteAddr {
                channel: if rng.below(8) == 0 { -1 } else { channel as i16 },
                key: if rng.below(8) == 0 { -1 } else { key as i16 },
                note_id: if rng.below(2) == 0 { ANY } else { rng.below(64) as i32 },
            },
        },
        13 => EventKind::NoteChoke {
            addr: NoteAddr { channel: channel as i16, key: if rng.below(2) == 0 { -1 } else { key as i16 }, note_id: ANY },
        },
        14 => EventKind::Sustain { channel, down: rng.below(2) == 0 },
        15 => EventKind::PitchBend { channel, value: rng.range(-1.0, 1.0) as f32 },
        16 => match rng.below(3) {
            0 => EventKind::AllNotesOff { channel },
            1 => EventKind::AllSoundOff { channel },
            _ => EventKind::ResetControllers { channel },
        },
        _ => {
            let d = &DESCRIPTORS[rng.below(DESCRIPTORS.len() as u64) as usize];
            // Mostly in range, sometimes at the edges, sometimes far outside or not finite.
            let plain = match rng.below(12) {
                0 => d.min,
                1 => d.max,
                2 => 1.0e30,
                3 => -1.0e30,
                4 => f64::NAN,
                5 => f64::INFINITY,
                _ => d.to_plain(rng.unit()),
            };
            EventKind::Param { id: d.id, plain }
        }
    }
}

fn fill(buffer: &mut EventBuffer, rng: &mut Rng, count: usize, frames: usize) {
    buffer.clear();
    let mut offsets: Vec<u32> = (0..count).map(|_| rng.below(frames.max(1) as u64) as u32).collect();
    offsets.sort();
    for offset in offsets {
        buffer.push(offset, random_event(rng));
    }
}

#[test]
fn processing_never_allocates_or_frees_under_worst_case_load() {
    for fs in [48_000.0, 192_000.0] {
        // Worst case: all 63 partials of 16 voices, both LFOs moving every table every sample.
        let patch = ParamValues::default()
            .with(P::Depth, 5.0)
            .with(P::Decay, 0.9)
            .with(P::RatioLfoAmount, 0.5)
            .with(P::DepthLfoAmount, 2.0)
            .with(P::RatioLfoRate, 10.0)
            .with(P::Release, 0.05);
        let mut e = engine(fs, &patch);
        let mut rng = Rng(7);
        let mut buffer = EventBuffer::new();
        let mut ends: Vec<NoteEnd> = Vec::with_capacity(8_192);
        let mut out = Stereo::silence(8_192);
        // Prepare event sets outside the guarded region (filling uses a Vec for sorting).
        let sizes = [1usize, 17, 64, 128, 257, 1024, 8192, 0, 3];
        let mut total = HeapUse::NONE;
        let mut blocks = 0;
        for round in 0..60 {
            let frames = sizes[round % sizes.len()];
            // Dense automation, many notes (constant stealing), and every so often a block at the event limit.
            let count = if round % 13 == 12 { MAX_EVENTS } else { 40 + round * 5 };
            fill(&mut buffer, &mut rng, count, frames);
            let ((), heap) = guarded(|| {
                e.process_block(&buffer, &mut out.l[..frames], &mut out.r[..frames]);
                e.drain_note_ends(|end| {
                    if ends.len() < ends.capacity() {
                        ends.push(*end);
                    }
                    true
                });
                let _ = e.take_meter();
                let _ = e.tail();
                let _ = e.last_block_silent();
            });
            total = HeapUse { allocs: total.allocs + heap.allocs, frees: total.frees + heap.frees };
            assert_eq!(heap, HeapUse::NONE, "fs {fs} round {round} ({frames} frames, {count} events): heap activity on the audio path");
            ends.clear();
            blocks += 1;
        }
        // An overflowing block (fail-closed path), a reset and a restore are allocation-free too.
        buffer.clear();
        for i in 0..(MAX_EVENTS + 100) as u32 {
            buffer.push(i % 64, random_event(&mut rng));
        }
        assert!(buffer.overflowed());
        let restored = ParamValues::default().with(P::Ratio, 2.9);
        let ((), heap) = guarded(|| {
            e.process_block(&buffer, &mut out.l[..64], &mut out.r[..64]);
            e.reset();
            e.restore(&restored);
            e.process_block(&buffer, &mut out.l[..64], &mut out.r[..64]);
            buffer.clear();
        });
        assert_eq!(heap, HeapUse::NONE, "fs {fs}: overflow, reset or restore touched the heap");
        assert_eq!(total, HeapUse::NONE);
        assert!(blocks == 60 && e.take_meter().steals > 0, "the load really included voice stealing");
    }
}

#[test]
fn the_guard_itself_sees_allocations_and_frees() {
    // The check above is only worth something if the counter works.
    let (v, heap) = guarded(|| vec![1u8; 100]);
    assert_eq!(heap, HeapUse { allocs: 1, frees: 0 });
    let ((), heap) = guarded(|| drop(v));
    assert_eq!(heap, HeapUse { allocs: 0, frees: 1 }, "a deallocation alone is caught");
    let mut grow: Vec<u64> = Vec::with_capacity(1);
    let ((), heap) = guarded(|| {
        for k in 0..4 {
            grow.push(k); // grows: a reallocation counts as an allocation and a free
        }
    });
    assert!(heap.allocs >= 1 && heap.frees >= 1);
    // Engine construction, by contrast, allocates (tables, voices, buffers).
    let (_, heap) = guarded(|| engine(48_000.0, &ParamValues::default()));
    assert!(heap.allocs > 0);
}

#[test]
fn adversarial_sequences_stay_finite_below_the_ceiling_with_no_faults() {
    let mut worst_peak = 0.0f32;
    let mut worst_pre = 0.0f32;
    for (seed, fs) in [(11u64, 44_100.0), (12, 48_000.0), (13, 96_000.0), (14, 192_000.0), (15, 32_000.0)] {
        let mut rng = Rng(seed);
        // Start from the loudest corner: 0 dB, full depth, no decay of levels.
        let patch = ParamValues::default().with(P::GainDb, 0.0).with(P::Depth, 5.0).with(P::Decay, 0.9).with(P::VelocityAmp, 0.0);
        let mut e = engine(fs, &patch);
        let mut buffer = EventBuffer::new();
        let mut out = Stereo::silence(4_096);
        let sizes = [1usize, 17, 64, 128, 257, 1024, 4096];
        for round in 0..400 {
            let frames = sizes[rng.below(sizes.len() as u64) as usize];
            let count = rng.below(120) as usize;
            fill(&mut buffer, &mut rng, count, frames);
            // Keep the gain pinned high half of the time so the ceiling is really exercised.
            if round % 2 == 0 {
                buffer.push(0, EventKind::Param { id: P::GainDb, plain: 0.0 });
                buffer.sort_by_offset();
            }
            e.process_block(&buffer, &mut out.l[..frames], &mut out.r[..frames]);
            for n in 0..frames {
                let (l, r) = (out.l[n], out.r[n]);
                assert!(l.is_finite() && r.is_finite(), "fs {fs} round {round}: non-finite output");
                assert!(l.abs() <= CEILING && r.abs() <= CEILING, "fs {fs} round {round}: {l} {r} above the ceiling");
            }
            let m = e.take_meter();
            assert_eq!(m.faults, 0, "fs {fs} round {round}: the fault guard fired on clean input");
            assert!(m.peak_l <= CEILING && m.peak_r <= CEILING);
            worst_peak = worst_peak.max(m.peak_l).max(m.peak_r);
            worst_pre = worst_pre.max(m.pre_peak);
            assert!(m.voices <= 16);
            e.drain_note_ends(|_| true);
        }
        assert!(e.values().is_valid(), "the patch stayed inside its ranges");
    }
    println!("MB-06 adversarial: largest output peak {worst_peak:.4}, largest pre-ceiling excursion {worst_pre:.4}");
    assert!(worst_pre > 0.85, "the test never reached the ceiling's knee (pre-ceiling peak {worst_pre}); it proved nothing about it");
    assert!(worst_peak > 0.85 && worst_peak <= CEILING);
}

#[test]
fn sixteen_coherent_voices_at_full_gain_meet_the_ceiling_not_full_scale() {
    // The loudest thing the instrument can be asked for: sixteen unison
    // notes, root only, 0 dB, velocity ignored. Pre-ceiling peak is
    // 16 × 0.25 × cos(π/4) = 2.83; the output must stay at or below 0.99
    // and the two meters must tell the two numbers apart.
    let fs = 48_000.0;
    let patch = flat_patch().with(P::Depth, 0.0).with(P::GainDb, 0.0);
    let mut t = Timeline::new();
    for id in 0..16 {
        t.at(0, EventKind::NoteOn { channel: 0, key: 57, note_id: id, velocity: 1.0 });
    }
    let (out, log) = render(&patch, fs, &mut t, 24_000, &[128]);
    let pre = log.meters.iter().map(|m| m.pre_peak).fold(0.0f32, f32::max);
    let post = log.meters.iter().map(|m| m.peak_l.max(m.peak_r)).fold(0.0f32, f32::max);
    assert!((pre - 2.828).abs() < 0.01, "pre-ceiling peak {pre}");
    assert!(post <= CEILING && post > 0.985, "output peak {post}");
    assert_eq!(out.peak(), post, "the output meter is the real output peak");
    assert_eq!(log.last.faults, 0);
    // Below the knee the ceiling is the identity: one voice at 0 dB is untouched.
    let mut one = Timeline::new();
    one.at(0, EventKind::NoteOn { channel: 0, key: 57, note_id: ANY, velocity: 1.0 });
    let (quiet, log) = render(&patch, fs, &mut one, 24_000, &[128]);
    let pre = log.meters.iter().map(|m| m.pre_peak).fold(0.0f32, f32::max);
    assert_eq!(quiet.peak(), pre, "below 0.85 the output is the pre-ceiling signal, bit for bit");
    assert!(pre < 0.2);
    assert_eq!(soft_ceiling(0.5), 0.5);
}

#[test]
fn idle_output_is_exact_silence_and_the_timeline_keeps_running() {
    let fs = 48_000.0;
    // LFOs and smoothers active, no notes: every sample is +0.0.
    let patch = ParamValues::default().with(P::RatioLfoAmount, 0.8).with(P::DepthLfoAmount, 3.0);
    let mut e = engine(fs, &patch);
    let mut out = Stereo::silence(48_000);
    e.set_param(P::GainDb, 0.0);
    e.set_param(P::Spread, 1.0);
    e.render(&mut out.l, &mut out.r);
    assert!(out.l.iter().chain(out.r.iter()).all(|v| v.to_bits() == 0), "idle output must be exactly +0.0");
    let m = e.take_meter();
    assert_eq!((m.peak_l, m.peak_r, m.pre_peak, m.voices), (0.0, 0.0, 0.0, 0));
    // The LFO ran during the silence: a note now meets it one second in,
    // exactly as in an engine that played silence explicitly sample by sample.
    let mut reference = engine(fs, &patch);
    reference.set_param(P::GainDb, 0.0);
    reference.set_param(P::Spread, 1.0);
    let mut scratch = Stereo::silence(1);
    for _ in 0..48_000 {
        reference.render(&mut scratch.l, &mut scratch.r);
    }
    let on = EventKind::NoteOn { channel: 0, key: 60, note_id: ANY, velocity: 1.0 };
    e.handle(&on);
    reference.handle(&on);
    let mut a = Stereo::silence(4_800);
    let mut b = Stereo::silence(4_800);
    e.render(&mut a.l, &mut a.r);
    reference.render(&mut b.l, &mut b.r);
    assert!(a.bit_equal(&b) && a.peak() > 0.01);
    // The LFO is where the sample clock puts it: 52800 samples at 0.2 Hz, amount 0.8, around ratio 2.
    let phase = 0.2 * 52_799.0 / fs;
    let want = 2.0 + 0.8 * (2.0 * std::f64::consts::PI * phase).sin();
    assert!((e.effective().1 - want).abs() < 1e-6, "ratio LFO after 1.1 s (1 s of it silent): {} instead of {want}", e.effective().1);
    assert!((want - 2.0).abs() > 0.5, "the check is not about a zero crossing");
}

/// Renders `samples` one at a time and returns how many subnormal numbers
/// were seen, in the output or inside the voices' amplitude tables.
fn subnormals_while_rendering(e: &mut Engine, samples: usize) -> usize {
    let (mut l, mut r) = ([0.0f32; 1], [0.0f32; 1]);
    let mut seen = 0;
    for _ in 0..samples {
        e.render(&mut l, &mut r);
        seen += e.subnormal_amplitudes() + usize::from(l[0].is_subnormal()) + usize::from(r[0].is_subnormal());
    }
    seen
}

#[test]
fn a_weight_that_glides_to_nothing_never_becomes_a_subnormal_amplitude() {
    // Decay 0.55 -> 0 with every level open: the level-5 weights are
    // (decay/2)^5, which is between 1e-38 and 1e-45 (a subnormal f32) for
    // some 2000 samples of the glide unless they are floored. The same for
    // Branch Mix gliding to either end, and for values that sit there.
    let fs = 48_000.0;
    let open = ParamValues::default()
        .with(P::Depth, 5.0)
        .with(P::BranchMix, 0.5)
        .with(P::Decay, 0.55)
        .with(P::VelocityDepth, 0.0)
        .with(P::Spread, 1.0);
    let chord = |e: &mut Engine| {
        for key in [36u8, 43, 48, 52] {
            e.handle(&EventKind::NoteOn { channel: 0, key, note_id: ANY, velocity: 0.9 });
        }
    };
    for (what, id, target) in
        [("Decay to 0", P::Decay, 0.0), ("Branch Mix to 0", P::BranchMix, 0.0), ("Branch Mix to 1", P::BranchMix, 1.0)]
    {
        let mut e = engine(fs, &open);
        chord(&mut e);
        assert_eq!(subnormals_while_rendering(&mut e, 2_000), 0);
        e.set_param(id, target);
        assert_eq!(subnormals_while_rendering(&mut e, 14_000), 0, "{what}: subnormal amplitudes during the glide");
        assert!(e.active_voices() == 4 && e.take_meter().peak_l > 0.0, "{what}: the notes still sound");
    }
    // Values that stay in the dangerous band, straight from a patch.
    for decay in [1.0e-7, 3.0e-8, 2.0e-9, 1.0e-12, 1.0e-30] {
        let mut e = engine(fs, &open.with(P::Decay, decay));
        chord(&mut e);
        assert_eq!(subnormals_while_rendering(&mut e, 600), 0, "decay {decay}");
    }
    // A velocity that makes the voice's own gain subnormal.
    let mut e = engine(fs, &open.with(P::VelocityAmp, 1.0));
    e.handle(&EventKind::NoteOn { channel: 0, key: 48, note_id: ANY, velocity: 1.0e-40 });
    assert_eq!(subnormals_while_rendering(&mut e, 600), 0, "velocity 1e-40");
    // The floor removes nothing audible: against the exact model the error
    // of a patch whose deep levels are faint stays at the usual size.
    let faint = open.with(P::Decay, 0.004);
    let mut e = engine(fs, &faint);
    let mut o = Oracle::new(fs, &faint);
    e.handle(&EventKind::NoteOn { channel: 0, key: 48, note_id: ANY, velocity: 0.9 });
    o.handle(&EventKind::NoteOn { channel: 0, key: 48, note_id: ANY, velocity: 0.9 });
    let mut worst = 0.0f64;
    let (mut l, mut r) = ([0.0f32; 1], [0.0f32; 1]);
    for _ in 0..4_800 {
        e.render(&mut l, &mut r);
        let (ol, or) = o.tick();
        worst = worst.max((l[0] as f64 - ol).abs()).max((r[0] as f64 - or).abs());
    }
    assert!(worst < 2.0e-5, "engine against the exact model with faint levels: {worst}");
}

#[test]
fn a_fault_silences_ends_every_voice_at_its_sample_and_is_counted() {
    // Admitted input never produces a non-finite sample; the hook forces
    // one so that the fault path itself is exercised.
    let fs = 48_000.0;
    for (at, frames) in [(37usize, 128usize), (127, 128), (0, 64)] {
        let mut e = engine(fs, &ParamValues::default().with(P::Release, 2.0));
        let mut b = EventBuffer::new();
        for (i, key) in [48u8, 55, 60].into_iter().enumerate() {
            b.push(0, EventKind::NoteOn { channel: 0, key, note_id: i as i32, velocity: 0.8 });
        }
        let (mut l, mut r) = (vec![0.0f32; 4_800], vec![0.0f32; 4_800]);
        e.process_block(&b, &mut l, &mut r);
        e.drain_note_ends(|_| true);
        // A new block (a zero-frame `process_block` starts it at sample 0):
        // `at` samples render normally, then the fault.
        e.process_block(&EventBuffer::new(), &mut [], &mut []);
        let (mut l, mut r) = (vec![0.0f32; frames], vec![0.0f32; frames]);
        e.render(&mut l[..at], &mut r[..at]);
        e.inject_fault();
        e.render(&mut l[at..], &mut r[at..]);
        assert!(l[at..].iter().chain(r[at..].iter()).all(|v| v.to_bits() == 0), "silence from the fault on");
        assert_eq!(e.active_voices(), 0);
        let mut ends = Vec::new();
        e.drain_note_ends(|end| {
            ends.push((end.key, end.offset));
            true
        });
        assert_eq!(ends.len(), 3, "every voice is reported as ended");
        assert!(ends.iter().all(|(_, offset)| *offset as usize == at), "at the faulting sample {at}: {ends:?}");
        assert!(ends.iter().all(|(_, offset)| (*offset as usize) < frames), "inside the block");
        assert_eq!(e.take_meter().faults, 1);
    }
}

#[test]
fn nothing_decays_into_denormals() {
    // Envelopes, smoothers and tails all end at exact values. Render long
    // releases and settling controls and check (a) no sample is subnormal
    // and (b) the idle engine afterwards is as fast as a fresh idle engine.
    let fs = 48_000.0;
    let patch = ParamValues::default().with(P::Release, 8.0).with(P::Sustain, 1.0).with(P::GainDb, -36.0).with(P::VelocityAmp, 1.0);
    let mut e = engine(fs, &patch);
    let mut out = Stereo::silence(4_096);
    for key in [24u8, 36, 48, 60] {
        e.handle(&EventKind::NoteOn { channel: 0, key, note_id: ANY, velocity: 0.001 });
    }
    e.render(&mut out.l, &mut out.r);
    e.handle(&EventKind::NoteOff { addr: NoteAddr { channel: -1, key: -1, note_id: ANY } });
    for id in [P::Depth, P::Ratio, P::Spread, P::Dispersion, P::RatioLfoAmount, P::DepthLfoAmount] {
        e.set_param(id, id.desc().min);
    }
    let mut subnormal = 0usize;
    let mut blocks = 0;
    while e.active_voices() > 0 {
        e.render(&mut out.l, &mut out.r);
        subnormal += out.l.iter().chain(out.r.iter()).filter(|v| v.is_subnormal()).count();
        blocks += 1;
        assert!(blocks < 200, "the release never ended");
    }
    assert_eq!(subnormal, 0, "{subnormal} subnormal output samples during an 8 s release at -36 dB and velocity 0.001");
    e.render(&mut out.l, &mut out.r);
    assert!(out.l.iter().all(|v| v.to_bits() == 0));
    // Timing: the settled engine against a fresh one, same work.
    let time = |e: &mut Engine| -> f64 {
        let mut out = Stereo::silence(4_096);
        let start = Instant::now();
        for _ in 0..50 {
            e.render(&mut out.l, &mut out.r);
        }
        start.elapsed().as_secs_f64()
    };
    let mut fresh = engine(fs, &ParamValues::default());
    let (settled, baseline) = (time(&mut e), time(&mut fresh).max(1e-6));
    assert!(
        settled < baseline * 5.0 + 0.01,
        "the settled engine is {:.1}× slower than a fresh idle one: a denormal stall?",
        settled / baseline
    );
}

#[test]
fn queues_are_bounded() {
    // Note ends nobody drains: the queue holds its capacity and counts what it drops; it never grows.
    let fs = 48_000.0;
    let mut e = engine(fs, &flat_patch().with(P::Release, 0.005));
    let mut out = Stereo::silence(16);
    let capacity = mb_core::voice::NOTE_END_CAPACITY;
    let total = capacity + 500;
    let ((), heap) = guarded(|| {
        for i in 0..total {
            e.handle(&EventKind::NoteOn { channel: 0, key: (i % 100) as u8 + 10, note_id: i as i32, velocity: 1.0 });
            e.handle(&EventKind::NoteChoke { addr: NoteAddr { channel: -1, key: -1, note_id: i as i32 } });
            if i % 64 == 0 {
                e.render(&mut out.l, &mut out.r);
            }
        }
    });
    assert_eq!(heap, HeapUse::NONE);
    assert_eq!(e.bank().pending_note_ends(), capacity);
    assert_eq!(e.take_meter().note_ends_dropped, 500, "what did not fit is counted, not hidden");
    // The newest are kept, in order.
    let mut ids = Vec::new();
    e.drain_note_ends(|n| {
        ids.push(n.note_id);
        true
    });
    assert_eq!(ids.first().copied(), Some(500));
    assert_eq!(ids.last().copied(), Some(total as i32 - 1));
    assert!(ids.windows(2).all(|w| w[1] == w[0] + 1));
    // A sink that refuses keeps the rest queued.
    for i in 0..5 {
        e.handle(&EventKind::NoteOn { channel: 0, key: 60, note_id: i, velocity: 1.0 });
        e.handle(&EventKind::NoteChoke { addr: NoteAddr { channel: -1, key: -1, note_id: i } });
    }
    let mut taken = Vec::new();
    e.drain_note_ends(|n| {
        if taken.len() == 2 {
            return false;
        }
        taken.push(n.note_id);
        true
    });
    assert_eq!(taken, vec![0, 1]);
    assert_eq!(e.bank().pending_note_ends(), 3, "refused note ends wait for the next drain");
}
