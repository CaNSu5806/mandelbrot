//! ABI smoke test of *packaged* plugin binaries: loads each artifact from
//! disk the way a host does, checks the exported entry points, the
//! instrument identity, the version and the port layout, then plays a
//! deterministic performance (notes, automation, pedal, bend, release),
//! saves and reloads state, and compares everything with the engine.
//!
//! It fails on a wrong version, a wrong shape (an effect, an audio input, a
//! missing note input), a state that is not the core document, and audio
//! that is silent or differs from the engine.
#![allow(clippy::unnecessary_cast)] // binding integer types differ per platform
#![allow(clippy::unnecessary_mut_passed)] // host extension wrappers differ in which calls take `&mut`

use crate::package::{self, CLAP_NAME, VST3_NAME};
use crate::{Args, Res};
use clack_extensions::audio_ports::{AudioPortInfoBuffer, AudioPortType, PluginAudioPorts};
use clack_extensions::note_ports::{NoteDialects, NotePortInfoBuffer, PluginNotePorts};
use clack_extensions::params::{ParamInfoBuffer, PluginParams};
use clack_extensions::state::PluginState as ClapState;
use clack_host::events::event_types::{MidiEvent, NoteOffEvent, NoteOnEvent, ParamValueEvent};
use clack_host::events::io::EventBuffer;
use clack_host::events::Pckn;
use clack_host::prelude::*;
use clack_host::utils::ClapId;
use mandelbrot_vst3::{midi_param_id, MidiKind, MIDI_PARAM_COUNT};
use mb_core::analysis::{render, Stereo, Timeline};
use mb_core::midi::{EventKind, NoteAddr};
use mb_core::params::{ParamId as P, ParamValues, DESCRIPTORS, PARAM_COUNT};
use mb_core::state::PluginState;
use std::ffi::{c_void, CString};
use std::path::{Path, PathBuf};
use vst3::Steinberg::Vst::Event as VstEvent;
use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{Class, ComPtr, ComWrapper, Interface};

const FS: f64 = 48_000.0;
const FRAMES: usize = 24_000;
const BLOCK: usize = 480;
/// Largest accepted difference to the engine (documented cross-build
/// tolerance; a plugin built from the same source as this tool is exact).
const PEAK_TOLERANCE: f32 = 1.0e-6;
const RMS_TOLERANCE: f64 = 1.0e-7;

/// Automation as it arrives through a normalized (VST3) parameter.
fn wire(id: P, plain: f64) -> f64 {
    id.desc().to_plain(id.desc().to_normalized(plain))
}

/// The patch both formats start from: the default with a short release,
/// loaded through the plugin's own state call.
fn start_patch() -> ParamValues {
    ParamValues::default().with(P::Release, wire(P::Release, 0.05))
}

/// The second patch, loaded while the plugin is deactivated.
fn second_patch() -> ParamValues {
    mb_core::presets::find("Obsidian Bell").map(|p| p.values()).unwrap_or_default()
}

/// The performance: two notes with IDs, a ratio sweep, the pedal holding a
/// released key, a pitch bend, and the release. No two event classes share
/// a sample, so CLAP and VST3 order them identically.
fn performance() -> Timeline {
    let mut t = Timeline::new();
    t.at(0, EventKind::NoteOn { channel: 0, key: 57, note_id: 1, velocity: 0.75 });
    t.at(481, EventKind::NoteOn { channel: 0, key: 64, note_id: 2, velocity: 0.5 });
    for k in 0..=75u64 {
        t.param(2_400 + k * 64, P::Ratio, wire(P::Ratio, 2.0 + 0.6 * k as f64 / 75.0));
    }
    t.at(8_001, EventKind::Sustain { channel: 0, down: true });
    t.at(9_003, EventKind::NoteOff { addr: NoteAddr { channel: 0, key: 57, note_id: 1 } });
    t.at(11_005, EventKind::PitchBend { channel: 0, value: 1.0 });
    t.at(13_007, EventKind::Sustain { channel: 0, down: false });
    t.at(15_009, EventKind::NoteOff { addr: NoteAddr { channel: 0, key: 64, note_id: 2 } });
    t
}

fn second_performance() -> Timeline {
    let mut t = Timeline::new();
    t.at(0, EventKind::NoteOn { channel: 0, key: 45, note_id: 7, velocity: 1.0 });
    t
}

