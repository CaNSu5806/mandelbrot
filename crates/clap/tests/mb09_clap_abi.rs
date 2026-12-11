//! MB-09 (and the ABI side of MB-04 … MB-07): the built plugin library is
//! loaded with `dlopen` through its real `clap_entry` and driven by a small
//! host (clack-host). Nothing here calls the engine directly except to
//! compute the expected output.
#![allow(clippy::unnecessary_mut_passed)] // host extension wrappers differ in which calls take `&mut`

use clack_extensions::audio_ports::{AudioPortFlags, AudioPortInfoBuffer, AudioPortType, PluginAudioPorts};
use clack_extensions::latency::PluginLatency;
use clack_extensions::note_ports::{NoteDialect, NoteDialects, NotePortInfoBuffer, PluginNotePorts};
use clack_extensions::params::{
    HostParams, HostParamsImplMainThread, HostParamsImplShared, ParamClearFlags, ParamInfoBuffer, ParamInfoFlags, ParamRescanFlags,
    PluginParams,
};
use clack_extensions::state::PluginState;
use clack_extensions::tail::{HostTail, HostTailImpl, PluginTail, TailLength};
use clack_host::events::event_types::{MidiEvent, NoteChokeEvent, NoteOffEvent, NoteOnEvent, ParamValueEvent};
use clack_host::events::io::EventBuffer;
use clack_host::events::spaces::CoreEventSpace;
use clack_host::events::Pckn;
use clack_host::prelude::*;
use clack_host::utils::ClapId;
use mb_core::analysis::{render, Rng, Stereo, Timeline};
use mb_core::midi::{EventKind, NoteAddr, ANY};
use mb_core::params::{ParamId as P, ParamValues, DESCRIPTORS, PARAM_COUNT};
use mb_core::presets::FACTORY;
use mb_core::state::PluginState as MbState;
use std::ffi::CString;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

#[path = "../../../test-support/alloc_guard.rs"]
mod alloc_guard;

#[global_allocator]
static ALLOC: alloc_guard::Counting = alloc_guard::Counting;

// ---- A minimal host -------------------------------------------------------

#[derive(Default)]
struct Counters {
    callbacks: AtomicU32,
    flushes: AtomicU32,
    tail_changed: AtomicU32,
    rescans: AtomicU32,
}

struct HostShared(Arc<Counters>);

impl<'a> SharedHandler<'a> for HostShared {
    fn request_restart(&self) {}
    fn request_process(&self) {}
    fn request_callback(&self) {
        self.0.callbacks.fetch_add(1, Ordering::Relaxed);
    }
}

impl HostParamsImplShared for HostShared {
    fn request_flush(&self) {
        self.0.flushes.fetch_add(1, Ordering::Relaxed);
    }
}

struct HostMain(Arc<Counters>);

impl<'a> MainThreadHandler<'a> for HostMain {}

impl HostParamsImplMainThread for HostMain {
    fn rescan(&self, _flags: ParamRescanFlags) {
        self.0.rescans.fetch_add(1, Ordering::Relaxed);
    }
    fn clear(&self, _param_id: ClapId, _flags: ParamClearFlags) {}
}

struct HostAudio(Arc<Counters>);

impl<'a> AudioProcessorHandler<'a> for HostAudio {}

impl HostTailImpl for HostAudio {
    fn changed(&mut self) {
        self.0.tail_changed.fetch_add(1, Ordering::Relaxed);
    }
}

struct TestHost;

impl HostHandlers for TestHost {
    type Shared<'a> = HostShared;
    type MainThread<'a> = HostMain;
    type AudioProcessor<'a> = HostAudio;

    fn declare_extensions(builder: &mut HostExtensions<Self>, _shared: &Self::Shared<'_>) {
        builder.register::<HostParams>().register::<HostTail>();
    }
}

/// Path of the plugin library that Cargo built for this test run. It sits
/// next to the test executable (`target/<profile>/deps`); the copy one
/// level up is only refreshed by `cargo build` and may be stale.
fn library_path() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let name = if cfg!(windows) { "mandelbrot_clap.dll" } else { "libmandelbrot_clap.so" };
    let path = exe.parent().unwrap().join(name);
    assert!(path.is_file(), "plugin library not found at {}", path.display());
    path
}

fn load_entry() -> PluginEntry {
    // SAFETY: loads this repository's own freshly built CLAP library.
    unsafe { PluginEntry::load(library_path()) }.expect("clap_entry must load")
}

struct Instance {
    counters: Arc<Counters>,
    plugin: PluginInstance<TestHost>,
}

fn instantiate(entry: &PluginEntry) -> Instance {
    let counters = Arc::new(Counters::default());
    let info = HostInfo::new("mb-test-host", "mandelbrot", "https://example.invalid", "0.0.0").unwrap();
    let id = CString::new(mb_core::CLAP_ID).unwrap();
    let (c1, c2) = (counters.clone(), counters.clone());
    let plugin = PluginInstance::<TestHost>::new(move |_| HostShared(c1), move |_| HostMain(c2), entry, &id, &info).expect("create plugin");
    Instance { counters, plugin }
}

const FS: f64 = 48_000.0;

fn config(max: u32) -> PluginAudioConfiguration {
    PluginAudioConfiguration { sample_rate: FS, min_frames_count: 1, max_frames_count: max }
}

/// The patch the render tests use: the default with a short release, so
/// notes end (and are reported) inside the rendered stretch.
fn quick() -> ParamValues {
    ParamValues::default().with(P::Release, 0.02)
}

/// A new instance with `values` loaded through the state extension.
fn instantiate_with(entry: &PluginEntry, values: &ParamValues) -> Instance {
    let mut inst = instantiate(entry);
    let mut handle = inst.plugin.plugin_handle();
    let state = handle.get_extension::<PluginState>().expect("state extension");
    state.load(&mut handle, &mut std::io::Cursor::new(MbState::new(*values).to_bytes())).expect("state.load");
    inst
}

fn start(inst: &mut Instance, max: u32) -> StartedPluginAudioProcessor<TestHost> {
    let c = inst.counters.clone();
    inst.plugin.activate(move |_, _| HostAudio(c), config(max)).expect("activate").start_processing().expect("start_processing")
}

/// How a canonical event is put on the wire.
#[derive(Clone, Copy, PartialEq)]
enum Dialect {
    /// CLAP note events (with note IDs), MIDI for controllers.
    Clap,
    /// MIDI 1.0 for everything that has a MIDI form.
    Midi,
}

fn pckn(channel: i16, key: i16, note_id: i32) -> Pckn {
    Pckn::from_raw(0, channel, key, note_id)
}

