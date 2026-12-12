//! Mandelbrot as a CLAP instrument.
//!
//! This crate is glue only: the engine, the note logic, the parameter
//! schema and the state format live in `mb_core`, the editor in `mb_editor`.
//! The adapter translates CLAP events into `mb_core::midi::EventKind` and
//! hands whole blocks to `Engine::process_block`.
//!
//! Threads (CLAP names):
//!
//! * **audio-thread**: [`Processor`] owns the [`Engine`] exclusively. It
//!   never allocates, frees, locks or blocks. It receives host events at
//!   their sample offsets, editor edits through a lock-free queue and whole
//!   restored patches through a sequence-locked mailbox.
//! * **main-thread**: [`MainThread`] answers parameter queries, saves and
//!   loads state and owns the editor window.
//! * the editor's UI thread (on X11 a thread of its own) only talks to
//!   [`Core`]: atomics, plus a mutex-protected bounded backlog that the
//!   audio thread never touches.

use clack_extensions::audio_ports::{
    AudioPortFlags, AudioPortInfo, AudioPortInfoWriter, AudioPortType, PluginAudioPorts, PluginAudioPortsImpl,
};
use clack_extensions::gui::{
    GuiApiType, GuiConfiguration, GuiResizeHints, GuiSize, HostGui, PluginGui, PluginGuiImpl, Window as ClapWindow,
};
use clack_extensions::latency::{PluginLatency, PluginLatencyImpl};
use clack_extensions::note_ports::{NoteDialect, NoteDialects, NotePortInfo, NotePortInfoWriter, PluginNotePorts, PluginNotePortsImpl};
use clack_extensions::params::{
    HostParams, ParamDisplayWriter, ParamInfo, ParamInfoFlags, ParamInfoWriter, ParamRescanFlags, PluginAudioProcessorParams,
    PluginMainThreadParams, PluginParams,
};
use clack_extensions::state::{PluginState, PluginStateImpl};
use clack_extensions::tail::{HostTail, PluginTail, PluginTailImpl, TailLength};
use clack_extensions::timer::{HostTimer, PluginTimer, PluginTimerImpl, TimerId};
use clack_plugin::events::event_types::{NoteEndEvent, ParamGestureBeginEvent, ParamGestureEndEvent, ParamValueEvent};
use clack_plugin::events::spaces::CoreEventSpace;
use clack_plugin::events::Pckn;
use clack_plugin::prelude::*;
use clack_plugin::stream::{InputStream, OutputStream};
use clack_plugin::utils::Cookie;
use mb_core::engine::{Engine, Meter, PrepareSpec, Tail};
use mb_core::midi::{decode_midi1, EventBuffer, EventKind};
use mb_core::params::{Group, ParamId, ParamValues, DESCRIPTORS, PARAM_COUNT};
use mb_core::rt::{
    edit_age, edit_epoch, settle_untaken_restore, EditAge, EditBacklog, EditEvent, EditKind, EditQueue, Pushed, RestoreMailbox,
    SharedMeter, SharedParams,
};
use mb_core::state::{PluginState as MbState, MAX_STATE_BYTES};
use mb_editor::{EditorWindow, HostHooks, HostPort, ParentWindow};
use std::cell::{Cell, RefCell};
use std::ffi::CStr;
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Capacity of the lock-free editor-to-audio queue.
const QUEUE_CAPACITY: usize = 1024;
/// Capacity of the non-real-time backlog in front of it (ADR 0002).
const BACKLOG_CAPACITY: usize = 4096;
/// Period of the main-thread service timer while the editor exists.
const TIMER_MS: u32 = 30;

/// State shared by every thread of one plugin instance. `'static`, so the
/// editor's UI thread can hold it.
pub struct Core {
    pub params: SharedParams,
    queue: EditQueue,
    /// Producer side of `queue`: serializes producers and holds, bounded,
    /// what the queue has no room for yet. Never touched by the audio thread.
    backlog: Mutex<EditBacklog>,
    mailbox: RestoreMailbox,
    /// Serializes mailbox writers (main thread only in practice).
    mailbox_writer: Mutex<()>,
    pub meter: SharedMeter,
    /// Raw host pointer for the thread-safe host calls made from the editor
    /// thread. Null once the plugin is being destroyed.
    host: AtomicPtr<()>,
    window_wants_main_thread: AtomicBool,
    active: AtomicBool,
    /// Counts audio-thread blocks, so tests and the main thread can see
    /// that processing is really happening.
    blocks: AtomicU32,
    /// Number of state restores so far. Every editor edit is tagged with the
    /// generation it was made in, so an edit that predates a restore is not
    /// applied on top of the restored patch.
    restores: AtomicU32,
    /// `blocks` as seen by the previous `enqueue`: two edits with no audio
    /// block in between mean the host is not processing.
    enqueue_blocks: AtomicU32,
    /// Editor edits rejected because the backlog was full.
    rejected: AtomicU64,
    /// Consecutive attempts at which the host refused the gesture event at
    /// the head of the editor's queue. Written by whichever thread consumes
    /// the queue (the audio thread, or the main thread while inactive).
    refused_streak: AtomicU32,
    /// Gesture events dropped because the host kept refusing them.
    refused_reports: AtomicU64,
    /// The release tail in samples, or [`TAIL_INFINITE`] while a key or the
    /// pedal holds a note. Written by the audio thread after every block;
    /// read by `clap_plugin_tail.get` on whichever thread the host uses.
    tail: AtomicU64,
}

