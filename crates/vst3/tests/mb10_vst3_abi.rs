//! MB-10 (and the ABI side of MB-04 … MB-07): the built module is loaded
//! with `dlopen`, its factory is obtained from the exported
//! `GetPluginFactory`, and the processor and controller are driven through
//! their COM interfaces by a small host written in this file.
#![allow(clippy::unnecessary_cast)] // binding integer types differ per platform
#![allow(non_snake_case)]

use mandelbrot_vst3::{
    midi_param, midi_param_id, MidiKind, CONTROLLER_CID, MIDI_PARAM_BASE, MIDI_PARAM_COUNT, PROCESSOR_CID, SUBCATEGORIES,
};
use mb_core::analysis::{render, Rng, Stereo, Timeline};
use mb_core::midi::{EventKind, NoteAddr};
use mb_core::params::{ParamId as P, ParamValues, DESCRIPTORS, PARAM_COUNT};
use mb_core::presets::FACTORY;
use mb_core::state::PluginState;
use std::cell::{Cell, RefCell};
use std::ffi::{c_char, c_void, CStr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{Class, ComPtr, ComWrapper, Interface};

#[path = "../../../test-support/alloc_guard.rs"]
mod alloc_guard;

#[global_allocator]
static ALLOC: alloc_guard::Counting = alloc_guard::Counting;

const FS: f64 = 48_000.0;

// ---- Host-side objects ------------------------------------------------------

/// In-memory `IBStream`.
struct MemStream {
    data: RefCell<Vec<u8>>,
    pos: Cell<usize>,
}

impl Class for MemStream {
    type Interfaces = (IBStream,);
}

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
        let src = unsafe { std::slice::from_raw_parts(buffer as *const u8, n) };
        self.data.borrow_mut().extend_from_slice(src);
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

fn stream(bytes: &[u8]) -> (ComWrapper<MemStream>, ComPtr<IBStream>) {
    let w = ComWrapper::new(MemStream { data: RefCell::new(bytes.to_vec()), pos: Cell::new(0) });
    let p = w.to_com_ptr::<IBStream>().unwrap();
    (w, p)
}

struct Queue {
    id: u32,
    points: Vec<(i32, f64)>,
}

impl Class for Queue {
    type Interfaces = (IParamValueQueue,);
}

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

impl IParameterChangesTrait for Changes {
    unsafe fn getParameterCount(&self) -> int32 {
        self.queues.len() as int32
    }
    unsafe fn getParameterData(&self, index: int32) -> *mut IParamValueQueue {
        self.queues.get(index as usize).map(|q| q.as_ptr()).unwrap_or(std::ptr::null_mut())
    }
    unsafe fn addParameterData(&self, _id: *const ParamID, _index: *mut int32) -> *mut IParamValueQueue {
        // Like rawDAWg: output parameter changes are not accepted.
        std::ptr::null_mut()
    }
}

/// The host's event list for one block.
struct Events {
    events: Vec<Event>,
}

impl Class for Events {
    type Interfaces = (IEventList,);
}

impl IEventListTrait for Events {
    unsafe fn getEventCount(&self) -> int32 {
        self.events.len() as int32
    }
    unsafe fn getEvent(&self, index: int32, e: *mut Event) -> tresult {
        match self.events.get(index as usize) {
            Some(event) => {
                // SAFETY: the plugin passes a valid out-pointer.
                unsafe { *e = *event };
                kResultOk
            }
            None => kResultFalse,
        }
    }
    unsafe fn addEvent(&self, _e: *mut Event) -> tresult {
        kNotImplemented
    }
}

fn note_on_event(offset: i32, channel: i16, pitch: i16, note_id: i32, velocity: f32) -> Event {
    Event {
        busIndex: 0,
        sampleOffset: offset,
        ppqPosition: 0.0,
        flags: 0,
        r#type: Event_::EventTypes_::kNoteOnEvent as u16,
        __field0: Event__type0 { noteOn: NoteOnEvent { channel, pitch, tuning: 0.0, velocity, length: 0, noteId: note_id } },
    }
}

fn note_off_event(offset: i32, channel: i16, pitch: i16, note_id: i32) -> Event {
    Event {
        busIndex: 0,
        sampleOffset: offset,
        ppqPosition: 0.0,
        flags: 0,
        r#type: Event_::EventTypes_::kNoteOffEvent as u16,
        __field0: Event__type0 { noteOff: NoteOffEvent { channel, pitch, velocity: 0.0, noteId: note_id, tuning: 0.0 } },
    }
}

// ---- Loading ------------------------------------------------------------------

fn library_path() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let name = if cfg!(windows) { "mandelbrot_vst3.dll" } else { "libmandelbrot_vst3.so" };
    let path = exe.parent().unwrap().join(name);
    assert!(path.is_file(), "plugin module not found at {}", path.display());
    path
}

struct Module {
    factory: ComPtr<IPluginFactory>,
    _lib: Option<libloading::Library>,
}

/// The same module, linked into this test executable instead of loaded
/// from the shared library.
///
/// A dynamically loaded Rust library carries its own allocator: what it
/// allocates never passes through this executable's counting allocator, so
/// a "no allocation" check through `dlopen` would observe nothing. The
/// adapter's code is therefore also linked statically (the crate is built
/// as a library too) and driven through the same `GetPluginFactory` and
/// the same COM interfaces; then every allocation and every free inside
/// `IAudioProcessor::process` is counted.
fn static_module() -> Module {
    // SAFETY: the crate's own factory function; it returns an owned reference.
    let factory = unsafe { ComPtr::from_raw(mandelbrot_vst3::GetPluginFactory()) }.expect("in-process factory");
    Module { factory, _lib: None }
}

fn load_module() -> Module {
    // SAFETY: loads this repository's own freshly built VST3 module and
    // calls its documented entry points with the documented signatures.
    unsafe {
        let lib = libloading::Library::new(library_path()).expect("module must load");
        #[cfg(target_os = "linux")]
        {
            let entry: libloading::Symbol<unsafe extern "system" fn(*mut c_void) -> bool> =
                lib.get(b"ModuleEntry\0").expect("ModuleEntry export");
            // rawDAWg passes NULL here; the module must not depend on the handle.
            assert!(entry(std::ptr::null_mut()));
            let _exit: libloading::Symbol<unsafe extern "system" fn() -> bool> = lib.get(b"ModuleExit\0").expect("ModuleExit export");
        }
        #[cfg(target_os = "windows")]
        {
            let entry: libloading::Symbol<unsafe extern "system" fn() -> bool> = lib.get(b"InitDll\0").expect("InitDll export");
            assert!(entry());
            let _exit: libloading::Symbol<unsafe extern "system" fn() -> bool> = lib.get(b"ExitDll\0").expect("ExitDll export");
        }
        let get: libloading::Symbol<unsafe extern "system" fn() -> *mut IPluginFactory> =
            lib.get(b"GetPluginFactory\0").expect("GetPluginFactory export");
        let factory = ComPtr::from_raw(get()).expect("factory");
        Module { factory, _lib: Some(lib) }
    }
}

fn iid<I: Interface>() -> FIDString {
    std::ptr::from_ref(&I::IID).cast()
}

fn create<I: Interface>(factory: &ComPtr<IPluginFactory>, cid: &TUID) -> Option<ComPtr<I>> {
    let mut obj: *mut c_void = std::ptr::null_mut();
    // SAFETY: valid class and interface IDs and a valid out-pointer.
    let r = unsafe { factory.createInstance(cid.as_ptr(), iid::<I>(), &mut obj) };
    if r != kResultOk {
        return None;
    }
    // SAFETY: on success `obj` is an owned reference to the requested interface.
    unsafe { ComPtr::from_raw(obj as *mut I) }
}

fn cstr(buf: &[c_char]) -> String {
    // SAFETY: the plugin NUL-terminates every fixed string it fills.
    unsafe { CStr::from_ptr(buf.as_ptr()) }.to_str().unwrap().to_owned()
}

fn wstr(buf: &[TChar]) -> String {
    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16(&buf[..end]).unwrap()
}

struct Plugin {
    component: ComPtr<IComponent>,
    processor: ComPtr<IAudioProcessor>,
    controller: ComPtr<IEditController>,
}

fn instantiate(module: &Module) -> Plugin {
    let component = create::<IComponent>(&module.factory, &PROCESSOR_CID).expect("processor instance");
    let processor = component.cast::<IAudioProcessor>().expect("IAudioProcessor");
    // The host asks the component which controller class to create.
    let mut cid: TUID = [0; 16];
    // SAFETY: valid out-pointer.
    assert_eq!(unsafe { component.getControllerClassId(&mut cid) }, kResultOk);
    assert_eq!(cid, CONTROLLER_CID);
    let controller = create::<IEditController>(&module.factory, &cid).expect("controller instance");
    // SAFETY: plain lifecycle calls with a null host context.
    unsafe {
        assert_eq!(component.initialize(std::ptr::null_mut()), kResultOk);
        assert_eq!(controller.initialize(std::ptr::null_mut()), kResultOk);
    }
    Plugin { component, processor, controller }
}

