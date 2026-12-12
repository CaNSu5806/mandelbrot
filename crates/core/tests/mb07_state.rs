//! MB-07 (engine side): patches and state. Every parameter and every
//! factory preset survives the document exactly and sounds the same
//! afterwards; a rejected document changes nothing; a restore resets the
//! performance but persists nothing of it. The byte-level schema tests are
//! unit tests of `mb_core::state`; the cross-format and concurrency parts
//! are in the adapter crates.

mod common;

use common::*;
use mb_core::analysis::{render, render_into, Rng, Timeline};
use mb_core::midi::EventKind;
use mb_core::params::{ParamId as P, ParamValues, DESCRIPTORS};
use mb_core::presets::FACTORY;
use mb_core::state::{PluginState, Preset, StateError, MAX_STATE_BYTES};

const FS: f64 = 48_000.0;

fn performance() -> Timeline {
    let mut t = Timeline::new();
    t.note(0, 6_000, 0, 48, 0.9).note(500, 5_000, 0, 60, 0.4).note(1_000, 7_000, 1, 67, 1.0);
    t.at(3_000, EventKind::PitchBend { channel: 0, value: 0.5 });
    t
}

#[test]
fn every_parameter_round_trips_exactly_at_awkward_values() {
    let mut rng = Rng(77);
    for _ in 0..200 {
        let mut v = ParamValues::default();
        for d in DESCRIPTORS.iter() {
            // Values with no short decimal form, and the exact range ends now and then.
            let plain = match rng.below(10) {
                0 => d.min,
                1 => d.max,
                _ => d.to_plain(rng.unit()),
            };
            v.0[d.id.index()] = plain;
        }
        let bytes = PluginState::new(v).to_bytes();
        let back = PluginState::from_bytes(&bytes).unwrap();
        for d in DESCRIPTORS.iter() {
            assert_eq!(back.params.get(d.id).to_bits(), v.get(d.id).to_bits(), "{} lost bits through the document", d.key);
        }
        assert_eq!(back.to_bytes(), bytes, "re-serializing gives the same bytes");
        assert!(bytes.len() < 2_048 && bytes.len() < MAX_STATE_BYTES);
    }
}

#[test]
fn every_factory_preset_sounds_identical_after_a_state_round_trip() {
    for preset in FACTORY.iter() {
        let values = preset.values();
        // Through a state document, and through a preset document.
        let via_state = PluginState::from_bytes(&PluginState::new(values).to_bytes()).unwrap().params;
        let via_preset = Preset::from_bytes(&preset.to_preset().to_bytes()).unwrap();
        assert_eq!(via_preset.name, preset.name);
        assert_eq!(via_state, values);
        assert_eq!(via_preset.params, values);
        let frames = 12_000;
        let (direct, log) = render(&values, FS, &mut performance(), frames, &[64]);
        let (restored, _) = render(&via_state, FS, &mut performance(), frames, &[257]);
        assert!(direct.bit_equal(&restored), "{}: the restored patch does not sound the same", preset.name);
        assert!(direct.peak() > 0.003 && direct.is_finite(), "{}: peak {}", preset.name, direct.peak());
        assert_eq!(log.last.faults, 0, "{}", preset.name);
        // The same state and the same events give the same sound, every time.
        let (again, _) = render(&via_state, FS, &mut performance(), frames, &[64]);
        assert!(again.bit_equal(&direct));
    }
}