/// After this many consecutive refusals of the gesture event at the head of
/// the editor's queue (one attempt per block or flush), the host is taken to
/// be refusing gesture reports: they are dropped and counted until one is
/// accepted again, so the edits behind them keep reaching the engine.
pub const GIVE_UP_AFTER: u32 = 16;

/// [`Core::tail`] while notes are held.
const TAIL_INFINITE: u64 = u64::MAX;

fn tail_word(tail: Tail) -> u64 {
    match tail {
        Tail::Infinite => TAIL_INFINITE,
        Tail::Samples(n) => n.min(TAIL_INFINITE - 1),
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Core {
    /// A core with no host attached (host calls become no-ops). Used by the
    /// adapter's own tests of the editor-to-audio path.
    #[doc(hidden)]
    pub fn detached() -> Core {
        Core::with_host_ptr(std::ptr::null_mut())
    }

    fn new(host: &HostSharedHandle) -> Core {
        Core::with_host_ptr(std::ptr::from_ref(host.as_raw()).cast::<()>().cast_mut())
    }

    fn with_host_ptr(host: *mut ()) -> Core {
        Core {
            params: SharedParams::default(),
            queue: EditQueue::new(QUEUE_CAPACITY),
            backlog: Mutex::new(EditBacklog::new(BACKLOG_CAPACITY)),
            mailbox: RestoreMailbox::default(),
            mailbox_writer: Mutex::new(()),
            meter: SharedMeter::default(),
            host: AtomicPtr::new(host),
            window_wants_main_thread: AtomicBool::new(false),
            active: AtomicBool::new(false),
            blocks: AtomicU32::new(0),
            restores: AtomicU32::new(0),
            enqueue_blocks: AtomicU32::new(u32::MAX),
            rejected: AtomicU64::new(0),
            refused_streak: AtomicU32::new(0),
            refused_reports: AtomicU64::new(0),
            tail: AtomicU64::new(0),
        }
    }

    /// Runs `f` with a shared host handle if the plugin is still alive.
    fn with_host<R>(&self, f: impl FnOnce(&HostSharedHandle) -> R) -> Option<R> {
        let ptr = NonNull::new(self.host.load(Ordering::Acquire))?;
        // SAFETY: the pointer was taken from the host handle given to this
        // instance and stays valid until `clap_plugin.destroy`. It is set to
        // null in `MainThread::drop`, after the editor window (the only
        // other thread that calls this) has been closed, so a non-null
        // value read here is still valid. Only functions that CLAP marks
        // thread-safe are called through the handle.
        let handle = unsafe { HostSharedHandle::from_raw(ptr.cast()) };
        Some(f(&handle))
    }

    /// Asks the host for a main-thread callback (thread-safe in CLAP).
    fn wake_main_thread(&self) {
        self.with_host(|h| h.request_callback());
    }

    /// Queues an editor event for the audio thread, in order. Returns what
    /// the bounded backlog did with it.
    fn enqueue(&self, event: EditEvent) -> Pushed {
        let pushed = self.queue_only(event);
        self.wake_if_stalled();
        pushed
    }

    /// The queueing half of [`enqueue`](Self::enqueue): never calls the host.
    fn queue_only(&self, event: EditEvent) -> Pushed {
        let mut backlog = lock(&self.backlog);
        backlog.pump(&self.queue);
        let pushed = backlog.push(event);
        backlog.pump(&self.queue);
        drop(backlog);
        if pushed == Pushed::Rejected {
            self.rejected.fetch_add(1, Ordering::Relaxed);
        }
        pushed
    }

    /// The other half: asks the host to flush if nobody is going to take
    /// the queued edits otherwise.
    fn wake_if_stalled(&self) {
        // If audio is not running the host has to be asked to flush: when the
        // plugin is inactive, and also when it is active but the host is not
        // calling `process`, which shows as two edits with no audio block in
        // between.
        let blocks = self.blocks.load(Ordering::Relaxed);
        let stalled = self.enqueue_blocks.swap(blocks, Ordering::Relaxed) == blocks;
        if stalled || !self.active.load(Ordering::Relaxed) {
            self.wake_main_thread();
        }
    }

    /// Bookkeeping for a report offered to the host from the head of the
    /// editor's queue (a gesture event; on the main thread also a value).
    /// `true`: pop it and go on (it was taken, or the host has refused such
    /// reports [`GIVE_UP_AFTER`] times in a row and this one is dropped and
    /// counted).
    /// `false`: leave it at the head of the queue, with everything behind
    /// it, and offer it again next time, so a gesture is not left open on a
    /// host whose queue was only full for a while.
    fn host_took(&self, accepted: bool) -> bool {
        if accepted {
            self.refused_streak.store(0, Ordering::Relaxed);
            return true;
        }
        let streak = self.refused_streak.load(Ordering::Relaxed).saturating_add(1);
        self.refused_streak.store(streak, Ordering::Relaxed);
        if streak < GIVE_UP_AFTER {
            return false;
        }
        self.refused_reports.fetch_add(1, Ordering::Relaxed);
        true
    }

    /// The generation tag for edits made now.
    fn epoch(&self) -> u8 {
        edit_epoch(self.restores.load(Ordering::Acquire))
    }

    /// Moves backlog entries into the queue as room appears. Called by the
    /// main-thread service (timer or `on_main_thread`) and by every enqueue.
    #[doc(hidden)]
    pub fn pump_backlog(&self) {
        lock(&self.backlog).pump(&self.queue);
    }

    fn has_pending_edits(&self) -> bool {
        !self.queue.is_empty() || !lock(&self.backlog).is_empty()
    }

    /// Number of audio blocks processed so far.
    pub fn blocks_processed(&self) -> u32 {
        self.blocks.load(Ordering::Relaxed)
    }

    /// Number of state restores so far.
    pub fn restores(&self) -> u32 {
        self.restores.load(Ordering::Acquire)
    }

    /// Makes `values` the patch (a validated state restore): a new
    /// generation first, so every editor edit made before this point is
    /// older than the restored patch and cannot land on it; then the values
    /// the host reads back; then the mailbox for the audio thread.
    /// Non-real-time threads only.
    #[doc(hidden)]
    pub fn post_restore(&self, values: &ParamValues) {
        let writer = lock(&self.mailbox_writer);
        let restores = self.restores.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        self.params.set_all(values);
        self.mailbox.post(values, restores);
        drop(writer);
    }
}

/// Audio thread: applies a restored patch posted by [`Core::post_restore`],
/// if there is a new one, and returns the restore generation the engine
/// now holds.
#[doc(hidden)]
pub fn apply_restore(core: &Core, engine: &mut Engine, seen: &mut u32, epoch: &mut u8) {
    if let Some((values, restores)) = core.mailbox.take(seen) {
        engine.restore(&values);
        *epoch = edit_epoch(restores);
        // The audio thread may have published automation of the previous
        // patch after the main thread published the restored one (the two
        // are not ordered). From here on the store holds what the engine
        // holds; edits made after the restore are still queued and are
        // written back as they are applied.
        core.params.set_all(engine.values());
    }
}

/// Deactivation, main thread, audio stopped: republishes a restore the audio
/// thread never took (`seen` is what it took last).
#[doc(hidden)]
pub fn settle_restore(core: &Core, seen: &mut u32) {
    let _writer = lock(&core.mailbox_writer);
    settle_untaken_restore(&core.mailbox, &core.params, seen);
}

/// The editor's port into this instance.
struct Port(Arc<Core>);

impl HostPort for Port {
    fn param(&self, id: ParamId) -> f64 {
        self.0.params.get(id)
    }
    fn begin(&self, id: ParamId) -> bool {
        self.0.enqueue(EditEvent { kind: EditKind::Begin, id, value: 0.0, epoch: self.0.epoch() }) != Pushed::Rejected
    }
    fn set(&self, id: ParamId, plain: f64) {
        let Some(plain) = id.desc().sanitize_plain(plain) else { return };
        {
            // Serialized with state loading (`post_restore` holds the same
            // lock; neither is the audio thread): an edit is made wholly
            // before a restore, which then replaces it in the store and
            // makes it stale in the queue, or wholly after it.
            let _ordered = lock(&self.0.mailbox_writer);
            let epoch = self.0.epoch();
            // Published before it is queued, so it is visible to `get_value`
            // and state saving at once, and so that whatever the audio
            // thread writes when it takes the edit (or a later host event)
            // comes after this write, never before it.
            let previous = self.0.params.get(id);
            self.0.params.set(id, plain);
            if self.0.queue_only(EditEvent { kind: EditKind::Value, id, value: plain, epoch }) == Pushed::Rejected {
                // Not queued (the backlog is full): the edit did not happen.
                // Unless the audio thread published another value meanwhile.
                self.0.params.replace_if(id, plain, previous);
            }
        }
        // The host is called without the lock.
        self.0.wake_if_stalled();
    }
    fn end(&self, id: ParamId) {
        self.0.enqueue(EditEvent { kind: EditKind::End, id, value: 0.0, epoch: self.0.epoch() });
    }
    fn meter(&self) -> Option<Option<(Meter, u32)>> {
        Some(self.0.meter.take())
    }
    fn restore_generation(&self) -> u32 {
        self.0.restores()
    }
    fn rejected_edits(&self) -> u64 {
        self.0.rejected.load(Ordering::Relaxed)
    }
    fn refused_reports(&self) -> u64 {
        self.0.refused_reports.load(Ordering::Relaxed)
    }
}

/// The editor port of an instance (what the editor window is given).
#[doc(hidden)]
pub fn editor_port(core: &Arc<Core>) -> Arc<dyn HostPort> {
    Arc::new(Port(core.clone()))
}

/// The plugin type registered with CLAP.
pub struct Mandelbrot;

impl Plugin for Mandelbrot {
    type AudioProcessor<'a> = Processor<'a>;
    type Shared<'a> = Shared<'a>;
    type MainThread<'a> = MainThread<'a>;

    fn declare_extensions(builder: &mut PluginExtensions<Self>, _shared: Option<&Shared<'_>>) {
        builder
            .register::<PluginAudioPorts>()
            .register::<PluginNotePorts>()
            .register::<PluginParams>()
            .register::<PluginState>()
            .register::<PluginLatency>()
            .register::<PluginTail>()
            .register::<PluginGui>()
            .register::<PluginTimer>();
    }
}

impl DefaultPluginFactory for Mandelbrot {
    fn get_descriptor() -> PluginDescriptor {
        use clack_plugin::plugin::features::*;
        PluginDescriptor::new(mb_core::CLAP_ID, mb_core::PRODUCT_NAME)
            .with_vendor(mb_core::VENDOR)
            .with_url(mb_core::URL)
            .with_version(mb_core::VERSION)
            .with_description(mb_core::DESCRIPTION)
            .with_features([INSTRUMENT, SYNTHESIZER, STEREO])
    }

    fn new_shared(host: HostSharedHandle<'_>) -> Result<Shared<'_>, PluginError> {
        Ok(Shared { core: Arc::new(Core::new(&host)), host })
    }

    fn new_main_thread<'a>(host: HostMainThreadHandle<'a>, shared: &'a Shared<'a>) -> Result<MainThread<'a>, PluginError> {
        Ok(MainThread { shared, host, gui: RefCell::new(Gui::default()), timer: Cell::new(None), service_blocks: Cell::new(u32::MAX) })
    }
}

/// Thread-safe part of an instance.
pub struct Shared<'a> {
    host: HostSharedHandle<'a>,
    pub core: Arc<Core>,
}

