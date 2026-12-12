//! MB-07 (concurrency) at the CLAP adapter: editor edits, host automation
//! and state restores racing each other, driven through the adapter's own
//! production functions (`editor_port`, `drain_editor`, `Core::post_restore`,
//! `apply_restore`) with a real engine and real CLAP output event buffers.
//!
//! The rule under test (ADR 0002): a restore is newer than every edit made
//! before it; every gesture the host saw begin also ends; a full queue is
//! bounded, visible and never breaks a gesture.

use clack_host::events::io::{EventBuffer, OutputEventBuffer, TryPushError};
use clack_host::events::spaces::CoreEventSpace;
use clack_host::events::UnknownEvent;
use clack_host::prelude::{InputEvents, OutputEvents};
use mandelbrot_clap::{apply_restore, drain_editor, editor_port, main_thread_flush, settle_restore, Core, GIVE_UP_AFTER};
use mb_core::engine::{Engine, PrepareSpec};
use mb_core::params::{ParamId as P, ParamValues, PARAM_COUNT};
use std::sync::Arc;

/// What the host received from one drain, in order.
#[derive(Debug, PartialEq, Clone, Copy)]
enum Out {
    Begin(P),
    Value(P, f64),
    End(P),
}

struct Rig {
    core: Arc<Core>,
    engine: Engine,
    seen: u32,
    epoch: u8,
    renotify: [bool; PARAM_COUNT],
}

impl Rig {
    fn new() -> Rig {
        let core = Arc::new(Core::detached());
        let engine = Engine::new(PrepareSpec { sample_rate: 48_000.0, max_block: 64 }, &core.params.snapshot()).unwrap();
        Rig { core, engine, seen: 0, epoch: 0, renotify: [false; PARAM_COUNT] }
    }

    /// One audio block's worth of the adapter's bookkeeping.
    fn block(&mut self) -> Vec<Out> {
        self.block_with(&mut EventBuffer::new())
    }

    fn block_with(&mut self, buffer: &mut EventBuffer) -> Vec<Out> {
        // The plugin's main-thread timer moves backlog entries into the
        // lock-free queue as room appears; here it runs once per block.
        self.core.pump_backlog();
        apply_restore(&self.core, &mut self.engine, &mut self.seen, &mut self.epoch);
        drain_editor(&self.core, &mut self.engine, self.epoch, &mut self.renotify, &mut OutputEvents::from_buffer(buffer));
        buffer
            .iter()
            .filter_map(|e| match e.as_core_event() {
                Some(CoreEventSpace::ParamGestureBegin(g)) => Some(Out::Begin(P::from_id(g.param_id().unwrap().get()).unwrap())),
                Some(CoreEventSpace::ParamGestureEnd(g)) => Some(Out::End(P::from_id(g.param_id().unwrap().get()).unwrap())),
                Some(CoreEventSpace::ParamValue(v)) => Some(Out::Value(P::from_id(v.param_id().unwrap().get()).unwrap(), v.value())),
                _ => None,
            })
            .collect()
    }
}

fn well_formed(events: &[Out]) -> bool {
    let mut open: Option<P> = None;
    for e in events {
        match (*e, open) {
            (Out::Begin(id), None) => open = Some(id),
            (Out::Value(id, _), Some(o)) if id == o => {}
            (Out::End(id), Some(o)) if id == o => open = None,
            _ => return false,
        }
    }
    open.is_none()
}

#[test]
fn an_editor_gesture_reaches_the_engine_and_the_host_exactly_once() {
    let mut rig = Rig::new();
    let port = editor_port(&rig.core);
    assert!(port.begin(P::Ratio));
    port.set(P::Ratio, 2.25);
    port.set(P::Ratio, 2.5);
    port.end(P::Ratio);
    // Visible to the host's `get_value` and to a state save at once, before any audio block.
    assert_eq!(rig.core.params.get(P::Ratio), 2.5);
    assert_eq!(rig.engine.values().get(P::Ratio), 2.0, "the engine has not run yet");
    let out = rig.block();
    assert_eq!(out, vec![Out::Begin(P::Ratio), Out::Value(P::Ratio, 2.25), Out::Value(P::Ratio, 2.5), Out::End(P::Ratio)]);
    assert_eq!(rig.engine.values().get(P::Ratio), 2.5);
    assert!(rig.block().is_empty(), "delivered once, not again");
    // Values are exact plain values, and out-of-range ones are clamped on the way in.
    assert!(port.begin(P::Attack));
    port.set(P::Attack, 0.123_456_789_012_345);
    port.set(P::Attack, 99.0);
    port.set(P::Attack, f64::NAN);
    port.end(P::Attack);
    let out = rig.block();
    assert_eq!(
        out,
        vec![Out::Begin(P::Attack), Out::Value(P::Attack, 0.123_456_789_012_345), Out::Value(P::Attack, 4.0), Out::End(P::Attack)]
    );
    assert_eq!(rig.core.params.get(P::Attack), 4.0);
}