/// The activation sequence rawDAWg uses for an instrument: no input
/// arrangement (a dangling, non-null pointer and a count of zero), one
/// stereo output, 32-bit samples, real-time mode.
fn activate(p: &Plugin, rate: f64, max_block: i32) -> tresult {
    // SAFETY: valid pointers to locals; documented call order.
    unsafe {
        let mut o = SpeakerArr::kStereo;
        let dangling = std::ptr::NonNull::<SpeakerArrangement>::dangling().as_ptr();
        let r = p.processor.setBusArrangements(dangling, 0, &mut o, 1);
        if r != kResultTrue && r != kResultOk {
            return kResultFalse;
        }
        if p.processor.canProcessSampleSize(SymbolicSampleSizes_::kSample32 as i32) != kResultOk {
            return kResultFalse;
        }
        let mut setup = ProcessSetup {
            processMode: ProcessModes_::kRealtime as i32,
            symbolicSampleSize: SymbolicSampleSizes_::kSample32 as i32,
            maxSamplesPerBlock: max_block,
            sampleRate: rate,
        };
        let r = p.processor.setupProcessing(&mut setup);
        if r != kResultOk {
            return r;
        }
        assert_eq!(p.component.activateBus(MediaTypes_::kAudio as i32, BusDirections_::kOutput as i32, 0, 1), kResultOk);
        assert_eq!(p.component.activateBus(MediaTypes_::kEvent as i32, BusDirections_::kInput as i32, 0, 1), kResultOk);
        let r = p.component.setActive(1);
        if r != kResultOk {
            return r;
        }
        // rawDAWg requires exactly kResultOk here.
        assert_eq!(p.processor.setProcessing(1), kResultOk);
        kResultOk
    }
}

fn deactivate(p: &Plugin) {
    // SAFETY: plain lifecycle calls.
    unsafe {
        p.processor.setProcessing(0);
        assert_eq!(p.component.setActive(0), kResultOk);
    }
}

/// One block's input in host form.
#[derive(Default)]
struct BlockInput {
    /// `(parameter ID, sample offset, normalized value)`, grouped into queues by ID in first-seen order.
    points: Vec<(u32, i32, f64)>,
    events: Vec<Event>,
}

/// Calls `IAudioProcessor::process` once and returns the result and the
/// output bus's silence flags.
fn process_block(proc_: &ComPtr<IAudioProcessor>, input: &BlockInput, ol: &mut [f32], or: &mut [f32]) -> (tresult, u64) {
    let n = ol.len();
    let mut order: Vec<u32> = Vec::new();
    for (id, _, _) in input.points.iter() {
        if !order.contains(id) {
            order.push(*id);
        }
    }
    let queues: Vec<ComPtr<IParamValueQueue>> = order
        .iter()
        .map(|id| {
            let points = input.points.iter().filter(|p| p.0 == *id).map(|p| (p.1, p.2)).collect();
            ComWrapper::new(Queue { id: *id, points }).to_com_ptr::<IParamValueQueue>().unwrap()
        })
        .collect();
    let changes = ComWrapper::new(Changes { queues }).to_com_ptr::<IParameterChanges>().unwrap();
    let events = ComWrapper::new(Events { events: input.events.clone() }).to_com_ptr::<IEventList>().unwrap();
    let mut out_ptrs = [ol.as_mut_ptr(), or.as_mut_ptr()];
    let mut output =
        AudioBusBuffers { numChannels: 2, silenceFlags: 0, __field0: AudioBusBuffers__type0 { channelBuffers32: out_ptrs.as_mut_ptr() } };
    let mut data = ProcessData {
        processMode: ProcessModes_::kRealtime as i32,
        symbolicSampleSize: SymbolicSampleSizes_::kSample32 as i32,
        numSamples: n as i32,
        numInputs: 0,
        numOutputs: 1,
        inputs: std::ptr::null_mut(),
        outputs: &mut output,
        inputParameterChanges: changes.as_ptr(),
        outputParameterChanges: std::ptr::null_mut(),
        inputEvents: events.as_ptr(),
        outputEvents: std::ptr::null_mut(),
        processContext: std::ptr::null_mut(),
    };
    // SAFETY: every pointer in `data` refers to a live local for the duration of the call.
    let r = unsafe { proc_.process(&mut data) };
    (r, output.silenceFlags)
}

/// Puts one canonical event into the block input the way a VST3 host
/// delivers it: notes on the event bus, automation as normalized parameter
/// points, controllers as points of the mapped hidden parameters.
fn push_event(input: &mut BlockInput, offset: i32, kind: &EventKind) {
    match *kind {
        EventKind::NoteOn { channel, key, note_id, velocity } => {
            input.events.push(note_on_event(offset, channel as i16, key as i16, note_id, velocity))
        }
        EventKind::NoteOff { addr } => input.events.push(note_off_event(offset, addr.channel, addr.key, addr.note_id)),
        EventKind::Param { id, plain } => input.points.push((id.id(), offset, id.desc().to_normalized(plain))),
        EventKind::PitchBend { channel, value } => {
            input.points.push((midi_param_id(channel, MidiKind::PitchBend), offset, (value as f64 + 1.0) / 2.0))
        }
        EventKind::Sustain { channel, down } => {
            input.points.push((midi_param_id(channel, MidiKind::Sustain), offset, if down { 1.0 } else { 0.0 }))
        }
        EventKind::AllNotesOff { channel } => input.points.push((midi_param_id(channel, MidiKind::AllNotesOff), offset, 0.0)),
        EventKind::AllSoundOff { channel } => input.points.push((midi_param_id(channel, MidiKind::AllSoundOff), offset, 0.0)),
        EventKind::ResetControllers { channel } => input.points.push((midi_param_id(channel, MidiKind::ResetControllers), offset, 0.0)),
        EventKind::NoteChoke { .. } => panic!("VST3 has no choke event"),
    }
}

/// Renders `frames` samples of `timeline` through an activated processor.
fn run(proc_: &ComPtr<IAudioProcessor>, timeline: &mut Timeline, frames: usize, blocks: &[usize]) -> (Stereo, Vec<u64>) {
    let mut out = Stereo::silence(frames);
    let mut flags = Vec::new();
    let events = timeline.events().to_vec();
    let (mut pos, mut b, mut next) = (0usize, 0usize, 0usize);
    while pos < frames {
        let len = blocks[b % blocks.len()].min(frames - pos);
        b += 1;
        let mut input = BlockInput::default();
        while next < events.len() && (events[next].0 as usize) < pos + len {
            push_event(&mut input, (events[next].0 as usize - pos) as i32, &events[next].1);
            next += 1;
        }
        let (r, silence) = process_block(proc_, &input, &mut out.l[pos..pos + len], &mut out.r[pos..pos + len]);
        assert_eq!(r, kResultOk);
        flags.push(silence);
        pos += len;
    }
    (out, flags)
}

/// VST3 automation is normalized: the plain value the plugin ends up with
/// is `to_plain(to_normalized(x))`, which can differ from `x` in the last
/// bit. The canonical timeline is written in the values the wire carries.
fn wire(id: P, plain: f64) -> f64 {
    id.desc().to_plain(id.desc().to_normalized(plain))
}

/// Canonical tie order of VST3 (ADR 0002): at one sample, patch parameters
/// first, then controllers, then notes. The timeline is rewritten in that
/// order so the engine reference applies ties the way the adapter defines.
fn canonical(timeline: &mut Timeline) -> Timeline {
    let events = timeline.events().to_vec();
    let class = |k: &EventKind| match k {
        EventKind::Param { .. } => 0,
        EventKind::NoteOn { .. } | EventKind::NoteOff { .. } | EventKind::NoteChoke { .. } => 2,
        _ => 1,
    };
    let mut sorted: Vec<(u64, EventKind)> = events
        .iter()
        .map(|(at, k)| match k {
            EventKind::Param { id, plain } => (*at, EventKind::Param { id: *id, plain: wire(*id, *plain) }),
            other => (*at, *other),
        })
        .collect();
    sorted.sort_by_key(|(at, k)| (*at, class(k)));
    let mut t = Timeline::new();
    for (at, k) in sorted {
        t.at(at, k);
    }
    t
}

fn quick() -> ParamValues {
    ParamValues::default().with(P::Release, 0.02)
}