impl<'a> PluginShared<'a> for Shared<'a> {}

// ---------------------------------------------------------------------------
// Audio thread
// ---------------------------------------------------------------------------

/// Audio-thread half of an instance.
pub struct Processor<'a> {
    engine: Engine,
    /// The block's events, translated. Allocated at activation.
    events: EventBuffer,
    shared: &'a Shared<'a>,
    host: HostAudioProcessorHandle<'a>,
    restore_seen: u32,
    /// Restore generation of the patch the engine holds.
    epoch: u8,
    /// Parameters whose value still has to be reported to the host because
    /// its output queue was full.
    renotify: [bool; PARAM_COUNT],
    tail_infinite: bool,
}

fn clap_id(id: ParamId) -> ClapId {
    ClapId::new(id.id())
}

fn param_of(id: Option<ClapId>) -> Option<ParamId> {
    ParamId::from_id(id?.get())
}

/// Translates one CLAP input event and appends it to `buffer`. Parameter
/// values are also published to `params` (what the host reads back).
/// Unsupported event types are skipped; malformed note addresses and
/// non-finite values are counted and dropped. Audio-thread safe.
#[doc(hidden)]
pub fn translate(event: &UnknownEvent, buffer: &mut EventBuffer, params: &SharedParams) {
    let time = event.header().time();
    match event.as_core_event() {
        Some(CoreEventSpace::NoteOn(e)) => {
            let raw = e.as_raw();
            // One note port (index 0); the wildcard is accepted for it.
            if raw.port_index > 0 {
                buffer.count_malformed();
            } else {
                buffer.push_checked(time, EventKind::note_on(raw.channel as i32, raw.key as i32, raw.note_id, raw.velocity));
            }
        }
        Some(CoreEventSpace::NoteOff(e)) => {
            let raw = e.as_raw();
            if raw.port_index > 0 {
                buffer.count_malformed();
            } else {
                buffer.push_checked(time, EventKind::note_off(raw.channel as i32, raw.key as i32, raw.note_id));
            }
        }
        Some(CoreEventSpace::NoteChoke(e)) => {
            let raw = e.as_raw();
            if raw.port_index > 0 {
                buffer.count_malformed();
            } else {
                buffer.push_checked(time, EventKind::note_choke(raw.channel as i32, raw.key as i32, raw.note_id));
            }
        }
        Some(CoreEventSpace::Midi(e)) => {
            // MIDI the instrument does not implement (other controllers,
            // aftertouch, program change) is ignored by design, not counted.
            if e.port_index() == 0 {
                if let Some(kind) = decode_midi1(e.data()) {
                    buffer.push(time, kind);
                }
            }
        }
        Some(CoreEventSpace::ParamValue(e)) => {
            if let Some(id) = param_of(e.param_id()) {
                match id.desc().sanitize_plain(e.value()) {
                    Some(plain) => {
                        params.set(id, plain);
                        buffer.push(time, EventKind::Param { id, plain });
                    }
                    None => buffer.count_malformed(),
                }
            }
        }
        _ => {}
    }
}

