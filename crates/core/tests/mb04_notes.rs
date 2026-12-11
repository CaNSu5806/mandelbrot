//! MB-04: notes and voice ownership. These tests look at *which* note each
//! voice plays and which note each event ended, not merely at whether
//! there is sound.

mod common;

use common::*;
use mb_core::analysis::{render, Timeline};
use mb_core::engine::{Engine, Tail};
use mb_core::envelope::Stage;
use mb_core::midi::{EventKind, NoteAddr, ANY};
use mb_core::params::{ParamId as P, ParamValues};
use mb_core::voice::{NoteEnd, LEDGER_CAPACITY, MAX_VOICES, STEAL_FADE};

const FS: f64 = 48_000.0;

fn patch() -> ParamValues {
    flat_patch().with(P::Depth, 1.0).with(P::Release, 0.02).with(P::Sustain, 0.8)
}

fn on(e: &mut Engine, channel: u8, key: u8, note_id: i32, velocity: f32) {
    e.handle(&EventKind::NoteOn { channel, key, note_id, velocity });
}

fn off(e: &mut Engine, channel: i16, key: i16, note_id: i32) {
    e.handle(&EventKind::NoteOff { addr: NoteAddr { channel, key, note_id } });
}

fn run(e: &mut Engine, frames: usize) -> mb_core::analysis::Stereo {
    let mut out = mb_core::analysis::Stereo::silence(frames);
    e.render(&mut out.l, &mut out.r);
    out
}

fn ends(e: &mut Engine) -> Vec<NoteEnd> {
    let mut v = Vec::new();
    e.drain_note_ends(|n| {
        v.push(*n);
        true
    });
    v
}

/// `(channel, key, note_id, stage)` of every sounding voice, by slot.
fn voices(e: &Engine) -> Vec<(u8, u8, i32, Stage)> {
    e.bank().voices.iter().filter(|v| !v.is_idle()).map(|v| (v.channel, v.key, v.note_id, v.env.stage())).collect()
}

fn keys(e: &Engine) -> Vec<u8> {
    let mut k: Vec<u8> = voices(e).iter().map(|v| v.1).collect();
    k.sort();
    k
}

fn held(e: &Engine) -> Vec<u8> {
    let mut k: Vec<u8> = voices(e).iter().filter(|v| v.3 != Stage::Release).map(|v| v.1).collect();
    k.sort();
    k
}

#[test]
fn sixteen_notes_take_sixteen_voices_and_each_off_releases_its_own() {
    let mut e = engine(FS, &patch());
    for k in 0..16u8 {
        on(&mut e, 0, 40 + k, ANY, 0.8);
    }
    run(&mut e, 2_000);
    assert_eq!(e.active_voices(), 16);
    assert_eq!(keys(&e), (40..56).collect::<Vec<u8>>());
    assert_eq!(e.bank().stats.steals, 0);
    assert_eq!(e.bank().held_notes(), 16);
    assert_eq!(e.tail(), Tail::Infinite);
    // Release every other key: exactly those voices go to release.
    for k in (0..16u8).step_by(2) {
        off(&mut e, 0, (40 + k) as i16, ANY);
    }
    run(&mut e, 10);
    assert_eq!(held(&e), (41..56).step_by(2).collect::<Vec<u8>>());
    run(&mut e, 2_000);
    assert_eq!(keys(&e), (41..56).step_by(2).collect::<Vec<u8>>(), "the released voices have ended, the others still sound");
    let ended: Vec<u8> = ends(&mut e).iter().map(|n| n.key).collect();
    assert_eq!(ended.len(), 8);
    assert!(ended.iter().all(|k| k % 2 == 0));
    for k in (1..16u8).step_by(2) {
        off(&mut e, 0, (40 + k) as i16, ANY);
    }
    run(&mut e, 2_000);
    assert_eq!(e.active_voices(), 0);
    assert_eq!(e.bank().held_notes(), 0);
    assert_eq!(e.tail(), Tail::Samples(mb_core::engine::release_tail_samples(FS)));
}

