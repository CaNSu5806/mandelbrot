//! Mandelbrot as a VST3 instrument.
//!
//! Two classes, as VST3 intends: an audio [`Processor`] component and an
//! edit [`Controller`]. They never share mutable state directly:
//!
//! * parameter edits made in the editor go to the host through
//!   `IComponentHandler::beginEdit / performEdit / endEdit`, and reach the
//!   processor as sample-accurate `IParameterChanges`;
//! * notes arrive on the event input bus; pitch bend, the sustain pedal and
//!   the channel-mode messages arrive as parameter changes of hidden
//!   controller parameters that the host learns from `IMidiMapping`;
//! * the component state and the controller state are the same canonical
//!   document (`mb_core::state`); the processor is authoritative;
//! * real telemetry reaches the editor through a link the two halves set up
//!   over `IConnectionPoint`. If the host does not connect them, the editor
//!   says the meters are unavailable; it never shows invented data.
//!
//! Like the CLAP adapter this is glue: every event is translated into
//! `mb_core::midi::EventKind` and whole blocks go to `Engine::process_block`.

#![allow(non_snake_case)]
// The generated VST3 bindings use different integer types for the same
// constants on Windows and Linux; casts that are redundant on one platform
// are required on the other.
#![allow(clippy::unnecessary_cast)]

mod util;

use mb_core::engine::{release_tail_samples, Engine, Meter, PrepareSpec, Tail};
use mb_core::midi::{EventBuffer, EventKind, CHANNELS};
use mb_core::params::{ParamId, ParamValues, DESCRIPTORS, PARAM_COUNT};
use mb_core::rt::{
    edit_epoch, settle_untaken_restore, EditBacklog, EditEvent, EditKind, Pushed, RestoreMailbox, SharedMeter, SharedParams,
};
use mb_core::state::{PluginState, MAX_STATE_BYTES};
use mb_editor::{EditorWindow, HostHooks, HostPort, ParentWindow};
use std::cell::{Cell, RefCell};
use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use util::{copy_cstring, copy_wstring, cstr_eq, read_stream, read_wstring, write_stream, TryCell};
use vst3::Steinberg::Linux::IRunLoopTrait;
use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{uid, Class, ComPtr, ComRef, ComWrapper};

/// Processor class ID, canonical form `7F68D91F9BEB4C7292F650C3A016EF83`
/// (ADR 0001). Never change, never reuse.
pub const PROCESSOR_CID: TUID = uid(0x7F68D91F, 0x9BEB4C72, 0x92F650C3, 0xA016EF83);
/// Controller class ID, canonical form `27C5C6402B5141BDB621C5CE6E5AABC0`.
/// Same rules as [`PROCESSOR_CID`].
pub const CONTROLLER_CID: TUID = uid(0x27C5C640, 0x2B5141BD, 0xB621C5CE, 0x6E5AABC0);

/// Sub-categories shown to hosts.
pub const SUBCATEGORIES: &str = "Instrument|Synth";
/// Period of the UI-thread service timer on Linux, in milliseconds.
const TIMER_MS: u64 = 30;
/// Capacity of the controller's backlog of editor edits (ADR 0002).
const BACKLOG_CAPACITY: usize = 4096;
const LINK_MESSAGE: &str = "Mandelbrot.Link";
const LINK_TOKEN: &[u8] = b"token\0";

/// First ID of the hidden MIDI-controller parameters (ADR 0001). They are
/// not patch parameters: never serialized, never automated, never shown.
pub const MIDI_PARAM_BASE: u32 = 1000;
/// Controller parameters per MIDI channel.
pub const MIDI_KINDS: u32 = 5;
/// Number of hidden MIDI-controller parameters (16 channels × 5).
pub const MIDI_PARAM_COUNT: u32 = CHANNELS as u32 * MIDI_KINDS;

/// What a hidden controller parameter stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MidiKind {
    /// Pitch bend: normalized 0.5 is centre, 0 and 1 are ∓2 semitones.
    PitchBend = 0,
    /// CC64: normalized ≥ 0.5 is pedal down.
    Sustain = 1,
    /// CC120: any change silences the channel.
    AllSoundOff = 2,
    /// CC121: any change resets the channel's controllers.
    ResetControllers = 3,
    /// CC123: any change releases the channel's keys.
    AllNotesOff = 4,
}

impl MidiKind {
    const ALL: [MidiKind; MIDI_KINDS as usize] =
        [MidiKind::PitchBend, MidiKind::Sustain, MidiKind::AllSoundOff, MidiKind::ResetControllers, MidiKind::AllNotesOff];

    /// The MIDI controller number VST3 uses for this kind.
    pub fn controller(self) -> i16 {
        (match self {
            MidiKind::PitchBend => ControllerNumbers_::kPitchBend,
            MidiKind::Sustain => ControllerNumbers_::kCtrlSustainOnOff,
            MidiKind::AllSoundOff => ControllerNumbers_::kCtrlAllSoundsOff,
            MidiKind::ResetControllers => ControllerNumbers_::kCtrlResetAllCtrlers,
            MidiKind::AllNotesOff => ControllerNumbers_::kCtrlAllNotesOff,
        }) as i16
    }

    fn label(self) -> &'static str {
        match self {
            MidiKind::PitchBend => "Pitch Bend",
            MidiKind::Sustain => "Sustain Pedal",
            MidiKind::AllSoundOff => "All Sound Off",
            MidiKind::ResetControllers => "Reset Controllers",
            MidiKind::AllNotesOff => "All Notes Off",
        }
    }

    /// Normalized value the parameter rests at.
    fn default_normalized(self) -> f64 {
        if self == MidiKind::PitchBend {
            0.5
        } else {
            0.0
        }
    }
}

/// The hidden parameter ID of `kind` on `channel` (0…15).
pub fn midi_param_id(channel: u8, kind: MidiKind) -> u32 {
    MIDI_PARAM_BASE + channel as u32 * MIDI_KINDS + kind as u32
}

/// Channel and kind of a hidden controller parameter ID.
pub fn midi_param(id: u32) -> Option<(u8, MidiKind)> {
    let offset = id.checked_sub(MIDI_PARAM_BASE)?;
    if offset >= MIDI_PARAM_COUNT {
        return None;
    }
    Some(((offset / MIDI_KINDS) as u8, MidiKind::ALL[(offset % MIDI_KINDS) as usize]))
}

/// The performance event a controller parameter change stands for.
/// `None` for a non-finite value.
pub fn midi_event(channel: u8, kind: MidiKind, normalized: f64) -> Option<EventKind> {
    if !normalized.is_finite() {
        return None;
    }
    let n = normalized.clamp(0.0, 1.0);
    Some(match kind {
        MidiKind::PitchBend => EventKind::PitchBend { channel, value: (n * 2.0 - 1.0) as f32 },
        MidiKind::Sustain => EventKind::Sustain { channel, down: n >= 0.5 },
        MidiKind::AllSoundOff => EventKind::AllSoundOff { channel },
        MidiKind::ResetControllers => EventKind::ResetControllers { channel },
        MidiKind::AllNotesOff => EventKind::AllNotesOff { channel },
    })
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn param_from_vst(id: ParamID) -> Option<ParamId> {
    ParamId::from_id(id)
}

// ---------------------------------------------------------------------------
// Processor <-> controller telemetry link
// ---------------------------------------------------------------------------

/// What the processor shares with the controller of the same instance.
#[derive(Default)]
pub struct ProcLink {
    pub meter: SharedMeter,
}

static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);
static LINKS: Mutex<Vec<(u64, Weak<ProcLink>)>> = Mutex::new(Vec::new());