impl Processor<'_> {
    /// Applies a restored patch posted by the main thread, if any.
    fn take_restore(&mut self) {
        apply_restore(&self.shared.core, &mut self.engine, &mut self.restore_seen, &mut self.epoch);
    }

    fn publish(&mut self) {
        let core = &self.shared.core;
        core.meter.publish(&self.engine.take_meter());
        core.blocks.fetch_add(1, Ordering::Relaxed);
        let tail = self.engine.tail();
        core.tail.store(tail_word(tail), Ordering::Relaxed);
        let infinite = tail == Tail::Infinite;
        if infinite != self.tail_infinite {
            self.tail_infinite = infinite;
            if let Some(ext) = self.host.get_extension::<HostTail>() {
                ext.changed(&mut self.host);
            }
        }
    }

    /// Reports ended notes to the host. One the host's queue refuses stays
    /// queued in the engine for the next block.
    fn report_note_ends(&mut self, out: &mut OutputEvents) {
        self.engine.drain_note_ends(|end| {
            let pckn = Pckn::from_raw(0, end.channel as i16, end.key as i16, end.note_id);
            out.try_push(NoteEndEvent::new(end.offset, pckn)).is_ok()
        });
    }
}

/// Moves editor edits from the lock-free queue into the engine and reports
/// each one to the host as a standard output event (gesture begin, value,
/// gesture end) at time 0 of the block. `epoch` is the restore generation of
/// the patch the engine holds: values edited before that restore are
/// dropped (the restored patch is newer), values edited after a restore
/// that has not arrived yet stay queued until it has. Gesture begin/end
/// always reach the host, so no gesture stays open there. Audio-thread
/// safe: no allocation, no locks.
#[doc(hidden)]
pub fn drain_editor(core: &Core, engine: &mut Engine, epoch: u8, renotify: &mut [bool; PARAM_COUNT], out: &mut OutputEvents) {
    // Values the host's queue refused last time go first, so they stay
    // ahead of the gesture end that follows them in the editor's queue.
    for i in 0..PARAM_COUNT {
        if renotify[i] {
            let id = ParamId::ALL[i];
            if out.try_push(ParamValueEvent::new(0, clap_id(id), Pckn::match_all(), engine.values().get(id))).is_ok() {
                renotify[i] = false;
            }
        }
    }
    while let Some(e) = core.queue.peek() {
        let age = edit_age(e.epoch, epoch);
        if age == EditAge::Ahead {
            break;
        }
        match e.kind {
            EditKind::Begin | EditKind::End => {
                let pushed = if e.kind == EditKind::Begin {
                    out.try_push(ParamGestureBeginEvent::new(0, clap_id(e.id)))
                } else {
                    out.try_push(ParamGestureEndEvent::new(0, clap_id(e.id)))
                };
                if !core.host_took(pushed.is_ok()) {
                    break;
                }
                let _ = core.queue.pop();
            }
            EditKind::Value => {
                let _ = core.queue.pop();
                if age == EditAge::Stale {
                    continue;
                }
                engine.set_param(e.id, e.value);
                // What the host reads back and what a saved state holds is
                // what the engine plays, whatever else wrote in between.
                let applied = engine.values().get(e.id);
                core.params.set(e.id, applied);
                if out.try_push(ParamValueEvent::new(0, clap_id(e.id), Pckn::match_all(), applied)).is_err() {
                    // The host's queue is full. The engine already has the
                    // value; report it again next block.
                    renotify[e.id.index()] = true;
                }
            }
        }
    }
}