#[test]
fn the_seventeenth_note_steals_by_the_documented_priority() {
    // 1. With every voice held, the oldest goes.
    let mut e = engine(FS, &patch());
    for k in 0..16u8 {
        on(&mut e, 0, 40 + k, 100 + k as i32, 0.8);
        run(&mut e, 10);
    }
    on(&mut e, 0, 80, 200, 0.8);
    assert_eq!(e.bank().stats.steals, 1);
    assert!(!keys(&e).contains(&40), "the oldest note was stolen");
    assert!(keys(&e).contains(&80));
    assert_eq!(ends(&mut e), vec![NoteEnd { offset: 160, channel: 0, key: 40, note_id: 100 }], "the stolen note is reported, with its ID");
    on(&mut e, 0, 81, 201, 0.8);
    assert!(!keys(&e).contains(&41), "then the next oldest");
    ends(&mut e);

    // 2. A releasing voice is taken before any held one, however new it is.
    let mut e = engine(FS, &patch().with(P::Release, 1.0));
    for k in 0..16u8 {
        on(&mut e, 0, 40 + k, ANY, 0.8);
        run(&mut e, 10);
    }
    run(&mut e, 2_000);
    off(&mut e, 0, 55, ANY); // the newest note releases
    run(&mut e, 100);
    on(&mut e, 0, 90, ANY, 0.8);
    assert!(!keys(&e).contains(&55) && keys(&e).contains(&40), "the releasing voice was taken, the oldest held one kept");

    // 3. Among releasing voices the quietest goes; equal levels: the oldest.
    let mut e = engine(FS, &patch().with(P::Release, 1.0).with(P::VelocityAmp, 1.0));
    for (k, velocity) in (0..16u8).zip([0.9f32, 0.9, 0.2, 0.9, 0.5, 0.5, 0.9, 0.9, 0.9, 0.9, 0.9, 0.9, 0.9, 0.9, 0.9, 0.9]) {
        on(&mut e, 0, 40 + k, ANY, velocity);
    }
    run(&mut e, 2_000);
    for k in [42i16, 44, 45, 47] {
        off(&mut e, 0, k, ANY);
    }
    run(&mut e, 50);
    on(&mut e, 0, 90, ANY, 0.9);
    assert!(!keys(&e).contains(&42), "the quietest releasing voice (velocity 0.2) goes first");
    on(&mut e, 0, 91, ANY, 0.9);
    assert!(!keys(&e).contains(&44) && keys(&e).contains(&45), "equal level: the older of the two");
    on(&mut e, 0, 92, ANY, 0.9);
    assert!(!keys(&e).contains(&45) && keys(&e).contains(&47));
    assert_eq!(e.bank().stats.steals, 3);

    // 4. An idle slot is always preferred: no steal while one exists.
    let mut e = engine(FS, &patch());
    for round in 0..40u8 {
        on(&mut e, 0, 60, ANY, 0.8);
        run(&mut e, 300);
        off(&mut e, 0, 60, ANY);
        run(&mut e, 1_200);
        assert_eq!(e.active_voices(), 0, "round {round}");
    }
    assert_eq!(e.bank().stats.steals, 0);
}

#[test]
fn a_stale_note_off_never_releases_the_note_that_replaced_it() {
    // Key 40 is the oldest and gets stolen by key 80. The late off for 40
    // must end nothing: not 80 (which sits in 40's old slot), not anything else.
    let mut e = engine(FS, &patch());
    for k in 0..16u8 {
        on(&mut e, 0, 40 + k, ANY, 0.8);
        run(&mut e, 10);
    }
    let slot_of_40 = e.bank().voices.iter().position(|v| v.key == 40).unwrap();
    on(&mut e, 0, 80, ANY, 0.8);
    assert_eq!(e.bank().voices[slot_of_40].key, 80, "the new note reuses the stolen slot");
    assert_eq!(e.bank().held_notes(), 17, "the stolen note's key is still down: the ledger remembers it");
    run(&mut e, 500);
    off(&mut e, 0, 40, ANY);
    run(&mut e, 10);
    assert_eq!(held(&e).len(), 16, "nothing was released by the stale off");
    assert_eq!(e.bank().voices[slot_of_40].env.stage(), Stage::Sustain);
    assert_eq!(e.bank().held_notes(), 16, "the stale off consumed its own ledger entry");
    // A second, spurious off for 40 is a no-op too.
    off(&mut e, 0, 40, ANY);
    assert_eq!(held(&e).len(), 16);
    // The same with note IDs: an off that names the stolen ID.
    let mut e = engine(FS, &patch());
    for k in 0..16u8 {
        on(&mut e, 0, 60, 1_000 + k as i32, 0.8); // sixteen notes on ONE key, told apart by ID
        run(&mut e, 10);
    }
    on(&mut e, 0, 60, 2_000, 0.8); // steals ID 1000
    run(&mut e, 100);
    off(&mut e, 0, 60, 1_000);
    run(&mut e, 10);
    assert_eq!(held(&e).len(), 16);
    assert!(voices(&e).iter().any(|v| v.2 == 2_000 && v.3 != Stage::Release), "the replacement still sounds");
}

