//! MB-05 (engine side): event timing. Offsets at the first and last sample,
//! ties, zero-frame blocks, irregular partitions, dense valid event streams,
//! malformed and out-of-range input, the overflow policy, and sample-rate
//! changes. The same canonical timeline must give the same samples however
//! it is cut into blocks. The ABI side of MB-05 is in the adapter crates.

mod common;

use common::*;
use mb_core::analysis::{render, render_into, Rng, Stereo, Timeline};
use mb_core::engine::{Engine, PrepareSpec};
use mb_core::midi::{decode_midi1, EventBuffer, EventKind, NoteAddr, ANY, MAX_EVENTS};
use mb_core::params::{ParamId as P, ParamValues, DESCRIPTORS};

fn block(e: &mut Engine, events: &EventBuffer, frames: usize) -> Stereo {
    let mut out = Stereo::silence(frames);
    e.process_block(events, &mut out.l, &mut out.r);
    out
}

fn note_on(key: u8) -> EventKind {
    EventKind::NoteOn { channel: 0, key, note_id: ANY, velocity: 1.0 }
}

/// First sample that is not exactly zero.
fn onset(out: &Stereo) -> Option<usize> {
    (0..out.len()).find(|n| out.l[*n] != 0.0 || out.r[*n] != 0.0)
}

#[test]
fn an_event_lands_exactly_on_its_sample_including_the_first_and_the_last() {
    let fs = 48_000.0;
    // Depth 0 with dispersion 0 starts at sin(0) = 0 with envelope 0: the
    // first non-zero sample is the second sample of the note.
    let patch = flat_patch().with(P::Depth, 0.0);
    for offset in [0u32, 1, 63, 64, 100, 255] {
        let mut e = engine(fs, &patch);
        let mut b = EventBuffer::new();
        b.push(offset, note_on(69));
        let out = block(&mut e, &b, 256);
        if offset < 255 {
            assert_eq!(onset(&out), Some(offset as usize + 1), "note-on at {offset}");
        } else {
            assert_eq!(onset(&out), None, "a note-on at the last sample has only its zero sample in this block");
            b.clear();
            let next = block(&mut e, &b, 16);
            assert_eq!(onset(&next), Some(0), "and continues at once in the next block");
        }
    }
    // The same for a parameter: a gain step at sample k changes sample k (through the smoother).
    let mut reference = engine(fs, &patch);
    let mut b = EventBuffer::new();
    b.push(0, note_on(69));
    block(&mut reference, &b, 4_800);
    let mut stepped = engine(fs, &patch);
    block(&mut stepped, &b, 4_800);
    b.clear();
    let quiet = block(&mut reference, &b, 512);
    b.push(300, EventKind::Param { id: P::GainDb, plain: -36.0 });
    let changed = block(&mut stepped, &b, 512);
    let first_difference = (0..512).find(|n| quiet.l[*n] != changed.l[*n]);
    assert_eq!(first_difference, Some(300), "automation takes effect on exactly its own sample");
}

#[test]
fn events_out_of_range_of_the_block_are_applied_at_its_edges() {
    let fs = 48_000.0;
    let patch = flat_patch().with(P::Depth, 0.0);
    // An offset past the block is applied after the last sample.
    let mut e = engine(fs, &patch);
    let mut b = EventBuffer::new();
    b.push(10_000, note_on(69));
    let out = block(&mut e, &b, 128);
    assert_eq!(out.peak(), 0.0);
    assert_eq!(e.active_voices(), 1, "the note was still accepted");
    // An offset that goes backwards is applied at the cursor, in buffer order.
    let mut e = engine(fs, &patch);
    b.clear();
    b.push(100, note_on(69));
    b.push(40, EventKind::NoteOff { addr: NoteAddr::key(0, 69) }); // claims to be earlier
    let out = block(&mut e, &b, 256);
    assert_eq!(onset(&out), None, "on then off at the same cursor position: nothing sounds");
    assert_eq!(e.active_voices(), 0);
}