#[test]
fn an_edit_queued_before_a_restore_cannot_override_it() {
    let mut rig = Rig::new();
    let port = editor_port(&rig.core);
    // The editor is in the middle of a drag; its values are still queued.
    assert!(port.begin(P::Decay));
    port.set(P::Decay, 0.80);
    port.set(P::Decay, 0.85);
    // The host restores a state (main thread) before the audio thread ran.
    let restored = ParamValues::default().with(P::Decay, 0.10).with(P::Ratio, 2.9);
    rig.core.post_restore(&restored);
    assert_eq!(rig.core.params.snapshot(), restored, "the host reads the restored patch at once");
    assert_eq!(port.restore_generation(), 1);
    // The editor (which has not noticed yet) ends its drag.
    port.end(P::Decay);
    let out = rig.block();
    assert_eq!(out, vec![Out::Begin(P::Decay), Out::End(P::Decay)], "the stale values are dropped; the gesture still opens and closes");
    assert_eq!(*rig.engine.values(), restored, "the engine holds the restored patch, untouched by the older edits");
    assert_eq!(rig.core.params.snapshot(), restored);
    // An edit made after the restore is newer and does apply.
    assert!(port.begin(P::Decay));
    port.set(P::Decay, 0.33);
    port.end(P::Decay);
    let out = rig.block();
    assert_eq!(out, vec![Out::Begin(P::Decay), Out::Value(P::Decay, 0.33), Out::End(P::Decay)]);
    assert_eq!(rig.engine.values().get(P::Decay), 0.33);
}

#[test]
fn an_edit_made_after_a_restore_waits_for_the_restore_to_arrive() {
    let mut rig = Rig::new();
    let port = editor_port(&rig.core);
    let restored = ParamValues::default().with(P::Spread, 0.9);
    rig.core.post_restore(&restored);
    // The user edits on top of the restored patch before the audio thread has taken it.
    assert!(port.begin(P::Spread));
    port.set(P::Spread, 0.5);
    port.end(P::Spread);
    // Drain *without* taking the restore first (as if the mailbox read lost a race this block).
    let mut buffer = EventBuffer::new();
    drain_editor(&rig.core, &mut rig.engine, rig.epoch, &mut rig.renotify, &mut OutputEvents::from_buffer(&mut buffer));
    assert_eq!(buffer.len(), 0, "an edit from a newer generation is not applied to the older patch");
    assert_eq!(rig.engine.values().get(P::Spread), 0.3);
    // Next block the restore arrives, then the edit lands on top of it.
    let out = rig.block();
    assert_eq!(out, vec![Out::Begin(P::Spread), Out::Value(P::Spread, 0.5), Out::End(P::Spread)]);
    assert_eq!(rig.engine.values().get(P::Spread), 0.5);
    assert_eq!(rig.core.params.get(P::Spread), 0.5);
}

#[test]
fn many_restores_and_edits_interleaved_always_end_on_the_newest_writer() {
    let mut rig = Rig::new();
    let port = editor_port(&rig.core);
    let mut expected = 2.0;
    for round in 0..200u32 {
        let from_editor = 1.1 + (round % 19) as f64 * 0.1;
        let from_state = 1.15 + (round % 17) as f64 * 0.1;
        match round % 4 {
            // edit, then restore: the restore wins
            0 => {
                assert!(port.begin(P::Ratio));
                port.set(P::Ratio, from_editor);
                port.end(P::Ratio);
                rig.core.post_restore(&ParamValues::default().with(P::Ratio, from_state));
                expected = from_state;
            }
            // restore, then edit: the edit wins
            1 => {
                rig.core.post_restore(&ParamValues::default().with(P::Ratio, from_state));
                assert!(port.begin(P::Ratio));
                port.set(P::Ratio, from_editor);
                port.end(P::Ratio);
                expected = from_editor;
            }
            // two restores back to back: the later one wins
            2 => {
                rig.core.post_restore(&ParamValues::default().with(P::Ratio, from_editor));
                rig.core.post_restore(&ParamValues::default().with(P::Ratio, from_state));
                expected = from_state;
            }
            // nothing but an audio block
            _ => {}
        }
        let out = rig.block();
        assert!(well_formed(&out), "round {round}: {out:?}");
        assert_eq!(rig.engine.values().get(P::Ratio), expected, "round {round}: the engine");
        assert_eq!(rig.core.params.get(P::Ratio), expected, "round {round}: what the host reads back");
    }
    // The generation counter wrapped (more than 64 restores) without confusing old and new.
    assert!(rig.core.restores() > 64);
}