impl<'a> PluginAudioProcessor<'a, Shared<'a>, MainThread<'a>> for Processor<'a> {
    fn activate(
        host: HostAudioProcessorHandle<'a>,
        _main_thread: &MainThread<'a>,
        shared: &'a Shared<'a>,
        config: PluginAudioConfiguration,
    ) -> Result<Self, PluginError> {
        let spec = PrepareSpec { sample_rate: config.sample_rate, max_block: config.max_frames_count as usize };
        let values = shared.core.params.snapshot();
        // Unsupported sample rates and block sizes are refused here.
        let engine = Engine::new(spec, &values)?;
        // Anything posted before activation is already in `values`.
        let mut restore_seen = 0;
        shared.core.mailbox.skip(&mut restore_seen);
        // Activation and state loading both happen on the main thread, so
        // this is exactly the generation of `values`.
        let epoch = shared.core.epoch();
        shared.core.active.store(true, Ordering::Release);
        shared.core.tail.store(tail_word(engine.tail()), Ordering::Relaxed);
        let tail_infinite = engine.tail() == Tail::Infinite;
        Ok(Processor {
            engine,
            events: EventBuffer::new(),
            shared,
            host,
            restore_seen,
            epoch,
            renotify: [false; PARAM_COUNT],
            tail_infinite,
        })
    }

    fn deactivate(mut self, _main_thread: &MainThread<'a>) {
        // The audio thread has stopped. A restore it never took is
        // republished, so the next activation starts from it (see
        // `settle_untaken_restore`).
        settle_restore(&self.shared.core, &mut self.restore_seen);
        self.shared.core.active.store(false, Ordering::Release);
    }

    fn reset(&mut self) {
        self.engine.reset();
    }

    fn process(&mut self, _process: Process, mut audio: Audio, events: Events) -> Result<ProcessStatus, PluginError> {
        self.take_restore();
        // Editor edits first, host events after: a host event at the same
        // position wins.
        drain_editor(&self.shared.core, &mut self.engine, self.epoch, &mut self.renotify, events.output);

        self.events.clear();
        for event in events.input.iter() {
            translate(event, &mut self.events, &self.shared.core.params);
        }

        // One stereo 32-bit output and nothing else.
        let mut port = audio.output_port(0).ok_or(PluginError::Message("no main audio output"))?;
        let mut channels = port.channels()?.into_f32().ok_or(PluginError::Message("only 32-bit float audio is supported"))?;
        if channels.channel_count() != 2 {
            return Err(PluginError::Message("only a stereo output is supported"));
        }
        let (mut first, mut second) = channels.split_at_mut(1);
        let (Some(left), Some(right)) = (first.channel_mut(0), second.channel_mut(0)) else {
            return Err(PluginError::Message("stereo output buffers are missing"));
        };
        self.engine.process_block(&self.events, left, right);
        self.report_note_ends(events.output);
        self.publish();
        // Never `Sleep`: the LFOs run on the sample clock through silence,
        // and a host that stopped calling would stop them.
        Ok(ProcessStatus::Continue)
    }
}

impl PluginAudioProcessorParams for Processor<'_> {
    fn flush(&mut self, input: &InputEvents, output: &mut OutputEvents) {
        self.take_restore();
        drain_editor(&self.shared.core, &mut self.engine, self.epoch, &mut self.renotify, output);
        // A flush carries no audio: its events are applied as a block of zero frames.
        self.events.clear();
        for event in input.iter() {
            translate(event, &mut self.events, &self.shared.core.params);
        }
        self.engine.process_block(&self.events, &mut [], &mut []);
        self.report_note_ends(output);
        self.shared.core.tail.store(tail_word(self.engine.tail()), Ordering::Relaxed);
    }
}