fn set_component_state(p: &Plugin, values: &ParamValues) -> tresult {
    let (_w, s) = stream(&PluginState::new(*values).to_bytes());
    // SAFETY: valid stream for the call.
    unsafe { p.component.setState(s.as_ptr()) }
}

fn performance() -> Timeline {
    let mut t = Timeline::new();
    t.note_id(0, 9_000, 0, 57, 1, 1.0).note_id(700, 6_000, 0, 64, 2, 0.5).note_id(2_048, 12_000, 1, 76, 3, 0.75);
    t.note_id(4_000, 2_000, 0, 57, 4, 0.25);
    t.ramp(1_000, 5_000, 37, P::Ratio, 2.0, 2.7);
    t.ramp(3_000, 3_000, 1, P::Depth, 3.0, 4.5);
    t.param(8_191, P::Spread, 1.0);
    t.param(8_192, P::Dispersion, 0.9);
    t.at(5_000, EventKind::PitchBend { channel: 0, value: 1.0 });
    t.at(6_500, EventKind::Sustain { channel: 1, down: true });
    t.at(15_000, EventKind::Sustain { channel: 1, down: false });
    t.at(16_000, EventKind::NoteOn { channel: 2, key: 40, note_id: 9, velocity: 1.0 });
    t.at(17_000, EventKind::AllSoundOff { channel: 2 });
    t.at(18_000, EventKind::PitchBend { channel: 0, value: -0.5 });
    t
}

// ---- Tests ----------------------------------------------------------------

#[test]
fn factory_exports_two_classes_with_the_stable_instrument_identity() {
    let module = load_module();
    let f = &module.factory;
    // SAFETY: plain factory queries with valid out-pointers.
    unsafe {
        let mut info: PFactoryInfo = std::mem::zeroed();
        assert_eq!(f.getFactoryInfo(&mut info), kResultOk);
        assert_eq!(cstr(&info.vendor), "leo-aa88");
        assert_eq!(cstr(&info.url), "https://github.com/rawdawg-audio/mandelbrot");
        assert_eq!(f.countClasses(), 2);
        let mut c0: PClassInfo = std::mem::zeroed();
        let mut c1: PClassInfo = std::mem::zeroed();
        assert_eq!(f.getClassInfo(0, &mut c0), kResultOk);
        assert_eq!(f.getClassInfo(1, &mut c1), kResultOk);
        assert_eq!(c0.cid, PROCESSOR_CID);
        assert_eq!(c1.cid, CONTROLLER_CID);
        assert_eq!(cstr(&c0.category), "Audio Module Class");
        assert_eq!(cstr(&c1.category), "Component Controller Class");
        assert_eq!(cstr(&c0.name), "Mandelbrot");
        assert_ne!(f.getClassInfo(2, &mut c0), kResultOk);
        let f2 = f.cast::<IPluginFactory2>().expect("IPluginFactory2 (hosts read the sub-categories from it)");
        let mut i2: PClassInfo2 = std::mem::zeroed();
        assert_eq!(f2.getClassInfo2(0, &mut i2), kResultOk);
        assert_eq!(cstr(&i2.subCategories), "Instrument|Synth");
        assert_eq!(cstr(&i2.subCategories), SUBCATEGORIES);
        assert!(!cstr(&i2.subCategories).contains("Fx"), "an instrument, not an effect");
        assert_eq!(cstr(&i2.version), mb_core::VERSION);
        assert_eq!(cstr(&i2.vendor), "leo-aa88");
        assert_eq!(f2.getClassInfo2(1, &mut i2), kResultOk);
        assert_eq!(cstr(&i2.version), mb_core::VERSION);
    }
    // The canonical class IDs of ADR 0001, in this platform's byte order.
    let hex = |cid: &TUID| cid.iter().map(|b| format!("{:02X}", *b as u8)).collect::<String>();
    if cfg!(windows) {
        assert_eq!(hex(&PROCESSOR_CID), "1FD9687FEB9B724C92F650C3A016EF83");
        assert_eq!(hex(&CONTROLLER_CID), "40C6C527512BBD41B621C5CE6E5AABC0");
    } else {
        assert_eq!(hex(&PROCESSOR_CID), "7F68D91F9BEB4C7292F650C3A016EF83");
        assert_eq!(hex(&CONTROLLER_CID), "27C5C6402B5141BDB621C5CE6E5AABC0");
    }
    // Not Event Horizon's class IDs (00414361… / 637F70B6…).
    assert_ne!(PROCESSOR_CID, vst3::uid(0x00414361, 0x6AAF28E0, 0xB1A796E7, 0x250F1D1B));
    assert_ne!(CONTROLLER_CID, vst3::uid(0x637F70B6, 0x675F1420, 0x4F65D500, 0xEEF03D78));
    // An unknown class is refused.
    let unknown: TUID = [7; 16];
    assert!(create::<IComponent>(f, &unknown).is_none());
    // The processor does not pretend to be a controller and vice versa.
    assert!(create::<IEditController>(f, &PROCESSOR_CID).is_none());
    assert!(create::<IAudioProcessor>(f, &CONTROLLER_CID).is_none());
}

#[test]
fn buses_are_an_event_input_and_a_stereo_output_and_nothing_else() {
    let module = load_module();
    let p = instantiate(&module);
    let (audio, event) = (MediaTypes_::kAudio as i32, MediaTypes_::kEvent as i32);
    let (input, output) = (BusDirections_::kInput as i32, BusDirections_::kOutput as i32);
    // SAFETY: plain queries with valid out-pointers.
    unsafe {
        assert_eq!(p.component.getBusCount(audio, input), 0, "no audio input");
        assert_eq!(p.component.getBusCount(audio, output), 1);
        assert_eq!(p.component.getBusCount(event, input), 1);
        assert_eq!(p.component.getBusCount(event, output), 0, "no event output");
        let mut bus: BusInfo = std::mem::zeroed();
        assert_eq!(p.component.getBusInfo(audio, output, 0, &mut bus), kResultOk);
        assert_eq!((bus.channelCount, wstr(&bus.name).as_str()), (2, "Output"));
        assert_eq!(bus.busType, BusTypes_::kMain as i32);
        assert!(bus.flags & BusInfo_::BusFlags_::kDefaultActive as u32 != 0);
        assert_eq!(p.component.getBusInfo(event, input, 0, &mut bus), kResultOk);
        assert_eq!((bus.channelCount, wstr(&bus.name).as_str()), (16, "Notes"));
        assert_eq!(bus.mediaType, event);
        for (media, dir, index) in [(audio, input, 0), (audio, output, 1), (event, output, 0), (event, input, 1), (7, input, 0)] {
            assert_ne!(p.component.getBusInfo(media, dir, index, &mut bus), kResultOk, "bus {media}/{dir}/{index} must not exist");
            assert_ne!(p.component.activateBus(media, dir, index, 1), kResultOk);
        }

        // Arrangements: exactly "no inputs, one stereo output".
        let dangling = std::ptr::NonNull::<SpeakerArrangement>::dangling().as_ptr();
        let (mut stereo, mut mono) = (SpeakerArr::kStereo, SpeakerArr::kMono);
        assert_eq!(p.processor.setBusArrangements(dangling, 0, &mut stereo, 1), kResultTrue);
        assert_eq!(p.processor.setBusArrangements(std::ptr::null_mut(), 0, &mut stereo, 1), kResultTrue);
        assert_ne!(p.processor.setBusArrangements(dangling, 0, &mut mono, 1), kResultTrue, "mono output");
        let mut one_in = SpeakerArr::kStereo;
        assert_ne!(p.processor.setBusArrangements(&mut one_in, 1, &mut stereo, 1), kResultTrue, "an audio input");
        let mut two = [SpeakerArr::kStereo, SpeakerArr::kStereo];
        assert_ne!(p.processor.setBusArrangements(dangling, 0, two.as_mut_ptr(), 2), kResultTrue, "two outputs");
        assert_ne!(p.processor.setBusArrangements(dangling, 0, std::ptr::null_mut(), 0), kResultTrue, "no output");
        let mut arr: SpeakerArrangement = 0;
        assert_eq!(p.processor.getBusArrangement(output, 0, &mut arr), kResultOk);
        assert_eq!(arr, SpeakerArr::kStereo);
        assert_ne!(p.processor.getBusArrangement(input, 0, &mut arr), kResultOk);

        // 32-bit samples only, at every stage.
        assert_eq!(p.processor.canProcessSampleSize(SymbolicSampleSizes_::kSample32 as i32), kResultTrue);
        assert_ne!(p.processor.canProcessSampleSize(SymbolicSampleSizes_::kSample64 as i32), kResultTrue);
        let mut setup64 = ProcessSetup {
            processMode: 0,
            symbolicSampleSize: SymbolicSampleSizes_::kSample64 as i32,
            maxSamplesPerBlock: 512,
            sampleRate: FS,
        };
        assert_ne!(p.processor.setupProcessing(&mut setup64), kResultOk);
        assert_eq!(p.processor.getLatencySamples(), 0);
        let req = p.processor.cast::<IProcessContextRequirements>().expect("IProcessContextRequirements");
        assert_eq!(req.getProcessContextRequirements(), 0, "no transport dependency");
    }
}