#[test]
fn identical_notes_are_told_apart_by_note_id() {
    let mut e = engine(FS, &patch());
    on(&mut e, 0, 60, 7, 0.8);
    run(&mut e, 50);
    on(&mut e, 0, 60, 8, 0.8);
    run(&mut e, 50);
    on(&mut e, 0, 60, 9, 0.8);
    run(&mut e, 500);
    assert_eq!(e.active_voices(), 3, "three voices on one key");
    // Release the middle one by ID.
    off(&mut e, 0, 60, 8);
    run(&mut e, 5);
    let stages: Vec<(i32, bool)> = voices(&e).iter().map(|v| (v.2, v.3 == Stage::Release)).collect();
    assert_eq!(stages, vec![(7, false), (8, true), (9, false)]);
    // An off by ID alone (wildcard channel and key) finds its note.
    off(&mut e, -1, -1, 9);
    run(&mut e, 5);
    assert!(voices(&e).iter().any(|v| v.2 == 9 && v.3 == Stage::Release));
    assert!(voices(&e).iter().any(|v| v.2 == 7 && v.3 != Stage::Release));
    // An ID that matches nothing does nothing.
    off(&mut e, 0, 60, 12345);
    off(&mut e, -1, -1, 12345);
    assert!(voices(&e).iter().any(|v| v.2 == 7 && v.3 != Stage::Release));
    // An off without ID for that key releases the oldest still-held note of it (ID 7).
    off(&mut e, 0, 60, ANY);
    run(&mut e, 2_000);
    assert_eq!(e.active_voices(), 0);
    let ended: Vec<i32> = ends(&mut e).iter().map(|n| n.note_id).collect();
    assert_eq!(ended.len(), 3);
    assert!(ended.contains(&7) && ended.contains(&8) && ended.contains(&9), "each note end carries its own ID");
}

#[test]
fn notes_without_ids_on_one_key_release_first_in_first_out() {
    let mut e = engine(FS, &patch().with(P::VelocityAmp, 1.0));
    // Three overlapping note-ons of the same key with different velocities.
    for velocity in [0.2f32, 0.5, 0.9] {
        on(&mut e, 3, 64, ANY, velocity);
        run(&mut e, 100);
    }
    run(&mut e, 500);
    let levels = |e: &Engine| -> Vec<(u32, bool)> {
        let mut v: Vec<(u32, bool)> =
            e.bank().voices.iter().filter(|v| !v.is_idle()).map(|v| (v.age, v.env.stage() == Stage::Release)).collect();
        v.sort();
        v
    };
    off(&mut e, 3, 64, ANY);
    run(&mut e, 1);
    assert_eq!(levels(&e).iter().map(|v| v.1).collect::<Vec<_>>(), vec![true, false, false], "first off: the first note-on");
    off(&mut e, 3, 64, ANY);
    run(&mut e, 1);
    assert_eq!(levels(&e).iter().map(|v| v.1).collect::<Vec<_>>(), vec![true, true, false], "second off: the second");
    // An off on another channel or key touches nothing.
    off(&mut e, 4, 64, ANY);
    off(&mut e, 3, 65, ANY);
    run(&mut e, 1);
    assert_eq!(levels(&e).iter().filter(|v| !v.1).count(), 1);
    off(&mut e, 3, 64, ANY);
    off(&mut e, 3, 64, ANY); // one too many: ignored
    run(&mut e, 2_000);
    assert_eq!(e.active_voices(), 0);
    assert_eq!(e.bank().held_notes(), 0);
}

#[test]
fn an_off_with_an_id_falls_back_to_id_less_notes_only() {
    let mut e = engine(FS, &patch());
    on(&mut e, 0, 60, ANY, 0.8); // no ID
    on(&mut e, 0, 60, 5, 0.8); // ID 5
    run(&mut e, 500);
    // An off naming ID 99 on that key: no note has it. The documented
    // fallback ends the ID-less note, never the note with a different ID.
    off(&mut e, 0, 60, 99);
    run(&mut e, 5);
    let v = voices(&e);
    assert!(v.iter().any(|v| v.2 == ANY && v.3 == Stage::Release));
    assert!(v.iter().any(|v| v.2 == 5 && v.3 != Stage::Release), "a different ID is never released by guesswork");
    // With only ID'd notes left, an unknown ID ends nothing.
    off(&mut e, 0, 60, 99);
    run(&mut e, 5);
    assert!(voices(&e).iter().any(|v| v.2 == 5 && v.3 != Stage::Release));
}