#[test]
fn ties_are_applied_in_buffer_order() {
    let fs = 48_000.0;
    let patch = flat_patch().with(P::Depth, 0.0);
    let off = EventKind::NoteOff { addr: NoteAddr::key(0, 69) };
    let pedal = |down| EventKind::Sustain { channel: 0, down };
    let run = |events: &[EventKind]| -> usize {
        let mut e = engine(fs, &patch);
        let mut b = EventBuffer::new();
        b.push(0, note_on(69));
        block(&mut e, &b, 1_000);
        b.clear();
        for k in events {
            b.push(50, *k);
        }
        block(&mut e, &b, 2_000);
        e.active_voices()
    };
    // Pedal down then key up at one sample: held. Key up then pedal down: released.
    assert_eq!(run(&[pedal(true), off]), 1);
    assert_eq!(run(&[off, pedal(true)]), 0);
    // Off then on of the same key at one sample is a retrigger: one (new) voice.
    assert_eq!(run(&[off, note_on(69)]), 1);
    // A parameter and a note at one sample: the note reads the parameter value that came before it in the buffer.
    let attack_of_note = |events: &[EventKind]| -> usize {
        let mut e = engine(fs, &patch.with(P::Attack, 0.002));
        let mut b = EventBuffer::new();
        for k in events {
            b.push(0, *k);
        }
        let out = block(&mut e, &b, 48_000);
        // Samples until the envelope reaches 99 % of the steady amplitude.
        let top = out.l[40_000..].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        (0..out.len()).find(|n| out.l[*n].abs() > 0.99 * top).unwrap()
    };
    let slow = EventKind::Param { id: P::Attack, plain: 0.5 };
    assert!(attack_of_note(&[slow, note_on(69)]) > 20_000, "parameter first: the note uses the new attack");
    assert!(attack_of_note(&[note_on(69), slow]) < 200, "note first: it latched the old attack");
}

#[test]
fn a_zero_frame_block_applies_events_and_renders_nothing() {
    let fs = 48_000.0;
    let mut e = engine(fs, &ParamValues::default());
    let mut b = EventBuffer::new();
    b.push(0, EventKind::Param { id: P::Ratio, plain: 2.75 });
    b.push(0, EventKind::Param { id: P::GainDb, plain: -3.0 });
    b.push(7, note_on(60)); // an offset into a block that has no samples
    let (mut l, mut r): (Vec<f32>, Vec<f32>) = (vec![], vec![]);
    e.process_block(&b, &mut l, &mut r);
    assert_eq!(e.values().get(P::Ratio), 2.75);
    assert_eq!(e.values().get(P::GainDb), -3.0);
    assert_eq!(e.active_voices(), 1);
    assert!(e.last_block_silent());
    // A zero-frame block in the middle of a stream does not disturb it.
    let patch = ParamValues::default();
    let mut t = Timeline::new();
    t.note(0, 4_000, 0, 60, 1.0);
    let (straight, _) = render(&patch, fs, &mut t, 6_000, &[512]);
    let mut e = engine(fs, &patch);
    let mut out = Stereo::silence(6_000);
    let mut b = EventBuffer::new();
    b.push(0, note_on(60));
    e.process_block(&b, &mut out.l[..2_000], &mut out.r[..2_000]);
    b.clear();
    e.process_block(&b, &mut [], &mut []);
    e.process_block(&b, &mut [], &mut []);
    e.process_block(&b, &mut out.l[2_000..4_000], &mut out.r[2_000..4_000]);
    b.push(0, EventKind::NoteOff { addr: NoteAddr::key(0, 60) });
    e.process_block(&b, &mut out.l[4_000..], &mut out.r[4_000..]);
    assert!(out.bit_equal(&straight));
}

/// A long, dense, valid performance: random notes on several channels with
/// and without IDs, pedals, bends, channel-mode messages and automation of
/// every parameter.
fn dense_timeline(seed: u64, frames: u64, events: usize) -> Timeline {
    let mut rng = Rng(seed);
    let mut t = Timeline::new();
    let mut next_id = 0;
    for _ in 0..events {
        let at = rng.below(frames);
        let channel = rng.below(4) as u8;
        match rng.below(20) {
            0..=7 => {
                let key = 30 + rng.below(70) as u8;
                let length = 1 + rng.below(6_000);
                let velocity = rng.range(0.05, 1.0) as f32;
                if rng.below(2) == 0 {
                    t.note(at, length, channel, key, velocity);
                } else {
                    next_id += 1;
                    t.note_id(at, length, channel, key, next_id, velocity);
                }
            }
            8..=14 => {
                let d = &DESCRIPTORS[rng.below(DESCRIPTORS.len() as u64) as usize];
                t.param(at, d.id, d.to_plain(rng.unit()));
            }
            15 => {
                t.at(at, EventKind::Sustain { channel, down: rng.below(2) == 0 });
            }
            16 | 17 => {
                t.at(at, EventKind::PitchBend { channel, value: rng.range(-1.0, 1.0) as f32 });
            }
            18 => {
                t.at(at, if rng.below(2) == 0 { EventKind::AllNotesOff { channel } } else { EventKind::ResetControllers { channel } });
            }
            _ => {
                t.at(
                    at,
                    if rng.below(3) == 0 {
                        EventKind::AllSoundOff { channel }
                    } else {
                        EventKind::NoteChoke { addr: NoteAddr { channel: channel as i16, key: -1, note_id: ANY } }
                    },
                );
            }
        }
    }
    t
}