/// Compares a plugin render with the engine's. Silence is a failure: a
/// placeholder that outputs nothing must not pass.
fn compare(what: &str, got: &Stereo, values: &ParamValues, timeline: &mut Timeline) -> Res<()> {
    let (want, log) = render(values, FS, timeline, got.len(), &[BLOCK]);
    if log.last.faults != 0 {
        return Err("the reference engine reported a fault".into());
    }
    if want.peak() < 0.01 {
        return Err(format!("{what}: the reference performance is silent (peak {})", want.peak()).into());
    }
    if got.peak() < 0.5 * want.peak() {
        return Err(format!("{what}: the plugin's output is silent or far too quiet (peak {} against {})", got.peak(), want.peak()).into());
    }
    let (peak, rms) = got.difference(&want);
    if peak > PEAK_TOLERANCE || rms > RMS_TOLERANCE {
        return Err(format!("{what}: audio differs from the engine: peak difference {peak:e}, RMS {rms:e}").into());
    }
    println!(
        "  ok  {what}: {} frames, peak {:.4}, difference to the engine: peak {peak:e}, RMS {rms:e}{}",
        got.len(),
        got.peak(),
        if got.bit_equal(&want) { " (bit-identical)" } else { "" }
    );
    Ok(())
}

fn expect_state(what: &str, bytes: &[u8], values: &ParamValues) -> Res<()> {
    let state = PluginState::from_bytes(bytes).map_err(|e| format!("{what}: the saved state is not a valid Mandelbrot state: {e}"))?;
    for d in DESCRIPTORS.iter() {
        let (got, want) = (state.params.get(d.id), values.get(d.id));
        if (got - want).abs() > 1e-9 * want.abs().max(1.0) {
            return Err(format!("{what}: saved `{}` is {got}, expected {want}", d.key).into());
        }
    }
    if state.to_bytes() != bytes {
        return Err(format!("{what}: the saved state is not the canonical document").into());
    }
    println!("  ok  {what}: the saved state is the canonical core document with the expected patch");
    Ok(())
}

// ---- CLAP -------------------------------------------------------------------

struct Shared;
impl<'a> SharedHandler<'a> for Shared {
    fn request_restart(&self) {}
    fn request_process(&self) {}
    fn request_callback(&self) {}
}
struct SmokeHost;
impl HostHandlers for SmokeHost {
    type Shared<'a> = Shared;
    type MainThread<'a> = ();
    type AudioProcessor<'a> = ();
}

fn clap_event(buf: &mut EventBuffer, time: u32, kind: &EventKind) {
    match *kind {
        EventKind::NoteOn { channel, key, note_id, velocity } => {
            buf.push(&NoteOnEvent::new(time, Pckn::from_raw(0, channel as i16, key as i16, note_id), velocity as f64))
        }
        EventKind::NoteOff { addr } => buf.push(&NoteOffEvent::new(time, Pckn::from_raw(0, addr.channel, addr.key, addr.note_id), 0.0)),
        EventKind::Param { id, plain } => buf.push(&ParamValueEvent::new(time, ClapId::new(id.id()), Pckn::match_all(), plain)),
        EventKind::Sustain { channel, down } => buf.push(&MidiEvent::new(time, 0, [0xB0 | channel, 64, if down { 127 } else { 0 }])),
        EventKind::PitchBend { channel, value } => {
            let raw = if value >= 0.0 { 8192 + (value * 8191.0).round() as i32 } else { 8192 + (value * 8192.0).round() as i32 };
            buf.push(&MidiEvent::new(time, 0, [0xE0 | channel, (raw & 0x7F) as u8, (raw >> 7) as u8]))
        }
        _ => {}
    }
}