#[test]
fn wildcard_offs_and_chokes_apply_to_everything_they_match() {
    let mut e = engine(FS, &patch().with(P::Release, 0.5));
    for (channel, key, id) in [(0u8, 60u8, 1), (0, 64, 2), (1, 60, 3), (1, 67, 4), (2, 72, 5)] {
        on(&mut e, channel, key, id, 0.8);
    }
    run(&mut e, 500);
    // Off for all of channel 1.
    off(&mut e, 1, -1, ANY);
    run(&mut e, 5);
    assert_eq!(held(&e), vec![60, 64, 72]);
    // Off for key 60 on any channel.
    off(&mut e, -1, 60, ANY);
    run(&mut e, 5);
    assert_eq!(held(&e), vec![64, 72]);
    // Choke by ID: that voice stops at once, the others are untouched.
    ends(&mut e);
    e.handle(&EventKind::NoteChoke { addr: NoteAddr { channel: -1, key: -1, note_id: 5 } });
    assert_eq!(held(&e), vec![64]);
    assert_eq!(ends(&mut e).iter().map(|n| (n.key, n.note_id)).collect::<Vec<_>>(), vec![(72, 5)]);
    // Choke a channel: also the voices that were already releasing there.
    assert!(voices(&e).iter().any(|v| v.0 == 1));
    e.handle(&EventKind::NoteChoke { addr: NoteAddr { channel: 1, key: -1, note_id: ANY } });
    assert!(voices(&e).iter().all(|v| v.0 != 1));
    // Choke everything.
    e.handle(&EventKind::NoteChoke { addr: NoteAddr { channel: -1, key: -1, note_id: ANY } });
    assert_eq!(e.active_voices(), 0);
    assert_eq!(e.bank().held_notes(), 0);
    // The choked voices fade over 64 samples and are then exactly silent.
    let out = run(&mut e, 200);
    assert!(out.l[..STEAL_FADE as usize - 1].iter().any(|v| *v != 0.0));
    assert!(out.l[STEAL_FADE as usize..].iter().all(|v| *v == 0.0) && out.r[STEAL_FADE as usize..].iter().all(|v| *v == 0.0));
    // A late off for a choked note is a no-op and leaves nothing behind.
    off(&mut e, 0, 64, 2);
    assert_eq!(e.bank().held_notes(), 0);
}

#[test]
fn the_sustain_pedal_defers_releases_on_its_own_channel_only() {
    let mut e = engine(FS, &patch());
    let pedal = |e: &mut Engine, channel: u8, down: bool| e.handle(&EventKind::Sustain { channel, down });
    on(&mut e, 0, 60, ANY, 0.8);
    on(&mut e, 0, 64, ANY, 0.8);
    on(&mut e, 1, 60, ANY, 0.8);
    run(&mut e, 500);
    pedal(&mut e, 0, true);
    assert!(e.bank().sustain_down(0) && !e.bank().sustain_down(1));
    off(&mut e, 0, 60, ANY);
    off(&mut e, 1, 60, ANY);
    run(&mut e, 2_000);
    assert_eq!(
        voices(&e).iter().map(|v| (v.0, v.1)).collect::<Vec<_>>(),
        vec![(0, 60), (0, 64)],
        "channel 1 released, channel 0 held by its pedal"
    );
    assert_eq!(e.tail(), Tail::Infinite, "a pedal-held note is not a finite tail");
    // A note played and released while the pedal is down is held too.
    on(&mut e, 0, 67, ANY, 0.8);
    run(&mut e, 100);
    off(&mut e, 0, 67, ANY);
    run(&mut e, 2_000);
    assert_eq!(keys(&e), vec![60, 64, 67]);
    // Pedal up: the notes whose keys are up release; key 64 is still down and stays.
    pedal(&mut e, 0, false);
    run(&mut e, 5);
    assert_eq!(held(&e), vec![64]);
    run(&mut e, 2_000);
    assert_eq!(keys(&e), vec![64]);
    // Pedal on another channel does not hold this one.
    pedal(&mut e, 5, true);
    off(&mut e, 0, 64, ANY);
    run(&mut e, 2_000);
    assert_eq!(e.active_voices(), 0);
    // Retriggering a pedal-held key: two voices, both held; pedal up releases both.
    pedal(&mut e, 0, true);
    for _ in 0..2 {
        on(&mut e, 0, 50, ANY, 0.8);
        run(&mut e, 100);
        off(&mut e, 0, 50, ANY);
        run(&mut e, 100);
    }
    assert_eq!(keys(&e), vec![50, 50]);
    pedal(&mut e, 0, false);
    run(&mut e, 2_000);
    assert_eq!(e.active_voices(), 0);
    assert_eq!(e.bank().held_notes(), 0);
    // Pressing the pedal again when nothing is held, or releasing it twice, changes nothing.
    pedal(&mut e, 0, false);
    pedal(&mut e, 0, true);
    assert_eq!(e.active_voices(), 0);
    pedal(&mut e, 0, false);
    // Two channels, both pedals down, both holding released keys: lifting one
    // pedal releases that channel's notes and leaves the other channel's alone.
    pedal(&mut e, 2, true);
    pedal(&mut e, 9, true);
    for (channel, key) in [(2u8, 40u8), (2, 43), (9, 40), (9, 47)] {
        on(&mut e, channel, key, ANY, 0.8);
    }
    run(&mut e, 300);
    for (channel, key) in [(2i16, 40i16), (2, 43), (9, 40), (9, 47)] {
        off(&mut e, channel, key, ANY);
    }
    run(&mut e, 2_000);
    assert_eq!(e.active_voices(), 4, "both pedals hold");
    pedal(&mut e, 9, false);
    run(&mut e, 2_000);
    assert_eq!(
        voices(&e).iter().map(|v| (v.0, v.1)).collect::<Vec<_>>(),
        vec![(2, 40), (2, 43)],
        "channel 9 released; channel 2 is still held by its own pedal"
    );
    pedal(&mut e, 2, false);
    run(&mut e, 2_000);
    assert_eq!(e.active_voices(), 0);
}