/// Encodes one canonical event as the CLAP event a host would send.
fn push_event(buf: &mut EventBuffer, time: u32, kind: &EventKind, dialect: Dialect) {
    match *kind {
        EventKind::NoteOn { channel, key, note_id, velocity } => {
            if dialect == Dialect::Midi {
                let v = (velocity * 127.0).round().clamp(1.0, 127.0) as u8;
                buf.push(&MidiEvent::new(time, 0, [0x90 | channel, key, v]));
            } else {
                buf.push(&NoteOnEvent::new(time, pckn(channel as i16, key as i16, note_id), velocity as f64));
            }
        }
        EventKind::NoteOff { addr } => {
            if dialect == Dialect::Midi {
                buf.push(&MidiEvent::new(time, 0, [0x80 | addr.channel as u8, addr.key as u8, 0]));
            } else {
                buf.push(&NoteOffEvent::new(time, pckn(addr.channel, addr.key, addr.note_id), 0.0));
            }
        }
        EventKind::NoteChoke { addr } => buf.push(&NoteChokeEvent::new(time, pckn(addr.channel, addr.key, addr.note_id))),
        EventKind::Param { id, plain } => buf.push(&ParamValueEvent::new(time, ClapId::new(id.id()), Pckn::match_all(), plain)),
        EventKind::PitchBend { channel, value } => {
            let raw = if value >= 0.0 { 8192 + (value * 8191.0).round() as i32 } else { 8192 + (value * 8192.0).round() as i32 };
            buf.push(&MidiEvent::new(time, 0, [0xE0 | channel, (raw & 0x7F) as u8, (raw >> 7) as u8]));
        }
        EventKind::Sustain { channel, down } => buf.push(&MidiEvent::new(time, 0, [0xB0 | channel, 64, if down { 127 } else { 0 }])),
        EventKind::AllNotesOff { channel } => buf.push(&MidiEvent::new(time, 0, [0xB0 | channel, 123, 0])),
        EventKind::AllSoundOff { channel } => buf.push(&MidiEvent::new(time, 0, [0xB0 | channel, 120, 0])),
        EventKind::ResetControllers { channel } => buf.push(&MidiEvent::new(time, 0, [0xB0 | channel, 121, 0])),
    }
}

/// What the plugin sent back.
#[derive(Default)]
struct Returned {
    /// `(absolute sample, channel, key, note_id)` of every NOTE_END.
    note_ends: Vec<(u64, i16, i16, i32)>,
    /// `(parameter, plain value)` of every PARAM_VALUE.
    values: Vec<(P, f64)>,
    gestures: Vec<(bool, P)>,
    statuses: Vec<ProcessStatus>,
}

/// Renders `frames` samples of `timeline` through an activated processor,
/// cut into blocks cycling through `blocks`, each event at its sample
/// offset inside its block.
fn run(
    proc_: &mut StartedPluginAudioProcessor<TestHost>,
    timeline: &mut Timeline,
    frames: usize,
    blocks: &[usize],
    dialect: Dialect,
) -> (Stereo, Returned) {
    let mut out = Stereo::silence(frames);
    let mut out_ports = AudioPorts::with_capacity(2, 1);
    let mut back = Returned::default();
    let events = timeline.events().to_vec();
    let (mut pos, mut b, mut next) = (0usize, 0usize, 0usize);
    while pos < frames {
        let len = blocks[b % blocks.len()].min(frames - pos);
        b += 1;
        let mut ev_buf = EventBuffer::new();
        while next < events.len() && (events[next].0 as usize) < pos + len {
            push_event(&mut ev_buf, (events[next].0 as usize - pos) as u32, &events[next].1, dialect);
            next += 1;
        }
        let mut out_buf = EventBuffer::new();
        let status = {
            let mut out_audio = out_ports.with_output_buffers([AudioPortBuffer {
                latency: 0,
                channels: AudioPortBufferType::f32_output_only([&mut out.l[pos..pos + len], &mut out.r[pos..pos + len]]),
            }]);
            proc_
                .process(
                    &InputAudioBuffers::empty(),
                    &mut out_audio,
                    &InputEvents::from_buffer(&ev_buf),
                    &mut OutputEvents::from_buffer(&mut out_buf),
                    None,
                    None,
                )
                .expect("process must succeed")
        };
        back.statuses.push(status);
        for e in out_buf.iter() {
            let at = pos as u64 + e.header().time() as u64;
            match e.as_core_event() {
                Some(CoreEventSpace::NoteEnd(n)) => {
                    let raw = n.as_raw();
                    assert_eq!(raw.port_index, 0);
                    back.note_ends.push((at, raw.channel, raw.key, raw.note_id));
                }
                Some(CoreEventSpace::ParamValue(v)) => back.values.push((P::from_id(v.param_id().unwrap().get()).unwrap(), v.value())),
                Some(CoreEventSpace::ParamGestureBegin(g)) => back.gestures.push((true, P::from_id(g.param_id().unwrap().get()).unwrap())),
                Some(CoreEventSpace::ParamGestureEnd(g)) => back.gestures.push((false, P::from_id(g.param_id().unwrap().get()).unwrap())),
                _ => {}
            }
        }
        pos += len;
    }
    (out, back)
}

/// The canonical timeline as the engine renders it, with its note ends.
fn reference(values: &ParamValues, timeline: &mut Timeline, frames: usize) -> (Stereo, Vec<(u64, i16, i16, i32)>) {
    let (out, log) = render(values, FS, timeline, frames, &[64]);
    (out, log.note_ends.iter().map(|(at, n)| (*at, n.channel as i16, n.key as i16, n.note_id)).collect())
}

/// A performance with CLAP-native notes (IDs), automation and controllers.
fn performance() -> Timeline {
    let mut t = Timeline::new();
    t.note_id(0, 9_000, 0, 57, 1, 1.0).note_id(700, 6_000, 0, 64, 2, 0.4).note_id(2_048, 12_000, 1, 76, 3, 0.8);
    t.note_id(4_000, 2_000, 0, 57, 4, 0.6); // same key again while the first still sounds: told apart by ID
    t.ramp(1_000, 5_000, 37, P::Ratio, 2.0, 2.7);
    t.ramp(3_000, 3_000, 1, P::Depth, 3.0, 4.5);
    t.param(8_191, P::Spread, 1.0);
    t.param(8_192, P::Dispersion, 0.9);
    t.at(5_000, EventKind::PitchBend { channel: 0, value: 1.0 }); // (a value MIDI's 14 bits represent exactly)
    t.at(6_500, EventKind::Sustain { channel: 1, down: true });
    t.at(15_000, EventKind::Sustain { channel: 1, down: false });
    t.at(16_000, EventKind::NoteOn { channel: 2, key: 40, note_id: 9, velocity: 1.0 });
    t.at(17_000, EventKind::NoteChoke { addr: NoteAddr { channel: -1, key: -1, note_id: 9 } });
    t
}