impl PluginTailImpl for Processor<'_> {
    /// CLAP lets a host ask this on its main thread while the audio thread
    /// is processing, so it reads a published word, never the engine.
    fn get(&self) -> TailLength {
        match self.shared.core.tail.load(Ordering::Relaxed) {
            TAIL_INFINITE => TailLength::Infinite,
            n => TailLength::Finite(n.min(i32::MAX as u64 - 1) as u32),
        }
    }
}

// ---------------------------------------------------------------------------
// Main thread
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Gui {
    created: bool,
    scale: f64,
    /// Physical size requested by the host or the default.
    size: Option<(u32, u32)>,
    window: Option<Rc<EditorWindow>>,
}

impl Gui {
    fn scale(&self) -> f64 {
        if self.scale > 0.0 {
            self.scale
        } else {
            1.0
        }
    }

    fn default_size(&self) -> (u32, u32) {
        let s = self.scale();
        ((mb_editor::INITIAL_SIZE.0 as f64 * s).round() as u32, (mb_editor::INITIAL_SIZE.1 as f64 * s).round() as u32)
    }

    fn limits(&self) -> ((u32, u32), (u32, u32)) {
        let s = self.scale();
        let px = |v: u32| (v as f64 * s).round() as u32;
        ((px(mb_editor::MIN_SIZE.0), px(mb_editor::MIN_SIZE.1)), (px(mb_editor::MAX_SIZE.0), px(mb_editor::MAX_SIZE.1)))
    }
}

/// Main-thread half of an instance.
pub struct MainThread<'a> {
    shared: &'a Shared<'a>,
    host: HostMainThreadHandle<'a>,
    gui: RefCell<Gui>,
    timer: Cell<Option<TimerId>>,
    /// `Core::blocks` at the previous `service`.
    service_blocks: Cell<u32>,
}

impl MainThread<'_> {
    /// Work that has to happen on the host's main thread: window servicing
    /// (X11) and flush requests.
    fn service(&self) {
        let core = &self.shared.core;
        if core.window_wants_main_thread.swap(false, Ordering::AcqRel) {
            // No borrow is held across the call: the window may ask the host
            // for a resize, and a host may answer that synchronously.
            let window = self.gui.try_borrow().ok().and_then(|gui| gui.window.clone());
            if let Some(w) = window {
                w.host_main_thread_callback();
            }
        }
        core.pump_backlog();
        // Edits are waiting and no audio block ran since the last service:
        // the host is not processing (inactive, asleep or stopped), so it
        // has to be asked to flush. While it is processing, `process`
        // delivers them and nothing is requested.
        let blocks = core.blocks.load(Ordering::Relaxed);
        let stalled = self.service_blocks.replace(blocks) == blocks;
        if core.has_pending_edits() && (stalled || !core.active.load(Ordering::Acquire)) {
            if let Some(ext) = self.host.get_extension::<HostParams>() {
                ext.request_flush(&self.shared.host);
            }
        }
    }

    fn close_window(&self) {
        // Dropping the last reference closes the window.
        let window = self.gui.borrow_mut().window.take();
        drop(window);
    }

    fn stop_timer(&self) {
        if let Some(id) = self.timer.take() {
            if let Some(ext) = self.host.get_extension::<HostTimer>() {
                let _ = ext.unregister_timer(&self.host, id);
            }
        }
    }
}

impl<'a> PluginMainThread<'a, Shared<'a>> for MainThread<'a> {
    fn on_main_thread(&self) {
        self.service();
    }
}

impl Drop for MainThread<'_> {
    fn drop(&mut self) {
        // Close the editor (and its thread) first, then forbid host calls.
        self.close_window();
        self.stop_timer();
        self.shared.core.host.store(std::ptr::null_mut(), Ordering::Release);
    }
}

impl PluginAudioPortsImpl for MainThread<'_> {
    fn count(&self, is_input: bool) -> u32 {
        // An instrument: no audio input, one stereo output.
        if is_input {
            0
        } else {
            1
        }
    }

    fn get(&self, index: u32, is_input: bool, writer: &mut AudioPortInfoWriter) {
        if index != 0 || is_input {
            return;
        }
        writer.set(&AudioPortInfo {
            id: ClapId::new(0),
            name: b"Output",
            channel_count: 2,
            flags: AudioPortFlags::IS_MAIN,
            port_type: Some(AudioPortType::STEREO),
            in_place_pair: None,
        });
    }
}

impl PluginNotePortsImpl for MainThread<'_> {
    fn count(&self, is_input: bool) -> u32 {
        // One note input, no note output.
        if is_input {
            1
        } else {
            0
        }
    }

    fn get(&self, index: u32, is_input: bool, writer: &mut NotePortInfoWriter) {
        if index != 0 || !is_input {
            return;
        }
        // CLAP notes (with note IDs) are preferred; plain MIDI 1.0 is
        // accepted too, and is how hosts deliver bend and pedals.
        writer.set(&NotePortInfo {
            id: ClapId::new(0),
            name: b"Notes",
            supported_dialects: NoteDialects::CLAP | NoteDialects::MIDI,
            preferred_dialect: Some(NoteDialect::Clap),
        });
    }
}

impl PluginLatencyImpl for MainThread<'_> {
    fn get(&self) -> u32 {
        // No look-ahead anywhere.
        0
    }
}

fn module_of(group: Group) -> &'static [u8] {
    match group {
        Group::Tree => b"Tree",
        Group::Output => b"Output",
        Group::Envelope => b"Envelope",
        Group::Velocity => b"Velocity",
        Group::Motion => b"Motion",
    }
}