fn clap_run(plugin: &mut PluginInstance<SmokeHost>, timeline: &mut Timeline, frames: usize) -> Res<Stereo> {
    let cfg = PluginAudioConfiguration { sample_rate: FS, min_frames_count: 1, max_frames_count: BLOCK as u32 };
    let mut proc_ = plugin.activate(|_, _| (), cfg)?.start_processing()?;
    let mut out = Stereo::silence(frames);
    let mut out_ports = AudioPorts::with_capacity(2, 1);
    let events = timeline.events().to_vec();
    let mut next = 0;
    for pos in (0..frames).step_by(BLOCK) {
        let len = BLOCK.min(frames - pos);
        let mut ev_in = EventBuffer::new();
        while next < events.len() && (events[next].0 as usize) < pos + len {
            clap_event(&mut ev_in, (events[next].0 as usize - pos) as u32, &events[next].1);
            next += 1;
        }
        let mut ev_out = EventBuffer::new();
        let mut out_audio = out_ports.with_output_buffers([AudioPortBuffer {
            latency: 0,
            channels: AudioPortBufferType::f32_output_only([&mut out.l[pos..pos + len], &mut out.r[pos..pos + len]]),
        }]);
        proc_.process(
            &InputAudioBuffers::empty(),
            &mut out_audio,
            &InputEvents::from_buffer(&ev_in),
            &mut OutputEvents::from_buffer(&mut ev_out),
            None,
            None,
        )?;
    }
    plugin.deactivate(proc_.stop_processing());
    Ok(out)
}

fn smoke_clap(path: &Path, version: &str) -> Res<()> {
    println!("CLAP  {}", path.display());
    // SAFETY: loads the plugin binary the user asked to verify; a broken
    // file fails to load or fails the checks below.
    let entry = unsafe { PluginEntry::load(path) }?;
    println!("  ok  clap_entry exported and initialised");
    let factory = entry.get_plugin_factory().ok_or("no plugin factory")?;
    let descriptors: Vec<_> = factory.plugin_descriptors().collect();
    let ids: Vec<String> = descriptors.iter().filter_map(|d| d.id().map(|i| i.to_string_lossy().into_owned())).collect();
    if ids != [mb_core::CLAP_ID] {
        return Err(format!("unexpected plugin IDs {ids:?}").into());
    }
    let reported: Vec<String> = descriptors.iter().filter_map(|d| d.version().map(|v| v.to_string_lossy().into_owned())).collect();
    if reported != [version] {
        return Err(format!("the plugin reports version {reported:?}, expected {version}").into());
    }
    let features: Vec<String> = descriptors[0].features().map(|f| f.to_string_lossy().into_owned()).collect();
    if !features.iter().any(|f| f == "instrument") || features.iter().any(|f| f == "audio-effect") {
        return Err(format!("not an instrument: features {features:?}").into());
    }
    println!("  ok  one plugin, id {}, version {version}, features {features:?}", ids[0]);

    let info = HostInfo::new("mb-abi-smoke", "mandelbrot", "https://example.invalid", "0")?;
    let mut plugin = PluginInstance::<SmokeHost>::new(|_| Shared, |_| (), &entry, &CString::new(mb_core::CLAP_ID)?, &info)?;
    {
        let mut h = plugin.plugin_handle();
        let audio = h.get_extension::<PluginAudioPorts>().ok_or("no audio-ports extension")?;
        let mut buf = AudioPortInfoBuffer::new();
        let out = audio.get(&mut h, 0, false, &mut buf);
        if audio.count(&mut h, true) != 0
            || audio.count(&mut h, false) != 1
            || out.map(|o| (o.channel_count, o.port_type)) != Some((2, Some(AudioPortType::STEREO)))
        {
            return Err("wrong audio ports: expected no input and one stereo output".into());
        }
        let notes = h.get_extension::<PluginNotePorts>().ok_or("no note-ports extension: not playable")?;
        let mut buf = NotePortInfoBuffer::new();
        let port = notes.get(&mut h, 0, true, &mut buf).ok_or("no note input port")?;
        if notes.count(&mut h, true) != 1 || !port.supported_dialects.contains(NoteDialects::CLAP | NoteDialects::MIDI) {
            return Err("wrong note ports: expected one input with the CLAP and MIDI dialects".into());
        }
        let params = h.get_extension::<PluginParams>().ok_or("no params extension")?;
        if params.count(&mut h) as usize != PARAM_COUNT {
            return Err(format!("{} parameters, expected {PARAM_COUNT}", params.count(&mut h)).into());
        }
        for (i, d) in DESCRIPTORS.iter().enumerate() {
            let mut buf = ParamInfoBuffer::new();
            let info = params.get_info(&mut h, i as u32, &mut buf).ok_or("missing parameter info")?;
            if info.id.get() != d.id.id() || (info.min_value, info.max_value, info.default_value) != (d.min, d.max, d.default) {
                return Err(format!("parameter {i} does not match the schema (`{}`)", d.key).into());
            }
        }
    }
    println!("  ok  no audio input, one note input (CLAP + MIDI), one stereo output, {PARAM_COUNT} schema parameters");

    let load = |plugin: &mut PluginInstance<SmokeHost>, values: &ParamValues| -> Res<()> {
        let mut h = plugin.plugin_handle();
        let state = h.get_extension::<ClapState>().ok_or("no state extension")?;
        state.load(&mut h, &mut std::io::Cursor::new(PluginState::new(*values).to_bytes()))?;
        Ok(())
    };
    let save = |plugin: &mut PluginInstance<SmokeHost>| -> Res<Vec<u8>> {
        let mut h = plugin.plugin_handle();
        let state = h.get_extension::<ClapState>().ok_or("no state extension")?;
        let mut bytes = Vec::new();
        state.save(&mut h, &mut bytes)?;
        Ok(bytes)
    };
    load(&mut plugin, &start_patch())?;
    let mut timeline = performance();
    let out = clap_run(&mut plugin, &mut timeline, FRAMES)?;
    compare("notes, automation, pedal, bend and release", &out, &start_patch(), &mut timeline)?;
    expect_state("after the performance", &save(&mut plugin)?, &start_patch().with(P::Ratio, wire(P::Ratio, 2.6)))?;
    // A corrupted state is refused and changes nothing.
    {
        let mut h = plugin.plugin_handle();
        let state = h.get_extension::<ClapState>().ok_or("no state extension")?;
        if state.load(&mut h, &mut std::io::Cursor::new(b"{\"format\":\"mandelbrot-state\"".to_vec())).is_ok() {
            return Err("a truncated state document was accepted".into());
        }
    }
    expect_state("after a rejected load", &save(&mut plugin)?, &start_patch().with(P::Ratio, wire(P::Ratio, 2.6)))?;
    load(&mut plugin, &second_patch())?;
    let mut second = second_performance();
    let out = clap_run(&mut plugin, &mut second, FRAMES / 2)?;
    compare("a note after reloading another state", &out, &second_patch(), &mut second)?;
    Ok(())
}