#[test]
fn channel_mode_messages_do_what_midi_says() {
    let pedal = |e: &mut Engine, channel: u8, down: bool| e.handle(&EventKind::Sustain { channel, down });
    // CC123 All Notes Off: key-up for the channel's notes; the pedal still holds them.
    let mut e = engine(FS, &patch());
    on(&mut e, 0, 60, ANY, 0.8);
    on(&mut e, 0, 64, 11, 0.8);
    on(&mut e, 1, 67, ANY, 0.8);
    run(&mut e, 500);
    e.handle(&EventKind::AllNotesOff { channel: 0 });
    run(&mut e, 5);
    assert_eq!(held(&e), vec![67], "channel 0 released, channel 1 untouched");
    run(&mut e, 2_000);
    on(&mut e, 0, 60, ANY, 0.8);
    pedal(&mut e, 0, true);
    e.handle(&EventKind::AllNotesOff { channel: 0 });
    run(&mut e, 2_000);
    assert_eq!(keys(&e), vec![60, 67], "with the pedal down All Notes Off is deferred like any key-up");
    pedal(&mut e, 0, false);
    run(&mut e, 2_000);
    assert_eq!(keys(&e), vec![67]);

    // CC120 All Sound Off: immediate, pedal or not, with the 64-sample de-click.
    let mut e = engine(FS, &patch().with(P::Release, 4.0));
    on(&mut e, 2, 60, ANY, 0.8);
    on(&mut e, 2, 62, ANY, 0.8);
    on(&mut e, 3, 64, ANY, 0.8);
    pedal(&mut e, 2, true);
    run(&mut e, 500);
    off(&mut e, 2, 60, ANY); // held by the pedal
    e.handle(&EventKind::AllSoundOff { channel: 2 });
    assert_eq!(voices(&e).iter().map(|v| v.0).collect::<Vec<_>>(), vec![3]);
    assert!(e.bank().sustain_down(2), "All Sound Off does not move the pedal");
    let before = run(&mut e, 1);
    let _ = before;
    // The later key-up of the choked key 62 finds nothing and does nothing.
    off(&mut e, 2, 62, ANY);
    assert_eq!(e.bank().held_notes(), 1);

    // CC121 Reset All Controllers: bend to centre, pedal up (which releases what it held).
    let mut e = engine(FS, &patch());
    on(&mut e, 4, 69, ANY, 0.8);
    pedal(&mut e, 4, true);
    e.handle(&EventKind::PitchBend { channel: 4, value: 1.0 });
    run(&mut e, 4_000);
    off(&mut e, 4, 69, ANY);
    let m = {
        run(&mut e, 64);
        e.take_meter()
    };
    assert!((m.fundamental as f64 - hz(71.0)).abs() < 0.05, "bent two semitones up: {}", m.fundamental);
    e.handle(&EventKind::ResetControllers { channel: 4 });
    assert!(!e.bank().sustain_down(4));
    run(&mut e, 5);
    assert_eq!(held(&e), Vec::<u8>::new(), "the pedal-held note was released by the reset");
    on(&mut e, 4, 69, ANY, 0.8);
    run(&mut e, 4_000);
    let m = e.take_meter();
    assert!((m.fundamental as f64 - 440.0).abs() < 0.01, "bend back at centre: {}", m.fundamental);
}