#[test]
fn the_same_timeline_gives_the_same_samples_for_every_block_partition_and_rate() {
    for (seed, fs) in [(1u64, 44_100.0), (2, 48_000.0), (3, 96_000.0), (4, 192_000.0)] {
        let frames = (fs * 0.75) as usize;
        let mut t = dense_timeline(seed, frames as u64 - 1, 1_500);
        let patch = ParamValues::default().with(P::RatioLfoAmount, 0.2).with(P::DepthLfoAmount, 1.0).with(P::Release, 0.1);
        let (reference, ref_log) = render(&patch, fs, &mut t, frames, &[1]);
        assert!(reference.peak() > 0.02 && reference.is_finite());
        assert_eq!(ref_log.last.faults, 0);
        assert_eq!(ref_log.last.event_overflows, 0);
        for partition in PARTITIONS {
            let (out, log) = render(&patch, fs, &mut t, frames, partition);
            assert!(out.bit_equal(&reference), "fs {fs}: partition {partition:?} is not bit-identical to single-sample blocks");
            // Ownership ended the same way too: same note ends at the same absolute samples.
            // (The offset inside the block differs by construction; the absolute sample must not.)
            let absolute = |log: &mb_core::analysis::RenderLog| -> Vec<(u64, u8, u8, i32)> {
                log.note_ends.iter().map(|(at, n)| (*at, n.channel, n.key, n.note_id)).collect()
            };
            assert!(absolute(&log) == absolute(&ref_log), "fs {fs}: partition {partition:?} changed when notes ended");
            assert!(!log.note_ends.is_empty());
            assert_eq!(log.last.steals, ref_log.last.steals);
        }
    }
}

#[test]
fn a_block_may_carry_the_admitted_maximum_of_events() {
    // Exactly MAX_EVENTS valid events in one 8192-frame block: all are
    // applied, nothing overflows, and the result equals the same timeline in
    // single-sample blocks.
    let fs = 48_000.0;
    let mut t = Timeline::new();
    let mut rng = Rng(99);
    for i in 0..MAX_EVENTS as u64 {
        let at = i * 2;
        match i % 4 {
            0 => {
                t.at(at, note_on(36 + (i / 4 % 60) as u8));
            }
            1 => {
                t.param(at, P::Ratio, rng.range(1.1, 3.0));
            }
            2 => {
                t.at(at, EventKind::NoteOff { addr: NoteAddr::key(0, 36 + (i / 4 % 60) as u8) });
            }
            _ => {
                t.param(at, P::Depth, rng.range(0.0, 5.0));
            }
        }
    }
    assert_eq!(t.len(), MAX_EVENTS);
    let patch = ParamValues::default().with(P::Release, 0.01);
    let (big, big_log) = render(&patch, fs, &mut t, 8_192, &[8_192]);
    let (small, _) = render(&patch, fs, &mut t, 8_192, &[1]);
    assert!(big.bit_equal(&small));
    assert_eq!(big_log.last.event_overflows, 0);
    assert!(big.peak() > 0.001);
}