impl PluginMainThreadParams for MainThread<'_> {
    fn count(&self) -> u32 {
        PARAM_COUNT as u32
    }

    fn get_info(&self, param_index: u32, info: &mut ParamInfoWriter) {
        let Some(d) = DESCRIPTORS.get(param_index as usize) else { return };
        let mut flags = ParamInfoFlags::empty();
        if d.automatable {
            flags |= ParamInfoFlags::IS_AUTOMATABLE;
        }
        info.set(&ParamInfo {
            id: clap_id(d.id),
            flags,
            cookie: Cookie::empty(),
            name: d.label.as_bytes(),
            module: module_of(d.group),
            min_value: d.min,
            max_value: d.max,
            default_value: d.default,
        });
    }

    fn get_value(&self, param_id: ClapId) -> Option<f64> {
        let id = ParamId::from_id(param_id.get())?;
        Some(self.shared.core.params.get(id))
    }

    fn value_to_text(&self, param_id: ClapId, value: f64, writer: &mut ParamDisplayWriter) -> std::fmt::Result {
        let id = ParamId::from_id(param_id.get()).ok_or(std::fmt::Error)?;
        if !value.is_finite() {
            return Err(std::fmt::Error);
        }
        writer.write_str(&id.desc().format_plain(value))
    }

    fn text_to_value(&self, param_id: ClapId, text: &CStr) -> Option<f64> {
        let id = ParamId::from_id(param_id.get())?;
        id.desc().parse_plain(text.to_str().ok()?)
    }

    /// Flush while the plugin is not processing: host values go straight to
    /// the shared store, editor edits are reported to the host.
    fn flush(&self, input: &InputEvents, output: &mut OutputEvents) {
        main_thread_flush(&self.shared.core, input, output);
    }
}

/// The main thread's flush while the plugin is inactive: the editor's queued
/// edits are reported to the host (and are what the store holds), then the
/// host's values are written to the store.
#[doc(hidden)]
pub fn main_thread_flush(core: &Core, input: &InputEvents, output: &mut OutputEvents) {
    // Main thread, like state loading: the current generation is exact.
    let epoch = core.epoch();
    loop {
        core.pump_backlog();
        let Some(e) = core.queue.peek() else { break };
        let id = clap_id(e.id);
        match e.kind {
            EditKind::Begin | EditKind::End => {
                let pushed = if e.kind == EditKind::Begin {
                    output.try_push(ParamGestureBeginEvent::new(0, id))
                } else {
                    output.try_push(ParamGestureEndEvent::new(0, id))
                };
                if !core.host_took(pushed.is_ok()) {
                    break;
                }
            }
            // An edit that predates a state restore is superseded by it.
            EditKind::Value if e.epoch != epoch => {}
            EditKind::Value => {
                // The store has it already (`Port::set`), unless a restore
                // that was settled at deactivation overwrote it: the edit is
                // newer than that restore.
                core.params.set(e.id, e.value);
                let pushed = output.try_push(ParamValueEvent::new(0, id, Pckn::match_all(), e.value));
                if !core.host_took(pushed.is_ok()) {
                    // The host's queue is full: this value and what follows
                    // stay queued for the next flush or block, in order.
                    break;
                }
            }
        }
        let _ = core.queue.pop();
    }
    for event in input.iter() {
        if let Some(CoreEventSpace::ParamValue(e)) = event.as_core_event() {
            if let Some(id) = param_of(e.param_id()) {
                if let Some(plain) = id.desc().sanitize_plain(e.value()) {
                    core.params.set(id, plain);
                }
            }
        }
    }
}

impl PluginStateImpl for MainThread<'_> {
    fn save(&self, output: &mut OutputStream) -> Result<(), PluginError> {
        // The shared store is the patch: it includes host automation and
        // editor edits whether or not audio is running.
        output.write_all(&MbState::new(self.shared.core.params.snapshot()).to_bytes())?;
        Ok(())
    }

    fn load(&self, input: &mut InputStream) -> Result<(), PluginError> {
        // Bounded read: one byte past the limit is enough to know it is too big.
        let mut bytes = Vec::new();
        input.take(MAX_STATE_BYTES as u64 + 1).read_to_end(&mut bytes)?;
        // Validate completely before touching anything.
        let state = MbState::from_bytes(&bytes)?;
        self.shared.core.post_restore(&state.params);
        // Parameter values changed without the host asking for it: CLAP
        // requires the plugin to tell the host to re-read them.
        if let Some(ext) = self.host.get_extension::<HostParams>() {
            ext.rescan(&self.host, ParamRescanFlags::VALUES);
        }
        Ok(())
    }
}

impl PluginTimerImpl for MainThread<'_> {
    fn on_timer(&self, timer_id: TimerId) {
        if self.timer.get() == Some(timer_id) {
            self.service();
        }
    }
}

fn platform_api() -> Option<GuiApiType<'static>> {
    if cfg!(target_os = "linux") {
        Some(GuiApiType::X11)
    } else if cfg!(target_os = "windows") {
        Some(GuiApiType::WIN32)
    } else {
        None
    }
}