// ---- VST3 -------------------------------------------------------------------

/// Resolves a `.vst3` bundle directory to the binary inside it.
fn vst3_binary(path: &Path) -> Res<PathBuf> {
    if path.is_file() {
        return Ok(path.to_path_buf());
    }
    let stem = path.file_stem().and_then(|s| s.to_str()).ok_or("bad bundle name")?;
    let (arch, ext) = if cfg!(windows) { ("x86_64-win", "vst3") } else { ("x86_64-linux", "so") };
    let inner = path.join("Contents").join(arch).join(format!("{stem}.{ext}"));
    if inner.is_file() {
        Ok(inner)
    } else {
        Err(format!("bundle layout is wrong: {} not found", inner.display()).into())
    }
}

struct MemStream {
    data: std::cell::RefCell<Vec<u8>>,
    pos: std::cell::Cell<usize>,
}

impl Class for MemStream {
    type Interfaces = (IBStream,);
}

#[allow(non_snake_case)]
impl IBStreamTrait for MemStream {
    unsafe fn read(&self, buffer: *mut c_void, numBytes: int32, numBytesRead: *mut int32) -> tresult {
        let data = self.data.borrow();
        let n = (numBytes.max(0) as usize).min(data.len() - self.pos.get());
        // SAFETY: the plugin passes a buffer of at least `numBytes` bytes.
        unsafe { std::ptr::copy_nonoverlapping(data[self.pos.get()..].as_ptr(), buffer as *mut u8, n) };
        self.pos.set(self.pos.get() + n);
        if !numBytesRead.is_null() {
            // SAFETY: checked for null.
            unsafe { *numBytesRead = n as int32 };
        }
        kResultOk
    }
    unsafe fn write(&self, buffer: *mut c_void, numBytes: int32, numBytesWritten: *mut int32) -> tresult {
        let n = numBytes.max(0) as usize;
        // SAFETY: the plugin passes a buffer of `numBytes` readable bytes.
        self.data.borrow_mut().extend_from_slice(unsafe { std::slice::from_raw_parts(buffer as *const u8, n) });
        if !numBytesWritten.is_null() {
            // SAFETY: checked for null.
            unsafe { *numBytesWritten = n as int32 };
        }
        kResultOk
    }
    unsafe fn seek(&self, _pos: int64, _mode: int32, _result: *mut int64) -> tresult {
        kNotImplemented
    }
    unsafe fn tell(&self, _pos: *mut int64) -> tresult {
        kNotImplemented
    }
}