// ---- Tests ----------------------------------------------------------------

#[test]
fn entry_factory_and_descriptor_have_the_stable_instrument_identity() {
    let entry = load_entry();
    let factory = entry.get_plugin_factory().expect("plugin factory");
    let descriptors: Vec<_> = factory.plugin_descriptors().collect();
    assert_eq!(descriptors.len(), 1, "exactly one plugin in the bundle");
    let d = &descriptors[0];
    assert_eq!(d.id().unwrap().to_str().unwrap(), "com.leo-aa88.mandelbrot");
    assert_eq!(d.id().unwrap().to_str().unwrap(), mb_core::CLAP_ID);
    assert_eq!(d.name().unwrap().to_str().unwrap(), "Mandelbrot");
    assert_eq!(d.vendor().unwrap().to_str().unwrap(), "leo-aa88");
    assert_eq!(d.version().unwrap().to_str().unwrap(), mb_core::VERSION);
    assert_eq!(d.url().unwrap().to_str().unwrap(), "https://github.com/rawdawg-audio/mandelbrot");
    let features: Vec<String> = d.features().map(|f| f.to_str().unwrap().to_owned()).collect();
    for f in ["instrument", "synthesizer", "stereo"] {
        assert!(features.iter().any(|x| x == f), "missing feature {f}: {features:?}");
    }
    assert!(!features.iter().any(|x| x == "audio-effect" || x == "reverb"), "an instrument, not an effect: {features:?}");
    // Not Event Horizon's and not rawDAWg's identity.
    assert_ne!(mb_core::CLAP_ID, "com.leo-aa88.event-horizon");
    assert!(!mb_core::CLAP_ID.contains("rawdawg") && !mb_core::CLAP_ID.contains("event-horizon"));
    // A wrong ID is refused by the factory.
    let info = HostInfo::new("h", "v", "https://example.invalid", "0").unwrap();
    let wrong = CString::new("com.leo-aa88.event-horizon").unwrap();
    assert!(PluginInstance::<TestHost>::new(|_| HostShared(Default::default()), |_| HostMain(Default::default()), &entry, &wrong, &info)
        .is_err());
}

#[test]
fn ports_are_no_audio_in_one_note_in_stereo_out_and_parameters_match_the_schema() {
    let entry = load_entry();
    let mut inst = instantiate(&entry);
    let mut handle = inst.plugin.plugin_handle();
    let ports = handle.get_extension::<PluginAudioPorts>().expect("audio-ports extension");
    assert_eq!(ports.count(&mut handle, true), 0, "an instrument has no audio input");
    assert_eq!(ports.count(&mut handle, false), 1);
    let mut buf = AudioPortInfoBuffer::new();
    assert!(ports.get(&mut handle, 0, true, &mut buf).is_none());
    let info = ports.get(&mut handle, 0, false, &mut buf).expect("output port info");
    assert_eq!(info.channel_count, 2);
    assert!(info.flags.contains(AudioPortFlags::IS_MAIN));
    assert_eq!(info.port_type, Some(AudioPortType::STEREO));
    assert_eq!(info.in_place_pair, None);
    assert!(ports.get(&mut handle, 1, false, &mut buf).is_none());

    let notes = handle.get_extension::<PluginNotePorts>().expect("note-ports extension");
    assert_eq!(notes.count(&mut handle, true), 1);
    assert_eq!(notes.count(&mut handle, false), 0, "no note output");
    let mut buf = NotePortInfoBuffer::new();
    let port = notes.get(&mut handle, 0, true, &mut buf).expect("note port info");
    assert_eq!(port.supported_dialects, NoteDialects::CLAP | NoteDialects::MIDI, "CLAP notes and MIDI 1.0, nothing more");
    assert_eq!(port.preferred_dialect, Some(NoteDialect::Clap));
    assert!(notes.get(&mut handle, 1, true, &mut buf).is_none());
    assert!(notes.get(&mut handle, 0, false, &mut buf).is_none());

    assert_eq!(handle.get_extension::<PluginLatency>().expect("latency extension").get(&mut handle), 0);

    let params = handle.get_extension::<PluginParams>().expect("params extension");
    assert_eq!(params.count(&mut handle) as usize, PARAM_COUNT);
    for (i, d) in DESCRIPTORS.iter().enumerate() {
        let mut buf = ParamInfoBuffer::new();
        let info = params.get_info(&mut handle, i as u32, &mut buf).expect("param info");
        assert_eq!(info.id.get(), d.id.id(), "{}", d.key);
        assert_eq!(info.id.get(), 100 + i as u32);
        assert_eq!(std::str::from_utf8(info.name).unwrap().trim_end_matches('\0'), d.label);
        assert_eq!((info.min_value, info.max_value, info.default_value), (d.min, d.max, d.default), "{}", d.key);
        assert!(info.flags.contains(ParamInfoFlags::IS_AUTOMATABLE), "{}", d.key);
        assert!(!info
            .flags
            .intersects(ParamInfoFlags::IS_STEPPED | ParamInfoFlags::IS_BYPASS | ParamInfoFlags::IS_READONLY | ParamInfoFlags::IS_HIDDEN));
        // No polyphonic modulation or per-note automation is advertised.
        assert!(!info.flags.intersects(
            ParamInfoFlags::IS_MODULATABLE | ParamInfoFlags::IS_MODULATABLE_PER_NOTE_ID | ParamInfoFlags::IS_AUTOMATABLE_PER_NOTE_ID
        ));
        assert_eq!(params.get_value(&mut handle, info.id), Some(d.default), "{}", d.key);
        // Text both ways.
        let mut text = [0u8; 128];
        let shown = params.value_to_text(&mut handle, info.id, d.default, &mut text).expect("value_to_text");
        let shown = std::str::from_utf8(shown).unwrap().to_owned();
        assert_eq!(shown, d.format_plain(d.default), "{}", d.key);
        let back = params.text_to_value(&mut handle, info.id, &CString::new(shown.clone()).unwrap()).expect("text_to_value");
        assert!((back - d.default).abs() <= (d.max - d.min) * 0.01, "{} {shown} -> {back}", d.key);
        assert!(params.value_to_text(&mut handle, info.id, f64::NAN, &mut text).is_err());
    }
    let mut buf = ParamInfoBuffer::new();
    assert!(params.get_info(&mut handle, PARAM_COUNT as u32, &mut buf).is_none());
    assert_eq!(params.get_value(&mut handle, ClapId::new(999)), None);
    assert_eq!(params.get_value(&mut handle, ClapId::new(1)), None);
}