#[test]
fn a_restore_replaces_the_patch_resets_the_performance_and_persists_none_of_it() {
    let before = FACTORY[8].values(); // Astral Dust: both LFOs running
    let after = FACTORY[6].values(); // Binary Organ
    let mut e = engine(FS, &before);
    let mut t = Timeline::new();
    t.note(0, 100_000, 0, 50, 1.0).note(10, 100_000, 3, 62, 1.0);
    t.at(20, EventKind::Sustain { channel: 3, down: true });
    t.at(30, EventKind::PitchBend { channel: 0, value: 1.0 });
    let _ = render_into(&mut e, &mut t, 20_000, &[128]);
    assert_eq!(e.active_voices(), 2);
    e.restore(&after);
    assert_eq!(*e.values(), after, "the patch is the restored one");
    assert_eq!(e.active_voices(), 0, "sounding notes do not survive a restore");
    assert_eq!(e.bank().held_notes(), 0);
    assert!(!e.bank().sustain_down(3), "pedals are performance state, not patch state");
    assert_eq!(
        e.effective(),
        (after.get(P::Depth), after.get(P::Ratio)),
        "controls jump to the restored values; LFO phase is back at zero"
    );
    // The cut voices fade over 64 samples; then silence.
    let (tail, log) = render_into(&mut e, &mut Timeline::new(), 256, &[64]);
    assert!(tail.l[..63].iter().any(|v| *v != 0.0) && tail.l[64..].iter().all(|v| *v == 0.0));
    assert_eq!(log.note_ends.len(), 2, "both cut notes are reported as ended");
    // From here the engine is exactly a fresh engine with the restored patch
    // that has been running for the same 256 samples: no phase, LFO, bend or pedal leaked.
    let mut fresh = engine(FS, &after);
    let _ = render_into(&mut fresh, &mut Timeline::new(), 256, &[64]);
    let (a, _) = render_into(&mut e, &mut performance(), 12_000, &[64]);
    let (b, _) = render_into(&mut fresh, &mut performance(), 12_000, &[64]);
    assert!(a.bit_equal(&b), "performance state leaked through the restore");
    // And the state document of the restored engine holds only the patch.
    let doc = String::from_utf8(PluginState::new(*e.values()).to_bytes()).unwrap();
    for word in ["bend", "pedal", "phase", "voice", "lfo_phase", "note"] {
        assert!(!doc.contains(word), "the state document mentions `{word}`");
    }
    assert_eq!(doc.matches(':').count(), 3 + 1 + DESCRIPTORS.len(), "three header fields, `params`, eighteen values, nothing else");
}

#[test]
fn a_rejected_document_leaves_a_running_engine_exactly_as_it_was() {
    // The adapters validate before they touch anything: this is that
    // sequence, with the engine observed sample by sample.
    let values = FACTORY[2].values();
    let good = PluginState::new(values).to_bytes();
    let text = String::from_utf8(good.clone()).unwrap();
    let mut oversized = good.clone();
    oversized.resize(MAX_STATE_BYTES + 1, b'\n');
    let bad: Vec<(Vec<u8>, &str)> = vec![
        (good[..good.len() - 2].to_vec(), "truncated"),
        (oversized, "oversized"),
        (text.replace("\"depth\"", "\"depht\"").into_bytes(), "unknown key"),
        (text.replacen("\"ratio\":", "\"ratio\": 2.0,\n    \"ratio\":", 1).into_bytes(), "duplicate key"),
        (text.replace("    \"spread\": 0.6,\n", "").into_bytes(), "missing key"),
        (text.replace("\"decay\": 0.62", "\"decay\": 0.91").into_bytes(), "out of range"),
        (text.replace("\"decay\": 0.62", "\"decay\": -0.0001").into_bytes(), "out of range (below)"),
        (text.replace("\"decay\": 0.62", "\"decay\": NaN").into_bytes(), "non-finite"),
        (text.replace("\"version\": 1", "\"version\": 2").into_bytes(), "future version"),
        (text.replace("\"version\": 1,", "\"version\": 1.0,").into_bytes(), "version that is not an integer"),
        (text.replace("\"version\": 1,", "\"version\": 1e0,").into_bytes(), "version in exponent form"),
        (text.replace("\"version\": 1,", "\"version\": \"1\",").into_bytes(), "version as text"),
        (b"\xEF\xBB\xBF{}".to_vec(), "byte-order mark"),
    ];
    let mut reference = engine(FS, &values);
    let mut subject = engine(FS, &values);
    let mut t = performance();
    let (want, _) = render_into(&mut reference, &mut t, 9_000, &[64]);
    let mut got = mb_core::analysis::Stereo::silence(9_000);
    let mut events = mb_core::midi::EventBuffer::new();
    let timeline = t.events().to_vec();
    let mut next = 0;
    for (block, start) in (0..9_000).step_by(64).enumerate() {
        let len = 64.min(9_000 - start);
        // Between blocks a "host" tries to load a bad document.
        let (doc, why) = &bad[block % bad.len()];
        match PluginState::from_bytes(doc) {
            Ok(state) => {
                subject.restore(&state.params);
                panic!("the {why} document was accepted");
            }
            Err(e) => assert!(!e.to_string().is_empty()),
        }
        events.clear();
        while next < timeline.len() && (timeline[next].0 as usize) < start + len {
            events.push((timeline[next].0 as usize - start) as u32, timeline[next].1);
            next += 1;
        }
        subject.process_block(&events, &mut got.l[start..start + len], &mut got.r[start..start + len]);
    }
    assert!(got.bit_equal(&want), "a rejected document disturbed the engine");
    assert_eq!(*subject.values(), values);
    // Each rejection names its reason.
    assert!(matches!(PluginState::from_bytes(&bad[1].0), Err(StateError::TooLarge(_))));
    assert!(matches!(PluginState::from_bytes(&bad[2].0), Err(StateError::UnknownKey(_))));
    assert!(matches!(PluginState::from_bytes(&bad[3].0), Err(StateError::Malformed(_))));
    assert!(matches!(PluginState::from_bytes(&bad[4].0), Err(StateError::MissingKey(_))));
    assert!(matches!(PluginState::from_bytes(&bad[5].0), Err(StateError::BadValue(_))));
    assert!(matches!(PluginState::from_bytes(&bad[8].0), Err(StateError::UnsupportedVersion)));
    for not_an_integer in &bad[9..12] {
        assert!(matches!(PluginState::from_bytes(&not_an_integer.0), Err(StateError::UnsupportedVersion)), "{}", not_an_integer.1);
    }
}