impl PluginGuiImpl for MainThread<'_> {
    fn is_api_supported(&self, configuration: GuiConfiguration) -> bool {
        // Embedded only: a floating editor would need its own top-level
        // window and event loop, which this plugin does not create.
        !configuration.is_floating && Some(configuration.api_type) == platform_api()
    }

    fn get_preferred_api(&self) -> Option<GuiConfiguration<'_>> {
        platform_api().map(|api_type| GuiConfiguration { api_type, is_floating: false })
    }

    fn create(&self, configuration: GuiConfiguration) -> Result<(), PluginError> {
        if !self.is_api_supported(configuration) {
            return Err(PluginError::Message("unsupported GUI configuration"));
        }
        let mut gui = self.gui.borrow_mut();
        if gui.created {
            return Err(PluginError::Message("GUI already created"));
        }
        gui.created = true;
        gui.size = None;
        drop(gui);
        // Without timer support the window is still serviced through
        // `request_callback` / `on_main_thread`.
        if self.timer.get().is_none() {
            if let Some(ext) = self.host.get_extension::<HostTimer>() {
                self.timer.set(ext.register_timer(&self.host, TIMER_MS).ok());
            }
        }
        Ok(())
    }

    fn destroy(&self) {
        self.close_window();
        self.stop_timer();
        let mut gui = self.gui.borrow_mut();
        gui.created = false;
        gui.size = None;
    }

    fn set_scale(&self, scale: f64) -> Result<(), PluginError> {
        if !(scale.is_finite() && (0.25..=8.0).contains(&scale)) {
            return Err(PluginError::Message("unsupported scale"));
        }
        self.gui.borrow_mut().scale = scale;
        Ok(())
    }

    fn get_size(&self) -> Option<GuiSize> {
        let gui = self.gui.borrow();
        if !gui.created {
            return None;
        }
        let (width, height) = gui.window.as_ref().and_then(|w| w.size()).or(gui.size).unwrap_or_else(|| gui.default_size());
        Some(GuiSize { width, height })
    }

    fn can_resize(&self) -> bool {
        true
    }

    fn get_resize_hints(&self) -> Option<GuiResizeHints> {
        Some(GuiResizeHints {
            can_resize_horizontally: true,
            can_resize_vertically: true,
            strategy: clack_extensions::gui::AspectRatioStrategy::Disregard,
        })
    }

    fn adjust_size(&self, size: GuiSize) -> Option<GuiSize> {
        let gui = self.gui.borrow();
        let (min, max) = gui.limits();
        Some(GuiSize { width: size.width.clamp(min.0, max.0), height: size.height.clamp(min.1, max.1) })
    }

    fn set_size(&self, size: GuiSize) -> Result<(), PluginError> {
        let mut gui = self.gui.borrow_mut();
        if !gui.created {
            return Err(PluginError::Message("GUI not created"));
        }
        let (min, max) = gui.limits();
        if size.width < min.0 || size.height < min.1 || size.width > max.0 || size.height > max.1 {
            return Err(PluginError::Message("size outside the supported range"));
        }
        gui.size = Some((size.width, size.height));
        if let Some(w) = &gui.window {
            w.resize(size.width, size.height).map_err(|_| PluginError::Message("resize failed"))?;
        }
        Ok(())
    }

    fn set_parent(&self, window: ClapWindow) -> Result<(), PluginError> {
        let parent = if let Some(id) = window.as_x11_handle() {
            // The CLAP X11 handle is a C `unsigned long`: 64 bits on Linux, 32 on
            // Windows (where this arm is never taken but still compiles).
            #[allow(clippy::unnecessary_cast)]
            ParentWindow::X11(id as u32)
        } else if let Some(hwnd) = window.as_win32_hwnd() {
            ParentWindow::Win32(hwnd as isize)
        } else {
            return Err(PluginError::Message("unsupported parent window type"));
        };
        let mut gui = self.gui.borrow_mut();
        if !gui.created {
            return Err(PluginError::Message("GUI not created"));
        }
        if gui.window.is_some() {
            return Err(PluginError::Message("parent already set"));
        }
        let size = gui.size.unwrap_or_else(|| gui.default_size());
        let core = self.shared.core.clone();
        let wake = core.clone();
        let resize = core.clone();
        let hooks = HostHooks {
            call_main_thread: Some(Box::new(move || {
                wake.window_wants_main_thread.store(true, Ordering::Release);
                wake.wake_main_thread();
            })),
            request_resize: Some(Box::new(move |w, h| {
                resize
                    .with_host(|host| match host.get_extension::<HostGui>() {
                        Some(ext) => ext.request_resize(host, w, h).is_ok(),
                        None => false,
                    })
                    .unwrap_or(false)
            })),
            destroyed: None,
        };
        let fallback = (gui.scale > 0.0).then_some(gui.scale);
        let window = EditorWindow::open(parent, size, false, fallback, Arc::new(Port(core.clone())), hooks)
            .map_err(|e| PluginError::Error(format!("could not create the editor window: {e}").into()))?;
        gui.window = Some(Rc::new(window));
        Ok(())
    }

    fn set_transient(&self, _window: ClapWindow) -> Result<(), PluginError> {
        Err(PluginError::Message("floating windows are not supported"))
    }

    fn show(&self) -> Result<(), PluginError> {
        match &self.gui.borrow().window {
            Some(w) => w.show().map_err(|_| PluginError::Message("show failed")),
            None => Err(PluginError::Message("no editor window")),
        }
    }

    fn hide(&self) -> Result<(), PluginError> {
        match &self.gui.borrow().window {
            Some(w) => w.hide().map_err(|_| PluginError::Message("hide failed")),
            None => Err(PluginError::Message("no editor window")),
        }
    }
}

clack_export_entry!(SinglePluginEntry<Mandelbrot>);