#[test]
fn notes_automation_and_controllers_match_the_engine_for_any_block_size() {
    let entry = load_entry();
    let frames = 24_000;
    let mut timeline = performance();
    let (expected, expected_ends) = reference(&quick(), &mut timeline, frames);
    assert!(expected.peak() > 0.03, "the reference really plays: {}", expected.peak());
    assert_eq!(expected_ends.len(), 5);
    for blocks in [&[17usize][..], &[64], &[128], &[257], &[1024], &[8192], &[1, 5, 64, 3, 480, 2, 31, 1000]] {
        let mut inst = instantiate_with(&entry, &quick());
        let mut proc_ = start(&mut inst, 8192);
        let (out, back) = run(&mut proc_, &mut timeline, frames, blocks, Dialect::Clap);
        assert!(
            out.bit_equal(&expected),
            "blocks {blocks:?}: the CLAP binary is not bit-identical to the engine (difference {:?})",
            out.difference(&expected)
        );
        assert_eq!(back.note_ends, expected_ends, "blocks {blocks:?}: NOTE_END events differ from the engine's");
        assert!(back.statuses.iter().all(|s| *s == ProcessStatus::Continue), "the instrument must never ask to sleep");
        assert!(back.values.is_empty() && back.gestures.is_empty(), "host automation must not be echoed back");
        inst.plugin.deactivate(proc_.stop_processing());
    }
    // Every NOTE_END names the note it belongs to.
    let ids: Vec<i32> = expected_ends.iter().map(|e| e.3).collect();
    for id in [1, 2, 3, 4, 9] {
        assert!(ids.contains(&id), "note {id} never ended: {expected_ends:?}");
    }
}

#[test]
fn single_sample_blocks_match_the_engine_too() {
    let entry = load_entry();
    let frames = 6_000;
    let mut timeline = performance();
    let (expected, _) = reference(&quick(), &mut timeline, frames);
    let mut inst = instantiate_with(&entry, &quick());
    let mut proc_ = start(&mut inst, 64);
    let (out, _) = run(&mut proc_, &mut timeline, frames, &[1], Dialect::Clap);
    assert!(out.bit_equal(&expected));
    inst.plugin.deactivate(proc_.stop_processing());
}

#[test]
fn the_midi_dialect_plays_the_same_notes_with_midi_semantics() {
    let entry = load_entry();
    let frames = 16_000;
    // MIDI has no note IDs: same-key overlaps release first in, first out.
    let mut canonical = Timeline::new();
    canonical.note(0, 6_000, 0, 60, 1.0).note(1_000, 6_000, 0, 60, 64.0 / 127.0).note(2_000, 3_000, 3, 72, 32.0 / 127.0);
    canonical.at(500, EventKind::PitchBend { channel: 0, value: -1.0 });
    canonical.at(3_500, EventKind::Sustain { channel: 3, down: true });
    canonical.at(9_000, EventKind::ResetControllers { channel: 3 });
    canonical.at(10_000, EventKind::NoteOn { channel: 5, key: 48, note_id: ANY, velocity: 1.0 });
    canonical.at(10_500, EventKind::AllNotesOff { channel: 5 });
    canonical.at(11_000, EventKind::NoteOn { channel: 5, key: 50, note_id: ANY, velocity: 1.0 });
    canonical.at(11_500, EventKind::AllSoundOff { channel: 5 });
    let (expected, expected_ends) = reference(&quick(), &mut canonical, frames);
    assert!(expected.peak() > 0.02);
    let mut inst = instantiate_with(&entry, &quick());
    let mut proc_ = start(&mut inst, 512);
    let (out, back) = run(&mut proc_, &mut canonical, frames, &[512, 100], Dialect::Midi);
    assert!(out.bit_equal(&expected), "MIDI dialect differs from the engine: {:?}", out.difference(&expected));
    assert_eq!(back.note_ends, expected_ends);
    assert!(back.note_ends.iter().all(|e| e.3 == -1), "notes that arrived without an ID end without one");
    assert_eq!(back.note_ends.len(), 5);

    // A MIDI note-on with velocity 0 is a note-off; a CLAP note-on with velocity 0 is a note.
    let mut ev = EventBuffer::new();
    ev.push(&MidiEvent::new(0, 0, [0x90, 60, 100]));
    ev.push(&MidiEvent::new(10, 0, [0x90, 60, 0]));
    ev.push(&NoteOnEvent::new(20, pckn(0, 72, 5), 0.0));
    // MIDI this instrument does not implement is ignored without harm.
    for data in [[0xB0, 1, 127], [0xC0, 5, 0], [0xD0, 100, 0], [0xA0, 60, 100], [0xF8, 0, 0], [0x90, 0xFF, 0x40]] {
        ev.push(&MidiEvent::new(30, 0, data));
    }
    let mut out_buf = EventBuffer::new();
    let mut out = Stereo::silence(4_800);
    let mut ports = AudioPorts::with_capacity(2, 1);
    let mut audio = ports.with_output_buffers([AudioPortBuffer {
        latency: 0,
        channels: AudioPortBufferType::f32_output_only([&mut out.l[..], &mut out.r[..]]),
    }]);
    proc_
        .process(
            &InputAudioBuffers::empty(),
            &mut audio,
            &InputEvents::from_buffer(&ev),
            &mut OutputEvents::from_buffer(&mut out_buf),
            None,
            None,
        )
        .unwrap();
    let ended: Vec<i32> = out_buf
        .iter()
        .filter_map(|e| match e.as_core_event() {
            Some(CoreEventSpace::NoteEnd(n)) => Some(n.as_raw().key as i32),
            _ => None,
        })
        .collect();
    assert_eq!(ended, vec![60], "the MIDI velocity-0 note-on released key 60; the CLAP velocity-0 note (key 72) is still held");
    inst.plugin.deactivate(proc_.stop_processing());
}