fn register_link(link: &Arc<ProcLink>) -> u64 {
    let token = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    let mut links = lock(&LINKS);
    links.retain(|(_, w)| w.strong_count() > 0);
    links.push((token, Arc::downgrade(link)));
    token
}

fn find_link(token: u64) -> Option<Arc<ProcLink>> {
    lock(&LINKS).iter().find(|(t, _)| *t == token).and_then(|(_, w)| w.upgrade())
}

/// Attribute list that carries one integer.
struct Attributes {
    token: Cell<i64>,
}

impl Class for Attributes {
    type Interfaces = (IAttributeList,);
}

impl IAttributeListTrait for Attributes {
    unsafe fn setInt(&self, id: *const c_char, value: int64) -> tresult {
        // SAFETY: `id` is a NUL-terminated string per the interface contract.
        if unsafe { cstr_eq(id, "token") } {
            self.token.set(value);
            kResultOk
        } else {
            kResultFalse
        }
    }
    unsafe fn getInt(&self, id: *const c_char, value: *mut int64) -> tresult {
        // SAFETY: `id` is a NUL-terminated string per the interface contract.
        if value.is_null() || !unsafe { cstr_eq(id, "token") } {
            return kResultFalse;
        }
        // SAFETY: `value` was checked for null and is a valid out-pointer.
        unsafe { *value = self.token.get() };
        kResultOk
    }
    unsafe fn setFloat(&self, _id: *const c_char, _value: f64) -> tresult {
        kNotImplemented
    }
    unsafe fn getFloat(&self, _id: *const c_char, _value: *mut f64) -> tresult {
        kNotImplemented
    }
    unsafe fn setString(&self, _id: *const c_char, _string: *const TChar) -> tresult {
        kNotImplemented
    }
    unsafe fn getString(&self, _id: *const c_char, _string: *mut TChar, _size: uint32) -> tresult {
        kNotImplemented
    }
    unsafe fn setBinary(&self, _id: *const c_char, _data: *const c_void, _size: uint32) -> tresult {
        kNotImplemented
    }
    unsafe fn getBinary(&self, _id: *const c_char, _data: *mut *const c_void, _size: *mut uint32) -> tresult {
        kNotImplemented
    }
}

/// Plugin-owned message, so linking does not depend on the host providing
/// an `IMessage` factory.
struct LinkMessage {
    id: std::ffi::CString,
    attributes: ComPtr<IAttributeList>,
}

impl Class for LinkMessage {
    type Interfaces = (IMessage,);
}

impl IMessageTrait for LinkMessage {
    unsafe fn getMessageID(&self) -> FIDString {
        self.id.as_ptr()
    }
    unsafe fn setMessageID(&self, _id: FIDString) {}
    unsafe fn getAttributes(&self) -> *mut IAttributeList {
        self.attributes.as_ptr()
    }
}

// ---------------------------------------------------------------------------
// Processor
// ---------------------------------------------------------------------------

struct Audio {
    engine: Option<Engine>,
    /// The block's events, translated and merged. Allocated once.
    events: EventBuffer,
    restore_seen: u32,
}

#[derive(Clone, Copy)]
struct Setup {
    sample_rate: f64,
    max_block: usize,
}

/// The audio component.
pub struct Processor {
    params: SharedParams,
    mailbox: RestoreMailbox,
    /// Number of state restores (the mailbox tag).
    restores: AtomicU32,
    audio: TryCell<Audio>,
    setup: Mutex<Setup>,
    link: Arc<ProcLink>,
    token: u64,
    /// A key or pedal holds a note (the tail is infinite), as last seen on
    /// the audio thread. `getTailSamples` may be called from any thread.
    held: AtomicBool,
    rate_bits: AtomicU64,
}

impl Class for Processor {
    type Interfaces = (IComponent, IAudioProcessor, IConnectionPoint, IProcessContextRequirements);
}

impl Processor {
    pub fn new() -> Processor {
        let link = Arc::new(ProcLink::default());
        let token = register_link(&link);
        Processor {
            params: SharedParams::default(),
            mailbox: RestoreMailbox::default(),
            restores: AtomicU32::new(0),
            audio: TryCell::new(Audio { engine: None, events: EventBuffer::new(), restore_seen: 0 }),
            setup: Mutex::new(Setup { sample_rate: 48_000.0, max_block: 1024 }),
            link,
            token,
            held: AtomicBool::new(false),
            rate_bits: AtomicU64::new(48_000f64.to_bits()),
        }
    }
}

impl Default for Processor {
    fn default() -> Self {
        Self::new()
    }
}

impl IPluginBaseTrait for Processor {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        self.audio.lock().engine = None;
        kResultOk
    }
}

fn is_audio(media: MediaType) -> bool {
    media as MediaTypes == MediaTypes_::kAudio
}

fn is_event(media: MediaType) -> bool {
    media as MediaTypes == MediaTypes_::kEvent
}

fn is_input(dir: BusDirection) -> bool {
    dir as BusDirections == BusDirections_::kInput
}

fn is_output(dir: BusDirection) -> bool {
    dir as BusDirections == BusDirections_::kOutput
}

impl IComponentTrait for Processor {
    unsafe fn getControllerClassId(&self, classId: *mut TUID) -> tresult {
        if classId.is_null() {
            return kInvalidArgument;
        }
        // SAFETY: checked for null; the host passes a valid `TUID` out-pointer.
        unsafe { *classId = CONTROLLER_CID };
        kResultOk
    }

    unsafe fn setIoMode(&self, _mode: IoMode) -> tresult {
        kResultOk
    }

    unsafe fn getBusCount(&self, mediaType: MediaType, dir: BusDirection) -> int32 {
        // An instrument: one stereo audio output, one event input, nothing else.
        if (is_audio(mediaType) && is_output(dir)) || (is_event(mediaType) && is_input(dir)) {
            1
        } else {
            0
        }
    }

    unsafe fn getBusInfo(&self, mediaType: MediaType, dir: BusDirection, index: int32, bus: *mut BusInfo) -> tresult {
        if bus.is_null() || index != 0 {
            return kInvalidArgument;
        }
        // SAFETY: checked for null; the host passes a valid `BusInfo` out-pointer.
        let bus = unsafe { &mut *bus };
        if is_audio(mediaType) && is_output(dir) {
            bus.mediaType = MediaTypes_::kAudio as MediaType;
            bus.direction = BusDirections_::kOutput as BusDirection;
            bus.channelCount = 2;
            copy_wstring("Output", &mut bus.name);
        } else if is_event(mediaType) && is_input(dir) {
            bus.mediaType = MediaTypes_::kEvent as MediaType;
            bus.direction = BusDirections_::kInput as BusDirection;
            bus.channelCount = CHANNELS as int32;
            copy_wstring("Notes", &mut bus.name);
        } else {
            return kInvalidArgument;
        }
        bus.busType = BusTypes_::kMain as BusType;
        bus.flags = BusInfo_::BusFlags_::kDefaultActive as u32;
        kResultOk
    }

    unsafe fn getRoutingInfo(&self, _inInfo: *mut RoutingInfo, _outInfo: *mut RoutingInfo) -> tresult {
        kNotImplemented
    }