#[test]
fn parameters_are_the_schema_plus_hidden_midi_controllers() {
    let module = load_module();
    let p = instantiate(&module);
    let c = &p.controller;
    // SAFETY: plain controller queries with valid out-pointers.
    unsafe {
        assert_eq!(c.getParameterCount() as usize, PARAM_COUNT + MIDI_PARAM_COUNT as usize);
        for (i, d) in DESCRIPTORS.iter().enumerate() {
            let mut info: ParameterInfo = std::mem::zeroed();
            assert_eq!(c.getParameterInfo(i as i32, &mut info), kResultOk);
            assert_eq!(info.id, d.id.id(), "{}", d.key);
            assert_eq!(wstr(&info.title), d.label);
            // The value text carries the unit; a second one here would be shown twice.
            assert_eq!(wstr(&info.units), "", "{}", d.key);
            assert_eq!(info.stepCount, 0);
            assert_eq!(info.flags, ParameterInfo_::ParameterFlags_::kCanAutomate as i32, "{}: automatable, visible, writable", d.key);
            assert!((info.defaultNormalizedValue - d.default_normalized()).abs() < 1e-15);
            // The controller's mapping is the schema's.
            assert_eq!(c.getParamNormalized(info.id), d.default_normalized());
            for n in [0.0, 0.25, 0.5, 1.0] {
                assert_eq!(c.normalizedParamToPlain(info.id, n), d.to_plain(n), "{}", d.key);
                assert!((c.plainParamToNormalized(info.id, d.to_plain(n)) - n).abs() < 1e-12);
                let mut text: String128 = [0; 128];
                assert_eq!(c.getParamStringByValue(info.id, n, &mut text), kResultOk);
                assert_eq!(wstr(&text), d.format_normalized(n), "{}", d.key);
                let mut back = -1.0;
                assert_eq!(c.getParamValueByString(info.id, text.as_mut_ptr(), &mut back), kResultOk);
                assert!((d.to_plain(back) - d.to_plain(n)).abs() <= (d.max - d.min) * 0.002 + 1e-9, "{} {} -> {back}", d.key, wstr(&text));
            }
            // Set from the host, read back.
            assert_eq!(c.setParamNormalized(info.id, 0.75), kResultOk);
            assert!((c.getParamNormalized(info.id) - 0.75).abs() < 1e-12);
            assert_ne!(c.setParamNormalized(info.id, f64::NAN), kResultOk);
            assert!((c.getParamNormalized(info.id) - 0.75).abs() < 1e-12, "a non-finite value changes nothing");
        }
        // The hidden controller parameters: not patch settings.
        for i in 0..MIDI_PARAM_COUNT {
            let mut info: ParameterInfo = std::mem::zeroed();
            assert_eq!(c.getParameterInfo((PARAM_COUNT as u32 + i) as i32, &mut info), kResultOk);
            assert_eq!(info.id, MIDI_PARAM_BASE + i);
            assert_eq!(info.flags, ParameterInfo_::ParameterFlags_::kIsHidden as i32, "hidden and not automatable");
            let (channel, kind) = midi_param(info.id).unwrap();
            assert_eq!(midi_param_id(channel, kind), info.id);
            assert!(wstr(&info.title).starts_with(&format!("MIDI Ch {} ", channel + 1)), "{}", wstr(&info.title));
            let rest = if kind == MidiKind::PitchBend { 0.5 } else { 0.0 };
            assert_eq!((info.defaultNormalizedValue, c.getParamNormalized(info.id)), (rest, rest));
        }
        let mut info: ParameterInfo = std::mem::zeroed();
        assert_ne!(c.getParameterInfo((PARAM_COUNT as u32 + MIDI_PARAM_COUNT) as i32, &mut info), kResultOk);
        assert_ne!(c.getParameterInfo(-1, &mut info), kResultOk);
        assert_eq!(c.getParamNormalized(5), 0.0);
        assert_ne!(c.setParamNormalized(5, 0.5), kResultOk);
        assert_ne!(c.setParamNormalized(MIDI_PARAM_BASE + MIDI_PARAM_COUNT, 0.5), kResultOk);
    }
    assert_eq!(midi_param(999), None);
    assert_eq!(midi_param(MIDI_PARAM_BASE + MIDI_PARAM_COUNT), None);
    assert_eq!(midi_param_id(15, MidiKind::AllNotesOff), 1079);
    // No overlap between the two ID ranges.
    assert!(DESCRIPTORS.iter().all(|d| midi_param(d.id.id()).is_none()));
}

#[test]
fn midi_mapping_assigns_bend_pedal_and_channel_modes_on_every_channel() {
    let module = load_module();
    let p = instantiate(&module);
    let mapping = p.controller.cast::<IMidiMapping>().expect("IMidiMapping");
    // SAFETY: plain queries with a valid out-pointer.
    unsafe {
        for channel in 0..16i16 {
            for (cc, kind) in [
                (ControllerNumbers_::kPitchBend, MidiKind::PitchBend),
                (ControllerNumbers_::kCtrlSustainOnOff, MidiKind::Sustain),
                (ControllerNumbers_::kCtrlAllSoundsOff, MidiKind::AllSoundOff),
                (ControllerNumbers_::kCtrlResetAllCtrlers, MidiKind::ResetControllers),
                (ControllerNumbers_::kCtrlAllNotesOff, MidiKind::AllNotesOff),
            ] {
                let mut id: ParamID = 0;
                assert_eq!(
                    mapping.getMidiControllerAssignment(0, channel, cc as i16, &mut id),
                    kResultTrue,
                    "channel {channel} controller {cc}"
                );
                assert_eq!(id, 1000 + channel as u32 * 5 + kind as u32);
                assert_eq!(midi_param(id), Some((channel as u8, kind)));
            }
            // Controllers the instrument does not implement are not assigned.
            for cc in [1i16, 7, 10, 11, 74, 128 /* aftertouch */, 130] {
                let mut id: ParamID = 4242;
                assert_ne!(mapping.getMidiControllerAssignment(0, channel, cc, &mut id), kResultTrue, "controller {cc}");
                assert_eq!(id, 4242);
            }
        }
        let mut id: ParamID = 0;
        assert_ne!(mapping.getMidiControllerAssignment(1, 0, 64, &mut id), kResultTrue, "there is one event bus");
        assert_ne!(mapping.getMidiControllerAssignment(0, 16, 64, &mut id), kResultTrue);
        assert_ne!(mapping.getMidiControllerAssignment(0, -1, 64, &mut id), kResultTrue);
        assert_ne!(mapping.getMidiControllerAssignment(0, 0, 64, std::ptr::null_mut()), kResultTrue);
    }
}

#[test]
fn notes_automation_and_mapped_controllers_match_the_engine_for_any_block_size() {
    let module = load_module();
    let frames = 24_000;
    let mut timeline = canonical(&mut performance());
    let (expected, log) = render(&quick(), FS, &mut timeline, frames, &[64]);
    assert!(expected.peak() > 0.03);
    assert_eq!(log.last.faults, 0);
    for blocks in [&[17usize][..], &[64], &[128], &[257], &[1024], &[8192], &[1, 5, 64, 3, 480, 2, 31, 1000]] {
        let p = instantiate(&module);
        assert_eq!(set_component_state(&p, &quick()), kResultOk);
        assert_eq!(activate(&p, FS, 8192), kResultOk);
        let (out, flags) = run(&p.processor, &mut timeline, frames, blocks);
        assert!(
            out.bit_equal(&expected),
            "blocks {blocks:?}: the VST3 module is not bit-identical to the engine (difference {:?})",
            out.difference(&expected)
        );
        assert!(flags.contains(&0), "sounding blocks are not flagged silent");
        deactivate(&p);
    }
    // Single-sample blocks.
    let p = instantiate(&module);
    assert_eq!(set_component_state(&p, &quick()), kResultOk);
    assert_eq!(activate(&p, FS, 64), kResultOk);
    let (expected, _) = render(&quick(), FS, &mut timeline, 6_000, &[64]);
    let (out, _) = run(&p.processor, &mut timeline, 6_000, &[1]);
    assert!(out.bit_equal(&expected));
    deactivate(&p);
}