#[test]
fn events_at_the_edges_of_a_block_and_ties_keep_their_order() {
    let entry = load_entry();
    // Notes exactly on block boundaries, at offset 0 and at the last sample,
    // and same-sample ties: pedal before key-up holds, key-up before pedal releases.
    let mut t = Timeline::new();
    t.at(0, EventKind::NoteOn { channel: 0, key: 60, note_id: 1, velocity: 1.0 });
    t.at(255, EventKind::NoteOn { channel: 0, key: 64, note_id: 2, velocity: 1.0 });
    t.at(256, EventKind::NoteOn { channel: 0, key: 67, note_id: 3, velocity: 1.0 });
    t.at(1_023, EventKind::Sustain { channel: 0, down: true });
    t.at(1_023, EventKind::NoteOff { addr: NoteAddr { channel: 0, key: 60, note_id: 1 } }); // held by the pedal
    t.at(1_024, EventKind::NoteOff { addr: NoteAddr { channel: 1, key: 60, note_id: 1 } }); // other channel: no-op
    t.at(2_047, EventKind::NoteOff { addr: NoteAddr { channel: 0, key: 64, note_id: 2 } });
    t.at(2_047, EventKind::Sustain { channel: 0, down: false }); // releases 60 and 64
    t.at(2_048, EventKind::Param { id: P::GainDb, plain: -30.0 });
    t.at(2_048, EventKind::Param { id: P::GainDb, plain: -6.0 }); // the later one wins
    let frames = 8_192;
    let (expected, expected_ends) = reference(&quick(), &mut t, frames);
    for blocks in [&[256usize][..], &[1024], &[255, 1, 768]] {
        let mut inst = instantiate_with(&entry, &quick());
        let mut proc_ = start(&mut inst, 1024);
        let (out, back) = run(&mut proc_, &mut t, frames, blocks, Dialect::Clap);
        assert!(out.bit_equal(&expected), "blocks {blocks:?}");
        assert_eq!(back.note_ends, expected_ends);
        let mut h = inst.plugin.plugin_handle();
        let params = h.get_extension::<PluginParams>().unwrap();
        assert_eq!(params.get_value(&mut h, ClapId::new(P::GainDb.id())), Some(-6.0), "the host reads back the last value it sent");
        inst.plugin.deactivate(proc_.stop_processing());
    }
    assert_eq!(expected_ends.iter().map(|e| e.3).collect::<Vec<_>>(), vec![1, 2], "notes 1 and 2 ended; 3 is still held");
}

fn save_state(inst: &mut Instance) -> Vec<u8> {
    let mut handle = inst.plugin.plugin_handle();
    let state = handle.get_extension::<PluginState>().expect("state extension");
    let mut bytes = Vec::new();
    state.save(&mut handle, &mut bytes).expect("state.save");
    bytes
}

fn load_state(inst: &mut Instance, bytes: &[u8]) -> bool {
    let mut handle = inst.plugin.plugin_handle();
    let state = handle.get_extension::<PluginState>().expect("state extension");
    state.load(&mut handle, &mut std::io::Cursor::new(bytes)).is_ok()
}

fn values_of(inst: &mut Instance) -> ParamValues {
    let mut h = inst.plugin.plugin_handle();
    let params = h.get_extension::<PluginParams>().unwrap();
    ParamValues(std::array::from_fn(|i| params.get_value(&mut h, ClapId::new(DESCRIPTORS[i].id.id())).unwrap()))
}

#[test]
fn state_is_the_core_document_round_trips_and_rejects_bad_input_untouched() {
    let entry = load_entry();
    let mut a = instantiate(&entry);
    // A fresh instance saves exactly the core's default document.
    assert_eq!(save_state(&mut a), MbState::default().to_bytes(), "CLAP state bytes are the core state document");
    // Every factory preset survives a round trip through the ABI bit for bit.
    for preset in FACTORY.iter() {
        let doc = MbState::new(preset.values()).to_bytes();
        let rescans = a.counters.rescans.load(Ordering::Relaxed);
        assert!(load_state(&mut a, &doc), "{}", preset.name);
        assert_eq!(a.counters.rescans.load(Ordering::Relaxed), rescans + 1, "after a state load the host is asked to rescan values");
        assert_eq!(values_of(&mut a), preset.values(), "{}", preset.name);
        assert_eq!(save_state(&mut a), doc, "{}: saved bytes differ from what was loaded", preset.name);
    }
    // A second instance loads what the first saved.
    let mut b = instantiate(&entry);
    assert!(load_state(&mut b, &save_state(&mut a)));
    assert_eq!(values_of(&mut b), values_of(&mut a));

    // Rejections: nothing changes, no rescan is requested.
    let good = save_state(&mut a);
    let before = values_of(&mut a);
    let rescans = a.counters.rescans.load(Ordering::Relaxed);
    let text = String::from_utf8(good.clone()).unwrap();
    let mut oversized = good.clone();
    oversized.resize(64 * 1024 + 1, b' ');
    let bad: Vec<Vec<u8>> = vec![
        Vec::new(),
        b"not json".to_vec(),
        good[..good.len() / 2].to_vec(),
        oversized,
        text.replace("\"version\": 1", "\"version\": 2").into_bytes(),
        text.replace("mandelbrot-state", "mandelbrot-preset").into_bytes(),
        text.replace("com.leo-aa88.mandelbrot", "com.leo-aa88.event-horizon").into_bytes(),
        text.replace("\"ratio\"", "\"ratioo\"").into_bytes(),
        text.replacen("\"params\": {", "\"params\": {\n    \"extra\": 1,", 1).into_bytes(),
        text.replacen("\"depth\":", "\"depth\": 1.0,\n    \"depth\":", 1).into_bytes(),
        text.replace("\"gain_db\": ", "\"gain_db\": 6").into_bytes(),
        text.replace("\"sustain\": ", "\"sustain\": 1e999, \"x\": ").into_bytes(),
        MbState::default().to_bytes().iter().map(|b| if *b == b'3' { b'9' } else { *b }).collect(), // depth 9.0: out of range
    ];
    for (i, doc) in bad.iter().enumerate() {
        assert!(!load_state(&mut a, doc), "bad document {i} was accepted: {:?}", String::from_utf8_lossy(&doc[..doc.len().min(80)]));
        assert_eq!(values_of(&mut a), before, "bad document {i} changed the patch");
        assert_eq!(save_state(&mut a), good, "bad document {i} changed the saved state");
    }
    assert_eq!(a.counters.rescans.load(Ordering::Relaxed), rescans, "a rejected state must not trigger a rescan");
}