struct Queue {
    id: u32,
    points: Vec<(i32, f64)>,
}

impl Class for Queue {
    type Interfaces = (IParamValueQueue,);
}

#[allow(non_snake_case)]
impl IParamValueQueueTrait for Queue {
    unsafe fn getParameterId(&self) -> ParamID {
        self.id
    }
    unsafe fn getPointCount(&self) -> int32 {
        self.points.len() as int32
    }
    unsafe fn getPoint(&self, index: int32, sampleOffset: *mut int32, value: *mut ParamValue) -> tresult {
        match self.points.get(index as usize) {
            Some((o, v)) => {
                // SAFETY: the plugin passes valid out-pointers.
                unsafe {
                    *sampleOffset = *o;
                    *value = *v;
                }
                kResultOk
            }
            None => kResultFalse,
        }
    }
    unsafe fn addPoint(&self, _sampleOffset: int32, _value: ParamValue, _index: *mut int32) -> tresult {
        kNotImplemented
    }
}

struct Changes {
    queues: Vec<ComPtr<IParamValueQueue>>,
}

impl Class for Changes {
    type Interfaces = (IParameterChanges,);
}

#[allow(non_snake_case)]
impl IParameterChangesTrait for Changes {
    unsafe fn getParameterCount(&self) -> int32 {
        self.queues.len() as int32
    }
    unsafe fn getParameterData(&self, index: int32) -> *mut IParamValueQueue {
        self.queues.get(index as usize).map(|q| q.as_ptr()).unwrap_or(std::ptr::null_mut())
    }
    unsafe fn addParameterData(&self, _id: *const ParamID, _index: *mut int32) -> *mut IParamValueQueue {
        std::ptr::null_mut()
    }
}

struct Events {
    events: Vec<VstEvent>,
}

impl Class for Events {
    type Interfaces = (IEventList,);
}

#[allow(non_snake_case)]
impl IEventListTrait for Events {
    unsafe fn getEventCount(&self) -> int32 {
        self.events.len() as int32
    }
    unsafe fn getEvent(&self, index: int32, e: *mut VstEvent) -> tresult {
        match self.events.get(index as usize) {
            Some(event) => {
                // SAFETY: the plugin passes a valid out-pointer.
                unsafe { *e = *event };
                kResultOk
            }
            None => kResultFalse,
        }
    }
    unsafe fn addEvent(&self, _e: *mut VstEvent) -> tresult {
        kNotImplemented
    }
}

fn text(buf: &[std::ffi::c_char]) -> String {
    buf.iter().take_while(|c| **c != 0).map(|c| *c as u8 as char).collect()
}