#[test]
fn the_tie_order_between_queues_and_the_event_list_is_the_documented_one() {
    let module = load_module();
    // At one sample: a pedal, a note-off, a note-on and an attack change,
    // delivered by the host as (events, then queues in a scrambled order).
    // The plugin must apply: parameters, then controllers, then notes.
    let p = instantiate(&module);
    assert_eq!(set_component_state(&p, &quick()), kResultOk);
    assert_eq!(activate(&p, FS, 1024), kResultOk);
    let mut out = Stereo::silence(1024);
    let mut first = BlockInput::default();
    first.events.push(note_on_event(0, 0, 60, 1, 1.0));
    assert_eq!(process_block(&p.processor, &first, &mut out.l, &mut out.r).0, kResultOk);
    let mut tie = BlockInput::default();
    tie.events.push(note_off_event(500, 0, 60, 1)); // listed first, applied last: the pedal holds it
    tie.events.push(note_on_event(500, 0, 72, 2, 1.0)); // reads the attack set at this same sample
    tie.points.push((midi_param_id(0, MidiKind::Sustain), 500, 1.0));
    tie.points.push((P::Attack.id(), 500, P::Attack.desc().to_normalized(0.5)));
    let mut got = Stereo::silence(1024);
    assert_eq!(process_block(&p.processor, &tie, &mut got.l, &mut got.r).0, kResultOk);
    // The engine with the canonical order.
    let mut t = Timeline::new();
    t.at(0, EventKind::NoteOn { channel: 0, key: 60, note_id: 1, velocity: 1.0 });
    t.at(1524, EventKind::Param { id: P::Attack, plain: wire(P::Attack, 0.5) });
    t.at(1524, EventKind::Sustain { channel: 0, down: true });
    t.at(1524, EventKind::NoteOff { addr: NoteAddr { channel: 0, key: 60, note_id: 1 } });
    t.at(1524, EventKind::NoteOn { channel: 0, key: 72, note_id: 2, velocity: 1.0 });
    let (want, _) = render(&quick(), FS, &mut t, 2048, &[1024]);
    assert!(got.l[..] == want.l[1024..] && got.r[..] == want.r[1024..], "ties were applied in another order");
    // And it matters: the other orders give different audio.
    let mut wrong = Timeline::new();
    wrong.at(0, EventKind::NoteOn { channel: 0, key: 60, note_id: 1, velocity: 1.0 });
    wrong.at(1524, EventKind::NoteOff { addr: NoteAddr { channel: 0, key: 60, note_id: 1 } });
    wrong.at(1524, EventKind::NoteOn { channel: 0, key: 72, note_id: 2, velocity: 1.0 });
    wrong.at(1524, EventKind::Sustain { channel: 0, down: true });
    wrong.at(1524, EventKind::Param { id: P::Attack, plain: wire(P::Attack, 0.5) });
    let (other, _) = render(&quick(), FS, &mut wrong, 2048, &[1024]);
    assert!(other.l[1024..] != want.l[1024..], "the test's tie would not distinguish the orders");
    // Patch parameters before controllers: at one sample the release time
    // changes and the pedal comes up. The pedal-held note must release with
    // the *new* time (parameter first), although the host lists the
    // controller queue before the parameter queue.
    let p3 = instantiate(&module);
    assert_eq!(set_component_state(&p3, &quick()), kResultOk);
    assert_eq!(activate(&p3, FS, 1024), kResultOk);
    let mut setup = BlockInput::default();
    setup.events.push(note_on_event(0, 0, 60, 1, 1.0));
    setup.points.push((midi_param_id(0, MidiKind::Sustain), 10, 1.0));
    setup.events.push(note_off_event(20, 0, 60, 1)); // held by the pedal
    let mut scratch = Stereo::silence(1024);
    assert_eq!(process_block(&p3.processor, &setup, &mut scratch.l, &mut scratch.r).0, kResultOk);
    let mut tie = BlockInput::default();
    tie.points.push((midi_param_id(0, MidiKind::Sustain), 100, 0.0)); // listed first, applied second
    tie.points.push((P::Release.id(), 100, P::Release.desc().to_normalized(0.5)));
    let mut got = Stereo::silence(1024);
    assert_eq!(process_block(&p3.processor, &tie, &mut got.l, &mut got.r).0, kResultOk);
    let build = |param_first: bool| {
        let mut t = Timeline::new();
        t.at(0, EventKind::NoteOn { channel: 0, key: 60, note_id: 1, velocity: 1.0 });
        t.at(10, EventKind::Sustain { channel: 0, down: true });
        t.at(20, EventKind::NoteOff { addr: NoteAddr { channel: 0, key: 60, note_id: 1 } });
        let release = EventKind::Param { id: P::Release, plain: wire(P::Release, 0.5) };
        let pedal_up = EventKind::Sustain { channel: 0, down: false };
        if param_first {
            t.at(1124, release).at(1124, pedal_up);
        } else {
            t.at(1124, pedal_up).at(1124, release);
        }
        render(&quick(), FS, &mut t, 2048, &[1024]).0
    };
    let (param_first, controller_first) = (build(true), build(false));
    assert!(param_first.l[1024..] != controller_first.l[1024..], "the two orders must differ for this to be a test");
    assert!(
        got.l[..] == param_first.l[1024..] && got.r[..] == param_first.r[1024..],
        "parameters are applied before controllers at one sample"
    );
    deactivate(&p3);

    // Unsorted points inside the event list are put in time order too.
    let p2 = instantiate(&module);
    assert_eq!(set_component_state(&p2, &quick()), kResultOk);
    assert_eq!(activate(&p2, FS, 1024), kResultOk);
    let mut scrambled = BlockInput::default();
    scrambled.events.push(note_off_event(900, 0, 60, 1));
    scrambled.events.push(note_on_event(100, 0, 60, 1, 1.0));
    let mut a = Stereo::silence(1024);
    assert_eq!(process_block(&p2.processor, &scrambled, &mut a.l, &mut a.r).0, kResultOk);
    let mut t = Timeline::new();
    t.note_id(100, 800, 0, 60, 1, 1.0);
    let (b, _) = render(&quick(), FS, &mut t, 1024, &[1024]);
    assert!(a.bit_equal(&b), "an out-of-order event list must still be applied in time order");
    deactivate(&p);
    deactivate(&p2);
}

fn component_state(p: &Plugin) -> Vec<u8> {
    let (w, s) = stream(&[]);
    // SAFETY: valid stream for the call.
    assert_eq!(unsafe { p.component.getState(s.as_ptr()) }, kResultOk);
    let bytes = w.data.borrow().clone();
    bytes
}

fn controller_values(p: &Plugin) -> ParamValues {
    // SAFETY: plain queries.
    ParamValues(std::array::from_fn(|i| unsafe {
        let id = DESCRIPTORS[i].id.id();
        p.controller.normalizedParamToPlain(id, p.controller.getParamNormalized(id))
    }))
}