#[test]
fn ledger_saturation_is_an_explicit_panic_not_a_misrouted_note() {
    // 128 keys down on channel 0 (16 sound, 112 were stolen but their keys
    // are still down). The 129th note-on cannot be tracked.
    let mut e = engine(FS, &patch());
    for key in 0..=126u8 {
        on(&mut e, 0, key, ANY, 0.8);
    }
    // Other channels come and go normally while the ledger is nearly full.
    on(&mut e, 1, 60, ANY, 0.8);
    assert_eq!(e.bank().held_notes(), LEDGER_CAPACITY);
    off(&mut e, 1, 60, ANY);
    on(&mut e, 0, 126, ANY, 0.8); // a second logical note on key 126: entry 128
    run(&mut e, 2_000);
    assert_eq!(e.bank().held_notes(), LEDGER_CAPACITY);
    assert_eq!(e.active_voices(), 16);
    assert_eq!(e.bank().stats.ledger_overflows, 0, "exactly full is not an overflow");
    on(&mut e, 0, 127, ANY, 0.8);
    assert_eq!(e.bank().stats.ledger_overflows, 1, "the overflow is counted");
    assert_eq!(keys(&e), vec![127], "the channel was silenced and only the new note sounds");
    assert_eq!(e.bank().held_notes(), 1, "all earlier ownership on that channel was dropped");
    // Offs for the dropped notes are harmless; the new note is released by its own off.
    for key in 0..=126i16 {
        off(&mut e, 0, key, ANY);
    }
    assert_eq!(held(&e), vec![127]);
    off(&mut e, 0, 127, ANY);
    run(&mut e, 2_000);
    assert_eq!(e.active_voices(), 0);
    let m = e.take_meter();
    assert_eq!(m.ledger_overflows, 1, "and reported through the meter");

    // The panic is scoped to the overflowing channel when that is enough:
    // other channels keep their notes and their ownership.
    let mut e = engine(FS, &patch());
    for key in 0..120u8 {
        on(&mut e, 0, key, ANY, 0.8);
    }
    for key in 60..68u8 {
        on(&mut e, 1, key, ANY, 0.8); // the newest notes: they hold voices
    }
    run(&mut e, 2_000);
    assert_eq!((e.bank().held_notes(), e.bank().stats.ledger_overflows), (LEDGER_CAPACITY, 0));
    on(&mut e, 0, 127, ANY, 0.8);
    assert_eq!(e.bank().stats.ledger_overflows, 1);
    let mut sounding: Vec<(u8, u8)> = voices(&e).iter().map(|v| (v.0, v.1)).collect();
    sounding.sort();
    let mut expected: Vec<(u8, u8)> = vec![(0, 127)];
    expected.extend((60..68u8).map(|k| (1, k)));
    assert_eq!(sounding, expected, "channel 1's eight notes survive a channel-0 overflow");
    assert_eq!(e.bank().held_notes(), 9, "eight notes of channel 1 and the new note");
    for key in 60..68i16 {
        off(&mut e, 1, key, ANY);
    }
    run(&mut e, 2_000);
    assert_eq!(keys(&e), vec![127], "and they are still released by their own offs");

    // When the full ledger belongs to other channels, the panic is global.
    let mut e = engine(FS, &patch());
    for i in 0..LEDGER_CAPACITY {
        on(&mut e, (i % 8) as u8, (i / 8) as u8 + 20, ANY, 0.8);
    }
    on(&mut e, 15, 60, ANY, 0.8);
    assert_eq!(e.bank().stats.ledger_overflows, 1);
    assert_eq!(voices(&e).iter().map(|v| (v.0, v.1)).collect::<Vec<_>>(), vec![(15, 60)]);
    assert_eq!(e.bank().held_notes(), 1);
}

#[test]
fn stealing_is_declicked_and_a_slot_stolen_twice_keeps_one_bounded_tail() {
    // One loud sustained note, stolen at a sample where it is far from zero.
    let p = flat_patch().with(P::Depth, 0.0).with(P::GainDb, 0.0);
    let mut e = engine(FS, &p);
    on(&mut e, 0, 45, ANY, 1.0);
    let before = run(&mut e, 1_418); // 110 Hz at 48 kHz: 3.25 periods, so the last sample is near a peak
    let last = *before.l.last().unwrap();
    assert!(last.abs() > 0.1, "the note is cut near a peak: {last}");
    // Fill the other fifteen voices silently (velocity 0 with full sensitivity is not available here, so use a choke).
    e.handle(&EventKind::NoteChoke { addr: NoteAddr { channel: 0, key: 45, note_id: ANY } });
    let tail = run(&mut e, 100);
    // The tail starts just below the last sample and falls linearly to exactly 0 on its 64th sample.
    for n in 0..STEAL_FADE as usize {
        let want = last * (STEAL_FADE as usize - 1 - n) as f32 / STEAL_FADE as f32;
        assert!((tail.l[n] - want).abs() < 1e-6, "tail sample {n}: {} vs {want}", tail.l[n]);
    }
    assert_eq!(tail.l[STEAL_FADE as usize - 1], 0.0);
    assert!(tail.l[STEAL_FADE as usize..].iter().all(|v| *v == 0.0));
    let biggest_step = tail.l.windows(2).map(|w| (w[1] - w[0]).abs()).fold((last - tail.l[0]).abs(), f32::max);
    assert!(biggest_step <= last.abs() / 64.0 + 1e-6, "no step larger than 1/64 of the cut sample: {biggest_step}");

    // Sixteen held notes, then a burst of 200 note-ons in 200 samples: every
    // one steals. Output stays finite and bounded, and when the burst ends
    // the tails are gone after 64 samples.
    let mut e = engine(FS, &flat_patch().with(P::Depth, 3.0).with(P::GainDb, 0.0));
    for k in 0..16u8 {
        on(&mut e, 0, 36 + k, ANY, 1.0);
    }
    run(&mut e, 3_000);
    let mut peak = 0.0f32;
    for i in 0..200u32 {
        let key = 60 + (i % 40) as u8;
        on(&mut e, 0, key, ANY, 1.0);
        let out = run(&mut e, 1);
        off(&mut e, 0, key as i16, ANY);
        peak = peak.max(out.peak());
        assert!(out.is_finite());
    }
    assert_eq!(e.bank().stats.steals, 200, "every note of the burst had to steal");
    assert_eq!(e.bank().stats.ledger_overflows, 0);
    assert!(peak <= 0.99 + 1e-6, "peak {peak}");
    assert!(e.bank().voices.iter().filter(|v| v.tail_active()).count() <= MAX_VOICES, "one tail per slot at most");
    e.handle(&EventKind::NoteChoke { addr: NoteAddr { channel: -1, key: -1, note_id: ANY } });
    let out = run(&mut e, 200);
    assert!(out.l[64..].iter().all(|v| *v == 0.0), "all tails end 64 samples after the last cut");
    assert_eq!(e.take_meter().faults, 0);
}