/// # Safety
/// `component` and `processor` must be the two interfaces of one initialized VST3 processor.
unsafe fn vst3_run(
    component: &ComPtr<IComponent>,
    processor: &ComPtr<IAudioProcessor>,
    timeline: &mut Timeline,
    frames: usize,
) -> Res<Stereo> {
    // SAFETY: documented call order with valid pointers to live locals.
    unsafe {
        let mut o = SpeakerArr::kStereo;
        let r = processor.setBusArrangements(std::ptr::null_mut(), 0, &mut o, 1);
        if r != kResultTrue && r != kResultOk {
            return Err("the arrangement \"no input, stereo output\" was refused".into());
        }
        let mut setup = ProcessSetup {
            processMode: ProcessModes_::kRealtime as i32,
            symbolicSampleSize: SymbolicSampleSizes_::kSample32 as i32,
            maxSamplesPerBlock: BLOCK as i32,
            sampleRate: FS,
        };
        if processor.setupProcessing(&mut setup) != kResultOk
            || component.setActive(1) != kResultOk
            || processor.setProcessing(1) != kResultOk
        {
            return Err("activation failed".into());
        }
        let mut out = Stereo::silence(frames);
        let events = timeline.events().to_vec();
        let mut next = 0;
        for pos in (0..frames).step_by(BLOCK) {
            let len = BLOCK.min(frames - pos);
            let mut list = Vec::new();
            let mut points: Vec<(u32, i32, f64)> = Vec::new();
            while next < events.len() && (events[next].0 as usize) < pos + len {
                let at = (events[next].0 as usize - pos) as i32;
                match events[next].1 {
                    EventKind::NoteOn { channel, key, note_id, velocity } => list.push(VstEvent {
                        busIndex: 0,
                        sampleOffset: at,
                        ppqPosition: 0.0,
                        flags: 0,
                        r#type: Event_::EventTypes_::kNoteOnEvent as u16,
                        __field0: Event__type0 {
                            noteOn: vst3::Steinberg::Vst::NoteOnEvent {
                                channel: channel as i16,
                                pitch: key as i16,
                                tuning: 0.0,
                                velocity,
                                length: 0,
                                noteId: note_id,
                            },
                        },
                    }),
                    EventKind::NoteOff { addr } => list.push(VstEvent {
                        busIndex: 0,
                        sampleOffset: at,
                        ppqPosition: 0.0,
                        flags: 0,
                        r#type: Event_::EventTypes_::kNoteOffEvent as u16,
                        __field0: Event__type0 {
                            noteOff: vst3::Steinberg::Vst::NoteOffEvent {
                                channel: addr.channel,
                                pitch: addr.key,
                                velocity: 0.0,
                                noteId: addr.note_id,
                                tuning: 0.0,
                            },
                        },
                    }),
                    EventKind::Param { id, plain } => points.push((id.id(), at, id.desc().to_normalized(plain))),
                    EventKind::Sustain { channel, down } => {
                        points.push((midi_param_id(channel, MidiKind::Sustain), at, if down { 1.0 } else { 0.0 }))
                    }
                    EventKind::PitchBend { channel, value } => {
                        points.push((midi_param_id(channel, MidiKind::PitchBend), at, (value as f64 + 1.0) / 2.0))
                    }
                    _ => {}
                }
                next += 1;
            }
            let mut ids: Vec<u32> = Vec::new();
            for p in points.iter() {
                if !ids.contains(&p.0) {
                    ids.push(p.0);
                }
            }
            let queues = ids
                .iter()
                .filter_map(|id| {
                    let pts = points.iter().filter(|p| p.0 == *id).map(|p| (p.1, p.2)).collect();
                    ComWrapper::new(Queue { id: *id, points: pts }).to_com_ptr::<IParamValueQueue>()
                })
                .collect();
            let changes = ComWrapper::new(Changes { queues }).to_com_ptr::<IParameterChanges>().ok_or("host object")?;
            let list = ComWrapper::new(Events { events: list }).to_com_ptr::<IEventList>().ok_or("host object")?;
            let mut out_ptrs = [out.l[pos..].as_mut_ptr(), out.r[pos..].as_mut_ptr()];
            let mut ob = AudioBusBuffers {
                numChannels: 2,
                silenceFlags: 0,
                __field0: AudioBusBuffers__type0 { channelBuffers32: out_ptrs.as_mut_ptr() },
            };
            let mut data = ProcessData {
                processMode: ProcessModes_::kRealtime as i32,
                symbolicSampleSize: SymbolicSampleSizes_::kSample32 as i32,
                numSamples: len as i32,
                numInputs: 0,
                numOutputs: 1,
                inputs: std::ptr::null_mut(),
                outputs: &mut ob,
                inputParameterChanges: changes.as_ptr(),
                outputParameterChanges: std::ptr::null_mut(),
                inputEvents: list.as_ptr(),
                outputEvents: std::ptr::null_mut(),
                processContext: std::ptr::null_mut(),
            };
            if processor.process(&mut data) != kResultOk {
                return Err("process failed".into());
            }
        }
        processor.setProcessing(0);
        component.setActive(0);
        Ok(out)
    }
}