#[test]
fn a_flood_of_edits_is_bounded_visible_and_never_breaks_a_gesture() {
    let mut rig = Rig::new();
    let port = editor_port(&rig.core);
    // No audio block runs: 20 000 gestures on several parameters pile up.
    let ids = [P::Ratio, P::Depth, P::Decay, P::Spread];
    let mut accepted = 0;
    for i in 0..20_000usize {
        let id = ids[i % ids.len()];
        if port.begin(id) {
            accepted += 1;
            port.set(id, id.desc().to_plain((i % 100) as f64 / 100.0));
            port.end(id);
        }
    }
    assert!(accepted > 1_000 && accepted < 20_000, "some gestures fit, the rest were refused: {accepted}");
    assert!(port.rejected_edits() > 0, "the refusals are counted for the editor to show");
    // Everything that was accepted comes out as whole gestures, in order, over as many blocks as it takes.
    let mut all = Vec::new();
    let mut blocks = 0;
    loop {
        let out = rig.block();
        if out.is_empty() {
            break;
        }
        all.extend(out);
        blocks += 1;
        assert!(blocks < 100, "the queue never emptied");
    }
    assert!(well_formed(&all), "a gesture was split or left open");
    assert_eq!(all.iter().filter(|e| matches!(e, Out::Begin(_))).count(), accepted, "every accepted gesture reached the host, no other");
    assert!(blocks > 1, "more than one block was needed: the lock-free queue is smaller than the backlog");
    // The editor works normally afterwards.
    assert!(port.begin(P::Ratio));
    port.set(P::Ratio, 1.5);
    port.end(P::Ratio);
    assert_eq!(rig.block(), vec![Out::Begin(P::Ratio), Out::Value(P::Ratio, 1.5), Out::End(P::Ratio)]);
    assert_eq!(rig.engine.values().get(P::Ratio), 1.5);
}

/// A host output list that takes `room` events and refuses the rest.
struct Limited {
    room: usize,
    taken: Vec<Out>,
}

impl OutputEventBuffer for Limited {
    fn try_push(&mut self, event: &UnknownEvent) -> Result<(), TryPushError> {
        if self.room == 0 {
            return Err(TryPushError::new());
        }
        self.room -= 1;
        let id = |raw: Option<clack_plugin::utils::ClapId>| P::from_id(raw.unwrap().get()).unwrap();
        match event.as_core_event() {
            Some(CoreEventSpace::ParamGestureBegin(g)) => self.taken.push(Out::Begin(id(g.param_id()))),
            Some(CoreEventSpace::ParamGestureEnd(g)) => self.taken.push(Out::End(id(g.param_id()))),
            Some(CoreEventSpace::ParamValue(v)) => self.taken.push(Out::Value(id(v.param_id()), v.value())),
            _ => {}
        }
        Ok(())
    }
}

#[test]
fn a_full_host_output_queue_delays_events_but_loses_none_and_keeps_their_order() {
    let edits = [(P::Ratio, 2.5), (P::Depth, 4.0), (P::Decay, 0.2)];
    let want: Vec<Out> = edits.iter().flat_map(|(id, v)| [Out::Begin(*id), Out::Value(*id, *v), Out::End(*id)]).collect();
    // `room` events are accepted per block, the rest refused: 0 for the
    // first blocks, then every pattern from one event per block upwards.
    for room in 1..=4usize {
        let mut rig = Rig::new();
        let port = editor_port(&rig.core);
        for (id, v) in edits {
            assert!(port.begin(id));
            port.set(id, v);
            port.end(id);
        }
        // What the host reads back is the edit, at once.
        assert_eq!(rig.core.params.get(P::Ratio), 2.5);
        // The host's output list refuses everything: nothing is consumed and nothing is lost.
        for _ in 0..3 {
            let mut full = Limited { room: 0, taken: Vec::new() };
            drain_editor(&rig.core, &mut rig.engine, rig.epoch, &mut rig.renotify, &mut OutputEvents::from_buffer(&mut full));
            assert!(full.taken.is_empty());
        }
        let mut seen = Vec::new();
        for _ in 0..40 {
            let mut some = Limited { room, taken: Vec::new() };
            drain_editor(&rig.core, &mut rig.engine, rig.epoch, &mut rig.renotify, &mut OutputEvents::from_buffer(&mut some));
            seen.extend(some.taken);
        }
        assert_eq!(seen, want, "room for {room} per block: every gesture begins, carries its value and ends, in order");
        assert_eq!(
            (rig.engine.values().get(P::Ratio), rig.engine.values().get(P::Depth), rig.engine.values().get(P::Decay)),
            (2.5, 4.0, 0.2)
        );
        assert!(rig.renotify.iter().all(|r| !r), "nothing is owed to the host any more");
        assert!(rig.block().is_empty());
    }
}