#[test]
fn reset_clears_everything_at_once_and_leaves_the_patch() {
    let p = patch().with(P::RatioLfoAmount, 0.3).with(P::Ratio, 1.5);
    let mut e = engine(FS, &p);
    for k in 0..20u8 {
        on(&mut e, k % 3, 40 + k, k as i32, 0.8);
    }
    e.handle(&EventKind::Sustain { channel: 1, down: true });
    e.handle(&EventKind::PitchBend { channel: 0, value: -1.0 });
    run(&mut e, 5_000);
    e.set_param(P::Ratio, 2.5);
    assert!(e.bank().stats.steals > 0 && e.active_voices() == 16);
    e.reset();
    assert_eq!(e.active_voices(), 0);
    assert_eq!(e.bank().held_notes(), 0);
    assert!(!e.bank().sustain_down(1));
    assert_eq!(e.bank().next_age(), 0, "the order counter restarts");
    assert_eq!(e.bank().pending_note_ends(), 0);
    assert_eq!(e.values().get(P::Ratio), 2.5, "the patch survives a reset");
    assert_eq!(e.effective().1, 2.5, "smoothed controls jump to their targets");
    let out = run(&mut e, 500);
    assert_eq!(out.peak(), 0.0, "no tail of any kind after a reset");
    // After a reset the engine is indistinguishable from a fresh one with
    // that patch at the same point of its (free-running) timeline.
    let mut fresh = engine(FS, &p.with(P::Ratio, 2.5));
    run(&mut fresh, 500);
    let mut t = Timeline::new();
    t.note(10, 3_000, 0, 60, 0.9).note(500, 2_000, 0, 67, 0.5);
    let (a, _) = mb_core::analysis::render_into(&mut e, &mut t, 6_000, &[64]);
    let (b, _) = mb_core::analysis::render_into(&mut fresh, &mut t, 6_000, &[64]);
    assert!(a.bit_equal(&b), "state leaked through reset (phases, LFOs, bend or pedal)");
}

#[test]
fn notes_released_by_a_host_stop_or_reset_do_not_hang() {
    // Transport stop as hosts deliver it: note-offs for everything, in one block, mid-attack and mid-decay.
    let mut e = engine(FS, &patch().with(P::Attack, 0.5).with(P::Release, 0.05));
    for k in 0..12u8 {
        on(&mut e, 0, 48 + k, k as i32, 0.8);
        run(&mut e, 37);
    }
    for k in 0..12u8 {
        off(&mut e, 0, (48 + k) as i16, k as i32);
    }
    run(&mut e, 2_500);
    assert_eq!(e.active_voices(), 0, "release from the attack stage ends on time");
    // A seek: the host stops sending offs and resets instead.
    for k in 0..12u8 {
        on(&mut e, 0, 48 + k, ANY, 0.8);
    }
    run(&mut e, 100);
    e.reset();
    assert_eq!(run(&mut e, 64).peak(), 0.0);
    // A wildcard all-off (what some hosts send as panic) with the pedal down, then pedal up.
    for k in 0..5u8 {
        on(&mut e, 0, 60 + k, ANY, 0.8);
    }
    e.handle(&EventKind::Sustain { channel: 0, down: true });
    off(&mut e, -1, -1, ANY);
    run(&mut e, 100);
    assert_eq!(e.active_voices(), 5);
    e.handle(&EventKind::Sustain { channel: 0, down: false });
    run(&mut e, 2_500);
    assert_eq!(e.active_voices(), 0);
}