fn smoke_vst3(path: &Path, version: &str) -> Res<()> {
    let binary = vst3_binary(path)?;
    println!("VST3  {}", binary.display());
    // SAFETY: loads the plugin binary the user asked to verify and calls its
    // documented entry points with their documented signatures; every COM
    // call below passes valid pointers to live locals.
    unsafe {
        let lib = libloading::Library::new(&binary)?;
        #[cfg(not(windows))]
        {
            let entry: libloading::Symbol<unsafe extern "system" fn(*mut c_void) -> bool> = lib.get(b"ModuleEntry\0")?;
            let _exit: libloading::Symbol<unsafe extern "system" fn() -> bool> = lib.get(b"ModuleExit\0")?;
            if !entry(std::ptr::null_mut()) {
                return Err("ModuleEntry returned false".into());
            }
            println!("  ok  ModuleEntry / ModuleExit exported");
        }
        #[cfg(windows)]
        {
            let entry: libloading::Symbol<unsafe extern "system" fn() -> bool> = lib.get(b"InitDll\0")?;
            let _exit: libloading::Symbol<unsafe extern "system" fn() -> bool> = lib.get(b"ExitDll\0")?;
            if !entry() {
                return Err("InitDll returned false".into());
            }
            println!("  ok  InitDll / ExitDll exported");
        }
        let get: libloading::Symbol<unsafe extern "system" fn() -> *mut IPluginFactory> = lib.get(b"GetPluginFactory\0")?;
        let factory = ComPtr::from_raw(get()).ok_or("GetPluginFactory returned null")?;
        if factory.countClasses() != 2 {
            return Err("expected two classes".into());
        }
        let mut info: PClassInfo = std::mem::zeroed();
        factory.getClassInfo(0, &mut info);
        if info.cid != mandelbrot_vst3::PROCESSOR_CID {
            return Err("processor class ID differs from the recorded constant".into());
        }
        factory.getClassInfo(1, &mut info);
        if info.cid != mandelbrot_vst3::CONTROLLER_CID {
            return Err("controller class ID differs from the recorded constant".into());
        }
        let factory2 = factory.cast::<IPluginFactory2>().ok_or("no IPluginFactory2")?;
        for index in 0..2 {
            let mut info2: PClassInfo2 = std::mem::zeroed();
            if factory2.getClassInfo2(index, &mut info2) != kResultOk {
                return Err("getClassInfo2 failed".into());
            }
            if text(&info2.version) != version {
                return Err(format!("class {index} reports version {:?}, expected {version}", text(&info2.version)).into());
            }
            if index == 0 && (!text(&info2.subCategories).contains("Instrument") || text(&info2.subCategories).contains("Fx")) {
                return Err(format!("not an instrument: sub-categories {:?}", text(&info2.subCategories)).into());
            }
        }
        println!("  ok  GetPluginFactory: 2 classes with the recorded class IDs, version {version}, sub-categories Instrument|Synth");
        drop(factory2);

        let mut obj: *mut c_void = std::ptr::null_mut();
        let iid = std::ptr::from_ref(&IComponent::IID).cast();
        if factory.createInstance(mandelbrot_vst3::PROCESSOR_CID.as_ptr(), iid, &mut obj) != kResultOk {
            return Err("createInstance(processor) failed".into());
        }
        let component = ComPtr::from_raw(obj as *mut IComponent).ok_or("null component")?;
        let processor = component.cast::<IAudioProcessor>().ok_or("no IAudioProcessor")?;
        let mut obj: *mut c_void = std::ptr::null_mut();
        let iid = std::ptr::from_ref(&IEditController::IID).cast();
        if factory.createInstance(mandelbrot_vst3::CONTROLLER_CID.as_ptr(), iid, &mut obj) != kResultOk {
            return Err("createInstance(controller) failed".into());
        }
        let controller = ComPtr::from_raw(obj as *mut IEditController).ok_or("null controller")?;
        component.initialize(std::ptr::null_mut());
        controller.initialize(std::ptr::null_mut());
        let (audio, event) = (MediaTypes_::kAudio as i32, MediaTypes_::kEvent as i32);
        let (input, output) = (BusDirections_::kInput as i32, BusDirections_::kOutput as i32);
        let buses = (
            component.getBusCount(audio, input),
            component.getBusCount(audio, output),
            component.getBusCount(event, input),
            component.getBusCount(event, output),
        );
        if buses != (0, 1, 1, 0) {
            return Err(format!("wrong buses (audio in, audio out, event in, event out) = {buses:?}, expected (0, 1, 1, 0)").into());
        }
        if controller.getParameterCount() as u32 != PARAM_COUNT as u32 + MIDI_PARAM_COUNT {
            return Err("unexpected parameter count".into());
        }
        if controller.cast::<IMidiMapping>().is_none() {
            return Err("the controller has no IMidiMapping".into());
        }
        println!("  ok  no audio input, one event input, one stereo output, {PARAM_COUNT} parameters + {MIDI_PARAM_COUNT} hidden MIDI controllers, IMidiMapping");

        let set = |values: &ParamValues| -> Res<()> {
            let bytes = PluginState::new(*values).to_bytes();
            let stream = ComWrapper::new(MemStream { data: std::cell::RefCell::new(bytes), pos: std::cell::Cell::new(0) });
            let ptr = stream.to_com_ptr::<IBStream>().ok_or("host stream")?;
            if component.setState(ptr.as_ptr()) != kResultOk {
                return Err("setState failed".into());
            }
            Ok(())
        };
        let get = || -> Res<Vec<u8>> {
            let stream = ComWrapper::new(MemStream { data: std::cell::RefCell::new(Vec::new()), pos: std::cell::Cell::new(0) });
            let ptr = stream.to_com_ptr::<IBStream>().ok_or("host stream")?;
            if component.getState(ptr.as_ptr()) != kResultOk {
                return Err("getState failed".into());
            }
            let bytes = stream.data.borrow().clone();
            Ok(bytes)
        };
        set(&start_patch())?;
        let mut timeline = performance();
        let out = vst3_run(&component, &processor, &mut timeline, FRAMES)?;
        compare("notes, automation, mapped pedal and bend, release", &out, &start_patch(), &mut timeline)?;
        expect_state("after the performance", &get()?, &start_patch().with(P::Ratio, wire(P::Ratio, 2.6)))?;
        {
            let stream = ComWrapper::new(MemStream {
                data: std::cell::RefCell::new(b"{\"format\":\"mandelbrot-state\"".to_vec()),
                pos: std::cell::Cell::new(0),
            });
            let ptr = stream.to_com_ptr::<IBStream>().ok_or("host stream")?;
            if component.setState(ptr.as_ptr()) == kResultOk {
                return Err("a truncated state document was accepted".into());
            }
        }
        expect_state("after a rejected load", &get()?, &start_patch().with(P::Ratio, wire(P::Ratio, 2.6)))?;
        set(&second_patch())?;
        let mut second = second_performance();
        let out = vst3_run(&component, &processor, &mut second, FRAMES / 2)?;
        compare("a note after reloading another state", &out, &second_patch(), &mut second)?;
        controller.terminate();
        component.terminate();
        drop(controller);
        drop(processor);
        drop(component);
        drop(factory);
        drop(lib);
    }
    Ok(())
}