#[test]
fn a_value_the_audio_thread_published_after_a_restore_was_posted_does_not_survive_it() {
    let mut rig = Rig::new();
    rig.block();
    // Block k is running. The main thread loads a state...
    rig.core.post_restore(&ParamValues::default().with(P::Depth, 4.0));
    // ...and the audio thread, which has not seen it yet, publishes an
    // automation point of the old patch (what `translate` does).
    rig.core.params.set(P::Depth, 1.0);
    // Block k+1 takes the restore.
    rig.block();
    assert_eq!(rig.engine.values().get(P::Depth), 4.0);
    assert_eq!(rig.core.params.get(P::Depth), 4.0, "what the host reads back and saves is what the engine plays");
}

#[test]
fn a_restore_the_audio_thread_never_took_survives_deactivation() {
    let mut rig = Rig::new();
    let port = editor_port(&rig.core);
    rig.block();
    // Block k is running and has already looked for a restore. The main
    // thread loads a state...
    rig.core.post_restore(&ParamValues::default().with(P::Depth, 4.0));
    // ...block k publishes an automation point of the old patch...
    rig.core.params.set(P::Depth, 1.0);
    // ...and the user moves Offset after the load.
    assert!(port.begin(P::Offset));
    port.set(P::Offset, 0.9);
    port.end(P::Offset);
    // No further block: the host deactivates (the audio thread has stopped).
    settle_restore(&rig.core, &mut rig.seen);
    assert_eq!(rig.core.params.get(P::Depth), 4.0, "the restore is what the host reads back, not the older automation");
    // While inactive the host flushes: the edit made after the restore is reported and stands.
    let mut out = EventBuffer::new();
    main_thread_flush(&rig.core, &InputEvents::from_buffer(&EventBuffer::new()), &mut OutputEvents::from_buffer(&mut out));
    assert_eq!(rig.core.params.get(P::Offset), 0.9, "the edit made after the restore is newer than it");
    // Activation builds the engine from the store: the restored patch with the later edit.
    let engine = Engine::new(PrepareSpec { sample_rate: 48_000.0, max_block: 64 }, &rig.core.params.snapshot()).unwrap();
    assert_eq!((engine.values().get(P::Depth), engine.values().get(P::Offset)), (4.0, 0.9));
}

#[test]
fn a_host_that_keeps_refusing_reports_does_not_hold_back_the_edits() {
    let mut rig = Rig::new();
    let port = editor_port(&rig.core);
    let edits = [(P::Ratio, 2.5), (P::Depth, 4.0), (P::Decay, 0.2)];
    for (id, v) in edits {
        assert!(port.begin(id));
        port.set(id, v);
        port.end(id);
    }
    // The host refuses every output event, for good. After at most 16 blocks
    // per stuck report (about 40 ms at 48 kHz and 128 frames), the edits flow.
    const { assert!(GIVE_UP_AFTER <= 16, "the stall a refusing host can cause is bounded") };
    for _ in 0..48 {
        let mut none = Limited { room: 0, taken: Vec::new() };
        drain_editor(&rig.core, &mut rig.engine, rig.epoch, &mut rig.renotify, &mut OutputEvents::from_buffer(&mut none));
    }
    for (id, v) in edits {
        assert_eq!(rig.engine.values().get(id), v, "{id:?}: the engine plays the edit");
        assert_eq!(rig.core.params.get(id), v, "{id:?}: and the host reads back what it plays");
    }
    assert_eq!(port.refused_reports(), 6, "the three gestures' begin and end reports were dropped, and counted");
    // When the host takes events again the values it missed are reported, and new gestures are whole.
    assert!(port.begin(P::Offset));
    port.set(P::Offset, 0.7);
    port.end(P::Offset);
    let seen = rig.block();
    assert!(seen.contains(&Out::Value(P::Ratio, 2.5)) && seen.contains(&Out::Value(P::Depth, 4.0)));
    assert!(seen.ends_with(&[Out::Begin(P::Offset), Out::Value(P::Offset, 0.7), Out::End(P::Offset)]), "{seen:?}");
    assert_eq!(port.refused_reports(), 6);
}