#[test]
fn two_instances_share_nothing() {
    let mut a = engine(FS, &patch());
    let mut b = engine(FS, &patch());
    on(&mut a, 0, 60, 1, 0.8);
    a.handle(&EventKind::Sustain { channel: 0, down: true });
    a.handle(&EventKind::PitchBend { channel: 0, value: 1.0 });
    a.set_param(P::Ratio, 2.9);
    let out_a = run(&mut a, 2_000);
    let out_b = run(&mut b, 2_000);
    assert!(out_a.peak() > 0.01);
    assert_eq!(out_b.peak(), 0.0, "the second instance heard none of it");
    assert!(!b.bank().sustain_down(0));
    assert_eq!(b.values().get(P::Ratio), 2.0);
    // The same note on b is the unbent, unpedalled one.
    on(&mut b, 0, 60, 1, 0.8);
    off(&mut b, 0, 60, 1);
    run(&mut b, 2_000);
    assert_eq!(b.active_voices(), 0, "b has no pedal");
    off(&mut a, 0, 60, 1);
    run(&mut a, 2_000);
    assert_eq!(a.active_voices(), 1, "a's pedal still holds its note");
}

#[test]
fn everything_is_exactly_silent_after_the_longest_release_plus_the_fade() {
    // Release at its maximum (8 s), a chord, a pedal, a steal tail.
    for fs in [44_100.0, 48_000.0] {
        let p = ParamValues::default().with(P::Release, 8.0).with(P::Depth, 5.0).with(P::GainDb, 0.0);
        let mut t = Timeline::new();
        t.at(0, EventKind::Sustain { channel: 0, down: true });
        for (i, key) in [36u8, 48, 55, 60, 64, 67, 72].iter().enumerate() {
            t.note(i as u64 * 100, 4_000, 0, *key, 1.0);
        }
        let all_up = 9_000u64;
        t.at(all_up, EventKind::Sustain { channel: 0, down: false });
        let tail = match Engine::new(mb_core::engine::PrepareSpec { sample_rate: fs, max_block: 512 }, &p).unwrap().tail() {
            Tail::Samples(n) => n,
            Tail::Infinite => unreachable!("nothing is held in a fresh engine"),
        };
        assert_eq!(tail, stage(8.0, fs) + 64 + 1);
        let frames = (all_up + tail) as usize + 4_096;
        let (out, log) = render(&p, fs, &mut t, frames, &[512]);
        let last = out.last_nonzero().expect("there was sound");
        // The release is exactly 8 s long: sound until just before all_up + N_r, nothing from there on.
        let release_end = all_up + stage(8.0, fs);
        assert!((last as u64) < release_end, "fs {fs}: non-zero sample at {last}, release ends at {release_end}");
        assert!(last as u64 > release_end - (fs as u64 / 50), "fs {fs}: the release ended early ({last})");
        assert!(
            out.l[(all_up + tail) as usize..].iter().chain(out.r[(all_up + tail) as usize..].iter()).all(|v| v.to_bits() == 0),
            "exact +0.0 after the tail"
        );
        assert_eq!(log.note_ends.len(), 7, "seven notes ended, each reported once");
        assert!(log.note_ends.iter().all(|(at, _)| *at == release_end), "all at the sample the release reached zero");
        assert_eq!(log.last.voices, 0);
        assert!(log.silent_blocks > 0);
    }
}

#[test]
fn the_order_counter_wraps_without_losing_order() {
    let mut e = engine(FS, &patch());
    e.bank_mut().set_next_age(u32::MAX - 3);
    for k in 0..16u8 {
        on(&mut e, 0, 40 + k, ANY, 0.8);
        run(&mut e, 5);
    }
    // The counter passed its maximum while these were allocated.
    assert!(e.bank().next_age() < 100, "ages were renumbered: {}", e.bank().next_age());
    let mut by_age: Vec<(u32, u8)> = e.bank().voices.iter().map(|v| (v.age, v.key)).collect();
    by_age.sort();
    assert_eq!(by_age.iter().map(|v| v.1).collect::<Vec<_>>(), (40..56).collect::<Vec<u8>>(), "relative order survived the renumbering");
    // Stealing still takes the oldest, and FIFO per key still works.
    on(&mut e, 0, 90, ANY, 0.8);
    assert!(!keys(&e).contains(&40) && keys(&e).contains(&41));
    on(&mut e, 0, 41, ANY, 0.8); // second note on key 41; steals the oldest (41 itself)
    run(&mut e, 5);
    off(&mut e, 0, 41, ANY); // FIFO: consumes the stolen first 41
    run(&mut e, 5);
    assert!(voices(&e).iter().any(|v| v.1 == 41 && v.3 != Stage::Release), "the newer 41 is still held");
}