    unsafe fn activateBus(&self, mediaType: MediaType, dir: BusDirection, index: int32, _state: TBool) -> tresult {
        let known = (is_audio(mediaType) && is_output(dir)) || (is_event(mediaType) && is_input(dir));
        if known && index == 0 {
            kResultOk
        } else {
            kInvalidArgument
        }
    }

    unsafe fn setActive(&self, state: TBool) -> tresult {
        let setup = *lock(&self.setup);
        let mut audio = self.audio.lock();
        self.held.store(false, Ordering::Release);
        if state != 0 {
            let spec = PrepareSpec { sample_rate: setup.sample_rate, max_block: setup.max_block };
            // Everything is allocated here, off the audio thread.
            match Engine::new(spec, &self.params.snapshot()) {
                Ok(engine) => {
                    // Anything restored before activation is already in the snapshot.
                    self.mailbox.skip(&mut audio.restore_seen);
                    audio.engine = Some(engine);
                    kResultOk
                }
                Err(_) => {
                    audio.engine = None;
                    kResultFalse
                }
            }
        } else {
            // A restore the audio thread never took is republished, so the
            // next activation starts from it (`settle_untaken_restore`). The
            // setup lock excludes `setState`, the other mailbox writer.
            {
                let _writer = lock(&self.setup);
                settle_untaken_restore(&self.mailbox, &self.params, &mut audio.restore_seen);
            }
            audio.engine = None;
            kResultOk
        }
    }

    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        // SAFETY: the host passes a valid stream for the duration of the call.
        let Some(bytes) = (unsafe { read_stream(state, MAX_STATE_BYTES) }) else { return kResultFalse };
        // Validate completely first; on any error nothing changes.
        let Ok(parsed) = PluginState::from_bytes(&bytes) else { return kResultFalse };
        // The setup lock serializes writers of the mailbox.
        let _writer = lock(&self.setup);
        let restores = self.restores.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        self.params.set_all(&parsed.params);
        self.mailbox.post(&parsed.params, restores);
        kResultOk
    }

    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        let doc = PluginState::new(self.params.snapshot());
        // SAFETY: the host passes a valid stream for the duration of the call.
        if unsafe { write_stream(state, &doc.to_bytes()) } {
            kResultOk
        } else {
            kResultFalse
        }
    }
}

impl Processor {
    /// Translates this block's parameter queues and note events into
    /// `events`, ordered by sample offset.
    ///
    /// VST3 delivers one queue per parameter and a separate event list, with
    /// no order between them. The order defined here for equal offsets is:
    /// patch parameters (queue order, then point order), then controller
    /// parameters (bend, pedal, channel modes), then note events in list
    /// order (ADR 0002).
    ///
    /// # Safety
    /// `changes` and `list` must each be null or valid for the call.
    unsafe fn collect(&self, changes: *mut IParameterChanges, list: *mut IEventList, events: &mut EventBuffer) {
        events.clear();
        // SAFETY: the caller guarantees the pointer is null or valid.
        if let Some(changes) = unsafe { ComRef::from_raw(changes) } {
            // SAFETY: plain query on a valid interface.
            let queues = unsafe { changes.getParameterCount() }.max(0);
            for pass in 0..2 {
                for q in 0..queues {
                    // SAFETY: index is within the count just returned; the result may be null.
                    let Some(queue) = (unsafe { ComRef::from_raw(changes.getParameterData(q)) }) else { continue };
                    // SAFETY: plain queries on a valid interface.
                    let (raw_id, count) = unsafe { (queue.getParameterId(), queue.getPointCount().max(0)) };
                    let patch = param_from_vst(raw_id);
                    let midi = midi_param(raw_id);
                    // Pass 0 takes patch parameters, pass 1 controller parameters; unknown IDs are skipped.
                    if (pass == 0 && patch.is_none()) || (pass == 1 && midi.is_none()) {
                        continue;
                    }
                    for p in 0..count {
                        let (mut offset, mut value) = (0i32, 0f64);
                        // SAFETY: index within the count; both out-pointers are valid locals.
                        if unsafe { queue.getPoint(p, &mut offset, &mut value) } != kResultOk {
                            continue;
                        }
                        let at = offset.max(0) as u32;
                        if let Some(id) = patch {
                            match id.desc().sanitize_normalized(value) {
                                Some(plain) => {
                                    self.params.set(id, plain);
                                    events.push(at, EventKind::Param { id, plain });
                                }
                                None => events.count_malformed(),
                            }
                        } else if let Some((channel, kind)) = midi {
                            events.push_checked(at, midi_event(channel, kind, value));
                        }
                    }
                }
            }
        }
        // SAFETY: the caller guarantees the pointer is null or valid.
        if let Some(list) = unsafe { ComRef::from_raw(list) } {
            // SAFETY: plain query on a valid interface.
            let count = unsafe { list.getEventCount() }.max(0);
            for i in 0..count {
                // SAFETY: a zeroed `Event` is a valid value of this plain C struct.
                let mut event: Event = unsafe { std::mem::zeroed() };
                // SAFETY: index within the count; `event` is a valid out-pointer.
                if unsafe { list.getEvent(i, &mut event) } != kResultOk {
                    continue;
                }
                let at = event.sampleOffset.max(0) as u32;
                let kind = event.r#type as Event_::EventTypes;
                if kind == Event_::EventTypes_::kNoteOnEvent {
                    // SAFETY: `type` says the note-on member of the union is the active one.
                    let n = unsafe { event.__field0.noteOn };
                    if event.busIndex == 0 {
                        events.push_checked(at, EventKind::note_on(n.channel as i32, n.pitch as i32, n.noteId, n.velocity as f64));
                    } else {
                        events.count_malformed();
                    }
                } else if kind == Event_::EventTypes_::kNoteOffEvent {
                    // SAFETY: `type` says the note-off member of the union is the active one.
                    let n = unsafe { event.__field0.noteOff };
                    if event.busIndex == 0 {
                        events.push_checked(at, EventKind::note_off(n.channel as i32, n.pitch as i32, n.noteId));
                    } else {
                        events.count_malformed();
                    }
                }
                // Other event types (pressure, note expression, data, chords) are not implemented and ignored.
            }
        }
        events.sort_by_offset();
    }
}

impl IAudioProcessorTrait for Processor {
    unsafe fn setBusArrangements(
        &self,
        _inputs: *mut SpeakerArrangement,
        numIns: int32,
        outputs: *mut SpeakerArrangement,
        numOuts: int32,
    ) -> tresult {
        // No audio input (the inputs pointer is not read), one stereo output.
        if numIns != 0 || numOuts != 1 || outputs.is_null() {
            return kResultFalse;
        }
        // SAFETY: checked for null; points to `numOuts` (one) element.
        if unsafe { *outputs } == SpeakerArr::kStereo {
            kResultTrue
        } else {
            kResultFalse
        }
    }

    unsafe fn getBusArrangement(&self, dir: BusDirection, index: int32, arr: *mut SpeakerArrangement) -> tresult {
        if arr.is_null() || index != 0 || !is_output(dir) {
            return kInvalidArgument;
        }
        // SAFETY: checked for null; valid out-pointer from the host.
        unsafe { *arr = SpeakerArr::kStereo };
        kResultOk
    }

    unsafe fn canProcessSampleSize(&self, symbolicSampleSize: int32) -> tresult {
        if symbolicSampleSize as SymbolicSampleSizes == SymbolicSampleSizes_::kSample32 {
            kResultTrue
        } else {
            kResultFalse
        }
    }