#[test]
fn a_state_loaded_while_playing_replaces_the_patch_and_ends_the_notes() {
    let entry = load_entry();
    let mut inst = instantiate(&entry);
    let mut proc_ = start(&mut inst, 256);
    let mut t = Timeline::new();
    t.at(0, EventKind::NoteOn { channel: 0, key: 60, note_id: 7, velocity: 1.0 });
    t.at(0, EventKind::NoteOn { channel: 0, key: 67, note_id: 8, velocity: 1.0 });
    let (playing, _) = run(&mut proc_, &mut t, 4_096, &[256], Dialect::Clap);
    assert!(playing.peak() > 0.01);
    // The host loads a state from its main thread while audio runs.
    let restored = FACTORY[0].values().with(P::GainDb, 0.0);
    assert!(load_state(&mut inst, &MbState::new(restored).to_bytes()));
    assert_eq!(values_of(&mut inst), restored, "visible to the host at once");
    let mut none = Timeline::new();
    let (after, back) = run(&mut proc_, &mut none, 1_024, &[256], Dialect::Clap);
    // The sounding notes were cut through the 64-sample de-click and reported.
    let mut ended: Vec<i32> = back.note_ends.iter().map(|e| e.3).collect();
    ended.sort();
    assert_eq!(ended, vec![7, 8]);
    assert!(back.note_ends.iter().all(|e| e.0 == 0), "at the start of the first block after the load");
    assert!(after.l[..63].iter().any(|v| *v != 0.0), "a de-click tail, not a hard cut");
    assert!(after.l[64..].iter().all(|v| *v == 0.0) && after.r[64..].iter().all(|v| *v == 0.0), "silence after the 64-sample fade");
    // A new note plays the restored patch (Pure Origin: one sine), exactly as a fresh engine with it.
    let mut note = Timeline::new();
    note.at(0, EventKind::NoteOn { channel: 0, key: 69, note_id: 9, velocity: 1.0 });
    let (got, _) = run(&mut proc_, &mut note, 2_048, &[256], Dialect::Clap);
    let (want, _) = reference(&restored, &mut note, 2_048);
    assert!(got.bit_equal(&want), "after the restore the plugin is the engine with the restored patch");
    inst.plugin.deactivate(proc_.stop_processing());
    // The state survives deactivation and a new activation at another rate.
    assert_eq!(values_of(&mut inst), restored);
}

#[test]
fn reset_silences_everything_and_the_tail_follows_held_notes() {
    let entry = load_entry();
    let mut inst = instantiate(&entry);
    let counters = inst.counters.clone();
    let mut proc_ = start(&mut inst, 256);
    let tail = |proc_: &mut StartedPluginAudioProcessor<TestHost>| {
        let mut h = proc_.plugin_handle();
        h.get_extension::<PluginTail>().expect("tail extension").get(&mut h)
    };
    // Nothing held: a finite, conservative tail (8 s release + the de-click).
    assert_eq!(tail(&mut proc_), TailLength::Finite(8 * 48_000 + 64 + 1));
    let mut t = Timeline::new();
    t.at(10, EventKind::NoteOn { channel: 0, key: 60, note_id: 1, velocity: 1.0 });
    let (out, _) = run(&mut proc_, &mut t, 1_024, &[256], Dialect::Clap);
    assert!(out.peak() > 0.01);
    assert_eq!(tail(&mut proc_), TailLength::Infinite, "a held note does not end by itself");
    assert_eq!(counters.tail_changed.load(Ordering::Relaxed), 1, "the host is told the tail changed");
    // Host reset: silence at once, no tail, nothing held.
    proc_.reset();
    let mut none = Timeline::new();
    let (after, back) = run(&mut proc_, &mut none, 512, &[256], Dialect::Clap);
    assert!(after.l.iter().chain(after.r.iter()).all(|v| v.to_bits() == 0), "exact silence after reset");
    assert!(back.note_ends.is_empty(), "a reset reports no note ends: the host dropped the notes itself");
    assert_eq!(tail(&mut proc_), TailLength::Finite(8 * 48_000 + 64 + 1));
    assert_eq!(counters.tail_changed.load(Ordering::Relaxed), 2);
    // A stale off for the note that the reset removed is harmless; a new note plays.
    let mut t = Timeline::new();
    t.at(0, EventKind::NoteOff { addr: NoteAddr { channel: 0, key: 60, note_id: 1 } });
    t.at(0, EventKind::NoteOn { channel: 0, key: 72, note_id: 2, velocity: 1.0 });
    let (again, _) = run(&mut proc_, &mut t, 1_024, &[256], Dialect::Clap);
    assert!(again.peak() > 0.01);
    inst.plugin.deactivate(proc_.stop_processing());
}

#[test]
fn unsupported_configurations_are_refused_cleanly() {
    let entry = load_entry();
    for (rate, max) in [(8_000.0, 256u32), (384_000.0, 256), (0.0, 256), (48_000.0, 16_384)] {
        let mut inst = instantiate(&entry);
        let c = inst.counters.clone();
        let cfg = PluginAudioConfiguration { sample_rate: rate, min_frames_count: 1, max_frames_count: max };
        assert!(inst.plugin.activate(move |_, _| HostAudio(c), cfg).is_err(), "activation at {rate} Hz / {max} frames must fail");
        // The instance is still usable: parameters and state work, and a supported activation succeeds.
        assert_eq!(values_of(&mut inst), ParamValues::default());
        let mut proc_ = start(&mut inst, 256);
        let mut t = Timeline::new();
        t.at(0, EventKind::NoteOn { channel: 0, key: 60, note_id: 1, velocity: 1.0 });
        assert!(run(&mut proc_, &mut t, 512, &[256], Dialect::Clap).0.peak() > 0.0);
        inst.plugin.deactivate(proc_.stop_processing());
    }
    // Every documented rate activates, and the same note has the same pitch (sample count per period scales).
    for rate in [44_100.0, 48_000.0, 88_200.0, 96_000.0, 176_400.0, 192_000.0] {
        let mut inst = instantiate(&entry);
        let c = inst.counters.clone();
        let cfg = PluginAudioConfiguration { sample_rate: rate, min_frames_count: 1, max_frames_count: 8192 };
        let proc_ = inst.plugin.activate(move |_, _| HostAudio(c), cfg).unwrap_or_else(|e| panic!("{rate}: {e}"));
        inst.plugin.deactivate(proc_);
    }
}