#[test]
fn a_host_that_refuses_for_a_while_still_gets_every_gesture() {
    // Up to GIVE_UP_AFTER - 1 refused attempts in a row lose nothing.
    let mut rig = Rig::new();
    let port = editor_port(&rig.core);
    assert!(port.begin(P::Ratio));
    port.set(P::Ratio, 2.0);
    port.end(P::Ratio);
    for _ in 0..GIVE_UP_AFTER - 1 {
        let mut none = Limited { room: 0, taken: Vec::new() };
        drain_editor(&rig.core, &mut rig.engine, rig.epoch, &mut rig.renotify, &mut OutputEvents::from_buffer(&mut none));
    }
    assert_eq!(rig.block(), vec![Out::Begin(P::Ratio), Out::Value(P::Ratio, 2.0), Out::End(P::Ratio)]);
    assert_eq!(port.refused_reports(), 0);
}

#[test]
fn a_value_the_full_backlog_refuses_is_not_published_either() {
    let rig = Rig::new();
    let port = editor_port(&rig.core);
    let before = rig.core.params.get(P::Ratio);
    assert!(port.begin(P::Ratio));
    // Nobody drains: fill the backlog with other gestures until it refuses.
    let mut rounds = 0;
    while port.rejected_edits() == 0 {
        for id in P::ALL {
            if id != P::Ratio && port.begin(id) {
                port.set(id, id.desc().min);
                port.end(id);
            }
        }
        rounds += 1;
        assert!(rounds < 100_000, "the backlog never filled");
    }
    let refused = port.rejected_edits();
    port.set(P::Ratio, 2.9);
    assert!(port.rejected_edits() > refused, "the value was expected to be refused by the full backlog");
    assert_eq!(rig.core.params.get(P::Ratio), before, "a refused edit must not be what the host reads back");
    // The gesture that was begun can still be ended.
    port.end(P::Ratio);
}

#[test]
fn editor_threads_and_restores_running_concurrently_stay_consistent() {
    // A real second thread plays the editor while this thread plays the
    // host main thread (restores) and the audio thread (blocks).
    let mut rig = Rig::new();
    let core = rig.core.clone();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let made = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let editor = {
        let (stop, made) = (stop.clone(), made.clone());
        std::thread::spawn(move || {
            let port = editor_port(&core);
            let mut n = 0u64;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                if port.begin(P::Ratio) {
                    port.set(P::Ratio, 1.1 + (n % 100) as f64 * 0.019);
                    port.end(P::Ratio);
                }
                n += 1;
                made.store(n, std::sync::atomic::Ordering::Relaxed);
                if n % 64 == 0 {
                    std::thread::yield_now();
                }
            }
            n
        })
    };
    // The two threads have to overlap: wait until the editor is editing.
    while made.load(std::sync::atomic::Ordering::Relaxed) == 0 {
        std::thread::yield_now();
    }
    let mut all = Vec::new();
    for round in 0..3_000u32 {
        if round % 7 == 0 {
            rig.core.post_restore(&ParamValues::default().with(P::Ratio, 1.2 + (round % 13) as f64 * 0.1));
        }
        all.extend(rig.block());
        // After every block the engine and the published value are each a valid ratio.
        let (engine, shown) = (rig.engine.values().get(P::Ratio), rig.core.params.get(P::Ratio));
        assert!((1.1..=3.0).contains(&engine) && (1.1..=3.0).contains(&shown));
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let edits = editor.join().unwrap();
    // Drain what is left; once everything is quiet the engine and the host-visible value agree.
    for _ in 0..100 {
        all.extend(rig.block());
    }
    assert!(well_formed(&all), "gestures were torn by the race");
    assert_eq!(rig.engine.values().get(P::Ratio), rig.core.params.get(P::Ratio), "engine and host-visible value agree at rest");
    assert!(edits > 100, "the editor thread really ran ({edits} gestures)");
}
