//! The editor's only connection to the plugin: a thread-safe control and
//! telemetry port implemented by each adapter.

use mb_core::engine::Meter;
use mb_core::params::{ParamId, ParamValues};
use mb_core::rt::{SharedMeter, SharedParams};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex;

/// What the editor may ask of the plugin it belongs to.
///
/// Every method may be called from the editor's UI thread, which on X11 is
/// not the host's main thread, so implementations must be thread-safe and
/// must only *enqueue* work that has thread requirements (host callbacks,
/// audio-thread delivery).
pub trait HostPort: Send + Sync {
    /// Current plain value as the plugin knows it, including changes that
    /// came from host automation or a state restore.
    fn param(&self, id: ParamId) -> f64;
    /// The user starts changing `id` in the editor. `false`: the plugin
    /// cannot take the gesture right now (its edit queue is full); the
    /// editor must not send values or an end for it.
    fn begin(&self, id: ParamId) -> bool;
    /// New plain value from the editor, inside a begun gesture.
    fn set(&self, id: ParamId, plain: f64);
    /// The gesture is complete.
    fn end(&self, id: ParamId);
    /// Real measurements from the audio thread and their publish counter.
    /// `None`: this instance has no telemetry path to the editor (the editor
    /// says so). `Some(None)`: there is one, but no complete reading this
    /// time (the audio thread was in the middle of publishing); nothing new
    /// to show. The editor never invents meter data.
    fn meter(&self) -> Option<Option<(Meter, u32)>>;
    /// Number of host state restores so far. A change means every value may
    /// have been replaced: an open drag is abandoned.
    fn restore_generation(&self) -> u32;
    /// Editor edits the plugin had to reject because its queue was full.
    fn rejected_edits(&self) -> u64;
    /// Reports of editor edits (gesture begin and end) the plugin dropped
    /// because the host kept refusing them. The edits themselves were applied.
    fn refused_reports(&self) -> u64 {
        0
    }
    /// The editor finished a frame and holds no lock. An adapter that has
    /// to call the host from the editor's thread does it here, never from
    /// inside `begin`/`set`/`end`: a host may call straight back into the
    /// plugin from its own callback.
    fn frame_done(&self) {}
}

/// One call the editor made on its port.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PortEvent {
    Begin(ParamId),
    Set(ParamId, f64),
    End(ParamId),
}

/// `true` if `events` is a sequence of complete gestures: every `Set` is
/// inside a `Begin`/`End` pair of its parameter, no pair is nested or left open.
pub fn well_formed(events: &[PortEvent]) -> bool {
    let mut open: Option<ParamId> = None;
    for e in events {
        match (*e, open) {
            (PortEvent::Begin(id), None) => open = Some(id),
            (PortEvent::Set(id, _), Some(o)) if id == o => {}
            (PortEvent::End(id), Some(o)) if id == o => open = None,
            _ => return false,
        }
    }
    open.is_none()
}

/// In-memory port: values live in a [`SharedParams`], calls are recorded.
/// Used by the editor's own tests and as the reference behaviour for the
/// adapters' ports.
#[derive(Debug, Default)]
pub struct LoopbackPort {
    pub params: SharedParams,
    pub meter: Option<SharedMeter>,
    pub events: Mutex<Vec<PortEvent>>,
    pub restores: AtomicU32,
    /// When set, `begin` refuses (a full edit queue).
    pub refuse: AtomicBool,
    /// When set, `set` refuses (the queue had room for a gesture's begin and
    /// end but not for its value).
    pub refuse_values: AtomicBool,
    /// When set, the meter has no complete reading (a publish in progress).
    pub meter_busy: AtomicBool,
    pub rejected: AtomicU64,
}

impl LoopbackPort {
    pub fn new(values: &ParamValues, with_meter: bool) -> Self {
        LoopbackPort { params: SharedParams::new(values), meter: with_meter.then(SharedMeter::default), ..Default::default() }
    }

    /// Recorded calls (cleared by the call).
    pub fn take_events(&self) -> Vec<PortEvent> {
        std::mem::take(&mut *self.events.lock().unwrap())
    }

    /// Simulates automation from the host.
    pub fn host_sets(&self, id: ParamId, plain: f64) {
        self.params.set(id, plain);
    }

    /// Simulates a host state restore.
    pub fn host_restores(&self, values: &ParamValues) {
        self.params.set_all(values);
        self.restores.fetch_add(1, Ordering::AcqRel);
    }
}

impl HostPort for LoopbackPort {
    fn param(&self, id: ParamId) -> f64 {
        self.params.get(id)
    }
    fn begin(&self, id: ParamId) -> bool {
        if self.refuse.load(Ordering::Relaxed) {
            self.rejected.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        self.events.lock().unwrap().push(PortEvent::Begin(id));
        true
    }
    fn set(&self, id: ParamId, plain: f64) {
        if self.refuse_values.load(Ordering::Relaxed) {
            self.rejected.fetch_add(1, Ordering::Relaxed);
            return;
        }
        self.params.set(id, plain);
        self.events.lock().unwrap().push(PortEvent::Set(id, plain));
    }
    fn end(&self, id: ParamId) {
        self.events.lock().unwrap().push(PortEvent::End(id));
    }
    fn meter(&self) -> Option<Option<(Meter, u32)>> {
        let busy = self.meter_busy.load(Ordering::Relaxed);
        self.meter.as_ref().map(|m| if busy { None } else { m.take() })
    }
    fn restore_generation(&self) -> u32 {
        self.restores.load(Ordering::Acquire)
    }
    fn rejected_edits(&self) -> u64 {
        self.rejected.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ParamId as P;

    #[test]
    fn well_formed_accepts_whole_gestures_only() {
        use PortEvent::*;
        assert!(well_formed(&[]));
        assert!(well_formed(&[Begin(P::Ratio), Set(P::Ratio, 1.5), Set(P::Ratio, 1.6), End(P::Ratio), Begin(P::Depth), End(P::Depth)]));
        assert!(!well_formed(&[Set(P::Ratio, 1.5)]), "a value outside a gesture");
        assert!(!well_formed(&[Begin(P::Ratio)]), "left open");
        assert!(!well_formed(&[Begin(P::Ratio), Begin(P::Depth), End(P::Depth), End(P::Ratio)]), "nested");
        assert!(!well_formed(&[Begin(P::Ratio), Set(P::Depth, 1.0), End(P::Ratio)]), "a value of another parameter");
        assert!(!well_formed(&[End(P::Ratio)]));
    }

    #[test]
    fn loopback_records_and_can_refuse() {
        let port = LoopbackPort::new(&ParamValues::default(), true);
        assert!(port.begin(P::Ratio));
        port.set(P::Ratio, 2.5);
        port.end(P::Ratio);
        assert_eq!(port.param(P::Ratio), 2.5);
        assert_eq!(port.take_events(), vec![PortEvent::Begin(P::Ratio), PortEvent::Set(P::Ratio, 2.5), PortEvent::End(P::Ratio)]);
        port.refuse.store(true, Ordering::Relaxed);
        assert!(!port.begin(P::Ratio));
        assert_eq!(port.rejected_edits(), 1);
        assert!(port.take_events().is_empty());
        port.host_restores(&ParamValues::default());
        assert_eq!((port.restore_generation(), port.param(P::Ratio)), (1, 2.0));
        assert!(port.meter().is_some());
    }
}