    unsafe fn getLatencySamples(&self) -> uint32 {
        // No look-ahead anywhere.
        0
    }

    unsafe fn setupProcessing(&self, setup: *mut ProcessSetup) -> tresult {
        if setup.is_null() {
            return kInvalidArgument;
        }
        // SAFETY: checked for null; the host passes a valid `ProcessSetup`.
        let s = unsafe { &*setup };
        if s.symbolicSampleSize as SymbolicSampleSizes != SymbolicSampleSizes_::kSample32 || s.maxSamplesPerBlock < 1 {
            return kResultFalse;
        }
        let spec = PrepareSpec { sample_rate: s.sampleRate, max_block: s.maxSamplesPerBlock as usize };
        if spec.validate().is_err() {
            return kResultFalse;
        }
        let mut mine = lock(&self.setup);
        mine.sample_rate = spec.sample_rate;
        mine.max_block = spec.max_block;
        self.rate_bits.store(spec.sample_rate.to_bits(), Ordering::Release);
        kResultOk
    }

    unsafe fn setProcessing(&self, _state: TBool) -> tresult {
        kResultOk
    }

    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        if data.is_null() {
            return kInvalidArgument;
        }
        // SAFETY: checked for null; valid for the duration of the call.
        let data = unsafe { &mut *data };
        if data.symbolicSampleSize as SymbolicSampleSizes != SymbolicSampleSizes_::kSample32 {
            return kInvalidArgument;
        }
        // Never wait on the audio thread. If the UI thread holds the engine
        // (a host calling setActive during process) this block is skipped.
        let Some(mut audio) = self.audio.try_lock() else { return kResultOk };
        let audio = &mut *audio;
        let Some(engine) = audio.engine.as_mut() else { return kResultOk };

        if let Some((values, _)) = self.mailbox.take(&mut audio.restore_seen) {
            engine.restore(&values);
            // Automation of the previous patch may have been published
            // after `setState` published the restored one (the two threads
            // are not ordered): from here on the store holds what the
            // engine holds.
            self.params.set_all(engine.values());
        }
        // SAFETY: both pointers are null or valid during the call.
        unsafe { self.collect(data.inputParameterChanges, data.inputEvents, &mut audio.events) };

        let frames = data.numSamples.max(0) as usize;
        // The two output channels, if the host gave usable ones.
        let outputs = if frames > 0 && data.numOutputs >= 1 && !data.outputs.is_null() {
            // SAFETY: the array has at least one element (checked above).
            let output = unsafe { &*data.outputs };
            // SAFETY: the 32-bit union member is the active one (sample size checked).
            let out_ch = unsafe { output.__field0.channelBuffers32 };
            if output.numChannels == 2 && !out_ch.is_null() {
                // SAFETY: the array holds `numChannels` (two) channel pointers.
                let (ol, or) = unsafe { (*out_ch, *out_ch.add(1)) };
                (!ol.is_null() && !or.is_null() && ol != or).then_some((ol, or))
            } else {
                None
            }
        } else {
            None
        };
        match outputs {
            Some((ol, or)) => {
                // SAFETY: each channel pointer addresses `numSamples` samples
                // and the two channels are distinct buffers (checked above).
                let (left, right) = unsafe { (std::slice::from_raw_parts_mut(ol, frames), std::slice::from_raw_parts_mut(or, frames)) };
                engine.process_block(&audio.events, left, right);
                // Silence flags only for a block whose samples are all exactly zero.
                // SAFETY: `outputs` was checked non-null with at least one element.
                unsafe { (*data.outputs).silenceFlags = if engine.last_block_silent() { 0b11 } else { 0 } };
            }
            // No audio to produce (a parameter flush): the events still apply.
            None => engine.process_block(&audio.events, &mut [], &mut []),
        }
        // VST3 has no note-end event: the queue is emptied so it never fills.
        engine.drain_note_ends(|_| true);
        self.link.meter.publish(&engine.take_meter());
        self.held.store(engine.tail() == Tail::Infinite, Ordering::Release);
        kResultOk
    }

    unsafe fn getTailSamples(&self) -> uint32 {
        if self.held.load(Ordering::Acquire) {
            // A held key or pedal is not a finite tail.
            kInfiniteTail
        } else {
            // Conservative: the longest release (8 s) plus the de-click.
            let rate = f64::from_bits(self.rate_bits.load(Ordering::Acquire));
            release_tail_samples(rate).min(kInfiniteTail as u64 - 1) as u32
        }
    }
}

impl IProcessContextRequirementsTrait for Processor {
    unsafe fn getProcessContextRequirements(&self) -> uint32 {
        // No transport dependency: no tempo sync, no position.
        0
    }
}

impl IConnectionPointTrait for Processor {
    unsafe fn connect(&self, other: *mut IConnectionPoint) -> tresult {
        // SAFETY: the host passes null or a valid connection point.
        let Some(other) = (unsafe { ComRef::from_raw(other) }) else { return kInvalidArgument };
        // Tell the controller which processor it belongs to.
        let attributes = ComWrapper::new(Attributes { token: Cell::new(self.token as i64) });
        let Some(attributes) = attributes.to_com_ptr::<IAttributeList>() else { return kResultOk };
        let id = std::ffi::CString::new(LINK_MESSAGE).unwrap_or_default();
        let message = ComWrapper::new(LinkMessage { id, attributes });
        if let Some(message) = message.to_com_ptr::<IMessage>() {
            // SAFETY: `message` is a valid `IMessage` for the duration of the call.
            unsafe { other.notify(message.as_ptr()) };
        }
        kResultOk
    }

    unsafe fn disconnect(&self, _other: *mut IConnectionPoint) -> tresult {
        kResultOk
    }

    unsafe fn notify(&self, _message: *mut IMessage) -> tresult {
        kResultOk
    }
}

// ---------------------------------------------------------------------------
// Controller
// ---------------------------------------------------------------------------

/// Host handler pointer that may be used from the editor thread when the
/// host offers no run loop to defer to (see `Port`).
struct Handler(ComPtr<IComponentHandler>);

// SAFETY: the pointer is only used to call `IComponentHandler` methods and
// is released on the UI thread; when a host run loop exists all calls are
// made on the UI thread. Without one (a host that violates the VST3 Linux
// requirement) calls are made from the editor thread, which is the only
// option left and is documented as an accepted limitation.
unsafe impl Send for Handler {}

/// State shared by the controller, its view and the editor port.
pub struct ControllerShared {
    pub params: SharedParams,
    /// Normalized values of the hidden MIDI-controller parameters, as the
    /// host last set them. Never serialized.
    midi: [AtomicU64; MIDI_PARAM_COUNT as usize],
    handler: Mutex<Option<Handler>>,
    /// Editor edits waiting for the UI thread to hand them to the host.
    edits: Mutex<EditBacklog>,
    link: Mutex<Option<Arc<ProcLink>>>,
    /// `true` while a UI-thread timer drains `edits`; otherwise the port
    /// drains them itself after each frame.
    deferred: AtomicBool,
    window_wants_main_thread: AtomicBool,
    /// Number of state restores (`setComponentState`). Edits carry the value
    /// from when they were made; older ones are dropped at delivery.
    restores: AtomicU32,
    rejected: AtomicU64,
    /// Orders the editor's value edits against state restores. Held by
    /// non-real-time threads only, and never while the host is called.
    order: Mutex<()>,
}