#[test]
fn state_is_the_core_document_in_both_streams_and_rejections_change_nothing() {
    let module = load_module();
    let p = instantiate(&module);
    assert_eq!(component_state(&p), PluginState::default().to_bytes(), "component state bytes are the core state document");
    // The same bytes a CLAP instance saves: one format for both plugin formats.
    for preset in FACTORY.iter() {
        let doc = PluginState::new(preset.values()).to_bytes();
        assert_eq!(set_component_state(&p, &preset.values()), kResultOk, "{}", preset.name);
        assert_eq!(component_state(&p), doc, "{}: component state does not round-trip bit for bit", preset.name);
        // Host hand-off: the component's state goes to the controller.
        let (_w, s) = stream(&doc);
        // SAFETY: valid stream for the call.
        assert_eq!(unsafe { p.controller.setComponentState(s.as_ptr()) }, kResultOk);
        let shown = controller_values(&p);
        for d in DESCRIPTORS.iter() {
            let (got, want) = (shown.get(d.id), preset.values().get(d.id));
            assert!(
                (got - want).abs() <= 1e-12 * want.abs().max(1.0),
                "{} {}: controller shows {got}, state has {want}",
                preset.name,
                d.key
            );
        }
        // The controller's own stream is the same document.
        let (w, s) = stream(&[]);
        // SAFETY: valid stream for the call.
        assert_eq!(unsafe { p.controller.getState(s.as_ptr()) }, kResultOk);
        assert_eq!(*w.data.borrow(), doc, "{}: controller state bytes", preset.name);
        let (_w, s) = stream(&doc);
        // SAFETY: valid stream for the call.
        assert_eq!(unsafe { p.controller.setState(s.as_ptr()) }, kResultOk);
    }
    // Rejections on every entry point: nothing changes.
    let good = component_state(&p);
    let shown = controller_values(&p);
    let text = String::from_utf8(good.clone()).unwrap();
    let mut oversized = good.clone();
    oversized.resize(64 * 1024 + 1, b' ');
    let bad: Vec<Vec<u8>> = vec![
        Vec::new(),
        b"not json".to_vec(),
        good[..good.len() - 9].to_vec(),
        oversized,
        text.replace("\"version\": 1", "\"version\": 3").into_bytes(),
        text.replace("mandelbrot-state", "event-horizon-state").into_bytes(),
        text.replace("\"spread\"", "\"width\"").into_bytes(),
        text.replacen("\"params\": {", "\"params\": {\n    \"extra\": 1,", 1).into_bytes(),
        text.replace("\"gain_db\": ", "\"gain_db\": 1").into_bytes(),
    ];
    for (i, doc) in bad.iter().enumerate() {
        for target in 0..3 {
            let (_w, s) = stream(doc);
            // SAFETY: valid stream for each call.
            let r = unsafe {
                match target {
                    0 => p.component.setState(s.as_ptr()),
                    1 => p.controller.setComponentState(s.as_ptr()),
                    _ => p.controller.setState(s.as_ptr()),
                }
            };
            assert_ne!(r, kResultOk, "bad document {i} accepted by entry point {target}");
        }
        assert_eq!(component_state(&p), good, "bad document {i} changed the component");
        assert_eq!(controller_values(&p), shown, "bad document {i} changed the controller");
    }
    // SAFETY: null streams are refused, not dereferenced.
    unsafe {
        assert_ne!(p.component.setState(std::ptr::null_mut()), kResultOk);
        assert_ne!(p.component.getState(std::ptr::null_mut()), kResultOk);
        assert_ne!(p.controller.setComponentState(std::ptr::null_mut()), kResultOk);
    }
}

#[test]
fn a_state_set_while_playing_replaces_the_patch_at_the_next_block() {
    let module = load_module();
    let p = instantiate(&module);
    assert_eq!(activate(&p, FS, 256), kResultOk);
    let mut t = Timeline::new();
    t.at(0, EventKind::NoteOn { channel: 0, key: 60, note_id: 7, velocity: 1.0 });
    let (playing, _) = run(&p.processor, &mut t, 4_096, &[256]);
    assert!(playing.peak() > 0.01);
    let restored = FACTORY[0].values().with(P::GainDb, 0.0);
    assert_eq!(set_component_state(&p, &restored), kResultOk);
    let mut none = Timeline::new();
    let (after, flags) = run(&p.processor, &mut none, 1_024, &[256]);
    assert!(after.l[..63].iter().any(|v| *v != 0.0), "a de-click tail, not a hard cut");
    assert!(after.l[64..].iter().all(|v| *v == 0.0), "then silence");
    assert_eq!(flags, vec![0, 0b11, 0b11, 0b11], "silence flags exactly for the blocks that are all zeros");
    let mut note = Timeline::new();
    note.at(0, EventKind::NoteOn { channel: 0, key: 69, note_id: 9, velocity: 1.0 });
    let (got, _) = run(&p.processor, &mut note, 2_048, &[256]);
    let (want, _) = render(&restored, FS, &mut note, 2_048, &[256]);
    assert!(got.bit_equal(&want), "after the restore the module is the engine with the restored patch");
    deactivate(&p);
    assert_eq!(component_state(&p), PluginState::new(restored).to_bytes());
}

#[test]
fn a_normalized_value_too_small_to_mean_anything_is_stored_as_zero() {
    // The engine takes |v| < 1e-30 as 0 (ADR 0003, "Denormal safety"). What
    // the processor and the controller store, and so what a saved state
    // holds, must be the same 0, not the 1e-33 the host sent.
    let module = load_module();
    let p = instantiate(&module);
    assert_eq!(activate(&p, FS, 256), kResultOk);
    let mut input = BlockInput::default();
    input.points.push((P::Decay.id(), 0, 1.0e-33));
    input.points.push((P::Spread.id(), 0, 1.0e-40));
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    assert_eq!(process_block(&p.processor, &input, &mut l, &mut r).0, kResultOk);
    let saved = PluginState::from_bytes(&component_state(&p)).unwrap().params;
    assert_eq!(saved.get(P::Decay).to_bits(), 0f64.to_bits(), "processor: decay");
    assert_eq!(saved.get(P::Spread).to_bits(), 0f64.to_bits(), "processor: spread");
    // SAFETY: plain controller calls.
    unsafe {
        assert_eq!(p.controller.setParamNormalized(P::Decay.id(), 1.0e-33), kResultOk);
        assert_eq!(p.controller.getParamNormalized(P::Decay.id()).to_bits(), 0f64.to_bits(), "controller: decay");
    }
    assert_eq!(controller_values(&p).get(P::Decay).to_bits(), 0f64.to_bits());
    deactivate(&p);
}

#[test]
fn lifecycle_tail_latency_and_sample_rate_changes() {
    let module = load_module();
    let p = instantiate(&module);
    // Unsupported setups are refused; the plugin stays usable.
    for (rate, max) in [(8_000.0, 256), (384_000.0, 256), (f64::NAN, 256), (FS, 0), (FS, 100_000)] {
        // SAFETY: valid pointer to a local.
        let r = unsafe {
            let mut setup = ProcessSetup {
                processMode: 0,
                symbolicSampleSize: SymbolicSampleSizes_::kSample32 as i32,
                maxSamplesPerBlock: max,
                sampleRate: rate,
            };
            p.processor.setupProcessing(&mut setup)
        };
        assert_ne!(r, kResultOk, "setup {rate} Hz / {max} frames must be refused");
    }
    // Processing while inactive does nothing and reports success; buffers are left alone.
    let mut out = Stereo { l: vec![0.25; 64], r: vec![0.25; 64] };
    let mut input = BlockInput::default();
    input.events.push(note_on_event(0, 0, 60, 1, 1.0));
    assert_eq!(process_block(&p.processor, &input, &mut out.l, &mut out.r).0, kResultOk);
    assert!(out.l.iter().all(|v| *v == 0.25));

    // SAFETY: plain queries.
    let tail = || unsafe { p.processor.getTailSamples() };
    for rate in [44_100.0, 48_000.0, 96_000.0, 192_000.0] {
        assert_eq!(activate(&p, rate, 512), kResultOk, "{rate}");
        let finite = (8.0 * rate) as u32 + 64 + 1;
        assert_eq!(tail(), finite, "nothing held: 8 s of release plus the de-click at {rate} Hz");
        // A held note: not a finite tail.
        let mut t = Timeline::new();
        t.at(0, EventKind::NoteOn { channel: 0, key: 69, note_id: 1, velocity: 1.0 });
        let (out, _) = run(&p.processor, &mut t, 2_048, &[512]);
        assert_eq!(tail(), kInfiniteTail, "a held key is not a finite tail");
        // The pitch is right at this rate: the same samples as the engine prepared for it.
        let (want, _) = render(&ParamValues::default(), rate, &mut t, 2_048, &[512]);
        assert!(out.bit_equal(&want), "{rate} Hz");
        // Pedal down, key up: still held. Pedal up: finite again.
        let mut input = BlockInput::default();
        input.points.push((midi_param_id(0, MidiKind::Sustain), 0, 1.0));
        input.events.push(note_off_event(10, 0, 69, 1));
        let mut scratch = Stereo::silence(512);
        process_block(&p.processor, &input, &mut scratch.l, &mut scratch.r);
        assert_eq!(tail(), kInfiniteTail, "a pedal-held note is not a finite tail");
        let mut input = BlockInput::default();
        input.points.push((midi_param_id(0, MidiKind::Sustain), 0, 0.0));
        process_block(&p.processor, &input, &mut scratch.l, &mut scratch.r);
        assert_eq!(tail(), finite);
        // SAFETY: plain query.
        assert_eq!(unsafe { p.processor.getLatencySamples() }, 0);
        // Deactivate before the rate changes (the VST3 lifecycle); the next activation starts clean.
        deactivate(&p);
    }
    // A zero-sample call without buses applies parameter changes (how rawDAWg flushes).
    assert_eq!(activate(&p, FS, 64), kResultOk);
    let changes = ComWrapper::new(Changes {
        queues: vec![ComWrapper::new(Queue { id: P::Ratio.id(), points: vec![(0, P::Ratio.desc().to_normalized(2.5))] })
            .to_com_ptr::<IParamValueQueue>()
            .unwrap()],
    })
    .to_com_ptr::<IParameterChanges>()
    .unwrap();
    let mut data = ProcessData {
        processMode: ProcessModes_::kOffline as i32,
        symbolicSampleSize: SymbolicSampleSizes_::kSample32 as i32,
        numSamples: 0,
        numInputs: 0,
        numOutputs: 0,
        inputs: std::ptr::null_mut(),
        outputs: std::ptr::null_mut(),
        inputParameterChanges: changes.as_ptr(),
        outputParameterChanges: std::ptr::null_mut(),
        inputEvents: std::ptr::null_mut(),
        outputEvents: std::ptr::null_mut(),
        processContext: std::ptr::null_mut(),
    };
    // SAFETY: valid `ProcessData` with null buses and zero samples.
    assert_eq!(unsafe { p.processor.process(&mut data) }, kResultOk);
    deactivate(&p);
    let saved = PluginState::from_bytes(&component_state(&p)).unwrap();
    assert!((saved.params.get(P::Ratio) - 2.5).abs() < 1e-12, "the flushed value is in the saved state");
    // 64-bit processing is refused at process time too.
    assert_eq!(activate(&p, FS, 64), kResultOk);
    data.symbolicSampleSize = SymbolicSampleSizes_::kSample64 as i32;
    // SAFETY: as above.
    assert_ne!(unsafe { p.processor.process(&mut data) }, kResultOk);
    // SAFETY: a null `ProcessData` is refused, not dereferenced.
    assert_ne!(unsafe { p.processor.process(std::ptr::null_mut()) }, kResultOk);
    deactivate(&p);
    // SAFETY: plain lifecycle calls.
    unsafe {
        assert_eq!(p.controller.terminate(), kResultOk);
        assert_eq!(p.component.terminate(), kResultOk);
    }
}