#[test]
fn an_overflowing_block_fails_closed_and_keeps_the_patch_consistent() {
    let fs = 48_000.0;
    let mut e = engine(fs, &ParamValues::default().with(P::Release, 4.0));
    // Sounding notes, a pedal and a bend from an earlier block.
    let mut b = EventBuffer::new();
    for key in [48u8, 55, 60] {
        b.push(0, note_on(key));
    }
    b.push(0, EventKind::Sustain { channel: 0, down: true });
    b.push(0, EventKind::PitchBend { channel: 0, value: 1.0 });
    // A note that ends in this block; the host has not collected its end yet.
    b.push(0, note_on(72));
    b.push(100, EventKind::NoteChoke { addr: NoteAddr::key(0, 72) });
    assert!(block(&mut e, &b, 2_000).peak() > 0.01);
    // The offending block: MAX_EVENTS + 600 events with notes and automation mixed.
    b.clear();
    for i in 0..(MAX_EVENTS + 600) as u32 {
        match i % 3 {
            0 => b.push(i % 512, note_on(40 + (i % 50) as u8)),
            1 => b.push(i % 512, EventKind::Param { id: P::Ratio, plain: 1.1 + (i % 19) as f64 * 0.1 }),
            _ => b.push(i % 512, EventKind::Param { id: P::Decay, plain: (i % 9) as f64 * 0.1 }),
        }
    }
    assert!(b.overflowed());
    // What the host's last values were, over the whole block.
    let mut want_ratio = 0.0;
    let mut want_decay = 0.0;
    for i in 0..(MAX_EVENTS + 600) as u32 {
        match i % 3 {
            1 => want_ratio = (1.1 + (i % 19) as f64 * 0.1).clamp(1.1, 3.0),
            2 => want_decay = (i % 9) as f64 * 0.1,
            _ => {}
        }
    }
    let out = block(&mut e, &b, 512);
    assert!(out.l.iter().chain(out.r.iter()).all(|v| v.to_bits() == 0), "the overflow block is exact silence");
    assert_eq!(e.active_voices(), 0, "every note was dropped");
    assert_eq!(e.bank().held_notes(), 0);
    assert!(!e.bank().sustain_down(0), "the pedal was reset");
    assert_eq!(e.values().get(P::Ratio), want_ratio, "the patch holds the last automated value of the block");
    assert_eq!(e.values().get(P::Decay), want_decay);
    let m = e.take_meter();
    assert_eq!(m.event_overflows, 1, "the overflow is reported");
    // The host still learns which notes ended: the one from before the
    // overflow and the three voices the overflow cut, at the block's start.
    let mut ended = Vec::new();
    e.drain_note_ends(|end| {
        ended.push((end.key, end.offset));
        true
    });
    assert_eq!(ended, [(72, 0), (48, 0), (55, 0), (60, 0)], "note ends across an overflow");
    assert_eq!(m.note_ends_dropped, 0);
    // The next block is normal again: a new note plays, at the unbent pitch.
    b.clear();
    b.push(0, note_on(69));
    let next = block(&mut e, &b, 4_800);
    assert!(next.peak() > 0.01);
    assert!((e.take_meter().fundamental - 440.0).abs() < 0.01, "the bend was reset with everything else");
    // No stale note-off can do harm afterwards.
    b.clear();
    for key in [48u8, 55, 60] {
        b.push(0, EventKind::NoteOff { addr: NoteAddr::key(0, key) });
    }
    block(&mut e, &b, 64);
    assert_eq!(e.active_voices(), 1);
}