impl ControllerShared {
    fn new() -> ControllerShared {
        ControllerShared {
            params: SharedParams::default(),
            midi: std::array::from_fn(|i| AtomicU64::new(MidiKind::ALL[i % MIDI_KINDS as usize].default_normalized().to_bits())),
            handler: Mutex::new(None),
            edits: Mutex::new(EditBacklog::new(BACKLOG_CAPACITY)),
            link: Mutex::new(None),
            deferred: AtomicBool::new(false),
            window_wants_main_thread: AtomicBool::new(false),
            restores: AtomicU32::new(0),
            rejected: AtomicU64::new(0),
            order: Mutex::new(()),
        }
    }

    fn epoch(&self) -> u8 {
        edit_epoch(self.restores.load(Ordering::Acquire))
    }

    fn send(&self, e: EditEvent) {
        // A reference of our own, so the lock is not held while the host
        // runs: a host may call `setComponentHandler` or `terminate` from
        // inside its handler.
        let handler = lock(&self.handler).as_ref().map(|h| h.0.clone());
        let Some(handler) = handler else { return };
        let id = e.id.id();
        // SAFETY: `handler` is a valid `IComponentHandler` kept alive by the
        // `ComPtr`; the methods take plain values.
        unsafe {
            match e.kind {
                EditKind::Begin => handler.beginEdit(id),
                EditKind::Value => handler.performEdit(id, e.id.desc().to_normalized(e.value)),
                EditKind::End => handler.endEdit(id),
            };
        }
    }

    /// Delivers queued editor edits to the host. UI thread. A value made
    /// before the latest state restore is dropped (the restored patch is
    /// newer); gesture begin and end are always delivered.
    pub fn drain_edits(&self) {
        loop {
            // The lock is released before the host is called: a host may
            // call straight back into the controller from its handler.
            let next = lock(&self.edits).pop();
            match next {
                Some(e) if e.kind == EditKind::Value && e.epoch != self.epoch() => {}
                Some(e) => self.send(e),
                None => break,
            }
        }
    }

    /// Queues an editor edit for the host. Never calls the host.
    fn submit(&self, e: EditEvent) -> Pushed {
        let pushed = lock(&self.edits).push(e);
        if pushed == Pushed::Rejected {
            self.rejected.fetch_add(1, Ordering::Relaxed);
        }
        pushed
    }

    /// A state arrived from the component: the patch is replaced and every
    /// edit queued before this point is superseded.
    fn restored(&self, values: &ParamValues) {
        // Serialized with the editor's edits (see `Port::set`).
        let _ordered = lock(&self.order);
        self.restores.fetch_add(1, Ordering::AcqRel);
        self.params.set_all(values);
    }

    /// Number of state restores so far.
    pub fn restores(&self) -> u32 {
        self.restores.load(Ordering::Acquire)
    }
}

struct Port(Arc<ControllerShared>);

impl HostPort for Port {
    fn param(&self, id: ParamId) -> f64 {
        self.0.params.get(id)
    }
    fn begin(&self, id: ParamId) -> bool {
        self.0.submit(EditEvent { kind: EditKind::Begin, id, value: 0.0, epoch: self.0.epoch() }) != Pushed::Rejected
    }
    fn set(&self, id: ParamId, plain: f64) {
        let Some(plain) = id.desc().sanitize_plain(plain) else { return };
        // Serialized with state restores (`restored` holds the same lock;
        // the audio thread never does): an edit is made wholly before a
        // restore, which then replaces it in the store and makes it stale
        // in the queue, or wholly after it. No host call is made here.
        let _ordered = lock(&self.0.order);
        let epoch = self.0.epoch();
        // Published before it is queued, so a host value that arrives after
        // the edit was delivered is never overwritten by a late write here.
        let previous = self.0.params.get(id);
        self.0.params.set(id, plain);
        if self.0.submit(EditEvent { kind: EditKind::Value, id, value: plain, epoch }) == Pushed::Rejected {
            // Not queued (the backlog is full): the edit did not happen.
            // Unless the host set another value meanwhile.
            self.0.params.replace_if(id, plain, previous);
        }
    }
    fn end(&self, id: ParamId) {
        self.0.submit(EditEvent { kind: EditKind::End, id, value: 0.0, epoch: self.0.epoch() });
    }
    fn meter(&self) -> Option<Option<(Meter, u32)>> {
        lock(&self.0.link).as_ref().map(|l| l.meter.take())
    }
    fn restore_generation(&self) -> u32 {
        self.0.restores()
    }
    fn rejected_edits(&self) -> u64 {
        self.0.rejected.load(Ordering::Relaxed)
    }
    fn frame_done(&self) {
        // With a run-loop timer the UI thread delivers the queued edits.
        // Without one (Windows, where this is the UI thread; a Linux host
        // without `IRunLoop`) they are delivered here, after the editor has
        // finished its frame.
        if !self.0.deferred.load(Ordering::Acquire) {
            self.0.drain_edits();
        }
    }
}

/// The editor port of a controller (what the editor window is given).
#[doc(hidden)]
pub fn editor_port(shared: &Arc<ControllerShared>) -> Arc<dyn HostPort> {
    Arc::new(Port(shared.clone()))
}

/// The edit controller.
pub struct Controller {
    shared: Arc<ControllerShared>,
}

impl Class for Controller {
    type Interfaces = (IEditController, IMidiMapping, IConnectionPoint);
}

impl Controller {
    pub fn new() -> Controller {
        Controller { shared: Arc::new(ControllerShared::new()) }
    }

    #[doc(hidden)]
    pub fn shared(&self) -> &Arc<ControllerShared> {
        &self.shared
    }
}

impl Default for Controller {
    fn default() -> Self {
        Self::new()
    }
}

impl IPluginBaseTrait for Controller {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        *lock(&self.shared.handler) = None;
        *lock(&self.shared.link) = None;
        kResultOk
    }
}