#[test]
fn malformed_events_and_overflowing_blocks_fail_closed() {
    let module = load_module();
    let p = instantiate(&module);
    assert_eq!(activate(&p, FS, 512), kResultOk);
    let mut out = Stereo::silence(512);
    // Malformed notes and values: nothing sounds, nothing changes.
    let mut input = BlockInput::default();
    input.events.push(note_on_event(0, 16, 60, 1, 1.0));
    input.events.push(note_on_event(0, -1, 60, 1, 1.0));
    input.events.push(note_on_event(0, 0, 128, 1, 1.0));
    input.events.push(note_on_event(0, 0, -5, 1, 1.0));
    input.events.push(note_on_event(0, 0, 60, 1, f32::NAN));
    let mut other_bus = note_on_event(0, 0, 60, 1, 1.0);
    other_bus.busIndex = 3;
    input.events.push(other_bus);
    let mut unknown_type = note_on_event(0, 0, 60, 1, 1.0);
    unknown_type.r#type = Event_::EventTypes_::kDataEvent as u16;
    input.events.push(unknown_type);
    input.points.push((P::Ratio.id(), 0, f64::NAN));
    input.points.push((4242, 0, 0.5));
    input.points.push((midi_param_id(0, MidiKind::PitchBend), 0, f64::INFINITY));
    assert_eq!(process_block(&p.processor, &input, &mut out.l, &mut out.r), (kResultOk, 0b11));
    assert_eq!(out.peak(), 0.0);
    // Normalized values outside 0..1 clamp to the range ends.
    let mut input = BlockInput::default();
    input.points.push((P::Ratio.id(), 0, 7.0));
    input.points.push((P::GainDb.id(), 0, -3.0));
    process_block(&p.processor, &input, &mut out.l, &mut out.r);
    let v = PluginState::from_bytes(&component_state(&p)).unwrap().params;
    assert_eq!((v.get(P::Ratio), v.get(P::GainDb)), (3.0, -36.0));

    // A sounding note, then a block with more than 4096 events and points.
    let mut input = BlockInput::default();
    input.events.push(note_on_event(0, 0, 60, 1, 1.0));
    input.points.push((P::GainDb.id(), 0, 1.0));
    process_block(&p.processor, &input, &mut out.l, &mut out.r);
    assert!(out.peak() > 0.0);
    let mut flood = BlockInput::default();
    for i in 0..3_000 {
        flood.events.push(note_on_event(i % 512, 0, 40 + (i % 40) as i16, 100 + i, 1.0));
        flood.points.push((P::Decay.id(), i % 512, (i % 10) as f64 / 10.0));
    }
    assert_eq!(
        process_block(&p.processor, &flood, &mut out.l, &mut out.r),
        (kResultOk, 0b11),
        "the overflowing block is silent and flagged so"
    );
    assert!(out.l.iter().chain(out.r.iter()).all(|v| v.to_bits() == 0));
    let v = PluginState::from_bytes(&component_state(&p)).unwrap().params;
    assert!(
        (v.get(P::Decay) - wire(P::Decay, 0.9 * 0.9)).abs() < 1e-12,
        "the patch holds the final automation value of the block: {}",
        v.get(P::Decay)
    );
    process_block(&p.processor, &BlockInput::default(), &mut out.l, &mut out.r);
    assert_eq!(out.peak(), 0.0, "every note was dropped");
    let mut input = BlockInput::default();
    input.events.push(note_on_event(0, 0, 60, 1, 1.0));
    process_block(&p.processor, &input, &mut out.l, &mut out.r);
    assert!(out.peak() > 0.0, "and the next note plays");
    deactivate(&p);
}

#[test]
fn the_allocation_guard_observes_the_statically_linked_adapter() {
    // Positive control: activation allocates (engine, tables) and the guard sees it.
    let module = static_module();
    let p = instantiate(&module);
    let (r, heap) = alloc_guard::guarded(|| activate(&p, FS, 256));
    assert_eq!(r, kResultOk);
    assert!(heap.allocs > 1, "activation must be seen allocating: {heap:?}");
    let (_, heap) = alloc_guard::guarded(|| deactivate(&p));
    assert!(heap.frees > 1, "deactivation must be seen freeing: {heap:?}");
    // And it is the same plugin as the shared library: same audio.
    let mut t = canonical(&mut performance());
    let render_with = |module: &Module, t: &mut Timeline| {
        let p = instantiate(module);
        assert_eq!(set_component_state(&p, &quick()), kResultOk);
        assert_eq!(activate(&p, FS, 512), kResultOk);
        let (out, _) = run(&p.processor, t, 12_000, &[512]);
        deactivate(&p);
        out
    };
    let a = render_with(&module, &mut t);
    let b = render_with(&load_module(), &mut t);
    assert!(a.bit_equal(&b) && a.peak() > 0.01);
}

#[test]
fn process_does_not_allocate_or_free_under_worst_case_load() {
    let module = static_module();
    let p = instantiate(&module);
    let worst = ParamValues::default().with(P::Depth, 5.0).with(P::RatioLfoAmount, 0.5).with(P::DepthLfoAmount, 2.0).with(P::Release, 0.05);
    assert_eq!(set_component_state(&p, &worst), kResultOk);
    assert_eq!(activate(&p, FS, 1024), kResultOk);
    let mut rng = Rng(5);
    let mut out = Stereo::silence(1024);
    for round in 0..60 {
        let frames = [1usize, 17, 64, 128, 257, 1024][round % 6];
        // Build the host objects outside the guarded call.
        let count = if round % 10 == 9 { 1_300 } else { 40 + round };
        let mut points: Vec<Vec<(i32, f64)>> = vec![Vec::new(); PARAM_COUNT + 2];
        let mut events = Vec::new();
        let mut offsets: Vec<i32> = (0..count).map(|_| rng.below(frames as u64) as i32).collect();
        offsets.sort();
        for (i, at) in offsets.into_iter().enumerate() {
            match rng.below(6) {
                0..=2 => events.push(note_on_event(
                    at,
                    rng.below(16) as i16,
                    30 + rng.below(70) as i16,
                    (round * 10_000 + i) as i32,
                    rng.unit() as f32,
                )),
                3 => events.push(note_off_event(at, rng.below(16) as i16, 30 + rng.below(70) as i16, -1)),
                4 => points[PARAM_COUNT + rng.below(2) as usize].push((at, rng.unit())),
                _ => points[rng.below(PARAM_COUNT as u64) as usize].push((at, rng.unit())),
            }
        }
        let queues: Vec<ComPtr<IParamValueQueue>> = points
            .into_iter()
            .enumerate()
            .filter(|(_, pts)| !pts.is_empty())
            .map(|(i, pts)| {
                let id = if i < PARAM_COUNT {
                    DESCRIPTORS[i].id.id()
                } else {
                    midi_param_id(0, [MidiKind::PitchBend, MidiKind::Sustain][i - PARAM_COUNT])
                };
                ComWrapper::new(Queue { id, points: pts }).to_com_ptr::<IParamValueQueue>().unwrap()
            })
            .collect();
        let changes = ComWrapper::new(Changes { queues }).to_com_ptr::<IParameterChanges>().unwrap();
        let list = ComWrapper::new(Events { events }).to_com_ptr::<IEventList>().unwrap();
        let mut out_ptrs = [out.l.as_mut_ptr(), out.r.as_mut_ptr()];
        let mut output = AudioBusBuffers {
            numChannels: 2,
            silenceFlags: 0,
            __field0: AudioBusBuffers__type0 { channelBuffers32: out_ptrs.as_mut_ptr() },
        };
        let mut data = ProcessData {
            processMode: ProcessModes_::kRealtime as i32,
            symbolicSampleSize: SymbolicSampleSizes_::kSample32 as i32,
            numSamples: frames as i32,
            numInputs: 0,
            numOutputs: 1,
            inputs: std::ptr::null_mut(),
            outputs: &mut output,
            inputParameterChanges: changes.as_ptr(),
            outputParameterChanges: std::ptr::null_mut(),
            inputEvents: list.as_ptr(),
            outputEvents: std::ptr::null_mut(),
            processContext: std::ptr::null_mut(),
        };
        // SAFETY: every pointer in `data` refers to a live local for the duration of the call.
        let (r, heap) = alloc_guard::guarded(|| unsafe { p.processor.process(&mut data) });
        assert_eq!(r, kResultOk);
        assert_eq!(
            heap,
            alloc_guard::HeapUse::NONE,
            "round {round} ({frames} frames, {count} events): heap activity inside IAudioProcessor::process"
        );
    }
    assert!(out.is_finite());
    deactivate(&p);
}