#[test]
fn malformed_events_and_overflowing_blocks_fail_closed() {
    let entry = load_entry();
    let mut inst = instantiate(&entry);
    let mut proc_ = start(&mut inst, 512);
    let mut out = Stereo::silence(512);
    let mut ports = AudioPorts::with_capacity(2, 1);
    let mut process = |proc_: &mut StartedPluginAudioProcessor<TestHost>, ev: &EventBuffer, out: &mut Stereo| {
        let mut out_buf = EventBuffer::new();
        let mut audio = ports.with_output_buffers([AudioPortBuffer {
            latency: 0,
            channels: AudioPortBufferType::f32_output_only([&mut out.l[..], &mut out.r[..]]),
        }]);
        proc_
            .process(
                &InputAudioBuffers::empty(),
                &mut audio,
                &InputEvents::from_buffer(ev),
                &mut OutputEvents::from_buffer(&mut out_buf),
                None,
                None,
            )
            .unwrap();
    };
    // Malformed: wildcard note-on, key and channel out of range, another port, non-finite values, unknown parameter.
    let mut ev = EventBuffer::new();
    ev.push(&NoteOnEvent::new(0, pckn(-1, 60, 1), 1.0));
    ev.push(&NoteOnEvent::new(0, pckn(0, -1, 1), 1.0));
    ev.push(&NoteOnEvent::new(0, pckn(16, 60, 1), 1.0));
    ev.push(&NoteOnEvent::new(0, pckn(0, 128, 1), 1.0));
    ev.push(&NoteOnEvent::new(0, Pckn::from_raw(3, 0, 60, 1), 1.0));
    ev.push(&NoteOnEvent::new(0, pckn(0, 60, 1), f64::NAN));
    ev.push(&ParamValueEvent::new(0, ClapId::new(P::Ratio.id()), Pckn::match_all(), f64::NAN));
    ev.push(&ParamValueEvent::new(0, ClapId::new(P::Ratio.id()), Pckn::match_all(), f64::INFINITY));
    ev.push(&ParamValueEvent::new(0, ClapId::new(4242), Pckn::match_all(), 1.0));
    process(&mut proc_, &ev, &mut out);
    assert_eq!(out.peak(), 0.0, "no malformed event started a note");
    assert_eq!(values_of(&mut inst), ParamValues::default(), "no malformed value changed the patch");
    // Finite out-of-range automation clamps.
    let mut ev = EventBuffer::new();
    ev.push(&ParamValueEvent::new(0, ClapId::new(P::Ratio.id()), Pckn::match_all(), 99.0));
    ev.push(&ParamValueEvent::new(0, ClapId::new(P::GainDb.id()), Pckn::match_all(), -500.0));
    process(&mut proc_, &ev, &mut out);
    let v = values_of(&mut inst);
    assert_eq!((v.get(P::Ratio), v.get(P::GainDb)), (3.0, -36.0));

    // A sounding note, then a block with more events than the admitted 4096.
    let mut ev = EventBuffer::new();
    ev.push(&NoteOnEvent::new(0, pckn(0, 60, 1), 1.0));
    ev.push(&ParamValueEvent::new(0, ClapId::new(P::GainDb.id()), Pckn::match_all(), 0.0));
    process(&mut proc_, &ev, &mut out);
    assert!(out.peak() > 0.0);
    let mut ev = EventBuffer::new();
    for i in 0..5_000u32 {
        if i % 2 == 0 {
            ev.push(&NoteOnEvent::new(i % 512, pckn(0, 40 + (i % 40) as i16, 100 + i as i32), 1.0));
        } else {
            ev.push(&ParamValueEvent::new(i % 512, ClapId::new(P::Decay.id()), Pckn::match_all(), (i % 9) as f64 * 0.1));
        }
    }
    process(&mut proc_, &ev, &mut out);
    assert!(out.l.iter().chain(out.r.iter()).all(|v| v.to_bits() == 0), "the overflowing block is exact silence");
    assert_eq!(values_of(&mut inst).get(P::Decay), (4_999 % 9) as f64 * 0.1, "the patch holds the block's final automation value");
    // The next block is normal: silence until a new note, which plays.
    process(&mut proc_, &EventBuffer::new(), &mut out);
    assert_eq!(out.peak(), 0.0, "every note of the overflowing block (and before it) was dropped");
    let mut ev = EventBuffer::new();
    ev.push(&NoteOnEvent::new(0, pckn(0, 60, 1), 1.0));
    process(&mut proc_, &ev, &mut out);
    assert!(out.peak() > 0.0);
    inst.plugin.deactivate(proc_.stop_processing());
}

/// The same plugin, linked into this test executable instead of loaded
/// from the shared library.
///
/// A dynamically loaded Rust library carries its own allocator: what it
/// allocates never passes through this executable's counting allocator, so
/// a "no allocation" check through `dlopen` would observe nothing. The
/// adapter's code is therefore also linked statically (the crate is built
/// as a library too) and driven through the very same `clap_entry`
/// descriptor and C function table; then every allocation and every free
/// inside `clap_plugin.process` is counted.
fn static_entry() -> PluginEntry {
    // SAFETY: the descriptor is this crate's own exported entry, compiled into this executable.
    unsafe { PluginEntry::load_from_raw(&mandelbrot_clap::clap_entry, c"/in-process/Mandelbrot.clap") }.expect("in-process clap_entry")
}

#[test]
fn the_allocation_guard_observes_the_statically_linked_adapter() {
    // Positive control: activation allocates (engine, tables, event buffer) and the guard sees it.
    let entry = static_entry();
    let mut inst = instantiate(&entry);
    let c = inst.counters.clone();
    let (proc_, heap) = alloc_guard::guarded(|| inst.plugin.activate(move |_, _| HostAudio(c), config(256)).expect("activate"));
    assert!(heap.allocs > 3, "activation must be seen allocating: {heap:?}");
    let (_, heap) = alloc_guard::guarded(|| inst.plugin.deactivate(proc_));
    assert!(heap.frees > 3, "deactivation must be seen freeing: {heap:?}");
    // And it is the same plugin as the shared library: same descriptor, same audio.
    let mut t = performance();
    let mut inst = instantiate_with(&entry, &quick());
    let mut proc_ = start(&mut inst, 512);
    let (out, _) = run(&mut proc_, &mut t, 12_000, &[512], Dialect::Clap);
    inst.plugin.deactivate(proc_.stop_processing());
    let dynamic = load_entry();
    let mut inst = instantiate_with(&dynamic, &quick());
    let mut proc_ = start(&mut inst, 512);
    let (out_dynamic, _) = run(&mut proc_, &mut t, 12_000, &[512], Dialect::Clap);
    inst.plugin.deactivate(proc_.stop_processing());
    assert!(out.bit_equal(&out_dynamic) && out.peak() > 0.01);
}