impl IEditControllerTrait for Controller {
    unsafe fn setComponentState(&self, state: *mut IBStream) -> tresult {
        // SAFETY: the host passes a valid stream for the duration of the call.
        let Some(bytes) = (unsafe { read_stream(state, MAX_STATE_BYTES) }) else { return kResultFalse };
        // Validated as a whole; a rejected document changes nothing.
        let Ok(parsed) = PluginState::from_bytes(&bytes) else { return kResultFalse };
        self.shared.restored(&parsed.params);
        kResultOk
    }

    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        // The controller has no state of its own: the patch belongs to the
        // component and arrives through `setComponentState`. The document is
        // still validated, so a host learns when it hands over garbage.
        // SAFETY: the host passes a valid stream for the duration of the call.
        let Some(bytes) = (unsafe { read_stream(state, MAX_STATE_BYTES) }) else { return kResultFalse };
        match PluginState::from_bytes(&bytes) {
            Ok(_) => kResultOk,
            Err(_) => kResultFalse,
        }
    }

    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        let doc = PluginState::new(self.shared.params.snapshot());
        // SAFETY: the host passes a valid stream for the duration of the call.
        if unsafe { write_stream(state, &doc.to_bytes()) } {
            kResultOk
        } else {
            kResultFalse
        }
    }

    unsafe fn getParameterCount(&self) -> int32 {
        (PARAM_COUNT as u32 + MIDI_PARAM_COUNT) as int32
    }

    unsafe fn getParameterInfo(&self, paramIndex: int32, info: *mut ParameterInfo) -> tresult {
        let Ok(index) = usize::try_from(paramIndex) else { return kInvalidArgument };
        if info.is_null() || index >= PARAM_COUNT + MIDI_PARAM_COUNT as usize {
            return kInvalidArgument;
        }
        // SAFETY: checked for null; valid out-pointer from the host.
        let info = unsafe { &mut *info };
        info.stepCount = 0;
        info.unitId = kRootUnitId;
        if let Some(d) = DESCRIPTORS.get(index) {
            info.id = d.id.id();
            copy_wstring(d.label, &mut info.title);
            copy_wstring(d.label, &mut info.shortTitle);
            // The text of a value carries its unit ("20.0 ms", "1.20 s"),
            // which depends on the value; a separate unit would be shown
            // twice or contradict it.
            copy_wstring("", &mut info.units);
            info.defaultNormalizedValue = d.default_normalized();
            info.flags = if d.automatable { ParameterInfo_::ParameterFlags_::kCanAutomate as int32 } else { 0 };
        } else {
            // A hidden MIDI-controller parameter: not a patch setting.
            let id = MIDI_PARAM_BASE + (index - PARAM_COUNT) as u32;
            let Some((channel, kind)) = midi_param(id) else { return kInvalidArgument };
            info.id = id;
            let title = format!("MIDI Ch {} {}", channel + 1, kind.label());
            copy_wstring(&title, &mut info.title);
            copy_wstring(kind.label(), &mut info.shortTitle);
            copy_wstring("", &mut info.units);
            info.defaultNormalizedValue = kind.default_normalized();
            info.flags = ParameterInfo_::ParameterFlags_::kIsHidden as int32;
        }
        kResultOk
    }

    unsafe fn getParamStringByValue(&self, id: ParamID, valueNormalized: ParamValue, string: *mut String128) -> tresult {
        if string.is_null() || !valueNormalized.is_finite() {
            return kInvalidArgument;
        }
        let text = match (param_from_vst(id), midi_param(id)) {
            (Some(pid), _) => pid.desc().format_normalized(valueNormalized),
            (None, Some(_)) => format!("{:.3}", valueNormalized.clamp(0.0, 1.0)),
            (None, None) => return kInvalidArgument,
        };
        // SAFETY: checked for null; valid out-pointer from the host.
        copy_wstring(&text, unsafe { &mut *string });
        kResultOk
    }

    unsafe fn getParamValueByString(&self, id: ParamID, string: *mut TChar, valueNormalized: *mut ParamValue) -> tresult {
        if valueNormalized.is_null() {
            return kInvalidArgument;
        }
        // SAFETY: the host passes a NUL-terminated UTF-16 string (or null).
        let Some(text) = (unsafe { read_wstring(string, 256) }) else { return kInvalidArgument };
        let normalized = match (param_from_vst(id), midi_param(id)) {
            (Some(pid), _) => pid.desc().parse_plain(&text).map(|plain| pid.desc().to_normalized(plain)),
            (None, Some(_)) => text.trim().parse::<f64>().ok().filter(|v| v.is_finite()).map(|v| v.clamp(0.0, 1.0)),
            (None, None) => return kInvalidArgument,
        };
        match normalized {
            Some(n) => {
                // SAFETY: checked for null; valid out-pointer from the host.
                unsafe { *valueNormalized = n };
                kResultOk
            }
            None => kResultFalse,
        }
    }

    unsafe fn normalizedParamToPlain(&self, id: ParamID, valueNormalized: ParamValue) -> ParamValue {
        param_from_vst(id).map(|p| p.desc().to_plain(valueNormalized)).unwrap_or(valueNormalized)
    }

    unsafe fn plainParamToNormalized(&self, id: ParamID, plainValue: ParamValue) -> ParamValue {
        param_from_vst(id).map(|p| p.desc().to_normalized(plainValue)).unwrap_or(plainValue)
    }

    unsafe fn getParamNormalized(&self, id: ParamID) -> ParamValue {
        if let Some(p) = param_from_vst(id) {
            p.desc().to_normalized(self.shared.params.get(p))
        } else if midi_param(id).is_some() {
            f64::from_bits(self.shared.midi[(id - MIDI_PARAM_BASE) as usize].load(Ordering::Relaxed))
        } else {
            0.0
        }
    }

    unsafe fn setParamNormalized(&self, id: ParamID, value: ParamValue) -> tresult {
        if let Some(pid) = param_from_vst(id) {
            match pid.desc().sanitize_normalized(value) {
                Some(plain) => {
                    // A change from the host (automation playback): the
                    // editor follows it and nothing is echoed.
                    self.shared.params.set(pid, plain);
                    kResultOk
                }
                None => kInvalidArgument,
            }
        } else if midi_param(id).is_some() && value.is_finite() {
            self.shared.midi[(id - MIDI_PARAM_BASE) as usize].store(value.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
            kResultOk
        } else {
            kInvalidArgument
        }
    }

    unsafe fn setComponentHandler(&self, handler: *mut IComponentHandler) -> tresult {
        // SAFETY: the host passes null or a valid handler.
        let handler = unsafe { ComRef::from_raw(handler) }.map(|h| Handler(h.to_com_ptr()));
        *lock(&self.shared.handler) = handler;
        kResultOk
    }

    unsafe fn createView(&self, name: FIDString) -> *mut IPlugView {
        // SAFETY: `name` is null or a NUL-terminated string.
        if !unsafe { cstr_eq(name, "editor") } {
            return std::ptr::null_mut();
        }
        let view = ComWrapper::new(View::new(self.shared.clone()));
        view.to_com_ptr::<IPlugView>().map(|p| p.into_raw()).unwrap_or(std::ptr::null_mut())
    }
}

impl IMidiMappingTrait for Controller {
    unsafe fn getMidiControllerAssignment(
        &self,
        busIndex: int32,
        channel: int16,
        midiControllerNumber: CtrlNumber,
        id: *mut ParamID,
    ) -> tresult {
        if id.is_null() || busIndex != 0 || !(0..CHANNELS as int16).contains(&channel) {
            return kResultFalse;
        }
        // Pitch bend, the sustain pedal and the three channel-mode messages
        // the instrument implements. Everything else is unassigned.
        match MidiKind::ALL.iter().find(|k| k.controller() == midiControllerNumber) {
            Some(kind) => {
                // SAFETY: checked for null; valid out-pointer from the host.
                unsafe { *id = midi_param_id(channel as u8, *kind) };
                kResultTrue
            }
            None => kResultFalse,
        }
    }
}

impl IConnectionPointTrait for Controller {
    unsafe fn connect(&self, _other: *mut IConnectionPoint) -> tresult {
        kResultOk
    }

    unsafe fn disconnect(&self, _other: *mut IConnectionPoint) -> tresult {
        *lock(&self.shared.link) = None;
        kResultOk
    }

    unsafe fn notify(&self, message: *mut IMessage) -> tresult {
        // SAFETY: the host (or the peer) passes null or a valid message.
        let Some(message) = (unsafe { ComRef::from_raw(message) }) else { return kInvalidArgument };
        // SAFETY: plain queries on a valid message; the ID is NUL-terminated.
        let is_link = unsafe { cstr_eq(message.getMessageID(), LINK_MESSAGE) };
        if !is_link {
            return kResultFalse;
        }
        // SAFETY: the attribute list belongs to the message and outlives this call.
        let Some(attrs) = (unsafe { ComRef::from_raw(message.getAttributes()) }) else { return kResultFalse };
        let mut token: int64 = 0;
        // SAFETY: valid NUL-terminated key and a valid out-pointer.
        if unsafe { attrs.getInt(LINK_TOKEN.as_ptr() as *const c_char, &mut token) } != kResultOk {
            return kResultFalse;
        }
        *lock(&self.shared.link) = find_link(token as u64);
        kResultOk
    }
}