#[test]
fn malformed_and_out_of_range_events_are_dropped_counted_or_clamped() {
    let fs = 48_000.0;
    let mut e = engine(fs, &ParamValues::default());
    let mut b = EventBuffer::new();
    // Malformed protocol values never become events.
    b.push_checked(0, EventKind::note_on(16, 60, ANY, 0.5));
    b.push_checked(0, EventKind::note_on(0, 128, ANY, 0.5));
    b.push_checked(0, EventKind::note_on(0, 60, ANY, f64::NAN));
    b.push_checked(0, EventKind::note_off(0, 200, ANY));
    b.push_checked(0, EventKind::pitch_bend(99, 0.0));
    b.push_checked(0, EventKind::param(P::Ratio, f64::INFINITY));
    b.push_checked(0, decode_midi1([0x90, 0xFF, 0x40])); // malformed MIDI: ignored, counted
    assert_eq!(b.len(), 0);
    assert_eq!(b.malformed(), 7);
    let out = block(&mut e, &b, 256);
    assert_eq!(out.peak(), 0.0);
    assert_eq!(e.active_voices(), 0);
    assert_eq!(e.values(), &ParamValues::default(), "nothing changed");
    assert_eq!(e.take_meter().malformed_events, 7);
    // Hand-built events with impossible fields are refused by the engine itself.
    e.handle(&EventKind::NoteOn { channel: 200, key: 60, note_id: ANY, velocity: 1.0 });
    e.handle(&EventKind::NoteOn { channel: 0, key: 200, note_id: ANY, velocity: 1.0 });
    e.handle(&EventKind::NoteOn { channel: 0, key: 60, note_id: ANY, velocity: f32::NAN });
    e.handle(&EventKind::PitchBend { channel: 0, value: f32::NAN });
    e.handle(&EventKind::PitchBend { channel: 77, value: 0.5 });
    e.handle(&EventKind::Sustain { channel: 77, down: true });
    e.handle(&EventKind::AllSoundOff { channel: 77 });
    e.handle(&EventKind::AllNotesOff { channel: 77 });
    e.handle(&EventKind::ResetControllers { channel: 77 });
    e.handle(&EventKind::NoteOff { addr: NoteAddr { channel: 77, key: 300, note_id: -5 } });
    e.handle(&EventKind::NoteChoke { addr: NoteAddr { channel: 77, key: 300, note_id: -5 } });
    e.handle(&EventKind::NoteOn { channel: 0, key: 60, note_id: -2, velocity: 1.0 });
    // A channel of 256 must not wrap to channel 0 and release its note.
    e.handle(&EventKind::NoteOff { addr: NoteAddr { channel: 256, key: 60, note_id: 3 } });
    assert_eq!(e.active_voices(), 0);
    assert_eq!(e.take_meter().malformed_events, 7 + 13, "every one of the thirteen is counted");
    // Finite out-of-range automation clamps; non-finite is ignored.
    for d in DESCRIPTORS.iter() {
        e.handle(&EventKind::Param { id: d.id, plain: 1.0e12 });
        assert_eq!(e.values().get(d.id), d.max);
        e.handle(&EventKind::Param { id: d.id, plain: -1.0e12 });
        assert_eq!(e.values().get(d.id), d.min);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            e.handle(&EventKind::Param { id: d.id, plain: bad });
            assert_eq!(e.values().get(d.id), d.min, "{}: non-finite automation must be ignored", d.key);
        }
    }
    // Out-of-range velocity and bend clamp.
    let mut e = engine(fs, &flat_patch().with(P::VelocityAmp, 1.0).with(P::Depth, 0.0));
    e.handle(&EventKind::NoteOn { channel: 0, key: 69, note_id: ANY, velocity: 9.0 });
    e.handle(&EventKind::PitchBend { channel: 0, value: -40.0 });
    let mut out = Stereo::silence(9_600);
    e.render(&mut out.l, &mut out.r);
    assert!(out.peak() <= 0.25 * 0.7072, "velocity 9 is velocity 1: {}", out.peak());
    assert!((e.take_meter().fundamental as f64 - hz(67.0)).abs() < 0.05, "bend -40 is bend -1 (two semitones down)");
}

#[test]
fn sample_rate_changes_between_activations_keep_pitch_and_time() {
    // A host changes the rate by deactivating and activating: a new engine
    // with the same patch. Pitch, envelope times and smoothing times hold.
    let patch = flat_patch().with(P::Depth, 2.0).with(P::Attack, 0.05).with(P::Release, 0.1).with(P::Sustain, 0.5).with(P::DecayTime, 0.05);
    let mut results = Vec::new();
    for fs in RATES.iter().copied().chain([32_000.0, 88_200.0, 176_400.0]) {
        let mut e = Engine::new(PrepareSpec { sample_rate: fs, max_block: 1024 }, &patch).unwrap();
        let mut t = Timeline::new();
        t.note(0, (fs * 0.2) as u64, 0, 69, 1.0);
        let frames = (fs * 0.5) as usize;
        let (out, _) = render_into(&mut e, &mut t, frames, &[1024]);
        let last = out.last_nonzero().unwrap() as f64 / fs;
        // Note-off at 0.2 s plus 0.1 s of release.
        assert!((last - 0.3).abs() < 0.001, "fs {fs}: sound ended at {last:.4} s");
        // Level in the sustain (0.11..0.19 s): root at 0.5 × the normalized weight.
        let (a, b) = ((fs * 0.11) as usize, (fs * 0.19) as usize);
        let x: Vec<f64> = out.l[a..b].iter().map(|v| *v as f64).collect();
        let (amp, _) = mb_core::analysis::tone(&x, fs, 440.0);
        results.push((fs, amp));
    }
    for (fs, amp) in results.iter() {
        assert!((amp / results[0].1 - 1.0).abs() < 1e-3, "fs {fs}: level {amp} differs from {}", results[0].1);
    }
}