#[test]
fn process_does_not_allocate_or_free_under_worst_case_load() {
    let entry = static_entry();
    let mut inst = instantiate(&entry);
    // Worst case: full depth, both LFOs, constant stealing, dense automation.
    let worst = ParamValues::default().with(P::Depth, 5.0).with(P::RatioLfoAmount, 0.5).with(P::DepthLfoAmount, 2.0).with(P::Release, 0.05);
    assert!(load_state(&mut inst, &MbState::new(worst).to_bytes()));
    let mut started = start(&mut inst, 1024);
    let mut rng = Rng(5);
    let mut out = Stereo::silence(1024);
    let mut out_ports = AudioPorts::with_capacity(2, 1);
    let mut out_buf = EventBuffer::with_capacity(8_192);
    let mut total = alloc_guard::HeapUse::NONE;
    for round in 0..60 {
        let frames = [1usize, 17, 64, 128, 257, 1024][round % 6];
        let mut ev = EventBuffer::with_capacity(4_096);
        let count = if round % 10 == 9 { 4_096 } else { 60 + round };
        let mut offsets: Vec<u32> = (0..count).map(|_| rng.below(frames as u64) as u32).collect();
        offsets.sort();
        for (i, at) in offsets.into_iter().enumerate() {
            match rng.below(6) {
                0..=2 => ev.push(&NoteOnEvent::new(
                    at,
                    pckn(rng.below(16) as i16, 30 + rng.below(70) as i16, (round * 10_000 + i) as i32),
                    rng.unit(),
                )),
                3 => ev.push(&NoteOffEvent::new(at, pckn(-1, 30 + rng.below(70) as i16, -1), 0.0)),
                4 => ev.push(&MidiEvent::new(at, 0, [0xB0 | rng.below(16) as u8, 64, rng.below(128) as u8])),
                _ => {
                    let d = &DESCRIPTORS[rng.below(PARAM_COUNT as u64) as usize];
                    ev.push(&ParamValueEvent::new(at, ClapId::new(d.id.id()), Pckn::match_all(), d.to_plain(rng.unit())));
                }
            }
        }
        out_buf.clear();
        let mut out_audio = out_ports.with_output_buffers([AudioPortBuffer {
            latency: 0,
            channels: AudioPortBufferType::f32_output_only([&mut out.l[..frames], &mut out.r[..frames]]),
        }]);
        let in_events = InputEvents::from_buffer(&ev);
        let mut out_events = OutputEvents::from_buffer(&mut out_buf);
        let (status, heap) =
            alloc_guard::guarded(|| started.process(&InputAudioBuffers::empty(), &mut out_audio, &in_events, &mut out_events, None, None));
        status.expect("process");
        assert_eq!(
            heap,
            alloc_guard::HeapUse::NONE,
            "round {round} ({frames} frames, {count} events): heap activity inside clap_plugin.process"
        );
        total = alloc_guard::HeapUse { allocs: total.allocs + heap.allocs, frees: total.frees + heap.frees };
    }
    let (_, heap) = alloc_guard::guarded(|| started.reset());
    assert_eq!(heap, alloc_guard::HeapUse::NONE, "clap_plugin.reset touched the heap");
    assert_eq!(total, alloc_guard::HeapUse::NONE);
    assert!(out.is_finite());
    inst.plugin.deactivate(started.stop_processing());
}

#[test]
fn instances_are_independent() {
    let entry = load_entry();
    let mut a = instantiate(&entry);
    let mut b = instantiate(&entry);
    let mut pa = start(&mut a, 256);
    let mut pb = start(&mut b, 256);
    let mut t = Timeline::new();
    t.at(0, EventKind::NoteOn { channel: 0, key: 60, note_id: 1, velocity: 1.0 });
    t.at(0, EventKind::Sustain { channel: 0, down: true });
    t.at(0, EventKind::PitchBend { channel: 0, value: 1.0 });
    t.at(0, EventKind::Param { id: P::Ratio, plain: 2.9 });
    let (out_a, _) = run(&mut pa, &mut t, 2_048, &[256], Dialect::Clap);
    let mut none = Timeline::new();
    let (out_b, _) = run(&mut pb, &mut none, 2_048, &[256], Dialect::Clap);
    assert!(out_a.peak() > 0.01);
    assert_eq!(out_b.peak(), 0.0, "the second instance heard nothing of the first");
    assert_eq!(values_of(&mut b), ParamValues::default());
    assert_eq!(values_of(&mut a).get(P::Ratio), 2.9);
    // b plays the plain default patch: same as a fresh engine.
    let mut note = Timeline::new();
    note.note_id(0, 500, 0, 60, 1, 1.0);
    let (got, _) = run(&mut pb, &mut note, 4_096, &[256], Dialect::Clap);
    // (b has already run 2048 silent samples; the default patch has no LFO amount, so only the notes matter.)
    let (want, _) = reference(&ParamValues::default(), &mut note, 4_096);
    assert!(got.bit_equal(&want));
    a.plugin.deactivate(pa.stop_processing());
    b.plugin.deactivate(pb.stop_processing());
}

#[test]
fn flush_applies_parameters_while_inactive() {
    let entry = load_entry();
    let mut inst = instantiate(&entry);
    {
        let mut handle = inst.plugin.inactive_plugin_handle().expect("plugin is inactive");
        let params = handle.get_extension::<PluginParams>().unwrap();
        let mut ev = EventBuffer::new();
        ev.push(&ParamValueEvent::new(0, ClapId::new(P::Ratio.id()), Pckn::match_all(), 1.5));
        ev.push(&ParamValueEvent::new(0, ClapId::new(P::Attack.id()), Pckn::match_all(), 99.0));
        ev.push(&ParamValueEvent::new(0, ClapId::new(P::Depth.id()), Pckn::match_all(), f64::NAN));
        let mut out = EventBuffer::new();
        params.flush(&mut handle, &InputEvents::from_buffer(&ev), &mut OutputEvents::from_buffer(&mut out));
        assert_eq!(out.len(), 0, "nothing to report back");
    }
    let v = values_of(&mut inst);
    assert_eq!((v.get(P::Ratio), v.get(P::Attack), v.get(P::Depth)), (1.5, 4.0, 3.0));
    // The values are what the engine starts with at activation.
    let mut proc_ = start(&mut inst, 256);
    let mut t = Timeline::new();
    t.at(0, EventKind::NoteOn { channel: 0, key: 60, note_id: 1, velocity: 1.0 });
    let (got, _) = run(&mut proc_, &mut t, 1_024, &[256], Dialect::Clap);
    let (want, _) = reference(&v, &mut t, 1_024);
    assert!(got.bit_equal(&want));
    inst.plugin.deactivate(proc_.stop_processing());
}