// ---------------------------------------------------------------------------
// Editor view
// ---------------------------------------------------------------------------

/// Runs UI-thread work for a view from the host's run loop (Linux).
struct Tick {
    shared: Arc<ControllerShared>,
    window: Arc<Mutex<Option<WindowSlot>>>,
}

/// The window lives on the UI thread; the slot is only touched there.
struct WindowSlot(EditorWindow);

// SAFETY: `EditorWindow` is created, used and dropped only on the host's UI
// thread (`attached`, `removed`, `onSize`, the run-loop timer). The mutex
// exists so the type can be shared with the timer object, not to move the
// window between threads.
unsafe impl Send for WindowSlot {}

impl Class for Tick {
    type Interfaces = (Linux::ITimerHandler,);
}

impl Linux::ITimerHandlerTrait for Tick {
    unsafe fn onTimer(&self) {
        if self.shared.window_wants_main_thread.swap(false, Ordering::AcqRel) {
            if let Some(slot) = lock(&self.window).as_ref() {
                slot.0.host_main_thread_callback();
            }
        }
        self.shared.drain_edits();
    }
}

struct View {
    shared: Arc<ControllerShared>,
    window: Arc<Mutex<Option<WindowSlot>>>,
    frame: RefCell<Option<ComPtr<IPlugFrame>>>,
    timer: RefCell<Option<(ComPtr<Linux::IRunLoop>, ComPtr<Linux::ITimerHandler>)>>,
    /// Physical size in pixels.
    size: Cell<(i32, i32)>,
    scale: Cell<f64>,
}

impl Class for View {
    type Interfaces = (IPlugView, IPlugViewContentScaleSupport);
}

impl View {
    fn new(shared: Arc<ControllerShared>) -> View {
        View {
            shared,
            window: Arc::new(Mutex::new(None)),
            frame: RefCell::new(None),
            timer: RefCell::new(None),
            size: Cell::new((mb_editor::INITIAL_SIZE.0 as i32, mb_editor::INITIAL_SIZE.1 as i32)),
            scale: Cell::new(1.0),
        }
    }

    fn limits(&self) -> ((i32, i32), (i32, i32)) {
        let s = self.scale.get();
        let px = |v: u32| (v as f64 * s).round() as i32;
        ((px(mb_editor::MIN_SIZE.0), px(mb_editor::MIN_SIZE.1)), (px(mb_editor::MAX_SIZE.0), px(mb_editor::MAX_SIZE.1)))
    }

    fn stop_timer(&self) {
        if let Some((run_loop, handler)) = self.timer.borrow_mut().take() {
            // SAFETY: both are valid interfaces; the handler was registered
            // with this run loop.
            unsafe { run_loop.unregisterTimer(handler.as_ptr()) };
        }
        self.shared.deferred.store(false, Ordering::Release);
    }

    fn close(&self) {
        // The window first, the timer after: while the window closes (its
        // thread ends an open gesture on the way out) `deferred` still says
        // that the UI thread delivers, so nothing reaches the host from the
        // window's thread. This thread delivers what is left, below.
        let slot = lock(&self.window).take();
        if let Some(WindowSlot(w)) = slot {
            w.close();
        }
        self.stop_timer();
        // Anything the editor queued just before closing still reaches the host.
        self.shared.drain_edits();
    }
}

impl Drop for View {
    fn drop(&mut self) {
        self.close();
    }
}

fn platform_type() -> Option<&'static str> {
    if cfg!(target_os = "linux") {
        Some("X11EmbedWindowID")
    } else if cfg!(target_os = "windows") {
        Some("HWND")
    } else {
        None
    }
}