#[test]
fn instances_are_independent_and_release_cleanly() {
    let module = load_module();
    let a = instantiate(&module);
    let b = instantiate(&module);
    assert_eq!(activate(&a, FS, 256), kResultOk);
    assert_eq!(activate(&b, FS, 256), kResultOk);
    let mut t = Timeline::new();
    t.at(0, EventKind::NoteOn { channel: 0, key: 60, note_id: 1, velocity: 1.0 });
    t.at(0, EventKind::Sustain { channel: 0, down: true });
    t.at(0, EventKind::PitchBend { channel: 0, value: 1.0 });
    t.at(0, EventKind::Param { id: P::Ratio, plain: 2.9 });
    let (out_a, _) = run(&a.processor, &mut t, 2_048, &[256]);
    let mut none = Timeline::new();
    let (out_b, flags) = run(&b.processor, &mut none, 2_048, &[256]);
    assert!(out_a.peak() > 0.01);
    assert_eq!(out_b.peak(), 0.0, "the second instance heard nothing of the first");
    assert!(flags.iter().all(|f| *f == 0b11));
    assert_eq!(component_state(&b), PluginState::default().to_bytes());
    assert_ne!(component_state(&a), PluginState::default().to_bytes());
    deactivate(&a);
    deactivate(&b);
    // Many create/destroy cycles: nothing leaks into later instances and nothing crashes on release.
    for _ in 0..50 {
        let p = instantiate(&module);
        assert_eq!(activate(&p, FS, 64), kResultOk);
        deactivate(&p);
        // SAFETY: plain lifecycle calls.
        unsafe {
            p.controller.terminate();
            p.component.terminate();
        }
    }
}

// ---- The controller's editor path, in process -----------------------------
//
// The editor port is not part of the VST3 ABI, so these tests use the same
// controller class through the crate's library target: a real COM object
// with a real `IComponentHandler` attached.

struct Handler {
    log: Arc<Mutex<Vec<String>>>,
    /// Calls straight back into the controller from inside the handler, as some hosts do.
    reenter: RefCell<Option<ComPtr<IEditController>>>,
}

impl Class for Handler {
    type Interfaces = (IComponentHandler,);
}

impl Handler {
    fn note(&self, line: String) {
        self.log.lock().unwrap().push(line);
        if let Some(c) = self.reenter.borrow().as_ref() {
            let (_w, s) = stream(&[]);
            // SAFETY: valid stream; a re-entrant call a host is allowed to make.
            assert_eq!(unsafe { c.getState(s.as_ptr()) }, kResultOk, "getState from inside the handler must not deadlock");
        }
    }
}

impl IComponentHandlerTrait for Handler {
    unsafe fn beginEdit(&self, id: ParamID) -> tresult {
        self.note(format!("begin {id}"));
        kResultOk
    }
    unsafe fn performEdit(&self, id: ParamID, valueNormalized: ParamValue) -> tresult {
        self.note(format!("perform {id} {valueNormalized:.6}"));
        kResultOk
    }
    unsafe fn endEdit(&self, id: ParamID) -> tresult {
        self.note(format!("end {id}"));
        kResultOk
    }
    unsafe fn restartComponent(&self, _flags: int32) -> tresult {
        kResultOk
    }
}

#[test]
fn editor_edits_reach_the_host_as_gestures_and_a_restore_supersedes_queued_ones() {
    let wrapper = ComWrapper::new(mandelbrot_vst3::Controller::new());
    let shared = wrapper.shared().clone();
    let controller = wrapper.to_com_ptr::<IEditController>().unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    let handler = ComWrapper::new(Handler { log: log.clone(), reenter: RefCell::new(Some(controller.clone())) });
    let handler_ptr = handler.to_com_ptr::<IComponentHandler>().unwrap();
    // SAFETY: valid handler pointer.
    assert_eq!(unsafe { controller.setComponentHandler(handler_ptr.as_ptr()) }, kResultOk);
    let port = mandelbrot_vst3::editor_port(&shared);
    let take = || std::mem::take(&mut *log.lock().unwrap());

    // A gesture: nothing reaches the host from inside begin/set/end, everything at frame_done.
    assert!(port.begin(P::Ratio));
    port.set(P::Ratio, 2.5);
    port.end(P::Ratio);
    assert!(take().is_empty(), "the port only queues: the host is never called while the editor is mid-frame");
    assert_eq!(port.param(P::Ratio), 2.5, "the editor sees its own value at once");
    port.frame_done();
    let n = P::Ratio.desc().to_normalized(2.5);
    assert_eq!(take(), vec!["begin 101".to_owned(), format!("perform 101 {n:.6}"), "end 101".to_owned()]);

    // An edit queued before a component state arrives must not override it.
    assert!(port.begin(P::Decay));
    port.set(P::Decay, 0.85);
    let (_w, s) = stream(&PluginState::new(ParamValues::default().with(P::Decay, 0.1)).to_bytes());
    // SAFETY: valid stream for the call.
    assert_eq!(unsafe { controller.setComponentState(s.as_ptr()) }, kResultOk);
    assert_eq!(port.restore_generation(), 1);
    port.end(P::Decay);
    port.frame_done();
    assert_eq!(take(), vec!["begin 104".to_owned(), "end 104".to_owned()], "the stale value is dropped, the gesture still closes");
    assert_eq!(port.param(P::Decay), 0.1, "the restored value stands");
    // SAFETY: plain query.
    assert!((unsafe { controller.getParamNormalized(P::Decay.id()) } - P::Decay.desc().to_normalized(0.1)).abs() < 1e-12);

    // Host automation (setParamNormalized) is shown by the editor and never echoed.
    // SAFETY: plain call.
    assert_eq!(unsafe { controller.setParamNormalized(P::Spread.id(), 1.0) }, kResultOk);
    assert_eq!(port.param(P::Spread), 1.0);
    port.frame_done();
    assert!(take().is_empty());

    // A flood with no delivery: bounded, counted, gestures whole.
    let mut accepted = 0;
    for i in 0..20_000 {
        if port.begin(P::Depth) {
            accepted += 1;
            port.set(P::Depth, (i % 50) as f64 / 10.0);
            port.end(P::Depth);
        }
    }
    assert!(accepted > 500 && accepted < 20_000 && port.rejected_edits() > 0);
    port.frame_done();
    let lines = take();
    assert_eq!(lines.iter().filter(|l| l.starts_with("begin")).count(), accepted);
    assert_eq!(lines.iter().filter(|l| l.starts_with("end")).count(), accepted);
    let mut open = false;
    for line in lines.iter() {
        match line.split(' ').next().unwrap() {
            "begin" => {
                assert!(!open);
                open = true;
            }
            "perform" => assert!(open, "a value outside a gesture"),
            _ => {
                assert!(open);
                open = false;
            }
        }
    }
    assert!(!open);
    // Break the reference cycle of the test fixture before it is dropped.
    *handler.reenter.borrow_mut() = None;
    // SAFETY: plain lifecycle calls.
    unsafe {
        controller.setComponentHandler(std::ptr::null_mut());
        controller.terminate();
    }
}