pub fn smoke(args: &Args) -> Res<()> {
    let package = args.get("--package").map(PathBuf::from);
    let clap = args.get("--clap").map(PathBuf::from).or_else(|| package.as_ref().map(|p| p.join(CLAP_NAME)));
    let vst3 = args.get("--vst3").map(PathBuf::from).or_else(|| package.as_ref().map(|p| p.join(VST3_NAME)));
    if clap.is_none() && vst3.is_none() {
        return Err("give --package <dir>, or --clap <file> and/or --vst3 <bundle or file>".into());
    }
    // The version the binaries must report: the release version when given,
    // otherwise the version of this workspace.
    let version = args.get("--expect-version").unwrap_or(mb_core::VERSION);
    if let Some(dir) = &package {
        package::verify(dir, &package::platform(None)?)?;
        let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        let expected = package::package_name(version, package::platform(None)?.os);
        if name != expected {
            return Err(format!("the package directory is called `{name}`, expected `{expected}`").into());
        }
        println!("PACKAGE {}\n  ok  exactly the payload, every checksum matches, named for version {version}", dir.display());
    }
    if let Some(p) = clap {
        smoke_clap(&p, version)?;
    }
    if let Some(p) = vst3 {
        smoke_vst3(&p, version)?;
    }
    println!("ABI smoke test passed");
    Ok(())
}