impl IPlugViewTrait for View {
    unsafe fn isPlatformTypeSupported(&self, r#type: FIDString) -> tresult {
        let Some(expected) = platform_type() else { return kResultFalse };
        // SAFETY: `type` is null or a NUL-terminated string.
        if unsafe { cstr_eq(r#type, expected) } {
            kResultTrue
        } else {
            kResultFalse
        }
    }

    unsafe fn attached(&self, parent: *mut c_void, r#type: FIDString) -> tresult {
        // SAFETY: forwarded pointer; the callee only compares the string.
        if unsafe { self.isPlatformTypeSupported(r#type) } != kResultTrue || parent.is_null() {
            return kResultFalse;
        }
        if lock(&self.window).is_some() {
            return kResultFalse;
        }
        let parent =
            if cfg!(target_os = "windows") { ParentWindow::Win32(parent as isize) } else { ParentWindow::X11(parent as usize as u32) };

        // On Linux the editor draws on its own thread: defer host calls to
        // the host's run loop when it offers one.
        if cfg!(target_os = "linux") {
            let run_loop = self.frame.borrow().as_ref().and_then(|f| f.cast::<Linux::IRunLoop>());
            if let Some(run_loop) = run_loop {
                let tick = ComWrapper::new(Tick { shared: self.shared.clone(), window: self.window.clone() });
                if let Some(handler) = tick.to_com_ptr::<Linux::ITimerHandler>() {
                    // SAFETY: valid run loop and handler; the handler stays
                    // alive (held in `self.timer`) until it is unregistered.
                    if unsafe { run_loop.registerTimer(handler.as_ptr(), TIMER_MS) } == kResultOk {
                        self.shared.deferred.store(true, Ordering::Release);
                        *self.timer.borrow_mut() = Some((run_loop, handler));
                    }
                }
            }
        }

        let wake = self.shared.clone();
        let hooks = HostHooks {
            call_main_thread: Some(Box::new(move || wake.window_wants_main_thread.store(true, Ordering::Release))),
            request_resize: None,
            destroyed: None,
        };
        let (w, h) = self.size.get();
        let opened = EditorWindow::open(
            parent,
            (w.max(1) as u32, h.max(1) as u32),
            true,
            Some(self.scale.get()),
            Arc::new(Port(self.shared.clone())),
            hooks,
        );
        match opened {
            Ok(window) => {
                *lock(&self.window) = Some(WindowSlot(window));
                kResultOk
            }
            Err(_) => {
                self.stop_timer();
                kResultFalse
            }
        }
    }

    unsafe fn removed(&self) -> tresult {
        self.close();
        kResultOk
    }

    unsafe fn onWheel(&self, _distance: f32) -> tresult {
        kResultFalse
    }

    unsafe fn onKeyDown(&self, _key: char16, _keyCode: int16, _modifiers: int16) -> tresult {
        kResultFalse
    }

    unsafe fn onKeyUp(&self, _key: char16, _keyCode: int16, _modifiers: int16) -> tresult {
        kResultFalse
    }

    unsafe fn getSize(&self, size: *mut ViewRect) -> tresult {
        if size.is_null() {
            return kInvalidArgument;
        }
        let (w, h) = lock(&self.window).as_ref().and_then(|s| s.0.size()).map(|(w, h)| (w as i32, h as i32)).unwrap_or(self.size.get());
        // SAFETY: checked for null; valid out-pointer from the host.
        unsafe { *size = ViewRect { left: 0, top: 0, right: w, bottom: h } };
        kResultOk
    }

    unsafe fn onSize(&self, newSize: *mut ViewRect) -> tresult {
        if newSize.is_null() {
            return kInvalidArgument;
        }
        // SAFETY: checked for null; the host passes a valid rectangle.
        let r = unsafe { *newSize };
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        if w <= 0 || h <= 0 {
            return kInvalidArgument;
        }
        self.size.set((w, h));
        if let Some(slot) = lock(&self.window).as_ref() {
            if slot.0.resize(w as u32, h as u32).is_err() {
                return kResultFalse;
            }
        }
        kResultOk
    }

    unsafe fn onFocus(&self, _state: TBool) -> tresult {
        kResultOk
    }

    unsafe fn setFrame(&self, frame: *mut IPlugFrame) -> tresult {
        // SAFETY: the host passes null or a valid frame.
        *self.frame.borrow_mut() = unsafe { ComRef::from_raw(frame) }.map(|f| f.to_com_ptr());
        kResultOk
    }

    unsafe fn canResize(&self) -> tresult {
        kResultTrue
    }

    unsafe fn checkSizeConstraint(&self, rect: *mut ViewRect) -> tresult {
        if rect.is_null() {
            return kInvalidArgument;
        }
        // SAFETY: checked for null; the host passes a valid rectangle.
        let r = unsafe { &mut *rect };
        let (min, max) = self.limits();
        r.right = r.left + (r.right - r.left).clamp(min.0, max.0);
        r.bottom = r.top + (r.bottom - r.top).clamp(min.1, max.1);
        kResultOk
    }
}

impl IPlugViewContentScaleSupportTrait for View {
    unsafe fn setContentScaleFactor(&self, factor: IPlugViewContentScaleSupport_::ScaleFactor) -> tresult {
        if !(factor.is_finite() && (0.25..=8.0).contains(&factor)) {
            return kInvalidArgument;
        }
        let old = self.scale.replace(factor as f64);
        if lock(&self.window).is_none() {
            // Keep the default logical size at the new scale.
            let (w, h) = self.size.get();
            let k = factor as f64 / old;
            self.size.set(((w as f64 * k).round() as i32, (h as f64 * k).round() as i32));
        }
        kResultOk
    }
}

// ---------------------------------------------------------------------------
// Factory and module entry points
// ---------------------------------------------------------------------------

struct Factory;

impl Class for Factory {
    type Interfaces = (IPluginFactory2,);
}

const CLASS_PROCESSOR: &str = "Audio Module Class";
const CLASS_CONTROLLER: &str = "Component Controller Class";

impl IPluginFactoryTrait for Factory {
    unsafe fn getFactoryInfo(&self, info: *mut PFactoryInfo) -> tresult {
        if info.is_null() {
            return kInvalidArgument;
        }
        // SAFETY: checked for null; valid out-pointer from the host.
        let info = unsafe { &mut *info };
        copy_cstring(mb_core::VENDOR, &mut info.vendor);
        copy_cstring(mb_core::URL, &mut info.url);
        copy_cstring("", &mut info.email);
        info.flags = PFactoryInfo_::FactoryFlags_::kUnicode as int32;
        kResultOk
    }

    unsafe fn countClasses(&self) -> int32 {
        2
    }

    unsafe fn getClassInfo(&self, index: int32, info: *mut PClassInfo) -> tresult {
        if info.is_null() {
            return kInvalidArgument;
        }
        // SAFETY: checked for null; valid out-pointer from the host.
        let info = unsafe { &mut *info };
        let (cid, category) = match index {
            0 => (PROCESSOR_CID, CLASS_PROCESSOR),
            1 => (CONTROLLER_CID, CLASS_CONTROLLER),
            _ => return kInvalidArgument,
        };
        info.cid = cid;
        info.cardinality = PClassInfo_::ClassCardinality_::kManyInstances as int32;
        copy_cstring(category, &mut info.category);
        copy_cstring(mb_core::PRODUCT_NAME, &mut info.name);
        kResultOk
    }

    unsafe fn createInstance(&self, cid: FIDString, iid: FIDString, obj: *mut *mut c_void) -> tresult {
        if cid.is_null() || iid.is_null() || obj.is_null() {
            return kInvalidArgument;
        }
        // SAFETY: `cid` points to a 16-byte class ID per the interface contract.
        let cid = unsafe { *(cid as *const TUID) };
        let unknown = if cid == PROCESSOR_CID {
            ComWrapper::new(Processor::new()).to_com_ptr::<FUnknown>()
        } else if cid == CONTROLLER_CID {
            ComWrapper::new(Controller::new()).to_com_ptr::<FUnknown>()
        } else {
            None
        };
        match unknown {
            Some(unknown) => {
                let ptr = unknown.as_ptr();
                // SAFETY: `ptr` is a valid COM object; `iid` points to a
                // 16-byte interface ID and `obj` is a valid out-pointer.
                unsafe { ((*(*ptr).vtbl).queryInterface)(ptr, iid as *mut TUID, obj) }
            }
            None => {
                // SAFETY: checked for null above.
                unsafe { *obj = std::ptr::null_mut() };
                kInvalidArgument
            }
        }
    }
}

impl IPluginFactory2Trait for Factory {
    unsafe fn getClassInfo2(&self, index: int32, info: *mut PClassInfo2) -> tresult {
        if info.is_null() {
            return kInvalidArgument;
        }
        // SAFETY: checked for null; valid out-pointer from the host.
        let info = unsafe { &mut *info };
        let (cid, category, sub) = match index {
            0 => (PROCESSOR_CID, CLASS_PROCESSOR, SUBCATEGORIES),
            1 => (CONTROLLER_CID, CLASS_CONTROLLER, ""),
            _ => return kInvalidArgument,
        };
        info.cid = cid;
        info.cardinality = PClassInfo_::ClassCardinality_::kManyInstances as int32;
        copy_cstring(category, &mut info.category);
        copy_cstring(mb_core::PRODUCT_NAME, &mut info.name);
        info.classFlags = 0;
        copy_cstring(sub, &mut info.subCategories);
        copy_cstring(mb_core::VENDOR, &mut info.vendor);
        copy_cstring(mb_core::VERSION, &mut info.version);
        copy_cstring("VST 3.8.0", &mut info.sdkVersion);
        kResultOk
    }
}

/// Standard VST3 factory entry point.
#[no_mangle]
pub extern "system" fn GetPluginFactory() -> *mut IPluginFactory {
    ComWrapper::new(Factory).to_com_ptr::<IPluginFactory>().map(|p| p.into_raw()).unwrap_or(std::ptr::null_mut())
}

/// Linux module entry point.
#[cfg(target_os = "linux")]
#[no_mangle]
pub extern "system" fn ModuleEntry(_library_handle: *mut c_void) -> bool {
    true
}

/// Linux module exit point.
#[cfg(target_os = "linux")]
#[no_mangle]
pub extern "system" fn ModuleExit() -> bool {
    true
}

/// Windows module entry point.
#[cfg(target_os = "windows")]
#[no_mangle]
pub extern "system" fn InitDll() -> bool {
    true
}

/// Windows module exit point.
#[cfg(target_os = "windows")]
#[no_mangle]
pub extern "system" fn ExitDll() -> bool {
    true
}

/// Helper for tests and tools: parameter values a controller currently holds.
#[doc(hidden)]
pub fn controller_values(shared: &ControllerShared) -> ParamValues {
    shared.params.snapshot()
}