#[test]
fn a_value_too_small_to_mean_anything_is_stored_as_zero_everywhere() {
    // 1e-300 is inside every range that includes zero, and it would turn
    // into subnormal arithmetic in the voices. Documents, automation and
    // the engine all take it as exactly 0, so they never disagree.
    let text = String::from_utf8(PluginState::new(ParamValues::default()).to_bytes()).unwrap();
    let tiny = text.replace("\"decay\": 0.55", "\"decay\": 1e-300");
    let doc = tiny.replace("\"spread\": 0.3", "\"spread\": -0.0");
    assert!(tiny != text && doc != tiny, "the default document changed: adjust the replacements");
    let state = PluginState::from_bytes(doc.as_bytes()).expect("a tiny value is in range");
    assert_eq!(state.params.get(P::Decay).to_bits(), 0f64.to_bits());
    assert_eq!(state.params.get(P::Spread).to_bits(), 0f64.to_bits(), "-0.0 is stored as +0.0");
    let mut e = engine(FS, &ParamValues::default());
    e.handle(&mb_core::midi::EventKind::Param { id: P::Decay, plain: 4.0e-31 });
    assert_eq!(e.values().get(P::Decay).to_bits(), 0f64.to_bits());
    e.handle(&mb_core::midi::EventKind::Param { id: P::GainDb, plain: -1.0e-200 });
    assert_eq!(e.values().get(P::GainDb).to_bits(), 0f64.to_bits());
    // The smallest value that is kept.
    e.handle(&mb_core::midi::EventKind::Param { id: P::Decay, plain: 1.0e-30 });
    assert_eq!(e.values().get(P::Decay), 1.0e-30);
}

#[test]
fn restoring_into_an_engine_sanitizes_like_automation_but_documents_never_clamp() {
    // `Engine::restore` is only ever given validated values, but it is
    // defensive anyway: out-of-range input clamps, non-finite input is ignored.
    let mut e = engine(FS, &ParamValues::default());
    let mut hostile = ParamValues::default();
    hostile.0[P::Ratio.index()] = 99.0;
    hostile.0[P::Depth.index()] = f64::NAN;
    hostile.0[P::GainDb.index()] = f64::NEG_INFINITY;
    e.restore(&hostile);
    assert_eq!((e.values().get(P::Ratio), e.values().get(P::Depth), e.values().get(P::GainDb)), (3.0, 3.0, -12.0));
    assert!(e.values().is_valid());
    // The document, by contrast, never clamps: the same values are rejected.
    assert!(!hostile.is_valid());
    let doc = PluginState::new(ParamValues::default()).to_bytes();
    let text = String::from_utf8(doc).unwrap().replace("\"ratio\": 2.0", "\"ratio\": 99.0");
    assert_eq!(PluginState::from_bytes(text.as_bytes()).unwrap_err(), StateError::BadValue("params.ratio".into()));
}
